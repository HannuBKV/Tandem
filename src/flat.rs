//! Flat recursive folder scan for the flat view (files only, no symlink loops).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use crate::filter::{matches_filter, natural_cmp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatEntry {
    pub path: PathBuf,
    pub relative: PathBuf,
    pub size: u64,
    pub is_symlink: bool,
    pub modified: i64,
}

/// Recursively collect files under `root` (sorted naturally by relative path).
/// Hidden entries are skipped unless `show_hidden`; directory symlinks are
/// listed as entries but never followed; `limit` caps the result.
pub fn scan_flat(
    root: &Path,
    show_hidden: bool,
    cancel: &AtomicBool,
    limit: usize,
) -> Vec<FlatEntry> {
    let mut out = Vec::new();
    walk(root, root, show_hidden, cancel, limit, &mut out);
    out.sort_by(|a, b| natural_cmp(&a.relative.to_string_lossy(), &b.relative.to_string_lossy()));
    out
}

fn walk(
    root: &Path,
    dir: &Path,
    show_hidden: bool,
    cancel: &AtomicBool,
    limit: usize,
    out: &mut Vec<FlatEntry>,
) {
    if out.len() >= limit || cancel.load(Ordering::Relaxed) {
        return;
    }
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<fs::DirEntry> = read.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= limit || cancel.load(Ordering::Relaxed) {
            return;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !show_hidden && name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            let shown_path = path
                .strip_prefix(root)
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|_| path.clone());
            out.push(FlatEntry {
                relative: shown_path,
                path,
                size: 0,
                is_symlink: true,
                modified: 0,
            });
        } else if file_type.is_dir() {
            walk(root, &path, show_hidden, cancel, limit, out);
        } else if file_type.is_file() {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let relative = path
                .strip_prefix(root)
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|_| path.clone());
            out.push(FlatEntry {
                relative,
                path,
                size: meta.len(),
                is_symlink: false,
                modified,
            });
        }
    }
}

/// Filter scanned entries by a name/substring query against the relative path.
pub fn filter_flat(entries: &[FlatEntry], query: &str) -> Vec<FlatEntry> {
    let query = query.trim();
    if query.is_empty() {
        return entries.to_vec();
    }
    entries
        .iter()
        .filter(|entry| matches_filter(&entry.relative.to_string_lossy(), query))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    #[test]
    fn scans_recursively_sorted_and_filters() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(&root.join("b.txt"), b"bb");
        write(&root.join("a/inner.txt"), b"i");
        write(&root.join("a/other.log"), b"log");
        write(&root.join(".hidden/secret.txt"), b"s");
        write(&root.join(".dotfile"), b"d");
        std::os::unix::fs::symlink(root.join("a"), root.join("dir-link")).unwrap();

        let cancel = AtomicBool::new(false);
        let entries = scan_flat(root, false, &cancel, 100);
        let rels: Vec<String> = entries
            .iter()
            .map(|e| e.relative.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            rels,
            vec!["a/inner.txt", "a/other.log", "b.txt", "dir-link"]
        );
        let link = entries.iter().find(|e| e.is_symlink).unwrap();
        assert_eq!(link.relative, PathBuf::from("dir-link"));

        let with_hidden = scan_flat(root, true, &cancel, 100);
        assert_eq!(with_hidden.len(), 6);
        assert!(
            with_hidden
                .iter()
                .any(|e| e.relative.ends_with("secret.txt"))
        );

        let capped = scan_flat(root, false, &cancel, 2);
        assert_eq!(capped.len(), 2);

        let filtered = filter_flat(&entries, "log");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].relative, PathBuf::from("a/other.log"));
        let filtered_dir = filter_flat(&entries, "a inner");
        assert_eq!(filtered_dir.len(), 1);
        assert_eq!(filtered_dir[0].relative, PathBuf::from("a/inner.txt"));

        cancel.store(true, Ordering::Relaxed);
        assert!(scan_flat(root, false, &cancel, 100).is_empty());
    }
}
