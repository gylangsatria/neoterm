#![allow(dead_code)] // ponytail: sebagian API dipakai test + renderer GUI, bukan CLI

use neoterm::data;
use neoterm::pty;
use neoterm::session::Session;
use neoterm::ssh;
use neoterm::term;
use neoterm::ui;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("neoterm: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    match args.first().map(String::as_str) {
        Some("--dump") => {
            let registry = data::Registry::bundled()?;
            println!("{} actions / {} options", registry.actions.len(), registry.options.len());
            Ok(ExitCode::SUCCESS)
        }
        Some("--replay") => replay(&args[1..]),
        Some("--record") => record(&args[1..]),
        Some("--window") => window(&args[1..]),
        Some("--ssh") => ssh(&args[1..]),
        _ => {
            usage();
            Ok(ExitCode::from(2))
        }
    }
}

fn usage() {
    eprintln!(
        "usage:\n  \
         neoterm --dump\n  \
         neoterm --replay <file> [--cols N] [--rows N] [--history N]\n  \
         neoterm --record [--input <file>] [--timeout MS] [--cols N] [--rows N] -- <cmd> [args...]\n  \
         neoterm --window -- <cmd> [args...]\n  \
         neoterm --ssh [user@]host[:port] [--jump spec]... [--user u] [--key f] [--password p]\n  \
         neoterm --ssh host --command 'uptime' --dump [--timeout MS] [--accept-any-key]"
    );
}

struct Options {
    columns: u16,
    rows: u16,
    history: usize,
    input: Option<PathBuf>,
    timeout: Duration,
    rest: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            columns: 80,
            rows: 24,
            history: 10_000,
            input: None,
            timeout: Duration::from_millis(3_000),
            rest: Vec::new(),
        }
    }
}

fn take(args: &[String], i: &mut usize, name: &str) -> Result<String, Box<dyn std::error::Error>> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("{name} butuh nilai").into())
}

fn parse(args: &[String]) -> Result<Options, Box<dyn std::error::Error>> {
    let mut opts = Options::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--" => {
                opts.rest.extend(args[i + 1..].iter().cloned());
                break;
            }
            "--cols" => opts.columns = take(args, &mut i, "--cols")?.parse()?,
            "--rows" => opts.rows = take(args, &mut i, "--rows")?.parse()?,
            "--history" => opts.history = take(args, &mut i, "--history")?.parse()?,
            "--timeout" => {
                opts.timeout = Duration::from_millis(take(args, &mut i, "--timeout")?.parse()?)
            }
            "--input" => opts.input = Some(take(args, &mut i, "--input")?.into()),
            other => opts.rest.push(other.to_owned()),
        }
        i += 1;
    }
    Ok(opts)
}

fn replay(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let opts = parse(args)?;
    let path = opts.rest.first().ok_or("--replay butuh path file")?;
    let mut screen = term::Screen::new(opts.columns as usize, opts.rows as usize, opts.history);
    screen.feed(&std::fs::read(path)?);
    println!("{}", screen.dump());
    Ok(ExitCode::SUCCESS)
}

fn record(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let opts = parse(args)?;
    let (program, program_args) = opts.rest.split_first().ok_or("--record butuh command")?;
    let mut session = pty::LocalSession::spawn(program, program_args, opts.columns, opts.rows)?;

    // ponytail: input dikirim setelah jeda tetap, bukan menunggu prompt.
    // Ganti dengan expect/prompt-detection kalau sudah ada di session model.
    std::thread::sleep(Duration::from_millis(300));
    if let Some(path) = &opts.input {
        session.write(&std::fs::read(path)?)?;
    }
    if !session.wait(opts.timeout) {
        eprintln!("neoterm: timeout {}ms, proses dimatikan", opts.timeout.as_millis());
    }
    println!("{}", session.into_screen().dump());
    Ok(ExitCode::SUCCESS)
}

/// Buka window GUI; tanpa command pakai shell login ($SHELL).
fn window(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let opts = parse(args)?;
    let mut rest = opts.rest;
    let program = if rest.is_empty() {
        std::env::var("SHELL").unwrap_or_else(|_| "sh".to_owned())
    } else {
        rest.remove(0)
    };
    let session = pty::LocalSession::spawn(&program, &rest, opts.columns, opts.rows)?;
    ui::run(Box::new(session))?;
    Ok(ExitCode::SUCCESS)
}

