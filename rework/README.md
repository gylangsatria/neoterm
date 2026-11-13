# WindTerm 2.7.0 — Reverse Engineering Dossier

Hasil analisis read-only terhadap `/media/gylang/DATA/Apps/WindTerm_2.7.0`.
Tujuannya: **spesifikasi perilaku + format** supaya aplikasi setara bisa dibangun ulang,
bukan menyalin aset/binari WindTerm.

## Isi

| File | Isi |
|---|---|
| `docs/01-arsitektur.md` | Stack, dependensi, layout direktori, model data-driven |
| `docs/02-format-data.md` | Semua format file (JSONC, YAML, QSS, .term, .lexer, profil, enkripsi) |
| `docs/03-scripting-api.md` | Mesin JS, 383 member API, hook actions/keymaps/statusbar/applet |
| `docs/04-protokol-fitur.md` | SSH, telnet, serial, tunnel, transfer, tmux, encoding |
| `docs/05-modul-biner.md` | Fakta ELF, inventaris kelas, skema secret, langkah analisis lanjut |
| `docs/06-roadmap-reimplementasi.md` | Milestone + pilihan stack untuk reimplementasi bersih |
| `ROADMAP.md` | Rencana eksekusi: keputusan stack, milestone M0–M7, kriteria terima, cut list |
| `out/*.json` | Data mesin: `actions.json` (526), `options.json` (269), `script_api.json` (383), `formats.json`, `profile.json`, `history.json`, `elf.json` |

## Jalankan toolkit

```bash
python3 tools/wind_inventory.py all          # semua subcommand
python3 tools/wind_inventory.py api actions  # selektif
```

Subcommand: `elf api actions options formats profile history`.
Semua output ke `out/`, tidak menyentuh instalasi. Field sensitif (token/target
di `~/.wind`) dimasking jadi `<blob>`. Instalasi WindTerm dicari otomatis; jika tidak
ketemu, set `WINDTERM_APP=/path/ke/WindTerm_2.7.0`.

## Temuan inti (TL;DR)

1. Ini **aplikasi Qt 5.15.2 yang sangat data-driven**: 526 action, 383 method JS,
   269 option key, 34 locale, 10 definisi terminal, 3814 definisi command —
   hampir semua perilaku didefinisikan di file teks, bukan di C++.
2. Binary 12 MB **stripped**, tapi string exception/LSDA membocorkan nama kelas
   internal (`TextView`, `TerminalWidget`, `TransferTask`, `TunnelCenter`, `SuperCommander`, dst).
3. Data pengguna di `~/.wind/profiles/<profil>.v10`. Sebagian field dienkripsi
   AES-256-CBC + PBKDF2 (master password) — didokumentasikan, tidak dibobol.
4. Ada mesin JS (QJSEngine) sebagai *extension surface* resmi: keymap, statusbar,
   applet, trigger, variable, menu/action semuanya bisa ditulis user tanpa patch binary.

## Batas kerja

`license.txt` = lisensi freeware "AS IS" (KingToolbox). File `*.term`, `*.lexer`,
`*.protocol` membawa header "private and proprietary ... copy, modify ... is NOT allowed".
Karena itu: yang dihasilkan di sini adalah **spesifikasi dan tooling**, bukan salinan aset.
Untuk reimplementasi, turunkan definisi terminal dari `terminfo`/`ncurses` dan tulis
lexer sendiri — bukan menyalin file `.term`/`.lexer` milik WindTerm.

Tidak termasuk lingkup: bypass lisensi/aktivasi, dekripsi secret tanpa master password
milik pengguna, redistribusi binari.
