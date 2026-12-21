//! Transfer queue, progress bar and conflict prompts for file operations.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::format;
use crate::ops::{
    self, ConflictDecision, ConflictRequest, OpError, OpErrorKind, OpsContext, Progress,
    TransferStats,
};
use crate::window::WindowState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    Copy,
    Move,
    Trash,
}

impl OpKind {
    fn verb(self) -> &'static str {
        match self {
            OpKind::Copy => "Copying",
            OpKind::Move => "Moving",
            OpKind::Trash => "Trashing",
        }
    }
    fn past(self) -> &'static str {
        match self {
            OpKind::Copy => "Copied",
            OpKind::Move => "Moved",
            OpKind::Trash => "Trashed",
        }
    }
}

#[derive(Debug, Clone)]
struct ConflictAnswer {
    decision: ConflictDecision,
    apply_all: bool,
}

struct OpRequest {
    kind: OpKind,
    sources: Vec<PathBuf>,
    dest_dir: Option<PathBuf>,
    dest_label: String,
}

enum UiEvent {
    Progress {
        label: String,
        fraction: f64,
        indeterminate: bool,
    },
    Conflict {
        request: ConflictRequest,
        reply: Sender<ConflictAnswer>,
    },
    Done {
        kind: OpKind,
        result: Result<TransferStats, OpError>,
        dest_label: String,
        source_count: usize,
    },
}

struct TmState {
    queue: VecDeque<OpRequest>,
    running: bool,
    cancel: Arc<AtomicBool>,
    rx: Option<Receiver<UiEvent>>,
    polling: bool,
    /// Source/destination folders to refresh when the current op finishes.
    affected_dirs: Vec<PathBuf>,
}

pub struct TransferManager {
    pub root: gtk::Box,
    label: gtk::Label,
    progress: gtk::ProgressBar,
    cancel_btn: gtk::Button,
    queue_label: gtk::Label,
    queue_btn: gtk::MenuButton,
    queue_box: gtk::Box,
    state: Rc<RefCell<TmState>>,
    window: Rc<WindowState>,
}

impl OpRequest {
    fn description(&self) -> String {
        let n = self.sources.len();
        match self.kind {
            OpKind::Copy => format!(
                "Copy {n} item{} → {}",
                if n == 1 { "" } else { "s" },
                self.dest_label
            ),
            OpKind::Move => format!(
                "Move {n} item{} → {}",
                if n == 1 { "" } else { "s" },
                self.dest_label
            ),
            OpKind::Trash => format!("Trash {n} item{}", if n == 1 { "" } else { "s" }),
        }
    }
}

impl TransferManager {
    pub fn new(window: Rc<WindowState>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        root.add_css_class("transfer-bar");
        root.set_margin_top(8);
        root.set_margin_bottom(8);
        root.set_margin_start(12);
        root.set_margin_end(12);
        root.set_visible(false);

        let label = gtk::Label::new(Some("Transferring…"));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_hexpand(true);
        let progress = gtk::ProgressBar::new();
        progress.set_hexpand(true);
        progress.set_valign(gtk::Align::Center);
        progress.set_size_request(180, -1);
        let cancel_btn = gtk::Button::with_label("Cancel");
        cancel_btn.add_css_class("flat");
        cancel_btn.set_tooltip_text(Some("Cancel the current transfer"));

        let queue_label = gtk::Label::new(None);
        queue_label.add_css_class("dim-label");
        queue_label.add_css_class("caption");
        queue_label.set_tooltip_text(Some("Transfers waiting after the current one"));
        let queue_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        queue_box.set_margin_top(8);
        queue_box.set_margin_bottom(8);
        queue_box.set_margin_start(10);
        queue_box.set_margin_end(10);
        let queue_popover = gtk::Popover::new();
        queue_popover.set_child(Some(&queue_box));
        let queue_btn = gtk::MenuButton::new();
        queue_btn.set_icon_name("view-list-symbolic");
        queue_btn.add_css_class("flat");
        queue_btn.set_tooltip_text(Some("Show queued transfers"));
        queue_btn.set_popover(Some(&queue_popover));
        queue_btn.set_visible(false);

        root.append(&label);
        root.append(&progress);
        root.append(&queue_label);
        root.append(&queue_btn);
        root.append(&cancel_btn);

        let mgr = Rc::new(TransferManager {
            root,
            label,
            progress,
            cancel_btn,
            queue_label,
            queue_btn,
            queue_box,
            state: Rc::new(RefCell::new(TmState {
                queue: VecDeque::new(),
                running: false,
                cancel: Arc::new(AtomicBool::new(false)),
                rx: None,
                polling: false,
                affected_dirs: Vec::new(),
            })),
            window,
        });
        {
            let mgr = mgr.clone();
            let cancel_btn = mgr.cancel_btn.clone();
            cancel_btn.connect_clicked(move |_| {
                mgr.request_cancel();
            });
        }
        mgr.refresh_queue_ui();
        mgr
    }

