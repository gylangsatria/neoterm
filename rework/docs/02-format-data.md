# 02 — Format Data

Parser WindTerm = **JsonCpp** (lihat `license.txt`), jadi JSON-nya "longgar":

- UTF-8, sering **BOM**, line ending **CRLF**.
- Komentar `//` dan `/* */` di mana saja, termasuk yang "menelan" koma: `"kits": ["Editor"] //,`
- String boleh berisi **newline mentah** (regex multi-baris di `.term`/`.lexer`).
- Trailing comma boleh.

Normalisasi minimal (dipakai `re/tools/wind_inventory.py:strip_comments`):
buang BOM → buang komentar di luar string → escape CR/LF/TAB di dalam string → buang
trailing comma → `json.loads`. Jika gagal, coba `yaml.safe_load` (file `.command`/`.applet`).
12 file gagal parse: `gui.theme`/`icon.theme` (bukan JSON, lihat §6) dan 5 `.command`
yang sintaks YAML-nya tidak standar.

## 1. `global/wind.config` — setting aplikasi (124 key, 12 namespace)

Format: satu objek flat, key `namespace.nama`. Namespace: `application`, `editor`,
`filer`, `focusMode`, `grep`, `outline`, `output`, `quickbar`, `tabbar`, `terminal`,
`text`, `xserver`. Contoh: `application.themeGui`, `application.lockScreenTimeout`,
`application.searchEngines` (array `{text, icon, url}`), `terminal.askBeforeCloseTab`,
`tabbar.selectionBehaviorOnRemove`.

## 2. `terminal/configs/session.config` — default sesi (87 key)

Mencakup `serial.*` (baudRate/dataBits/parity/stopBits/flowControl), `ssh.*`
(agentForwarding, authAgent, authGssapiWithMic, authKeyboardInteractive),
`sftp.*` (permission, preserve mtime), `modem.*` (protokol upload default ZMODEM),
`process.locale`, `shell.sysmon`, `session.*` (lihat §10).

## 3. `terminal/configs/menu.config` — definisi menu

Objek; key = nama menu (`Kit`, `Kit More`, `Dock`, `Layout`, `MuxPaneGroup`,
`Navigation List`, `Filer History`, `Filer More`, `Explorer Popup`, `Filer Popup`,
`Outline More`, `Outline Popup`, `Session Popup`, `TabGroup Popup`, `Transfer Popup`,
`View Popup`, `View Margin Popup`, `View Shift Popup`, `View Ctrl Popup`,
`View Alt Popup`, `View Meta Popup`, `ViewTab Popup`, `Session`, `Edit`, `Search`,
`Selection`, `Goto`, `View`, `Mode`, `Tool`, `Window`, `Help`).
Item berupa `{"Menu": "…"}`, `{"Action": "Domain.Nama"}`, `{"Sepa…": …}`,
`{"CommandBar": …}` dll — semuanya deklaratif.

`toolbar.config`: `{ToolBar: "Standard"}` + entri `{"Action": …}`, `{"AddressBar": true}`.
`statusbar.config`: array `{type: "button", init: "(button) => { … }"}` — statusbar
**ditulis dalam JS**, memakai `window`, `qsTr`, `King.LocalMode`.

## 4. `global/wind.actions` — registry aksi (526 entri)

```
"Domain.Nama": { text, icon, script | action, state, kits: ["Editor", …] }
```
- `script`: lambda JS `() => {…}` atau `(action) => {…}` (menerima objek action).
- `action`: delegasi ke id lain (`"Target": "Window.KitMore"`).
- `kits`: daftar kit/mode tempat aksi muncul (mis. `Editor`).
Domain: Text 226, Window 94, Terminal 52, FilerPane 35, Mux 29, Editor 20,
OutlinePane 11, Dock 9, SessionPane 9, Application 8, OutputPane 8, Tool 8,
Tmux 7, SenderPane 5, TransferPane 3, Help 2.

## 5. `global/wind.keymaps` — array keymap

`{ keys: "<regex dengan named group>", modes: "command, local", script|action: … }`
Contoh: `keys: "(?P<keys>\\\\d*(…|g[eEg]|z[jk]))"`, handler memanggil
`window.activeText.movePosition(...)` / `gotoPosition(...)`.
`modes` = mode editor/terminal (command, local, …) → implementasi vi/emacs mode.

`global/wind.variables` — map `{Nama: {detail, value}}`; `value` = lambda JS,
dipakai template `GetVariable` di tool/autocomplete (`${Selection}`, `${FilePath}`, …).

`global/palettes/*.palette` — `{trigger, comment, filterable, events, script}`;
`trigger` = prefix ketikan (`":"`), `events = "enterEvent, leaveEvent, filterEvent, commitEvent"`,
`script(event, filter, selection)`.

## 6. Tema

- `scheme.theme` (JSON): `{styles: {…}, scopes: {…}}` — warna per scope lexer.
- `gui.theme` = **Qt stylesheet (QSS)** walau berekstensi `.theme`:
  `ApplicationPalette { qproperty-link: #007acc; … }`, `QWidget { font-family: … }`.
