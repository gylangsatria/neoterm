# 06 — Reimplementation Roadmap

Principle: **imitate behavior, not assets**. Everything learned in docs 01–05 is
used as specification; WindTerm's `.term`, `.lexer`, `.command` files, icons, and
locales are not copied (their headers state "copy, modify … NOT allowed").
Replacement sources: `terminfo`/ncurses, the XTerm ctlseqs documentation, command
help repositories (bash-completion/your own man pages), and self-made themes and
icons.

## Realistic stack

| Layer | Frugal choice | Reason |
|---|---|---|
| Language | C++20 + Qt 6 **or** Rust + `winit`/`egui` | Qt gives QJSEngine + QSS + mature widgets; Rust gives one binary without Qt |
| Terminal core | write your own (table-driven VT parser) or fork `alacritty_terminal`/`vte` | WindTerm's `.term` proves a table/regex parser is enough; do not build a new state machine from scratch |
| SSH | libssh (as WindTerm does) or `russh` | libssh 0.9.6 is proven sufficient for jump hosts + agent forwarding |
| Serial | QtSerialPort / `serialport-rs` | small feature |
| SFTP/transfer | libssh sftp / `russh-sftp` | own queue |
| JS | QJSEngine (Qt 6) / `rquickjs` | must support arrow functions, let/const, regex, manual property binding |
| Config | JSONC (comments + trailing commas) | matches WindTerm's mental model, easy to hand-write |
| Theme | QSS + JSON scope colors | same as WindTerm |

## Proposed architecture

```
core/         terminal buffer (gap buffer), VT parser (tables from terminfo/xterm ctlseqs),
              scrollback, selection, search, fold/outline (optional)
io/           transports: ssh, telnet (pattern), serial, local spawn, sftp, zmodem bridge
session/      session model + profiles + encryption (PBKDF2+AES-256-CBC)
script/       engine + object graph (application, window, terminal, view, text, session,
              filer, transfer, editor, button, action, serial) + qsTr + King enums
ui/           dock panes, mux/tiling, tabbar, statusbar (script-driven), command palette
data/         actions.json, keymaps.json, menu.json, theme, options schema
```

## Milestones

| # | Target | Acceptance criteria |
|---|---|---|
| M0 | Skeleton + JSONC config loader | parse every sample file in `re/out/formats.json` without error |
| M1 | Terminal core + local transport | `vim`, `htop`, `tmux` run; vttest sections 1–2 pass |
| M2 | SSH (password/key/agent) + jump host + keepalive | 2-hop login, resize, reconnect, agent forwarding |
| M3 | Sessions/profiles + secret encryption | import/export session JSON, master password, lock screen |
| M4 | Script engine + object graph | run 526 actions + sample `wind.keymaps` without code changes |
| M5 | SFTP filer + transfer queue + ZMODEM | upload/download, pause/resume, permissions |
| M6 | Pane/mux/tabs + script statusbar + palette/trigger/applet | sample statusbar (Local/Remote mode, window size) works |
| M7 | Telnet pattern parser, serial, logging, 2 themes + locale | main feature parity |

The order deliberately puts the **script engine at M4** instead of at the end:
because the 526 actions and all menus/keymaps/statusbar in WindTerm are data + JS,
shipping the engine early means UI feature parity is reached by writing files, not
C++.

## Minimal data model (conceptually compatible)

```json
// profile/session
{ "session.uuid": "…", "session.protocol": "SSH",
  "session.target": "host", "session.port": 22, "session.user": "u",
  "session.term": "xterm-256color", "session.charset": "UTF-8",
  "session.proxyJumpServer1": "uuid", "session.keepAlive": 30 }

// action
"Terminal.NewSession": { "text": "&New Session…", "script": "() => { … }", "kits": ["Kit"] }

// option (flat, namespaced)
"terminal.askBeforeCloseTab": true, "text.fontSize": 11, "transfer.maxHandlers": 4
```

Suggestion: keep the option schema as JSON Schema so `option()/setOption()` can
validate; WindTerm itself only validates when a value is used.

## Testing strategy

1. **vttest** + `tput`/`infocmp` for escape sequences.
2. Golden test of the terminfo parser: compare `infocmp -1 xterm-256color` output
   with the internal table.
3. Session recordings (asciinema/script) as regression fixtures for scrollback,
   wrap, alt screen, mouse tracking.
4. Script tests: port `statusbar.config` + `sysmon.applet` as an engine smoke test.
5. Fuzz the config loader (lenient JSONC) and telnet/SSH packet framing.

## Risks

- **Scope creep**: an embedded X server, tmux control mode, mux tiling, and ZMODEM
  are large features; defer them to M7+.
- **Script compatibility**: if object-graph names differ, every action must be
  rewritten — expensive. Follow the names in `out/script_api.json`.
- **Encryption**: do not invent your own format if you want to import old profiles;
  mirror PBKDF2+AES-256-CBC + per-profile salt.
- **Legal**: do not copy assets; document that the specification comes from
  behavioral observation (clean-room: the people writing the code did not read the
  original code — and indeed no source code is available here).
