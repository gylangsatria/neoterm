//! M7: CLI smoke test for data-driven themes + menus (no GUI).

/// `--theme --list` finds the bundled theme; `--theme` prints colors + the 16 palette.
#[test]
fn cli_prints_the_bundled_theme() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--theme", "--list"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    assert!(String::from_utf8_lossy(&output.stdout).contains("dige-black"));

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--theme"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("tema dige-black"), "out:\n{stdout}");
    let ansi = stdout.lines().find(|line| line.starts_with("ansi ")).unwrap();
    assert_eq!(ansi.split_whitespace().count(), 17, "16 warna + kata `ansi`");
}

/// `--menu` prints labels + dossier action ids, and can run one action.
#[test]
fn cli_lists_menu_and_runs_an_action() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--menu"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Session"), "out:\n{stdout}");
    assert!(stdout.contains("New Session = Terminal.NewSession"), "out:\n{stdout}");
    // Own labels replace the dossier ones (no WindTerm branding, no JS body as a label).
    assert!(stdout.contains("About NeoTerm = Help.About"), "out:\n{stdout}");
    assert!(!stdout.contains("WindTerm"), "brand leak:\n{stdout}");
    assert!(!stdout.contains("() =>"), "JS body leaked as a label:\n{stdout}");

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--menu", "Application.ThemeList"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "[Theme list is empty]");

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--menu", "Tidak.Ada"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "aksi tak dikenal harus gagal");
}

/// `--profile --save --password` stores the secret encrypted, not in plaintext.
#[test]
fn profile_saves_the_password_encrypted() {
    let home = std::env::temp_dir().join(format!("neoterm-menu-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
            .env("HOME", &home)
            .args(args)
            .output()
            .unwrap()
    };
    let output = run(&["--profile", "test", "--master-password", "master"]);
    assert!(output.status.success(), "{:?}", output.status);
    // Master password via env: `--password` must not appear in argv next to it.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .env("HOME", &home)
        .env("NEOTERM_MASTER_PASSWORD", "master")
        .args(["--profile", "test", "--save", "user@example.com:22", "--password", "rahasia", "--list"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);

    let sessions = std::fs::read_to_string(home.join(".wind/profiles/test/terminal/user.sessions"))
        .unwrap();
    assert!(!sessions.contains("rahasia"), "plaintext bocor: {sessions}");
    assert!(sessions.contains("{cipher}terminal/session."), "sessions: {sessions}");
    let blob = std::fs::read_dir(home.join(".wind/profiles/test/terminal"))
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().ends_with(".password"));
    assert!(blob, "blob password tidak ditulis");
    let _ = std::fs::remove_dir_all(&home);
}
