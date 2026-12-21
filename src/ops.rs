//! File operations engine: recursive copy, move, rename, new folder and Trash.
//!
//! This module has no GTK dependency and is covered by tests in `tests/ops.rs`.
//!
//! Integrity rules implemented here:
//! - copying or moving a directory into itself or a descendant is rejected;
//! - symlinks are preserved as symlinks (never followed, so cycles cannot loop);
//! - nothing is overwritten silently — the caller resolves conflicts explicitly;
//! - every copy is staged as a hidden temp entry in the destination directory and
//!   renamed into place only after it is complete, so a cancelled or failed
//!   replacement leaves the original destination intact;
//! - cross-filesystem moves copy, verify, and only then remove the source.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};

use gio::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictDecision {
    Replace,
    Skip,
    KeepBoth,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct ConflictRequest {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub items_done: u64,
    pub items_total: u64,
    pub current: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferStats {
    pub items_copied: u64,
    pub items_skipped: u64,
    pub items_unsupported: u64,
    pub dirs_created: u64,
    pub bytes_copied: u64,
    pub cross_device: bool,
    pub source_removed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpErrorKind {
    Invalid,
    Cancelled,
    Io,
    Exists,
    Partial,
}

#[derive(Debug, Clone)]
pub struct OpError {
    pub kind: OpErrorKind,
    pub message: String,
    pub path: Option<PathBuf>,
    pub cancelled: bool,
    pub stats: TransferStats,
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OpError {}

impl OpError {
    fn invalid(message: impl Into<String>) -> Self {
        OpError {
            kind: OpErrorKind::Invalid,
            message: message.into(),
            path: None,
            cancelled: false,
            stats: TransferStats::default(),
        }
    }

    fn cancelled(stats: TransferStats) -> Self {
        OpError {
            kind: OpErrorKind::Cancelled,
            message: "Cancelled".to_string(),
            path: None,
            cancelled: true,
            stats,
        }
    }

    fn io_at(path: &Path, err: &io::Error) -> Self {
        OpError {
            kind: OpErrorKind::Io,
            message: format!("“{}”: {}", display_name(path), err),
            path: Some(path.to_path_buf()),
            cancelled: false,
            stats: TransferStats::default(),
        }
    }

    fn exists(path: &Path) -> Self {
        OpError {
            kind: OpErrorKind::Exists,
            message: format!("“{}” already exists", display_name(path)),
            path: Some(path.to_path_buf()),
            cancelled: false,
            stats: TransferStats::default(),
        }
    }

    fn with_stats(mut self, stats: &TransferStats) -> Self {
        self.stats = stats.clone();
        self
    }
}

/// Test-only fault injection hook; production code always passes `None`.
#[derive(Debug, Clone, Default)]
pub struct TestFaults {
    /// Fail the next write once more than this many bytes have been written.
    pub fail_write_after_bytes: Option<u64>,
}

/// Callbacks supplied by the UI layer (or tests).
pub struct OpsContext<'a> {
    pub cancel: &'a AtomicBool,
    pub progress: &'a mut dyn FnMut(&Progress),
    pub conflict: &'a mut dyn FnMut(&ConflictRequest) -> ConflictDecision,
    pub faults: Option<TestFaults>,
}

/// Human display name for a path (lossy for non-UTF-8 names).
pub fn display_name(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.display().to_string(),
    }
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_temp_path(parent: &Path) -> PathBuf {
    loop {
        let n = TEMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let candidate = parent.join(format!(".tandem-tmp-{}-{}", std::process::id(), n));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
}

fn unique_copy_path(dest_dir: &Path, name: &OsStr) -> PathBuf {
    let p = Path::new(name);
    let stem = p
        .file_stem()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| name.to_os_string());
    let ext = p.extension().map(|s| s.to_os_string());
    let mut n: u64 = 1;
    loop {
        let suffix = if n == 1 {
            " (copy)".to_string()
        } else {
            format!(" (copy {n})")
        };
        let mut candidate = OsString::new();
        candidate.push(&stem);
        candidate.push(&suffix);
        if let Some(ext) = &ext {
            candidate.push(".");
            candidate.push(ext);
        }
        let path = dest_dir.join(candidate);
        if fs::symlink_metadata(&path).is_err() {
            return path;
        }
        n += 1;
    }
}

fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

struct Xfer<'a, 'b> {
    ctx: &'b mut OpsContext<'a>,
    stats: TransferStats,
    bytes_total: u64,
    items_total: u64,
    bytes_done: u64,
    items_done: u64,
    current: String,
    fault_written: u64,
}

impl<'a, 'b> Xfer<'a, 'b> {
    fn new(ctx: &'b mut OpsContext<'a>) -> Self {
        Xfer {
            ctx,
            stats: TransferStats::default(),
            bytes_total: 0,
            items_total: 0,
            bytes_done: 0,
            items_done: 0,
            current: String::new(),
            fault_written: 0,
        }
    }

    /// Report progress. The engine emits on every chunk and file; the UI layer
    /// is responsible for throttling repaints.
    fn emit(&mut self, _force: bool) {
        let progress = Progress {
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
            items_done: self.items_done,
            items_total: self.items_total,
            current: self.current.clone(),
        };
        (self.ctx.progress)(&progress);
    }

    fn check_cancel(&self) -> Result<(), OpError> {
        if self.ctx.cancel.load(AtomicOrdering::Relaxed) {
            Err(OpError::cancelled(self.stats.clone()))
        } else {
            Ok(())
        }
    }

    /// Pre-scan to compute totals. Symlinks are counted as items, never followed.
    fn scan(&mut self, path: &Path) -> Result<(), OpError> {
        let meta = fs::symlink_metadata(path).map_err(|e| OpError::io_at(path, &e))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            self.items_total += 1;
        } else if ft.is_dir() {
            self.items_total += 1;
            let rd = fs::read_dir(path).map_err(|e| OpError::io_at(path, &e))?;
            for entry in rd {
                let entry = entry.map_err(|e| OpError::io_at(path, &e))?;
                self.scan(&entry.path())?;
            }
        } else if ft.is_file() {
            self.items_total += 1;
            self.bytes_total += meta.len();
        }
        Ok(())
    }

    /// Recursively copy `src` to the fresh path `dst` (which must not exist).
    fn copy_to_staging(&mut self, src: &Path, dst: &Path) -> Result<(), OpError> {
        self.check_cancel()?;
        let meta = fs::symlink_metadata(src).map_err(|e| OpError::io_at(src, &e))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            let target = fs::read_link(src).map_err(|e| OpError::io_at(src, &e))?;
            symlink(&target, dst).map_err(|e| OpError::io_at(dst, &e))?;
            self.stats.items_copied += 1;
            self.items_done += 1;
            self.current = display_name(src);
            self.emit(false);
            return Ok(());
        }
        if ft.is_dir() {
            fs::create_dir(dst).map_err(|e| OpError::io_at(dst, &e))?;
            let rd = fs::read_dir(src).map_err(|e| OpError::io_at(src, &e))?;
            for entry in rd {
                let entry = entry.map_err(|e| OpError::io_at(src, &e))?;
                self.copy_to_staging(&entry.path(), &dst.join(entry.file_name()))?;
            }
            self.items_done += 1;
            self.stats.dirs_created += 1;
            self.current = display_name(src);
            self.emit(false);
            return Ok(());
        }
        if ft.is_file() {
            let mut input = File::open(src).map_err(|e| OpError::io_at(src, &e))?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dst)
                .map_err(|e| OpError::io_at(dst, &e))?;
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                self.check_cancel()?;
                let n = input.read(&mut buf).map_err(|e| OpError::io_at(src, &e))?;
                if n == 0 {
                    break;
                }
                if let Some(fault_limit) = self
                    .ctx
                    .faults
                    .as_ref()
                    .and_then(|f| f.fail_write_after_bytes)
                    && self.fault_written + n as u64 > fault_limit
                {
                    return Err(OpError {
                        kind: OpErrorKind::Io,
                        message: format!(
                            "Simulated write failure (full disk) while writing “{}”",
                            display_name(src)
                        ),
                        path: Some(dst.to_path_buf()),
                        cancelled: false,
                        stats: self.stats.clone(),
                    });
                }
                output
                    .write_all(&buf[..n])
                    .map_err(|e| OpError::io_at(dst, &e))?;
                self.fault_written += n as u64;
                self.bytes_done += n as u64;
                self.current = display_name(src);
                self.emit(false);
            }
            output.sync_all().map_err(|e| OpError::io_at(dst, &e))?;
            drop(output);
            fs::set_permissions(dst, meta.permissions()).map_err(|e| OpError::io_at(dst, &e))?;
            self.stats.bytes_copied += meta.len();
            self.stats.items_copied += 1;
            self.items_done += 1;
            self.current = display_name(src);
            self.emit(false);
            return Ok(());
        }
        // FIFOs, sockets, devices: copied only as a skipped item.
        self.stats.items_unsupported += 1;
        self.items_done += 1;
        self.emit(false);
        Ok(())
    }

    /// Stage into a temp sibling, then commit (swapping out an existing target
    /// when `replace` is true). The original destination is untouched until the
    /// new copy is complete.
    fn copy_entry(&mut self, src: &Path, dest_final: &Path, replace: bool) -> Result<(), OpError> {
        let parent = dest_final
            .parent()
            .ok_or_else(|| OpError::invalid("Invalid destination"))?;
        let staging = unique_temp_path(parent);
        if let Err(err) = self.copy_to_staging(src, &staging) {
            let _ = remove_any(&staging);
            return Err(err);
        }
        let exists = fs::symlink_metadata(dest_final).is_ok();
        if replace && exists {
            let backup = unique_temp_path(parent);
            if let Err(err) = fs::rename(dest_final, &backup) {
                let _ = remove_any(&staging);
                return Err(OpError::io_at(dest_final, &err).with_stats(&self.stats));
            }
            if let Err(err) = fs::rename(&staging, dest_final) {
                let _ = fs::rename(&backup, dest_final);
                let _ = remove_any(&staging);
                return Err(OpError::io_at(dest_final, &err).with_stats(&self.stats));
            }
            if let Err(err) = remove_any(&backup) {
                return Err(OpError {
                    kind: OpErrorKind::Partial,
                    message: format!(
                        "Replaced “{}”, but could not remove the old copy: {}",
                        display_name(dest_final),
                        err
                    ),
                    path: Some(backup),
                    cancelled: false,
                    stats: self.stats.clone(),
                });
            }
        } else {
            if fs::symlink_metadata(dest_final).is_ok() {
                let _ = remove_any(&staging);
                return Err(OpError::exists(dest_final).with_stats(&self.stats));
            }
            if let Err(err) = fs::rename(&staging, dest_final) {
                let _ = remove_any(&staging);
                return Err(OpError::io_at(dest_final, &err).with_stats(&self.stats));
            }
        }
        Ok(())
    }
}

