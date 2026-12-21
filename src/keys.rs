//! Configurable keyboard shortcuts: defaults, parsing, persistence and matching.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use gtk::gdk;
use gtk4 as gtk;
use serde::{Deserialize, Serialize};

pub const SHORTCUTS_FILE: &str = "shortcuts.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindAction {
    EditLocation,
    Filter,
    SearchContents,
    JumpFolder,
    CommandPalette,
    Reload,
    NewTab,
    CloseTab,
    ToggleHidden,
    Bookmark,
    NewFolder,
    Quit,
    BatchRename,
    SyncFolder,
    FindDuplicates,
    FlatView,
    CustomActions,
    Undo,
}

impl BindAction {
    pub const ALL: &'static [BindAction] = &[
        BindAction::EditLocation,
        BindAction::Filter,
        BindAction::SearchContents,
        BindAction::JumpFolder,
        BindAction::CommandPalette,
        BindAction::Reload,
        BindAction::NewTab,
        BindAction::CloseTab,
        BindAction::ToggleHidden,
        BindAction::Bookmark,
        BindAction::NewFolder,
        BindAction::BatchRename,
        BindAction::SyncFolder,
        BindAction::FindDuplicates,
        BindAction::FlatView,
        BindAction::CustomActions,
        BindAction::Undo,
        BindAction::Quit,
    ];

    pub fn id(self) -> &'static str {
        match self {
            BindAction::EditLocation => "edit-location",
            BindAction::Filter => "filter",
            BindAction::SearchContents => "search-contents",
            BindAction::JumpFolder => "jump-folder",
            BindAction::CommandPalette => "command-palette",
            BindAction::Reload => "reload",
            BindAction::NewTab => "new-tab",
            BindAction::CloseTab => "close-tab",
            BindAction::ToggleHidden => "toggle-hidden",
            BindAction::Bookmark => "bookmark",
            BindAction::NewFolder => "new-folder",
            BindAction::Quit => "quit",
            BindAction::BatchRename => "batch-rename",
            BindAction::SyncFolder => "sync-folder",
            BindAction::FindDuplicates => "find-duplicates",
            BindAction::FlatView => "flat-view",
            BindAction::CustomActions => "custom-actions",
            BindAction::Undo => "undo",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BindAction::EditLocation => "Edit location",
            BindAction::Filter => "Filter this folder",
            BindAction::SearchContents => "Search file contents",
            BindAction::JumpFolder => "Jump to Folder",
            BindAction::CommandPalette => "Command palette",
            BindAction::Reload => "Reload / reconnect folder",
            BindAction::NewTab => "New tab",
            BindAction::CloseTab => "Close tab",
            BindAction::ToggleHidden => "Show hidden files",
            BindAction::Bookmark => "Bookmark this folder",
            BindAction::NewFolder => "New folder",
            BindAction::Quit => "Save session and quit",
            BindAction::BatchRename => "Batch rename",
            BindAction::SyncFolder => "One-way sync to other pane",
            BindAction::FindDuplicates => "Find duplicate files",
            BindAction::FlatView => "Flat recursive view",
            BindAction::CustomActions => "Run custom action",
            BindAction::Undo => "Undo last action",
        }
    }

    pub fn default_accel(self) -> &'static str {
        match self {
            BindAction::EditLocation => "Ctrl+L",
            BindAction::Filter => "Ctrl+F",
            BindAction::SearchContents => "Ctrl+Shift+F",
            BindAction::JumpFolder => "Ctrl+Shift+L",
            BindAction::CommandPalette => "Ctrl+Shift+P",
            BindAction::Reload => "Ctrl+R",
            BindAction::NewTab => "Ctrl+T",
            BindAction::CloseTab => "Ctrl+W",
            BindAction::ToggleHidden => "Ctrl+H",
            BindAction::Bookmark => "Ctrl+D",
            BindAction::NewFolder => "Ctrl+Shift+N",
            BindAction::Undo => "Ctrl+Z",
            BindAction::Quit => "Ctrl+Q",
            BindAction::BatchRename
            | BindAction::SyncFolder
            | BindAction::FindDuplicates
            | BindAction::FlatView
            | BindAction::CustomActions => "",
        }
    }
}

