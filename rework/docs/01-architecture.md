# 01 — Architecture

## Stack (from `readelf`/`nm`/`strings`)

- `WindTerm`: ELF64 x86-64, PIE, **stripped**, 12,325,896 bytes, BuildID `a86f6842…`.
- Application object compiler: **GCC 8.3.1 (Red Hat 8.3.1-3)**; one object built
  with GCC 4.8.5 (libstdc++ compatibility).
- Framework: **Qt 5.15.2** (`Qt 5.15.2 (x86_64-little_endian-lp64 shared … by GCC 5.3.1)`),
  modules: Core, Gui, Widgets, Network, Qml, Svg, Multimedia, SerialPort,
  X11Extras, DBus.
- Bundled in `lib/`: `libssh.so.4` (**libssh 0.9.6**), `libcrypto/libssl 1.1.1m`,
  `libicu*56` (ICU 56), `libz`, Qt plugins (`platforms/libqxcb.so`, imageformats, …).
- `qt.conf` → `Plugins = ./lib`; `profiles.config` → `{"path":"~"}`.
- Internal namespace: `King` (e.g. `King::TriggerType`, `King.LocalMode` exposed to
  JS). Core classes are prefixed `C`: `CTerminalConfig`, `*Pane`, `Super*`.

## Installation layout

```
WindTerm              main ELF (GUI + terminal engine + JS runtime)
lib/                  Qt 5.15.2 + libssh + OpenSSL + platform plugins
global/
  wind.config         124 application settings (12 namespace groups)
  wind.actions        526 action definitions (id → text/script/action)
  wind.keymaps        keymap → key regex + JS handler (vi/emacs modes etc.)
  wind.variables      18 template variables (AppDir, Selection, …) holding JS lambdas
  themes/{default,dige-black,dige-white,dige-black-and-white}/  scheme.theme (JSON) + gui.theme (QSS) + icon.theme (SVG-CSS)
  palettes/*.palette  "quick palette" dialogs (calculator, goto-line) + JS script
  locales/*.locale    34 languages; struct {language, layoutDirection, contributors, translations}
terminal/
  configs/            menu, toolbar, statusbar (JS!), default session, triggers
  schemes/<system>/   linux, cmd, powershell, macos, wsl, routeros, dumb, none
                      per system: *.system, *.lexer, *.pair, *.outline, *.fold,
                                  *.complete, *.command, *.appletbar
  terms/*.term        terminal definitions (vt52…vt520, xterm, xterm-256color, tmux-256color)
  protocols/*.protocol  data-driven protocol definitions (telnet)
  commands/<system>/*.command  3814 command documents (YAML) for autocomplete
  applets/<name>/<os>/*.applet  statusbar applets (YAML + JS), e.g. sysmon
vendors/lrzsz/{rz,sz} ZMODEM/XMODEM/YMODEM binaries
```

## Design patterns observed

1. **Everything-is-config**: menus, toolbar, statusbar, keymaps, triggers, applets,
   protocols, lexers, prompt detection, autocomplete, terminal definitions — all
   text files. The binary only provides the engine + JS bindings.
2. **Option namespace** `group.name` is used uniformly in config, JS
   (`window.option("text.fontSize")`), and profile storage. See `out/options.json`
   (269 keys, 13 groups).
3. **Action registry**: every action has an id `Domain.Name` (e.g.
   `Terminal.NewSession`, `Text.Find`), mapped into keymaps, menus, toolbar, and
   the command palette. Distribution: Text 226, Window 94, Terminal 52,
   FilerPane 35, Mux 29, Editor 20, OutlinePane 11, Dock 9, SessionPane 9,
   Application 8, OutputPane 8, Tool 8, Tmux 7, SenderPane 5, TransferPane 3,
   Help 2.
4. **Pane/dock system**: Session, Filer/Explorer, Outline, Project, Output, Shell,
   Sender, Transfer — each has `TogglePane*` actions and its own popup menu.
5. **Mux**: internal terms `Kit`, `Kit More`, `MuxPaneGroup`, `MuxDesktop` → pane
   tiling inside a window; a separate `Tmux` class handles remote tmux integration.

## Session model

Sessions are stored as JSON in `~/.wind/profiles/<profile>.v10/terminal/user.sessions`
(array of `session.*` objects); key fields: `uuid, label, group, icon, protocol,
system, target, port, user, term, charset, proxy*, jump server 1..4, oneKey, log*,
autoLogin, autoExecution, keepAlive, tcp*`. Defaults are 87 keys in
`terminal/configs/session.config`.

Supported session types (from binary strings + schemes): SSH2 (libssh), Telnet
(data-driven), Serial (QtSerialPort), Local/Shell (spawn process), SSH through
chained jump hosts, ProxyCommand, plus local/remote/dynamic tunnels.
