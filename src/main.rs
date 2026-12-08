#![allow(dead_code)] // ponytail: part of this API serves tests + the GUI renderer, not the CLI

use neoterm::data;
use neoterm::lang;
use neoterm::menu;
use neoterm::pty;
use neoterm::script;
use neoterm::session::Session;
use neoterm::session::store::{Profile, StoredPassword, StoredSession};
use neoterm::sftp;
use neoterm::ssh;
use neoterm::statusbar;
use neoterm::telnet;
use neoterm::term;
use neoterm::theme;
use neoterm::ui;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    note_crashes();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("neoterm: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A panic used to leave nothing behind: launched from the menu there is no stderr to read.
fn note_crashes() {
    let path = neoterm::session::store::data_root().join("neoterm.log");
    std::panic::set_hook(Box::new(move |info| {
        eprintln!("neoterm: {info}");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(mut log) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        else {
            return;
        };
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let _ = writeln!(log, "{secs} {info}");
    }));
}

fn run(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("neoterm {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        Some("--dump") => {
            let registry = data::Registry::bundled()?;
            println!(
                "{} actions / {} options",
                registry.actions.len(),
                registry.options.len()
            );
            Ok(ExitCode::SUCCESS)
        }
        Some("--replay") => replay(&args[1..]),
        Some("--record") => record(&args[1..]),
        Some("--window") => window(&args[1..], args.iter().any(|a| a == "--lock"), false),
        Some("--ssh") => ssh(&args[1..], args.iter().any(|a| a == "--lock")),
        Some("--profile") => profile_(&args[1..]),
        Some("--script") => script_(&args[1..]),
        Some("--sftp") => sftp_(&args[1..]),
        Some("--statusbar") => statusbar_(&args[1..]),
        Some("--telnet") => telnet_(&args[1..]),
        Some("--theme") => theme_(&args[1..]),
        Some("--menu") => menu_(&args[1..]),
        Some("--settings") => window(&args[1..], false, true),
        _ => {
            // Installed from a package the desktop entry runs `neoterm` with no arguments:
            // open the window straight away when there is a display to draw on.
            if args.is_empty() && has_display() {
                return window(&[], false, false);
            }
            usage();
            Ok(ExitCode::from(2))
        }
    }
}

/// `--lang <code>` anywhere in argv (used by `--ssh`, which parses its own args).
fn lang_override(args: &[String]) -> Option<lang::Lang> {
    let index = args.iter().position(|arg| arg == "--lang")?;
    args.get(index + 1).map(|code| lang::Lang::from_id(code))
}

/// True when a graphical session can be opened (X11 or Wayland).
fn has_display() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
}

fn usage() {
    eprintln!(
        "usage:\n  \
         neoterm --version\n  \
         neoterm --dump\n  \
         neoterm --replay <file> [--cols N] [--rows N] [--history N]\n  \
         neoterm --record [--input <file>] [--timeout MS] [--cols N] [--rows N] -- <cmd> [args...]\n  \
         neoterm --window -- <cmd> [args...]\n  \
         neoterm --ssh [user@]host[:port] [--jump spec]... [--user u] [--key f] [--key-passphrase P] [--password p]\n  \
         neoterm --ssh host --command 'uptime' --dump [--timeout MS] [--accept-any-key]\n  \
         neoterm --ssh host --proxy-command 'nc %h %p' [--agent-forward] [--reconnect N]\n  \
         neoterm --profile [NAME=$NEOTERM_PROFILE|default] [--save] [--password P] [--master-password P] [--list]\n  \
         neoterm --telnet host[:port] [--cols N] [--rows N] [--timeout MS] [--dump]\n  \
         neoterm --script [--action ID | --keymap KEYS | --eval JS]\n  \
         neoterm --sftp [user@]host[:port] [--ls PATH | --get REMOTE LOCAL | --put LOCAL REMOTE]\n  \
         neoterm --statusbar [--file CONFIG] [--cols N] [--rows N] [--json]\n  \
         neoterm --theme [NAME] [--list] | --menu [ACTION] [--file CONFIG]\n  \
         neoterm --settings (buka jendela + dialog Settings)\n  \
         neoterm (tanpa argumen: buka jendela shell)\n  \
         neoterm --profile --saved-password NAME [--user U] (password from $NEOTERM_SAVED_PASSWORD)\n  \
         neoterm --profile --save --one-key NAME user@host (the session logs in with saved NAME)\n  \
         add --lang en|id to --window/--ssh/--settings for one run\n  \
         add --lock to --window/--ssh for the lock screen (master password)\n  \
         NEOTERM_SPLIT=right|down|left|up splits the active pane at startup"
    );
}

