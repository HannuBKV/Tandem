//! Persistence of preferences and the window session (XDG config dir).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::filter::{SortKey, SortSpec};

pub const APP_DIR: &str = "tandem";
pub const SESSION_FILE: &str = "session.json";
pub const SETTINGS_FILE: &str = "settings.json";
pub const WORKSPACES_FILE: &str = "workspaces.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    #[default]
    List,
    Grid,
}

impl ViewMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ViewMode::List => "list",
            ViewMode::Grid => "grid",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "list" => Some(ViewMode::List),
            "grid" => Some(ViewMode::Grid),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabSession {
    /// Location as a GIO URI (ASCII-safe, preserves non-UTF-8 names).
    pub location: String,
    #[serde(default)]
    pub view_mode: ViewMode,
    #[serde(default)]
    pub sort: SortSpec,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneSession {
    #[serde(default)]
    pub tabs: Vec<TabSession>,
    #[serde(default)]
    pub active_tab: usize,
}

fn default_width() -> i32 {
    1240
}

fn default_height() -> i32 {
    780
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default = "default_width")]
    pub width: i32,
    #[serde(default = "default_height")]
    pub height: i32,
    #[serde(default)]
    pub pane_position: Option<i32>,
    #[serde(default)]
    pub active_pane: usize,
    #[serde(default)]
    pub panes: [PaneSession; 2],
}

impl Default for Session {
    fn default() -> Self {
        Session {
            width: default_width(),
            height: default_height(),
            pane_position: None,
            active_pane: 0,
            panes: [PaneSession::default(), PaneSession::default()],
        }
    }
}

impl Session {
    /// Session for a first run: one Home tab in each pane.
    pub fn initial(home_uri: &str) -> Self {
        let tab = TabSession {
            location: home_uri.to_string(),
            view_mode: ViewMode::List,
            sort: SortSpec {
                key: SortKey::Name,
                ascending: true,
                folders_first: true,
            },
            pinned: false,
        };
        Session {
            panes: [
                PaneSession {
                    tabs: vec![tab.clone()],
                    active_tab: 0,
                },
                PaneSession {
                    tabs: vec![tab],
                    active_tab: 0,
                },
            ],
            ..Session::default()
        }
    }

    /// Clamp values that could make the window unusable.
    pub fn sanitize(&mut self) {
        self.width = self.width.clamp(640, 10000);
        self.height = self.height.clamp(420, 10000);
        self.active_pane = self.active_pane.min(1);
        for pane in &mut self.panes {
            if pane.tabs.is_empty() {
                continue;
            }
            pane.active_tab = pane.active_tab.min(pane.tabs.len() - 1);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub show_hidden: bool,
    pub sidebar_visible: bool,
    /// Tandem mode: two panes side by side (true) or a single column (false).
    pub tandem: bool,
    /// Vim-style navigation keys (j/k/h/l, gg, G, /, :, u) in the file view.
    #[serde(default)]
    pub vim_keys: bool,
    /// Sidebar width in pixels (clamped when applied).
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: i32,
    /// Place ids hidden from the sidebar Places list.
    #[serde(default)]
    pub hidden_places: Vec<String>,
    /// Bookmarked locations as GIO URIs.
    pub bookmarks: Vec<String>,
}

pub fn default_sidebar_width() -> i32 {
    220
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            show_hidden: false,
            sidebar_visible: true,
            tandem: true,
            vim_keys: false,
            sidebar_width: default_sidebar_width(),
            hidden_places: Vec::new(),
            bookmarks: Vec::new(),
        }
    }
}

/// Saved workspace: a named copy of both panes' tabs and split.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    #[serde(default)]
    pub panes: [PaneSession; 2],
    #[serde(default)]
    pub active_pane: usize,
    #[serde(default)]
    pub pane_position: Option<i32>,
}

pub type WorkspaceMap = std::collections::BTreeMap<String, Workspace>;

/// `$XDG_CONFIG_HOME/tandem` or `~/.config/tandem`.
pub fn config_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join(APP_DIR);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    home.join(".config").join(APP_DIR)
}

fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut file = fs::File::create(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)
}

pub fn load_session_from(dir: &Path) -> Option<Session> {
    let text = fs::read_to_string(dir.join(SESSION_FILE)).ok()?;
    let mut session: Session = serde_json::from_str(&text).ok()?;
    session.sanitize();
    Some(session)
}

pub fn save_session_to(dir: &Path, session: &Session) -> io::Result<()> {
    let text = serde_json::to_vec_pretty(session).map_err(io::Error::other)?;
    write_atomic(&dir.join(SESSION_FILE), &text)
}

