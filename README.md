# NeoTerm

A WindTerm-style terminal multiplexer rebuilt from scratch in Rust — not a fork,
not a copy of any asset. Behavioral specifications come from the clean-room
dossier in [`rework/`](rework/README.md); the execution plan lives in
[`rework/ROADMAP.md`](rework/ROADMAP.md). Release notes: [`CHANGELOG.md`](CHANGELOG.md).

Version 0.5.0 (pre-1.0: usable, but not production-stable yet).

## Screenshots

![NeoTerm window with the sidebar, tabs and the CPU/MEM statusbar](docs/screenshot-window.png)

![About dialog](docs/screenshot-about.png)

![Lock screen](docs/screenshot-lock.png)

## Status

Milestones M0–M1.4 are done; the GUI is usable with a local shell:

| Area | State |
|---|---|
| Terminal engine (`alacritty_terminal`) | grid, reflow, scrollback, alt-screen, wide chars, 256 colors |
| Local PTY (`portable-pty`) | spawn shell, resize, read/write bytes |
| SSH (`russh`) | password/key/agent auth (encrypted keys via `session.keyPassphrase`), jump hosts, keepalive, host keys, `session.proxyCommand`, `ssh.agentForwarding`, `Terminal.ReconnectSession` |
| Renderer (`egui`/`eframe`, OpenGL via `glow`) | per-run fg/bg/underline/strike/inverse, cursor, CJK via fontconfig; glyph runs become egui galleys, atlased and drawn by the GPU. Frames are event-driven: the PTY/SSH/telnet reader threads wake the window (`Screen::set_wake`) instead of a fixed 60 fps poll, so heavy output paints straight away and an idle window stops rendering; Help → About shows the live `OpenGL <version> · <driver>` string |
| Keyboard input | Ctrl/Alt, application-mode arrows, F1–F12, bracketed paste, `Shift`+arrow extends a text selection (xterm-style; `Ctrl+Shift+C` copies it), `Tab` completes local folder names (a unique match gets a trailing `/`, multiple matches fill the shared prefix and pop a list), `Ctrl+Shift+H` labels regex hints, `Ctrl+Enter` opens a new line in the shell prompt instead of running it (`terminal.ctrlEnterNewline`) |
| Mouse | SGR/X10 reporting (click, drag, wheel), selection (drag, word, line, Shift-drag, autoscroll) auto-copied on select into primary + clipboard (`text.autoCopySelection`), right-click pastes, `Ctrl+Shift+C` / `Ctrl+Shift+V`, `Ctrl+click` opens OSC 8 links and runs regex hints |
| Regex hints | `data/hints.json` regex rules (`url`/`path` → `xdg-open`, `ipv4`/`email` → clipboard; `<NEOTERM_HOME>/hints.json` overrides the bundled set) mark any visible text. `Ctrl+Shift+H` labels up to 36 matches (`a`…`0`) and the label key runs the action, `Esc` leaves, any other key still reaches the shell; `Ctrl+hover` shows the match and `Ctrl+click` runs it (gated by `terminal.hotSpot`). Matching uses alacritty's linear-time `RegexSearch`, so a hostile pattern cannot backtrack-blow-up, and a broken rule is a startup error, not a silent miss |
| Autosuggestion | fish-style ghost text after the caret: the newest command from this run or `~/.bash_history` (`~/.zsh_history` when `SHELL` ends in `zsh`) that extends what is typed so far. `End`/`Right` takes it, and a key that moves the caret somewhere the app cannot see hides it until the next `Enter`. Only echoed lines are remembered, so a password prompt (echo off) never enters the history |
| Scrollback & search | draggable scrollbar driven by `display_offset`, `Ctrl+Shift+F` regex search with wrap-around |
| Sessions & secrets | JSON profiles under `$NEOTERM_HOME/profiles/<name>/` (default `~/.neoterm`), `--profile`, master password = PBKDF2-HMAC-SHA256 + AES-256-CBC, lock screen (`--window --lock`) |
| Script engine | QuickJS (`rquickjs`) + all 17 root objects from `out/script_api.json`; 480 dossier actions + keymaps (regex `keys`) run unmodified (`--script`) |
| SFTP | filer list + transfer queue (`russh-sftp`), upload/download/stat/remove/mkdir/rename/chmod, resume + recursive folders, progress/pause/cancel, remote pane (`--sftp`) |
| Telnet | RFC 854 subset (no external lib): `SGA`/`ECHO`/`TTYPE`/`NAWS` negotiation, IAC unescaping (`--telnet`) |
| Tabs & panes | script-free tabs (`Ctrl+Shift+T` new / `Ctrl+Shift+W` close, `Ctrl+Tab` next / `Ctrl+Shift+Tab` previous, wrapping) with per-tab title/grid, the git branch of each pane’s cwd shown after the directory (`~/P/neoterm (nightly)`, read from `.git/HEAD`, detached HEAD = short hash; the cwd is OSC 7 or `/proc/<pid>/cwd`), a right-click menu (duplicate / rename / move left / move right / close) and drag-to-reorder; the toolbar `+` opens a new shell tab in the active window (an SSH/telnet window opens the New Session dialog instead, same as the sidebar); **split panes** (`src/panes.rs` layout tree: `Ctrl+Shift+E`/`O` split right/down, `Ctrl+Shift+X` close, drag the gutter to resize, View → Pane for zoom/kill/select/swap/rename); statusbar written in JS from `data/statusbar.json` (`--statusbar`) with a CPU/MEM sparkline on its right that follows the active tab (`src/sysmon.rs`: local `/proc` on Shell/Telnet, SSH exec sampling on SSH, host shown in the label) |
| Sidebar (WindTerm-style) | resizable left panel (`Ctrl+Shift+B`, View → Filer): Sessions (protocol list: Shell/SSH/Telnet, New/Edit/Delete dialog), Explorer (live `cwd` listing; `＋`/file icons create a folder or file, right-click a row to rename or delete) and Remote (SFTP pane for SSH entries with “Jelajah file remote lewat SFTP”: open a folder, download a file to a folder picked in a native dialog, upload with `Choose a file…`, `＋` new folder, right-click for download/rename/delete), plus History (shell history, click to re-run); `NEOTERM_SIDEBAR=0` hides it |
| Window zoom | whole-window scale (`Ctrl`+`+`/`Ctrl`+`-`/`Ctrl`+`0`, `Ctrl`+wheel, View → Zoom), saved as `text.zoomFactor` in the profile; `NEOTERM_ZOOM=1.5` overrides it for one run |
| Settings dialog | Tools → Settings (`--settings`): font size/family, scrollback, wheel lines, idle relock, shell program + working directory, UI language and seven behaviour toggles with rebindable shortcuts — saved to `user.config` |
| UI language | English + Bahasa Indonesia (`application.language`); picked in Tools → Settings, default from `LC_ALL`/`LC_MESSAGES`/`LANG`, `--lang id` / `NEOTERM_LANG=id` for one run, and `qsTr` in `data/statusbar.json` follows it |
| Password manager | Per-profile saved logins (`terminal/onekeys.config`, sealed like session passwords): Tools → Password Manager or the sidebar key icon; sessions pick one with `session.oneKey` instead of an inline password |
| Profiles | Tools → Profiles lists the profiles, switches to one in place, creates a new one (optional master password) and deletes with confirmation — no CLI needed; the last switch is remembered in `<root>/active` |
| Command palette | `Ctrl+Shift+P` (or Tools → Command palette) filters the 526 registry actions by id/text and runs the selection with Enter |
| Data registry | 526 actions + 269 options from the dossier (`--dump`) |
| Windows | one binary for Linux and Windows: `src/platform.rs` swaps shell (`pwsh.exe`/`powershell.exe`), home, fonts, desktop theme, URI opener and CPU/MEM counters; `packaging/windows.sh` builds the portable zip and NSIS installer. Status, gaps and roadmap: [`docs/windows-support.md`](docs/windows-support.md) |

