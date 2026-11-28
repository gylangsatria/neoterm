//! M7: menus from data (`menu.config` -> `{Menu|Action|Separator}`) + action runner.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::data::Registry;
use crate::script::{Engine, Host};

/// One entry: submenu, action, separator, or another declarative entry (`CommandBar`).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Entry {
    /// `{"Window": [...]}` -- submenu; the key is the label.
    Menu(BTreeMap<String, Vec<Entry>>),
    /// `{"Action": "Domain.Name"}`; the JSON key is explicit because of `untagged`.
    Action {
        #[serde(rename = "Action")]
        action: String,
    },
    /// Unmapped `{"CommandBar": ..}` and friends show disabled, never vanish.
    Opaque(BTreeMap<String, serde_json::Value>),
}

/// A submenu that already has a label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    pub label: String,
    pub entries: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Sub(Menu),
    /// Empty `id` = unmapped (entry shows disabled).
    Action {
        label: String,
        id: String,
    },
    Separator,
}

/// Effect of running an action: the script text (empty when it returns nothing).
pub type Effect = String;

/// Run an action through the engine; `Err` when the id is unknown.
pub fn run_action(engine: &Engine, id: &str) -> Result<Effect, String> {
    if !engine.registry().actions.contains_key(id) {
        return Err(format!("action tidak dikenal: {id}"));
    }
    engine.run_action(id)
}

/// Same source for GUI and CLI: the script engine + menubar.
pub fn engine_with_menubar(registry: Registry, host: &Host) -> Result<(Engine, Menubar), String> {
    let menubar = Menubar::bundled(&registry)?;
    let engine = Engine::new(registry, host)?;
    Ok((engine, menubar))
}

/// Menu rows from the config + labels from the action registry.
pub struct Menubar {
    menus: Vec<Menu>,
}

impl Entry {
    /// Generic entry label: the submenu key or the `CommandBar` name in `<..>`.
    fn label(&self) -> String {
        match self {
            Entry::Menu(map) => map.keys().next().cloned().unwrap_or_default(),
            Entry::Action { action } => action.clone(),
            Entry::Opaque(map) => match map.get("CommandBar") {
                Some(serde_json::Value::String(name)) => format!("<{name}>"),
                _ => map.keys().next().cloned().unwrap_or_default(),
            },
        }
    }
}

impl Menubar {
    /// Build from `menu.config` (JSONC).
    pub fn load(source: &str, registry: &Registry) -> Result<Self, String> {
        let raw: Vec<serde_json::Value> = json5::from_str(source).map_err(|e| e.to_string())?;
        let mut menus = Vec::new();
        for value in raw {
            let entry: Entry = serde_json::from_value(value).map_err(|e| e.to_string())?;
            if let Entry::Menu(map) = entry
                && let Some((label, entries)) = map.into_iter().next()
            {
                menus.push(build(label, entries, registry));
            }
        }
        Ok(Self { menus })
    }

    /// Bundled config (`data/menu.config`), hand-written, not a WindTerm asset.
    pub fn bundled(registry: &Registry) -> Result<Self, String> {
        Self::load(include_str!("../data/menu.config"), registry)
    }

    pub fn menus(&self) -> &[Menu] {
        &self.menus
    }
}

/// Turn raw entries into `Item`s with labels and recursive submenus.
fn build(label: String, entries: Vec<Entry>, registry: &Registry) -> Menu {
    let items = entries
        .into_iter()
        .map(|entry| match entry {
            // Empty object `{}` = separator (docs/02 section 2); same shape as a submenu.
            Entry::Menu(map) if map.is_empty() => Item::Separator,
            Entry::Menu(map) => {
                let (label, inner) = map.into_iter().next().unwrap_or_default();
                Item::Sub(build(label, inner, registry))
            }
            Entry::Action { action } => {
                let label = entry_label(&action, registry);
                Item::Action { label, id: action }
            }
            other => Item::Action {
                label: other.label(),
                id: String::new(),
            },
        })
        .collect();
    Menu {
        label,
        entries: items,
    }
}

/// Labels owned by NeoTerm; the dossier text is skipped here (brand, JS body or an unknown id).
const LABEL_OVERRIDES: &[(&str, &str)] = &[
    ("Help.About", "About NeoTerm"),
    ("Application.ThemeList", "Theme List"),
    ("Application.PasswordManager", "Password Manager"),
    ("Application.NewProfile", "New Profile"),
    ("Application.SwitchProfile", "Profiles"),
    ("Editor.Copy", "Copy"),
    ("Editor.Paste", "Paste"),
    ("Window.FullScreen", "Full Screen"),
    ("Text.ZoomIn", "Zoom In"),
    ("Text.ZoomOut", "Zoom Out"),
    ("Text.ResetZoom", "Reset Zoom"),
    // These Mux entries carry JS instead of a label in the dossier (`out/actions.json`).
    ("Mux.KillPane", "Close Pane"),
    ("Mux.SelectPane", "Select Pane"),
];

