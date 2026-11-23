//! Config loader + action/option/script-api registry from the dossier (`include_str!`).

use std::collections::BTreeMap;

use serde::Deserialize;

const ACTIONS_SRC: &str = include_str!("../rework/out/actions.json");
const OPTIONS_SRC: &str = include_str!("../rework/out/options.json");
const SCRIPT_API_SRC: &str = include_str!("../rework/out/script_api.json");

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    /// Delegating handler points at another action (`target`).
    Action,
    /// Handler is JS; the dossier has no body for 480 of 526 actions.
    Script,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct ActionMeta {
    pub kind: ActionKind,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub target: String,
}

impl ActionMeta {
    /// JS body when the handler is JS (`text`), e.g. `() => { ... }`.
    pub fn script_body(&self) -> Option<&str> {
        (self.kind == ActionKind::Script && self.text.contains("=>")).then_some(self.text.as_str())
    }
}

/// Script object namespace -> its members (contract: `docs/03`, `out/script_api.json`).
pub type ScriptApi = BTreeMap<String, BTreeMap<String, serde_json::Value>>;

/// Normalized contents of `out/actions.json` + `out/options.json`.
#[derive(Debug, PartialEq, Eq)]
pub struct Registry {
    /// Action id (`Domain.Name`) -> metadata.
    pub actions: BTreeMap<String, ActionMeta>,
    /// Option key (`group.name`) -> group.
    pub options: BTreeMap<String, String>,
    /// Script object namespace -> its members (from `out/script_api.json`).
    pub script_api: ScriptApi,
}

impl Registry {
    /// Load from three JSONC sources (comments and trailing commas allowed).
    pub fn load(actions_src: &str, options_src: &str) -> Result<Self, json5::Error> {
        Self::load_with_api(actions_src, options_src, SCRIPT_API_SRC)
    }

    /// Like `load`, but `script_api.json` can be swapped (tests).
    pub fn load_with_api(
        actions_src: &str,
        options_src: &str,
        script_api_src: &str,
    ) -> Result<Self, json5::Error> {
        let actions: BTreeMap<String, ActionMeta> = json5::from_str(actions_src)?;
        let raw: BTreeMap<String, Vec<String>> = json5::from_str(options_src)?;
        let options = raw
            .into_iter()
            .flat_map(|(group, keys)| keys.into_iter().map(move |key| (key, group.clone())))
            .collect();
        let script_api: ScriptApi = json5::from_str(script_api_src)?;
        Ok(Self { actions, options, script_api })
    }

    /// Data bundled from the dossier.
    pub fn bundled() -> Result<Self, json5::Error> {
        Self::load(ACTIONS_SRC, OPTIONS_SRC)
    }

    /// Script object namespaces the dossier requires (`docs/03`).
    pub fn script_roots(&self) -> Vec<String> {
        self.script_api.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_counts_match_dossier() {
        let r = Registry::bundled().unwrap();
        assert_eq!(r.actions.len(), 526);
        assert_eq!(r.options.len(), 269);
    }

    #[test]
    fn option_keys_are_namespaced_by_their_group() {
        let r = Registry::bundled().unwrap();
        for (key, group) in &r.options {
            assert!(key.starts_with(&format!("{group}.")), "{key} bukan milik {group}");
        }
    }

    #[test]
    fn action_kinds_are_lossless() {
        let r = Registry::bundled().unwrap();
        let count = |k: ActionKind| r.actions.values().filter(|a| a.kind == k).count();
        assert_eq!(count(ActionKind::Script), 480);
        assert_eq!(count(ActionKind::Action), 46);
    }

    #[test]
    fn malformed_input_is_error_not_panic() {
        assert!(Registry::load("{", "{}").is_err());
        assert!(Registry::load("{}", "[]").is_err());
    }

    #[test]
    fn script_api_namespaces_match_the_dossier() {
        let r = Registry::bundled().unwrap();
        // 17 root objects; `text` (111 members) is the largest -- contract `docs/03`.
        assert_eq!(r.script_roots().len(), 17);
        assert!(r.script_api.contains_key("terminal"));
        assert_eq!(r.script_api["text"].len(), 111);
        assert_eq!(r.script_api["filer"].len(), 36);
    }

    #[test]
    fn action_bodies_expose_js_for_script_kind_only() {
        let r = Registry::bundled().unwrap();
        let body = r.actions["Application.ThemeList"].script_body().unwrap();
        assert!(body.starts_with("() =>"), "{body}");
        // Delegating handlers (`action`) have no JS body.
        assert!(r.actions["Application.SetWindowOpaque"].script_body().is_none());
    }
}
