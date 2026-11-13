# 05 — Analisis Biner

## Fakta ELF

| Atribut | Nilai |
|---|---|
| Jenis | ELF64 x86-64, PIE (dynamically linked), `for GNU/Linux 2.6.32` |
| Ukuran | 12.325.896 byte |
| BuildID | `a86f6842b26a7313d1f4f022c3217b9970d6d1e7` |
| Simbol | **stripped** (tanpa `.symtab`); `.dynsym` 6.319 entri (impor Qt/libc) |
| Compiler | GCC 8.3.1 (Red Hat 8.3.1-3) + satu objek GCC 4.8.5 |
| Qt | 5.15.2 (shared, dibundel di `lib/`) |
| Hardening | NX (GNU_STACK RW), RELRO sebagian (tanpa BIND_NOW), 1 impor fortify/stack-chk |
| Build path | `/mnt/hgfs/Develop/WindTerm/…` (VMware shared folder) |

Tidak ada `.debug_*`, tidak ada nama fungsi internal → analisis harus
string-anchored (cari string fitur → offset section → xref di disassembly).

## Inventaris kelas (bocor dari string LSDA/exception + moc)

Pola arsitektur: `*Center` (manajer global), `*Session`/`*Commander`/`*Bridge`
(per-protokol), `*Pane`/`*View`/`*Bar` (UI), `Super*` (engine dokumen), `*Task` (async).

- **Komunikasi**: `SshBridge`, `SshCommander`, `TelnetSession`, `TelnetCommander`,
  `TcpSession`, `TcpCommander`, `TcpBridge`, `ProxyCommandSocket`, `ForwardingHandler`.
- **Tunnel/X**: `TunnelCenter`, `TunnelDialog`, `TunnelSession`, `ForwardingCenter`,
  `DynamicTunnel`, `XServerCenter`.
- **UI utama**: `KitView`, `KitBar`, `MuxDesktop`, `MuxPane`, `TerminalWidget`,
  `TerminalView`, `TextView`, `TermView`, `EditorView`, `GrepView`, `FileView`,
  `MessageBar`, `StatusBar`, `ToolBar`, `AddressBar`, `AppletBar`, `HighlightTextBar`.
- **Pane**: `SessionPane`, `FilerPane`, `ExplorerPane`, `OutlinePane`, `OutputPane`,
  `ShellPane`, `SenderPane`, `TransferPane`, `SearchPane`.
- **Manajer**: `TransferCenter`, `TransferTask`, `TransferBar`, `TriggerCenter`,
  `TriggerDialog`, `UuidCenter`, `DocumentTask`, `WidgetList`.
- **Engine dokumen**: `SuperCommander`, `SuperTerm`, `SuperScope`, `SuperPair`,
  `SuperOutline`, `SuperSession`, `RunStylesTemplate<Partition>`,
  `GapBuffer<CompressedGapBuffer…>` (buffer teks), `ApplicationTheme`.
- **Tmux**: `Tmux`, `Tmux::Window`, `Tmux::PaneWidget`.
- **Konfigurasi/secret**: `CTerminalConfig` (`changeMasterPassword`,
  `isMasterPasswordValid`), `MasterPasswordDialog`.
- **Third-party terdeteksi**: universalchardet (`nsBig5Prober`, …), JsonCpp,
  Oniguruma (`(*UTF)(?x)`), libssh 0.9.6, OpenSSL 1.1.1m, ICU 56, lrzsz.

## Skema secret (didokumentasikan, bukan dibuka)

```
plaintext → AES-256-CBC (EVP_aes_256_cbc) → base64 → field JSON
key       ← PBKDF2 (QPasswordDigestor::deriveKeyPbkdf2, QCryptographicHash) + salt "uuidSalt"
pengelola ← CTerminalConfig::changeMasterPassword / isMasterPasswordValid
UI        ← MasterPasswordDialog; setting "application.masterPassword"
```

Tanpa master password user, tidak ada jalan masuk yang sah — dan untuk reimplementasi
cukup meniru skema (PBKDF2-HMAC + AES-256-CBC + IV per-record + salt per profil).

## Cache `reopen.history` (belum sepenuhnya terurai)

- `global/reopen.history` (856 B): marker `b9 e7 e6 26` di offset 0 dan 114 → 2 record;
  tiap record berisi string berprefix panjang dengan kunci UTF-16BE `url`/`tab`/`data`.
- `terminal/reopen.history` (1683 B): tanpa marker; berisi id `$<uuid>` (ASCII) dan
  nilai `ssh -p 4422 …@…`.
- Marker tidak ditemukan di binary → header per-record (kemungkinan hash/checksum).
  Status: **cache, tidak perlu kompatibel**. Kalau perlu dibaca, heuristik
  `out/history.json` sudah cukup (string + masking).

## Langkah analisis lanjut (kalau mau lebih dalam)

```bash
# 1. Anchor string fitur → alamat .rodata → cari xref
python3 - <<'EOF'
data=open('WindTerm','rb').read(); print(hex(data.find(b'Duplicate Ses&sion')))
EOF
objdump -d --start-address=0x... --stop-address=0x... WindTerm | grep -B3 -A6 'lea.*rip'

# 2. Breakpoint runtime (butuh debug build? tidak; alamat relatif PIE + base)
gdb -q ./WindTerm -ex 'set follow-fork-mode child' -ex 'start' \
    -ex 'info proc mappings' -ex 'x/4i <base+offset>'

# 3. Trace syscall/file/network untuk memetakan I/O
strace -f -e trace=file,network -o /tmp/wt.log ./WindTerm

# 4. Rekomendasi tool lebih berat
#    radare2 / rizin: aaa; izz~session.; axt @ <addr>
#    Ghidra: import, auto-analyze, cari string "CTerminalConfig"
```

Batasan yang sudah terverifikasi: tanpa radare2/Ghidra, rekonstruksi fungsi per-fungsi
tidak ekonomis. Nilai terbesar justru ada di lapisan data (dok 02–04), bukan di kode mesin.