struct Options {
    columns: u16,
    rows: u16,
    history: usize,
    input: Option<PathBuf>,
    timeout: Duration,
    /// Accepted here so it does not land in `rest` (as a "program") for `--window --lock`.
    lock: bool,
    /// Language for this run only (`--lang en|id`); the profile key wins on the next start.
    lang: Option<lang::Lang>,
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
            lock: false,
            lang: None,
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
            "--lock" => opts.lock = true,
            "--lang" => opts.lang = Some(lang::Lang::from_id(&take(args, &mut i, "--lang")?)),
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
    let mut session =
        pty::LocalSession::spawn(program, program_args, opts.columns, opts.rows, None)?;

    // ponytail: input is sent after a fixed delay; switch to prompt detection if needed.
    std::thread::sleep(Duration::from_millis(300));
    if let Some(path) = &opts.input {
        session.write(&std::fs::read(path)?)?;
    }
    if !session.wait(opts.timeout) {
        eprintln!(
            "neoterm: timeout {}ms, proses dimatikan",
            opts.timeout.as_millis()
        );
    }
    println!("{}", session.into_screen().dump());
    Ok(ExitCode::SUCCESS)
}

/// Open the GUI window; without a command it uses the login shell ($SHELL).
fn window(
    args: &[String],
    lock: bool,
    settings_dialog: bool,
) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let opts = parse(args)?;
    let mut rest = opts.rest;
    // A directory argument (file-manager "Open in Terminal", `neoterm /path`) becomes the shell cwd.
    let dir_arg = rest
        .first()
        .filter(|arg| std::path::Path::new(arg).is_dir())
        .cloned();
    if dir_arg.is_some() {
        rest.remove(0);
    }
    // Settings come from `user.config`; a command on the CLI still wins over them.
    let settings = ui::Settings::read(&Profile::open(profile_name()));
    let (program, extra) = if rest.is_empty() {
        (settings.program(), Vec::new())
    } else {
        (rest.remove(0), rest)
    };
    let cli = !extra.is_empty() || program != settings.program();
    let (columns, rows) = (opts.columns, opts.rows);
    // `process.workingDirectory` only applies when no command/dir was given on the CLI.
    let start_dir = dir_arg.or_else(|| (!cli).then(|| settings.directory()).flatten());
    let session = pty::LocalSession::spawn(&program, &extra, columns, rows, start_dir)?;
    // Ctrl+Shift+T: the CLI command when there is one, else the profile's shell + directory.
    let profile = settings.clone();
    let spawn: ui::Spawn = Box::new(move |cwd: Option<String>| {
        let (program, args) = if cli {
            (program.clone(), extra.clone())
        } else {
            (profile.program(), Vec::new())
        };
        let cwd = cwd.or_else(|| (!cli).then(|| profile.directory()).flatten());
        pty::LocalSession::spawn(&program, &args, columns, rows, cwd)
            .map(|session| Box::new(session) as Box<dyn Session>)
            .map_err(|error| error.to_string())
    });
    ui::run(
        Box::new(session),
        lock_screen(lock),
        "Shell",
        Some(spawn),
        Some(session_spawn(false)),
        Some(ui::ShellSpawn {
            settings,
            columns,
            rows,
            open_settings: settings_dialog,
        }),
        opts.lang,
    )?;
    Ok(ExitCode::SUCCESS)
}

/// Profile + lock screen password; from env, never argv (argv leaks through `ps`).
/// A profile with a master password always shows the lock screen; `--lock` forces it too.
fn lock_screen(lock: bool) -> Option<(Profile, String)> {
    let password = std::env::var("NEOTERM_MASTER_PASSWORD").ok();
    let profile = Profile::open(profile_name());
    if !lock && !profile.has_master_password() {
        return None;
    }
    Some((profile, password.unwrap_or_default()))
}

