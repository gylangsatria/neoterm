# Windows support — roadmap

Linux stays the primary target. Every OS-specific piece lives in
`src/platform.rs` (`#[cfg(windows)]` / `#[cfg(not(windows))]`); the rest of the
tree is shared, so one binary builds for both.

## Done (initial port)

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

## Next

1. **Working directory without OSC 7** — `src/pty.rs::cwd()` reads
   `/proc/<pid>/cwd`, absent on Windows. Add a native fallback
   (`NtQueryInformationProcess`) or a shell-integration prompt that emits OSC 7.
2. **CPU/MEM sparkline** — `src/sysmon.rs` reads `/proc`; wire `GetSystemTimes`
   and `GlobalMemoryStatusEx` behind `platform`.
3. **Font lookup** — replace the fixed family→file table with DirectWrite
   enumeration, and pass the collection index for `.ttc` (msyh, msgothic).
4. **Desktop accent coverage** — when Windows picks the accent from the wallpaper
   the `AccentColor` value is absent; fall back to `ColorizationColor`.
5. **Tests** — integration tests that set `HOME`, spawn `sh` or read `/proc`
   (`tests/menu.rs`, `tests/ssh.rs`, `src/pty.rs`) need `#[cfg(unix)]` gates or
   Windows equivalents; add a `windows-latest` CI job.
6. **Toolchain doc** — MSVC Build Tools (C compiler for `rquickjs-sys` and
   `ring`), NASM for `ring` on x86_64-msvc.
7. **Packaging** — `.ico`, MSI (`cargo-wix`) or Inno Setup; keep the console
   subsystem so `--dump` / `--ssh` / `--sftp` print, or split `neoterm-gui.exe`.
8. **Key defaults** — review xterm-style bindings against Windows Terminal habits
   (Ctrl+C with a selection, Ctrl+Shift+V).
9. **Data dir convention** — decide whether `%APPDATA%\neoterm` should replace
   `%USERPROFILE%\.neoterm`.

## Verify

On Linux (cross-check of the Windows-only module):

```bash
rustup target add x86_64-pc-windows-gnu
cargo check --target x86_64-pc-windows-gnu   # needs a mingw gcc for ring/rquickjs-sys
```

On Windows:

```bash
cargo build --release
cargo test
./target/release/neoterm --dump
./target/release/neoterm          # GUI with PowerShell
```
