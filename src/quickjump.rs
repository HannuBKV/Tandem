//! Quick switcher popover: searchable list of actions with title, subtitle
//! and icon. Used for "Jump to Folder" and the command palette.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

pub struct QuickItem {
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub keywords: String,
    pub action: Rc<dyn Fn()>,
}

struct Inner {
    popover: gtk::Popover,
    entry: gtk::Entry,
    list: gtk::ListBox,
    empty: gtk::Label,
    items: RefCell<Vec<Rc<QuickItem>>>,
    shown: RefCell<Vec<usize>>,
}

#[derive(Clone)]
pub struct QuickSwitcher {
    inner: Rc<Inner>,
}

impl QuickSwitcher {
    pub fn new(parent: &impl IsA<gtk::Widget>) -> Self {
        let popover = gtk::Popover::new();
        popover.add_css_class("quick-switcher");
        popover.set_parent(parent);
        popover.set_halign(gtk::Align::Center);
        popover.set_valign(gtk::Align::Start);
        popover.set_margin_top(72);
        popover.set_width_request(520);
        popover.set_has_arrow(false);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.set_margin_top(10);
        root.set_margin_bottom(10);
        root.set_margin_start(10);
        root.set_margin_end(10);

        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("Type to filter…"));
        entry.set_hexpand(true);
        entry.set_widget_name("tandem-quick-entry");
        root.append(&entry);

        let empty = gtk::Label::new(None);
        empty.add_css_class("dim-label");
        empty.set_margin_top(10);
        empty.set_margin_bottom(10);
        empty.set_visible(false);
        root.append(&empty);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.set_activate_on_single_click(true);
        list.add_css_class("quick-list");
        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_propagate_natural_height(true);
        scrolled.set_min_content_height(280);
        scrolled.set_max_content_height(360);
        scrolled.set_hexpand(true);
        scrolled.set_child(Some(&list));
        root.append(&scrolled);
        popover.set_child(Some(&root));

        let inner = Rc::new(Inner {
            popover,
            entry,
            list,
            empty,
            items: RefCell::new(Vec::new()),
            shown: RefCell::new(Vec::new()),
        });
        let this = QuickSwitcher { inner };

        // Typing filters the rows.
        {
            let inner = this.inner.clone();
            this.inner.entry.connect_changed(move |entry| {
                inner.rebuild(entry.text().as_str());
            });
        }
        // Keyboard navigation while focus stays in the entry.
        {
            let inner = this.inner.clone();
            let controller = gtk::EventControllerKey::new();
            controller.set_propagation_phase(gtk::PropagationPhase::Capture);
            controller.connect_key_pressed(move |_, key, _, mods| {
                let ctrl = mods.contains(gtk::gdk::ModifierType::CONTROL_MASK);
                let alt = mods.contains(gtk::gdk::ModifierType::ALT_MASK);
                match key {
                    gtk::gdk::Key::Escape if !ctrl && !alt => {
                        inner.popover.popdown();
                        glib::Propagation::Stop
                    }
                    gtk::gdk::Key::Up | gtk::gdk::Key::ISO_Left_Tab if !ctrl && !alt => {
                        inner.move_selection(-1);
                        glib::Propagation::Stop
                    }
                    gtk::gdk::Key::Down | gtk::gdk::Key::Tab if !ctrl && !alt => {
                        inner.move_selection(1);
                        glib::Propagation::Stop
                    }
                    gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter if !ctrl && !alt => {
                        inner.activate_selected();
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                }
            });
            this.inner.entry.add_controller(controller);
        }
        // Clicking a row runs it.
        {
            let inner = this.inner.clone();
            this.inner.list.connect_row_activated(move |_, row| {
                let idx = row.index();
                if idx >= 0 {
                    inner.activate_index(idx as usize);
                }
            });
        }
        this
    }