/// Shared validation for copy/move; returns the source name and metadata.
fn validate_transfer(src: &Path, dest_dir: &Path) -> Result<(OsString, Metadata), OpError> {
    let src_meta = fs::symlink_metadata(src).map_err(|e| OpError::io_at(src, &e))?;
    let name = src
        .file_name()
        .ok_or_else(|| OpError::invalid("Cannot copy or move the filesystem root"))?
        .to_os_string();
    let dest_meta = fs::metadata(dest_dir).map_err(|e| OpError::io_at(dest_dir, &e))?;
    if !dest_meta.is_dir() {
        return Err(OpError::invalid(format!(
            "“{}” is not a folder",
            dest_dir.display()
        )));
    }
    let src_parent = src
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let src_parent_c = fs::canonicalize(src_parent).map_err(|e| OpError::io_at(src, &e))?;
    let dest_c = fs::canonicalize(dest_dir).map_err(|e| OpError::io_at(dest_dir, &e))?;
    if src_parent_c == dest_c {
        return Err(OpError::invalid(format!(
            "“{}” is already in this folder",
            name.to_string_lossy()
        )));
    }
    if src_meta.file_type().is_dir() {
        let src_c = fs::canonicalize(src).map_err(|e| OpError::io_at(src, &e))?;
        if dest_c == src_c || dest_c.starts_with(&src_c) {
            return Err(OpError::invalid(format!(
                "Cannot copy or move “{}” into itself or its subfolder",
                name.to_string_lossy()
            )));
        }
    }
    Ok((name, src_meta))
}

