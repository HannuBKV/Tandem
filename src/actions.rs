//! User-defined custom actions: JSON store, selection matching and argument
//! expansion (`%f` first file, `%F` all files as separate arguments, `%d` the
//! current folder).

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const ACTIONS_FILE: &str = "actions.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAction {
    pub name: String,
    /// Program to execute (looked up on `$PATH` or an absolute path).
    pub command: String,
    /// Optional arguments. If empty, the selected paths are passed as-is.
    /// Tokens: `%f` first path, `%F` expands to one argument per path, `%d`
    /// current folder.
    #[serde(default)]
    pub args: Vec<String>,
    /// Optional lowercase extensions without dot (e.g. `["png", "jpg"]`).
    /// Empty means any file.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Only offer the action when every selected item is a folder.
    #[serde(default)]
    pub directories_only: bool,
}

impl UserAction {
    pub fn matches(&self, paths: &[PathBuf]) -> bool {
        if paths.is_empty() {
            return false;
        }
        if self.directories_only {
            return paths.iter().all(|path| path.is_dir());
        }
        if self.extensions.is_empty() {
            return true;
        }
        paths.iter().all(|path| {
            if path.is_dir() {
                return false;
            }
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            self.extensions
                .iter()
                .any(|allowed| allowed.trim_start_matches('.').to_lowercase() == ext)
        })
    }

    pub fn expand_args(&self, paths: &[PathBuf], current_dir: &Path) -> Vec<OsString> {
        if self.args.is_empty() {
            return paths.iter().map(|p| p.as_os_str().to_os_string()).collect();
        }
        let first = paths
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = current_dir.to_string_lossy().into_owned();
        let mut out: Vec<OsString> = Vec::new();
        for arg in &self.args {
            if arg == "%F" {
                for path in paths {
                    out.push(path.as_os_str().to_os_string());
                }
            } else {
                out.push(OsString::from(
                    arg.replace("%f", &first).replace("%d", &dir),
                ));
            }
        }
        out
    }

    pub fn summary(&self) -> String {
        let mut parts = vec![self.command.clone()];
        parts.extend(self.args.iter().cloned());
        let mut text = parts.join(" ");
        if !self.extensions.is_empty() {
            text.push_str(&format!("  · {}", self.extensions.join(",")));
        }
        if self.directories_only {
            text.push_str("  · folders");
        }
        text
    }
}

pub fn load_actions_from(dir: &Path) -> Vec<UserAction> {
    fs::read_to_string(dir.join(ACTIONS_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<UserAction>>(&text).ok())
        .unwrap_or_default()
}

pub fn save_actions_to(dir: &Path, actions: &[UserAction]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let text = serde_json::to_vec_pretty(actions).map_err(io::Error::other)?;
    let tmp = dir.join("actions.tmp");
    fs::write(&tmp, &text)?;
    fs::rename(&tmp, dir.join(ACTIONS_FILE))
}

pub fn load_actions() -> Vec<UserAction> {
    load_actions_from(&crate::session::config_dir())
}

pub fn save_actions(actions: &[UserAction]) -> io::Result<()> {
    save_actions_to(&crate::session::config_dir(), actions)
}

/// Validate for the editor: non-empty name/command and no duplicate names.
pub fn validate_actions(actions: &[UserAction]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for (i, action) in actions.iter().enumerate() {
        let name = action.name.trim();
        if name.is_empty() {
            return Err(format!("Action {} needs a name", i + 1));
        }
        if action.command.trim().is_empty() {
            return Err(format!("Action “{name}” needs a command"));
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(format!("Duplicate action name “{name}”"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(name: &str, args: &[&str], exts: &[&str], dirs: bool) -> UserAction {
        UserAction {
            name: name.to_string(),
            command: "run".to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            extensions: exts.iter().map(|e| e.to_string()).collect(),
            directories_only: dirs,
        }
    }

    #[test]
    fn store_roundtrip_and_corrupt_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load_actions_from(tmp.path()).is_empty());
        let actions = vec![
            action("Open in Blender", &["%F"], &["blend"], false),
            action("Shell here", &["-c", "echo %d"], &[], true),
        ];
        save_actions_to(tmp.path(), &actions).unwrap();
        assert_eq!(load_actions_from(tmp.path()), actions);
        fs::write(tmp.path().join(ACTIONS_FILE), b"{oops").unwrap();
        assert!(load_actions_from(tmp.path()).is_empty());
    }

    #[test]
    fn matching_extensions_and_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let png = tmp.path().join("a.PNG");
        let txt = tmp.path().join("b.txt");
        let dir = tmp.path().join("sub");
        fs::write(&png, b"x").unwrap();
        fs::write(&txt, b"x").unwrap();
        fs::create_dir(&dir).unwrap();

        let images = action("Images", &[], &[".png", "jpg"], false);
        assert!(images.matches(std::slice::from_ref(&png)));
        assert!(!images.matches(std::slice::from_ref(&txt)));
        assert!(!images.matches(&[png.clone(), txt.clone()]));
        assert!(!images.matches(std::slice::from_ref(&dir)));

        let folders = action("Folders", &[], &[], true);
        assert!(folders.matches(std::slice::from_ref(&dir)));
        assert!(!folders.matches(std::slice::from_ref(&png)));

        let any = action("Any", &[], &[], false);
        assert!(any.matches(&[png.clone(), txt.clone(), dir.clone()]));
        assert!(!any.matches(&[]));
    }

    #[test]
    fn argument_expansion_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("one.txt");
        let b = tmp.path().join("two.txt");
        let act = action("Echo", &["-f", "%f", "-d", "%d", "%F"], &[], false);
        let args = act.expand_args(&[a.clone(), b.clone()], tmp.path());
        let expected: Vec<OsString> = vec![
            OsString::from("-f"),
            a.as_os_str().to_os_string(),
            OsString::from("-d"),
            tmp.path().as_os_str().to_os_string(),
            a.as_os_str().to_os_string(),
            b.as_os_str().to_os_string(),
        ];
        assert_eq!(args, expected);

        // No configured args → pass the selected paths.
        let plain = action("Plain", &[], &[], false);
        assert_eq!(
            plain.expand_args(&[a.clone(), b.clone()], tmp.path()),
            vec![a.as_os_str().to_os_string(), b.as_os_str().to_os_string()]
        );
    }

    #[test]
    fn validation() {
        let good = vec![action("One", &[], &[], false)];
        assert!(validate_actions(&good).is_ok());
        let empty_name = vec![action("  ", &[], &[], false)];
        assert!(validate_actions(&empty_name).is_err());
        let mut no_cmd = action("X", &[], &[], false);
        no_cmd.command = "".to_string();
        assert!(validate_actions(&[no_cmd]).is_err());
        let dup = vec![
            action("Same", &[], &[], false),
            action("same", &[], &[], false),
        ];
        assert!(validate_actions(&dup).unwrap_err().contains("Duplicate"));
    }
}
