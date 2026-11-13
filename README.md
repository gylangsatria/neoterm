# NeoTerm

A WindTerm-style terminal multiplexer rebuilt from scratch in Rust — not a fork,
not a copy of any asset. Behavioral specifications come from the clean-room
dossier in [`rework/`](rework/README.md); the execution plan lives in
[`rework/ROADMAP.md`](rework/ROADMAP.md).

## Status

Milestones M0–M1.4 are done; the GUI is usable with a local shell:

| Area | State |
|---|---|
| Terminal engine (`alacritty_terminal`) | grid, reflow, scrollback, alt-screen, wide chars, 256 colors |
| Local PTY (`portable-pty`) | spawn shell, resize, read/write bytes |
| Renderer (`egui`/`eframe`) | per-run fg/bg/underline/strike/inverse, cursor, CJK via fontconfig |
| Keyboard input | Ctrl/Alt, application-mode arrows, F1–F12, bracketed paste |
| Mouse | SGR/X10 reporting (click, drag, wheel), selection (drag, word, line, Shift-drag, autoscroll), `Ctrl+Shift+C` / `Ctrl+Shift+V`, `Ctrl+click` opens OSC 8 links |
| Scrollback & search | draggable scrollbar driven by `display_offset`, `Ctrl+Shift+F` regex search with wrap-around |
| Data registry | 526 actions + 269 options from the dossier (`--dump`) |

Not there yet: tabs/split panes, SSH/SFTP, saved sessions, script engine. Full
list and cut list in ROADMAP §1.

## Build & run

Requires Rust ≥ 1.85 (edition 2024) and a graphical session (X11/Wayland).

```bash
cargo build --release
cargo test                          # 30 tests, no framework

./target/release/neoterm            # usage
./target/release/neoterm --window                       # login shell ($SHELL)
./target/release/neoterm --window -- vim file.txt       # any program
```

Headless verification (used by tests/CI):

```bash
neoterm --dump                                      # 526 actions / 269 options
neoterm --replay corpus.bin --cols 80 --rows 24     # render recorded bytes
neoterm --record --input keys --timeout 3000 -- htop # run + dump the screen
```

`NEOTERM_SNAPSHOT=out.ppm neoterm --window` writes one PPM frame and exits
(`NEOTERM_SNAPSHOT_FRAME=N` picks the frame), so the renderer can be checked
without a host screenshot tool.

## Layout

| Path | Contents |
|---|---|
| `src/data.rs` | JSONC loader + action/option registry (bundled via `include_str!`) |
| `src/term.rs` | `Screen` wrapper: feed, resize, scroll, mode, selection, cursor |
| `src/pty.rs` | local PTY session + reader thread |
| `src/ui.rs` | egui renderer, keyboard encoder, mouse/clipboard |
| `rework/` | WindTerm dossier + `ROADMAP.md` + `out/*.json` data |

## License

MIT — see [`LICENSE`](LICENSE).

The WindTerm dossier under `rework/` is the result of read-only observation. No
WindTerm asset, icon, locale file, or binary is copied into this repository;
terminal definitions are derived from `terminfo`/`ncurses`. Only names and
contracts observed in `rework/out/` are reused.