pub fn load_settings_from(dir: &Path) -> Settings {
    let mut settings = fs::read_to_string(dir.join(SETTINGS_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
        .unwrap_or_default();
    // Trash is always available and cannot be hidden.
    settings.hidden_places.retain(|place| place != "trash");
    settings
}

pub fn save_settings_to(dir: &Path, settings: &Settings) -> io::Result<()> {
    let text = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
    write_atomic(&dir.join(SETTINGS_FILE), &text)
}

pub fn load_workspaces_from(dir: &Path) -> WorkspaceMap {
    fs::read_to_string(dir.join(WORKSPACES_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<WorkspaceMap>(&text).ok())
        .unwrap_or_default()
}

pub fn save_workspaces_to(dir: &Path, workspaces: &WorkspaceMap) -> io::Result<()> {
    let text = serde_json::to_vec_pretty(workspaces).map_err(io::Error::other)?;
    write_atomic(&dir.join(WORKSPACES_FILE), &text)
}

pub fn load_workspaces() -> WorkspaceMap {
    load_workspaces_from(&config_dir())
}

pub fn save_workspaces(workspaces: &WorkspaceMap) -> io::Result<()> {
    save_workspaces_to(&config_dir(), workspaces)
}

pub fn load_session() -> Option<Session> {
    load_session_from(&config_dir())
}

pub fn save_session(session: &Session) -> io::Result<()> {
    save_session_to(&config_dir(), session)
}

pub fn load_settings() -> Settings {
    load_settings_from(&config_dir())
}

pub fn save_settings(settings: &Settings) -> io::Result<()> {
    save_settings_to(&config_dir(), settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "tandem-test-{}-{}-{}",
                tag,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn session_roundtrip() {
        let dir = TempDir::new("session");
        let mut session = Session::initial("file:///home/hannu");
        session.width = 1500;
        session.pane_position = Some(640);
        session.active_pane = 1;
        session.panes[1].tabs.push(TabSession {
            location: "file:///home/hannu/Documents/Tandem".into(),
            view_mode: ViewMode::Grid,
            sort: SortSpec {
                key: SortKey::Size,
                ascending: false,
                folders_first: false,
            },
            pinned: true,
        });
        session.panes[1].active_tab = 1;
        save_session_to(dir.path(), &session).unwrap();
        let loaded = load_session_from(dir.path()).unwrap();
        assert_eq!(loaded, session);
        // No temp file left behind.
        assert!(!dir.path().join("session.tmp").exists());
    }

    #[test]
    fn corrupted_session_is_ignored() {
        let dir = TempDir::new("corrupt");
        fs::write(dir.path().join(SESSION_FILE), b"{not json").unwrap();
        assert!(load_session_from(dir.path()).is_none());
        let mut s = Session {
            width: 10,
            active_pane: 9,
            ..Session::default()
        };
        s.sanitize();
        assert!(s.width >= 640);
        assert_eq!(s.active_pane, 1);
    }

    #[test]
    fn settings_roundtrip_and_defaults() {
        let dir = TempDir::new("settings");
        assert_eq!(load_settings_from(dir.path()), Settings::default());
        let settings = Settings {
            show_hidden: true,
            sidebar_visible: false,
            tandem: false,
            vim_keys: true,
            sidebar_width: 340,
            hidden_places: vec!["templates".into(), "public".into()],
            bookmarks: vec!["file:///home/hannu/3Dmodels".into()],
        };
        save_settings_to(dir.path(), &settings).unwrap();
        assert_eq!(load_settings_from(dir.path()), settings);
        fs::write(dir.path().join(SETTINGS_FILE), b"junk").unwrap();
        assert_eq!(load_settings_from(dir.path()), Settings::default());
    }

    #[test]
    fn legacy_settings_default_to_tandem_mode() {
        let dir = TempDir::new("legacy");
        // Old settings.json written before the tandem toggle existed.
        fs::write(
            dir.path().join(SETTINGS_FILE),
            br#"{"show_hidden": true, "sidebar_visible": false, "bookmarks": []}"#,
        )
        .unwrap();
        let loaded = load_settings_from(dir.path());
        assert!(loaded.show_hidden);
        assert!(!loaded.sidebar_visible);
        assert!(loaded.tandem);
        assert!(loaded.bookmarks.is_empty());
        assert_eq!(loaded.sidebar_width, default_sidebar_width());
        assert!(loaded.hidden_places.is_empty());
    }

    #[test]
    fn trash_is_never_hidden_by_settings() {
        let dir = TempDir::new("trash-hidden");
        fs::write(
            dir.path().join(SETTINGS_FILE),
            br#"{"show_hidden": false, "sidebar_visible": true, "tandem": true, "bookmarks": [], "hidden_places": ["templates", "trash"]}"#,
        )
        .unwrap();
        let loaded = load_settings_from(dir.path());
        assert_eq!(loaded.hidden_places, vec!["templates".to_string()]);
    }

    #[test]
    fn workspaces_roundtrip_and_corrupt_ignored() {
        let dir = TempDir::new("workspaces");
        assert!(load_workspaces_from(dir.path()).is_empty());
        let mut map = WorkspaceMap::new();
        let mut ws = Workspace {
            panes: Session::initial("file:///home/hannu").panes,
            active_pane: 1,
            pane_position: Some(700),
        };
        ws.panes[1].tabs.push(TabSession {
            location: "file:///tmp/project".into(),
            view_mode: ViewMode::Grid,
            sort: SortSpec::default(),
            pinned: false,
        });
        map.insert("Asset pass".into(), ws.clone());
        save_workspaces_to(dir.path(), &map).unwrap();
        let loaded = load_workspaces_from(dir.path());
        assert_eq!(loaded.get("Asset pass"), Some(&ws));
        assert!(!dir.path().join("workspaces.tmp").exists());
        fs::write(dir.path().join(WORKSPACES_FILE), b"{broken").unwrap();
        assert!(load_workspaces_from(dir.path()).is_empty());
    }

    #[test]
    fn unavailable_locations_still_load() {
        let dir = TempDir::new("missing");
        let mut session = Session::initial("file:///nonexistent/does/not/exist");
        session.panes[0].tabs.push(TabSession {
            location: "sftp://offline-host/share".into(),
            view_mode: ViewMode::List,
            sort: SortSpec::default(),
            pinned: false,
        });
        session.panes[0].active_tab = 1;
        save_session_to(dir.path(), &session).unwrap();
        let loaded = load_session_from(dir.path()).unwrap();
        assert_eq!(
            loaded.panes[0].tabs[1].location,
            "sftp://offline-host/share"
        );
        assert_eq!(loaded.panes[0].active_tab, 1);
    }
}
