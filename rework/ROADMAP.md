# ROADMAP — NeoTerm

Rencana eksekusi untuk membangun terminal multiplexer bergaya WindTerm **berdasarkan
dossier di repo ini** (`docs/01–06`, `out/*.json`), bukan dengan menyalin aset atau
binari WindTerm.

## 0. Jawaban singkat

**Bisa** — untuk aplikasi *setara fungsi*, bukan klon 1:1. Data di repo ini adalah
spesifikasi perilaku + format; ia sengaja tidak memuat implementasi.

| Tersedia di repo | Tidak tersedia |
|---|---|
| 526 id action (`out/actions.json`) + distribusi per domain | 480 body `script` action (hanya `kind/text/target`) |
| 269 option key, 13 namespace (`out/options.json`) | nilai default 269 option itu |
| 383 member API JS di 17 objek (`out/script_api.json`) | semantik/tipe pasti tiap member |
| 18 keluarga format + contoh key (`out/formats.json`) | isi lengkap file aset |
| 10 definisi terminal, 8 skema sistem, 3814 command, 34 locale (nama saja) | tabel regex VT, lexer, outline, fold, halaman help command |
| Fakta transport: libssh 0.9.6, cipher, jump 1..4, tunnel, X server, lrzsz | kode internal (ELF stripped, tanpa `.symtab` → tanpa decompile) |

Konsekuensi praktis:

- **Jalur cepat**: ambil mesin standar yang sudah ada (parser VT, SSH, PTY, JS engine),
  tulis sendiri lapisan data + UI. Bagian "mahal" WindTerm ada di lapisan data, dan
  lapisan itu bisa ditulis ulang dari nama/kontrak di `out/`.
- **Jalur mahal (jangan)**: memorting 526 action secara identik + 3814 dokumen command +
  34 locale. Itu transkripsi, bukan engineering, dan lisensinya melarang penyalinan.
- Aset asli ada di `/media/gylang/DATA/Apps/WindTerm_2.7.0` (boleh dibaca untuk
  **observasi perilaku** dan mengisi celah data, tidak boleh disalin ke repo ini).

Target realistis: **v1.0 (daily driver) ≈ 10–14 minggu solo**, paritas fitur utama
≈ 6–8 bulan. Tanpa X server ter-embed, tanpa tmux control mode, tanpa ZMODEM/KERMIT.

## 1. Ruang lingkup

**v1.0 — "dipakai kerja tiap hari" (kriteria lulus):**

1. Tab + split pane; local shell (PTY) dan SSH (password, key, agent).
2. `vim`, `htop`, `tmux` jalan; vttest bagian 1–2 lolos; 256 warna; alt screen; mouse.
3. Scrollback + search, seleksi, copy/paste, link klik, OSC 52 dengan konfirmasi.
4. Sesi tersimpan (JSON) + profil + master password (PBKDF2 + AES-256-CBC) + lock screen.
5. Jump host berantai 1..4, keepalive, reconnect, ProxyCommand.
6. SFTP filer 2 panel + antrean transfer (upload/download, resume).
7. Config JSONC: `wind.config` setara, action registry, keymap, menu, toolbar,
   statusbar, 1 tema.
8. Script engine (QuickJS) + object graph inti; ≥60 action diport sebagai data.

**Cut list eksplisit (v1.1+):** telnet, serial, logging sesi, trigger, applet, command
palette, autocomplete 3814 command, 34 locale, tunnel lokal/remote/dinamis, tmux
control mode, X server ter-embed, ZMODEM, mux tiling penuh, hex/outline/fold editor,
impor biner `~/.wind/profiles/*.v10` (format cache & profil dianggap milik WindTerm).

## 2. Stack (keputusan, alasan)

Kondisi mesin ini (sudah dicek): `rustc 1.90` + `cargo` + `cmake` + `ninja` + `g++ 13`
ada; **Qt6 dev tidak ada** (`qmake6` tidak ditemukan); crates.io terjangkau.