fn resolve_conflict(
    ctx: &mut OpsContext,
    src: &Path,
    dest: &Path,
    is_dir: bool,
    dest_dir: &Path,
    name: &OsStr,
) -> Result<Option<PathBuf>, OpError> {
    let request = ConflictRequest {
        source: src.to_path_buf(),
        destination: dest.to_path_buf(),
        is_dir,
    };
    let decision = (ctx.conflict)(&request);
    match decision {
        ConflictDecision::Cancel => Err(OpError::cancelled(TransferStats::default())),
        ConflictDecision::Skip => Ok(None),
        ConflictDecision::KeepBoth => Ok(Some(unique_copy_path(dest_dir, name))),
        ConflictDecision::Replace => Ok(Some(dest.to_path_buf())),
    }
}

/// Copy `src` (file, directory or symlink) into `dest_dir`, keeping its name.
/// Conflicts are resolved through `ctx.conflict`; Skip returns stats with
/// `items_skipped == 1`.
pub fn copy_into_dir(
    src: &Path,
    dest_dir: &Path,
    ctx: &mut OpsContext,
) -> Result<TransferStats, OpError> {
    let (name, src_meta) = validate_transfer(src, dest_dir)?;
    let is_dir = src_meta.file_type().is_dir();
    let mut dest = dest_dir.join(&name);
    let mut replace = false;
    if fs::symlink_metadata(&dest).is_ok() {
        match resolve_conflict(ctx, src, &dest, is_dir, dest_dir, &name)? {
            None => {
                return Ok(TransferStats {
                    items_skipped: 1,
                    ..TransferStats::default()
                });
            }
            Some(choice) => {
                replace = choice == dest;
                dest = choice;
            }
        }
    }
    let mut xfer = Xfer::new(ctx);
    xfer.scan(src)?;
    xfer.current = display_name(src);
    xfer.emit(true);
    if let Err(err) = xfer.copy_entry(src, &dest, replace) {
        return Err(err.with_stats(&xfer.stats));
    }
    xfer.emit(true);
    Ok(xfer.stats)
}

