//! Reviewed one-way folder sync: additive copy/update with SHA-256 checks.
//!
//! The sync never deletes destination-only entries (one-way additive). The
//! plan is computed first so the UI can show every new/updated/unchanged item
//! and any type conflicts before the user confirms. Applying uses the
//! integrity-preserving copy engine (`ops::copy_into_dir`, Replace conflicts
//! resolved by policy) and verifies each copied file's SHA-256 afterwards.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::hash::sha256_file;
use crate::ops::{self, ConflictDecision, ConflictRequest, OpsContext, Progress};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    New,
    Updated,
    TypeConflict,
    Unchanged,
}

#[derive(Debug, Clone)]
pub struct SyncItem {
    pub relative: PathBuf,
    pub kind: SyncKind,
    pub is_symlink: bool,
    pub size: u64,
    /// SHA-256 of the source file (regular files only).
    pub sha256: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, Default)]
pub struct SyncPlan {
    pub source_root: PathBuf,
    pub dest_root: PathBuf,
    pub dirs_to_create: Vec<PathBuf>,
    pub items: Vec<SyncItem>,
}

impl SyncPlan {
    pub fn changes(&self) -> usize {
        self.items
            .iter()
            .filter(|item| matches!(item.kind, SyncKind::New | SyncKind::Updated))
            .count()
    }

    pub fn conflicts(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.kind == SyncKind::TypeConflict)
            .count()
    }

    pub fn unchanged(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.kind == SyncKind::Unchanged)
            .count()
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub copied: usize,
    pub verified: usize,
    pub links: usize,
    pub dirs_created: usize,
    pub errors: Vec<String>,
}

impl SyncReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Compare `source_root` against `dest_root` without changing anything.
pub fn plan_sync(source_root: &Path, dest_root: &Path) -> io::Result<SyncPlan> {
    if !source_root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Source is not a folder",
        ));
    }
    if source_root == dest_root {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Source and destination are the same folder",
        ));
    }
    if dest_root.starts_with(source_root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Destination cannot be inside the source",
        ));
    }
    let mut plan = SyncPlan {
        source_root: source_root.to_path_buf(),
        dest_root: dest_root.to_path_buf(),
        ..Default::default()
    };
    walk(source_root, source_root, dest_root, &mut plan)?;
    plan.items.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(plan)
}

fn walk(source_root: &Path, dir: &Path, dest_root: &Path, plan: &mut SyncPlan) -> io::Result<()> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let relative = path
            .strip_prefix(source_root)
            .unwrap_or(&path)
            .to_path_buf();
        let meta = fs::symlink_metadata(&path)?;
        let file_type = meta.file_type();
        let dest = dest_root.join(&relative);

        if file_type.is_symlink() {
            let target = fs::read_link(&path)?;
            let (kind, note) = match fs::symlink_metadata(&dest) {
                Ok(dm) if dm.file_type().is_dir() => (
                    SyncKind::TypeConflict,
                    "Destination is a folder with this name — skipped".to_string(),
                ),
                Ok(dm) if dm.file_type().is_symlink() => match fs::read_link(&dest) {
                    Ok(dest_target) if dest_target == target => {
                        (SyncKind::Unchanged, "symlink unchanged".to_string())
                    }
                    _ => (SyncKind::Updated, "symlink target differs".to_string()),
                },
                Ok(_) => (
                    SyncKind::Updated,
                    "replaces a regular file with a symlink".to_string(),
                ),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    (SyncKind::New, "new symlink".to_string())
                }
                Err(err) => return Err(err),
            };
            plan.items.push(SyncItem {
                relative,
                kind,
                is_symlink: true,
                size: 0,
                sha256: None,
                note,
            });
        } else if file_type.is_dir() {
            match fs::symlink_metadata(&dest) {
                Ok(dm) if dm.file_type().is_dir() => {}
                Ok(_) => {
                    plan.items.push(SyncItem {
                        relative: relative.clone(),
                        kind: SyncKind::TypeConflict,
                        is_symlink: false,
                        size: 0,
                        sha256: None,
                        note: "Destination has a non-folder with this name — skipped".to_string(),
                    });
                    continue;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    plan.dirs_to_create.push(relative.clone());
                }
                Err(err) => return Err(err),
            }
            walk(source_root, &path, dest_root, plan)?;
        } else if file_type.is_file() {
            let size = meta.len();
            let src_hash = sha256_file(&path)?;
            let (kind, note) = match fs::symlink_metadata(&dest) {
                Ok(dm) if dm.file_type().is_dir() => (
                    SyncKind::TypeConflict,
                    "Destination is a folder with this name — skipped".to_string(),
                ),
                Ok(dm) if dm.file_type().is_file() => {
                    let dest_hash = sha256_file(&dest)?;
                    if dm.len() == size && dest_hash == src_hash {
                        (
                            SyncKind::Unchanged,
                            format!("unchanged · SHA-256 {}", &src_hash[..12]),
                        )
                    } else if dm.len() == size {
                        (
                            SyncKind::Updated,
                            format!(
                                "content differs · SHA-256 {} → {}",
                                &dest_hash[..12],
                                &src_hash[..12]
                            ),
                        )
                    } else {
                        (
                            SyncKind::Updated,
                            format!("size & content differ · {} → {} bytes", dm.len(), size),
                        )
                    }
                }
                Ok(_) => (
                    SyncKind::Updated,
                    "replaces a non-regular entry".to_string(),
                ),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    (SyncKind::New, format!("new · SHA-256 {}", &src_hash[..12]))
                }
                Err(err) => return Err(err),
            };
            plan.items.push(SyncItem {
                relative,
                kind,
                is_symlink: false,
                size,
                sha256: Some(src_hash),
                note,
            });
        } else {
            plan.items.push(SyncItem {
                relative,
                kind: SyncKind::Unchanged,
                is_symlink: false,
                size: 0,
                sha256: None,
                note: "special file — skipped".to_string(),
            });
        }
    }
    Ok(())
}

