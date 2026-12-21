//! Undo operations for supported actions: rename, batch rename, new folder and
//! Trash restore. The stack itself lives in `WindowState`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::ops;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoOp {
    /// Undo a single rename `from -> to` (rename `to` back to `from`).
    Rename { from: PathBuf, to: PathBuf },
    /// Undo a batch rename: `(old_path, new_path)` pairs.
    BatchRename { moves: Vec<(PathBuf, PathBuf)> },
    /// Undo folder creation (only if the folder is still empty).
    NewFolder { path: PathBuf },
    /// Undo empty-file creation (only if the file is still empty).
    NewFile { path: PathBuf },
    /// Undo moving items to Trash by restoring them.
    Trash { originals: Vec<PathBuf> },
}

fn short(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

impl UndoOp {
    pub fn description(&self) -> String {
        match self {
            UndoOp::Rename { to, .. } => format!("Rename “{}”", short(to)),
            UndoOp::BatchRename { moves } => {
                format!(
                    "Batch rename of {} file{}",
                    moves.len(),
                    if moves.len() == 1 { "" } else { "s" }
                )
            }
            UndoOp::NewFolder { path } => format!("Create folder “{}”", short(path)),
            UndoOp::NewFile { path } => format!("Create file “{}”", short(path)),
            UndoOp::Trash { originals } => format!(
                "Move {} item{} to Trash",
                originals.len(),
                if originals.len() == 1 { "" } else { "s" }
            ),
        }
    }

    pub fn undo(&self) -> Result<(), String> {
        match self {
            UndoOp::Rename { from, to } => {
                if fs::symlink_metadata(from).is_ok() {
                    return Err(format!("“{}” already exists again", short(from)));
                }
                if fs::symlink_metadata(to).is_err() {
                    return Err(format!("“{}” is no longer there", short(to)));
                }
                fs::rename(to, from).map_err(|err| format!("Couldn't rename back: {err}"))
            }
            UndoOp::BatchRename { moves } => {
                let mut plan: Vec<(PathBuf, String)> = Vec::new();
                for (old, new) in moves {
                    let Some(name) = old.file_name() else {
                        return Err(format!("Invalid path “{}”", old.display()));
                    };
                    plan.push((new.clone(), name.to_string_lossy().into_owned()));
                }
                ops::batch_rename(&plan)
                    .map(|_| ())
                    .map_err(|err| format!("Couldn't undo batch rename: {}", err.message))
            }
            UndoOp::NewFolder { path } => {
                if !path.is_dir() {
                    return Err(format!("Folder “{}” no longer exists", short(path)));
                }
                fs::remove_dir(path).map_err(|err| {
                    format!(
                        "Couldn't remove “{}”: {err}. The folder may contain files now, so it was kept.",
                        short(path)
                    )
                })
            }
            UndoOp::NewFile { path } => {
                let meta = fs::symlink_metadata(path)
                    .map_err(|_| format!("File “{}” no longer exists", short(path)))?;
                if meta.is_file() && meta.len() == 0 {
                    fs::remove_file(path).map_err(|err| format!("Couldn't remove file: {err}"))
                } else {
                    Err(format!(
                        "“{}” is no longer empty, so it was kept",
                        short(path)
                    ))
                }
            }
            UndoOp::Trash { originals } => {
                let total = originals.len();
                let mut restored = 0usize;
                for original in originals {
                    match ops::restore_from_trash(original) {
                        Ok(_) => restored += 1,
                        Err(err) => {
                            return Err(format!(
                                "Restored {restored} of {total} items, then failed on “{}”: {}",
                                short(original),
                                err.message
                            ));
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_rename_roundtrip_and_missing_target() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        fs::write(&a, b"data").unwrap();
        fs::rename(&a, &b).unwrap();
        let op = UndoOp::Rename {
            from: a.clone(),
            to: b.clone(),
        };
        assert_eq!(op.description(), "Rename “b.txt”");
        op.undo().unwrap();
        assert!(a.exists() && !b.exists());
        let err = op.undo().unwrap_err();
        assert!(err.contains("no longer there") || err.contains("already exists"));
    }

    #[test]
    fn undo_batch_rename_swaps_back() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        fs::write(&a, b"AAA").unwrap();
        fs::write(&b, b"BBB").unwrap();
        ops::batch_rename(&[
            (a.clone(), "b.txt".to_string()),
            (b.clone(), "a.txt".to_string()),
        ])
        .unwrap();
        let op = UndoOp::BatchRename {
            moves: vec![(a.clone(), b.clone()), (b.clone(), a.clone())],
        };
        assert!(op.description().contains("2 files"));
        op.undo().unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"AAA");
        assert_eq!(fs::read(&b).unwrap(), b"BBB");
    }

    #[test]
    fn undo_new_folder_only_when_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("New Folder");
        fs::create_dir(&dir).unwrap();
        let op = UndoOp::NewFolder { path: dir.clone() };
        assert_eq!(op.description(), "Create folder “New Folder”");
        op.undo().unwrap();
        assert!(!dir.exists());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("child.txt"), b"x").unwrap();
        let err = op.undo().unwrap_err();
        assert!(err.contains("may contain files"), "{err}");
        assert!(dir.is_dir());
    }

    #[test]
    fn undo_new_file_only_while_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("new.txt");
        fs::write(&file, b"").unwrap();
        let op = UndoOp::NewFile { path: file.clone() };
        assert_eq!(op.description(), "Create file “new.txt”");
        op.undo().unwrap();
        assert!(!file.exists());
        fs::write(&file, b"content").unwrap();
        let err = op.undo().unwrap_err();
        assert!(err.contains("no longer empty"), "{err}");
        assert!(file.exists());
    }

    #[test]
    fn descriptions_for_trash() {
        let op = UndoOp::Trash {
            originals: vec![PathBuf::from("/a/x"), PathBuf::from("/a/y")],
        };
        assert_eq!(op.description(), "Move 2 items to Trash");
    }
}