/// Action label from the dossier `text`, without Qt's `&` accelerator marker.
fn entry_label(action: &str, registry: &Registry) -> String {
    if let Some((_, label)) = LABEL_OVERRIDES.iter().find(|(id, _)| *id == action) {
        return (*label).to_owned();
    }
    match registry.actions.get(action) {
        Some(meta) => clean(&meta.text),
        None => action.to_owned(),
    }
}

/// Strip `&` (e.g. `&Copy` -> `Copy`).
pub fn clean(text: &str) -> String {
    text.replace('&', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menubar() -> Menubar {
        Menubar::bundled(&Registry::bundled().unwrap()).unwrap()
    }

    #[test]
    fn bundled_config_builds_labelled_menus() {
        let bar = menubar();
        let labels: Vec<&str> = bar.menus().iter().map(|menu| menu.label.as_str()).collect();
        assert_eq!(labels, ["Session", "Edit", "View", "Tools", "Help"]);
        // Action labels come from the dossier `text`, without `&`.
        let session = &bar.menus()[0].entries;
        assert!(session.iter().any(|item| matches!(
            item,
            Item::Action { label, id } if label == "New Session" && id == "Terminal.NewSession"
        )));
        assert!(session.contains(&Item::Separator));
    }

    #[test]
    fn submenus_and_unmapped_entries_survive() {
        let bar = menubar();
        let view = &bar.menus()[2].entries;
        assert!(
            view.iter()
                .any(|item| matches!(item, Item::Sub(menu) if !menu.entries.is_empty())),
            "View harus punya submenu"
        );
        // Unmapped `{"CommandBar": ..}` shows disabled as `<..>`, never vanishes.
        assert!(
            view.iter()
                .chain(&bar.menus()[3].entries)
                .any(|item| matches!(
                    item,
                    Item::Action { label, id } if id.is_empty() && label.starts_with('<')
                ))
        );
    }

    #[test]
    fn own_labels_win_over_the_dossier_text() {
        let bar = menubar();
        let help = &bar.menus()[4].entries;
        assert!(
            help.iter().any(|item| matches!(
                item,
                Item::Action { label, id } if label == "About NeoTerm" && id == "Help.About"
            )),
            "Help.About must not show the dossier brand text: {help:?}"
        );
        assert!(
            !format!("{:?}", bar.menus()).contains("WindTerm"),
            "brand leak in menu labels"
        );
    }

    #[test]
    fn builtin_labels_clean_the_accelerator_marker() {
        assert_eq!(clean("&About WindTerm 2.7.0..."), "About WindTerm 2.7.0...");
    }

    /// `View -> Zoom` uses the dossier zoom actions with our own labels.
    #[test]
    fn view_menu_exposes_zoom_actions() {
        let bar = menubar();
        let view = &bar.menus()[2].entries;
        let zoom = view.iter().find_map(|item| match item {
            Item::Sub(menu) if menu.label == "Zoom" => Some(&menu.entries),
            _ => None,
        });
        let ids: Vec<&str> = zoom
            .expect("View harus punya submenu Zoom")
            .iter()
            .filter_map(|item| match item {
                Item::Action { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, ["Text.ZoomIn", "Text.ZoomOut", "Text.ResetZoom"]);
    }

    /// `View -> Pane` wires the `Mux.*` pane actions (labels come from the dossier).
    #[test]
    fn view_menu_exposes_pane_actions() {
        let bar = menubar();
        let view = &bar.menus()[2].entries;
        let pane = view
            .iter()
            .find_map(|item| match item {
                Item::Sub(menu) if menu.label == "Pane" => Some(&menu.entries),
                _ => None,
            })
            .expect("View harus punya submenu Pane");
        let ids: Vec<&str> = pane
            .iter()
            .filter_map(|item| match item {
                Item::Action { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        for action in [
            "Mux.SplitPaneRight",
            "Mux.KillPane",
            "Mux.TogglePaneZoom",
            "Mux.RenamePane",
        ] {
            assert!(ids.contains(&action), "{action} hilang dari menu Pane");
        }
        // A dossier JS body must never become a label (`Mux.KillPane` has one).
        for item in pane {
            if let Item::Action { label, .. } = item {
                assert!(!label.contains("=>"), "JS body jadi label: {label}");
            }
        }
    }

    #[test]
    fn actions_run_through_the_engine() {
        let registry = Registry::bundled().unwrap();
        let (engine, _) = engine_with_menubar(registry, &Host::default()).unwrap();
        assert_eq!(
            run_action(&engine, "Application.ThemeList").unwrap(),
            "[Theme list is empty]"
        );
        assert!(run_action(&engine, "Tidak.Ada").is_err());
    }

    #[test]
    fn custom_config_is_honoured() {
        let source = r#"[
            { "Help": [ { "Action": "Help.About" }, {}, { "CommandBar": "palette" } ] }
        ]"#;
        let bar = Menubar::load(source, &Registry::bundled().unwrap()).unwrap();
        assert_eq!(bar.menus().len(), 1);
        assert_eq!(bar.menus()[0].label, "Help");
        assert_eq!(bar.menus()[0].entries.len(), 3);
        assert_eq!(bar.menus()[0].entries[1], Item::Separator);
    }
}
