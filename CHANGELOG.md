# Changelog

All notable changes to NeoTerm. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning follows [SemVer](https://semver.org/).

## [Unreleased]

### Added

- **Windows code signing hook** — `packaging/windows.sh` signs `neoterm.exe`,
  the NSIS setup and the generated uninstaller when `NEOTERM_SIGN_CERT`
  (+ `NEOTERM_SIGN_PASSWORD`) or `NEOTERM_SIGN_CMD` is set, using `signtool` or
  `osslsigncode`. That is what Windows Smart App Control requires: unsigned
  binaries are blocked, and a certificate from a public CA is the only way
  through. Without a certificate the build stays unsigned and says so. README
  and `docs/windows-support.md` now spell out that Windows 11 users have to
  turn Smart App Control off before installing an unsigned build (or build with
  a signed certificate), and that turning it back on needs a Windows reset.

## [0.5.0] — 2026-12-28

### Added

- **Windows support (initial)** — OS-specific pieces moved to `src/platform.rs`
  with a `#[cfg(windows)]` implementation, Linux behavior unchanged: display
  probe, default shell (`pwsh.exe` / `powershell.exe`), `USERPROFILE` /
  `USERNAME` for home, user and data dir, URI opener via `rundll32`
  (`url.dll,FileProtocolHandler`), SSH `proxyCommand` through `cmd.exe /C`,
  fonts from `%WINDIR%\Fonts` (Consolas/Cascadia, `seguisym.ttf` braille,
  `msyh.ttc` CJK), desktop dark mode + accent from the registry, PSReadLine
  history for autosuggest, SSH agent through the OpenSSH named pipe, CPU/MEM
  sparkline from `GetSystemTimes` / `GlobalMemoryStatusEx`, and separator-safe
  local paths. Tests that need Unix semantics (`chmod`, `sh`, `nc`) are gated;
  `HOME`-based CLI tests also set `USERPROFILE`. Roadmap and known gaps:
  `docs/windows-support.md`.
- **Windows packages** — `packaging/windows.sh` builds a portable zip
  (`neoterm_<ver>_win64.zip`) and an NSIS setup (`neoterm_<ver>_win64_setup.exe`,
  per-user install, Start Menu/Desktop shortcuts, uninstaller, Add/Remove
  Programs entry). The GUI start detaches the console window; CLI modes keep
  stdout.

### Fixed

- **Windows window hung on close ("Not responding")** — `LocalSession::drop`
  joined the reader thread while the pty master was still open; ConPTY only
  breaks the output pipe once `ClosePseudoConsole` runs, so the join never
  returned and the window stayed behind until the process was killed. The
  pty is now closed before the join and the wait is capped at one second, so
  a reader that never sees EOF (a live grandchild holding the slave on Unix,
  a wedged ConPTY host on Windows) cannot block the close. Closing an SSH tab
  bounds its `disconnect` handshake to half a second for the same reason.

## [0.4.8] — 2026-12-22

### Added

- **Ctrl+Enter opens a new line in the shell prompt** — it used to be sent as a
  plain `\r`, so it ran the command instead of starting another line. The shell
  now gets a newline it keeps in its edit buffer: a bracketed paste when the
  shell negotiates that mode (bash, fish, zsh) and `Ctrl+V` + LF quoted-insert
  otherwise. Full-screen apps keep `\r`. Controlled by
  `terminal.ctrlEnterNewline` (default on) and the "Ctrl+Enter opens a new line"
  toggle in Tools → Settings, rebindable like the other behaviour toggles.

## [0.4.7] — 2026-12-14

### Fixed

- **Progress bars and spinners showed as tofu boxes** — `docker compose pull`
  draws its bar and spinner with the braille block (`U+2800–U+28FF`), which
  neither the configured monospace font nor the bundled fallbacks carry, so
  every cell came out as the replacement square. The font stack now appends a
  system font that covers braille (monospace from fontconfig first, e.g.
  FreeMono or DejaVu Sans), so the bar fills its cells again.

## [0.4.6] — 2026-12-08

### Fixed

- **Scrolling the sidebar scrolled the terminal too** — the wheel was read from
  the window-wide `raw_scroll_delta`, so the session list, the Explorer and the
  SFTP pane moved the terminal's scrollback along with their own list. The wheel
  now only counts while the pointer is over the pane, which also stops a split
  that is not focused from scrolling the focused one.
- **Typing while scrolled back left the echo off screen** — a keystroke reached
  the shell but the viewport kept its old offset, so the prompt answered where
  nothing could be seen. Any input sent to the session now returns the viewport
  to the bottom first; output alone still leaves the scrollback where it is.

## [0.4.5] — 2026-12-08

### Fixed

- **Window went "Not Responding" while the cwd sat on a slow disk** — the pane
  resolved its git branch on every frame (a `canonicalize` plus one `stat` per
  path component, for every tab and every pane), so a disk that spun down or a
  hung mount stalled the render thread and the window stopped answering the
  window manager until it offered to force-quit. The branch is cached per pane
  again and re-read at most every 500 ms — a `git switch` still shows up on its
  own, without paying a filesystem round trip per frame.
- **Closing one shell closed every tab** — `update` sent `ViewportCommand::Close`
  as soon as the active pane's shell exited, so a shell that died on its own (or
  a plain `exit`) dropped the other tabs with it. It now closes that tab; the
  window only goes when the last tab does.
