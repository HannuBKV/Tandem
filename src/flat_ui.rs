//! Flat recursive view page: lists all files below the current folder in one
//! list with relative paths and an in-memory filter.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::flat::{FlatEntry, filter_flat, scan_flat};
use crate::format;

const SCAN_LIMIT: usize = 20_000;
const RENDER_LIMIT: usize = 1_000;

type ExitCb = Box<dyn Fn()>;
type OpenCb = Box<dyn Fn(&FlatEntry)>;
type StatusCb = Box<dyn Fn()>;

type ScanMsg = (u64, Vec<FlatEntry>);

struct Inner {
    root: gtk::Box,
    entry: gtk::SearchEntry,
    status: gtk::Label,
    list: gtk::ListBox,
    dir: RefCell<Option<PathBuf>>,
    show_hidden: Cell<bool>,
    generation: Cell<u64>,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
    entries: RefCell<Vec<FlatEntry>>,
    shown: RefCell<Vec<FlatEntry>>,
    pending: RefCell<Option<Receiver<ScanMsg>>>,
    polling: Cell<bool>,
    active: Cell<bool>,
    truncated: Cell<bool>,
    status_text: RefCell<String>,
    debounce: RefCell<Option<glib::SourceId>>,
    on_exit: RefCell<Option<ExitCb>>,
    on_open: RefCell<Option<OpenCb>>,
    on_status: RefCell<Option<StatusCb>>,
}

#[derive(Clone)]
pub struct FlatPage {
    inner: Rc<Inner>,
}

impl Default for FlatPage {
    fn default() -> Self {
        Self::new()
    }
}

impl FlatPage {
    pub fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("flat-view");
        root.set_hexpand(true);
        root.set_vexpand(true);

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        top.set_margin_top(8);
        top.set_margin_bottom(6);
        top.set_margin_start(10);
        top.set_margin_end(10);
        let entry = gtk::SearchEntry::new();
        entry.set_placeholder_text(Some("Filter files in this folder tree…"));
        entry.set_hexpand(true);
        entry.set_widget_name("tandem-flat-filter-entry");
        top.append(&entry);
        root.append(&top);

        let status = gtk::Label::new(None);
        status.add_css_class("dim-label");
        status.add_css_class("caption");
        status.set_xalign(0.0);
        status.set_margin_start(12);
        status.set_margin_end(12);
        status.set_margin_bottom(6);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        root.append(&status);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.set_activate_on_single_click(false);
        list.add_css_class("flat-results");
        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_hexpand(true);
        scrolled.set_vexpand(true);
        scrolled.set_child(Some(&list));
        root.append(&scrolled);

        let inner = Rc::new(Inner {
            root,
            entry,
            status,
            list,
            dir: RefCell::new(None),
            show_hidden: Cell::new(false),
            generation: Cell::new(0),
            cancel: RefCell::new(None),
            entries: RefCell::new(Vec::new()),
            shown: RefCell::new(Vec::new()),
            pending: RefCell::new(None),
            polling: Cell::new(false),
            active: Cell::new(false),
            truncated: Cell::new(false),
            status_text: RefCell::new(String::new()),
            debounce: RefCell::new(None),
            on_exit: RefCell::new(None),
            on_open: RefCell::new(None),
            on_status: RefCell::new(None),
        });
        let this = FlatPage { inner };

        {
            let inner = this.inner.clone();
            this.inner.entry.connect_search_changed(move |entry| {
                if let Some(id) = inner.debounce.borrow_mut().take() {
                    id.remove();
                }
                let text = entry.text().to_string();
                let inner2 = inner.clone();
                let id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
                    inner2.debounce.borrow_mut().take();
                    inner2.apply_filter(&text);
                });
                inner.debounce.borrow_mut().replace(id);
            });
        }
        {
            let inner = this.inner.clone();
            this.inner.entry.connect_stop_search(move |_| {
                let cb = inner.on_exit.borrow();
                if let Some(cb) = cb.as_ref() {
                    cb();
                }
            });
        }
        {
            let inner = this.inner.clone();
            this.inner.list.connect_row_activated(move |_, row| {
                let idx = row.index();
                if idx < 0 {
                    return;
                }
                let found = inner.shown.borrow().get(idx as usize).cloned();
                let cb = inner.on_open.borrow();
                if let (Some(cb), Some(found)) = (cb.as_ref(), found) {
                    cb(&found);
                }
            });
        }
        this
    }

    pub fn root(&self) -> &gtk::Box {
        &self.inner.root
    }

    pub fn set_handlers(
        &self,
        on_exit: impl Fn() + 'static,
        on_open: impl Fn(&FlatEntry) + 'static,
    ) {
        self.inner.on_exit.borrow_mut().replace(Box::new(on_exit));
        self.inner.on_open.borrow_mut().replace(Box::new(on_open));
    }

    pub fn set_status_handler(&self, on_status: impl Fn() + 'static) {
        self.inner
            .on_status
            .borrow_mut()
            .replace(Box::new(on_status));
    }

    /// Show the page and start scanning `dir` on a worker thread.
    pub fn activate(&self, dir: Option<PathBuf>, show_hidden: bool) {
        self.inner.active.set(true);
        self.inner.show_hidden.set(show_hidden);
        self.inner.dir.replace(dir);
        let Some(dir) = self.inner.dir.borrow().clone() else {
            self.inner.clear_rows();
            self.inner
                .set_status("Flat view works in local folders only");
            return;
        };
        if let Some(id) = self.inner.debounce.borrow_mut().take() {
            id.remove();
        }
        self.inner.entry.set_text("");
        self.inner.clear_rows();
        self.inner.set_status("Scanning folder tree…");
        let generation = self.inner.generation.get() + 1;
        self.inner.generation.set(generation);
        if let Some(previous) = self.inner.cancel.borrow_mut().take() {
            previous.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.inner.cancel.borrow_mut().replace(cancel.clone());
        self.inner.pending.replace(None);
        let (tx, rx) = mpsc::channel();
        self.inner.pending.replace(Some(rx));
        let hidden = self.inner.show_hidden.get();
        std::thread::spawn(move || {
            let entries = scan_flat(&dir, hidden, &cancel, SCAN_LIMIT + 1);
            let _ = tx.send((generation, entries));
        });
        self.inner.start_polling();
        self.inner.entry.grab_focus();
    }

    pub fn deactivate(&self) {
        self.inner.active.set(false);
        self.inner.generation.set(self.inner.generation.get() + 1);
        if let Some(id) = self.inner.debounce.borrow_mut().take() {
            id.remove();
        }
        if let Some(cancel) = self.inner.cancel.borrow_mut().take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.inner.pending.replace(None);
        self.inner.clear_rows();
        self.inner.entries.borrow_mut().clear();
        self.inner.entry.set_text("");
        self.inner.set_status("");
    }

    pub fn is_active(&self) -> bool {
        self.inner.active.get()
    }

    pub fn status_text(&self) -> Option<String> {
        if self.inner.active.get() {
            Some(self.inner.status_text.borrow().clone())
        } else {
            None
        }
    }

    pub fn focus_entry(&self) {
        self.inner.entry.grab_focus();
    }

    pub fn rerun(&self) {
        if self.inner.active.get() {
            let dir = self.inner.dir.borrow().clone();
            let hidden = self.inner.show_hidden.get();
            self.activate(dir, hidden);
        }
    }

    pub fn debug_set_query(&self, query: &str) {
        self.inner.entry.set_text(query);
        self.inner.apply_filter(query);
    }

    pub fn item_labels(&self) -> Vec<String> {
        self.inner
            .shown
            .borrow()
            .iter()
            .map(|entry| entry.relative.to_string_lossy().into_owned())
            .collect()
    }

    pub fn item_count(&self) -> usize {
        self.inner.shown.borrow().len()
    }
}

