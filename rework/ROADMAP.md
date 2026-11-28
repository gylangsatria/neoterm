# ROADMAP — NeoTerm

Execution plan for building a WindTerm-style terminal multiplexer **on top of the
dossier in this repo** (`docs/01–06`, `out/*.json`), not by copying WindTerm assets
or binaries.

## 0. Short answer

**Yes** — for a *functionally equivalent* application, not a 1:1 clone. The data in
this repo is behavior + format specification; it deliberately contains no
implementation.

| Available in this repo | Not available |
|---|---|
| 526 action ids (`out/actions.json`) + per-domain distribution | 480 `script` action bodies (only `kind/text/target`) |
| 269 option keys, 13 namespaces (`out/options.json`) | default values for those 269 options |
| 383 JS API members across 17 objects (`out/script_api.json`) | exact semantics/types of each member |
| 18 format families + sample keys (`out/formats.json`) | full contents of asset files |
| 10 terminal definitions, 8 system schemes, 3814 commands, 34 locales (names only) | VT regex tables, lexers, outlines, folds, command help pages |
| Transport facts: libssh 0.9.6, ciphers, jumps 1..4, tunnels, X server, lrzsz | internal code (ELF stripped, no `.symtab` → no decompilation) |

Practical consequences:

- **Fast path**: take existing standard engines (VT parser, SSH, PTY, JS engine) and
  write the data layer + UI yourself. WindTerm's expensive parts are in the data
  layer, and that layer can be rewritten from the names/contracts in `out/`.
- **Expensive path (avoid)**: porting all 526 actions identically + 3814 command
  documents + 34 locales. That is transcription, not engineering, and the license
  forbids copying.
- Original assets live in `/media/gylang/DATA/Apps/WindTerm_2.7.0` (readable for
  **behavior observation** and filling data gaps, not to be copied into this repo).

Realistic target: **v1.0 (daily driver) ≈ 10–14 weeks solo**, full main-feature
parity ≈ 6–8 months. Without an embedded X server, without tmux control mode,
without ZMODEM/KERMIT.

## 1. Scope

**v1.0 — "used for work every day" (pass criteria):**

1. Tabs + split panes; local shell (PTY) and SSH (password, key, agent).
2. `vim`, `htop`, `tmux` run; vttest sections 1–2 pass; 256 colors; alt screen; mouse.
3. Scrollback + search, selection, copy/paste, clickable links, OSC 52 with
   confirmation.
4. Saved sessions (JSON) + profiles + master password (PBKDF2 + AES-256-CBC) + lock
   screen.
5. Chained jump hosts 1..4, keepalive, reconnect, ProxyCommand.
6. Two-panel SFTP filer + transfer queue (upload/download, resume).
7. JSONC config: `wind.config` equivalent, action registry, keymap, menu, toolbar,
   statusbar, 1 theme.
8. Script engine (QuickJS) + core object graph; ≥60 actions ported as data.

