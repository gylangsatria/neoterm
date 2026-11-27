//! M4: QuickJS engine + object graph named after `out/script_api.json`.

use std::collections::BTreeMap;

use rquickjs::{Context, Coerced, Ctx, Runtime};

use crate::data::{ActionKind, Registry};
use crate::lang::Lang;

/// Host data exposed to JS; a snapshot taken when the engine is built.
#[derive(Clone)]
pub struct Host {
    pub columns: u16,
    pub rows: u16,
    pub schemes: Vec<String>,
    pub themes: Vec<String>,
    pub encodings: Vec<String>,
    pub search_engines: Vec<String>,
    pub term: String,
    pub system: String,
    /// `King.LocalMode`/`King.RemoteMode`: used by the statusbar.
    pub key_mode: String,
    /// `view.protocolName` (`Shell`, `SSH`).
    pub protocol: String,
    pub is_connected: bool,
    /// UI language for `qsTr` in the script assets (`data/statusbar.json`).
    pub lang: Lang,
}

/// Default is a local 80x24 shell; CLI/GUI override it with real values.
impl Default for Host {
    fn default() -> Self {
        Self {
            columns: 80,
            rows: 24,
            schemes: Vec::new(),
            themes: Vec::new(),
            encodings: Vec::new(),
            search_engines: Vec::new(),
            term: "xterm-256color".to_owned(),
            system: String::new(),
            key_mode: "Local".to_owned(),
            protocol: "Shell".to_owned(),
            is_connected: true,
            lang: Lang::En,
        }
    }
}

/// One keymap (`wind.keymaps`): a `keys` regex + a JS `(captures) => {}` handler.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct Keymap {
    pub keys: String,
    #[serde(default)]
    pub modes: String,
    pub script: String,
}

/// Engine + registry; one engine per window, reused by every handler.
pub struct Engine {
    /// Field order is drop order: context first, runtime last.
    context: Context,
    /// Keeps the runtime alive (`_` is deliberately unread).
    _runtime: Runtime,
    registry: Registry,
}

/// Polyfills `qsTr`/`String.prototype.arg`, the `King` enum and anti-throw stubs.
const PRELUDE: &str = r#"
String.prototype.arg = function (...args) { let s = String(this); for (const a of args) s = s.replace(/%\d+/, () => a); return s; };
function qsTr(text) { const s = String(text); return __lang[s] || s; }
function __stub() { return new Proxy(function () {}, { get: () => __stub(), apply: () => [] }); }
function __stringify(v) { return v === undefined || v === null ? '' : (typeof v === 'string' ? v : JSON.stringify(v)); }
const King = { LocalMode: 'Local', RemoteMode: 'Remote', TriggerType: {} };
"#;

/// Concrete members (rest stay `__stub()`); host-dependent ones are getters, patched by `__host()`.
const INSTALL: &str = r#"
const H = JSON.parse(__host_json);
function __host(patch) { Object.assign(H, patch); }
function __def(target, name, get) { Object.defineProperty(target, name, { get, configurable: true }); }
application.themes = () => H.themes;
application.searchEngines = () => H.searchEngines;
application.setTheme = () => true;
__def(window, 'columns', () => H.columns);
__def(window, 'rows', () => H.rows);
window.encodings = () => H.encodings;
window.option = () => '';
window.setOption = () => true;
window.toggleOption = () => true;
window.activeKit = { pane: () => null, tools: () => [], allGroupNames: () => [], recentUrls: () => [] };
window.activeMuxDesktop = null;
window.activeView = () => view;
window.activeText = text;
terminal.schemeNames = () => H.schemes;
terminal.views = () => [view];
terminal.activeView = () => view;
editor.schemeNames = () => H.schemes;
view.scheme = () => H.schemes[0] || '';
view.text = text;
__def(view, 'keyMode', () => H.keyMode);
__def(view, 'protocolName', () => H.protocol);
view.isConnected = () => H.isConnected;
__def(view, 'windowRows', () => H.rows);
__def(view, 'windowColumns', () => H.columns);
text.caretPosition = 0;
text.movePosition = (position) => position;
text.gotoPosition = () => true;
text.getRegister = () => '';
text.setRegister = () => true;
__def(session, 'term', () => H.term);
__def(session, 'system', () => H.system);
transfer.isPaused = () => false;
transfer.pause = () => true;
transfer.resume = () => true;
"#;

impl Engine {
    /// Build the runtime + context + every root object from the dossier.
    pub fn new(registry: Registry, host: &Host) -> Result<Self, String> {
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        let engine = Self { context, _runtime: runtime, registry };
        engine.install(host)?;
        Ok(engine)
    }