| Lapisan | Pilihan | Alasan |
|---|---|---|
| Bahasa | Rust (edition 2024), satu binary | toolchain siap, tanpa dependensi Qt |
| Terminal core | crate `alacritty_terminal` (0.26) | grid, reflow, scrollback, seleksi, mouse/alt-screen sudah terbukti; jangan tulis ulang |
| UI/window | `eframe`/`egui` + `winit` | render cell = quad + galley monospace; hemat kode, lintas platform |
| PTY | `portable-pty` | spawn shell lokal |
| SSH/SFTP | `russh` (0.65) + `russh-sftp` | murni Rust, tanpa libssh sistem; direct-tcpip untuk jump host |
| Serial | `serialport` | fitur kecil (v1.1) |
| JS | `rquickjs` (0.14) | cukup untuk `let/const`, arrow, regex, closure — kontrak `docs/03` |
| Config | `serde` + `json5` (baca) / `serde_json` (tulis) | JSONC longgar; tulis selalu JSON ketat |
| Secret | `pbkdf2`, `aes`, `cbc`, `base64`, `rand` | tiru skema `docs/05`: PBKDF2-HMAC + AES-256-CBC, IV per record, salt per profil |
| Telnet | tulis sendiri ~200 baris (RFC 854 subset) | model pattern `.protocol` tidak sepadan biayanya |
| Font | fontconfig sistem (103 font monospace tersedia) | tanpa bundling font |

Alternatif (gate M0): kalau Qt6 dev dipasang, `C++20 + Qt6 + QJSEngine` memberi QSS,
menu/pane matang, dan `qsTr`/locale gratis. Tidak diambil sekarang karena paketnya
belum ada di mesin ini.


## 3. Struktur repo (mulai dari satu crate)

```
Cargo.toml            # satu crate; pecah jadi workspace hanya kalau compile > 60 s
src/main.rs           # entry + wiring
src/term/             # wrapper alacritty_terminal: feed, resize, query, clipboard
src/io/               # pty, ssh, sftp, telnet, serial, transfer queue
src/session/          # model sesi, profil, crypto, lock
src/script/           # engine + object graph (window/terminal/view/text/session/...)
src/ui/               # tab, pane, tabbar, statusbar, palette, dialog
src/data/             # loader config + registry action/keymap/menu
data/                 # config kita sendiri (ditulis tangan), TIDAK menyalin aset WindTerm
tests/                # fixture vttest + rekaman asciinema
```

Nama member object graph di `src/script/` **wajib ikut `out/script_api.json`**
(`window.activeText`, `text.movePosition`, `terminal.viewActivated`, `King.LocalMode`,
`qsTr`). Kalau namanya beda, semua action/keymap harus ditulis ulang — biaya terbesar
yang bisa dihindari.

## 4. Milestone

| # | Target | Estimasi | Kriteria terima (bisa dijalankan) |
|---|---|---|---|
| M0 | Skeleton + loader config + registry action | 1 minggu | `neoterm --dump` memuat config/action/keymap contoh dan mencetak `526 actions / 269 options` tanpa panic; `cargo test` hijau |
| M1 | Terminal core lokal | 2–3 minggu | `vim`, `htop`, `tmux` jalan; vttest 1–2 lolos; resize + reflow scrollback benar |
| M2 | SSH + jump + keepalive | 2–3 minggu | login 2-hop via `proxyJumpServer1..4`, reconnect, agent forwarding, password+key+agent |
| M3 | Sesi/profil + secret + lock screen | 1–2 minggu | simpan/muat sesi JSON; master password → field terenkripsi base64; lock setelah idle |
| M4 | Script engine + object graph + action data | 2–3 minggu | ≥60 action diport sebagai data; keymap contoh (`movePosition` gaya vi) jalan tanpa ubah kode Rust |
| M5 | SFTP filer + antrean transfer | 2–3 minggu | upload/download, pause/resume, permission, progress; 2 panel |
| M6 | Pane/tab/statusbar script/palette/trigger | 2 minggu | statusbar (Local/Remote, ukuran window) dari file JS; split/flip pane |
| M7 | Telnet, serial, logging, tema, locale | 2 minggu | paritas v1.0 penuh + 1 tema + 1 locale |

Urutan ini sengaja menaruh **engine JS di M4**, bukan di akhir: di WindTerm seluruh
menu/keymap/statusbar adalah data + JS, jadi engine lebih awal = paritas UI bertambah
dengan menulis file, bukan kode.

Tugas pendukung M0 (kecil, wajib):

- ~~`tools/wind_inventory.py` menghitung `APP` sebagai *parent* dari root repo dan gagal di
  lokasi ini (`FileNotFoundError: /media/gylang/DATA/global/wind.actions`). Perbaiki
  resolusi `APP` sebelum M0, supaya angka 526/269/383 di atas bisa direproduksi.~~
  **Selesai**: `find_app()` sudah memakai `WINDTERM_APP` + scan dua level di atas ROOT.
