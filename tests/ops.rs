//! Integration tests for the file-operations engine (`tandem::ops`).
//!
//! Every test works only inside disposable temp directories.

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use tandem::ops::{
    ConflictDecision, ConflictRequest, OpError, OpErrorKind, OpsContext, Progress, TestFaults,
    batch_rename, copy_into_dir, create_file, create_folder, empty_trash_at, move_into_dir,
    rename_path, restore_from_trash_at, trash_path,
};

const OLD: &[u8] = b"ORIGINAL-DESTINATION-CONTENT";
const NEW: &[u8] = b"NEW-SOURCE-CONTENT-0123456789";

/// Build a copied fixture tree with nested, empty, hidden, unicode, newline
/// and non-UTF-8 names plus symlinks (file, dir, broken and a loop).
fn build_fixture(pack: &Path) {
    fs::create_dir_all(pack.join("empty_dir")).unwrap();
    fs::create_dir_all(pack.join("sub/deep")).unwrap();
    fs::create_dir_all(pack.join("unicode ✓ folder")).unwrap();
    fs::write(pack.join("sub/deep/file.txt"), b"deep content").unwrap();
    fs::write(pack.join("sub/.hidden"), b"hidden").unwrap();
    fs::write(pack.join("unicode ✓ folder/naïve.txt"), "naïve".as_bytes()).unwrap();
    fs::write(pack.join("line\nbreak.txt"), b"newline name").unwrap();
    fs::write(pack.join(".dotfile"), b"dot").unwrap();
    let invalid = OsString::from_vec(b"bad\xffname.txt".to_vec());
    fs::write(pack.join(&invalid), b"non-utf8").unwrap();
    fs::write(pack.join("file.txt"), b"hello from source").unwrap();
    symlink("file.txt", pack.join("link_file")).unwrap();
    symlink("sub", pack.join("link_dir")).unwrap();
    symlink("nowhere/at/all", pack.join("broken_link")).unwrap();
    symlink(".", pack.join("loop")).unwrap();
}

fn assert_trees_equal(a: &Path, b: &Path) {
    let am = fs::symlink_metadata(a).unwrap();
    let bm = fs::symlink_metadata(b).unwrap();
    assert_eq!(
        am.file_type().is_symlink(),
        bm.file_type().is_symlink(),
        "symlink-ness of {a:?}"
    );
    if am.file_type().is_symlink() {
        assert_eq!(fs::read_link(a).unwrap(), fs::read_link(b).unwrap());
        return;
    }
    assert_eq!(am.file_type().is_dir(), bm.file_type().is_dir());
    if am.file_type().is_dir() {
        let mut an: Vec<OsString> = fs::read_dir(a)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let mut bn: Vec<OsString> = fs::read_dir(b)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        an.sort();
        bn.sort();
        assert_eq!(an, bn, "entries of {a:?} vs {b:?}");
        for name in an {
            assert_trees_equal(&a.join(&name), &b.join(&name));
        }
    } else {
        assert_eq!(
            fs::read(a).unwrap(),
            fs::read(b).unwrap(),
            "contents of {a:?}"
        );
    }
}

fn assert_no_temp_entries(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".tandem-tmp-"),
            "leftover temp entry {name}"
        );
        if entry.file_type().unwrap().is_dir() {
            assert_no_temp_entries(&entry.path());
        }
    }
}

struct Callbacks {
    cancel: AtomicBool,
    conflicts: Vec<ConflictRequest>,
    decision: ConflictDecision,
    progress_events: Vec<Progress>,
    cancel_after_bytes: Option<u64>,
    faults: Option<TestFaults>,
}

impl Callbacks {
    fn new(decision: ConflictDecision) -> Self {
        Callbacks {
            cancel: AtomicBool::new(false),
            conflicts: Vec::new(),
            decision,
            progress_events: Vec::new(),
            cancel_after_bytes: None,
            faults: None,
        }
    }

    fn run<T>(
        &mut self,
        f: impl FnOnce(&mut OpsContext) -> Result<T, OpError>,
    ) -> Result<T, OpError> {
        let Callbacks {
            cancel,
            conflicts,
            decision,
            progress_events,
            cancel_after_bytes,
            faults,
        } = self;
        let mut progress = |p: &Progress| {
            progress_events.push(p.clone());
            if let Some(limit) = *cancel_after_bytes
                && p.bytes_done >= limit
            {
                cancel.store(true, Ordering::Relaxed);
            }
        };
        let mut conflict = |req: &ConflictRequest| {
            conflicts.push(req.clone());
            *decision
        };
        let mut ctx = OpsContext {
            cancel,
            progress: &mut progress,
            conflict: &mut conflict,
            faults: faults.clone(),
        };
        f(&mut ctx)
    }
}

