# 01 — Arsitektur

## Stack (hasil `readelf`/`nm`/`strings`)

- `WindTerm`: ELF64 x86-64, PIE, **stripped**, 12.325.896 byte, BuildID `a86f6842…`.
- Compiler objek aplikasi: **GCC 8.3.1 (Red Hat 8.3.1-3)**; ada satu objek GCC 4.8.5 (kompat libstdc++).
- Framework: **Qt 5.15.2** (`Qt 5.15.2 (x86_64-little_endian-lp64 shared … by GCC 5.3.1)`),
  modul: Core, Gui, Widgets, Network, Qml, Svg, Multimedia, SerialPort, X11Extras, DBus.
- Bundled di `lib/`: `libssh.so.4` (**libssh 0.9.6**), `libcrypto/libssl 1.1.1m`,
  `libicu*56` (ICU 56), `libz`, plugin Qt (`platforms/libqxcb.so`, imageformats, dll).
- `qt.conf` → `Plugins = ./lib`; `profiles.config` → `{"path":"~"}`.
- Namespace internal: `King` (mis. `King::TriggerType`, `King.LocalMode` diekspos ke JS).
  Kelas inti berprefix `C`: `CTerminalConfig`, `*Pane`, `Super*`.

## Layout instalasi

```
WindTerm              ELF utama (GUI + terminal engine + JS runtime)
lib/                  Qt 5.15.2 + libssh + OpenSSL + plugin platform
global/
  wind.config         124 setting aplikasi (12 grup namespace)
  wind.actions        526 definisi action (id → text/script/action)
  wind.keymaps        keymap → regex key + handler JS (mode vi/emacs dll)
  wind.variables      18 variabel template (AppDir, Selection, …) berisi lambda JS
  themes/{default,dige-black,dige-white,dige-black-and-white}/  scheme.theme (JSON) + gui.theme (QSS) + icon.theme (SVG-CSS)
  palettes/*.palette  dialog "quick palette" (calculator, goto-line) + skrip JS
  locales/*.locale    34 bahasa; struktur {language, layoutDirection, contributors, translations}
terminal/
  configs/            menu, toolbar, statusbar (JS!), session default, triggers
  schemes/<sistem>/   linux, cmd, powershell, macos, wsl, routeros, dumb, none
                      tiap sistem: *.system, *.lexer, *.pair, *.outline, *.fold,
                                   *.complete, *.command, *.appletbar
  terms/*.term        definisi terminal (vt52…vt520, xterm, xterm-256color, tmux-256color)
  protocols/*.protocol  definisi protokol data-driven (telnet)
  commands/<sistem>/*.command  3814 dokumen command (YAML) untuk autocomplete
  applets/<nama>/<os>/*.applet  applet statusbar (YAML + JS), contoh sysmon
vendors/lrzsz/{rz,sz} binari ZMODEM/XMODEM/YMODEM
```

## Pola desain yang terlihat

1. **Everything-is-config**: menu, toolbar, statusbar, keymap, trigger, applet, protokol,
   lexer, prompt-detection, autocomplete, definisi terminal — semuanya file teks.
   Binary hanya menyediakan mesin + binding JS.
2. **Namespace option** `grup.nama` dipakai seragam di config, JS (`window.option("text.fontSize")`),
   dan penyimpanan profil. Lihat `out/options.json` (269 key, 13 grup).
3. **Action registry**: setiap aksi punya id `Domain.Nama` (mis. `Terminal.NewSession`,
   `Text.Find`), dipetakan ke keymap, menu, toolbar, dan command palette.
   Distribusi: Text 226, Window 94, Terminal 52, FilerPane 35, Mux 29, Editor 20,
   OutlinePane 11, Dock 9, SessionPane 9, Application 8, OutputPane 8, Tool 8,
   Tmux 7, SenderPane 5, TransferPane 3, Help 2.
4. **Pane/dock system**: Session, Filer/Explorer, Outline, Project, Output, Shell,
   Sender, Transfer — semuanya punya action TogglePane* dan popup menu sendiri.
5. **Mux**: istilah internal `Kit`, `Kit More`, `MuxPaneGroup`, `MuxDesktop` → tiling
   pane di dalam window; `Tmux` kelas terpisah untuk integrasi tmux remote.

## Model sesi

Sesi disimpan JSON di `~/.wind/profiles/<profil>.v10/terminal/user.sessions`
(array objek `session.*`); field kunci: `uuid, label, group, icon, protocol, system,
target, port, user, term, charset, proxy*, jump server 1..4, oneKey, log*, autoLogin,
autoExecution, keepAlive, tcp*`. Default-nya 87 key di `terminal/configs/session.config`.

Tipe sesi yang didukung (dari string binary + scheme): SSH2 (libssh), Telnet
(data-driven), Serial (QtSerialPort), Local/Shell (spawn proses), SSH melalui
jump host berantai, ProxyCommand, serta tunnel lokal/remote/dinamis.
