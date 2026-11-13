#![allow(dead_code)] // ponytail: sebagian API dipakai test + renderer GUI, bukan CLI

mod data;
mod pty;
mod term;
mod ui;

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
         neoterm --window -- <cmd> [args...]"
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
    ui::run(&program, &rest, opts.columns, opts.rows)?;
    Ok(ExitCode::SUCCESS)
}