- `icon.theme` = CSS gaya SVG (`@charset "UTF-8"; .breadcrumb .brush { fill: … }`)
  dipakai QtSvg untuk ikon vektor bertema.

## 7. Scheme per sistem (`terminal/schemes/<sistem>/`)

`.system` = metadata: `{System, Catalog, Abbreviation, Description, CaseSensitive,
lexer, supportsDetectShellCwd}`.
`.lexer` = grammar gaya TextMate: `{name, scopeName, patterns, repository}` dengan
regex Oniguruma (`(*UTF)(?x)(?m)`), capture → nama scope (`prompt.line.linux`,
`sign.directive.prompt.linux`).
`.pair` = `{masks[], barriers[], blocks[]}` untuk highlight pasangan/brace.
`.outline` = `{type:"level", patterns[], regions[]}`; region punya `title: "${command}"`.
`.fold` = `{type:"level", greedy, patterns[], regions[]}`; region punya `text` + `sequence`.
`.complete` = `{regions:[{scope, icon, pull, push, triggers:[{scope, match}]}]}`.
`.appletbar` = `{import: ["sysmon/linux/sysmon.applet", "linux/", "git/"]}`.

## 8. `terminal/terms/*.term` — definisi terminal (10 file)

`{deviceAttributes:[escape…], input:{refs:{CAN,ESC,CSI…}, match:"(?x)…"},
output:{normal:…, application:…}}`. Parser VT **berbasis regex** yang di-load runtime —
inilah cara menambah/memodifikasi perilaku escape sequence tanpa patch binary.
File: vt52, vt100, vt102, vt220, vt340, vt420, vt520, xterm, xterm-256color, tmux-256color.

## 9. `terminal/protocols/telnet.protocol`

`{protocol:{refs:{SE,SB,WILL,WONT,DO,DONT,IAC…}, match:"…"}}` — negosiasi telnet
didefinisikan sebagai pola, bukan kode.

`terminal/commands/<sistem>/*.command` (3814): YAML
`{description, synopses: [], options: ["-A, --show-all: …", …]}` untuk autocomplete.
`terminal/applets/<nama>/<os>/*.applet`: YAML
`{name, author, version, uuid, type: button, init: |‑ (button) => {…}}`.

`terminal/configs/triggers.config`: array `{name, description, enabled, type, uuid,
targetSystems, settings}`; `settings` = `{action|actions, script, text,
text.pattern, text.matchRegex, text.lineColor, text.lineStyle}` — trigger
regex → kirim teks/JS/warnai baris.

## 10. Profil pengguna `~/.wind/profiles/<nama>.v10/`

```
user.config                     setting efektif (overlay wind.config)
terminal/user.sessions          array sesi, key "session.*"
terminal/onekeys.config         array one-key login (field auth terenkripsi)
terminal/schemes/<sistem>/…     commands.history, dsb
global/reopen.history           cache window/tab terakhir (biner)
terminal/reopen.history         cache tab sesi terakhir (biner)
```

Namespace `session.*` (49 key di binary): `uuid,label,group,icon,description,protocol,
system,target,port,user,term,charset,proxy,proxyCommand,proxyDns,proxyEnvironment,
proxyHost,proxyPort,proxyUser,proxyPassword,proxyWorkingDirectory,proxyJumpServer1..4,
oneKey,oneKeyType,logType,logOption,logFilePath,logFileSize,logPattern,userLog*,
autoLogin,autoExecution,autoExecutionDelay,keepAlive,tcpKeepAlive,tcpLowDelay,
tcpReceiveBufferSize,tcpSendBufferSize,connectionTimeout,allowRemoteReadClipboard,
allowRemoteWriteClipboard,dataType,color`.

### Enkripsi secret

- Field sensitif disimpan sebagai string base64 (mis. `auth` di `onekeys.config`,
  `commands.history`).
- Algoritma dari simbol: **`EVP_aes_256_cbc`** + **`QPasswordDigestor::deriveKeyPbkdf2`**
  + salt `uuidSalt`, dikelola `CTerminalConfig::changeMasterPassword` /
  `isMasterPasswordValid`; setting `application.masterPassword`.
- Blob teramati 176 byte → konsisten dengan 16-byte IV + ciphertext kelipatan 16
  (hipotesis, tidak diverifikasi dengan dekripsi).
- Artinya: tanpa master password user, isi terenkripsi tidak dapat dibaca —
  dan memang tidak perlu untuk reimplementasi (cukup tiru skemanya).

### Cache biner `reopen.history`

Format tak terdokumentasi; observasi: marker `b9 e7 e6 26` di awal record
(offset 0 dan 114 di `global/reopen.history`), diikuti `u32`, lalu string
panjang-berprefix dengan kunci UTF-16BE `url`, `tab`, `data` (lihat `out/history.json`).
Anggap **cache yang boleh dibuang**; jangan jadikan target kompatibilitas.
