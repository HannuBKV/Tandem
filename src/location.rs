//! Parsing of user-typed locations (the Ctrl+L entry).

use std::path::{Component, Path, PathBuf};

/// A resolved navigation target. Paths are kept as paths (so non-UTF-8 file
/// names survive); URIs stay URIs and are handed to GIO untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocationTarget {
    Path(PathBuf),
    Uri(String),
}

const URI_PREFIXES: &[&str] = &[
    "trash:",
    "computer:",
    "network:",
    "recent:",
    "admin:",
    "burn:",
    "starred:",
    "root:",
    "smb:",
    "sftp:",
    "dav:",
    "davs:",
    "ftp:",
    "nfs:",
    "mtp:",
    "gphoto2:",
    "archive:",
    "afp:",
    "dns-sd:",
    "obex:",
    "file:",
    "http:",
    "https:",
];

fn has_uri_scheme(input: &str) -> bool {
    if input.contains("://") {
        return true;
    }
    let lower = input.to_lowercase();
    URI_PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// Lexically normalise a path: collapse `.`, `..`, and duplicate slashes
/// without touching the filesystem (so it works for paths that don't exist).
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                // Only pop a normal component; keep `..` relative to root/home.
                let popped = out.file_name().is_some() && out.pop();
                if !popped && !out.has_root() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Resolve typed location text against the current directory and home.
pub fn resolve_location(
    input: &str,
    cwd: Option<&Path>,
    home: &Path,
) -> Result<LocationTarget, String> {
    let text = input.trim();
    if text.is_empty() {
        return Err("Enter a location".to_string());
    }
    if text == "~" {
        return Ok(LocationTarget::Path(home.to_path_buf()));
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return Ok(LocationTarget::Path(normalize_path(&home.join(rest))));
    }
    if has_uri_scheme(text) {
        return Ok(LocationTarget::Uri(text.to_string()));
    }
    let path = Path::new(text);
    if path.is_absolute() {
        return Ok(LocationTarget::Path(normalize_path(path)));
    }
    let base = cwd.unwrap_or(home);
    Ok(LocationTarget::Path(normalize_path(&base.join(path))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/home/hannu")
    }

    #[test]
    fn resolves_tilde_and_absolute() {
        assert_eq!(
            resolve_location("~", None, &home()),
            Ok(LocationTarget::Path(PathBuf::from("/home/hannu")))
        );
        assert_eq!(
            resolve_location("  ~/Documents/ ", None, &home()),
            Ok(LocationTarget::Path(PathBuf::from("/home/hannu/Documents")))
        );
        assert_eq!(
            resolve_location("/usr//bin/../lib", None, &home()),
            Ok(LocationTarget::Path(PathBuf::from("/usr/lib")))
        );
    }

    #[test]
    fn resolves_relative_against_cwd() {
        let cwd = PathBuf::from("/home/hannu/Documents");
        assert_eq!(
            resolve_location("Tandem/src/..", Some(&cwd), &home()),
            Ok(LocationTarget::Path(PathBuf::from(
                "/home/hannu/Documents/Tandem"
            )))
        );
        assert_eq!(
            resolve_location("../../etc", Some(&cwd), &home()),
            Ok(LocationTarget::Path(PathBuf::from("/home/etc")))
        );
        assert_eq!(
            resolve_location("notes", None, &home()),
            Ok(LocationTarget::Path(PathBuf::from("/home/hannu/notes")))
        );
    }

    #[test]
    fn uris_pass_through() {
        assert_eq!(
            resolve_location("trash:///", None, &home()),
            Ok(LocationTarget::Uri("trash:///".into()))
        );
        assert_eq!(
            resolve_location("file:///home/hannu/Documents", None, &home()),
            Ok(LocationTarget::Uri("file:///home/hannu/Documents".into()))
        );
        assert_eq!(
            resolve_location("sftp://nas/assets", None, &home()),
            Ok(LocationTarget::Uri("sftp://nas/assets".into()))
        );
        assert_eq!(
            resolve_location("smb://nas/art", None, &home()),
            Ok(LocationTarget::Uri("smb://nas/art".into()))
        );
    }

    #[test]
    fn empty_input_is_rejected() {
        assert!(resolve_location("   ", None, &home()).is_err());
    }
}