Not there yet: docked panes, triggers/applets, ZMODEM, serial. Full list and
cut list in ROADMAP §1.

## Build & run

Requires Rust ≥ 1.85 (edition 2024; `rquickjs` needs 1.87) and a graphical session (X11/Wayland on Linux, DWM on Windows). Windows builds need the MSVC C toolchain plus NASM for `ring`; the port status and gaps are tracked in [`docs/windows-support.md`](docs/windows-support.md).

```bash
cargo build --release
cargo test                          # 182 tests, no framework

./target/release/neoterm            # no arguments = open the GUI window (login shell)
./target/release/neoterm --settings # open the window with the Settings dialog
./target/release/neoterm --version                      # 0.5.0
./target/release/neoterm --window                       # login shell ($SHELL)
./target/release/neoterm --window -- vim file.txt       # any program
./target/release/neoterm --window --lock -- tmux        # lock screen first
```

Headless verification (used by tests/CI):

```bash
neoterm --dump                                      # 526 actions / 269 options
neoterm --replay corpus.bin --cols 80 --rows 24     # render recorded bytes
neoterm --record --input keys --timeout 3000 -- htop # run + dump the screen
```

Windows packages (portable zip + NSIS installer, cross-built or native):

```bash
packaging/windows.sh all        # -> dist/neoterm_<ver>_win64.zip, dist/neoterm_<ver>_win64_setup.exe
packaging/windows.sh installer  # installer only (needs makensis / NSIS 3)
```