    /// Install the prelude + root objects; each root is a Proxy so unknown members stay safe.
    fn install(&self, host: &Host) -> Result<(), String> {
        let host_json = serde_json::to_string(&serde_json::json!({
            "columns": host.columns,
            "rows": host.rows,
            "schemes": host.schemes,
            "themes": host.themes,
            "encodings": host.encodings,
            "searchEngines": host.search_engines,
            "term": host.term,
            "system": host.system,
            "keyMode": host.key_mode,
            "protocol": host.protocol,
            "isConnected": host.is_connected,
        }))
        .map_err(|e| e.to_string())?;
        // `__lang` backs `qsTr` in the data assets (`data/statusbar.json`); English maps to
        // itself so switching back from a translation restores the original text.
        let lang_map: BTreeMap<&str, &str> = crate::lang::pairs(host.lang).collect();
        let lang_json = serde_json::to_string(&lang_map).map_err(|e| e.to_string())?;
        let roots: Vec<String> = self.registry.script_roots();
        let prelude = format!(
            "{PRELUDE}\nconst __host_json = {host_json:?};\nvar __lang = {lang_json};\n{}",
            roots
                .iter()
                .map(|root| format!(
                    "const {root} = new Proxy(function () {{}}, {{ get: (t, p) => (typeof p === 'symbol' ? undefined : (Object.prototype.hasOwnProperty.call(t, p) ? t[p] : __stub())) }});"
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );
        self.context.with(|ctx| {
            ctx.eval::<(), _>(prelude.as_bytes())
                .map_err(|e| error_text(&ctx, e))?;
            ctx.eval::<(), _>(INSTALL.as_bytes())
                .map_err(|e| error_text(&ctx, e))
        })
    }

    /// Evaluate JS and return the result as a string (through `__stringify`).
    pub fn eval(&self, source: &str) -> Result<String, String> {
        self.context.with(|ctx| {
            let value: Coerced<String> = ctx
                .eval(format!("__stringify({source})").as_bytes())
                .map_err(|e| error_text(&ctx, e))?;
            Ok(value.0)
        })
    }

    /// Run the action's JS body; `action` is passed as an argument (docs/03).
    pub fn run_action(&self, id: &str) -> Result<String, String> {
        let meta = self
            .registry
            .actions
            .get(id)
            .ok_or_else(|| format!("action tidak dikenal: {id}"))?;
        match meta.kind {
            ActionKind::Action => Err(format!("{id} mendelegasikan ke {}", meta.target)),
            ActionKind::Script => match meta.script_body() {
                Some(body) => self.eval(&format!("({body})({{ text: {:?} }})", meta.text)),
                None => Ok(String::new()),
            },
        }
    }

    /// Match `keys` against keymaps (the JS-named `keys` regex), then run `script(captures)`.
    pub fn run_keymap(&self, keys: &str) -> Result<Option<String>, String> {
        for keymap in self.keymaps() {
            let pattern = serde_json::to_string(&keymap.keys).map_err(|e| e.to_string())?;
            let keys_json = serde_json::to_string(keys).map_err(|e| e.to_string())?;
            // QuickJS regex: match the JS patterns in `wind.keymaps`; captures = JSON array.
            let probe = format!(
                "(() => {{ const c = new RegExp({pattern}).exec({keys_json}); return c ? JSON.stringify(Array.from(c)) : null; }})()"
            );
            let captures = self.eval(&probe)?;
            if captures.is_empty() {
                continue;
            }
            return self.eval(&format!("({})({captures})", keymap.script)).map(Some);
        }
        Ok(None)
    }

    /// Bundled keymap; a full user file is due in M6.
    fn keymaps(&self) -> Vec<Keymap> {
        json5::from_str(include_str!("../data/keymaps.json")).unwrap_or_default()
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }
}

/// JS error message + stack when present, so failed actions can be reported.
fn error_text(ctx: &Ctx<'_>, error: rquickjs::Error) -> String {
    let caught = ctx.catch();
    caught
        .as_string()
        .and_then(|text| text.to_string().ok())
        .unwrap_or_else(|| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(host: Host) -> Engine {
        Engine::new(Registry::bundled().unwrap(), &host).unwrap()
    }

    #[test]
    fn every_dossier_root_exists_as_a_global() {
        let engine = engine(Host::default());
        for root in engine.registry().script_roots() {
            let value = engine.eval(&format!("typeof {root}")).unwrap();
            assert_eq!(value, "function", "{root} bukan global");
        }
    }

    #[test]
    fn script_action_reads_host_data() {
        let host = Host { themes: vec!["dige-black".into()], ..Host::default() };
        let engine = engine(host);
        assert_eq!(engine.run_action("Application.ThemeList").unwrap(), "[\"dige-black\"]");
    }

    #[test]
    fn script_action_falls_back_to_qstr_when_empty() {
        let engine = engine(Host::default());
        // Empty host -> `themes.length` 0 -> the `qsTr` string comes back unchanged.
        assert_eq!(engine.run_action("Application.ThemeList").unwrap(), "[Theme list is empty]");
    }

    #[test]
    fn delegate_action_reveals_its_target() {
        let engine = engine(Host::default());
        // `Editor.CopyFileName` is kind `action` (delegation); the dossier keeps no target.
        let error = engine.run_action("Editor.CopyFileName").unwrap_err();
        assert!(error.contains("mendelegasikan"), "{error}");
        // A `script` action without a body (e.g. `&Opaque`) does not error, it returns empty.
        assert_eq!(engine.run_action("Application.SetWindowOpaque").unwrap(), "");
        assert!(engine.run_action("Nope.Missing").is_err());
    }

    #[test]
    fn unknown_member_is_callable_without_throwing() {
        let engine = engine(Host::default());
        // Unimplemented members stay safe (Proxy + stub -> empty array).
        assert_eq!(engine.eval("terminal.someFutureMethod(1, 'x')").unwrap(), "[]");
    }

    #[test]
    fn all_480_script_actions_run_without_error() {
        // M4 criterion: every dossier action runs without code changes.
        let engine = engine(Host::default());
        let mut ran = 0;
        for (id, meta) in &engine.registry().actions {
            if meta.kind != ActionKind::Script {
                continue;
            }
            engine.run_action(id).unwrap_or_else(|e| panic!("{id}: {e}"));
            ran += 1;
        }
        assert_eq!(ran, 480);
    }

    #[test]
    fn keymap_regex_runs_its_script_with_captures() {
        let engine = engine(Host::default());
        // Sample keymap `gg` -> `text.movePosition` (identity stub) returns 0.
        assert_eq!(engine.run_keymap("gg").unwrap().as_deref(), Some("0"));
        assert_eq!(engine.run_keymap("zz").unwrap(), None);
    }
}