- **The last tab closing crashed the process** — the ✕ on the last tab, and a
  shell that exited on its own, emptied the tab list while later code (and the
  next frame) still indexed it, so the app died on an out-of-bounds panic with
  nothing on screen. `update` now stops as soon as no tab is left.
- **A crash left no trace** — panics only reached stderr, which is discarded when
  the window is launched from the menu, so a sudden exit could not be diagnosed
  afterwards. `$NEOTERM_HOME/neoterm.log` now keeps the panic message and the
  source location, one line per crash.

## [0.4.4] — 2026-12-07

### Added

- **GPU rendering, event-driven frames** — the renderer was already egui/eframe on
  OpenGL (`glow`); what was missing for "heavy output, low latency" was the frame
  source. The PTY/SSH/telnet reader threads now wake the window through
  `Screen::set_wake` (armed per pane by `TermApp::arm_wake`), so new bytes paint on
  the next frame instead of the next 16 ms tick, and an idle window no longer
  re-renders at 60 fps (the remaining `request_repaint_after` only serves the cursor
  blink and the 500 ms statusbar). Help → About shows the live
  `OpenGL <version> · <driver>` string read from the current GL context.
- **Regex hints** — `data/hints.json` (overridable by `$NEOTERM_HOME/hints.json`)
  marks any visible text that matches a regex: `url`/`path` open through
  `xdg-open`, `ipv4`/`email` go to the clipboard. `Ctrl+Shift+H` labels up to 36
  matches and the label key runs the action, `Esc` leaves, other keys still reach
  the shell; `Ctrl+hover`/`Ctrl+click` work without hint mode (gated by
  `terminal.hotSpot`, and an OSC 8 link under the pointer still wins). Matching
  reuses alacritty's `RegexSearch` (linear-time regex-automata), compiled once per
  rule set; a rule that does not compile is a startup error, not a silent miss.
- **Autosuggestion** — the app follows the line it sends to the shell, so it can offer the
  newest matching command (this run first, then the shell history file) as dim ghost text
  after the caret; `End`/`Right` takes it. A line is only remembered when the shell echoed
  it back, so a password prompt (echo off) never enters the history, and any key that moves
  the caret out of view (arrows, `Ctrl+A`, a shell-side `Tab`) hides the ghost until the
  next `Enter` instead of guessing. The history file is re-read at most every 2 s while
  something is typed, newest 2000 lines.

## [0.4.3] — 2026-12-06

### Added

