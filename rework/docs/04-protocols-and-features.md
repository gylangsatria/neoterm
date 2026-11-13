# 04 — Protocols & Features

## Transport

| Protocol | Implementation | Evidence |
|---|---|---|
| SSH-2 | **libssh 0.9.6** (`lib/libssh.so.4`, `SSH-2.0-libssh_0.9.6`) | `libssh-0.9.6/src/bignum.c` |
| Telnet | data-driven parser | `terminal/protocols/telnet.protocol` (`refs` IAC/DO/WILL…, `match`) |
| Serial | QtSerialPort | `serial.*` options, `serial` JS object |
| Local/Shell | local process spawn | `session.protocol: "Shell"`, `process.arguments/workingDirectory` |
| SFTP | libssh sftp API | `sftp_async_open/mkdir/read…`, `sftp.*` config |
| ZMODEM/XMODEM/YMODEM | `vendors/lrzsz/{rz,sz}` binaries | `modem.defaultUploadProtocol: ZMODEM`, `--xmodem`, `1024 (&YModem-1K)` |
| KERMIT | mentioned as a protocol | `KERMIT` string |
| X11 | **embedded X server** | `xserver.autoStart/displayNumber/windowMode/xkbModel/…`, `xserver.clipboard` |

No evidence of mosh/rlogin/rdp/ftp support.

## SSH

- Advertised ciphers (preference order string): `aes256-gcm@openssh.com`,
  `aes128-gcm@openssh.com`, `chacha20-poly1305@openssh.com`, `aes256-ctr`,
  `aes192-ctr`, `aes128-ctr`, `aes256-cbc`, `aes192-cbc`, `aes128-cbc`,
  `blowfish-cbc`, `3des-cbc` (legacy still present).
- Auth: agent (`ssh.authAgent`), GSSAPI+MIC (`ssh.authGssapiWithMic`),
  keyboard-interactive (`ssh.authKeyboardInteractive`), password, one-key
  (`terminal.loginWizard.defaultAuthType: "OneKey"`).
- Agent forwarding (`ssh.agentForwarding`) with a permission dialog; error message
  `Agent authentication failed, please try another method`.
- **Chained jump hosts up to 4 hops**: `session.proxyJumpServer1..4`.
- **ProxyCommand**: `session.proxyCommand` + `ProxyCommandSocket` class.
- HTTP/SOCKS proxy: `session.proxy`, `proxyHost/Port/User/Password/Dns/Environment`;
  `application.proxy: "None"` by default.
- Keepalive: `session.keepAlive`, `tcpKeepAlive`, `tcpLowDelay`,
  `tcpReceiveBufferSize`, `tcpSendBufferSize`, `connectionTimeout`.
- Prompt expectations for auto-login: `terminal.expect.username`
  (`username:|login:`) and `terminal.expect.password` (`password:|password for \S+:`) —
  used by `terminal.expect`, `session.autoLogin`, `loginWizard`.

## Tunnels / forwarding

Classes: `TunnelCenter`, `TunnelDialog`, `TunnelSession`, `ForwardingCenter`,
`ForwardingHandler`, `DynamicTunnel`, `ProxyCommandSocket`.
Types: **Local** (`localForward`), **Remote**, **Dynamic** (SOCKS). Status icons per
type: `king::tunnelLocal/Dynamic/Remote` plus `…Active/…Error/…Small` variants.
Sessions can have bonding tunnels ("remove the selected sessions and binding
tunnels").

## Terminal emulation

- 10 definitions: vt52/100/102/220/340/420/520, xterm, xterm-256color,
  tmux-256color.
- All escape sequences are regexes in `.term` (`input.match`, `output.normal`,
  `output.application`, `input.refs`, `deviceAttributes`).
- 16 ANSI colors as `terminal.ansi*` properties (scriptable).
- Modes: `altScreen`, `autoWrapMode`, `cursorKeysMode`, `formatOtherKeys`,
  `backspaceKey`, `deleteKey`, `metaModifierKey`, `altModifierKey`, `mouseTracking`
  (click/double/right/wheel per event), `bellStyle`, `answerBack`.
- Buffer: `scrollbackLimit`, wrap (`terminal.text.wrapMode/wrapColumn`), hex view
  (`text.hexBase/hexColumns/hexGroupChars`), fold/highlight, multiple carets,
  column marker, indent guide.
- **Local mode** vs Remote mode (`King.LocalMode`/`RemoteMode`) — input goes to a
  local editor pane instead of the remote side.

## Autocomplete & history

- 3814 `.command` files (name/synopsis/options) + `.complete` regions per shell.
- History: `terminal.commandHistory.{days,size,storage}`, file
  `schemes/<system>/commands.history` (encrypted, see doc 02 "Secret encryption").
- Config: `terminal.autoComplete.*` (command name, option, parameter, history,
  quick command, threshold, visibleRows, preselectBestMatch).
- Trigger `triggers.config`: regex → send text, run JS, or colorize the line.

## File transfer & filer

- Two-panel SFTP browser (`filer` object with 36 methods; `filer.*` options), file
  and folder permissions, preserve mtime (`sftp.*`).
- Transfer queue with 39 status/property fields (`transfer.maxFileDescriptors`,
  `maxLocalChunkSize`, `maxRemoteChunkSize`, `congestionStrategy`,
  `enableAsyncFile/MappedFile/NullFile`, `speed`, `leftTime`, `weights`).
- ZMODEM/XMODEM/YMODEM/KERMIT for serial/telnet/non-sftp SSH sessions
  (using bundled `rz`/`sz`).

## tmux & local mux

- tmux integration: classes `Tmux`, `Tmux::Window`, `Tmux::PaneWidget`, signals
  `onListWindows`, `onTmuxWindowsChanged/Removed`, `tmuxControlModeEntered/Exited`,
  `tmuxPaneCwdChanged`, `tmuxPaneNameChanged`; the `tmux-256color` terminal is
  included.
- Local mux: `MuxDesktop`/`MuxPane`/`MuxPaneGroup` + 29 `Mux.*` actions
  (split/tab/pane movement) — an internal tiling window manager.
- Docking: 8 panes (`Session, Filer, Explorer, Outline, Project, Output, Shell,
  Sender, Transfer`) with `Dock.TogglePane*` actions.

## Other application features

- 34 locales (`global/locales/*.locale`), GUI+text themes (`dige-*`), themed SVG
  icons.
- Session logging: `session.log*` + `userLog*` (type/option/pattern/size/file).
- Remote clipboard (OSC 52) with a per-session security confirmation:
  `allowRemoteReadClipboard`, `allowRemoteWriteClipboard`.
- Master password + lock screen (`application.lockScreenTimeout`, `window.lockScreen`).
- Built-in editor (kit `Editor`, 20 actions) plus external editor
  (`transfer.useDefaultEditor`, `filer.openWithDefaultEditor`).
- Quick command bar / command palette (`quickbar.*`, `window.openCommandPalette`),
  focus mode (`focusMode.*`), search-engine context menu
  (`application.searchEngines`).
- Embedded X server: `xserver.autoStart`, `displayNumber`, `windowMode`
  (`MultiWindows`), `xkbModel: pc105`, `clipboard`, `primarySelection`, `trayIcon`.