#[test]
fn copy_nested_tree_preserves_structure_and_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("pack");
    let out = tmp.path().join("out");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&out).unwrap();
    build_fixture(&src);

    let mut cb = Callbacks::new(ConflictDecision::Replace);
    let stats = cb.run(|ctx| copy_into_dir(&src, &out, ctx)).unwrap();

    assert_trees_equal(&src, &out.join("pack"));
    assert_eq!(stats.items_skipped, 0);
    assert!(!stats.cross_device);
    assert_eq!(stats.items_copied, 11); // 7 files + 4 symlinks; dirs are not counted as files
    assert_eq!(stats.dirs_created, 5);
    assert!(stats.bytes_copied > 0);
    assert_no_temp_entries(&out);
    // Progress events were emitted and totals were scanned.
    let last = cb.progress_events.last().unwrap();
    assert_eq!(last.items_done, last.items_total);
    assert!(last.bytes_done > 0);
    // Source untouched.
    assert_trees_equal(&src, &out.join("pack"));
}

#[test]
fn reject_copying_or_moving_dir_into_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("pack");
    let out = tmp.path().join("out");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::create_dir_all(&out).unwrap();
    fs::write(src.join("sub/file.txt"), b"x").unwrap();

    for dest in [src.as_path(), src.join("sub").as_path()] {
        let mut cb = Callbacks::new(ConflictDecision::Replace);
        let err = cb.run(|ctx| copy_into_dir(&src, dest, ctx)).unwrap_err();
        assert_eq!(err.kind, OpErrorKind::Invalid, "{err}");
        let mut cb = Callbacks::new(ConflictDecision::Replace);
        let err = cb.run(|ctx| move_into_dir(&src, dest, ctx)).unwrap_err();
        assert_eq!(err.kind, OpErrorKind::Invalid, "{err}");
    }
    // File into its own folder is refused too.
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    let err = cb
        .run(|ctx| copy_into_dir(&src.join("sub/file.txt"), &out, ctx))
        .unwrap();
    assert_eq!(err.items_copied, 1);
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    let err = cb
        .run(|ctx| copy_into_dir(&out.join("file.txt"), &out, ctx))
        .unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Invalid);
}

#[test]
fn conflict_choices_skip_keep_both_replace() {
    let tmp = tempfile::tempdir().unwrap();
    let src_dir = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dest).unwrap();
    fs::write(src_dir.join("asset.bin"), NEW).unwrap();
    fs::write(dest.join("asset.bin"), OLD).unwrap();

    // Skip
    let mut cb = Callbacks::new(ConflictDecision::Skip);
    let stats = cb
        .run(|ctx| copy_into_dir(&src_dir.join("asset.bin"), &dest, ctx))
        .unwrap();
    assert_eq!(stats.items_skipped, 1);
    assert_eq!(cb.conflicts.len(), 1);
    assert_eq!(fs::read(dest.join("asset.bin")).unwrap(), OLD);

    // Keep both
    let mut cb = Callbacks::new(ConflictDecision::KeepBoth);
    let stats = cb
        .run(|ctx| copy_into_dir(&src_dir.join("asset.bin"), &dest, ctx))
        .unwrap();
    assert_eq!(stats.items_copied, 1);
    assert_eq!(fs::read(dest.join("asset.bin")).unwrap(), OLD);
    assert_eq!(fs::read(dest.join("asset (copy).bin")).unwrap(), NEW);
    // Second keep-both increments the number.
    let mut cb = Callbacks::new(ConflictDecision::KeepBoth);
    cb.run(|ctx| copy_into_dir(&src_dir.join("asset.bin"), &dest, ctx))
        .unwrap();
    assert_eq!(fs::read(dest.join("asset (copy 2).bin")).unwrap(), NEW);

    // Replace
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    cb.run(|ctx| copy_into_dir(&src_dir.join("asset.bin"), &dest, ctx))
        .unwrap();
    assert_eq!(fs::read(dest.join("asset.bin")).unwrap(), NEW);
    assert_no_temp_entries(&dest);

    // Conflict callback returning Cancel aborts.
    let mut cb = Callbacks::new(ConflictDecision::Cancel);
    let err = cb
        .run(|ctx| copy_into_dir(&src_dir.join("asset.bin"), &dest, ctx))
        .unwrap_err();
    assert!(err.cancelled);
    assert_eq!(fs::read(dest.join("asset.bin")).unwrap(), NEW);
}