    fn refresh_queue_ui(self: &Rc<Self>) {
        let entries: Vec<String> = self
            .state
            .borrow()
            .queue
            .iter()
            .map(|request| request.description())
            .collect();
        while let Some(child) = self.queue_box.first_child() {
            self.queue_box.remove(&child);
        }
        for (idx, text) in entries.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let title = gtk::Label::new(Some(text));
            title.set_xalign(0.0);
            title.set_hexpand(true);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let remove = gtk::Button::with_label("Remove");
            remove.add_css_class("flat");
            let mgr = self.clone();
            remove.connect_clicked(move |_| {
                mgr.remove_queued(idx);
            });
            row.append(&title);
            row.append(&remove);
            self.queue_box.append(&row);
        }
        if entries.is_empty() {
            self.queue_label.set_text("");
            self.queue_label.set_visible(false);
            self.queue_btn.set_visible(false);
        } else {
            self.queue_label
                .set_text(&format!("{} queued", entries.len()));
            self.queue_label.set_visible(true);
            self.queue_btn.set_visible(true);
        }
    }

    fn remove_queued(self: &Rc<Self>, idx: usize) {
        {
            let mut st = self.state.borrow_mut();
            if idx < st.queue.len() {
                st.queue.remove(idx);
            }
        }
        self.refresh_queue_ui();
    }

    fn request_cancel(&self) {
        let st = self.state.borrow();
        if st.running {
            st.cancel.store(true, Ordering::Relaxed);
        }
        drop(st);
        self.cancel_btn.set_sensitive(false);
        self.label.set_text("Cancelling…");
    }

    pub fn start_copy(
        self: &Rc<Self>,
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        dest_label: String,
    ) {
        self.enqueue(OpRequest {
            kind: OpKind::Copy,
            sources,
            dest_dir: Some(dest_dir),
            dest_label,
        });
    }

    pub fn start_move(
        self: &Rc<Self>,
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        dest_label: String,
    ) {
        self.enqueue(OpRequest {
            kind: OpKind::Move,
            sources,
            dest_dir: Some(dest_dir),
            dest_label,
        });
    }

    pub fn start_trash(self: &Rc<Self>, sources: Vec<PathBuf>) {
        self.enqueue(OpRequest {
            kind: OpKind::Trash,
            sources,
            dest_dir: None,
            dest_label: "Trash".to_string(),
        });
    }

    fn enqueue(self: &Rc<Self>, request: OpRequest) {
        {
            let mut st = self.state.borrow_mut();
            if st.running {
                st.queue.push_back(request);
                drop(st);
                self.refresh_queue_ui();
                return;
            }
        }
        self.start_next(request);
    }

    fn start_next(self: &Rc<Self>, request: OpRequest) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let policy = Arc::new(Mutex::new(None::<ConflictDecision>));
        {
            let mut affected: Vec<PathBuf> = Vec::new();
            if let Some(dest) = &request.dest_dir {
                affected.push(dest.clone());
            }
            if matches!(request.kind, OpKind::Move | OpKind::Trash) {
                for source in &request.sources {
                    if let Some(parent) = source.parent() {
                        affected.push(parent.to_path_buf());
                    }
                }
            }
            let mut st = self.state.borrow_mut();
            st.running = true;
            st.cancel = cancel.clone();
            st.rx = Some(rx);
            st.affected_dirs = affected;
        }
        self.root.set_visible(true);
        self.progress.set_fraction(0.0);
        self.cancel_btn.set_sensitive(true);
        self.label.set_text(&format!("{}…", request.kind.verb()));
        self.refresh_queue_ui();

        let sender = tx.clone();
        std::thread::spawn(move || {
            run_worker(request, sender, cancel, policy);
        });
        self.start_polling();
    }

    fn start_polling(self: &Rc<Self>) {
        if self.state.borrow().polling {
            return;
        }
        self.state.borrow_mut().polling = true;
        let mgr = self.clone();
        glib::timeout_add_local(Duration::from_millis(40), move || {
            TransferManager::poll_tick(&mgr)
        });
    }

    fn poll_tick(self: &Rc<Self>) -> glib::ControlFlow {
        let mut events = Vec::new();
        {
            let st = self.state.borrow();
            if let Some(rx) = &st.rx {
                while let Ok(ev) = rx.try_recv() {
                    events.push(ev);
                }
            }
        }
        let mut done_event: Option<(OpKind, Result<TransferStats, OpError>, String, usize)> = None;
        for event in events {
            match event {
                UiEvent::Progress {
                    label,
                    fraction,
                    indeterminate,
                } => {
                    self.label.set_text(&label);
                    if indeterminate {
                        self.progress.pulse();
                    } else {
                        self.progress.set_fraction(fraction.clamp(0.0, 1.0));
                    }
                }
                UiEvent::Conflict { request, reply } => {
                    self.show_conflict(&request, reply);
                }
                UiEvent::Done {
                    kind,
                    result,
                    dest_label,
                    source_count,
                } => {
                    done_event = Some((kind, result, dest_label, source_count));
                }
            }
        }
        if let Some((kind, result, dest_label, source_count)) = done_event {
            let affected = std::mem::take(&mut self.state.borrow_mut().affected_dirs);
            self.window.refresh_dirs(&affected);
            self.handle_done(kind, result, &dest_label, source_count);
            let next = {
                let mut st = self.state.borrow_mut();
                st.rx = None;
                st.queue.pop_front()
            };
            if let Some(next) = next {
                self.start_next(next);
                return glib::ControlFlow::Continue;
            }
            {
                let mut st = self.state.borrow_mut();
                st.running = false;
                st.polling = false;
            }
            self.root.set_visible(false);
            self.refresh_queue_ui();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    }

    fn show_conflict(&self, request: &ConflictRequest, reply: Sender<ConflictAnswer>) {
        let name = request
            .destination
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| request.destination.display().to_string());
        let heading = format!("“{name}” Already Exists");
        let body = if request.is_dir {
            format!(
                "A folder named “{name}” already exists in “{}”. Replacing it replaces the whole folder.",
                request
                    .destination
                    .parent()
                    .map(format::shorten_home)
                    .unwrap_or_default()
            )
        } else {
            format!(
                "A file named “{name}” already exists in “{}”.",
                request
                    .destination
                    .parent()
                    .map(format::shorten_home)
                    .unwrap_or_default()
            )
        };
        let dialog = libadwaita::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .build();
        dialog.add_responses(&[
            ("cancel", "_Cancel"),
            ("skip", "_Skip"),
            ("keepboth", "Keep _Both"),
            ("replace", "_Replace"),
        ]);
        dialog.set_response_appearance("replace", libadwaita::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let apply_all = gtk::CheckButton::with_label("Apply to all remaining conflicts");
        dialog.set_extra_child(Some(&apply_all));
        let apply_all_clone = apply_all.clone();
        let reply_cell = RefCell::new(Some(reply));
        dialog.choose(
            Some(&self.window.window),
            None::<&gio::Cancellable>,
            move |response| {
                let decision = match response.as_str() {
                    "replace" => ConflictDecision::Replace,
                    "skip" => ConflictDecision::Skip,
                    "keepboth" => ConflictDecision::KeepBoth,
                    _ => ConflictDecision::Cancel,
                };
                if let Some(tx) = reply_cell.borrow_mut().take() {
                    let _ = tx.send(ConflictAnswer {
                        decision,
                        apply_all: apply_all_clone.is_active(),
                    });
                }
            },
        );
    }

    fn handle_done(
        &self,
        kind: OpKind,
        result: Result<TransferStats, OpError>,
        dest_label: &str,
        source_count: usize,
    ) {
        match result {
            Ok(stats) => {
                let mut parts: Vec<String> = Vec::new();
                match kind {
                    OpKind::Trash => {
                        let n = stats.items_copied.max(source_count as u64);
                        parts.push(format!(
                            "Moved {} to Trash",
                            if n == 1 {
                                "1 item".to_string()
                            } else {
                                format!("{n} items")
                            }
                        ));
                    }
                    OpKind::Copy | OpKind::Move => {
                        let n = stats.items_copied.max(source_count as u64);
                        let what = if n == 1 {
                            "1 item".to_string()
                        } else {
                            format!("{n} items")
                        };
                        let size_txt = if stats.bytes_copied > 0 {
                            format!(" ({})", format::human_size(stats.bytes_copied))
                        } else {
                            String::new()
                        };
                        parts.push(format!("{} {what}{size_txt} to {dest_label}", kind.past()));
                        if stats.items_skipped > 0 {
                            parts.push(format!("{} skipped", stats.items_skipped));
                        }
                        if stats.items_unsupported > 0 {
                            parts.push(format!(
                                "{} unsupported items skipped",
                                stats.items_unsupported
                            ));
                        }
                    }
                }
                self.window.toast(&parts.join(" · "));
            }
            Err(err) => {
                let heading = match kind {
                    OpKind::Copy => "Copy Failed",
                    OpKind::Move => "Move Failed",
                    OpKind::Trash => "Couldn't Move to Trash",
                };
                if err.cancelled {
                    let done = err.stats.items_copied;
                    let note = if done > 0 {
                        format!(
                            " {done} completed item(s) were kept; the interrupted item's source is untouched."
                        )
                    } else {
                        String::new()
                    };
                    self.window
                        .toast(&format!("{} cancelled.{note}", kind.past()));
                    return;
                }
                let mut body = err.message.clone();
                let stats = &err.stats;
                if stats.items_copied > 0 || stats.items_skipped > 0 {
                    if matches!(err.kind, OpErrorKind::Partial) {
                        body.push_str(&format!(
                            "\n\nDestination copy is complete; the source may be partially removed. Completed: {} copied, {} skipped.",
                            stats.items_copied, stats.items_skipped
                        ));
                    } else {
                        body.push_str(&format!(
                            "\n\nCompleted before the failure: {} copied, {} skipped. The interrupted item's destination was left unchanged and its source is intact.",
                            stats.items_copied, stats.items_skipped
                        ));
                    }
                } else {
                    body.push_str("\n\nThe source is intact and no destination file was changed.");
                }
                self.window.error_dialog(heading, &body);
            }
        }
    }
}