- Spike 2 hari (opsional, timeboxed): isi celah data lewat **observasi black-box** —
  jalankan WindTerm, baca nilai 269 option lewat surface skripnya sendiri, catat perilaku
  46 action berjenis `action` (delegasi). Kalau tidak selesai dalam 2 hari, pakai default
  pilihan sendiri dan lanjut; data itu bukan blocker.

## 5. Verifikasi

- Self-check gaya `tools/test_wind_inventory.py` (assert-based, tanpa framework).
- Parser VT: `vttest` + golden `infocmp -1 xterm-256color`; tabel kita **diturunkan dari
  terminfo/ncurses**, bukan dari `.term` WindTerm.
- Fixture rekaman sesi (asciinema/`script`) untuk scrollback, wrap, alt screen, mouse.
- Smoke test engine: statusbar + applet sysmon versi sendiri.
- Fuzz loader config dan framing SSH/telnet.

## 6. Risiko

| Risiko | Mitigasi |
|---|---|
| Kompatibilitas skrip runtuh karena nama member beda | nama dari `out/script_api.json` jadi kontrak; test mem-parse action/keymap contoh |
| Scope creep (X server, tmux control mode, mux tiling, ZMODEM) | daftar cut di §1; tidak masuk sebelum M7 |
| Enkripsi tidak bisa impor profil lama | tiru skema PBKDF2+AES-256-CBC; impor `.v10` biner bukan target |
| Format config WindTerm lebih longgar (newline mentah di string regex) | config kita JSONC ketat; normalisasi saat impor |
| Legal | tidak menyalin `.term`/`.lexer`/`.command`/ikon/locale; spesifikasi dari observasi perilaku |
| Estimasi molor di M1 (rendering + reflow) | `alacritty_terminal` menangani grid/reflow; jangan tulis sendiri |

## 7. Langkah berikutnya

1. ~~Patch resolusi `APP` di `tools/wind_inventory.py` + jalankan ulang `all`.~~
   **Selesai** — `find_app()` + `WINDTERM_APP` sudah ada; `all` mereproduksi
   `526/269/383`. Tanpa `src/` WindTerm di tetangga repo, jalankan dengan
   `WINDTERM_APP=/media/gylang/DATA/Apps/WindTerm_2.7.0`.
2. ~~`cargo init` + M0: loader JSONC, registry action dari `out/actions.json`, `--dump`.~~
   **Selesai** — `neoterm --dump` → `526 actions / 269 options`, 17 test hijau.
3. ~~M1 headless: engine + PTY tanpa GUI.~~ **Selesai sebagian** (tanpa install):
   `alacritty_terminal` + `portable-pty`, `--replay` (corpus) dan `--record`
   (program nyata lewat PTY). Bukti: `htop` render penuh di alt-screen, `vi`
   menerima input dan menulis file. **Belum**: `tmux` (tidak terpasang) dan
   `vttest` (interaktif, diganti corpus in-crate).
4. ~~Renderer `egui` di atas `Screen` + input keyboard.~~ **Selesai**:
   `--window` menggambar per-run (fg/bg/underline/strike/inverse), cursor, wheel
   (scrollback atau panah di alt-screen), resize → `pty.resize`, encoder keyboard
   (Ctrl/Alt, arrow app-mode, F1–F12). Verifikasi visual lewat `NEOTERM_SNAPSHOT`
   (PPM) tanpa screenshot tool host: `htop` tampil penuh, CJK via fontconfig.
5. ~~Mouse + seleksi + clipboard.~~ **Selesai**:
   - seleksi drag (`Selection::Simple` di engine, highlight overlay, rentang
     dipetakan balik ke scrollback), `Ctrl+Shift+C` menyalin.
   - `Ctrl+C`/`Ctrl+V` tanpa Shift tetap milik terminal (SIGINT / literal 0x16),
     karena `egui-winit` menerjemahkan Ctrl+C/X/V jadi event clipboard lebih dulu;
     Shift paste mengikuti mode bracketed paste.
   - mouse reporting SGR + fallback X10 (klik, drag, wheel 64/65) saat program
     meminta `MOUSE_MODE`; tanpa itu wheel jadi scrollback/panah.
   **Belum**: word/line select, shift-click, autoscroll saat drag ke luar jendela,
   link klik, search, scrollbar, pilih-primary (middle-click paste).
6. Berikutnya: scrollbar + search, lalu `tmux`/`vttest` saat paketnya ada.