#[test]
fn cancelled_replace_keeps_original_destination_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let src_dir = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dest).unwrap();
    // 1 MiB source guarantees several chunks.
    let big: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    fs::write(src_dir.join("asset.bin"), &big).unwrap();
    fs::write(dest.join("asset.bin"), OLD).unwrap();

    let mut cb = Callbacks::new(ConflictDecision::Replace);
    cb.cancel_after_bytes = Some(1);
    let err = cb
        .run(|ctx| copy_into_dir(&src_dir.join("asset.bin"), &dest, ctx))
        .unwrap_err();
    assert!(err.cancelled, "{err}");
    assert_eq!(err.kind, OpErrorKind::Cancelled);
    assert_eq!(fs::read(dest.join("asset.bin")).unwrap(), OLD);
    assert_no_temp_entries(&dest);
    assert_eq!(
        fs::metadata(src_dir.join("asset.bin")).unwrap().len(),
        big.len() as u64
    );
}

#[test]
fn full_disk_during_replace_keeps_original_and_cleans_staging() {
    let tmp = tempfile::tempdir().unwrap();
    let src_dir = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dest).unwrap();
    let big: Vec<u8> = vec![7u8; 512 * 1024];
    fs::write(src_dir.join("asset.bin"), &big).unwrap();
    fs::write(dest.join("asset.bin"), OLD).unwrap();

    let mut cb = Callbacks::new(ConflictDecision::Replace);
    cb.faults = Some(TestFaults {
        fail_write_after_bytes: Some(1024),
    });
    let err = cb
        .run(|ctx| copy_into_dir(&src_dir.join("asset.bin"), &dest, ctx))
        .unwrap_err();
    assert!(!err.cancelled);
    assert_eq!(err.kind, OpErrorKind::Io, "{err}");
    assert_eq!(fs::read(dest.join("asset.bin")).unwrap(), OLD);
    assert_no_temp_entries(&dest);
    assert_eq!(fs::read(src_dir.join("asset.bin")).unwrap(), big);
}

#[test]
fn failed_copy_of_new_file_leaves_no_partial_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let src_dir = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dest).unwrap();
    fs::write(src_dir.join("new.bin"), vec![1u8; 300 * 1024]).unwrap();

    let mut cb = Callbacks::new(ConflictDecision::Replace);
    cb.faults = Some(TestFaults {
        fail_write_after_bytes: Some(100),
    });
    let err = cb
        .run(|ctx| copy_into_dir(&src_dir.join("new.bin"), &dest, ctx))
        .unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Io);
    assert!(!dest.join("new.bin").exists());
    assert_no_temp_entries(&dest);
}

#[test]
fn move_within_filesystem_is_atomic_and_handles_conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let src_dir = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dest).unwrap();
    fs::write(src_dir.join("move_me.txt"), b"payload").unwrap();

    // Plain move.
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    let stats = cb
        .run(|ctx| move_into_dir(&src_dir.join("move_me.txt"), &dest, ctx))
        .unwrap();
    assert!(stats.source_removed);
    assert!(!src_dir.join("move_me.txt").exists());
    assert_eq!(fs::read(dest.join("move_me.txt")).unwrap(), b"payload");

    // Replace an existing destination.
    fs::write(src_dir.join("move_me.txt"), b"NEWER").unwrap();
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    cb.run(|ctx| move_into_dir(&src_dir.join("move_me.txt"), &dest, ctx))
        .unwrap();
    assert_eq!(fs::read(dest.join("move_me.txt")).unwrap(), b"NEWER");
    assert_no_temp_entries(&dest);

    // Skip keeps the source in place.
    fs::write(src_dir.join("move_me.txt"), b"THIRD").unwrap();
    let mut cb = Callbacks::new(ConflictDecision::Skip);
    let stats = cb
        .run(|ctx| move_into_dir(&src_dir.join("move_me.txt"), &dest, ctx))
        .unwrap();
    assert_eq!(stats.items_skipped, 1);
    assert!(src_dir.join("move_me.txt").exists());
    assert_eq!(fs::read(dest.join("move_me.txt")).unwrap(), b"NEWER");

    // KeepBoth renames the incoming item.
    let mut cb = Callbacks::new(ConflictDecision::KeepBoth);
    cb.run(|ctx| move_into_dir(&src_dir.join("move_me.txt"), &dest, ctx))
        .unwrap();
    assert_eq!(fs::read(dest.join("move_me (copy).txt")).unwrap(), b"THIRD");

    // Moving a folder with nested data.
    fs::create_dir_all(src_dir.join("tree/inner")).unwrap();
    fs::write(src_dir.join("tree/inner/a.txt"), b"a").unwrap();
    symlink("inner/a.txt", src_dir.join("tree/link")).unwrap();
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    cb.run(|ctx| move_into_dir(&src_dir.join("tree"), &dest, ctx))
        .unwrap();
    assert!(!src_dir.join("tree").exists());
    assert_eq!(fs::read(dest.join("tree/inner/a.txt")).unwrap(), b"a");
    assert_eq!(
        fs::read_link(dest.join("tree/link")).unwrap(),
        PathBuf::from("inner/a.txt")
    );
}