fn rename_replacing(src: &Path, dest: &Path) -> io::Result<()> {
    let Some(parent) = dest.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid destination",
        ));
    };
    let backup = unique_temp_path(parent);
    fs::rename(dest, &backup)?;
    match fs::rename(src, dest) {
        Ok(()) => {
            let _ = remove_any(&backup);
            Ok(())
        }
        Err(err) => {
            let _ = fs::rename(&backup, dest);
            Err(err)
        }
    }
}

fn verify_copy(src: &Path, dest: &Path) -> bool {
    let (Ok(src_meta), Ok(dest_meta)) = (fs::symlink_metadata(src), fs::symlink_metadata(dest))
    else {
        return false;
    };
    let (sf, df) = (src_meta.file_type(), dest_meta.file_type());
    if sf.is_symlink() || df.is_symlink() {
        return sf.is_symlink()
            && df.is_symlink()
            && fs::read_link(src).ok() == fs::read_link(dest).ok();
    }
    if sf.is_dir() != df.is_dir() {
        return false;
    }
    if sf.is_dir() {
        let (Ok(sr), Ok(dr)) = (fs::read_dir(src), fs::read_dir(dest)) else {
            return false;
        };
        let mut s_names: Vec<OsString> = sr.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
        let mut d_names: Vec<OsString> = dr.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
        s_names.sort();
        d_names.sort();
        if s_names != d_names {
            return false;
        }
        return s_names
            .iter()
            .all(|name| verify_copy(&src.join(name), &dest.join(name)));
    }
    if sf.is_file() && df.is_file() {
        return src_meta.len() == dest_meta.len();
    }
    // Unsupported special files are skipped during copy and fail verification.
    false
}