    /// Pop up with `items` and `placeholder` as the entry hint.
    pub fn open(&self, items: Vec<QuickItem>, placeholder: &str) {
        let items: Vec<Rc<QuickItem>> = items.into_iter().map(Rc::new).collect();
        self.inner.items.replace(items);
        self.inner.entry.set_placeholder_text(Some(placeholder));
        self.inner.entry.set_text("");
        self.inner.rebuild("");
        self.inner.popover.popup();
        self.inner.entry.grab_focus();
    }

    pub fn close(&self) {
        self.inner.popover.popdown();
    }

    pub fn is_open(&self) -> bool {
        self.inner.popover.is_visible()
    }

    /// The popover widget (for snapshot tests).
    pub fn popover(&self) -> gtk::Popover {
        self.inner.popover.clone()
    }
}

impl Inner {
    fn rebuild(&self, query: &str) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let terms: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let items = self.items.borrow();
        let mut shown: Vec<usize> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            if shown.len() >= 80 {
                break;
            }
            let haystack =
                format!("{} {} {}", item.title, item.subtitle, item.keywords).to_lowercase();
            if terms.iter().all(|term| haystack.contains(term.as_str())) {
                shown.push(idx);
                let row = gtk::ListBoxRow::new();
                let boxh = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                boxh.set_margin_top(6);
                boxh.set_margin_bottom(6);
                boxh.set_margin_start(8);
                boxh.set_margin_end(8);
                let icon = gtk::Image::from_icon_name(&item.icon);
                icon.set_pixel_size(16);
                icon.set_valign(gtk::Align::Center);
                let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
                text.set_hexpand(true);
                let title = gtk::Label::new(Some(&item.title));
                title.set_xalign(0.0);
                title.set_ellipsize(gtk::pango::EllipsizeMode::End);
                text.append(&title);
                if !item.subtitle.is_empty() {
                    let subtitle = gtk::Label::new(Some(&item.subtitle));
                    subtitle.set_xalign(0.0);
                    subtitle.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                    subtitle.add_css_class("dim-label");
                    subtitle.add_css_class("caption");
                    text.append(&subtitle);
                }
                boxh.append(&icon);
                boxh.append(&text);
                row.set_child(Some(&boxh));
                row.set_activatable(true);
                self.list.append(&row);
            }
        }
        drop(items);
        self.shown.replace(shown);
        let count = self.shown.borrow().len();
        if count == 0 {
            self.empty.set_text("No matching items");
            self.empty.set_visible(true);
        } else {
            self.empty.set_visible(false);
            if let Some(row) = self.list.row_at_index(0) {
                self.list.select_row(Some(&row));
            }
        }
    }

    fn move_selection(&self, delta: i32) {
        let count = self.shown.borrow().len() as i32;
        if count == 0 {
            return;
        }
        let current = self.list.selected_row().map(|row| row.index()).unwrap_or(0);
        let next = (current + delta).rem_euclid(count);
        if let Some(row) = self.list.row_at_index(next) {
            self.list.select_row(Some(&row));
            // Keep the selected row visible without stealing focus.
            if let (Some(row), Some(parent)) = (self.list.row_at_index(next), self.list.parent())
                && let Some(scrolled) = parent
                    .parent()
                    .and_then(|p| p.downcast::<gtk::ScrolledWindow>().ok())
            {
                let adj = scrolled.vadjustment();
                let y = row
                    .compute_bounds(&self.list)
                    .map(|r| r.y() as f64)
                    .unwrap_or(0.0);
                let h = row.height() as f64;
                if y < adj.value() {
                    adj.set_value(y);
                } else if y + h > adj.value() + adj.page_size() {
                    adj.set_value((y + h - adj.page_size()).max(0.0));
                }
            }
        }
    }

    fn activate_selected(&self) {
        let idx = self.list.selected_row().map(|row| row.index()).unwrap_or(0);
        if idx >= 0 {
            self.activate_index(idx as usize);
        }
    }

    fn activate_index(&self, shown_index: usize) {
        let item = {
            let shown = self.shown.borrow();
            let Some(item_index) = shown.get(shown_index).copied() else {
                return;
            };
            self.items.borrow().get(item_index).cloned()
        };
        if let Some(item) = item {
            self.popover.popdown();
            (item.action)();
        }
    }
}
