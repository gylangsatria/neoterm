//! M4: CLI smoke test for the script engine (no server, no GUI).

/// `--script` must report 17 root objects and run dossier actions.
#[test]
fn cli_script_lists_roots_and_runs_actions() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--script"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("17 objek script"), "out:\n{stdout}");
    assert!(stdout.contains("text (111 member)"), "out:\n{stdout}");
    assert!(stdout.contains("filer (36 member)"), "out:\n{stdout}");

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--script", "--action", "Application.ThemeList"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "[Theme list is empty]");

    // `--eval` uses the same object graph; `arg()` mimics Qt's `%1` extension.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--script", "--eval", "qsTr('Window %1x%2').arg(3).arg(4)"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "Window 3x4");
}

/// M6: `--statusbar` runs each button `init` with the given host snapshot.
#[test]
fn cli_statusbar_renders_buttons_from_a_config() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args([
            "--statusbar", "--cols", "120", "--rows", "40", "--mode", "Remote", "--protocol", "SSH",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "40x120 | Remote | SSH | Connected"
    );

    // Custom config: hidden buttons are dropped, other `init`s still run.
    let path = std::env::temp_dir().join(format!("neoterm-sb-{}.json", std::process::id()));
    std::fs::write(
        &path,
        r#"[
            { "type": "button", "text": "a" },
            { "type": "button", "text": "b", "init": "(b) => { b.visible = false; }" },
            { "type": "button", "init": "(b) => { b.text = view.keyMode; }" },
        ]"#,
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--statusbar", "--file", path.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(output.status.success(), "{:?}", output.status);
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "a | Local");
}

/// `--lang id` switches `qsTr` in the bundled statusbar; elsewhere the strings stay English.
#[test]
fn cli_language_switches_the_statusbar_text() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--statusbar", "--lang", "id", "--protocol", "SSH"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "24x80 | Lokal | SSH | Terhubung"
    );

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--statusbar", "--lang", "en", "--protocol", "SSH"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "24x80 | Local | SSH | Connected"
    );

    // A full locale string counts as Indonesian too, not just the bare `id` code.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_neoterm"))
        .args(["--statusbar", "--lang", "id_ID.UTF-8", "--json"])
        .output()
        .unwrap();
    let buttons = String::from_utf8_lossy(&output.stdout).to_lowercase();
    assert!(buttons.contains("terhubung"), "out:\n{buttons}");
}
