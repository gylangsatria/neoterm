# 03 — Scripting API (QJSEngine)

WindTerm embeds a **QJSEngine (Qt 5.15.2)** and exposes application objects to JS.
Every "official" user customization goes through this path, with no binary
patching. Evidence: symbols `QJSEngine`, `QQmlEngine::setObjectOwnership`, plus
383 method usages across `.actions/.keymaps/.config/.applet/.palette` files (see
`out/script_api.json`).

Dialect: ES7-ish — `let/const`, arrow functions, default parameters, template
strings, `String.prototype.arg()` (Qt extension for `%1`), regex with `[^]`
(any-char).

## Global objects

| Object | Members | Role |
|---|---|---|
| `application` | 18 | app-level: `exit, openWindow, openProfileDialog, theme, themes, setTheme, language, proxy, proxyDns, searchEngines, properties, windowOpacity, setWindowOpacity, autoSaveHistoryInterval, lockScreenTimeout` |
| `window` | 38 | active window: `activeView, activeText, activeDock, activeKit, activeMuxDesktop, activeMuxPane, activeMuxPaneGroup, applicationDir, columns, rows, close, fullScreen, alwaysOnTop, findAction, createMenu, option, setOption, toggleOption, setInterval, clearTimer, openCommandPalette, openFocusModeDialog, lockScreen, encodings, scrollbackLimit` |
| `terminal` | 64 | session/terminal manager: `activeView, view, views, viewActivated, newSession, duplicateSession, duplicateSSHChannel, expect, loginWizard, filer, commandHistory, autoComplete, ansi* (16 colors), altScreen, bellStyle, answerBack, autoWrapMode, localModeEnabled, mouseTracking, formatOtherKeys` |
| `view` | 29 | one pane/terminal: `text, tree, keyMode, protocolName, scheme, isConnected, isLoaded, ready, disconnected, executeCommand, commandOutput, subString, charCodeAt, lineFromPosition, lineStart, lineEnd, caretLine, caretLineOffset, caretPositionChanged, selectionStartP/EndP/CaretP, screenSizeChanged, schemeChanged, windowRows, windowColumns` |
| `text` | 111 | document buffer: `caretPosition, gotoPosition, gotoLine, movePosition, getRegister, setRegister, copy, canUndo/canRedo, fold, folded, eol, eolVisible, hex*, indent*, lineStyle, link, highlight*, margin*, pattern, matchRegex, matchWholeWord, matchCase, …` |
| `session` | 30 | session definition: `newSession, open, duplicate, importExternalSessions, moveTo, remove, property, hasSelection, proxy*, log*, tcp*, charset, term, system, icon` |
| `filer` | 36 | file manager pane: `cd, cdUp, goForward, goBackward, rootPath, localSystemMode, mkDir, mkFile, mkLink, rename, remove, download, upload, syncTerminalFolder, copySelectedNames/Paths, openWithDefaultEditor` |
| `transfer` | 15 | transfer queue: `pause, resume, remove, handlers, maxHandlers, maxFileDescriptors, maxLocalChunkSize, maxRemoteChunkSize, congestionStrategy, enableAsyncFile, enableMappedFile, enableNullFile, openTargetDirectory, isPaused` |
| `editor` | 11 | text editor: `activeView, text, open, openFileDialog, saveAll, output, schemeNames, insertFileDialog, commandModeEnabled, hugeFileThreshold, startupSessions` |
| `button` | 12 | statusbar/applet widget: `text, toolTip, enabled, visible, checkable, checked, clicked, toggled, menu, popupMode, elideMode, setChecked` |
| `action` | 5 | action object passed to handlers: `text, enabled, visible, checkable, checked` |
| `serial` | 5 | `baudRate, dataBits, parity, stopBits, flowControl` |
| `file` | 4 · `modem` 2 · `host` 1 · `shell` 1 · `process` 1 | session utilities & metadata |

Constants/enums are exposed through the `King` namespace (`King.LocalMode`,
`King.RemoteMode`, `King.TriggerType`). UI translation goes through
`qsTr('…')` → `QTranslator` + `.locale`.

## Script entry points (all declared in text files)

| File | Shape | Arguments |
|---|---|---|
| `wind.actions` | `"script": "(action) => { … }"` | `action` object |
| `wind.keymaps` | `"script": "(captures) => { … }"` | `keys` regex named-group result |
| `wind.variables` | `"value": "() => { return … }"` | – |
| `palettes/*.palette` | `"script": "(event, filter, selection) => { … }"` | palette event |
| `configs/statusbar.config` | `"init": "(button) => { … }"` | `button` |
| `applets/*/*.applet` | `init: \|- (button) => { … }` | `button` |
| `configs/triggers.config` | `settings.script` | matching text |
| `terms/*.term`, `*.lexer`, `*.protocol` | not JS, but regexes loaded at runtime | – |

## Idioms in use (compatibility contract)

```js
// statusbar.config: Qt signals exposed as properties
terminal.viewActivated.connect(update);
view.keyModeChanged.connect(showLabel);
button.clicked.connect(changeMode);
if (view) view.keyModeChanged.disconnect(showLabel);

// applet: timer + remote command execution + HTML tooltip rendering
timerId = window.setInterval(() => { … }, 3000);
window.clearTimer(timerId);
view.executeCommand('top -b -n 2 …');

// keymap: vi-style cursor motion
let text = window.activeText;
text.gotoPosition(text.movePosition(text.caretPosition, captures.keys));

// variable: template ${Selection}, ${FilePath}, ${Date}
"Selection": { "detail": "&Selection", "value": "() => { … }" }

// Qt-style parameterized text
button.text = qsTr('Window %1×%2').arg(rows | 0).arg(columns | 0);
```

Conventions: member names are camelCase; methods and properties are not
distinguished in the files (e.g. `view.keyMode` is a property, `terminal.view()`
is a method); a signal is any member with `.connect/.disconnect/.emit`. The full
list is in `out/script_api.json`.

## Impact on the reimplementation

1. Providing **the object graph above + 17 roots** is enough for old user scripts
   to run.
2. All 526 actions, keymaps, statusbar, applets, and triggers can be ported as
   data, not code — the fastest path to feature parity.
3. `King.*` enums and `qsTr` must exist as globals so scripts do not error out.
4. Realistic replacement engines: QJSEngine (Qt 6) or QuickJS; both handle
   `let/const/arrow`, exceptions, regex, and manual property binding.