fn cross_fs_dirs() -> Option<(tempfile::TempDir, tempfile::TempDir)> {
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() {
        return None;
    }
    let a = tempfile::Builder::new()
        .prefix("tandem-xfs-")
        .tempdir_in(shm)
        .ok()?;
    let b = tempfile::Builder::new()
        .prefix("tandem-xfs-")
        .tempdir()
        .ok()?;
    let da = fs::metadata(a.path()).ok()?.dev();
    let db = fs::metadata(b.path()).ok()?.dev();
    if da == db {
        return None;
    }
    Some((a, b))
}

#[test]
fn cross_filesystem_move_copies_verifies_then_removes_source() {
    let Some((shm, disk)) = cross_fs_dirs() else {
        eprintln!("skipping cross-fs test: /dev/shm unavailable or same device");
        return;
    };
    let src = shm.path().join("pack");
    let dest = disk.path().join("dest");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dest).unwrap();
    build_fixture(&src);

    let mut cb = Callbacks::new(ConflictDecision::Replace);
    let stats = cb.run(|ctx| move_into_dir(&src, &dest, ctx)).unwrap();
    assert!(stats.cross_device);
    assert!(stats.source_removed);
    assert!(!src.exists());
    assert_trees_equal(&dest.join("pack"), &dest.join("pack")); // exists
    // Verify a few specifics.
    assert_eq!(
        fs::read(dest.join("pack/sub/deep/file.txt")).unwrap(),
        b"deep content"
    );
    assert_eq!(
        fs::read_link(dest.join("pack/broken_link")).unwrap(),
        PathBuf::from("nowhere/at/all")
    );
    assert_no_temp_entries(&dest);
}