/// Active profile name: `$NEOTERM_PROFILE`, else the GUI's last switch, else `default`.
fn profile_name() -> String {
    neoterm::session::store::active_name()
}

/// `--profile`: save/list sessions + manage the master password (no GUI).
fn profile_(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut name = neoterm::session::store::active_name();
    // A name on the CLI (`--profile work`) also becomes the active profile for the GUI.
    let mut explicit = false;
    let mut save = None;
    let mut list = false;
    let mut master = None;
    let mut password = None;
    let mut one_key = None;
    let mut saved = None;
    let mut user = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--save" => save = Some(take(args, &mut i, "--save")?),
            "--master-password" => master = Some(take(args, &mut i, "--master-password")?),
            "--password" => password = Some(take(args, &mut i, "--password")?),
            // Name of a password manager entry (`terminal/onekeys.config`) to log in with.
            "--one-key" => one_key = Some(take(args, &mut i, "--one-key")?),
            // Password manager: store `NEOTERM_SAVED_PASSWORD` under this name.
            "--saved-password" => saved = Some(take(args, &mut i, "--saved-password")?),
            "--user" => user = Some(take(args, &mut i, "--user")?),
            "--list" => list = true,
            other => {
                name = other.to_owned();
                explicit = true;
            }
        }
        i += 1;
    }
    let profile = Profile::open(name);
    // `--profile <name>` sticks for the GUI too (same slot the Tools -> Profiles switch writes).
    if explicit {
        let _ = neoterm::session::store::set_active_name(&profile.name);
    }
    if let Some(master) = &master {
        profile.set_master_password(master)?;
        println!("master password diset untuk profil {}", profile.name);
    }
    // `--saved-password NAME` stores `NEOTERM_SAVED_PASSWORD` under that name (env, not argv).
    if let Some(entry_name) = &saved {
        if !neoterm::session::store::valid_name(entry_name) {
            return Err("neoterm: nama password tidak valid".into());
        }
        let password = std::env::var("NEOTERM_SAVED_PASSWORD")
            .map_err(|_| "neoterm: set NEOTERM_SAVED_PASSWORD (argv bocor lewat ps)")?;
        let key = master
            .clone()
            .or_else(|| std::env::var("NEOTERM_MASTER_PASSWORD").ok());
        let Some(key) = key else {
            return Err("neoterm: master password dibutuhkan untuk menyimpan password".into());
        };
        let mut entries = profile.load_passwords()?;
        let mut entry = StoredPassword {
            name: entry_name.clone(),
            user: user.clone().unwrap_or_default(),
            password,
        };
        profile.seal_passwords(std::slice::from_mut(&mut entry), &key)?;
        match entries.iter_mut().find(|other| other.name == entry.name) {
            Some(existing) => *existing = entry,
            None => entries.push(entry),
        }
        profile.save_passwords(&entries)?;
        println!(
            "password {} disimpan untuk profil {}",
            entry_name, profile.name
        );
    }
    if let Some(session) = &save {
        let endpoint = parse_one_endpoint(session)?;
        let mut sessions = profile.load_sessions()?;
        let mut stored = StoredSession::from_endpoint(&endpoint);
        stored.password = password.clone().unwrap_or_default();
        stored.one_key = one_key.clone().unwrap_or_default();
        // Sealing needs the master password: from `--master-password` or env (no `ps` leak).
        if !stored.password.is_empty() {
            let key = master
                .clone()
                .or_else(|| std::env::var("NEOTERM_MASTER_PASSWORD").ok());
            match &key {
                Some(key) => profile.seal_secrets(std::slice::from_mut(&mut stored), key)?,
                None => eprintln!("neoterm: password tidak disimpan tanpa master password"),
            }
        }
        sessions.push(stored);
        profile.save_sessions(&sessions)?;
    }
    if list || save.is_some() || master.is_some() || saved.is_some() {
        for session in profile.load_sessions()? {
            println!(
                "{}\t{}\t{}@{}:{}",
                session.uuid, session.label, session.user, session.target, session.port
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    println!("profil {}", profile.name);
    println!(
        "master password: {}",
        if profile.has_master_password() {
            "set"
        } else {
            "belum"
        }
    );
    for entry in profile.load_passwords()? {
        println!("password\t{}\t{}", entry.name, entry.user);
    }
    for session in profile.load_sessions()? {
        println!(
            "{}\t{}\t{}@{}:{}",
            session.uuid, session.label, session.user, session.target, session.port
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `[user@]host[:port]` without CLI flags; default agent auth.
fn parse_one_endpoint(spec: &str) -> Result<ssh::Endpoint, Box<dyn std::error::Error>> {
    let dummy = ["dummy".to_owned()];
    let defaults = SshOptions::parse(&dummy)?;
    parse_endpoint(spec, &defaults)
}

/// `--script`: run a dossier action/keymap/JS through the M4 engine.
fn script_(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut eval = None;
    let mut action = None;
    let mut keymap = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--eval" => eval = Some(take(args, &mut i, "--eval")?),
            "--action" => action = Some(take(args, &mut i, "--action")?),
            "--keymap" => keymap = Some(take(args, &mut i, "--keymap")?),
            other => action = Some(other.to_owned()),
        }
        i += 1;
    }
    let registry = data::Registry::bundled()?;
    if eval.is_none() && action.is_none() && keymap.is_none() {
        println!("{} objek script (docs/03)", registry.script_roots().len());
        for root in registry.script_roots() {
            println!("  {root} ({} member)", registry.script_api[&root].len());
        }
        return Ok(ExitCode::SUCCESS);
    }
    let engine = script::Engine::new(registry, &script::Host::default())?;
    let output = if let Some(source) = eval {
        engine.eval(&source)?
    } else if let Some(keys) = keymap {
        engine.run_keymap(&keys)?.unwrap_or_default()
    } else {
        engine.run_action(action.as_deref().expect("action sudah diperiksa"))?
    };
    println!("{output}");
    Ok(ExitCode::SUCCESS)
}

/// `--statusbar`: render the M6 status line from the script config + a host snapshot.
fn statusbar_(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut file = None;
    let mut host = script::Host {
        columns: 80,
        rows: 24,
        ..script::Host::default()
    };
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" => file = Some(take(args, &mut i, "--file")?),
            "--cols" => host.columns = take(args, &mut i, "--cols")?.parse()?,
            "--rows" => host.rows = take(args, &mut i, "--rows")?.parse()?,
            "--mode" => host.key_mode = take(args, &mut i, "--mode")?,
            "--protocol" => host.protocol = take(args, &mut i, "--protocol")?,
            "--lang" => host.lang = lang::Lang::from_id(&take(args, &mut i, "--lang")?),
            "--json" => json = true,
            other => return Err(format!("opsi --statusbar tidak dikenal: {other}").into()),
        }
        i += 1;
    }
    let registry = data::Registry::bundled()?;
    let bar = match file {
        Some(path) => statusbar::Statusbar::new(&std::fs::read_to_string(path)?, registry, &host)?,
        None => statusbar::Statusbar::bundled(registry, &host)?,
    };
    let buttons = bar.render(&host)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&buttons)?);
    } else {
        println!("{}", statusbar::text_of(&buttons));
    }
    Ok(ExitCode::SUCCESS)
}