/// Move `src` into `dest_dir`. Same-filesystem moves use an atomic rename
/// (staged swap on replace); cross-filesystem moves copy, verify, and only
/// then remove the source.
pub fn move_into_dir(
    src: &Path,
    dest_dir: &Path,
    ctx: &mut OpsContext,
) -> Result<TransferStats, OpError> {
    let (name, src_meta) = validate_transfer(src, dest_dir)?;
    let is_dir = src_meta.file_type().is_dir();
    let mut dest = dest_dir.join(&name);
    let exists = fs::symlink_metadata(&dest).is_ok();
    let mut replace = false;
    if exists {
        match resolve_conflict(ctx, src, &dest, is_dir, dest_dir, &name)? {
            None => {
                return Ok(TransferStats {
                    items_skipped: 1,
                    ..TransferStats::default()
                });
            }
            Some(choice) => {
                replace = choice == dest;
                dest = choice;
            }
        }
    }
    let dest_meta = fs::metadata(dest_dir).map_err(|e| OpError::io_at(dest_dir, &e))?;
    let cross_device = src_meta.dev() != dest_meta.dev();
    if !cross_device {
        let result = if replace && exists {
            rename_replacing(src, &dest)
        } else {
            fs::rename(src, &dest)
        };
        match result {
            Ok(()) => {
                let stats = TransferStats {
                    items_copied: 1,
                    bytes_copied: if src_meta.is_file() {
                        src_meta.len()
                    } else {
                        0
                    },
                    source_removed: true,
                    ..TransferStats::default()
                };
                (ctx.progress)(&Progress {
                    bytes_done: stats.bytes_copied,
                    bytes_total: stats.bytes_copied,
                    items_done: 1,
                    items_total: 1,
                    current: display_name(src),
                });
                return Ok(stats);
            }
            Err(err) if err.raw_os_error() == Some(18) => {
                // EXDEV: fall through to the copy + verify + remove path.
            }
            Err(err) => return Err(OpError::io_at(&dest, &err)),
        }
    }
    let mut xfer = Xfer::new(ctx);
    xfer.stats.cross_device = true;
    xfer.scan(src)?;
    xfer.current = display_name(src);
    xfer.emit(true);
    if let Err(err) = xfer.copy_entry(src, &dest, replace) {
        return Err(err.with_stats(&xfer.stats));
    }
    xfer.current = format!("Verifying “{}”", display_name(src));
    xfer.emit(true);
    if !verify_copy(src, &dest) {
        return Err(OpError {
            kind: OpErrorKind::Partial,
            message: format!(
                "Verification of “{}” failed; the source was left in place",
                dest.display()
            ),
            path: Some(dest.clone()),
            cancelled: false,
            stats: xfer.stats.clone(),
        });
    }
    xfer.current = "Removing source…".to_string();
    xfer.emit(true);
    match remove_any(src) {
        Ok(()) => {
            xfer.stats.source_removed = true;
            xfer.stats.items_copied = xfer.stats.items_copied.max(xfer.items_total);
            xfer.emit(true);
            Ok(xfer.stats)
        }
        Err(err) => Err(OpError {
            kind: OpErrorKind::Partial,
            message: format!(
                "Copied “{}” to “{}”, but could not remove the source: {}",
                name.to_string_lossy(),
                dest_dir.display(),
                err
            ),
            path: Some(src.to_path_buf()),
            cancelled: false,
            stats: xfer.stats.clone(),
        }),
    }
}

/// Create a new empty file named `name` in `dir`. Never overwrites an existing entry.
pub fn create_file(dir: &Path, name: &str) -> Result<PathBuf, OpError> {
    validate_name(name)?;
    let path = dir.join(name);
    if fs::symlink_metadata(&path).is_ok() {
        return Err(OpError::exists(&path));
    }
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|err| OpError::io_at(&path, &err))?;
    file.sync_all().map_err(|err| OpError::io_at(&path, &err))?;
    Ok(path)
}