#[test]
fn cross_filesystem_move_cancel_and_permission_failure_keep_source() {
    let Some((shm, disk)) = cross_fs_dirs() else {
        eprintln!("skipping cross-fs failure test: /dev/shm unavailable or same device");
        return;
    };
    let dest = disk.path().join("dest");
    fs::create_dir_all(&dest).unwrap();

    // Cancelled replacement: source and old destination both intact.
    let big: Vec<u8> = (0..1024 * 1024).map(|i| (i % 241) as u8).collect();
    let src_file = shm.path().join("asset.bin");
    fs::write(&src_file, &big).unwrap();
    fs::write(dest.join("asset.bin"), OLD).unwrap();
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    cb.cancel_after_bytes = Some(1);
    let err = cb
        .run(|ctx| move_into_dir(&src_file, &dest, ctx))
        .unwrap_err();
    assert!(err.cancelled, "{err}");
    assert!(src_file.exists());
    assert_eq!(fs::read(dest.join("asset.bin")).unwrap(), OLD);
    assert_no_temp_entries(&dest);

    // Undersized fault mid-copy: source intact, destination intact.
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    cb.faults = Some(TestFaults {
        fail_write_after_bytes: Some(2048),
    });
    let err = cb
        .run(|ctx| move_into_dir(&src_file, &dest, ctx))
        .unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Io);
    assert!(src_file.exists());
    assert_eq!(fs::read(dest.join("asset.bin")).unwrap(), OLD);
    assert_no_temp_entries(&dest);

    // Permission failure: destination folder is read-only.
    let locked = disk.path().join("locked");
    fs::create_dir_all(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let src_small = shm.path().join("small.txt");
    fs::write(&src_small, b"keep me").unwrap();
    let mut cb = Callbacks::new(ConflictDecision::Replace);
    let err = cb
        .run(|ctx| move_into_dir(&src_small, &locked, ctx))
        .unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Io, "{err}");
    assert!(src_small.exists());
    assert_eq!(fs::read(&src_small).unwrap(), b"keep me");
    assert_no_temp_entries(&locked);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn rename_create_folder_and_name_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    fs::create_dir_all(&dir).unwrap();

    let created = create_folder(&dir, "New Folder").unwrap();
    assert!(created.is_dir());
    let err = create_folder(&dir, "New Folder").unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Exists);
    assert!(create_folder(&dir, "bad/name").is_err());
    assert!(create_folder(&dir, "").is_err());

    let file = dir.join("a.txt");
    fs::write(&file, b"a").unwrap();
    let renamed = rename_path(&file, "b.txt", false).unwrap();
    assert_eq!(renamed, dir.join("b.txt"));
    assert!(!file.exists());

    fs::write(dir.join("taken.txt"), b"taken").unwrap();
    let err = rename_path(&renamed, "taken.txt", false).unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Exists);
    assert!(renamed.exists());
    rename_path(&renamed, "taken.txt", true).unwrap();
    assert_eq!(fs::read(dir.join("taken.txt")).unwrap(), b"a");
    assert_no_temp_entries(&dir);
}

#[test]
fn trash_failure_leaves_item_in_place() {
    // A file inside a read-only folder cannot be moved to Trash; the engine
    // must report the error and leave it untouched (never delete it).
    let tmp = tempfile::tempdir().unwrap();
    let locked = tmp.path().join("locked");
    fs::create_dir_all(&locked).unwrap();
    let victim = locked.join("keep.txt");
    fs::write(&victim, b"precious").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();

    let err = trash_path(&victim).unwrap_err();
    assert!(err.message.contains("left in place"), "{}", err.message);
    assert!(victim.exists());
    assert_eq!(fs::read(&victim).unwrap(), b"precious");

    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn batch_rename_swaps_cycles_and_validates_up_front() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("batch");
    fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"AAA").unwrap();
    fs::write(&b, b"BBB").unwrap();

    // Swap a.txt <-> b.txt through temp names.
    let results = batch_rename(&[
        (a.clone(), "b.txt".to_string()),
        (b.clone(), "a.txt".to_string()),
    ])
    .unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(fs::read(&a).unwrap(), b"BBB");
    assert_eq!(fs::read(&b).unwrap(), b"AAA");
    assert_no_temp_entries(&dir);

    // Collision with an unrelated existing file is rejected before any rename.
    let c = dir.join("c.txt");
    fs::write(&c, b"CCC").unwrap();
    fs::write(dir.join("taken.txt"), b"TAKEN").unwrap();
    let err = batch_rename(&[(c.clone(), "taken.txt".to_string())]).unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Exists, "{err}");
    assert!(c.exists());
    assert_eq!(fs::read(dir.join("taken.txt")).unwrap(), b"TAKEN");

    // Duplicate targets are rejected up front.
    let d = dir.join("d.txt");
    fs::write(&d, b"DDD").unwrap();
    let err = batch_rename(&[
        (c.clone(), "same.txt".to_string()),
        (d.clone(), "same.txt".to_string()),
    ])
    .unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Invalid, "{err}");
    assert!(c.exists() && d.exists());
    assert!(!dir.join("same.txt").exists());

    // Invalid names and unchanged entries.
    let err = batch_rename(&[(c.clone(), "bad/name".to_string())]).unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Invalid);
    assert!(c.exists());
    assert!(
        batch_rename(&[(c.clone(), "c.txt".to_string())])
            .unwrap()
            .is_empty()
    );
    assert_eq!(fs::read(&c).unwrap(), b"CCC");
    assert_no_temp_entries(&dir);
}