/// Single-key Vim navigation commands (the `gg` prefix is handled by the caller).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VimCmd {
    Down,
    Up,
    Parent,
    Open,
    FirstKey,
    Last,
    Filter,
    Palette,
    Undo,
}

pub fn vim_command(ch: char) -> Option<VimCmd> {
    match ch {
        'j' => Some(VimCmd::Down),
        'k' => Some(VimCmd::Up),
        'h' => Some(VimCmd::Parent),
        'l' => Some(VimCmd::Open),
        'g' => Some(VimCmd::FirstKey),
        'G' => Some(VimCmd::Last),
        '/' => Some(VimCmd::Filter),
        ':' => Some(VimCmd::Palette),
        'u' => Some(VimCmd::Undo),
        _ => None,
    }
}

pub fn action_by_id(id: &str) -> Option<BindAction> {
    BindAction::ALL.iter().copied().find(|a| a.id() == id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accel {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
    pub key: gdk::Key,
}

pub fn normalize_key(key: gdk::Key) -> gdk::Key {
    if let Some(ch) = key.to_unicode()
        && ch.is_ascii_alphabetic()
        && let Some(normalized) = gdk::Key::from_name(ch.to_ascii_lowercase().to_string())
    {
        return normalized;
    }
    key
}

/// Parse accelerators like `Ctrl+Shift+F`, `F2`, `Alt+Left`, `Ctrl++` (plus key
/// by name). Modifiers: Ctrl/Control/Primary, Shift, Alt/Option, Super/Meta/Win.
pub fn parse_accel(text: &str) -> Result<Accel, String> {
    let parts: Vec<&str> = text
        .split('+')
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect();
    let Some((key_part, modifiers)) = parts.split_last() else {
        return Err("Empty shortcut".to_string());
    };
    let mut accel = Accel {
        ctrl: false,
        shift: false,
        alt: false,
        super_key: false,
        key: gdk::Key::VoidSymbol,
    };
    for modifier in modifiers {
        match modifier.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "primary" => accel.ctrl = true,
            "shift" => accel.shift = true,
            "alt" | "option" => accel.alt = true,
            "super" | "meta" | "win" => accel.super_key = true,
            other => return Err(format!("Unknown modifier “{other}”")),
        }
    }
    accel.key = parse_key_name(key_part)?;
    Ok(accel)
}

fn parse_key_name(name: &str) -> Result<gdk::Key, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Missing key".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.chars().count() == 1 {
        let ch = lower.chars().next().unwrap();
        if let Some(key) = gdk::Key::from_name(ch.to_string()) {
            return Ok(key);
        }
    }
    let canonical: &str = match lower.as_str() {
        "space" => "space",
        "esc" | "escape" => "Escape",
        "enter" | "return" => "Return",
        "tab" => "Tab",
        "backspace" => "BackSpace",
        "delete" | "del" => "Delete",
        "left" => "Left",
        "right" => "Right",
        "up" => "Up",
        "down" => "Down",
        "home" => "Home",
        "end" => "End",
        "pageup" | "pgup" => "Page_Up",
        "pagedown" | "pgdn" => "Page_Down",
        "insert" => "Insert",
        "f1" => "F1",
        "f2" => "F2",
        "f3" => "F3",
        "f4" => "F4",
        "f5" => "F5",
        "f6" => "F6",
        "f7" => "F7",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        "f11" => "F11",
        "f12" => "F12",
        other => return Err(format!("Unknown key “{other}”")),
    };
    gdk::Key::from_name(canonical).ok_or_else(|| format!("Unknown key “{name}”"))
}