pub fn validate_name(name: &str) -> Result<(), OpError> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(OpError::invalid("Enter a name"));
    }
    if name.contains('/') {
        return Err(OpError::invalid("Names cannot contain “/”"));
    }
    if name.contains('\0') {
        return Err(OpError::invalid("Names cannot contain null bytes"));
    }
    if name.len() > 255 {
        return Err(OpError::invalid("The name is too long"));
    }
    Ok(())
}

/// Rename several entries in place using two phases (all sources move to
/// hidden temp names first, then to their final names) so swaps and cycles
/// work. Names and collisions are validated before anything is touched; on a
/// failure the already-staged entries are restored.
pub fn batch_rename(plan: &[(PathBuf, String)]) -> Result<Vec<PathBuf>, OpError> {
    if plan.is_empty() {
        return Ok(Vec::new());
    }
    let mut sources: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut seen: std::collections::HashSet<(PathBuf, String)> = std::collections::HashSet::new();
    for (src, name) in plan {
        validate_name(name)?;
        let Some(parent) = src.parent() else {
            return Err(OpError::invalid("Invalid path"));
        };
        if src.file_name() == Some(OsStr::new(name)) {
            continue;
        }
        if !seen.insert((parent.to_path_buf(), name.clone())) {
            return Err(OpError::invalid(format!(
                "Several files would be named “{name}”"
            )));
        }
        sources.insert(src.clone());
    }
    for (src, name) in plan {
        if src.file_name() == Some(OsStr::new(name)) {
            continue;
        }
        let Some(parent) = src.parent() else {
            return Err(OpError::invalid("Invalid path"));
        };
        let dest = parent.join(name);
        if fs::symlink_metadata(&dest).is_ok() && !sources.contains(&dest) {
            return Err(OpError::exists(&dest));
        }
    }

    let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
    let mut counter: u64 = 0;
    for (src, name) in plan {
        if src.file_name() == Some(OsStr::new(name)) {
            continue;
        }
        let Some(parent) = src.parent() else {
            return Err(OpError::invalid("Invalid path"));
        };
        let dest = parent.join(name);
        let tmp = loop {
            counter += 1;
            let candidate = parent.join(format!(".tandem-rename-{}-{counter}", std::process::id()));
            if fs::symlink_metadata(&candidate).is_err() {
                break candidate;
            }
        };
        if let Err(err) = fs::rename(src, &tmp) {
            for (old_src, old_tmp, _) in staged.iter().rev() {
                let _ = fs::rename(old_tmp, old_src);
            }
            return Err(OpError::io_at(src, &err));
        }
        staged.push((src.clone(), tmp, dest));
    }

    let mut results: Vec<PathBuf> = Vec::with_capacity(staged.len());
    for idx in 0..staged.len() {
        let (src, tmp, dest) = &staged[idx];
        match fs::rename(tmp, dest) {
            Ok(()) => results.push(dest.clone()),
            Err(err) => {
                for (s, t, d) in staged[..idx].iter().rev() {
                    let _ = fs::rename(d, t);
                    let _ = fs::rename(t, s);
                }
                let _ = fs::rename(tmp, src);
                for (s, t, _) in staged[idx + 1..].iter().rev() {
                    let _ = fs::rename(t, s);
                }
                return Err(OpError::io_at(dest, &err));
            }
        }
    }
    Ok(results)
}

/// Rename `src` to `new_name` within its own folder.
/// With `replace == false` an existing target is reported as `Exists`.
pub fn rename_path(src: &Path, new_name: &str, replace: bool) -> Result<PathBuf, OpError> {
    validate_name(new_name)?;
    let Some(parent) = src.parent() else {
        return Err(OpError::invalid("Invalid path"));
    };
    let target = parent.join(new_name);
    if let Some(existing) = src.file_name()
        && existing == OsStr::new(new_name)
    {
        return Ok(target);
    }
    if fs::symlink_metadata(&target).is_ok() {
        if !replace {
            return Err(OpError::exists(&target));
        }
        rename_replacing(src, &target).map_err(|e| OpError::io_at(&target, &e))?;
    } else {
        fs::rename(src, &target).map_err(|e| OpError::io_at(&target, &e))?;
    }
    Ok(target)
}