**Explicit cut list (v1.1+):** telnet, serial, session logging, triggers, applets,
command palette, autocomplete for 3814 commands, 34 locales, local/remote/dynamic
tunnels, tmux control mode, embedded X server, ZMODEM, full mux tiling,
hex/outline/fold editor, importing binary `~/.wind/profiles/*.v10` (WindTerm's cache
and profile formats are considered WindTerm's own).

## 2. Stack (decisions, reasons)

This machine's state (already checked): `rustc 1.90` + `cargo` + `cmake` + `ninja` +
`g++ 13` are present; **Qt6 dev is not** (`qmake6` not found); crates.io reachable.

| Layer | Choice | Reason |
|---|---|---|
| Language | Rust (edition 2024), single binary | toolchain ready, no Qt dependency |
| Terminal core | `alacritty_terminal` crate (0.26) | grid, reflow, scrollback, selection, mouse/alt-screen already proven; do not rewrite |
| UI/window | `eframe`/`egui` + `winit` | cell rendering = quad + monospace galley; less code, cross-platform |
| PTY | `portable-pty` | spawn a local shell |
| SSH/SFTP | `russh` (0.65) + `russh-sftp` | pure Rust, no system libssh; direct-tcpip for jump hosts |
| Serial | `serialport` | small feature (v1.1) |
| JS | `rquickjs` (0.14) | sufficient for `let/const`, arrow functions, regex, closures — the `docs/03` contract |
| Config | `serde` + `json5` (read) / `serde_json` (write) | lenient JSONC in; always strict JSON out |
| Secrets | `pbkdf2`, `aes`, `cbc`, `base64`, `rand` | mirror the `docs/05` scheme: PBKDF2-HMAC + AES-256-CBC, per-record IV, per-profile salt |
| Telnet | write ~200 lines yourself (RFC 854 subset) | the `.protocol` pattern model is not worth its cost |
| Font | system fontconfig (103 monospace fonts available) | no bundled fonts |

Alternative (M0 gate): if Qt6 dev is installed, `C++20 + Qt6 + QJSEngine` gives QSS,
mature menus/panes, and free `qsTr`/locales. Not taken now because the packages are
not on this machine.


## 3. Repo structure (start with one crate)

```
Cargo.toml            # one crate; split into a workspace only if compile > 60 s
src/main.rs           # entry + wiring
src/term/             # alacritty_terminal wrapper: feed, resize, query, clipboard
src/io/               # pty, ssh, sftp, telnet, serial, transfer queue
src/session/          # session model, profiles, crypto, lock
src/script/           # engine + object graph (window/terminal/view/text/session/...)
src/ui/               # tabs, panes, tabbar, statusbar, palette, dialogs
src/data/             # config loader + action/keymap/menu registry
data/                 # our own config (hand-written), NOT copying WindTerm assets
tests/                # vttest fixtures + asciinema recordings
packaging/            # package.sh + .desktop/AppStream/icon -> dist/*.deb, *.AppImage
```

Object-graph member names in `src/script/` **must follow `out/script_api.json`**
(`window.activeText`, `text.movePosition`, `terminal.viewActivated`, `King.LocalMode`,
`qsTr`). Different names mean every action/keymap must be rewritten — the largest
avoidable cost.

## 4. Milestones

| # | Target | Estimate | Acceptance criteria (runnable) |
|---|---|---|---|
| M0 | Skeleton + config loader + action registry | 1 week | `neoterm --dump` loads sample config/actions/keymaps and prints `526 actions / 269 options` without panicking; `cargo test` green |
| M1 | Local terminal core | 2–3 weeks | `vim`, `htop`, `tmux` run; vttest 1–2 pass; resize + scrollback reflow correct |
| M2 | SSH + jump + keepalive | 2–3 weeks | 2-hop login via `proxyJumpServer1..4`, reconnect, agent forwarding, password+key+agent |
| M3 | Sessions/profiles + secrets + lock screen | 1–2 weeks | save/load session JSON; master password → encrypted base64 fields; lock after idle |
| M4 | Script engine + object graph + action data | 2–3 weeks | QuickJS (`rquickjs`) + 17 root objects from `script_api.json`; 480 actions run unmodified |
| M5 | SFTP filer + transfer queue | 2–3 weeks | upload/download, list, stat, permissions; sequential queue |
| M6 | Panes/tabs/script statusbar/palette/trigger | 2 weeks | statusbar (Local/Remote, window size) from a JS file; split/flip panes — *slice 1: tabs + script statusbar, slice 2: split panes done* |
| M7 | Telnet, serial, logging, themes, locales | 2 weeks | full v1.0 parity + 1 theme + 1 locale |

The order deliberately puts the **JS engine at M4**, not at the end: in WindTerm
every menu/keymap/statusbar is data + JS, so an earlier engine means UI parity grows
by writing files, not code.

Supporting M0 tasks (small, mandatory):

- ~~`tools/wind_inventory.py` computed `APP` as the *parent* of the repo root and
  failed at this location (`FileNotFoundError: /media/gylang/DATA/global/wind.actions`).
  Fix the `APP` resolution before M0 so the 526/269/383 numbers above can be
  reproduced.~~ **Done**: `find_app()` now uses `WINDTERM_APP` + a two-level scan
  above ROOT.
- 2-day spike (optional, timeboxed): fill data gaps through **black-box
  observation** — run WindTerm, read the 269 option values through its own script
  surface, record the behavior of the 46 `action`-kind (delegation) actions. If it
  does not finish in 2 days, use your own defaults and move on; that data is not a
  blocker.

## 5. Verification

- Self-checks in the style of `tools/test_wind_inventory.py` (assert-based, no
  framework).
- VT parser: `vttest` + golden `infocmp -1 xterm-256color`; our tables are **derived
  from terminfo/ncurses**, not from WindTerm's `.term`.
- Recorded session fixtures (asciinema/`script`) for scrollback, wrap, alt screen,
  mouse.
- Engine smoke test: our own statusbar + sysmon applet.
- Fuzz the config loader and SSH/telnet framing.

## 6. Risks

| Risk | Mitigation |
|---|---|
| Script compatibility collapses because member names differ | Names from `out/script_api.json` are the contract; tests parse sample actions/keymaps |
| Scope creep (X server, tmux control mode, mux tiling, ZMODEM) | Cut list in §1; nothing lands before M7 |
| Encryption cannot import old profiles | Mirror the PBKDF2+AES-256-CBC scheme; binary `.v10` import is not a target |
| WindTerm config format is looser (raw newlines inside regex strings) | Our config is strict JSONC; normalize on import |
| Legal | Do not copy `.term`/`.lexer`/`.command`/icons/locales; specifications come from behavior observation |
| M1 estimate slips (rendering + reflow) | `alacritty_terminal` handles grid/reflow; do not write your own |

## 7. Next steps

1. ~~Patch `APP` resolution in `tools/wind_inventory.py` + rerun `all`.~~
   **Done** — `find_app()` + `WINDTERM_APP` exist; `all` reproduces `526/269/383`.
   Without WindTerm's `src/` next to the repo, run with
   `WINDTERM_APP=/media/gylang/DATA/Apps/WindTerm_2.7.0`.
2. ~~`cargo init` + M0: JSONC loader, action registry from `out/actions.json`, `--dump`.~~
   **Done** — `neoterm --dump` → `526 actions / 269 options`, 17 tests green.
3. ~~M1 headless: engine + PTY without a GUI.~~ **Partly done** (without installs):
   `alacritty_terminal` + `portable-pty`, `--replay` (corpus) and `--record` (real
   program through a PTY). Evidence: `htop` renders fully on the alt screen, `vi`
   accepts input and writes a file. **Missing**: `tmux` (not installed) and `vttest`
   (interactive, replaced by an in-crate corpus).
4. ~~`egui` renderer on top of `Screen` + keyboard input.~~ **Done**:
   `--window` draws per-run (fg/bg/underline/strike/inverse), cursor, wheel
   (scrollback or arrows on the alt screen), resize → `pty.resize`, keyboard encoder
   (Ctrl/Alt, application-mode arrows, F1–F12). Visual verification through
   `NEOTERM_SNAPSHOT` (PPM) without a host screenshot tool: `htop` fully visible, CJK
   via fontconfig.
5. ~~Mouse + selection + clipboard.~~ **Done**:
   - drag selection (`Selection::Simple` in the engine, highlight overlay, range
     mapped back into scrollback), `Ctrl+Shift+C` copies.
   - `Ctrl+C`/`Ctrl+V` without Shift stay the terminal's (SIGINT / literal 0x16),
     because `egui-winit` translates Ctrl+C/X/V into clipboard events first; Shift
     paste follows bracketed-paste mode.
   - SGR mouse reporting + X10 fallback (click, drag, wheel 64/65) when a program
     requests `MOUSE_MODE`; otherwise the wheel drives scrollback/arrows.
   **Missing**: URL sniffing for plain-text links, primary selection (middle-click
   paste).
6. ~~Scrollbar + search.~~ **Done**:
   - `Screen::display_offset`/`set_display_offset`, scrollbar handle drawn and
     dragged in the 8 px strip on the right; hidden on the alt screen.
   - `Ctrl+Shift+F` opens a find bar (`Screen::find` wrapping `RegexSearch`):
     Enter = next, Shift+Enter = previous, Esc = close, matches wrap around and the
     viewport scrolls to the current match, which is highlighted. Keystrokes go to
     the find bar instead of the PTY while it is open.
7. ~~Selection polish + OSC 8 links.~~ **Done**:
   - double-click selects a word (`SelectionType::Semantic`), triple-click a line
     (`SelectionType::Lines`), Shift+drag extends the existing selection.
   - autoscroll: dragging above/below the grid scrolls the viewport one line per
     frame while the selection sticks to the edge row.
   - OSC 8 hyperlinks: pointer turns into a hand over the cell, tooltip shows the
     URI, `Ctrl+click` opens it with `xdg-open`.
8. ~~M2 (SSH + jump hosts), first pass.~~ **Done (russh 0.65)**:
   `Session` trait + `SshSession` with password/key/agent auth, PTY, resize, exec,
   chained `--jump` via `direct-tcpip`, keepalive, `~/.ssh/known_hosts`
   verification (`--accept-any-key` to bypass). Evidence: `tests/ssh.rs` runs an
   in-process russh server (no external `sshd` in this env): shell roundtrip,
   resize → `window_change`, exec, auth failure, publickey file, 1-hop jump, host
   key learn/change-reject, plus `--ssh ... --dump` through the real binary.
   **Missing was**: reconnect, agent forwarding (only agent *auth*), `ProxyCommand`,
   passphrase-protected keys. **Done**: `session.keyPassphrase` (sealed like a
   password), `session.proxyCommand` (`%h`/`%p`/`%r` over `sh -c`, `ProxyStdio`),
   `ssh.agentForwarding` (`auth-agent-req` + a `server_channel_open_agent_forward`
   bridge back to `$SSH_AUTH_SOCK`), plus `Terminal.ReconnectSession` and an
   auto-reconnect (`session.reconnect`). CLI: `--proxy-command`,
   `--key-passphrase`, `--agent-forward`, `--reconnect N`. Evidence: 4 added
   `tests/ssh.rs` cases (proxy carries the stream, agent request reaches the
   server, encrypted key needs its passphrase, reconnect re-opens the chain).
   Still missing: zlib at runtime (compiled in).
9. ~~M3 (sessions/profiles + secrets + lock screen).~~ **Done**:
   `src/session/store.rs` writes the dossier layout under `~/.wind/profiles/<name>/`
   (`terminal/user.sessions` array of `session.*`, `user.config` with
   `application.masterPassword`), master password = PBKDF2-HMAC-SHA256 (100k) +
   AES-256-CBC with a random 16-byte IV, secrets stored as `base64(IV ‖ ciphertext)`.
   `--profile [--save user@host:port] [--master-password P] [--list]` manages them;
   `--window/--ssh --lock` shows a lock screen unlocked by `NEOTERM_MASTER_PASSWORD`.
   Evidence: 5 unit tests (roundtrip, wrong-password error, IV+ciphertext shape,
   hash-not-plaintext, uuid v4), one CLI test in `tests/ssh.rs`, and two GUI
   snapshots (locked vs unlocked) through `NEOTERM_SNAPSHOT`.
   **Missing**: idle auto-lock, encrypting `session.password` per field, import of
   binary `.v10`.
10. ~~M4 (script engine + object graph + action data).~~ **Done (rquickjs/QuickJS)**:
    `src/script.rs` boots `Runtime` + `Context`, defines every root object found in
    `out/script_api.json` (17) as a `Proxy` whose missing members resolve to a
    do-nothing stub — that is why old scripts never throw. Implemented members:
    `application.themes/searchEngines`, `window.columns/rows/encodings/option/
    activeKit/activeMuxDesktop/activeView/activeText`, `terminal.schemeNames/views`,
    `editor.schemeNames`, `view.*`, `text.caretPosition/movePosition/gotoPosition/
    getRegister`, `session.term/system`, `transfer.isPaused/pause/resume`. Prelude
    provides `qsTr`, `String.prototype.arg` and the `King` namespace. `Registry`
    now also carries `script_api`; `ActionMeta::script_body()` exposes the 27 inline
    JS handlers (`() => …`). CLI: `--script [--action ID | --keymap KEYS | --eval JS]`.
    Evidence: 6 unit tests incl. "all 480 script actions run without error";
    keymap `keys` match via QuickJS `RegExp` (no extra regex crate).
    **Missing**: real `text`/`view` mutation (handlers currently read-only), full
    `wind.keymaps` (only `data/keymaps.json` sample), Qt signal emulation.
11. ~~M5 (SFTP filer + transfer queue).~~ **Done (russh-sftp 4.0)**:
    `src/sftp.rs` = `Sftp` client (list/stat/download/upload/remove) on the same
    auth path as the SSH session (`ssh::connect_authenticated`, extracted for
    reuse) + `run_queue` (sequential `Xfer` items) + `Entry`/`Report`. CLI:
    `--sftp host [--ls PATH | --get REMOTE LOCAL | --put LOCAL REMOTE]`.
    Slice 2 (transfer queue):
    - `JobState` (atomics) + `Job`/`JobKind`/`Queue` + `work(client, queue)`:
      one worker thread per tab, transfers sequential, the UI never blocks on the
      wire. Phases `Queued/Running/Paused/Done/Cancelled/Failed`; pause parks the
      worker between chunks, cancel stops it, `clear_finished` prunes the history.
    - Chunked `download_into`/`upload_from` resume: a partial local file is
      appended to (seek past it), a shorter remote file is resumed with
      `WRITE|CREATE` (no `TRUNCATE`). Equal-or-longer sizes restart cleanly.
    - `download_tree`/`upload_tree`: recursive in both directions (down walks the
      server listing, up walks the local folder); the root folder is created on
      demand.
    - Remote pane shows the Transfers list (progress bar, pause/resume, cancel,
      clear) and only reports progress for the active tab; the context menu gained
      `Permissions` (chmod: `755` or `rwxr-xr-x`, via `set_metadata`); uploads and
      downloads enqueue instead of running on the UI thread, and a folder upload
      recurses.
    - Evidence: `tests/sftp.rs` runs a russh + russh-sftp server in-process (no
      external sshd) with a temp-dir chroot: list ordering, upload → download byte
      equality, stat, remove, mkdir/rename/rmdir, wrong-password error, partial
      download resume, partial upload resume + restart, tree download then tree
      upload, and chmod round trip. `sftp::tests` cover `parse_mode`/`mode_string`
      and the queue snapshot/phases.
    **Missing**: ZMODEM (cut list §1), per-tab parallel transfers (one worker per
    tab is deliberate), quarantine/list-file.
12. M7 (telnet). **Slice 1 done**: `src/telnet.rs` = RFC 854 subset, no dependency
    (`TcpStream` + `Screen` from `term.rs`).
    - `Codec::feed(bytes, term, size) -> (data, reply)`: strips `IAC IAC` to one
      literal 255, consumes `IAC <cmd> <opt>`, and never lets subnegotiation
      payload reach the engine; the parser is streaming, so an `IAC` split
      across two reads still resolves to one byte.
    - Options: `DO SGA`/`DO TTYPE` → `WILL`, `DO NAWS` → `WILL` + window size
      (16-bit big-endian columns/rows, escaped when a byte is 255), `WILL ECHO`
      → `DO`, everything else → `WONT`/`DONT` (server does not hang).
    - `SB TTYPE SEND` is answered with `IS <TERM>` only after we agreed to
      `TTYPE` (so a random server cannot make us leak the terminal name early).
    - `TelnetSession::connect(host, port, cols, rows, term)` runs the reader
      thread → `Screen` on the `session::Session` trait path (no PTY), so
      `ui::run` accepts it as it does the local session.
    - CLI: `--telnet host[:port] [--cols N] [--rows N] [--dump] [--timeout MS]`.
      Without `--dump` it opens the normal window with `+` (new tab) disabled —
      there is no program to re-spawn.
    - **Missing**: `LINEMODE`, `ENVIRON`/`NEW-ENVIRON`, `AUTH`/`ENCRYPT`,
      re-sending NAWS on resize, `telnet://` URI handling.
    - Evidence: 7 `telnet::tests` unit cases (pass-through, `IAC IAC`, option
      accept/refuse, NAWS payload, TTYPE after negotiation, subnegotiation
      stripped, `IAC` split across reads) + `tests/telnet.rs` (in-process
      `TcpListener` server asserting the client's `WILL NAWS`/`WILL TTYPE` and
      the 0,100,0,30 payload, plus a refused connection exiting with a message).

14. M6 (panes/tabs, script statusbar, palette/trigger/applet). **Slice 1 done**:
    `src/ui.rs` is multi-session (`Tab` = session + grid + OSC title): tab bar with
    `+`/`×`, `Ctrl+Shift+T` (new), `Ctrl+Shift+W` (close, last one closes the
    window), `Ctrl+Shift+Tab` (cycle); `--window` supplies a `ui::Spawn` closure so
    new tabs re-run the same program, `--ssh` passes `None` (no credential replay).
    Statusbar is data + JS: `src/statusbar.rs` loads `data/statusbar.json`
    (`[{type, init}]`, `docs/02` §3), runs each `init` in the M4 engine against a
    `button` object, and returns `Button` rows; the GUI re-renders it every 500 ms
    from the live grid size, and engine host getters (`window.columns/rows`,
    `view.keyMode/protocolName/isConnected`, `session.term/system`) are patched via
    `__host()` so a tab's values feed the script. CLI: `--statusbar [--file C]
    [--cols N] [--rows N] [--mode M] [--protocol P] [--json]`.
    Evidence: `statusbar::tests` (3) + `ui::tests` tab cycling + a `tests/script.rs` CLI
    case; 66 tests green;
    `King.LocalMode/RemoteMode` are now real constants, not a Proxy.
    **Missing**: split/flip panes, docked panes, palette, triggers, applets,
    tab reordering/detach, SSH reconnect from a new tab.
    Slice 2 (split panes):
    - `src/panes.rs` = the layout tree, pure geometry (no egui widget, so it runs
      headless in unit tests): `Node::Leaf`/`Node::Split`, `Split` (Right/Down/
      Left/Up), `Pane {id, title, color}`, `Divider`. `Layout::split` refuses a
      pane smaller than `MIN_PANE*2` on the split axis, `remove` refuses the last
      pane (closing the tab takes over), `zoom` toggles and any split clears it,
      `set_ratio` clamps to `0.05..0.95`, `neighbor` picks the same-band overlap
      first (so an arrow key moves to the geometrically adjacent pane, not the
      nearest center), then edge gap, then the older pane.
    - Tabs own panes: `Tab { panes: Layout, views: Vec<View>, active_pane }`,
      `View { id, session, screen }`. `terminal_body` computes each pane's `Rect`,
      resizes that pane's PTY to the new cell grid, paints its header (title,
      focus underline, split/close icons) and routes keyboard/mouse to the focused
      pane; dividers are 4 px and draggable. Per-pane egui ids
      (`("grid", pane)`, `("scrollbar", pane)`) keep widget state from colliding.
    - Menu `View -> Pane`: `Mux.SplitPaneRight/Down`, `Mux.TogglePaneZoom`,
      `Mux.KillPane`, `Mux.SelectPane{Left,Right,Above,Below}`,
      `Mux.SwapPane{Left,Right,Up,Down}`, `Mux.RenamePane`. Shortcuts
      `Ctrl+Shift+E`/`O`/`X`; splitting spawns a second local shell in the active
      pane's `cwd` (only when a `Spawn` closure exists — SSH/telnet tabs have no
      credentials to replay). `NEOTERM_SPLIT=right|down|left|up` splits at startup.
    - Evidence: 9 `panes::tests` (split/remove/zoom/swap/ratio clamp/neighbor
      band/neighbor gap/title/count), `ui::tests::startup_split_names_are_parsed`,
      and `menu::tests::view_menu_exposes_pane_actions` (the dossier carries JS,
      not a label, for `Mux.KillPane`/`Mux.SelectPane`, so `LABEL_OVERRIDES`
      supplies one). 147 tests green, clippy clean, verified with a
      `NEOTERM_SPLIT=right` snapshot.
    **Still missing**: docked panes (`Dock.TogglePane*`), `Tmux.SelectLayout`
    presets, palette, triggers, applets, tab reordering/detach.
15. Distribution (`.deb` + `.AppImage`). **Done**: `packaging/package.sh
    deb|appimage|all [--no-build]` builds both into `dist/`, no sudo.
    - `.deb`: `dpkg-deb --root-owner-group`; `/usr/bin/neoterm`,
      `/usr/share/applications/neoterm.desktop`,
      `/usr/share/icons/hicolor/scalable/apps/neoterm.svg`,
      `/usr/share/metainfo/<id>.appdata.xml`, `copyright`, `README.md.gz`,
      `md5sums`, `postinst`/`postrm` (icon/desktop cache refresh, best-effort),
      SVG + 256px PNG icons.
      The `Depends:` line is generated from `ldd` + `dpkg -S` plus the winit/glow
      libraries that are `dlopen`ed at runtime (`ldd` cannot see those), so it
      follows the eframe feature set instead of a hardcoded list.
    - `.AppImage`: an `AppDir` (`usr/bin/neoterm`, `AppRun`, `neoterm.desktop`,
      `neoterm.svg`, `neoterm.png` + `.DirIcon`) packed by `appimagetool`
      (downloaded once into `packaging/.cache/`, run through
      `APPIMAGE_EXTRACT_AND_RUN` so it works without FUSE).
    - `packaging/io.github.neoterm.NeoTerm.appdata.xml` passes
      `appstreamcli validate`; `packaging/neoterm.desktop` passes
      `desktop-file-validate`; `src/ui.rs` sets `with_app_id("neoterm")` so the
      Wayland app id matches `StartupWMClass`. The script self-verifies: extracts
      the `.deb`, runs its binary (`--version`), validates desktop/AppStream.
    - Evidence: `packaging/` artifacts run; a packaging smoke test also caught a
      real GUI bug — `TermApp::host()` took `self.screen()` twice in one
      statement, so the non-reentrant `Mutex` deadlocked on the first frame
      (window painted, then "not responding"). Fixed by holding one guard; the
      regression test `screen_lock_is_taken_at_most_once_per_line` scans
      `src/ui.rs` for a second `self.screen()` on the same line. Verified with
      `NEOTERM_SNAPSHOT` frames from the raw binary, the extracted `.deb` and the
      AppImage (both FUSE and `--appimage-extract-and-run`).
    - **Missing**: aarch64/armv7 artifacts, code signing, `.rpm`/Flatpak/Snap,
      reproducible builds pinned to a source date, CI workflow that uploads the
      two files to a release.
16. Next: finish M6 (panes/palette/trigger) then `tmux`/`vttest`.