**Windows: turn Smart App Control off first.** Smart App Control (Windows 11)
blocks every unsigned executable, and the artifacts above are unsigned by
default. With it left on, running `neoterm_<ver>_win64_setup.exe`, the portable
`neoterm.exe` or an installed shortcut fails with "This app can't run on your
PC", and the installer is stopped before it starts. There is no per-app
allowlist, so either:

1. **Turn Smart App Control off before installing** — Settings → Privacy &
   security → Windows Security → App & browser control → Smart App Control
   settings → Off, then run the installer (or the portable exe). Windows will
   not turn it back on without a reset or reinstall of Windows; that is a
   Windows rule, not a NeoTerm one.
2. **Use a signed build** — set `NEOTERM_SIGN_CERT` + `NEOTERM_SIGN_PASSWORD`
   (Authenticode PFX from a public CA; a self-signed certificate does not
   count) or `NEOTERM_SIGN_CMD`, and `packaging/windows.sh` signs
   `neoterm.exe`, the setup and its uninstaller; those run with Smart App
   Control still on.

Details: [`docs/windows-support.md`](docs/windows-support.md#smart-app-control).

Sessions and secrets (M3):

```bash
neoterm --profile --master-password P          # set master password for profile "default"
neoterm --profile work --save user@host:2222   # profile "work" (now also the GUI's profile)
neoterm --profile --list                       # uuid, label, user@host:port
neoterm --window --lock -- tmux                # lock screen; unlock with NEOTERM_MASTER_PASSWORD
```

Data lives under `$NEOTERM_HOME` (default `~/.neoterm`): profiles, themes and the
`active` marker naming the profile the GUI should open next.

A non-empty `NEOTERM_MASTER_PASSWORD` that matches the profile unlocks at startup;
a profile with a master password shows the lock screen anyway (the CLI is not needed),
otherwise the lock screen asks for it interactively. The password is read from the
environment, never from `argv`.

Password manager (one login per profile, reusable across sessions):

```bash
NEOTERM_SAVED_PASSWORD=P neoterm --profile --saved-password prod --user root
neoterm --profile --save deploy@host --one-key prod   # session logs in with "prod"
neoterm --profile                                      # list: "password  prod  root"
```

Entries live in `terminal/onekeys.config` with the same `{cipher}terminal/onekey.<name>.password`
blob scheme as sessions, so the same master password unlocks both. In the GUI the
manager is Tools → Password Manager (or the sidebar key icon) and the session dialog
has a `Use saved password` picker; renaming an entry unlinks sessions that point at it.

Script engine and SFTP (M4/M5), statusbar and telnet (M6/M7):

```bash
neoterm --script                                    # list the 17 root objects
neoterm --script --action Application.ThemeList      # run one dossier action
neoterm --script --keymap gg                         # match a keymap and run its script
neoterm --script --eval "text.caretPosition"         # raw JS, same object graph

neoterm --sftp host --ls /                          # list a remote directory
neoterm --sftp host --get /etc/hosts ./hosts        # download
neoterm --sftp host --put ./hosts /tmp/hosts        # upload

neoterm --telnet host:23                            # telnet session (no external lib)
neoterm --telnet host --dump --timeout 500           # capture the grid as text

neoterm --statusbar                                  # statusbar buttons as one line
neoterm --statusbar --cols 120 --rows 40 --mode Remote --protocol SSH --json
neoterm --statusbar --file bar.json                  # render your own config
```

The statusbar is JS, not Rust: `data/statusbar.json` is an array of
`{type, init}` and every `init` receives a `button` object (`docs/02` §3). The
line updates live in the GUI every 500 ms from the real window size; each tab is
cell count for `window.columns`/`window.rows`.

The object graph follows `rework/out/script_api.json` names verbatim; every member
that is not implemented yet resolves to a harmless stub, so old scripts do not
throw. Keymap `keys` are matched with QuickJS `RegExp` (no extra regex crate).

`NEOTERM_SNAPSHOT=out.ppm neoterm --window` writes one PPM frame and exits
(`NEOTERM_SNAPSHOT_FRAME=N` picks the frame), so the renderer can be checked
without a host screenshot tool. `NEOTERM_SESSION_FORM`, `NEOTERM_PASSWORDS_DIALOG`,
`NEOTERM_PASSWORD_FORM` and `NEOTERM_PROFILES_DIALOG` open those dialogs (and the
password entry form) at startup for the same purpose; `NEOTERM_ABOUT=1` opens
Help → About and `NEOTERM_HINTS=1` starts in hint mode.

Window zoom is View → Zoom (Zoom In / Zoom Out / Reset Zoom), `Ctrl`+`+` /
`Ctrl`+`-` / `Ctrl`+`0`, or `Ctrl`+wheel over the grid; the factor is saved as
`text.zoomFactor` in the profile, and `NEOTERM_ZOOM=1.5` overrides it for one run.

Everything else lives in Tools → Settings (or `neoterm --settings`), which writes
the WindTerm option names straight into `user.config`:

| Setting | `user.config` key |
|---|---|
| Font size / family | `text.fontSize`, `text.fontFamily1` (resolved with `fc-match`, monospace only) |
| Scrollback lines | `window.scrollbackLimit` (applied to every open tab at once) |
| Wheel scroll lines | `window.mouseWheelScrollLines` |
| Idle relock | `application.lockScreenTimeout` (0 = off) |
| Shell program / cwd | `shell.target`, `process.workingDirectory` (new tabs; `~` is expanded) |
| Behaviour toggles + shortcuts | `text.caretBlink`, `text.autoCopySelection`, `terminal.mouseTracking.middleClick`, `terminal.hotSpot`, `terminal.altScreen.pasteDialog`, `terminal.ctrlEnterNewline`, `application.showSidebar` and `keymaps.<key>` |
| Language | `application.language` (`en`, `id`; also accepts `id_ID.UTF-8`, `in`) |

The shortcut column is rebindable: `Set` then press the combo (any of Ctrl/Alt/Shift
plus a key), `Clear` writes an empty value so the binding stays off. Defaults are
`Ctrl+Shift+U/Y/J/K/L` plus the sidebar on `Ctrl+Shift+B`. `Save` persists to the
profile, `Cancel` restores what was open before the dialog.

The language picker (`Bahasa` in the dialog) switches the GUI immediately and is
saved as `application.language`; without that key the process locale decides
(`LC_ALL`/`LC_MESSAGES`/`LANG`, e.g. `id_ID.UTF-8`). `neoterm --window --lang id`
and `NEOTERM_LANG=id` override it for one run only. Adding a language means one
column in `EN_ID` (`src/lang.rs`) plus a variant in `Lang`.

## Regex hints

`data/hints.json` is a JSON5 array of `{name, pattern, action}`; `action` is
`open` (`xdg-open`, for URLs and paths) or `copy` (clipboard). Drop a
`hints.json` in `$NEOTERM_HOME` to replace the bundled url/path/ipv4/email set:

```json
[
  { "name": "url", "pattern": "https?://[^\\s\"'<>]+", "action": "open" },
  { "name": "jira", "pattern": "PROJ-\\d+", "action": "copy" }
]
```

`Ctrl+Shift+H` boxes every match on screen and tags it with a label (`a`…`z`,
then `0`…`9`); pressing a label opens/copies that match and `Esc` leaves, while
any other key still reaches the shell. Without hint mode, `Ctrl+hover` shows the
match under the pointer and `Ctrl+click` runs it — the same gesture that opens
OSC 8 links, gated by `terminal.hotSpot`. Patterns go through alacritty's
`RegexSearch` (regex-automata, linear time), so a catastrophic-backtracking
pattern cannot stall the UI, and a rule that does not compile is reported at
startup instead of silently matching nothing.

## Layout

| Path | Contents |
|---|---|
| `src/data.rs` | JSONC loader + action/option/script-api registry (bundled via `include_str!`) |
| `src/git.rs` | Git branch for a pane header: reads `.git/HEAD` (no `git` subprocess) |
| `src/hints.rs` | regex hint rules (`data/hints.json` + `<root>/hints.json`), validated with `RegexSearch` |
| `src/lang.rs` | UI languages (`Lang`) + the `EN_ID` string table behind `t`/`pairs` |
| `src/term.rs` | `Screen` wrapper: feed, resize, scroll, mode, selection, cursor |
| `src/pty.rs` | local PTY session + reader thread |
| `src/ssh.rs` | SSH session (russh): auth, PTY, jump hosts, host keys |
| `src/script.rs` | QuickJS engine, `script_api` object graph, action/keymap runner |
| `src/sftp.rs` | SFTP client + sequential transfer queue |
| `src/telnet.rs` | telnet codec (RFC 854 subset) + session on `TcpStream` |
| `src/statusbar.rs` | script statusbar: config items → JS `init` → `Button` |
| `src/session/store.rs` | profiles, saved sessions (JSON), PBKDF2 + AES-256-CBC secrets |
| `data/keymaps.json` | NeoTerm's own keymap data (no WindTerm assets) |
| `data/hints.json` | NeoTerm's own regex hint rules (url, path, ipv4, email) |
| `data/statusbar.json` | NeoTerm's own statusbar config (JS `init` per button) |
| `src/ui.rs` | egui renderer, tabs, keyboard encoder, mouse/clipboard, lock screen |
| `rework/` | WindTerm dossier + `ROADMAP.md` + `out/*.json` data |
| `packaging/` | `.deb`/`.AppImage` build + `clean.sh`, `.desktop`, AppStream XML, SVG + PNG icon |

Release history lives in [`CHANGELOG.md`](CHANGELOG.md).

## Packaging

`.deb` (Debian/Ubuntu/elementary) and `.AppImage` (any glibc x86_64 distro) are
built by one script; output lands in `dist/`.

```bash
packaging/package.sh all          # build release, then .deb + .AppImage
packaging/package.sh deb          # .deb only
packaging/package.sh appimage --no-build   # reuse target/release/neoterm
sudo dpkg -i dist/neoterm_0.5.0_amd64.deb  # install (deps resolved from ldd)
chmod +x dist/neoterm_0.5.0_x86_64.AppImage && ./dist/neoterm_0.5.0_x86_64.AppImage
```

The `.deb` `Depends:` line is derived from `ldd` + `dpkg -S` (plus the winit/glow
libraries that are `dlopen`ed at runtime, which `ldd` cannot see), and installs
`/usr/bin/neoterm`, a `.desktop` entry, SVG + 256px PNG icons and AppStream
metadata. The AppImage bundles the binary plus `AppRun`, `.desktop`, `.DirIcon`
(PNG) and metadata; `appimagetool` is downloaded once into `packaging/.cache/`
and run through `APPIMAGE_EXTRACT_AND_RUN` so it works without FUSE. The script
verifies both artifacts at the end (extracts the `.deb`, runs the binary inside,
validates the `.desktop` and AppStream files).

## Cleanup

Build caches and temporary files pile up (`target/` alone reached 23 GB here).
`packaging/clean.sh` removes them and nothing else:

```bash
packaging/clean.sh --dry-run   # preview what would go, with sizes
packaging/clean.sh             # remove target/, packaging/build/, packaging/.cache/, /tmp/neoterm-*
packaging/clean.sh --dist      # also drop dist/ (release artifacts; rebuild with package.sh)
```

It only touches explicit paths under the repo and this user's `neoterm-*` dirs
in `$TMPDIR`; `src/`, `data/`, `rework/` and tracked files are never removed.
`target/` holds the compiled binary, so the next `cargo build --release` starts
from scratch (crate dependencies stay cached in `~/.cargo`).

## License

MIT — see [`LICENSE`](LICENSE).

The WindTerm dossier under `rework/` is the result of read-only observation. No
WindTerm asset, icon, locale file, or binary is copied into this repository;
terminal definitions are derived from `terminfo`/`ncurses`. Only names and
contracts observed in `rework/out/` are reused.

