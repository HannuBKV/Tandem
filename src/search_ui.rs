//! Content search page (ripgrep) embedded in a browser stack.
//!
//! The search runs `rg` on a worker thread; results are polled on the main
//! loop and filtered by a generation number so replies for an older query or
//! a closed search page are discarded.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::search::{self, SearchMatch, SearchOutcome};

type ExitCb = Box<dyn Fn()>;
type OpenCb = Box<dyn Fn(&SearchMatch)>;

struct Inner {
    root: gtk::Box,
    entry: gtk::SearchEntry,
    status: gtk::Label,
    list: gtk::ListBox,
    dir: RefCell<Option<PathBuf>>,
    show_hidden: Cell<bool>,
    generation: Cell<u64>,
    pending: RefCell<Option<Receiver<(u64, SearchOutcome)>>>,
    polling: Cell<bool>,
    active: Cell<bool>,
    matches: RefCell<Vec<SearchMatch>>,
    status_text: RefCell<String>,
    debounce: RefCell<Option<glib::SourceId>>,
    on_exit: RefCell<Option<ExitCb>>,
    on_open: RefCell<Option<OpenCb>>,
    on_status: RefCell<Option<Box<dyn Fn()>>>,
}

#[derive(Clone)]
pub struct ContentSearch {
    inner: Rc<Inner>,
}

