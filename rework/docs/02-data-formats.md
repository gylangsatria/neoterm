# 02 — Data Formats

WindTerm's parser is **JsonCpp** (see `license.txt`), so the JSON is "loose":

- UTF-8, often with a **BOM**, **CRLF** line endings.
- `//` and `/* */` comments anywhere, including ones that "swallow" a comma:
  `"kits": ["Editor"] //,`
- Strings may contain **raw newlines** (multi-line regexes in `.term`/`.lexer`).
- Trailing commas allowed.

Minimal normalization (used by `re/tools/wind_inventory.py:strip_comments`):
drop BOM → strip comments outside strings → escape CR/LF/TAB inside strings →
drop trailing commas → `json.loads`. On failure, try `yaml.safe_load` (`.command`/
`.applet` files). 12 files fail to parse: `gui.theme`/`icon.theme` (not JSON, see
§6) and 5 `.command` files whose YAML syntax is non-standard.

## 1. `global/wind.config` — application settings (124 keys, 12 namespaces)

Format: one flat object, keys `namespace.name`. Namespaces: `application`,
`editor`, `filer`, `focusMode`, `grep`, `outline`, `output`, `quickbar`, `tabbar`,
`terminal`, `text`, `xserver`. Examples: `application.themeGui`,
`application.lockScreenTimeout`, `application.searchEngines` (array of
`{text, icon, url}`), `terminal.askBeforeCloseTab`,
`tabbar.selectionBehaviorOnRemove`.

## 2. `terminal/configs/session.config` — session defaults (87 keys)

Covers `serial.*` (baudRate/dataBits/parity/stopBits/flowControl), `ssh.*`
(agentForwarding, authAgent, authGssapiWithMic, authKeyboardInteractive),
`sftp.*` (permission, preserve mtime), `modem.*` (default upload protocol ZMODEM),
`process.locale`, `shell.sysmon`, `session.*` (see §10).

## 3. `terminal/configs/menu.config` — menu definitions

Object; key = menu name (`Kit`, `Kit More`, `Dock`, `Layout`, `MuxPaneGroup`,
`Navigation List`, `Filer History`, `Filer More`, `Explorer Popup`, `Filer Popup`,
`Outline More`, `Outline Popup`, `Session Popup`, `TabGroup Popup`, `Transfer Popup`,
`View Popup`, `View Margin Popup`, `View Shift Popup`, `View Ctrl Popup`,
`View Alt Popup`, `View Meta Popup`, `ViewTab Popup`, `Session`, `Edit`, `Search`,
`Selection`, `Goto`, `View`, `Mode`, `Tool`, `Window`, `Help`).
Items are `{"Menu": "…"}`, `{"Action": "Domain.Name"}`, `{"Sepa…": …}`,
`{"CommandBar": …}` etc. — all declarative.

`toolbar.config`: `{ToolBar: "Standard"}` + entries `{"Action": …}`,
`{"AddressBar": true}`.
`statusbar.config`: array of `{type: "button", init: "(button) => { … }"}` — the
statusbar is **written in JS**, using `window`, `qsTr`, `King.LocalMode`.

## 4. `global/wind.actions` — action registry (526 entries)

```
"Domain.Name": { text, icon, script | action, state, kits: ["Editor", …] }
```
- `script`: JS lambda `() => {…}` or `(action) => {…}` (receives the action object).
- `action`: delegation to another id (`"Target": "Window.KitMore"`).
- `kits`: list of kits/modes where the action appears (e.g. `Editor`).
Domains: Text 226, Window 94, Terminal 52, FilerPane 35, Mux 29, Editor 20,
OutlinePane 11, Dock 9, SessionPane 9, Application 8, OutputPane 8, Tool 8,
Tmux 7, SenderPane 5, TransferPane 3, Help 2.

## 5. `global/wind.keymaps` — keymap array

`{ keys: "<regex with named group>", modes: "command, local", script|action: … }`
Example: `keys: "(?P<keys>\\\\\\d*(…|g[eEg]|z[jk]))"`, the handler calls
`window.activeText.movePosition(...)` / `gotoPosition(...)`.
`modes` = editor/terminal mode (command, local, …) → vi/emacs mode implementation.

`global/wind.variables` — map `{Name: {detail, value}}`; `value` is a JS lambda,
used by the `GetVariable` template in tools/autocomplete (`${Selection}`,
`${FilePath}`, …).

`global/palettes/*.palette` — `{trigger, comment, filterable, events, script}`;
`trigger` = typed prefix (`":"`),
`events = "enterEvent, leaveEvent, filterEvent, commitEvent"`,
`script(event, filter, selection)`.

## 6. Themes

- `scheme.theme` (JSON): `{styles: {…}, scopes: {…}}` — color per lexer scope.
- `gui.theme` = **Qt stylesheet (QSS)** despite the `.theme` extension:
  `ApplicationPalette { qproperty-link: #007acc; … }`, `QWidget { font-family: … }`.
