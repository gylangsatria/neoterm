# 03 — Scripting API (QJSEngine)

WindTerm menanam **QJSEngine (Qt 5.15.2)** dan mengekspos objek aplikasi ke JS.
Semua kustomisasi user yang "resmi" lewat jalur ini, tanpa patch binary. Bukti:
simbol `QJSEngine`, `QQmlEngine::setObjectOwnership`, plus 383 pemakaian method
di file `.actions/.keymaps/.config/.applet/.palette` (lihat `out/script_api.json`).

Dialek: ES7-ish — `let/const`, arrow function, default parameter, template string,
`String.prototype.arg()` (ekstensi Qt untuk `%1`), regex dengan `[^]` (any-char).

## Objek global

| Objek | Member | Peran |
|---|---|---|
| `application` | 18 | app-level: `exit, openWindow, openProfileDialog, theme, themes, setTheme, language, proxy, proxyDns, searchEngines, properties, windowOpacity, setWindowOpacity, autoSaveHistoryInterval, lockScreenTimeout` |
| `window` | 38 | window aktif: `activeView, activeText, activeDock, activeKit, activeMuxDesktop, activeMuxPane, activeMuxPaneGroup, applicationDir, columns, rows, close, fullScreen, alwaysOnTop, findAction, createMenu, option, setOption, toggleOption, setInterval, clearTimer, openCommandPalette, openFocusModeDialog, lockScreen, encodings, scrollbackLimit` |
| `terminal` | 64 | manajer sesi/terminal: `activeView, view, views, viewActivated, newSession, duplicateSession, duplicateSSHChannel, expect, loginWizard, filer, commandHistory, autoComplete, ansi* (16 warna), altScreen, bellStyle, answerBack, autoWrapMode, localModeEnabled, mouseTracking, formatOtherKeys` |
| `view` | 29 | satu pane/terminal: `text, tree, keyMode, protocolName, scheme, isConnected, isLoaded, ready, disconnected, executeCommand, commandOutput, subString, charCodeAt, lineFromPosition, lineStart, lineEnd, caretLine, caretLineOffset, caretPositionChanged, selectionStartP/EndP/CaretP, screenSizeChanged, schemeChanged, windowRows, windowColumns` |
| `text` | 111 | buffer dokumen: `caretPosition, gotoPosition, gotoLine, movePosition, getRegister, setRegister, copy, canUndo/canRedo, fold, folded, eol, eolVisible, hex*, indent*, lineStyle, link, highlight*, margin*, pattern, matchRegex, matchWholeWord, matchCase, …` |
| `session` | 30 | definisi sesi: `newSession, open, duplicate, importExternalSessions, moveTo, remove, property, hasSelection, proxy*, log*, tcp*, charset, term, system, icon` |
| `filer` | 36 | file manager pane: `cd, cdUp, goForward, goBackward, rootPath, localSystemMode, mkDir, mkFile, mkLink, rename, remove, download, upload, syncTerminalFolder, copySelectedNames/Paths, openWithDefaultEditor` |
| `transfer` | 15 | antrean transfer: `pause, resume, remove, handlers, maxHandlers, maxFileDescriptors, maxLocalChunkSize, maxRemoteChunkSize, congestionStrategy, enableAsyncFile, enableMappedFile, enableNullFile, openTargetDirectory, isPaused` |
| `editor` | 11 | editor teks: `activeView, text, open, openFileDialog, saveAll, output, schemeNames, insertFileDialog, commandModeEnabled, hugeFileThreshold, startupSessions` |
| `button` | 12 | widget statusbar/applet: `text, toolTip, enabled, visible, checkable, checked, clicked, toggled, menu, popupMode, elideMode, setChecked` |
| `action` | 5 | objek aksi saat handler dipanggil: `text, enabled, visible, checkable, checked` |
| `serial` | 5 | `baudRate, dataBits, parity, stopBits, flowControl` |
| `file` | 4 · `modem` 2 · `host` 1 · `shell` 1 · `process` 1 | util & metadata sesi |

Konstanta/enum diekspos lewat namespace `King` (`King.LocalMode`, `King.RemoteMode`,
`King.TriggerType`). Terjemahan UI lewat `qsTr('…')` → `QTranslator` + `.locale`.

## Titik masuk script (semua dideklarasi di file teks)

| File | Bentuk | Argumen |
|---|---|---|
| `wind.actions` | `"script": "(action) => { … }"` | objek `action` |
| `wind.keymaps` | `"script": "(captures) => { … }"` | hasil named-group regex `keys` |
| `wind.variables` | `"value": "() => { return … }"` | – |
| `palettes/*.palette` | `"script": "(event, filter, selection) => { … }"` | event palette |
| `configs/statusbar.config` | `"init": "(button) => { … }"` | `button` |
| `applets/*/*.applet` | `init: \|- (button) => { … }` | `button` |
| `configs/triggers.config` | `settings.script` | teks yang match |
| `terms/*.term`, `*.lexer`, `*.protocol` | bukan JS, tapi regex yang di-load runtime | – |

## Idiom yang dipakai (kontrak kompatibilitas)

```js
// statusbar.config: signal Qt diekspos sebagai properti
terminal.viewActivated.connect(update);
view.keyModeChanged.connect(showLabel);
button.clicked.connect(changeMode);
if (view) view.keyModeChanged.disconnect(showLabel);

// applet: timer + eksekusi command remote + render HTML tooltip
timerId = window.setInterval(() => { … }, 3000);
window.clearTimer(timerId);
view.executeCommand('top -b -n 2 …');

// keymap: gerak kursor gaya vi
let text = window.activeText;
text.gotoPosition(text.movePosition(text.caretPosition, captures.keys));

// variable: template ${Selection}, ${FilePath}, ${Date}
"Selection": { "detail": "&Selection", "value": "() => { … }" }

// teks berparameter gaya Qt
button.text = qsTr('Window %1×%2').arg(rows | 0).arg(columns | 0);
```

Konvensi: nama member camelCase; method vs property tidak dibedakan dari file
(mis. `view.keyMode` property, `terminal.view()` method); signal = member yang punya
`.connect/.disconnect/.emit`. Daftar lengkap ada di `out/script_api.json`.

## Dampak ke reimplementasi

1. Cukup sediakan **object graph di atas + 17 root** agar skrip user lama jalan.
2. Semua 526 action, keymap, statusbar, applet, trigger bisa diporting sebagai data,
   bukan kode — ini jalur tercepat menuju paritas fitur.
3. `King.*` enum dan `qsTr` perlu disediakan sebagai global agar skrip tidak error.
4. Engine pengganti yang realistis: QJSEngine (Qt 6) atau QuickJS; keduanya cukup
   untuk `let/const/arrow`, exception, regex, dan property binding manual.
