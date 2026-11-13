# 04 — Protokol & Fitur

## Transport

| Protokol | Implementasi | Bukti |
|---|---|---|
| SSH-2 | **libssh 0.9.6** (`lib/libssh.so.4`, `SSH-2.0-libssh_0.9.6`) | `libssh-0.9.6/src/bignum.c` |
| Telnet | parser data-driven | `terminal/protocols/telnet.protocol` (`refs` IAC/DO/WILL…, `match`) |
| Serial | QtSerialPort | `serial.*` option, `serial` object JS |
| Local/Shell | spawn proses lokal | `session.protocol: "Shell"`, `process.arguments/workingDirectory` |
| SFTP | libssh sftp API | `sftp_async_open/mkdir/read…`, `sftp.*` config |
| ZMODEM/XMODEM/YMODEM | binari `vendors/lrzsz/{rz,sz}` | opsi `modem.defaultUploadProtocol: ZMODEM`, `--xmodem`, `1024 (&YModem-1K)` |
| KERMIT | disebut sebagai protokol | string `KERMIT` |
| X11 | **X server ter-embed** | `xserver.autoStart/displayNumber/windowMode/xkbModel/…`, `xserver.clipboard` |

Tidak ada bukti dukungan mosh/rlogin/rdp/ftp.

## SSH

- Cipher yang diiklankan (string urutan preferensi): `aes256-gcm@openssh.com`,
  `aes128-gcm@openssh.com`, `chacha20-poly1305@openssh.com`, `aes256-ctr`,
  `aes192-ctr`, `aes128-ctr`, `aes256-cbc`, `aes192-cbc`, `aes128-cbc`,
  `blowfish-cbc`, `3des-cbc` (legacy tetap ada).
- Auth: agent (`ssh.authAgent`), GSSAPI+MIC (`ssh.authGssapiWithMic`),
  keyboard-interactive (`ssh.authKeyboardInteractive`), password, one-key
  (`terminal.loginWizard.defaultAuthType: "OneKey"`).
- Agent forwarding (`ssh.agentForwarding`) dengan dialog izin; pesan error
  `Agent authentication failed, please try another method`.
- **Jump host berantai sampai 4 hop**: `session.proxyJumpServer1..4`.
- **ProxyCommand**: `session.proxyCommand` + kelas `ProxyCommandSocket`.
- Proxy HTTP/SOCKS: `session.proxy`, `proxyHost/Port/User/Password/Dns/Environment`;
  `application.proxy: "None"` default.
- Keepalive: `session.keepAlive`, `tcpKeepAlive`, `tcpLowDelay`,
  `tcpReceiveBufferSize`, `tcpSendBufferSize`, `connectionTimeout`.
- Ekspektasi prompt untuk auto-login: `terminal.expect.username`
  (`username:|login:`) dan `terminal.expect.password` (`password:|password for \S+:`) —
  dipakai `terminal.expect`, `session.autoLogin`, `loginWizard`.

## Tunnel / forwarding

Kelas: `TunnelCenter`, `TunnelDialog`, `TunnelSession`, `ForwardingCenter`,
`ForwardingHandler`, `DynamicTunnel`, `ProxyCommandSocket`.
Tipe: **Local** (`localForward`), **Remote**, **Dynamic** (SOCKS). Ikon status per tipe:
`king::tunnelLocal/Dynamic/Remote` + varian `…Active/…Error/…Small`.
Sesi bisa punya bonding tunnel ("remove the selected sessions and binding tunnels").

## Terminal emulation

- 10 definisi: vt52/100/102/220/340/420/520, xterm, xterm-256color, tmux-256color.
- Semua escape sequence didefinisikan regex di `.term` (`input.match`, `output.normal`,
  `output.application`, `input.refs`, `deviceAttributes`).
- 16 warna ANSI sebagai property `terminal.ansi*` (bisa diubah skrip).
- Mode: `altScreen`, `autoWrapMode`, `cursorKeysMode`, `formatOtherKeys`,
  `backspaceKey`, `deleteKey`, `metaModifierKey`, `altModifierKey`, `mouseTracking`
  (klik/double/right/wheel per-event), `bellStyle`, `answerBack`.
- Buffer: `scrollbackLimit`, wrap (`terminal.text.wrapMode/wrapColumn`), hex view
  (`text.hexBase/hexColumns/hexGroupChars`), fold/highlight, multiple caret,
  column marker, indent guide.
- **Local mode** vs Remote mode (`King.LocalMode`/`RemoteMode`) — input dikirim ke
  pane editor lokal, bukan ke remote.

## Autocomplete & history

- 3814 `.command` (name/synopsis/options) + `.complete` regions per shell.
- History: `terminal.commandHistory.{days,size,storage}`, file
  `schemes/<sistem>/commands.history` (terenkripsi, lihat doc 02 §Enkripsi).
- Config: `terminal.autoComplete.*` (command name, option, parameter, history,
  quick command, threshold, visibleRows, preselectBestMatch).
- Trigger `triggers.config`: regex → kirim teks, jalankan JS, atau warnai baris.

## File transfer & filer

- SFTP browser dua panel (`filer` object 36 method; `filer.*` option), permission
  file/folder, preserve mtime (`sftp.*`).
- Antrean transfer dengan 39 status/properti (`transfer.maxFileDescriptors`,
  `maxLocalChunkSize`, `maxRemoteChunkSize`, `congestionStrategy`,
  `enableAsyncFile/MappedFile/NullFile`, `speed`, `leftTime`, `weights`).
- ZMODEM/XMODEM/YMODEM/KERMIT untuk sesi serial/telnet/ssh non-sftp
  (pakai `rz`/`sz` bundled).

## tmux & mux lokal

- Integrasi tmux: kelas `Tmux`, `Tmux::Window`, `Tmux::PaneWidget`, sinyal
  `onListWindows`, `onTmuxWindowsChanged/Removed`, `tmuxControlModeEntered/Exited`,
  `tmuxPaneCwdChanged`, `tmuxPaneNameChanged`; terminal `tmux-256color` disertakan.
- Mux lokal: `MuxDesktop`/`MuxPane`/`MuxPaneGroup` + 29 action `Mux.*`
  (split/tab/pane movement) — mirip tiling window manager internal.
- Docking: 8 pane (`Session, Filer, Explorer, Outline, Project, Output, Shell,
  Sender, Transfer`) dengan action `Dock.TogglePane*`.

## Fitur aplikasi lain

- 34 locale (`global/locales/*.locale`), tema GUI+teks (`dige-*`), ikon SVG bertema.
- Logging sesi: `session.log*` + `userLog*` (type/option/pattern/size/file).
- Clipboard remote (OSC 52) dengan konfirmasi keamanan per sesi:
  `allowRemoteReadClipboard`, `allowRemoteWriteClipboard`.
- Master password + lock screen (`application.lockScreenTimeout`, `window.lockScreen`).
- Editor bawaan (kit `Editor`, 20 action) + editor eksternal
  (`transfer.useDefaultEditor`, `filer.openWithDefaultEditor`).
- Quick command bar / command palette (`quickbar.*`, `window.openCommandPalette`),
  focus mode (`focusMode.*`), search engine context menu (`application.searchEngines`).
- X server ter-embed: `xserver.autoStart`, `displayNumber`, `windowMode`
  (`MultiWindows`), `xkbModel: pc105`, `clipboard`, `primarySelection`, `trayIcon`.
