# 05 — Binary Analysis

## ELF facts

| Attribute | Value |
|---|---|
| Type | ELF64 x86-64, PIE (dynamically linked), `for GNU/Linux 2.6.32` |
| Size | 12,325,896 bytes |
| BuildID | `a86f6842b26a7313d1f4f022c3217b9970d6d1e7` |
| Symbols | **stripped** (no `.symtab`); `.dynsym` 6,319 entries (Qt/libc imports) |
| Compiler | GCC 8.3.1 (Red Hat 8.3.1-3) + one GCC 4.8.5 object |
| Qt | 5.15.2 (shared, bundled in `lib/`) |
| Hardening | NX (GNU_STACK RW), partial RELRO (no BIND_NOW), 1 fortify/stack-chk import |
| Build path | `/mnt/hgfs/Develop/WindTerm/…` (VMware shared folder) |

No `.debug_*` sections, no internal function names → analysis must be
string-anchored (find feature string → section offset → xref in disassembly).

## Class inventory (leaked by LSDA/exception strings + moc)

Architecture pattern: `*Center` (global managers), `*Session`/`*Commander`/`*Bridge`
(per protocol), `*Pane`/`*View`/`*Bar` (UI), `Super*` (document engines), `*Task`
(async).

- **Communication**: `SshBridge`, `SshCommander`, `TelnetSession`, `TelnetCommander`,
  `TcpSession`, `TcpCommander`, `TcpBridge`, `ProxyCommandSocket`, `ForwardingHandler`.
- **Tunnel/X**: `TunnelCenter`, `TunnelDialog`, `TunnelSession`, `ForwardingCenter`,
  `DynamicTunnel`, `XServerCenter`.
- **Main UI**: `KitView`, `KitBar`, `MuxDesktop`, `MuxPane`, `TerminalWidget`,
  `TerminalView`, `TextView`, `TermView`, `EditorView`, `GrepView`, `FileView`,
  `MessageBar`, `StatusBar`, `ToolBar`, `AddressBar`, `AppletBar`, `HighlightTextBar`.
- **Panes**: `SessionPane`, `FilerPane`, `ExplorerPane`, `OutlinePane`, `OutputPane`,
  `ShellPane`, `SenderPane`, `TransferPane`, `SearchPane`.
- **Managers**: `TransferCenter`, `TransferTask`, `TransferBar`, `TriggerCenter`,
  `TriggerDialog`, `UuidCenter`, `DocumentTask`, `WidgetList`.
- **Document engines**: `SuperCommander`, `SuperTerm`, `SuperScope`, `SuperPair`,
  `SuperOutline`, `SuperSession`, `RunStylesTemplate<Partition>`,
  `GapBuffer<CompressedGapBuffer…>` (text buffer), `ApplicationTheme`.
- **Tmux**: `Tmux`, `Tmux::Window`, `Tmux::PaneWidget`.
- **Config/secrets**: `CTerminalConfig` (`changeMasterPassword`,
  `isMasterPasswordValid`), `MasterPasswordDialog`.
- **Third-party detected**: universalchardet (`nsBig5Prober`, …), JsonCpp,
  Oniguruma (`(*UTF)(?x)`), libssh 0.9.6, OpenSSL 1.1.1m, ICU 56, lrzsz.

## Secret scheme (documented, not broken)

```
plaintext → AES-256-CBC (EVP_aes_256_cbc) → base64 → JSON field
key       ← PBKDF2 (QPasswordDigestor::deriveKeyPbkdf2, QCryptographicHash) + salt "uuidSalt"
manager   ← CTerminalConfig::changeMasterPassword / isMasterPasswordValid
UI        ← MasterPasswordDialog; setting "application.masterPassword"
```

Without the user's master password there is no legitimate way in — and for a
reimplementation it is enough to mirror the scheme (PBKDF2-HMAC + AES-256-CBC +
per-record IV + per-profile salt).

## `reopen.history` cache (not fully decoded)

- `global/reopen.history` (856 B): marker `b9 e7 e6 26` at offsets 0 and 114 → 2
  records; each record holds length-prefixed strings keyed by UTF-16BE
  `url`/`tab`/`data`.
- `terminal/reopen.history` (1683 B): no marker; contains ids `$<uuid>` (ASCII) and
  values like `ssh -p 4422 …@…`.
- The marker is not found in the binary → per-record header (probably a
  hash/checksum). Status: **cache, compatibility not required**. If it must be
  read, the heuristics in `out/history.json` are sufficient (strings + masking).

## Further analysis steps (if going deeper)

```bash
# 1. Anchor a feature string → .rodata address → find xref
python3 - <<'EOF'
data=open('WindTerm','rb').read(); print(hex(data.find(b'Duplicate Ses&sion')))
EOF
objdump -d --start-address=0x... --stop-address=0x... WindTerm | grep -B3 -A6 'lea.*rip'

# 2. Runtime breakpoints (no debug build needed; PIE base + relative address)
gdb -q ./WindTerm -ex 'set follow-fork-mode child' -ex 'start' \
    -ex 'info proc mappings' -ex 'x/4i <base+offset>'

# 3. Trace syscalls/file/network to map I/O
strace -f -e trace=file,network -o /tmp/wt.log ./WindTerm

# 4. Recommendations for heavier tooling
#    radare2 / rizin: aaa; izz~session.; axt @ <addr>
#    Ghidra: import, auto-analyze, search for the string "CTerminalConfig"
```

Verified limitation: without radare2/Ghidra, function-by-function reconstruction is
not economical. The real value is in the data layer (docs 02–04), not in the engine
code.
