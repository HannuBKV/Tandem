//! Duplicate detection: group files by size, then confirm with SHA-256.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::hash::sha256_file;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupGroup {
    pub size: u64,
    pub sha256: String,
    /// Sorted paths; the first is the suggested keeper.
    pub files: Vec<PathBuf>,
}

impl DupGroup {
    /// Bytes reclaimable if every copy except the first is removed.
    pub fn reclaimable(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

/// Recursively scan `root` for files with identical size and SHA-256.
/// Symlinks and empty files are ignored; groups are sorted by size descending.
pub fn find_duplicates(root: &Path) -> io::Result<Vec<DupGroup>> {
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    collect(root, &mut by_size)?;
    let mut groups: Vec<DupGroup> = Vec::new();
    for (size, files) in by_size {
        if files.len() < 2 || size == 0 {
            continue;
        }
        let mut by_hash: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for file in files {
            if let Ok(hash) = sha256_file(&file) {
                by_hash.entry(hash).or_default().push(file);
            }
        }
        for (sha256, mut paths) in by_hash {
            if paths.len() > 1 {
                paths.sort();
                groups.push(DupGroup {
                    size,
                    sha256,
                    files: paths,
                });
            }
        }
    }
    groups.sort_by(|a, b| b.size.cmp(&a.size).then(a.sha256.cmp(&b.sha256)));
    Ok(groups)
}

fn collect(dir: &Path, by_size: &mut HashMap<u64, Vec<PathBuf>>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect(&path, by_size)?;
        } else if file_type.is_file()
            && let Ok(metadata) = entry.metadata()
        {
            by_size.entry(metadata.len()).or_default().push(path);
        }
    }
    Ok(())
}

pub fn reclaimable_bytes(groups: &[DupGroup]) -> u64 {
    groups.iter().map(DupGroup::reclaimable).sum()
}

/// Every file that would be trashed by "keep the first copy of each group".
pub fn duplicates_to_remove(groups: &[DupGroup]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for group in groups {
        out.extend(group.files.iter().skip(1).cloned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    #[test]
    fn groups_identical_content_across_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(&root.join("a.txt"), b"identical payload");
        write(&root.join("sub/b.txt"), b"identical payload");
        write(&root.join("sub/deep/c.txt"), b"identical payload");
        // Same size, different bytes — must not be grouped.
        write(&root.join("d.txt"), b"identical payloaX");
        write(&root.join("e.txt"), b"identical payloaY");
        // Empty files are ignored.
        write(&root.join("empty1"), b"");
        write(&root.join("empty2"), b"");
        // Symlinks to duplicates don't count.
        std::os::unix::fs::symlink(root.join("a.txt"), root.join("link.txt")).unwrap();

        let groups = find_duplicates(root).unwrap();
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group.files.len(), 3);
        assert_eq!(group.size, b"identical payload".len() as u64);
        assert_eq!(
            group.sha256,
            crate::hash::sha256_bytes(b"identical payload")
        );
        assert_eq!(group.reclaimable(), 2 * group.size);
        assert!(group.files.contains(&root.join("sub/deep/c.txt")));
        assert_eq!(duplicates_to_remove(&groups).len(), 2);
        assert_eq!(reclaimable_bytes(&groups), 2 * group.size);
    }

    #[test]
    fn no_duplicates_returns_empty() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("a"), b"one");
        write(&tmp.path().join("b"), b"two");
        assert!(find_duplicates(tmp.path()).unwrap().is_empty());
    }
}
