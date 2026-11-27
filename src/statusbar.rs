//! M6: script statusbar -- `{type, init}` buttons run in the M4 engine.

use serde::Deserialize;

use crate::data::Registry;
use crate::script::{Engine, Host};

/// One `configs/statusbar.config` entry (`docs/02` section 3).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Item {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    /// `(button) => { .. }`; empty = static button.
    #[serde(default)]
    pub init: String,
}

/// Button after `init` ran; `text` is what the status line shows.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct Button {
    #[serde(default)]
    pub text: String,
    #[serde(default, rename = "toolTip")]
    pub tool_tip: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub visible: bool,
    #[serde(default)]
    pub checkable: bool,
    #[serde(default)]
    pub checked: bool,
}

/// Status line: one engine + the button list from the config.
pub struct Statusbar {
    items: Vec<Item>,
    engine: Engine,
}

impl Statusbar {
    /// Load the config (`json5`, so comments are allowed) and build its engine.
    pub fn new(source: &str, registry: Registry, host: &Host) -> Result<Self, String> {
        let items: Vec<Item> = json5::from_str(source).map_err(|e| e.to_string())?;
        let engine = Engine::new(registry, host)?;
        Ok(Self { items, engine })
    }

    /// Bundled config (`data/statusbar.json`), our own data, not a WindTerm asset.
    pub fn bundled(registry: Registry, host: &Host) -> Result<Self, String> {
        Self::new(include_str!("../data/statusbar.json"), registry, host)
    }

    /// Script engine used to run menu actions.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Recompute every button for the current `host`; the GUI calls this per frame.
    pub fn render(&self, host: &Host) -> Result<Vec<Button>, String> {
        let patch = serde_json::to_string(&serde_json::json!({
            "columns": host.columns,
            "rows": host.rows,
            "keyMode": host.key_mode,
            "protocol": host.protocol,
            "isConnected": host.is_connected,
        }))
        .map_err(|e| e.to_string())?;
        // `qsTr` follows the live language; the engine is built once, so refresh the table.
        let lang: std::collections::BTreeMap<&str, &str> = crate::lang::pairs(host.lang).collect();
        let lang = serde_json::to_string(&lang).map_err(|e| e.to_string())?;
        // `eval` wraps one expression, so patch the host and the `qsTr` table with a comma chain.
        self.engine.eval(&format!("(__host({patch}), __lang = {lang}, '')"))?;

        let mut body = String::from("const sb = [];");
        for item in &self.items {
            let initial = &item.text;
            if item.init.is_empty() {
                body.push_str(&format!(
                    "sb.push({{ text: {initial:?}, visible: true, enabled: true }});"
                ));
                continue;
            }
            let init = &item.init;
            // Qt default button: visible/enabled true; `init` may change them.
            let fields = "enabled: true, visible: true, checkable: false, checked: false";
            body.push_str(&format!(
                "(() => {{ const b = {{ text: {initial:?}, {fields} }}; \
                 ({init})(b); sb.push(b); }})();"
            ));
        }
        let out = self.engine.eval(&format!("(() => {{ {body} return JSON.stringify(sb); }})()"))?;
        serde_json::from_str(&out).map_err(|e| e.to_string())
    }

    /// Status line text: visible buttons joined by ` | ` (CLI and GUI).
    pub fn line(&self, host: &Host) -> Result<String, String> {
        let buttons = self.render(host)?;
        Ok(text_of(&buttons))
    }
}

/// Join the visible buttons into the status line text.
pub fn text_of(buttons: &[Button]) -> String {
    buttons
        .iter()
        .filter(|button| button.visible)
        .map(|button| button.text.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Host {
        Host {
            columns: 80,
            rows: 24,
            key_mode: "Local".to_owned(),
            protocol: "Shell".to_owned(),
            is_connected: true,
            ..Host::default()
        }
    }

    fn bar() -> Statusbar {
        Statusbar::bundled(Registry::bundled().unwrap(), &host()).unwrap()
    }

    #[test]
    fn init_runs_against_the_button_object() {
        let bar = bar();
        let line = bar.line(&host()).unwrap();
        // The window-size and key-mode buttons follow the host values.
        assert!(line.contains("24x80"), "{line}");
        assert!(line.contains("Local"), "{line}");
        assert!(line.contains("Shell"), "{line}");
    }

    #[test]
    fn render_reflects_a_new_host_snapshot() {
        let bar = bar();
        let bigger = Host { columns: 120, rows: 40, ..host() };
        assert!(bar.line(&bigger).unwrap().contains("40x120"));
        // When the host changes mode the mode button follows (not a frozen value).
        let remote = Host { key_mode: "Remote".to_owned(), protocol: "SSH".to_owned(), ..host() };
        let line = bar.line(&remote).unwrap();
        assert!(line.contains("Remote"), "{line}");
        assert!(!line.contains("Local"), "{line}");
    }

    #[test]
    fn static_and_hidden_buttons_behave() {
        let source = r#"[
            { "type": "button", "text": "static" },
            { "type": "button", "text": "hidden", "init": "(b) => { b.visible = false; }" },
            { "type": "button", "text": "up", "init": "(b) => { b.text = b.text.toUpperCase() }" },
        ]"#;
        let bar = Statusbar::new(source, Registry::bundled().unwrap(), &host()).unwrap();
        // Hidden buttons stay out of the status line.
        assert_eq!(bar.line(&host()).unwrap(), "static | UP");
    }
}