impl Inner {
    fn set_status(&self, text: &str) {
        self.status.set_text(text);
        self.status_text.replace(text.to_string());
        let cb = self.on_status.borrow();
        if let Some(cb) = cb.as_ref() {
            cb();
        }
    }

    fn clear_rows(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.shown.borrow_mut().clear();
    }

    fn start_polling(self: &Rc<Self>) {
        if self.polling.get() {
            return;
        }
        self.polling.set(true);
        let inner = self.clone();
        glib::timeout_add_local(Duration::from_millis(30), move || {
            let outcome = match inner.pending.borrow().as_ref().map(|rx| rx.try_recv()) {
                None => (None, false),
                Some(Ok((generation, entries))) => {
                    if generation == inner.generation.get() {
                        (Some(entries), true)
                    } else {
                        (None, true)
                    }
                }
                Some(Err(TryRecvError::Empty)) => (None, true),
                Some(Err(TryRecvError::Disconnected)) => (None, false),
            };
            let (entries, keep_going) = outcome;
            if let Some(entries) = entries {
                inner.pending.borrow_mut().take();
                inner.apply_scan(entries);
            }
            if keep_going && inner.pending.borrow().is_some() {
                glib::ControlFlow::Continue
            } else {
                inner.polling.set(false);
                glib::ControlFlow::Break
            }
        });
    }

    fn apply_scan(self: &Rc<Self>, mut entries: Vec<FlatEntry>) {
        let truncated = entries.len() > SCAN_LIMIT;
        if truncated {
            entries.truncate(SCAN_LIMIT);
        }
        self.truncated.set(truncated);
        self.entries.replace(entries);
        let query = self.entry.text().to_string();
        self.apply_filter(&query);
    }

    fn apply_filter(self: &Rc<Self>, query: &str) {
        let entries = self.entries.borrow().clone();
        let filtered = filter_flat(&entries, query);
        let total = entries.len();
        let shown = filtered.len();
        self.clear_rows();
        for entry in filtered.iter().take(RENDER_LIMIT) {
            self.shown.borrow_mut().push(entry.clone());
            let row = gtk::ListBoxRow::new();
            row.set_activatable(true);
            let boxh = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            boxh.set_margin_top(4);
            boxh.set_margin_bottom(4);
            boxh.set_margin_start(10);
            boxh.set_margin_end(10);
            let icon = gtk::Image::from_icon_name(if entry.is_symlink {
                "emblem-symbolic-link-symbolic"
            } else {
                "text-x-generic-symbolic"
            });
            icon.set_pixel_size(16);
            let name = gtk::Label::new(Some(&entry.relative.to_string_lossy()));
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            let size = gtk::Label::new(Some(&format::human_size(entry.size)));
            size.add_css_class("dim-label");
            size.add_css_class("caption");
            boxh.append(&icon);
            boxh.append(&name);
            boxh.append(&size);
            row.set_child(Some(&boxh));
            row.set_tooltip_text(Some(&entry.path.to_string_lossy()));
            self.list.append(&row);
        }
        let mut status = if query.trim().is_empty() {
            format!(
                "{} file{} in this folder tree",
                total,
                if total == 1 { "" } else { "s" }
            )
        } else {
            format!("{} of {} files match “{}”", shown, total, query.trim())
        };
        if self.truncated.get() {
            status.push_str(" · first 20000 scanned");
        }
        if shown > RENDER_LIMIT {
            status.push_str(&format!(" · showing first {RENDER_LIMIT}"));
        }
        self.set_status(&status);
    }
}