#[test]
fn restores_a_trashed_entry_from_trashinfo() {
    let tmp = tempfile::tempdir().unwrap();
    let trash = tmp.path().join("Trash");
    fs::create_dir_all(trash.join("files")).unwrap();
    fs::create_dir_all(trash.join("info")).unwrap();
    let original = tmp.path().join("work").join("my file.txt");
    fs::create_dir_all(original.parent().unwrap()).unwrap();

    // Simulate what GIO wrote for an entry named "my file.txt" that got the
    // collision-free trash name "my file.2.txt".
    let payload = trash.join("files/my file.2.txt");
    fs::write(&payload, b"payload").unwrap();
    let encoded = original
        .to_string_lossy()
        .replace('%', "%25")
        .replace(' ', "%20");
    fs::write(
        trash.join("info/my file.2.txt.trashinfo"),
        format!("[Trash Info]\nPath={encoded}\nDeletionDate=2026-12-21T08:00:00\n"),
    )
    .unwrap();

    let restored = restore_from_trash_at(&original, &trash).unwrap();
    assert_eq!(restored, original);
    assert_eq!(fs::read(&original).unwrap(), b"payload");
    assert!(!payload.exists());
    assert!(!trash.join("info/my file.2.txt.trashinfo").exists());

    // Missing entry → clear error; existing target → Exists.
    let err = restore_from_trash_at(&tmp.path().join("nope.txt"), &trash).unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Invalid);
    fs::write(&payload, b"second").unwrap();
    fs::write(
        trash.join("info/my file.2.txt.trashinfo"),
        format!("[Trash Info]\nPath={encoded}\nDeletionDate=2026-12-21T09:00:00\n"),
    )
    .unwrap();
    let err = restore_from_trash_at(&original, &trash).unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Exists);
    assert!(payload.exists());
}

#[test]
fn empties_a_freedesktop_trash_without_following_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let trash = tmp.path().join("Trash");
    fs::create_dir_all(trash.join("files")).unwrap();
    fs::create_dir_all(trash.join("info")).unwrap();
    let outside = tmp.path().join("outside.txt");
    fs::write(&outside, b"keep me").unwrap();

    fs::write(trash.join("files/a.txt"), b"a").unwrap();
    fs::create_dir_all(trash.join("files/folder/sub")).unwrap();
    fs::write(trash.join("files/folder/sub/b.txt"), b"b").unwrap();
    std::os::unix::fs::symlink(&outside, trash.join("files/link")).unwrap();
    fs::write(trash.join("info/a.txt.trashinfo"), b"x").unwrap();
    fs::write(trash.join("info/folder.trashinfo"), b"x").unwrap();
    // A non-trashinfo file in info/ is left alone.
    fs::write(trash.join("info/notes.txt"), b"keep").unwrap();

    let removed = empty_trash_at(&trash).unwrap();
    assert_eq!(removed, 3);
    assert!(trash.join("files").is_dir());
    assert_eq!(
        fs::read_dir(trash.join("files")).unwrap().count(),
        0,
        "files/ should be empty"
    );
    assert!(!trash.join("info/a.txt.trashinfo").exists());
    assert!(!trash.join("info/folder.trashinfo").exists());
    assert_eq!(fs::read(trash.join("info/notes.txt")).unwrap(), b"keep");
    assert_eq!(fs::read(&outside).unwrap(), b"keep me");

    // Emptying again is a no-op, and a missing Trash layout yields 0.
    assert_eq!(empty_trash_at(&trash).unwrap(), 0);
    assert_eq!(empty_trash_at(&tmp.path().join("no-trash")).unwrap(), 0);
}

#[test]
fn create_file_is_exclusive_and_validates_names() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = create_file(dir, "new file.txt").unwrap();
    assert_eq!(path, dir.join("new file.txt"));
    assert!(path.is_file());
    assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    assert_eq!(fs::read(&path).unwrap(), b"");

    // Never overwrites an existing file or directory.
    let err = create_file(dir, "new file.txt").unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Exists);
    fs::create_dir(dir.join("sub")).unwrap();
    let err = create_file(dir, "sub").unwrap_err();
    assert_eq!(err.kind, OpErrorKind::Exists);

    // Same name validation as folders.
    assert_eq!(
        create_file(dir, "a/b").unwrap_err().kind,
        OpErrorKind::Invalid
    );
    assert_eq!(create_file(dir, "").unwrap_err().kind, OpErrorKind::Invalid);
    assert_eq!(
        create_file(dir, "..").unwrap_err().kind,
        OpErrorKind::Invalid
    );
}
