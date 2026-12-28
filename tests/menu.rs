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
    let ansi = stdout
        .lines()
        .find(|line| line.starts_with("ansi "))
        .unwrap();
    assert_eq!(
        ansi.split_whitespace().count(),
        17,
        "16 warna + kata `ansi`"
    );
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
    assert!(
        stdout.contains("New Session = Terminal.NewSession"),
        "out:\n{stdout}"
    );
    // Own labels replace the dossier ones (no WindTerm branding, no JS body as a label).
    assert!(
        stdout.contains("About NeoTerm = Help.About"),
        "out:\n{stdout}"
    );
    assert!(!stdout.contains("WindTerm"), "brand leak:\n{stdout}");
    assert!(
        !stdout.contains("() =>"),
        "JS body leaked as a label:\n{stdout}"
    );

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--menu", "Application.ThemeList"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "[Theme list is empty]"
    );

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--menu", "Tidak.Ada"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "aksi tak dikenal harus gagal");
}

/// `--profile --saved-password` + `--save --one-key` store a reusable login in the manager.
#[test]
fn profile_saves_a_password_manager_entry_and_links_a_session() {
    let home = std::env::temp_dir().join(format!("neoterm-onekey-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("NEOTERM_MASTER_PASSWORD", "master")
            .env("NEOTERM_SAVED_PASSWORD", "rahasia")
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        run(&["--profile", "test", "--master-password", "master"])
            .status
            .success()
    );
    let output = run(&[
        "--profile",
        "test",
        "--saved-password",
        "prod",
        "--user",
        "root",
    ]);
    assert!(output.status.success(), "{:?}", output.status);

    // The blob is written, `onekeys.config` only carries the marker.
    let entries =
        std::fs::read_to_string(home.join(".neoterm/profiles/test/terminal/onekeys.config"))
            .unwrap();
    assert!(!entries.contains("rahasia"), "plaintext bocor: {entries}");
    assert!(
        entries.contains("{cipher}terminal/onekey.prod.password"),
        "{entries}"
    );
    assert!(
        home.join(".neoterm/profiles/test/terminal/onekey.prod.password")
            .exists(),
        "blob password tidak ditulis"
    );

    let output = run(&[
        "--profile",
        "test",
        "--save",
        "deploy@host.example:22",
        "--one-key",
        "prod",
    ]);
    assert!(output.status.success(), "{:?}", output.status);
    let sessions =
        std::fs::read_to_string(home.join(".neoterm/profiles/test/terminal/user.sessions"))
            .unwrap();
    assert!(sessions.contains("\"oneKey\": \"prod\""), "{sessions}");

    // An invalid entry name (it becomes a file name) is refused.
    let output = run(&["--profile", "test", "--saved-password", "../keluar"]);
    assert!(!output.status.success(), "nama tidak valid harus ditolak");
    let _ = std::fs::remove_dir_all(&home);
}

/// `--profile <name>` sticks: the next start opens it again, `NEOTERM_HOME` moves the tree.
#[test]
fn profile_choice_sticks_for_the_next_start() {
    let home = std::env::temp_dir().join(format!("neoterm-active-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("NEOTERM_HOME", &home)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        run(&["--profile", "work", "--master-password", "master"])
            .status
            .success()
    );
    // The marker records the choice; the profile itself lands under `$NEOTERM_HOME`.
    assert_eq!(
        std::fs::read_to_string(home.join("active")).unwrap().trim(),
        "work"
    );
    assert!(home.join("profiles/work/user.config").is_file());
    // With the marker in place, a plain `--profile` run reports that same profile.
    let output = run(&["--profile"]);
    assert!(output.status.success(), "{:?}", output.status);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("profil work"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let _ = std::fs::remove_dir_all(&home);
}

/// `--profile --save --password` stores the secret encrypted, not in plaintext.
#[test]
fn profile_saves_the_password_encrypted() {
    let home = std::env::temp_dir().join(format!("neoterm-menu-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .args(args)
            .output()
            .unwrap()
    };
    let output = run(&["--profile", "test", "--master-password", "master"]);
    assert!(output.status.success(), "{:?}", output.status);
    // Master password via env: `--password` must not appear in argv next to it.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("NEOTERM_MASTER_PASSWORD", "master")
        .args([
            "--profile",
            "test",
            "--save",
            "user@example.com:22",
            "--password",
            "rahasia",
            "--list",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);

    let sessions =
        std::fs::read_to_string(home.join(".neoterm/profiles/test/terminal/user.sessions"))
            .unwrap();
    assert!(!sessions.contains("rahasia"), "plaintext bocor: {sessions}");
    assert!(
        sessions.contains("{cipher}terminal/session."),
        "sessions: {sessions}"
    );
    let blob = std::fs::read_dir(home.join(".neoterm/profiles/test/terminal"))
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().ends_with(".password"));
    assert!(blob, "blob password tidak ditulis");
    let _ = std::fs::remove_dir_all(&home);
}