/// Apply a previously reviewed plan. Never deletes destination-only entries.
pub fn apply_sync(plan: &SyncPlan) -> SyncReport {
    let mut report = SyncReport::default();
    for relative in &plan.dirs_to_create {
        let path = plan.dest_root.join(relative);
        match fs::create_dir_all(&path) {
            Ok(()) => report.dirs_created += 1,
            Err(err) => report
                .errors
                .push(format!("create folder {}: {err}", relative.display())),
        }
    }
    let cancel = AtomicBool::new(false);
    for item in &plan.items {
        if !matches!(item.kind, SyncKind::New | SyncKind::Updated) {
            continue;
        }
        let src = plan.source_root.join(&item.relative);
        let dest = plan.dest_root.join(&item.relative);
        let Some(parent) = dest.parent() else {
            report
                .errors
                .push(format!("invalid destination {}", dest.display()));
            continue;
        };
        if let Err(err) = fs::create_dir_all(parent) {
            report.errors.push(format!(
                "create folder for {}: {err}",
                item.relative.display()
            ));
            continue;
        }
        if item.is_symlink {
            match fs::read_link(&src) {
                Ok(target) => {
                    if fs::symlink_metadata(&dest).is_ok() {
                        let _ = fs::remove_file(&dest);
                    }
                    match symlink(&target, &dest) {
                        Ok(()) => {
                            report.links += 1;
                            match fs::read_link(&dest) {
                                Ok(actual) if actual == target => {}
                                Ok(_) => report.errors.push(format!(
                                    "symlink verification failed for {}",
                                    item.relative.display()
                                )),
                                Err(err) => report.errors.push(format!(
                                    "verify symlink {}: {err}",
                                    item.relative.display()
                                )),
                            }
                        }
                        Err(err) => report
                            .errors
                            .push(format!("link {}: {err}", item.relative.display())),
                    }
                }
                Err(err) => report
                    .errors
                    .push(format!("read link {}: {err}", item.relative.display())),
            }
            continue;
        }
        let mut progress = |_p: &Progress| {};
        let mut conflict = |_request: &ConflictRequest| ConflictDecision::Replace;
        let mut ctx = OpsContext {
            cancel: &cancel,
            progress: &mut progress,
            conflict: &mut conflict,
            faults: None,
        };
        match ops::copy_into_dir(&src, parent, &mut ctx) {
            Ok(_stats) => {
                report.copied += 1;
                if let Some(expected) = &item.sha256 {
                    match sha256_file(&dest) {
                        Ok(actual) if &actual == expected => report.verified += 1,
                        Ok(actual) => report.errors.push(format!(
                            "SHA-256 mismatch for {}: expected {expected}, got {actual}",
                            item.relative.display()
                        )),
                        Err(err) => report
                            .errors
                            .push(format!("verify {}: {err}", item.relative.display())),
                    }
                }
            }
            Err(err) => report
                .errors
                .push(format!("copy {}: {err}", item.relative.display())),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        write(&src.join("same.txt"), b"same");
        write(&src.join("changed.txt"), b"new content");
        write(&src.join("new.txt"), b"fresh file");
        write(&src.join("nested/deep/new2.txt"), b"deep");
        fs::create_dir_all(src.join("empty_dir")).unwrap();
        symlink("same.txt", src.join("link.txt")).unwrap();

        write(&dst.join("same.txt"), b"same");
        write(&dst.join("changed.txt"), b"old content");
        write(&dst.join("only-in-dest.txt"), b"keep me");
        fs::create_dir_all(dst.join("nested")).unwrap();
        (tmp, src, dst)
    }

    #[test]
    fn plan_reports_new_updated_unchanged_and_leaves_dest_only() {
        let (_tmp, src, dst) = fixture();
        let plan = plan_sync(&src, &dst).unwrap();
        let kind = |rel: &str| {
            plan.items
                .iter()
                .find(|i| i.relative == Path::new(rel))
                .map(|i| i.kind)
        };
        assert_eq!(kind("same.txt"), Some(SyncKind::Unchanged));
        assert_eq!(kind("changed.txt"), Some(SyncKind::Updated));
        assert_eq!(kind("new.txt"), Some(SyncKind::New));
        assert_eq!(kind("nested/deep/new2.txt"), Some(SyncKind::New));
        assert_eq!(kind("link.txt"), Some(SyncKind::New));
        assert!(
            !plan
                .items
                .iter()
                .any(|i| i.relative == Path::new("only-in-dest.txt"))
        );
        assert!(plan.dirs_to_create.contains(&PathBuf::from("empty_dir")));
        assert_eq!(plan.changes(), 4);
        assert_eq!(plan.conflicts(), 0);
        let changed = plan
            .items
            .iter()
            .find(|i| i.relative == Path::new("changed.txt"))
            .unwrap();
        assert_eq!(
            changed.sha256.as_deref(),
            Some(crate::hash::sha256_bytes(b"new content").as_str())
        );
    }

    #[test]
    fn apply_copies_verifies_and_is_idempotent() {
        let (_tmp, src, dst) = fixture();
        let plan = plan_sync(&src, &dst).unwrap();
        let report = apply_sync(&plan);
        assert!(report.ok(), "errors: {:?}", report.errors);
        assert_eq!(report.copied, 3);
        assert_eq!(report.verified, 3);
        assert_eq!(report.links, 1);
        assert!(report.dirs_created >= 2);
        assert_eq!(fs::read(dst.join("changed.txt")).unwrap(), b"new content");
        assert_eq!(fs::read(dst.join("nested/deep/new2.txt")).unwrap(), b"deep");
        assert!(dst.join("empty_dir").is_dir());
        assert_eq!(
            fs::read_link(dst.join("link.txt")).unwrap(),
            Path::new("same.txt")
        );
        // Destination-only files are never deleted by the additive sync.
        assert_eq!(fs::read(dst.join("only-in-dest.txt")).unwrap(), b"keep me");

        let again = plan_sync(&src, &dst).unwrap();
        assert_eq!(again.changes(), 0);
        assert_eq!(again.conflicts(), 0);
        assert_eq!(again.items.len(), plan.items.len());
    }

    #[test]
    fn type_conflicts_are_skipped_and_unchanged_content_is_not_recopied() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        write(&src.join("clash"), b"i am a file");
        write(&src.join("ok.txt"), b"fine");
        fs::create_dir_all(dst.join("clash/sub")).unwrap();
        let plan = plan_sync(&src, &dst).unwrap();
        let clash = plan
            .items
            .iter()
            .find(|i| i.relative == Path::new("clash"))
            .unwrap();
        assert_eq!(clash.kind, SyncKind::TypeConflict);
        assert_eq!(plan.conflicts(), 1);
        assert_eq!(plan.changes(), 1);
        let report = apply_sync(&plan);
        assert!(report.ok());
        assert!(
            dst.join("clash").is_dir(),
            "conflicting folder stays untouched"
        );
        assert_eq!(fs::read(dst.join("ok.txt")).unwrap(), b"fine");
    }

    #[test]
    fn rejects_same_or_nested_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("inner")).unwrap();
        assert!(plan_sync(&src, &src).is_err());
        assert!(plan_sync(&src, &src.join("inner")).is_err());
        assert!(plan_sync(&tmp.path().join("missing"), &tmp.path().join("dst")).is_err());
    }

    #[test]
    fn updated_symlink_and_replaced_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        symlink("a", src.join("l")).unwrap();
        symlink("b", dst.join("l")).unwrap();
        write(&src.join("f"), b"new");
        write(&dst.join("f"), b"old");
        let plan = plan_sync(&src, &dst).unwrap();
        assert_eq!(
            plan.items
                .iter()
                .find(|i| i.relative == Path::new("l"))
                .unwrap()
                .kind,
            SyncKind::Updated
        );
        let report = apply_sync(&plan);
        assert!(report.ok(), "{:?}", report.errors);
        assert_eq!(fs::read_link(dst.join("l")).unwrap(), Path::new("a"));
        assert_eq!(fs::read(dst.join("f")).unwrap(), b"new");
    }
}