/// `--ssh host[:port][@user]`; `--dump` = sekali jalan ke stdout, tanpa GUI.
fn ssh(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let opts = SshOptions::parse(args)?;
    let target = parse_endpoint(&opts.target, &opts)?;
    let jumps: Vec<ssh::Endpoint> = opts
        .jumps
        .iter()
        .map(|jump| parse_endpoint(jump, &opts))
        .collect::<Result<_, _>>()?;
    let config = ssh::SshConfig {
        term: "xterm-256color".to_owned(),
        keepalive: std::time::Duration::from_secs(30),
        command: opts.command.clone(),
        host_keys: if opts.accept_any_key {
            ssh::HostKeys::AcceptAny
        } else {
            ssh::HostKeys::default()
        },
    };
    let mut session = ssh::SshSession::connect(&jumps, &target, opts.columns, opts.rows, &config)?;

    if !opts.dump {
        ui::run(Box::new(session))?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(path) = &opts.input {
        std::thread::sleep(std::time::Duration::from_millis(300));
        session.write(&std::fs::read(path)?)?;
    }
    std::thread::sleep(opts.timeout);
    let screen = session.screen();
    println!("{}", screen.lock().unwrap().dump());
    Ok(ExitCode::SUCCESS)
}

/// `[user@]host[:port]`; field lain (key/password) diwarisi dari flag CLI.
fn parse_endpoint(
    spec: &str,
    opts: &SshOptions,
) -> Result<ssh::Endpoint, Box<dyn std::error::Error>> {
    let (user, rest) = match spec.split_once('@') {
        Some((user, rest)) => (user.to_owned(), rest),
        None => (opts.user.clone(), spec),
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host.to_owned(), port.parse()?),
        None => (rest.to_owned(), opts.port),
    };
    let auth = if let Some(password) = &opts.password {
        ssh::Auth::Password(password.clone())
    } else if let Some(key) = &opts.key {
        ssh::Auth::KeyFile(key.clone())
    } else {
        ssh::Auth::Agent
    };
    Ok(ssh::Endpoint { host, port, user, auth })
}

struct SshOptions {
    target: String,
    jumps: Vec<String>,
    user: String,
    port: u16,
    password: Option<String>,
    key: Option<String>,
    command: Option<String>,
    input: Option<PathBuf>,
    columns: u16,
    rows: u16,
    timeout: Duration,
    dump: bool,
    accept_any_key: bool,
}

impl SshOptions {
    fn parse(args: &[String]) -> Result<Self, Box<dyn std::error::Error>> {
        let mut opts = Self {
            target: String::new(),
            jumps: Vec::new(),
            user: std::env::var("USER").unwrap_or_else(|_| "root".to_owned()),
            port: 22,
            password: None,
            key: None,
            command: None,
            input: None,
            columns: 80,
            rows: 24,
            timeout: Duration::from_millis(1_500),
            dump: false,
            accept_any_key: false,
        };
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--jump" => opts.jumps.push(take(args, &mut i, "--jump")?),
                "--user" => opts.user = take(args, &mut i, "--user")?,
                "--port" => opts.port = take(args, &mut i, "--port")?.parse()?,
                "--password" => opts.password = Some(take(args, &mut i, "--password")?),
                "--key" => opts.key = Some(take(args, &mut i, "--key")?),
                "--command" => opts.command = Some(take(args, &mut i, "--command")?),
                "--input" => opts.input = Some(take(args, &mut i, "--input")?.into()),
                "--cols" => opts.columns = take(args, &mut i, "--cols")?.parse()?,
                "--rows" => opts.rows = take(args, &mut i, "--rows")?.parse()?,
                "--timeout" => {
                    opts.timeout = Duration::from_millis(take(args, &mut i, "--timeout")?.parse()?)
                }
                "--dump" => opts.dump = true,
                "--accept-any-key" => opts.accept_any_key = true,
                other => opts.target = other.to_owned(),
            }
            i += 1;
        }
        if opts.target.is_empty() {
            return Err("--ssh butuh host".into());
        }
        Ok(opts)
    }
}