- **Statusbar system stats** — a CPU/MEM sparkline sits at the right end of the
  status line, opposite the JS-driven `41x136 | Local | Shell | Connected` text.
  It follows the active tab: local `/proc` on Shell/Telnet, and on SSH a worker
  runs `cat /proc/stat; cat /proc/meminfo` through an exec channel (1 s interval,
  2 s timeout) and sends the dump back to the UI without blocking repaints. SSH
  labels carry the peer host (`server CPU`), local labels stay `CPU`/`MEM`. The
  ring holds 60 samples (`src/sysmon.rs`), with no new dependencies.
- `Session::sysmon_peer` and `Session::spawn_sysmon` let a transport publish
  remote stats; PTY and Telnet keep the local source.

## [0.4.2] — 2026-12-05

### Fixed

- **Arrow keys and Tab stole focus into the sidebar** — the terminal's egui focus
  filter was inverted (`tab` / `horizontal_arrows` / `vertical_arrows` / `escape`
  set to `false`, which is the "let focus move away" value) and `request_focus` ran
  *after* `set_focus_lock_filter`, rebuilding the widget with the default filter
  every frame. So Shift+arrow in the grid moved widget focus onto a sidebar button,
  which looked clicked. The filter booleans are now `true` and focus is requested
  before the lock, so the grid keeps the keyboard.

### Added

- **Shift+arrow text selection** — Shift+Left/Right/Up/Down extends a selection
  from the cursor (xterm-style), wrapping across lines and clamped to the visible
  rows; the key never reaches the PTY. `Ctrl+Shift+C` copies it. It is stored as
  absolute grid points (`Screen::select_points`) so scrolling does not drift the
  anchor, and a mouse click drops the anchor.
- **Ctrl+Tab switches tabs** — `Ctrl+Tab` goes to the next tab and `Ctrl+Shift+Tab`
  to the previous, both wrapping; a single open tab makes it a no-op.

## [0.4.1] — 2026-12-04

### Fixed

- **Unlock froze the window for ~0.2 s** — the master-password check ran PBKDF2
  synchronously on the UI thread, so pressing Enter (or clicking Unlock) stalled
  the repaint until the ~75 ms derivation finished; unsealing the sessions and the
  password manager afterwards added two more derivations on the same thread. The
  check now runs on a worker thread and the lock screen polls it, showing a spinner
  while it is in flight, so typing and the window stay responsive.
- **Tab showed the old branch after `git switch`** — the pane cached the branch and
  only re-read it when the cwd changed, so a switch inside the same directory
  (nightly → main) kept the stale name. The branch is now re-read from `.git/HEAD`
  every frame, which is one small file read.

### Added

- **Folder completion on `Tab`** — a plain `Tab` on a local shell completes the
  folder matching the token at the caret; a unique match is completed with a
  trailing `/` (spaces escaped), while several matches fill the shared prefix and
  list the candidates in a small popup under the caret (cleared on the next
  keystroke). Nothing matching falls back to the shell's own completion; remote
  sessions and the alt screen are left to the shell.
- `packaging/clean.sh` removes build caches and temporary files (`target/`,
  `packaging/build/`, `packaging/.cache/`, `dist/` with `--dist`, stray
  `neoterm-*` dirs in `$TMPDIR`); `--dry-run` previews, nothing tracked is
  touched. Documented in README §Cleanup.

## [0.4.0] — 2026-12-04

### Fixed

- **Unlock took about a second** — every sealed blob re-ran PBKDF2 (~105 ms per
  call at 100k iterations), so unsealing the sessions and the password manager
  derived the same key over and over. The key is now derived once per batch
  (`seal_secrets` / `unseal_secrets` / `seal_passwords` / `unseal_passwords`), so a
  profile with several saved passwords unlocks in one derivation instead of one per
  entry. The startup lock check also skips the derivation when it runs with no
  password (interactive unlock), so opening the window no longer pays it up front.

### Added

