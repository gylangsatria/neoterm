# Windows support — roadmap

Linux stays the primary target. Every OS-specific piece lives in
`src/platform.rs` (`#[cfg(windows)]` / `#[cfg(not(windows))]`); the rest of the
tree is shared, so one binary builds for both.

## Done (ships in 0.5.0)

| Area | Windows behavior |
|---|---|
| Display probe | `has_display()` is true, `neoterm` with no arguments opens the GUI |
| Default shell | `pwsh.exe` when it is on `PATH`, else `powershell.exe`; `$SHELL` stays on Linux |
| Home / user | `USERPROFILE`, `USERNAME`; `$NEOTERM_HOME` still overrides the data dir |
| Data dir | `%USERPROFILE%\.neoterm` (profiles, themes, `active` marker) |
| URL / hint open | `rundll32 url.dll,FileProtocolHandler <uri>` (no `cmd` parsing, so `&` in a URI cannot inject) |
| SSH `proxyCommand` | `cmd.exe /C` (`sh -c` on Linux) |
| Host keys / agent | `~/.ssh/known_hosts` under `USERPROFILE`; OpenSSH agent through the named pipe (`russh` 0.65) |
| Fonts | `%WINDIR%\Fonts`: Consolas, Cascadia Mono/Code, Courier New, Lucida Console; `seguisym.ttf` for braille, `msyh.ttc` for CJK |
| Desktop theme | `AppsUseLightTheme` and DWM `AccentColor` read with `reg query` |
| Shell history / autosuggest | PSReadLine `ConsoleHost_history.txt` |
| Paths | `short_path`, `~/` expansion, default download dir and explorer joins use `Path`, not `/` splits |
| Clipboard | `arboard` win32 clipboard; X11 primary selection stays Linux-only |
| PTY | `portable-pty` ConPTY (Windows 10 1809+) |
| CPU/MEM sparkline | `GetSystemTimes` + `GlobalMemoryStatusEx` (`src/sysmon.rs`, `/proc` stays on Linux) |
| Console window | GUI start detaches the console (`FreeConsole`); CLI modes keep stdout |
| Packages | `packaging/windows.sh` → `dist/neoterm_<ver>_win64.zip` (portable: exe + `.ico` + LICENSE + README) and `dist/neoterm_<ver>_win64_setup.exe` (NSIS ≥ 3.09, 64-bit stub, per-user `%LOCALAPPDATA%\Programs\NeoTerm`, Start Menu + optional Desktop shortcut, uninstaller, Add/Remove Programs entry) |

## Next

1. **Working directory without OSC 7** — `src/pty.rs::cwd()` reads
   `/proc/<pid>/cwd`, absent on Windows. Add a native fallback
   (`NtQueryInformationProcess`) or a shell-integration prompt that emits OSC 7.
2. **Font lookup** — replace the fixed family→file table with DirectWrite
   enumeration, and pass the collection index for `.ttc` (msyh, msgothic).
3. **Desktop accent coverage** — when Windows picks the accent from the wallpaper
   the `AccentColor` value is absent; fall back to `ColorizationColor`.
4. **CI** — add a `windows-latest` job (`cargo build`, `cargo test`,
   `--dump` smoke). `HOME`-based CLI tests already set `USERPROFILE`;
   tests that need Unix semantics (`chmod`, `sh`, `nc`, `/proc`) are gated.
5. **Toolchain doc** — MSVC Build Tools (C compiler for `rquickjs-sys` and
   `ring`), NASM for `ring` on x86_64-msvc.
6. **Packaging polish** — embed the `.ico` in the exe resource (shortcuts carry
   the icon today, Explorer shows the generic one), add a manifest (DPI/version),
   and sign the installer so SmartScreen stays quiet.
7. **Key defaults** — review xterm-style bindings against Windows Terminal habits
   (Ctrl+C with a selection, Ctrl+Shift+V).
8. **Data dir convention** — decide whether `%APPDATA%\neoterm` should replace
   `%USERPROFILE%\.neoterm`.
9. **`ProxyCommand` coverage** — the Unix test drives `exec nc %h %p`; add a
   Windows-native relay test for the `cmd.exe /C` path.

## Verify

On Linux (cross-build + headless smoke under Wine):

```bash
rustup target add x86_64-pc-windows-gnu
cargo build --target x86_64-pc-windows-gnu   # needs a mingw gcc + headers for ring/rquickjs-sys
cargo test --target x86_64-pc-windows-gnu --no-run
```

Wine needs `WINEDLLPATH` pointing at a directory with both `x86_64-unix` and
`x86_64-windows` wine DLLs, `WINEDATADIR` for `nls/`, and `zlib1.dll` from
`libz-mingw-w64` in the prefix `system32`.

Results on 2026-12-28 (mingw gcc 13, wine 10, `x86_64-pc-windows-gnu`):

- `cargo build --target x86_64-pc-windows-gnu` — clean (same 9 pre-existing
  warnings as Linux).
- `cargo test --target x86_64-pc-windows-gnu` executed under Wine: lib 148/148,
  `menu` 5/5, `script` 3/3, `sftp` 6/6, `ssh` 14/14, `telnet` 2/2.
- Headless CLI smoke, 10 runs, diffed against the Linux build (output + exit
  code + written profile tree): `--version`, `--dump`, `--theme [--list]`,
  `--menu` (known + unknown action), `--statusbar` (JSON, `--lang id`,
  `--cols/--rows`), `--script` (roots, `--action`, `--eval`, `--keymap`),
  `--replay`, and `--profile` flows (init, save, list, one-key, plain) —
  22/22 identical every run.
- Not covered under Wine: GUI window (no display; `set_fonts`/OpenGL path) and
  ConPTY (`--record` fails with os error 232 — Wine has no ConPTY). Verify both
  on a real Windows machine with `cargo build --release`, `neoterm`, and
  `neoterm --record --timeout 2000 -- cmd /c echo hi`.
- Packaging: `packaging/windows.sh all` (mingw strip, makensis 3.10) →
  `neoterm_0.5.0_win64.zip` (9.8 MB) and `neoterm_0.5.0_win64_setup.exe` (7.4 MB).
  Under Wine 10: setup `/S` installs to `%LOCALAPPDATA%\Programs\NeoTerm` with
  Start Menu/Desktop shortcuts and the Add/Remove Programs keys; the installed
  `neoterm.exe --dump` prints `526 actions / 269 options`; `uninstall.exe /S`
  removes files, shortcuts and registry. The portable exe passed a 9-case CLI
  smoke 3× (exit 0). The installer is `Target amd64-unicode` (64-bit only, like
  the app); a 32-bit NSIS stub cannot run on a 64-bit-only Wine prefix.
  The exe imports only DLLs Windows ships (no libgcc/vcruntime), checked by
  `packaging/windows.sh` via `objdump -p`.

On Windows:

```bash
cargo build --release
cargo test
./target/release/neoterm --dump
./target/release/neoterm          # GUI with PowerShell
```
