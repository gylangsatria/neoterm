//! Loader config + registry action.
//!
//! Skema mengikuti dossier `rework/out/` (hasil observasi sendiri, bukan aset
//! WindTerm): `actions.json` = `{id: {kind, text, target}}`,
//! `options.json` = `{grup: [kunci]}`.
//!
//! ponytail: data dibaca lewat `include_str!` supaya `--dump` reproducible di mana
//! saja tanpa path resolution. Tambah loader dari disk begitu ada file config user.

use std::collections::BTreeMap;

use serde::Deserialize;

const ACTIONS_SRC: &str = include_str!("../rework/out/actions.json");
const OPTIONS_SRC: &str = include_str!("../rework/out/options.json");

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    /// Handler didelegasikan ke action lain (`target`).
    Action,
    /// Handler berupa JS. Body-nya tidak ada di dossier (480 dari 526).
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

/// Isi `out/actions.json` + `out/options.json` yang sudah dinormalisasi.
#[derive(Debug, PartialEq, Eq)]
pub struct Registry {
    /// id action (`Domain.Nama`) → metadata.
    pub actions: BTreeMap<String, ActionMeta>,
    /// kunci option (`grup.nama`) → grup.
    pub options: BTreeMap<String, String>,
}

impl Registry {
    /// Muat dari dua sumber JSONC (komentar + trailing comma boleh).
    pub fn load(actions_src: &str, options_src: &str) -> Result<Self, json5::Error> {
        let actions: BTreeMap<String, ActionMeta> = json5::from_str(actions_src)?;
        let raw: BTreeMap<String, Vec<String>> = json5::from_str(options_src)?;
        let options = raw
            .into_iter()
            .flat_map(|(group, keys)| keys.into_iter().map(move |key| (key, group.clone())))
            .collect();
        Ok(Self { actions, options })
    }

    /// Data yang dibundel dari dossier.
    pub fn bundled() -> Result<Self, json5::Error> {
        Self::load(ACTIONS_SRC, OPTIONS_SRC)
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
}
