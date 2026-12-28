//! Regex hints: mark any grid text (URL, path, IP, mail) so it can be clicked or labelled.
//!
//! Rules live in `data/hints.json`; `<data root>/hints.json` overrides them. Matching itself
//! is in `term::Screen::hint_spans` (alacritty's `RegexSearch`, i.e. linear-time regex-automata,
//! because the patterns come from a config file).

use alacritty_terminal::term::search::RegexSearch;
use serde::Deserialize;

const BUNDLED: &str = include_str!("../data/hints.json");

/// What activating a hint does.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Hand the text to the platform opener (URLs, paths).
    Open,
    /// Put the text on the clipboard.
    #[default]
    Copy,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Rule {
    pub name: String,
    pub pattern: String,
    #[serde(default)]
    pub action: Action,
}

/// The hint rules in priority order; earlier rules win the "first match at a cell" lookup.
#[derive(Debug, Clone, Default)]
pub struct Hints {
    rules: Vec<Rule>,
}

impl Hints {
    /// Bundled rules; a broken data file disables hints instead of taking the GUI down.
    pub fn bundled() -> Self {
        Self::from_json(BUNDLED).unwrap_or_else(|error| {
            eprintln!("neoterm: hints.json terbundel rusak: {error}");
            Self::default()
        })
    }

    /// `<data root>/hints.json` when present, else the bundled rules.
    pub fn load() -> Self {
        let path = crate::session::store::data_root().join("hints.json");
        let Ok(src) = std::fs::read_to_string(&path) else {
            return Self::bundled();
        };
        match Self::from_json(&src) {
            Ok(hints) => hints,
            Err(error) => {
                eprintln!("neoterm: {} dilewati: {error}", path.display());
                Self::bundled()
            }
        }
    }

    /// Parse and validate: a rule whose regex does not compile fails the whole file, so a typo
    /// is reported once at startup rather than silently missing matches forever.
    pub fn from_json(src: &str) -> Result<Self, String> {
        let rules: Vec<Rule> = json5::from_str(src).map_err(|error| error.to_string())?;
        for rule in &rules {
            if rule.name.trim().is_empty() || rule.pattern.is_empty() {
                return Err("aturan hint tanpa name/pattern".to_owned());
            }
            RegexSearch::new(&rule.pattern)
                .map_err(|_| format!("hint `{}`: pola regex tidak valid", rule.name))?;
        }
        Ok(Self { rules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn patterns(&self) -> Vec<&str> {
        self.rules.iter().map(|rule| rule.pattern.as_str()).collect()
    }

    pub fn rule(&self, index: usize) -> Option<&Rule> {
        self.rules.get(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_rules_compile_and_keep_their_actions() {
        let hints = Hints::bundled();
        assert_eq!(hints.patterns().len(), 4);
        assert_eq!(hints.rule(0).map(|rule| rule.action), Some(Action::Open));
        assert_eq!(hints.rule(2).map(|rule| rule.action), Some(Action::Copy));
    }

    #[test]
    fn a_broken_rule_is_an_error_not_a_silent_skip() {
        assert!(Hints::from_json(r#"[{"name": "x", "pattern": "("}]"#).is_err());
        assert!(Hints::from_json(r#"[{"name": "", "pattern": "a"}]"#).is_err());
        assert!(Hints::from_json(r#"[{"name": "x", "pattern": "a", "action": "run"}]"#).is_err());
    }

    #[test]
    fn action_defaults_to_copy_and_accepts_json5() {
        let hints = Hints::from_json("[{name: 'id', pattern: '[a-f0-9]{7,40}'},]").unwrap();
        assert_eq!(hints.rule(0).map(|rule| rule.action), Some(Action::Copy));
    }
}