- **Git branch in the pane header and tab** — each pane shows the branch of its
  shell's `cwd` right after the directory, so a header reads `~/P/neoterm (nightly)`
  and the tab shows the same. The branch is read from `.git/HEAD` while walking up
  from the cwd (no `git` subprocess), caching per pane until the cwd changes; a
  detached HEAD falls back to the short hash, and `.git` as a file (worktrees,
  submodules) is followed. The cwd comes from OSC 7 when the shell sends one, else
  from `/proc/<pid>/cwd`, so it works with a stock `bash` that sends no OSC 7.

- **Right-click pastes** — right-clicking the grid pastes the clipboard, like most
  terminals. It reuses the same paste path as `Ctrl+Shift+V`, so the alt-screen
  confirm dialog still applies, and it is ignored while the program owns the mouse
  (`MOUSE_MODE`).

### Changed

- **Auto-copy on select covers word and line selection** — the selection was only
  copied on drag-stop, and only into the X11 primary selection. It now copies on
  double-click (word) and triple-click (line) too, and writes both the primary and
  the clipboard selection so a plain paste works in other apps. Still gated by
  `text.autoCopySelection`.

## [0.3.4] — 2026-12-01

### Fixed

- **Sidebar History pane still looked frozen** — the pane already re-read the
  history file, but `bash` keeps history in memory and only writes
  `~/.bash_history` when the shell exits, so the file never changed during a
  session. New shell tabs now spawn `bash` with a `PROMPT_COMMAND` that runs
  `history -a` on every prompt, so the file is appended live. An existing
  `PROMPT_COMMAND` is composed with, not overwritten (bash-preexec reads it back
  at startup), and `zsh`/`fish`, which already write live, are left untouched.

## [0.3.3] — 2026-11-30

### Added

- **Tab context menu and drag reorder** — right-clicking a tab opens Duplicate /
  Rename / Move left / Move right / Close. A renamed tab keeps its name (later
  OSC 177 title updates no longer overwrite it). Tabs can also be dragged left or
  right to reorder, with a drop marker showing where the tab will land.

### Changed

- **The `+` button opens a shell directly** — in a local-shell window it spawns a
  new shell tab in the active directory (same as `Ctrl+Shift+T`) instead of always
  showing the SSH/telnet/new-session dialog. In an SSH or telnet window, where
  there is no local shell to spawn, it still opens that dialog.

### Fixed