/// Create a new folder named `name` inside `dir`.
pub fn create_folder(dir: &Path, name: &str) -> Result<PathBuf, OpError> {
    validate_name(name)?;
    let path = dir.join(name);
    if fs::symlink_metadata(&path).is_ok() {
        return Err(OpError {
            kind: OpErrorKind::Exists,
            message: format!("A file or folder named “{name}” already exists"),
            path: Some(path),
            cancelled: false,
            stats: TransferStats::default(),
        });
    }
    fs::create_dir(&path).map_err(|e| OpError::io_at(&path, &e))?;
    Ok(path)
}

/// Base directory of the freedesktop Trash (`$XDG_DATA_HOME/Trash` or
/// `~/.local/share/Trash`).
pub fn trash_base_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("Trash");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    home.join(".local/share/Trash")
}

/// Restore the most recently trashed entry whose original path is `original`.
pub fn restore_from_trash(original: &Path) -> Result<PathBuf, OpError> {
    restore_from_trash_at(original, &trash_base_dir())
}

/// Restore an entry from a specific Trash directory layout (`info/` and
/// `files/`), matching `Path=` in the `.trashinfo` files.
pub fn restore_from_trash_at(original: &Path, trash_base: &Path) -> Result<PathBuf, OpError> {
    let info_dir = trash_base.join("info");
    let files_dir = trash_base.join("files");
    let target = original.to_string_lossy().into_owned();
    let mut candidates: Vec<(String, String)> = Vec::new();
    if let Ok(read) = fs::read_dir(&info_dir) {
        for entry in read.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.extension().and_then(OsStr::to_str) != Some("trashinfo") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let mut orig = None;
            let mut deleted = String::new();
            for line in text.lines() {
                if let Some(value) = line.strip_prefix("Path=") {
                    orig = Some(crate::archive::percent_decode(value.trim()));
                } else if let Some(value) = line.strip_prefix("DeletionDate=") {
                    deleted = value.trim().to_string();
                }
            }
            if orig.as_deref() == Some(target.as_str())
                && let Some(stem) = path.file_stem().and_then(OsStr::to_str)
            {
                candidates.push((deleted, stem.to_string()));
            }
        }
    }
    // Latest deletion first.
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let Some((_, stem)) = candidates.into_iter().next() else {
        return Err(OpError::invalid(format!(
            "No Trash entry was found for “{}”",
            original.display()
        )));
    };
    if fs::symlink_metadata(original).is_ok() {
        return Err(OpError::exists(original));
    }
    if let Some(parent) = original.parent() {
        fs::create_dir_all(parent).map_err(|err| OpError::io_at(parent, &err))?;
    }
    let trashed = files_dir.join(&stem);
    if fs::symlink_metadata(&trashed).is_err() {
        return Err(OpError::io_at(
            &trashed,
            &io::Error::new(io::ErrorKind::NotFound, "Trashed payload is missing"),
        ));
    }
    fs::rename(&trashed, original).map_err(|err| OpError::io_at(original, &err))?;
    let _ = fs::remove_file(info_dir.join(format!("{stem}.trashinfo")));
    Ok(original.to_path_buf())
}

/// Permanently delete every entry in one freedesktop Trash layout (`files/` and
/// `info/`). Symlinks inside `files/` are removed as symlinks, never followed.
/// Returns the number of top-level trashed entries removed.
pub fn empty_trash_at(trash_base: &Path) -> Result<u64, OpError> {
    let files_dir = trash_base.join("files");
    let info_dir = trash_base.join("info");
    let mut removed: u64 = 0;
    let mut errors: Vec<String> = Vec::new();
    if let Ok(read) = fs::read_dir(&files_dir) {
        for entry in read.filter_map(|entry| entry.ok()) {
            let path = entry.path();
            let result = match fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_dir() => fs::remove_dir_all(&path),
                Ok(_) => fs::remove_file(&path),
                Err(err) => Err(err),
            };
            match result {
                Ok(()) => removed += 1,
                Err(err) => errors.push(format!("{}: {err}", path.display())),
            }
        }
    }
    if let Ok(read) = fs::read_dir(&info_dir) {
        for entry in read.filter_map(|entry| entry.ok()) {
            let path = entry.path();
            if path.extension().and_then(OsStr::to_str) == Some("trashinfo")
                && let Err(err) = fs::remove_file(&path)
            {
                errors.push(format!("{}: {err}", path.display()));
            }
        }
    }
    if errors.is_empty() {
        Ok(removed)
    } else {
        Err(OpError {
            kind: OpErrorKind::Io,
            message: errors.join("\n"),
            path: None,
            cancelled: false,
            stats: TransferStats {
                items_copied: removed,
                ..TransferStats::default()
            },
        })
    }
}