impl Accel {
    pub fn matches(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        let alt = mods.contains(gdk::ModifierType::ALT_MASK);
        let super_key = mods.contains(gdk::ModifierType::SUPER_MASK);
        self.key == normalize_key(key)
            && self.ctrl == ctrl
            && self.shift == shift
            && self.alt == alt
            && self.super_key == super_key
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutsConfig {
    #[serde(default)]
    pub bindings: BTreeMap<String, String>,
}

impl ShortcutsConfig {
    pub fn load_from(dir: &Path) -> Self {
        fs::read_to_string(dir.join(SHORTCUTS_FILE))
            .ok()
            .and_then(|text| serde_json::from_str::<ShortcutsConfig>(&text).ok())
            .unwrap_or_default()
    }

    pub fn save_to(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let text = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let tmp = dir.join("shortcuts.tmp");
        fs::write(&tmp, &text)?;
        fs::rename(&tmp, dir.join(SHORTCUTS_FILE))
    }

    pub fn load() -> Self {
        Self::load_from(&crate::session::config_dir())
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&crate::session::config_dir())
    }

    pub fn accel_for(&self, action: BindAction) -> String {
        self.bindings
            .get(action.id())
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(|value| value.to_string())
            .unwrap_or_else(|| action.default_accel().to_string())
    }

    pub fn accel_parsed(&self, action: BindAction) -> Option<Accel> {
        parse_accel(&self.accel_for(action)).ok()
    }

    /// Set a binding; the default or an empty string removes the override.
    pub fn set(&mut self, action: BindAction, accel: &str) {
        let trimmed = accel.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(action.default_accel()) {
            self.bindings.remove(action.id());
        } else {
            self.bindings
                .insert(action.id().to_string(), trimmed.to_string());
        }
    }

    pub fn matches(&self, action: BindAction, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        self.accel_parsed(action)
            .map(|accel| accel.matches(key, mods))
            .unwrap_or(false)
    }

    pub fn action_for(&self, key: gdk::Key, mods: gdk::ModifierType) -> Option<BindAction> {
        BindAction::ALL
            .iter()
            .copied()
            .find(|action| self.matches(*action, key, mods))
    }

    /// Validate every binding parses and no two actions share an accelerator.
    pub fn validate(&self) -> Result<(), String> {
        let mut seen: BTreeMap<String, &'static str> = BTreeMap::new();
        for action in BindAction::ALL {
            let raw = self.accel_for(*action);
            if raw.trim().is_empty() {
                continue;
            }
            let accel = parse_accel(&raw).map_err(|err| format!("{}: {err}", action.label()))?;
            let key = format!("{:?}", accel);
            if let Some(other) = seen.insert(key, action.label()) {
                return Err(format!(
                    "“{}” and “{}” are both bound to {raw}",
                    other,
                    action.label()
                ));
            }
        }
        for id in self.bindings.keys() {
            if action_by_id(id).is_none() {
                return Err(format!("Unknown action “{id}” in shortcuts.json"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(ctrl: bool, shift: bool, alt: bool) -> gdk::ModifierType {
        let mut m = gdk::ModifierType::empty();
        if ctrl {
            m |= gdk::ModifierType::CONTROL_MASK;
        }
        if shift {
            m |= gdk::ModifierType::SHIFT_MASK;
        }
        if alt {
            m |= gdk::ModifierType::ALT_MASK;
        }
        m
    }

    #[test]
    fn parses_modifiers_and_keys() {
        let a = parse_accel("Ctrl+Shift+F").unwrap();
        assert!(a.ctrl && a.shift && !a.alt && !a.super_key);
        assert_eq!(a.key, gdk::Key::from_name("f").unwrap());
        assert!(a.matches(gdk::Key::from_name("f").unwrap(), mods(true, true, false)));
        assert!(a.matches(gdk::Key::from_name("F").unwrap(), mods(true, true, false)));
        assert!(!a.matches(gdk::Key::from_name("f").unwrap(), mods(true, false, false)));

        let f2 = parse_accel("F2").unwrap();
        assert!(!f2.ctrl && f2.key == gdk::Key::F2);
        let alt_left = parse_accel("Alt+Left").unwrap();
        assert!(alt_left.alt && alt_left.key == gdk::Key::Left);
        let primary = parse_accel("Primary+L").unwrap();
        assert!(primary.ctrl);
        assert!(parse_accel("Ctrl+Shift+N").unwrap().shift);
        assert!(parse_accel("Ctrl+1").unwrap().key == gdk::Key::_1);
        assert!(parse_accel("Space").unwrap().key == gdk::Key::space);
        assert!(parse_accel("Ctrl+Shift+").is_err());
        assert!(parse_accel("Hyper+F").is_err());
        assert!(parse_accel("Ctrl+Nope").is_err());
    }

    #[test]
    fn vim_commands_map() {
        assert_eq!(vim_command('j'), Some(VimCmd::Down));
        assert_eq!(vim_command('k'), Some(VimCmd::Up));
        assert_eq!(vim_command('h'), Some(VimCmd::Parent));
        assert_eq!(vim_command('l'), Some(VimCmd::Open));
        assert_eq!(vim_command('g'), Some(VimCmd::FirstKey));
        assert_eq!(vim_command('G'), Some(VimCmd::Last));
        assert_eq!(vim_command('/'), Some(VimCmd::Filter));
        assert_eq!(vim_command(':'), Some(VimCmd::Palette));
        assert_eq!(vim_command('u'), Some(VimCmd::Undo));
        assert_eq!(vim_command('x'), None);
    }

    #[test]
    fn defaults_and_overrides_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = ShortcutsConfig::load_from(tmp.path());
        assert_eq!(cfg.accel_for(BindAction::EditLocation), "Ctrl+L");
        assert_eq!(cfg.accel_for(BindAction::SyncFolder), "");
        assert!(cfg.validate().is_ok());

        cfg.set(BindAction::NewTab, "Ctrl+Alt+T");
        cfg.set(BindAction::ToggleHidden, "Ctrl+Alt+H");
        cfg.save_to(tmp.path()).unwrap();
        let loaded = ShortcutsConfig::load_from(tmp.path());
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.accel_for(BindAction::NewTab), "Ctrl+Alt+T");
        assert!(loaded.validate().is_ok());
        assert!(loaded.matches(
            BindAction::NewTab,
            gdk::Key::from_name("t").unwrap(),
            mods(true, false, true)
        ));
        assert_eq!(
            loaded.action_for(gdk::Key::from_name("t").unwrap(), mods(true, false, true)),
            Some(BindAction::NewTab)
        );
        assert_eq!(
            loaded.action_for(gdk::Key::F2, mods(false, false, false)),
            None
        );

        // Resetting to default removes the override.
        cfg.set(BindAction::NewTab, "Ctrl+T");
        assert!(!cfg.bindings.contains_key("new-tab"));
        // Corrupt files fall back to defaults.
        fs::write(tmp.path().join(SHORTCUTS_FILE), b"{not json").unwrap();
        assert_eq!(
            ShortcutsConfig::load_from(tmp.path()),
            ShortcutsConfig::default()
        );
    }

    #[test]
    fn validation_rejects_duplicates_and_unknown_actions() {
        let mut cfg = ShortcutsConfig::default();
        cfg.bindings
            .insert("reload".to_string(), "Ctrl+Shift+F".to_string());
        let err = cfg.validate().unwrap_err();
        assert!(err.contains("both bound"), "{err}");

        let mut cfg = ShortcutsConfig::default();
        cfg.bindings
            .insert("mystery".to_string(), "Ctrl+M".to_string());
        assert!(cfg.validate().unwrap_err().contains("Unknown action"));

        let mut cfg = ShortcutsConfig::default();
        cfg.bindings
            .insert("reload".to_string(), "Ctrl+Nope".to_string());
        assert!(cfg.validate().is_err());
    }
}