- `icon.theme` = SVG-style CSS (`@charset "UTF-8"; .breadcrumb .brush { fill: … }`)
  consumed by QtSvg for themed vector icons.

## 7. Per-system schemes (`terminal/schemes/<system>/`)

`.system` = metadata: `{System, Catalog, Abbreviation, Description, CaseSensitive,
lexer, supportsDetectShellCwd}`.
`.lexer` = TextMate-style grammar: `{name, scopeName, patterns, repository}` with
Oniguruma regexes (`(*UTF)(?x)(?m)`), captures → scope names (`prompt.line.linux`,
`sign.directive.prompt.linux`).
`.pair` = `{masks[], barriers[], blocks[]}` for pair/brace highlighting.
`.outline` = `{type:"level", patterns[], regions[]}`; regions have `title: "${command}"`.
`.fold` = `{type:"level", greedy, patterns[], regions[]}`; regions have `text` + `sequence`.
`.complete` = `{regions:[{scope, icon, pull, push, triggers:[{scope, match}]}]}`.
`.appletbar` = `{import: ["sysmon/linux/sysmon.applet", "linux/", "git/"]}`.

## 8. `terminal/terms/*.term` — terminal definitions (10 files)

`{deviceAttributes:[escape…], input:{refs:{CAN,ESC,CSI…}, match:"(?x)…"},
output:{normal:…, application:…}}`. The VT parser is **regex-based** and loaded at
runtime — this is how escape-sequence behavior is extended or modified without
patching the binary.
Files: vt52, vt100, vt102, vt220, vt340, vt420, vt520, xterm, xterm-256color,
tmux-256color.

## 9. `terminal/protocols/telnet.protocol`

`{protocol:{refs:{SE,SB,WILL,WONT,DO,DONT,IAC…}, match:"…"}}` — telnet negotiation
is defined as patterns, not code.

`terminal/commands/<system>/*.command` (3814): YAML
`{description, synopses: [], options: ["-A, --show-all: …", …]}` for autocomplete.
`terminal/applets/<name>/<os>/*.applet`: YAML
`{name, author, version, uuid, type: button, init: |‑ (button) => {…}}`.

`terminal/configs/triggers.config`: array of `{name, description, enabled, type, uuid,
targetSystems, settings}`; `settings` = `{action|actions, script, text,
text.pattern, text.matchRegex, text.lineColor, text.lineStyle}` — trigger regex →
send text/JS/colorize the line.

## 10. User profiles `~/.wind/profiles/<name>.v10/`

```
user.config                     effective settings (overlay on wind.config)
terminal/user.sessions          session array, keys "session.*"
terminal/onekeys.config         one-key login array (encrypted auth fields)
terminal/schemes/<system>/…     commands.history, etc.
global/reopen.history           last window/tab cache (binary)
terminal/reopen.history         last session tab cache (binary)
```

`session.*` namespace (49 keys in the binary): `uuid,label,group,icon,description,
protocol,system,target,port,user,term,charset,proxy,proxyCommand,proxyDns,
proxyEnvironment,proxyHost,proxyPort,proxyUser,proxyPassword,
proxyWorkingDirectory,proxyJumpServer1..4,oneKey,oneKeyType,logType,logOption,
logFilePath,logFileSize,logPattern,userLog*,autoLogin,autoExecution,
autoExecutionDelay,keepAlive,tcpKeepAlive,tcpLowDelay,tcpReceiveBufferSize,
tcpSendBufferSize,connectionTimeout,allowRemoteReadClipboard,
allowRemoteWriteClipboard,dataType,color`.

### Secret encryption

- Sensitive fields are stored as base64 strings (e.g. `auth` in `onekeys.config`,
  `commands.history`).
- Algorithm inferred from symbols: **`EVP_aes_256_cbc`** +
  **`QPasswordDigestor::deriveKeyPbkdf2`** + salt `uuidSalt`, managed by
  `CTerminalConfig::changeMasterPassword` / `isMasterPasswordValid`; setting
  `application.masterPassword`.
- Observed blob is 176 bytes → consistent with a 16-byte IV + ciphertext multiple
  of 16 (hypothesis, not verified by decryption).
- Consequence: without the user's master password the encrypted content cannot be
  read — and it is not needed for a reimplementation (mirroring the scheme is
  enough).

### Binary cache `reopen.history`

Undocumented format; observation: marker `b9 e7 e6 26` at the start of a record
(offsets 0 and 114 in `global/reopen.history`), followed by a `u32`, then
length-prefixed strings keyed by UTF-16BE `url`, `tab`, `data` (see
`out/history.json`). Treat it as a **disposable cache**; never a compatibility
target.
