//! Git status indicators: run `git status --porcelain=v1 -z` for a folder and
//! map immediate children to modification marks (folders aggregate to dirty).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitMark {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflict,
    /// A folder that contains changes somewhere below it.
    DirtyFolder,
}

impl GitMark {
    pub fn badge(self) -> &'static str {
        match self {
            GitMark::Modified => "M",
            GitMark::Added => "A",
            GitMark::Deleted => "D",
            GitMark::Renamed => "R",
            GitMark::Untracked => "U",
            GitMark::Conflict => "!",
            GitMark::DirtyFolder => "•",
        }
    }

    pub fn css_class(self) -> &'static str {
        match self {
            GitMark::Modified | GitMark::Renamed => "git-modified",
            GitMark::Added | GitMark::Untracked => "git-new",
            GitMark::Deleted | GitMark::Conflict => "git-deleted",
            GitMark::DirtyFolder => "git-dirty",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            GitMark::Modified => "Modified",
            GitMark::Added => "Added",
            GitMark::Deleted => "Deleted",
            GitMark::Renamed => "Renamed",
            GitMark::Untracked => "Untracked",
            GitMark::Conflict => "Conflict",
            GitMark::DirtyFolder => "Contains changes",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct GitStatus {
    pub toplevel: PathBuf,
    pub branch: String,
    /// Keys are immediate child names in the queried folder.
    pub marks: HashMap<String, GitMark>,
}

/// Query git for `dir`; returns `None` outside a repository or when git is not
/// available. Never panics.
pub fn status_for_dir(dir: &Path) -> Option<GitStatus> {
    if !dir.is_dir() {
        return None;
    }
    let top_output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !top_output.status.success() {
        return None;
    }
    let toplevel = PathBuf::from(String::from_utf8_lossy(&top_output.stdout).trim());
    let status_output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=all"])
        .output()
        .ok()?;
    if !status_output.status.success() {
        return None;
    }
    let branch = branch_name(dir).unwrap_or_default();
    // Folder inside the repo (repo root -> empty prefix).
    let dir_canon = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let top_canon = toplevel.canonicalize().unwrap_or_else(|_| toplevel.clone());
    let prefix = dir_canon
        .strip_prefix(&top_canon)
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let marks = parse_porcelain_z(&status_output.stdout, &prefix);
    Some(GitStatus {
        toplevel,
        branch,
        marks,
    })
}

fn branch_name(dir: &Path) -> Option<String> {
    if let Ok(output) = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .output()
        && output.status.success()
    {
        let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !name.is_empty() {
            return Some(name);
        }
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if sha.is_empty() { None } else { Some(sha) }
}

/// Parse `git status --porcelain=v1 -z` output, keeping only paths below
/// `prefix` and mapping them to immediate-child marks.
pub fn parse_porcelain_z(data: &[u8], prefix: &Path) -> HashMap<String, GitMark> {
    let mut marks: HashMap<String, GitMark> = HashMap::new();
    let mut fields = data.split(|b| *b == 0);
    while let Some(field) = fields.next() {
        if field.len() < 4 {
            continue;
        }
        let x = field[0] as char;
        let y = field[1] as char;
        let path_bytes = &field[3..];
        // Renames/copies carry the original path in the next NUL field.
        if x == 'R' || x == 'C' {
            let _original = fields.next();
        }
        if x == '!' {
            continue;
        }
        let mark = if x == '?' && y == '?' {
            GitMark::Untracked
        } else if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
            GitMark::Conflict
        } else if x == 'A' {
            GitMark::Added
        } else if x == 'D' || y == 'D' {
            GitMark::Deleted
        } else if x == 'R' {
            GitMark::Renamed
        } else {
            GitMark::Modified
        };
        let path_str = String::from_utf8_lossy(path_bytes);
        let path = Path::new(path_str.as_ref());
        let relative: PathBuf = match path.strip_prefix(prefix) {
            Ok(rel) => rel.to_path_buf(),
            Err(_) if prefix.as_os_str().is_empty() => path.to_path_buf(),
            Err(_) => continue,
        };
        let mut components = relative.components().filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        });
        let Some(first) = components.next() else {
            continue;
        };
        if components.next().is_some() {
            // Changed file lives inside a child folder: aggregate as dirty.
            marks.entry(first).or_insert(GitMark::DirtyFolder);
        } else {
            marks.insert(first, mark);
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_porcelain_records_and_folders() {
        let data = b" M src/main.rs\0?? new.txt\0 D old.txt\0?? sub/deep/x.txt\0R  renamed.txt\0orig.txt\0UU conflict.txt\0";
        let marks = parse_porcelain_z(data, Path::new(""));
        assert_eq!(marks.get("src"), Some(&GitMark::DirtyFolder));
        assert_eq!(marks.get("new.txt"), Some(&GitMark::Untracked));
        assert_eq!(marks.get("old.txt"), Some(&GitMark::Deleted));
        assert_eq!(marks.get("sub"), Some(&GitMark::DirtyFolder));
        assert_eq!(marks.get("renamed.txt"), Some(&GitMark::Renamed));
        assert_eq!(marks.get("conflict.txt"), Some(&GitMark::Conflict));
        // Renamed original is consumed, not treated as its own entry.
        assert!(!marks.contains_key("orig.txt"));

        // Scoped to a subfolder: paths outside are ignored and paths below get
        // keys relative to that folder.
        let data =
            b" M src/main.rs\0 M src/lib.rs\0?? src/new.rs\0 M docs/a.md\0?? sub/deep/x.txt\0";
        let marks = parse_porcelain_z(data, Path::new("src"));
        assert_eq!(marks.get("main.rs"), Some(&GitMark::Modified));
        assert_eq!(marks.get("lib.rs"), Some(&GitMark::Modified));
        assert_eq!(marks.get("new.rs"), Some(&GitMark::Untracked));
        assert_eq!(marks.len(), 3);
    }

    #[test]
    fn status_in_real_repo() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("skipping git test: git not installed");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("keep.txt"), b"keep").unwrap();
        fs::write(repo.join("gone.txt"), b"gone").unwrap();
        fs::write(repo.join("src/main.rs"), b"fn main() {}").unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap();
            assert!(status.success(), "git {:?} failed", args);
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        fs::write(repo.join("keep.txt"), b"changed").unwrap();
        fs::write(repo.join("untracked.txt"), b"new").unwrap();
        fs::remove_file(repo.join("gone.txt")).unwrap();
        fs::write(repo.join("src/main.rs"), b"fn main() { println!(); }").unwrap();

        let status = status_for_dir(&repo).expect("repo status");
        assert_eq!(status.branch, "main");
        assert_eq!(status.marks.get("keep.txt"), Some(&GitMark::Modified));
        assert_eq!(status.marks.get("untracked.txt"), Some(&GitMark::Untracked));
        assert_eq!(status.marks.get("gone.txt"), Some(&GitMark::Deleted));
        assert_eq!(status.marks.get("src"), Some(&GitMark::DirtyFolder));

        let sub = status_for_dir(&repo.join("src")).expect("sub status");
        assert_eq!(sub.marks.get("main.rs"), Some(&GitMark::Modified));
        assert_eq!(sub.marks.len(), 1);

        assert!(status_for_dir(&tmp.path().join("not-a-repo")).is_none());
    }
}
