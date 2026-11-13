# WindTerm 2.7.0 — Reverse Engineering Dossier

Result of a read-only analysis of `/media/gylang/DATA/Apps/WindTerm_2.7.0`.
Goal: **behavior and format specification** so an equivalent application can be
rebuilt, not a copy of WindTerm assets/binaries.

## Contents

| File | Contents |
|---|---|
| `docs/01-architecture.md` | Stack, dependencies, directory layout, data-driven model |
| `docs/02-data-formats.md` | Every file format (JSONC, YAML, QSS, .term, .lexer, profiles, encryption) |
| `docs/03-scripting-api.md` | JS engine, 383 API members, action/keymap/statusbar/applet hooks |
| `docs/04-protocols-and-features.md` | SSH, telnet, serial, tunnel, transfer, tmux, encoding |
| `docs/05-binary-analysis.md` | ELF facts, class inventory, secret scheme, next analysis steps |
| `docs/06-reimplementation-roadmap.md` | Milestones + stack options for a clean reimplementation |
| `ROADMAP.md` | Execution plan: stack decisions, milestones M0–M7, acceptance criteria, cut list |
| `out/*.json` | Machine data: `actions.json` (526), `options.json` (269), `script_api.json` (383), `formats.json`, `profile.json`, `history.json`, `elf.json` |

## Running the toolkit

```bash
python3 tools/wind_inventory.py all          # every subcommand
python3 tools/wind_inventory.py api actions  # selective
```

Subcommands: `elf api actions options formats profile history`.
All output goes to `out/`; the installation is never touched. Sensitive fields
(token/target in `~/.wind`) are masked as `<blob>`. The WindTerm installation is
located automatically; if that fails, set
`WINDTERM_APP=/path/to/WindTerm_2.7.0`.

## Key findings (TL;DR)

1. This is a **highly data-driven Qt 5.15.2 application**: 526 actions, 383 JS
   methods, 269 option keys, 34 locales, 10 terminal definitions, 3814 command
   definitions — almost every behavior is defined in text files, not in C++.
2. The 12 MB binary is **stripped**, but exception/LSDA strings leak internal
   class names (`TextView`, `TerminalWidget`, `TransferTask`, `TunnelCenter`,
   `SuperCommander`, etc.).
3. User data lives in `~/.wind/profiles/<profile>.v10`. Some fields are
   encrypted with AES-256-CBC + PBKDF2 (master password) — documented, not broken.
4. There is a JS engine (QJSEngine) as the official *extension surface*: keymaps,
   statusbar, applets, triggers, variables, menus/actions can all be written by
   users without patching the binary.

## Scope limits

`license.txt` is the freeware "AS IS" license (KingToolbox). The `*.term`,
`*.lexer`, `*.protocol` files carry a header stating "private and proprietary …
copy, modify … is NOT allowed". Therefore what is produced here is
**specification and tooling**, not a copy of assets. For a reimplementation,
derive terminal definitions from `terminfo`/`ncurses` and write your own lexer —
do not copy WindTerm's `.term`/`.lexer` files.

Out of scope: license/activation bypass, decrypting secrets without the user's
master password, binary redistribution.