impl Default for ContentSearch {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentSearch {
    pub fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("content-search");
        root.set_hexpand(true);
        root.set_vexpand(true);

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        top.set_margin_top(8);
        top.set_margin_bottom(6);
        top.set_margin_start(10);
        top.set_margin_end(10);
        let entry = gtk::SearchEntry::new();
        entry.set_placeholder_text(Some("Search file contents…"));
        entry.set_hexpand(true);
        entry.set_widget_name("tandem-content-search-entry");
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
        list.set_activate_on_single_click(true);
        list.add_css_class("search-results");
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
            pending: RefCell::new(None),
            polling: Cell::new(false),
            active: Cell::new(false),
            matches: RefCell::new(Vec::new()),
            status_text: RefCell::new(String::new()),
            debounce: RefCell::new(None),
            on_exit: RefCell::new(None),
            on_open: RefCell::new(None),
            on_status: RefCell::new(None),
        });
        let this = ContentSearch { inner };

        // Debounced search-as-you-type.
        {
            let inner = this.inner.clone();
            this.inner.entry.connect_search_changed(move |entry| {
                if let Some(id) = inner.debounce.borrow_mut().take() {
                    id.remove();
                }
                let text = entry.text().to_string();
                if text.trim().is_empty() {
                    inner.clear_results("Type to search contents with ripgrep");
                    return;
                }
                let inner2 = inner.clone();
                let id = glib::timeout_add_local_once(Duration::from_millis(280), move || {
                    inner2.debounce.borrow_mut().take();
                    let query = inner2.entry.text().to_string();
                    inner2.start_search(&query);
                });
                inner.debounce.borrow_mut().replace(id);
            });
        }
        // Enter searches immediately.
        {
            let inner = this.inner.clone();
            this.inner.entry.connect_activate(move |entry| {
                if let Some(id) = inner.debounce.borrow_mut().take() {
                    id.remove();
                }
                let query = entry.text().to_string();
                inner.start_search(&query);
            });
        }
        // Esc in the search entry leaves the search page.
        {
            let inner = this.inner.clone();
            this.inner.entry.connect_stop_search(move |_| {
                let cb = inner.on_exit.borrow();
                if let Some(cb) = cb.as_ref() {
                    cb();
                }
            });
        }
        // Row activation opens the matched file.
        {
            let inner = this.inner.clone();
            this.inner.list.connect_row_activated(move |_, row| {
                let idx = row.index();
                if idx < 0 {
                    return;
                }
                let found = inner.matches.borrow().get(idx as usize).cloned();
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
        on_open: impl Fn(&SearchMatch) + 'static,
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

    /// Show the page and get ready to search `dir`.
    pub fn activate(&self, dir: Option<PathBuf>, show_hidden: bool) {
        self.inner.active.set(true);
        self.inner.show_hidden.set(show_hidden);
        self.inner.dir.replace(dir);
        if let Some(id) = self.inner.debounce.borrow_mut().take() {
            id.remove();
        }
        self.inner.generation.set(self.inner.generation.get() + 1);
        self.inner.pending.replace(None);
        self.inner.entry.set_text("");
        self.inner
            .clear_results(if self.inner.dir.borrow().is_some() {
                "Type to search the contents of this folder with ripgrep"
            } else {
                "Content search works in local folders only"
            });
        self.inner.entry.grab_focus();
    }

    /// Hide the page and discard any in-flight search.
    pub fn deactivate(&self) {
        self.inner.active.set(false);
        self.inner.generation.set(self.inner.generation.get() + 1);
        if let Some(id) = self.inner.debounce.borrow_mut().take() {
            id.remove();
        }
        self.inner.pending.replace(None);
        self.inner.clear_results("");
        self.inner.entry.set_text("");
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

    /// Set the query and run immediately (tests/snapshots).
    pub fn debug_set_query(&self, query: &str) {
        self.inner.entry.set_text(query);
        self.inner.start_search(query);
    }

    pub fn result_count(&self) -> usize {
        self.inner.matches.borrow().len()
    }

    /// Rerun the current query (e.g. after the hidden-files setting changed).
    pub fn rerun(&self) {
        if self.inner.active.get() {
            let query = self.inner.entry.text().to_string();
            if !query.trim().is_empty() {
                self.inner.start_search(&query);
            }
        }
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

    fn clear_results(&self, status: &str) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.matches.borrow_mut().clear();
        self.set_status(status);
    }

    fn start_search(self: &Rc<Self>, query: &str) {
        let query = query.trim().to_string();
        if query.is_empty() {
            self.clear_results("Type to search contents with ripgrep");
            return;
        }
        let Some(dir) = self.dir.borrow().clone() else {
            self.clear_results("Content search works in local folders only");
            return;
        };
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.pending.replace(None);
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.set_status(&format!("Searching for “{query}”…"));

        let (tx, rx) = mpsc::channel();
        self.pending.replace(Some(rx));
        let show_hidden = self.show_hidden.get();
        std::thread::spawn(move || {
            let outcome = search::run_content_search(&query, &dir, show_hidden);
            let _ = tx.send((generation, outcome));
        });
        self.start_polling();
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
                Some(Ok((generation, outcome))) => {
                    if generation == inner.generation.get() {
                        (Some(outcome), true)
                    } else {
                        (None, true)
                    }
                }
                Some(Err(TryRecvError::Empty)) => (None, true),
                Some(Err(TryRecvError::Disconnected)) => (None, false),
            };
            let (outcome, keep_going) = outcome;
            if let Some(outcome) = outcome {
                inner.pending.borrow_mut().take();
                inner.apply_outcome(outcome);
            }
            if keep_going && inner.pending.borrow().is_some() {
                glib::ControlFlow::Continue
            } else {
                inner.polling.set(false);
                glib::ControlFlow::Break
            }
        });
    }

    fn apply_outcome(&self, outcome: SearchOutcome) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.matches.borrow_mut().clear();
        if let Some(error) = outcome.error {
            self.set_status(&format!("Search failed: {error}"));
            self.status.set_tooltip_text(Some(&error));
            return;
        }
        self.status.set_tooltip_text(None);
        if outcome.matches.is_empty() {
            self.set_status("No matches");
            return;
        }
        let dir = self.dir.borrow().clone();
        let mut files: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        for m in &outcome.matches {
            files.insert(m.path.clone());
        }
        let mut status = format!(
            "{} match{} in {} file{}{}",
            outcome.matches.len(),
            if outcome.matches.len() == 1 { "" } else { "es" },
            files.len(),
            if files.len() == 1 { "" } else { "s" },
            if outcome.truncated {
                " · showing the first 300"
            } else {
                ""
            }
        );
        // The label is narrow; keep the main numbers.
        if outcome.truncated {
            status = format!(
                "{} matches in {} files · first 300 shown",
                outcome.matches.len(),
                files.len()
            );
        }
        self.set_status(&status);

        self.matches
            .borrow_mut()
            .extend(outcome.matches.iter().cloned());
        for m in &outcome.matches {
            let row = gtk::ListBoxRow::new();
            let boxv = gtk::Box::new(gtk::Orientation::Vertical, 1);
            boxv.set_margin_top(4);
            boxv.set_margin_bottom(4);
            boxv.set_margin_start(10);
            boxv.set_margin_end(10);
            let rel = match &dir {
                Some(dir) => m
                    .path
                    .strip_prefix(dir)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| m.path.display().to_string()),
                None => m.path.display().to_string(),
            };
            let title = gtk::Label::new(Some(&format!("{}:{}", rel, m.line)));
            title.set_xalign(0.0);
            title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            title.add_css_class("search-result-title");
            let snippet = gtk::Label::new(Some(m.text.trim()));
            snippet.set_xalign(0.0);
            snippet.set_ellipsize(gtk::pango::EllipsizeMode::End);
            snippet.add_css_class("dim-label");
            snippet.add_css_class("caption");
            boxv.append(&title);
            boxv.append(&snippet);
            row.set_child(Some(&boxv));
            row.set_tooltip_text(Some(&format!(
                "{}:{}:{}",
                m.path.display(),
                m.line,
                m.column
            )));
            self.list.append(&row);
        }
    }
}