/// `--sftp` options (no jump; a single host).
struct SftpOptions {
    target: String,
    user: String,
    port: u16,
    password: Option<String>,
    key: Option<String>,
    key_passphrase: Option<String>,
    accept_any_key: bool,
    command: SftpCommand,
}

enum SftpCommand {
    Ls(String),
    Get(String, PathBuf),
    Put(PathBuf, String),
}

impl SftpOptions {
    fn parse(args: &[String]) -> Result<Self, Box<dyn std::error::Error>> {
        let mut opts = Self {
            target: String::new(),
            user: std::env::var("USER").unwrap_or_else(|_| "root".to_owned()),
            port: 22,
            password: None,
            key: None,
            key_passphrase: None,
            accept_any_key: false,
            command: SftpCommand::Ls(".".to_owned()),
        };
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--user" => opts.user = take(args, &mut i, "--user")?,
                "--port" => opts.port = take(args, &mut i, "--port")?.parse()?,
                "--password" => opts.password = Some(take(args, &mut i, "--password")?),
                "--key" => opts.key = Some(take(args, &mut i, "--key")?),
                "--key-passphrase" => {
                    opts.key_passphrase = Some(take(args, &mut i, "--key-passphrase")?)
                }
                "--accept-any-key" => opts.accept_any_key = true,
                "--ls" => opts.command = SftpCommand::Ls(take(args, &mut i, "--ls")?),
                "--get" => {
                    let remote = take(args, &mut i, "--get")?;
                    opts.command =
                        SftpCommand::Get(remote.clone(), take(args, &mut i, "--get")?.into());
                }
                "--put" => {
                    let local = take(args, &mut i, "--put")?.into();
                    opts.command = SftpCommand::Put(local, take(args, &mut i, "--put")?);
                }
                other => opts.target = other.to_owned(),
            }
            i += 1;
        }
        if opts.target.is_empty() {
            return Err("--sftp butuh host".into());
        }
        Ok(opts)
    }

    fn endpoint(&self) -> ssh::Endpoint {
        let auth = if let Some(password) = &self.password {
            ssh::Auth::Password(password.clone())
        } else if let Some(key) = &self.key {
            ssh::Auth::KeyFile {
                path: key.clone(),
                passphrase: self.key_passphrase.clone(),
            }
        } else {
            ssh::Auth::Agent
        };
        ssh::Endpoint {
            host: self.target.clone(),
            port: self.port,
            user: self.user.clone(),
            auth,
        }
    }
}