fn run_worker(
    request: OpRequest,
    tx: Sender<UiEvent>,
    cancel: Arc<AtomicBool>,
    policy: Arc<Mutex<Option<ConflictDecision>>>,
) {
    let count = request.sources.len();
    match request.kind {
        OpKind::Trash => {
            let mut ok: u64 = 0;
            let mut errors: Vec<String> = Vec::new();
            for (i, path) in request.sources.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let _ = tx.send(UiEvent::Progress {
                    label: format!(
                        "Moving “{}” to Trash ({}/{})",
                        ops::display_name(path),
                        i + 1,
                        count
                    ),
                    fraction: (i as f64) / (count.max(1) as f64),
                    indeterminate: false,
                });
                match ops::trash_path(path) {
                    Ok(()) => ok += 1,
                    Err(err) => errors.push(err.message),
                }
            }
            let result = if errors.is_empty() && !cancel.load(Ordering::Relaxed) {
                Ok(TransferStats {
                    items_copied: ok,
                    source_removed: true,
                    ..TransferStats::default()
                })
            } else if !errors.is_empty() {
                Err(OpError {
                    kind: OpErrorKind::Io,
                    message: errors.join("\n"),
                    path: None,
                    cancelled: false,
                    stats: TransferStats {
                        items_copied: ok,
                        ..TransferStats::default()
                    },
                })
            } else {
                Err(OpError {
                    kind: OpErrorKind::Cancelled,
                    message: "Cancelled".to_string(),
                    path: None,
                    cancelled: true,
                    stats: TransferStats {
                        items_copied: ok,
                        ..TransferStats::default()
                    },
                })
            };
            let _ = tx.send(UiEvent::Done {
                kind: request.kind,
                result,
                dest_label: request.dest_label,
                source_count: count,
            });
        }
        OpKind::Copy | OpKind::Move => {
            let Some(dest_dir) = request.dest_dir else {
                return;
            };
            let kind = request.kind;
            let mut totals = TransferStats::default();
            let mut error: Option<OpError> = None;
            for (idx, src) in request.sources.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    error = Some(OpError {
                        kind: OpErrorKind::Cancelled,
                        message: "Cancelled".to_string(),
                        path: Some(src.clone()),
                        cancelled: true,
                        stats: totals.clone(),
                    });
                    break;
                }
                let src_name = ops::display_name(src);
                let multi = count > 1;
                let mut progress_cb = |p: &Progress| {
                    let fraction = if p.bytes_total > 0 {
                        p.bytes_done as f64 / p.bytes_total as f64
                    } else if p.items_total > 0 {
                        p.items_done as f64 / p.items_total as f64
                    } else {
                        0.0
                    };
                    let label = if multi {
                        format!(
                            "{} “{}” — item {} of {}",
                            kind.verb(),
                            if p.current.is_empty() {
                                &src_name
                            } else {
                                &p.current
                            },
                            idx + 1,
                            count
                        )
                    } else {
                        format!(
                            "{} “{}” — {} of {} items",
                            kind.verb(),
                            if p.current.is_empty() {
                                &src_name
                            } else {
                                &p.current
                            },
                            p.items_done.min(p.items_total),
                            p.items_total
                        )
                    };
                    let _ = tx.send(UiEvent::Progress {
                        label,
                        fraction,
                        indeterminate: p.items_total == 0 && p.bytes_total == 0,
                    });
                };
                let mut conflict_cb = |creq: &ConflictRequest| -> ConflictDecision {
                    if let Some(pol) = *policy.lock().unwrap() {
                        return pol;
                    }
                    let (reply_tx, reply_rx) = mpsc::channel();
                    if tx
                        .send(UiEvent::Conflict {
                            request: creq.clone(),
                            reply: reply_tx,
                        })
                        .is_err()
                    {
                        return ConflictDecision::Cancel;
                    }
                    match reply_rx.recv() {
                        Ok(answer) => {
                            if answer.apply_all {
                                *policy.lock().unwrap() = Some(answer.decision);
                            }
                            answer.decision
                        }
                        Err(_) => ConflictDecision::Cancel,
                    }
                };
                let mut ctx = OpsContext {
                    cancel: &cancel,
                    progress: &mut progress_cb,
                    conflict: &mut conflict_cb,
                    faults: None,
                };
                let res = match kind {
                    OpKind::Copy => ops::copy_into_dir(src, &dest_dir, &mut ctx),
                    OpKind::Move => ops::move_into_dir(src, &dest_dir, &mut ctx),
                    OpKind::Trash => unreachable!(),
                };
                match res {
                    Ok(stats) => {
                        totals.items_copied += stats.items_copied;
                        totals.items_skipped += stats.items_skipped;
                        totals.items_unsupported += stats.items_unsupported;
                        totals.dirs_created += stats.dirs_created;
                        totals.bytes_copied += stats.bytes_copied;
                        totals.cross_device |= stats.cross_device;
                        totals.source_removed |= stats.source_removed;
                    }
                    Err(err) => {
                        let stats = if err.stats.items_copied == 0 && totals.items_copied > 0 {
                            totals.clone()
                        } else {
                            let mut merged = totals.clone();
                            merged.items_copied = totals.items_copied + err.stats.items_copied;
                            merged.items_skipped = totals.items_skipped + err.stats.items_skipped;
                            merged.items_unsupported =
                                totals.items_unsupported + err.stats.items_unsupported;
                            merged.bytes_copied = totals.bytes_copied + err.stats.bytes_copied;
                            merged
                        };
                        let mut e = err;
                        e.stats = stats;
                        error = Some(e);
                        break;
                    }
                }
            }
            let result = match error {
                Some(e) => Err(e),
                None => Ok(totals),
            };
            let _ = tx.send(UiEvent::Done {
                kind,
                result,
                dest_label: request.dest_label,
                source_count: count,
            });
        }
    }
}