fn current_uid() -> Option<u32> {
    fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| {
            line.strip_prefix("Uid:")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|value| value.parse::<u32>().ok())
        })
}

/// All Trash directories Tandem should empty: the user's home Trash plus
/// `.Trash-<uid>` directories on other mounted local filesystems.
fn trash_bases() -> Vec<PathBuf> {
    let mut bases = vec![trash_base_dir()];
    if let Some(uid) = current_uid() {
        let monitor = gio::VolumeMonitor::get();
        for mount in monitor.mounts() {
            let root = mount.root();
            let scheme = root.uri_scheme().map(|s| s.to_string()).unwrap_or_default();
            if scheme != "file" {
                continue;
            }
            let Some(path) = root.path() else {
                continue;
            };
            if path == Path::new("/") {
                continue;
            }
            let candidate = path.join(format!(".Trash-{uid}"));
            if candidate.is_dir() && !bases.iter().any(|base| base == &candidate) {
                bases.push(candidate);
            }
        }
    }
    bases
}

/// Permanently empty the Trash (home Trash and per-mount `.Trash-<uid>` dirs).
pub fn empty_trash() -> Result<u64, OpError> {
    let mut total: u64 = 0;
    let mut errors: Vec<String> = Vec::new();
    for base in trash_bases() {
        match empty_trash_at(&base) {
            Ok(count) => total += count,
            Err(err) => {
                if err.stats.items_copied > 0 {
                    total += err.stats.items_copied;
                }
                errors.push(format!("{}: {}", base.display(), err.message));
            }
        }
    }
    if errors.is_empty() {
        Ok(total)
    } else {
        Err(OpError {
            kind: OpErrorKind::Io,
            message: errors.join("\n"),
            path: None,
            cancelled: false,
            stats: TransferStats {
                items_copied: total,
                ..TransferStats::default()
            },
        })
    }
}

/// Move a local path to the Trash through GIO. If the Trash is unsupported the
/// item is left in place and the error explains why — never a permanent delete.
pub fn trash_path(path: &Path) -> Result<(), OpError> {
    let file = gio::File::for_path(path);
    match file.trash(None::<&gio::Cancellable>) {
        Ok(()) => Ok(()),
        Err(err) => Err(OpError {
            kind: OpErrorKind::Io,
            message: format!(
                "Couldn't move “{}” to Trash: {}. The item was left in place.",
                display_name(path),
                err.message()
            ),
            path: Some(path.to_path_buf()),
            cancelled: false,
            stats: TransferStats::default(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_name_generation() {
        let dir = std::env::temp_dir().join(format!("tandem-gen-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            unique_copy_path(&dir, OsStr::new("mesh.fbx")),
            dir.join("mesh (copy).fbx")
        );
        fs::write(dir.join("mesh (copy).fbx"), b"x").unwrap();
        assert_eq!(
            unique_copy_path(&dir, OsStr::new("mesh.fbx")),
            dir.join("mesh (copy 2).fbx")
        );
        assert_eq!(
            unique_copy_path(&dir, OsStr::new(".bashrc")),
            dir.join(".bashrc (copy)")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn name_validation() {
        assert!(validate_name("ok name.txt").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name(".").is_err());
        assert!(validate_name("..").is_err());
        assert!(validate_name("a/b").is_err());
    }
}