/// `--sftp host --ls / --get / --put`; exercises the SFTP client without a GUI.
fn sftp_(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let opts = SftpOptions::parse(args)?;
    let config = ssh::SshConfig {
        host_keys: if opts.accept_any_key {
            ssh::HostKeys::AcceptAny
        } else {
            ssh::HostKeys::default()
        },
        ..ssh::SshConfig::default()
    };
    let client = sftp::Sftp::connect(&opts.endpoint(), &config)?;
    // `ls` is not a transfer: print and exit.
    if let SftpCommand::Ls(path) = &opts.command {
        for entry in client.list(path)? {
            let kind = if entry.dir { "d" } else { "-" };
            println!("{kind}{:04o} {:>10} {}", entry.mode, entry.size, entry.name);
        }
        return Ok(ExitCode::SUCCESS);
    }
    let transfer = match &opts.command {
        SftpCommand::Get(remote, local) => sftp::Xfer {
            op: sftp::Op::Download,
            local: local.clone(),
            remote: remote.clone(),
        },
        SftpCommand::Put(local, remote) => sftp::Xfer {
            op: sftp::Op::Upload,
            local: local.clone(),
            remote: remote.clone(),
        },
        SftpCommand::Ls(_) => unreachable!("ls sudah ditangani"),
    };
    for result in sftp::run_queue(&client, &[transfer]) {
        match result {
            Ok(bytes) => println!("{bytes} bytes"),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `--ssh host[:port][@user]`; `--dump` runs once to stdout, no GUI.
fn ssh(args: &[String], lock: bool) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let opts = SshOptions::parse(args)?;
    // GUI-only option; `--lang` is re-read from argv so it never reaches the endpoint.
    let lang = lang_override(args);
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
        agent_forward: opts.agent_forward,
        proxy_command: opts.proxy_command.clone(),
        reconnect: opts.reconnect,
    };
    let mut session = ssh::SshSession::connect(&jumps, &target, opts.columns, opts.rows, &config)?;

    if !opts.dump {
        // No `spawn`: Ctrl+Shift+T (new shell tab) is off; the toolbar `+` still opens the dialog.
        ui::run(
            Box::new(session),
            lock_screen(lock),
            "SSH",
            None,
            Some(session_spawn(opts.accept_any_key)),
            None,
            lang,
        )?;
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

/// Factory for a saved entry: local Shell (PTY), SSH (+SFTP) or Telnet.
fn session_spawn(accept_any_key: bool) -> ui::SessionSpawn {
    std::sync::Arc::new(move |stored: &StoredSession, cwd: Option<String>| {
        let host_keys = if accept_any_key {
            ssh::HostKeys::AcceptAny
        } else {
            ssh::HostKeys::default()
        };
        match stored.protocol.as_str() {
            "shell" => {
                let program = std::env::var("SHELL").unwrap_or_else(|_| "sh".to_owned());
                let session = pty::LocalSession::spawn(&program, &[], 80, 24, cwd)
                    .map_err(|error| error.to_string())?;
                Ok(ui::Opened {
                    session: Box::new(session),
                    sftp: None,
                })
            }
            "telnet" => {
                let session = telnet::TelnetSession::connect(
                    &stored.target,
                    stored.port,
                    80,
                    24,
                    &stored.term,
                )
                .map_err(|error| error.to_string())?;
                Ok(ui::Opened {
                    session: Box::new(session),
                    sftp: None,
                })
            }
            _ => {
                let auth = if !stored.password.is_empty() {
                    ssh::Auth::Password(stored.password.clone())
                } else if !stored.key.is_empty() {
                    ssh::Auth::KeyFile {
                        path: stored.key.clone(),
                        passphrase: (!stored.key_passphrase.is_empty())
                            .then(|| stored.key_passphrase.clone()),
                    }
                } else {
                    ssh::Auth::Agent
                };
                let endpoint = ssh::Endpoint {
                    host: stored.target.clone(),
                    port: stored.port,
                    user: stored.user.clone(),
                    auth,
                };
                let config = ssh::SshConfig {
                    term: stored.term.clone(),
                    keepalive: std::time::Duration::from_secs(30),
                    command: None,
                    host_keys,
                    agent_forward: stored.agent_forward,
                    proxy_command: (!stored.proxy_command.is_empty())
                        .then(|| stored.proxy_command.clone()),
                    // GUI sessions reconnect on demand (Terminal.ReconnectSession), not per keystroke.
                    reconnect: 0,
                };
                let session = ssh::SshSession::connect(&[], &endpoint, 80, 24, &config)
                    .map_err(|error| error.to_string())?;
                // The SFTP pane reuses the same auth + host-key policy on its own connection.
                let sftp = if stored.sftp {
                    sftp::Sftp::connect(&endpoint, &config).ok()
                } else {
                    None
                };
                Ok(ui::Opened {
                    session: Box::new(session),
                    sftp,
                })
            }
        }
    })
}

/// `[user@]host[:port]`; other fields (key/password) are inherited from CLI flags.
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
        ssh::Auth::KeyFile {
            path: key.clone(),
            passphrase: opts.key_passphrase.clone(),
        }
    } else {
        ssh::Auth::Agent
    };
    Ok(ssh::Endpoint {
        host,
        port,
        user,
        auth,
    })
}

struct SshOptions {
    target: String,
    jumps: Vec<String>,
    user: String,
    port: u16,
    password: Option<String>,
    key: Option<String>,
    key_passphrase: Option<String>,
    proxy_command: Option<String>,
    agent_forward: bool,
    reconnect: u32,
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
            key_passphrase: None,
            proxy_command: None,
            agent_forward: false,
            reconnect: 0,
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
                "--key-passphrase" => {
                    opts.key_passphrase = Some(take(args, &mut i, "--key-passphrase")?)
                }
                "--proxy-command" => {
                    opts.proxy_command = Some(take(args, &mut i, "--proxy-command")?)
                }
                "--agent-forward" => opts.agent_forward = true,
                "--reconnect" => opts.reconnect = take(args, &mut i, "--reconnect")?.parse()?,
                "--command" => opts.command = Some(take(args, &mut i, "--command")?),
                "--input" => opts.input = Some(take(args, &mut i, "--input")?.into()),
                "--cols" => opts.columns = take(args, &mut i, "--cols")?.parse()?,
                "--rows" => opts.rows = take(args, &mut i, "--rows")?.parse()?,
                "--timeout" => {
                    opts.timeout = Duration::from_millis(take(args, &mut i, "--timeout")?.parse()?)
                }
                "--dump" => opts.dump = true,
                "--accept-any-key" => opts.accept_any_key = true,
                // Re-read from argv in `run()`; here it just must not count as the target.
                "--lock" => {}
                "--lang" => {
                    take(args, &mut i, "--lang")?;
                }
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

/// `--telnet host[:port]`: a telnet session (RFC 854 subset) without SSH/PTY.
fn telnet_(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let opts = parse(args)?;
    let spec = opts.rest.first().ok_or("--telnet butuh host[:port]")?;
    let (host, port) = match spec.rsplit_once(':') {
        Some((host, port)) => (host.to_owned(), port.parse()?),
        None => (spec.clone(), 23),
    };
    let term = std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".to_owned());
    let session = telnet::TelnetSession::connect(&host, port, opts.columns, opts.rows, &term)?;
    if !args.iter().any(|arg| arg == "--dump") {
        // No `spawn`: Ctrl+Shift+T (new shell tab) is off; the toolbar `+` still opens the dialog.
        ui::run(
            Box::new(session),
            lock_screen(opts.lock),
            "Telnet",
            None,
            Some(session_spawn(false)),
            None,
            opts.lang,
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    std::thread::sleep(opts.timeout);
    let screen = session.screen();
    println!("{}", screen.lock().unwrap().dump());
    Ok(ExitCode::SUCCESS)
}

/// `--theme [NAME] [--list]`: list themes or print their colors (no GUI).
fn theme_(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let list = args.iter().any(|arg| arg == "--list");
    let name = args.iter().find(|arg| !arg.starts_with("--"));
    if list || name.is_none() {
        for name in theme::Theme::names() {
            println!("{name}");
        }
        if list {
            return Ok(ExitCode::SUCCESS);
        }
    }
    let name = name.cloned().unwrap_or_else(|| theme::DEFAULT.to_owned());
    let theme = theme::Theme::load(&name)?;
    println!("tema {}", theme.name);
    println!("background {}", theme.style.background);
    println!("foreground {}", theme.style.foreground);
    println!("cursor {}", theme.style.cursor);
    println!("selection {}", theme.style.selection);
    println!("ansi {}", theme.ansi.join(" "));
    Ok(ExitCode::SUCCESS)
}

/// `--menu [ID] [--file CONFIG]`: print the menu or run a single action.
fn menu_(args: &[String]) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut action = None;
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" => file = Some(take(args, &mut i, "--file")?),
            "--action" => action = Some(take(args, &mut i, "--action")?),
            other => action = Some(other.to_owned()),
        }
        i += 1;
    }
    let registry = data::Registry::bundled()?;
    let menubar = match &file {
        Some(path) => menu::Menubar::load(&std::fs::read_to_string(path)?, &registry)?,
        None => menu::Menubar::bundled(&registry)?,
    };
    if let Some(id) = action {
        // Actions run through the same engine as the GUI (the statusbar is the host).
        let statusbar = statusbar::Statusbar::bundled(registry, &script::Host::default())?;
        println!("{}", menu::run_action(statusbar.engine(), &id)?);
        return Ok(ExitCode::SUCCESS);
    }
    for (label, items) in dump_menus(menubar.menus()) {
        println!("{label}{items}");
    }
    Ok(ExitCode::SUCCESS)
}

/// Menu rows for stdout: two-space indent, an action prints its `id` or `text`.
fn dump_menus(menus: &[menu::Menu]) -> Vec<(String, String)> {
    fn walk(menu: &menu::Menu, depth: usize, out: &mut Vec<(String, String)>) {
        for item in &menu.entries {
            match item {
                menu::Item::Separator => out.push(("  ".repeat(depth + 1), "---".to_owned())),
                menu::Item::Sub(inner) => {
                    out.push(("  ".repeat(depth), inner.label.clone()));
                    walk(inner, depth + 1, out);
                }
                menu::Item::Action { label, id } => {
                    let detail = if id.is_empty() {
                        label.clone()
                    } else {
                        format!("{label} = {id}")
                    };
                    out.push(("  ".repeat(depth + 1), detail));
                }
            }
        }
    }
    let mut out = Vec::new();
    for menu in menus {
        out.push((String::new(), menu.label.clone()));
        walk(menu, 0, &mut out);
    }
    out
}
