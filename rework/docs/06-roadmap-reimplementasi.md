# 06 — Roadmap Reimplementasi

Prinsip: **tiru perilaku, bukan aset**. Semua yang dipelajari di doc 01–05 dipakai
sebagai spesifikasi; file `.term`, `.lexer`, `.command`, ikon, dan locale WindTerm
tidak disalin (header file menyatakan "copy, modify … NOT allowed").
Sumber pengganti: `terminfo`/ncurses, dokumentasi XTerm ctlseqs, repo command help
(bash-completion/man page sendiri), tema dan ikon buatan sendiri.

## Stack yang realistis

| Lapisan | Pilihan hemat | Alasan |
|---|---|---|
| Bahasa | C++20 + Qt 6 **atau** Rust + `winit`/`egui` | Qt memberi QJSEngine + QSS + widget matang; Rust memberi satu binari tanpa Qt |
| Terminal core | tulis sendiri (VT parser tabel) atau fork `alacritty_terminal`/`vte` | `.term` WindTerm membuktikan parser tabel-regex cukup; jangan bikin state machine baru dari nol |
| SSH | libssh (sama seperti WindTerm) atau `russh` | libssh 0.9.6 sudah terbukti cukup untuk jump host + agent forwarding |
| Serial | QtSerialPort / `serialport-rs` | fitur kecil |
| SFTP/transfer | libssh sftp / `russh-sftp` | antrean sendiri |
| JS | QJSEngine (Qt 6) / `rquickjs` | harus support arrow, let/const, regex, property binding manual |
| Config | JSONC (komentar + trailing comma) | kompatibel mental model WindTerm, mudah ditulis tangan |
| Tema | QSS + JSON scope colors | sama seperti WindTerm |

## Arsitektur usulan

```
core/         terminal buffer (gap buffer), VT parser (tabel dari terminfo/xterm ctlseqs),
              scrollback, selection, search, fold/outline (opsional)
io/           transport: ssh, telnet(pattern), serial, local spawn, sftp, zmodem bridge
session/      model sesi + profil + enkripsi (PBKDF2+AES-256-CBC)
script/       engine + object graph (application, window, terminal, view, text, session,
              filer, transfer, editor, button, action, serial) + qsTr + enum King
ui/           dock panes, mux/tiling, tabbar, statusbar (script-driven), command palette
data/         actions.json, keymaps.json, menu.json, theme, options schema
```

## Milestone

| # | Target | Kriteria terima |
|---|---|---|
| M0 | Kerangka + config loader JSONC | parse semua file contoh di `re/out/formats.json` tanpa error |
| M1 | Terminal core + transport lokal | `vim`, `htop`, `tmux` jalan; vttest lolos bagian 1–2 |
| M2 | SSH (password/key/agent) + jump host + keepalive | login 2-hop, resize, reconnect, agent forwarding |
| M3 | Sesi/profil + enkripsi secret | import/ekspor sesi JSON, master password, lock screen |
| M4 | Script engine + object graph | jalankan 526 action + `wind.keymaps` contoh tanpa ubah kode |
| M5 | SFTP filer + antrean transfer + ZMODEM | upload/download, pause/resume, permission |
| M6 | Pane/mux/tab + statusbar script + palette/trigger/applet | statusbar contoh (Local/Remote mode, ukuran window) berfungsi |
| M7 | Telnet pattern-parser, serial, logging, 2 tema + locale | paritas fitur utama |

Urutan ini sengaja menaruh **script engine di M4**, bukan di akhir: karena 526 action
dan seluruh menu/keymap/statusbar di WindTerm adalah data + JS, menyediakan engine
lebih awal membuat paritas fitur UI tercapai dengan menulis file, bukan C++.

## Model data minimal (kompatibel secara konsep)

```json
// profil/sesi
{ "session.uuid": "…", "session.protocol": "SSH",
  "session.target": "host", "session.port": 22, "session.user": "u",
  "session.term": "xterm-256color", "session.charset": "UTF-8",
  "session.proxyJumpServer1": "uuid", "session.keepAlive": 30 }

// action
"Terminal.NewSession": { "text": "&New Session…", "script": "() => { … }", "kits": ["Kit"] }

// option (flat, namespaced)
"terminal.askBeforeCloseTab": true, "text.fontSize": 11, "transfer.maxHandlers": 4
```

Saran: simpan skema option sebagai JSON Schema agar `option()/setOption()` bisa
memvalidasi; WindTerm sendiri hanya memvalidasi saat dipakai.

## Strategi pengujian

1. **vttest** + `tput`/`infocmp` untuk escape sequence.
2. Golden test parser terminfo: bandingkan output `infocmp -1 xterm-256color` dengan
   tabel internal.
3. Rekaman sesi (asciinema/script) sebagai fixture regression untuk scrollback, wrap,
   alt screen, mouse tracking.
4. Uji skrip: port `statusbar.config` + `sysmon.applet` sebagai smoke test engine.
5. Fuzz config loader (JSONC toleran) dan telnet/SSH packet framing.

## Risiko

- **Scope creep**: X server ter-embed, tmux control mode, mux tiling, dan ZMODEM
  adalah fitur besar; tunda sampai M7+.
- **Kompatibilitas skrip**: kalau object graph beda nama, semua action harus ditulis
  ulang — mahal. Ikuti nama di `out/script_api.json`.
- **Enkripsi**: jangan bikin format sendiri kalau ingin impor profil lama; tiru
  PBKDF2+AES-256-CBC + salt per profil.
- **Legal**: jangan salin aset; dokumentasikan bahwa spesifikasi diturunkan dari
  observasi perilaku (clean-room: tim yang menulis kode tidak membaca kode asli —
  di sini memang tidak ada kode sumber yang tersedia).