- **SSH typing felt laggy** — the TCP socket ran with Nagle's algorithm on, so
  every keystroke was a small write held until the previous packet was ACKed
  (~40 ms per key with the server's delayed ACK). NeoTerm connects through
  `russh`'s `connect_stream`, which skips the `set_nodelay` that `client::connect`
  does, so the option was never applied. `transport` now sets `TCP_NODELAY` on
  the direct socket; shell and SFTP both go through it, and jump-host hops reuse
  that socket.

## [0.3.2] — 2026-11-30

### Fixed

- **Sidebar History pane was not live** — the shell history file was read once at
  startup, so commands run during the session never showed up. The pane now
  re-reads the file while it is open (History mode + sidebar visible, at most once
  per second), so new commands appear without a restart.

## [0.3.1] — 2026-11-30

### Fixed

- **Frameless window could not be resized or moved** — `with_decorations(false)`
  drops the OS border and title bar, so only minimize / maximize / close worked.
  A 5px invisible edge now sends `ViewportCommand::BeginResize` on press (and
  swaps to the resize cursor on hover) for all eight directions. The empty
  menubar/tabbar space acts as the title bar: a drag there sends
  `ViewportCommand::StartDrag` to the OS/compositor, and a double-click toggles
  maximize. Works on X11, Wayland and Windows.
- **SSH session showed "Not Responding"** — opening a saved session ran the
  handshake (`russh` `block_on`) on the UI thread, freezing the render loop for
  as long as the connection took; the terminal still worked once it landed. The
  handshake now runs on a worker thread and `update` polls it, with a
  `Connecting to …` status while it runs.

## [0.3.0] — 2026-11-29

### Added

- **M2 SSH gap closed** — `session.keyPassphrase` (an encrypted key, sealed like a
  session password; `--key-passphrase`), `session.proxyCommand` with `%h`/`%p`/`%r`
  expansion (`--proxy-command`), `ssh.agentForwarding` (`--agent-forward`: sends
  `auth-agent-req@openssh.com` and bridges server channels back to `$SSH_AUTH_SOCK`),
  and `Terminal.ReconnectSession` / `--reconnect N` (re-opens the dropped chain onto
  the same grid). New Session dialog gained the three fields.
- **M5 transfer queue** — per-tab worker thread over a `Queue` of `Job`s: progress
  (chunked, resumed by offset), pause/resume, cancel, clear; recursive folder
  upload/download; `chmod` from the remote pane (`755` or `rwxr-xr-x`); the remote
  listing shows mode + size. Uploads and downloads enqueue instead of blocking the UI.
- **M6 split panes** — `src/panes.rs` is the layout tree (pure geometry, no egui):
  `split` refuses a pane below 120×120, `remove` refuses the last pane, `zoom`
  toggles, `swap`/`set_ratio`/`neighbor` for keyboard moves. Every tab now owns a
  `Layout` plus one `View` (session + grid) per pane, so a tab renders N terminals
  with their own PTY size; `Mux.SplitPane*`, `Mux.SelectPane*`, `Mux.SwapPane*`,
  `Mux.TogglePaneZoom`, `Mux.KillPane` and `Mux.RenamePane` are wired in
  View → Pane, with `Ctrl+Shift+E` (split right), `Ctrl+Shift+O` (split down) and
  `Ctrl+Shift+X` (close pane). Splitting opens a second local shell in the active
  pane's `cwd`; drag the 4 px gutter to resize; `NEOTERM_SPLIT=right|down|left|up`
  splits at startup (layout snapshots).
- **Explorer CRUD** — the sidebar Explorer lists the shell's `cwd` and now creates,
  renames and deletes local entries: `＋` makes a folder, the file icon makes an
  empty file, and right-clicking a row offers Rename / Delete. Local operations run
  through `std::fs`, so the existing Remote-pane dialogs gained a `local` toggle
  instead of a second copy.
- **Ctrl+wheel zoom** — the wheel over the grid scales the whole window when Ctrl is
  held (same step and `text.zoomFactor` as `Ctrl`+`+`/`Ctrl`+`-`); the plain wheel
  still scrolls the grid.

## [0.2.0] — 2026-11-28

### Added

- **SFTP pane: download/upload dialogs + right-click CRUD** — clicking a file
  opens a download dialog whose folder comes from a native picker
  (`rfd`, `Choose a folder…`); the upload dialog gained `Choose a file…`;
  right-click a row for download / rename / delete, `＋` creates a folder.
  `Sftp::create_dir` / `remove_dir` / `rename` back the new dialogs.
- **Translated dialog strings with blanks** — `lang::fill` inserts values into
  `{}` placeholders (filenames, paths, sizes), and a self-test keeps the `L` enum
  and the translation table row-aligned.

### Fixed

- **Keyboard focus stayed in the terminal** — with nothing focused, egui turned
  `Tab` into “focus the next widget”, so `Tab` walked into the toolbar and the
  next `Space`/`Enter` pressed a button. The grid now claims the focus and blocks
  `Tab`/arrows/`Escape` from moving it, while the keys still reach the PTY
  (tab completion works).
- **New Session / SFTP form typing was dropped** — the dialogs cloned their form
  into a local and wrote it back only on submit, so keystrokes were discarded each
  frame; the new-folder name field is now typeable, and a fresh dialog focuses its
  first field.
- **SFTP pane clipping** — the path header truncates and keeps `⟳`/`⬆` in
  place (`egui::Sides`), the listing fills the pane instead of being capped at
  240 px, and long names truncate with the full name on hover.

## [0.1.0] — 2026-11-28

First usable release: milestones M0–M7 of [`rework/ROADMAP.md`](rework/ROADMAP.md).
Still missing: split/docked panes, command palette, triggers, ZMODEM, serial.

### Added

- **M0 registry** — JSONC config loader, 526 actions / 269 options from the dossier
  (`--dump`).
- **Terminal core** — `alacritty_terminal` grid with reflow, scrollback, alt-screen,
  wide chars, 256 colors; local PTY via `portable-pty`; `--replay` / `--record` for
  headless checks.
- **GUI** — `egui`/`eframe` renderer (per-run attributes, CJK via fontconfig),
  keyboard encoder (Ctrl/Alt, application-mode arrows, F1–F12, bracketed paste),
  mouse reporting (SGR/X10), selection (drag, word, line, Shift-drag, autoscroll),
  clipboard, scrollbar, `Ctrl+Shift+F` regex search.
- **SSH** — `russh` sessions with password / key / agent auth, jump hosts,
  keepalive, host keys, OSC 8 links.
- **Sessions & secrets** — JSON profiles under `$NEOTERM_HOME` (default
  `~/.neoterm`), stored sessions, master password (PBKDF2-HMAC-SHA256 +
  AES-256-CBC), lock screen.
- **Password manager** — per-profile saved logins (`terminal/onekeys.config`,
  same sealing as sessions), picker in the session dialog, `session.oneKey`.
- **Script engine** — QuickJS with all 17 root objects from `rework/out/script_api.json`;
  480 dossier actions and keymaps run unmodified (`--script`, `--eval`).
- **SFTP** — filer listing plus sequential transfer queue (`--sftp --ls/--get/--put`).
- **Telnet** — RFC 854 subset (SGA/ECHO/TTYPE/NAWS, IAC unescaping), no extra crate.
- **Tabs & statusbar** — `Ctrl+Shift+T` / `Ctrl+Shift+W` / `Ctrl+Shift+Tab`, tabs
  inherit `cwd` from OSC 7; statusbar defined in JS (`data/statusbar.json`) and
  updated live from the real window size.
- **Sidebar** — Sessions / Explorer / History panes, SFTP remote pane, session
  dialog (New/Edit/Delete).
- **Themes, menus, locales** — data-driven themes, menu bar, toolbars; English +
  Bahasa Indonesia.
- **Settings dialog** — Tools → Settings: font, scrollback, wheel lines, idle
  relock, shell + cwd, language, behaviour toggles with rebindable shortcuts;
  writes WindTerm option names to `user.config`.
- **Window zoom** — whole-window scale (`Ctrl`+`+`/`-`/`0`), saved as
  `text.zoomFactor`; `NEOTERM_ZOOM` for one run.
- **Profiles in the GUI** — Tools → Profiles: list, switch in place, create
  (optional master password), delete with confirmation.
- **Packaging** — `packaging/package.sh` builds `.deb` and `.AppImage`; installs as
  `x-terminal-emulator` as well.

### Changed

- Data root moved from `~/.wind` to `~/.neoterm`, overridable with `NEOTERM_HOME`.
- The master password is kept in memory for the run, so sealing/unsealing no longer
  needs environment variables on every launch.
- UI language defaults from `LC_ALL`/`LC_MESSAGES`/`LANG`; `--lang id` /
  `NEOTERM_LANG=id` override it for one run.

### Fixed

- Saved SSH sessions now unseal stored secrets, accept `~` in the key path, and
  report connection errors in the dialog instead of only on the terminal.
- Key-file errors are readable: a `.pub` file is rejected before connecting with a
  message naming the file, a bad path says which file was unreadable, and an
  encrypted key points at ssh-agent. The session dialog validates the key on Save.
- SSH tabs kept their initial 80×24 grid: a window resize only told the server, so
  remote sessions stayed small instead of filling the tab.
- About dialog brand/link, profile form and About window dragging.
