//! One pane: its AdwTabView, tab bar, navigation toolbar, breadcrumbs,
//! location entry, filter entry, status bar and per-tab terminal.

use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;
use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::browser::Browser;
use crate::format::{self, Crumb};
use crate::location::{LocationTarget, resolve_location};
use crate::project::{self, ProjectInfo};
use crate::session::{PaneSession, TabSession, ViewMode};
use crate::terminal::TerminalPane;
use crate::window::WindowState;

pub struct TabWidget {
    pub root: gtk::Paned,
    pub browser: Rc<Browser>,
    pub terminal: Rc<TerminalPane>,
    pub page: RefCell<Option<libadwaita::TabPage>>,
}

pub struct PaneUi {
    pub back: gtk::Button,
    pub forward: gtk::Button,
    pub up: gtk::Button,
    pub stack: gtk::Stack,
    pub crumbs_scroll: gtk::ScrolledWindow,
    pub crumbs_box: gtk::Box,
    pub location_entry: gtk::Entry,
    pub filter_entry: gtk::SearchEntry,
    pub filter_btn: gtk::Button,
    pub view_btn: gtk::Button,
    pub project_btn: gtk::MenuButton,
    pub menu_btn: gtk::MenuButton,
    pub status_label: gtk::Label,
}

struct PaneState {
    location_editing: bool,
    syncing: bool,
    crumbs: Vec<Crumb>,
    project_cache: Option<(std::path::PathBuf, Option<ProjectInfo>)>,
}

pub struct Pane {
    pub index: usize,
    pub root: gtk::Box,
    pub tab_view: libadwaita::TabView,
    pub tab_bar: libadwaita::TabBar,
    pub ui: PaneUi,
    pub window: Rc<WindowState>,
    project_popover: gtk::Popover,
    tabs: RefCell<Vec<Rc<TabWidget>>>,
    state: RefCell<PaneState>,
}

fn home_tab_session() -> TabSession {
    TabSession {
        location: gio::File::for_path(glib::home_dir()).uri().to_string(),
        view_mode: ViewMode::List,
        sort: Default::default(),
        pinned: false,
    }
}

impl Pane {
    pub fn new(window: Rc<WindowState>, index: usize, session: &PaneSession) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("pane");
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_widget_name(&format!("tandem-pane-{index}"));

        let tab_view = libadwaita::TabView::new();
        tab_view.set_hexpand(true);
        tab_view.set_vexpand(true);

        let tab_bar = libadwaita::TabBar::new();
        tab_bar.set_view(Some(&tab_view));
        tab_bar.set_autohide(true);
        let new_tab_btn = gtk::Button::from_icon_name("tab-new-symbolic");
        new_tab_btn.add_css_class("flat");
        new_tab_btn.set_tooltip_text(Some("New Tab (Ctrl+T)"));
        tab_bar.set_end_action_widget(Some(&new_tab_btn));

        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.set_tooltip_text(Some("Back (Alt+Left)"));
        back.add_css_class("flat");
        let forward = gtk::Button::from_icon_name("go-next-symbolic");
        forward.set_tooltip_text(Some("Forward (Alt+Right)"));
        forward.add_css_class("flat");
        let up = gtk::Button::from_icon_name("go-up-symbolic");
        up.set_tooltip_text(Some("Parent Folder (Alt+Up)"));
        up.add_css_class("flat");
        back.set_sensitive(false);
        forward.set_sensitive(false);
        up.set_sensitive(false);

        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(120);
        stack.set_valign(gtk::Align::Center);

        let crumbs_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        crumbs_box.set_valign(gtk::Align::Center);
        let crumbs_scroll = gtk::ScrolledWindow::new();
        crumbs_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
        crumbs_scroll.set_propagate_natural_height(true);
        crumbs_scroll.set_min_content_height(32);
        crumbs_scroll.set_overlay_scrolling(true);
        crumbs_scroll.set_child(Some(&crumbs_box));
        stack.add_named(&crumbs_scroll, Some("crumbs"));

        let location_entry = gtk::Entry::new();
        location_entry.set_placeholder_text(Some("Enter location or URI"));
        location_entry.set_hexpand(true);
        location_entry.set_widget_name("tandem-location-entry");
        stack.add_named(&location_entry, Some("location"));

        let filter_entry = gtk::SearchEntry::new();
        filter_entry.set_placeholder_text(Some("Filter this folder"));
        filter_entry.set_hexpand(true);
        filter_entry.set_widget_name("tandem-filter-entry");
        stack.add_named(&filter_entry, Some("filter"));
        stack.set_visible_child_name("crumbs");

        let filter_btn = gtk::Button::from_icon_name("system-search-symbolic");
        filter_btn.set_tooltip_text(Some("Filter This Folder (Ctrl+F)"));
        filter_btn.add_css_class("flat");
        let view_btn = gtk::Button::from_icon_name("view-grid-symbolic");
        view_btn.set_tooltip_text(Some("Switch to Grid View (Ctrl+2)"));
        view_btn.add_css_class("flat");
        let project_btn = gtk::MenuButton::new();
        project_btn.set_icon_name("applications-engineering-symbolic");
        project_btn.set_has_frame(false);
        project_btn.add_css_class("flat");
        project_btn.set_tooltip_text(Some("Project actions"));
        project_btn.set_visible(false);
        let project_popover = gtk::Popover::new();
        project_popover.set_size_request(340, -1);
        project_popover.add_css_class("project-popover");
        project_btn.set_popover(Some(&project_popover));
        let menu_btn = gtk::MenuButton::new();
        menu_btn.set_icon_name("open-menu-symbolic");
        menu_btn.set_menu_model(Some(&crate::menus::pane_menu()));
        menu_btn.set_has_frame(false);
        menu_btn.set_tooltip_text(Some("Pane Menu"));
        menu_btn.set_always_show_arrow(false);

        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        toolbar.add_css_class("pane-toolbar");
        toolbar.set_margin_start(6);
        toolbar.set_margin_end(6);
        toolbar.set_margin_top(4);
        toolbar.set_margin_bottom(4);
        toolbar.append(&back);
        toolbar.append(&forward);
        toolbar.append(&up);
        toolbar.append(&stack);
        toolbar.append(&filter_btn);
        toolbar.append(&view_btn);
        toolbar.append(&project_btn);
        toolbar.append(&menu_btn);

        let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        status_bar.add_css_class("status-bar");
        status_bar.set_margin_start(10);
        status_bar.set_margin_end(10);
        status_bar.set_margin_top(2);
        status_bar.set_margin_bottom(4);
        let status_label = gtk::Label::new(None);
        status_label.set_xalign(0.0);
        status_label.set_hexpand(true);
        status_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        status_label.add_css_class("dim-label");
        status_label.add_css_class("caption");
        status_bar.append(&status_label);

        root.append(&tab_bar);
        root.append(&toolbar);
        root.append(&tab_view);
        root.append(&status_bar);

        let pane = Rc::new(Pane {
            index,
            root,
            tab_view,
            tab_bar,
            ui: PaneUi {
                back,
                forward,
                up,
                stack,
                crumbs_scroll,
                crumbs_box,
                location_entry,
                filter_entry,
                filter_btn,
                view_btn,
                project_btn,
                menu_btn,
                status_label,
            },
            window,
            project_popover,
            tabs: RefCell::new(Vec::new()),
            state: RefCell::new(PaneState {
                location_editing: false,
                syncing: false,
                crumbs: Vec::new(),
                project_cache: None,
            }),
        });
        {
            let weak = Rc::downgrade(&pane);
            pane.project_popover.connect_show(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.refresh_project_popover();
                }
            });
        }
        pane.connect_events(new_tab_btn);
        // Build tabs from the session (or a single Home tab).
        let sessions: Vec<TabSession> = if session.tabs.is_empty() {
            vec![home_tab_session()]
        } else {
            session.tabs.clone()
        };
        for tab_session in &sessions {
            pane.add_tab(tab_session, false);
        }
        let active_index = session.active_tab.min(sessions.len().saturating_sub(1));
        let pages = pane.tab_view.pages();
        if let Some(page) = pages
            .item(active_index as u32)
            .and_then(|o| o.downcast::<libadwaita::TabPage>().ok())
        {
            pane.tab_view.set_selected_page(&page);
        }
        pane.sync_toolbar();
        pane
    }

    fn connect_events(self: &Rc<Self>, new_tab_btn: gtk::Button) {
        // Active-pane tracking: any focus or press inside this pane activates it.
        {
            let weak = Rc::downgrade(self);
            let focus = gtk::EventControllerFocus::new();
            focus.connect_enter(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.window.set_active_pane(p.index);
                }
            });
            self.root.add_controller(focus);
        }
        {
            let weak = Rc::downgrade(self);
            let click = gtk::GestureClick::new();
            click.set_propagation_phase(gtk::PropagationPhase::Capture);
            click.connect_pressed(move |_, _, _, _| {
                if let Some(p) = weak.upgrade() {
                    p.window.set_active_pane(p.index);
                }
            });
            self.root.add_controller(click);
        }

        {
            let weak = Rc::downgrade(self);
            new_tab_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.new_tab_home();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.ui.back.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade()
                    && let Some(b) = p.active_browser()
                {
                    b.go_back();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.ui.forward.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade()
                    && let Some(b) = p.active_browser()
                {
                    b.go_forward();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.ui.up.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade()
                    && let Some(b) = p.active_browser()
                {
                    b.go_up();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.ui.filter_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.toggle_filter_ui();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.ui.view_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade()
                    && let Some(b) = p.active_browser()
                {
                    b.toggle_view_mode();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.ui.location_entry.connect_activate(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.submit_location_entry();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            let focus = gtk::EventControllerFocus::new();
            focus.connect_leave(move |_| {
                if let Some(p) = weak.upgrade() {
                    let editing = p.state.borrow().location_editing;
                    if editing {
                        p.state.borrow_mut().location_editing = false;
                        let stack_page = p.ui.stack.visible_child_name();
                        if stack_page.as_deref() == Some("location") {
                            p.sync_toolbar();
                        }
                    }
                }
            });
            self.ui.location_entry.add_controller(focus);
        }
        {
            let weak = Rc::downgrade(self);
            self.ui.filter_entry.connect_search_changed(move |entry| {
                if let Some(p) = weak.upgrade() {
                    if p.state.borrow().syncing {
                        return;
                    }
                    if let Some(b) = p.active_browser() {
                        b.apply_filter_from_entry(entry.text().as_str());
                    }
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.ui.filter_entry.connect_stop_search(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.filter_entry_escape();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            let focus = gtk::EventControllerFocus::new();
            focus.connect_leave(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.sync_toolbar();
                }
            });
            self.ui.filter_entry.add_controller(focus);
        }
        {
            let weak = Rc::downgrade(self);
            self.tab_view.connect_selected_page_notify(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.on_selected_page_changed();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.tab_view.connect_close_page(move |_, page| {
                if let Some(p) = weak.upgrade() {
                    p.on_close_page(page);
                }
                glib::Propagation::Proceed
            });
        }
    }

    pub fn tab_for_page(&self, page: &libadwaita::TabPage) -> Option<Rc<TabWidget>> {
        let child = page.child();
        self.tabs
            .borrow()
            .iter()
            .find(|t| {
                std::ptr::eq(
                    t.root.as_ptr().cast::<std::ffi::c_void>(),
                    child.as_ptr().cast::<std::ffi::c_void>(),
                )
            })
            .cloned()
    }

    pub fn active_tab(&self) -> Option<Rc<TabWidget>> {
        let page = self.tab_view.selected_page()?;
        self.tab_for_page(&page)
    }

    pub fn tab_for_browser(&self, browser: &Rc<Browser>) -> Option<Rc<TabWidget>> {
        self.tabs
            .borrow()
            .iter()
            .find(|t| Rc::ptr_eq(&t.browser, browser))
            .cloned()
    }

    /// Replace this pane's tabs with `session` (used when applying a saved
    /// workspace). Old pages are closed after the new ones exist so the pane
    /// never runs out of tabs.
    pub fn apply_tabs(self: &Rc<Self>, session: &PaneSession) {
        let pages_model = self.tab_view.pages();
        let old_pages: Vec<libadwaita::TabPage> = (0..pages_model.n_items())
            .filter_map(|i| {
                pages_model
                    .item(i)
                    .and_then(|o| o.downcast::<libadwaita::TabPage>().ok())
            })
            .collect();
        let sessions: Vec<TabSession> = if session.tabs.is_empty() {
            vec![home_tab_session()]
        } else {
            session.tabs.clone()
        };
        let mut new_pages: Vec<libadwaita::TabPage> = Vec::new();
        for ts in &sessions {
            let tab = self.add_tab(ts, false);
            if let Some(page) = tab.page.borrow().clone() {
                new_pages.push(page);
            }
        }
        for page in old_pages {
            self.tab_view.close_page(&page);
        }
        let index = session.active_tab.min(new_pages.len().saturating_sub(1));
        if let Some(page) = new_pages.get(index).or_else(|| new_pages.first()) {
            self.tab_view.set_selected_page(page);
        }
        self.sync_toolbar();
        self.window.update_actions();
    }

    pub fn active_browser(&self) -> Option<Rc<Browser>> {
        self.active_tab().map(|t| t.browser.clone())
    }

    /// Reload every tab's browser (after undo/sync/duplicate operations).
    pub fn reload_all(&self) {
        for tab in self.tabs.borrow().iter() {
            tab.browser.reload_or_remount();
        }
    }

    /// Reload tabs currently showing the Trash.
    pub fn reload_trash_tabs(&self) {
        let tabs: Vec<Rc<TabWidget>> = self.tabs.borrow().clone();
        for tab in tabs {
            if tab.browser.uri().starts_with("trash:") {
                tab.browser.reload_or_remount();
            }
        }
    }

    /// Reload tabs currently showing any of the given directories.
    pub fn reload_matching_dirs(&self, canonical_dirs: &[std::path::PathBuf]) {
        let tabs: Vec<Rc<TabWidget>> = self.tabs.borrow().clone();
        for tab in tabs {
            let Some(path) = tab.browser.local_path() else {
                continue;
            };
            let canonical = path.canonicalize().unwrap_or(path);
            if canonical_dirs.contains(&canonical) {
                tab.browser.reload_or_remount();
            }
        }
    }

    pub fn tab_count(&self) -> usize {
        self.tab_view.n_pages().max(0) as usize
    }

    pub fn add_tab(self: &Rc<Self>, session: &TabSession, select: bool) -> Rc<TabWidget> {
        let browser = Browser::new(self.window.clone(), self.index, session);
        let terminal = TerminalPane::new(self.window.clone());
        let root = gtk::Paned::new(gtk::Orientation::Vertical);
        root.set_start_child(Some(&browser.root));
        root.set_end_child(Some(&terminal.root));
        root.set_resize_start_child(true);
        root.set_resize_end_child(false);
        root.set_shrink_start_child(false);
        root.set_shrink_end_child(false);
        root.set_hexpand(true);
        root.set_vexpand(true);
        terminal.root.set_visible(false);

        let page = self.tab_view.append(&root);
        browser.set_page(page.clone());
        if session.pinned {
            self.tab_view.set_page_pinned(&page, true);
        }
        let tab = Rc::new(TabWidget {
            root,
            browser,
            terminal,
            page: RefCell::new(Some(page.clone())),
        });
        self.tabs.borrow_mut().push(tab.clone());
        if select {
            self.tab_view.set_selected_page(&page);
        }
        tab
    }

    pub fn new_tab_home(self: &Rc<Self>) {
        let tab = self.add_tab(&home_tab_session(), true);
        tab.browser.focus_view();
        self.sync_toolbar();
        self.window.update_actions();
    }

    pub fn close_active_tab(self: &Rc<Self>) {
        if self.tab_view.n_pages() > 1
            && let Some(page) = self.tab_view.selected_page()
        {
            self.tab_view.close_page(&page);
        } else {
            self.window.toast("The last tab can't be closed");
        }
    }

    fn on_close_page(self: &Rc<Self>, page: &libadwaita::TabPage) {
        // Keep at least one tab in each pane: replace the last one with Home.
        if self.tab_view.n_pages() <= 1 {
            self.add_tab(&home_tab_session(), false);
        }
        if let Some(tab) = self.tab_for_page(page) {
            self.window.tab_closing(&tab);
        }
        let child = page.child();
        self.tabs.borrow_mut().retain(|t| {
            !std::ptr::eq(
                t.root.as_ptr().cast::<std::ffi::c_void>(),
                child.as_ptr().cast::<std::ffi::c_void>(),
            )
        });
        glib::idle_add_local_once({
            let window = self.window.clone();
            move || window.update_actions()
        });
    }

    fn on_selected_page_changed(self: &Rc<Self>) {
        self.state.borrow_mut().location_editing = false;
        self.sync_toolbar();
        self.window.update_actions();
    }

    pub fn pane_session(&self) -> PaneSession {
        let mut tabs_out = Vec::new();
        let model = self.tab_view.pages();
        let n = model.n_items();
        for i in 0..n {
            if let Some(page) = model
                .item(i)
                .and_then(|o| o.downcast::<libadwaita::TabPage>().ok())
                && let Some(tab) = self.tab_for_page(&page)
            {
                tabs_out.push(TabSession {
                    location: tab.browser.uri(),
                    view_mode: tab.browser.view_mode(),
                    sort: tab.browser.sort_spec(),
                    pinned: page.is_pinned(),
                });
            }
        }
        let active_tab = self
            .tab_view
            .selected_page()
            .and_then(|sp| {
                let ptr = sp.as_ptr() as usize;
                (0..n).find(|i| {
                    model
                        .item(*i)
                        .map(|o| o.as_ptr() as usize == ptr)
                        .unwrap_or(false)
                })
            })
            .map(|i| i as usize)
            .unwrap_or(0);
        PaneSession {
            tabs: tabs_out,
            active_tab,
        }
    }

    pub fn sync_toolbar(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        self.ui.back.set_sensitive(browser.can_go_back());
        self.ui.forward.set_sensitive(browser.can_go_forward());
        self.ui.up.set_sensitive(browser.can_go_up());

        let mode = browser.view_mode();
        match mode {
            ViewMode::List => {
                self.ui.view_btn.set_icon_name("view-grid-symbolic");
                self.ui
                    .view_btn
                    .set_tooltip_text(Some("Switch to Grid View (Ctrl+2)"));
            }
            ViewMode::Grid => {
                self.ui.view_btn.set_icon_name("view-list-symbolic");
                self.ui
                    .view_btn
                    .set_tooltip_text(Some("Switch to List View (Ctrl+1)"));
            }
        }

        let editing = self.state.borrow().location_editing;
        let filter_text = browser.filter_text();
        let filter_focused = self.ui.filter_entry.has_focus();
        let desired = if editing {
            "location"
        } else if !filter_text.is_empty() || filter_focused {
            "filter"
        } else {
            "crumbs"
        };
        if self.ui.stack.visible_child_name().as_deref() != Some(desired) {
            self.ui.stack.set_visible_child_name(desired);
        }
        if desired == "crumbs" {
            self.rebuild_crumbs(&browser);
        }
        if desired == "filter" && self.ui.filter_entry.text().as_str() != filter_text {
            self.state.borrow_mut().syncing = true;
            self.ui.filter_entry.set_text(&filter_text);
            self.state.borrow_mut().syncing = false;
        }
        if desired == "filter" {
            self.ui.filter_btn.add_css_class("active-filter");
        } else {
            self.ui.filter_btn.remove_css_class("active-filter");
        }

        let status = browser.status_text();
        if self.ui.status_label.text().as_str() != status {
            self.ui.status_label.set_text(&status);
        }

        // Project badge: cached per active folder so filtering/selection does
        // not re-read markers or package.json on every toolbar sync.
        let info = match browser.local_path() {
            Some(path) => {
                let cached = self.state.borrow().project_cache.clone();
                match cached {
                    Some((cached_path, cached_info)) if cached_path == path => cached_info,
                    _ => {
                        let detected = project::detect_project_root(&path);
                        self.state.borrow_mut().project_cache = Some((path, detected.clone()));
                        detected
                    }
                }
            }
            None => None,
        };
        let has_actions = info
            .as_ref()
            .map(|project| !project.actions.is_empty())
            .unwrap_or(false);
        self.ui.project_btn.set_visible(has_actions);
        if let Some(project) = &info {
            self.ui.project_btn.set_tooltip_text(Some(&format!(
                "Project: {} — build actions",
                project.summary()
            )));
        }
    }

    /// Detected project for the active folder (test hook / actions).
    pub fn project_info(&self) -> Option<ProjectInfo> {
        let browser = self.active_browser()?;
        let path = browser.local_path()?;
        project::detect_project_root(&path)
    }

    fn refresh_project_popover(self: &Rc<Self>) {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_margin_top(10);
        content.set_margin_bottom(10);
        content.set_margin_start(10);
        content.set_margin_end(10);
        let Some(info) = self.project_info() else {
            let label = gtk::Label::new(Some(
                "No supported project detected in this folder.\nSupported: Rust, Node.js, Python, Unreal Engine, Blender.",
            ));
            label.set_wrap(true);
            label.set_xalign(0.0);
            label.add_css_class("dim-label");
            content.append(&label);
            self.project_popover.set_child(Some(&content));
            return;
        };
        let title = gtk::Label::new(Some(&format!("{} — {}", info.kind.label(), info.name)));
        title.set_xalign(0.0);
        title.add_css_class("heading");
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        content.append(&title);
        let path = gtk::Label::new(Some(&format::shorten_home(&info.root)));
        path.set_xalign(0.0);
        path.add_css_class("caption");
        path.add_css_class("dim-label");
        path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        content.append(&path);
        for note in &info.notes {
            let note_label = gtk::Label::new(Some(note));
            note_label.set_wrap(true);
            note_label.set_xalign(0.0);
            note_label.set_max_width_chars(42);
            note_label.add_css_class("caption");
            note_label.add_css_class("dim-label");
            content.append(&note_label);
        }
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        if info.actions.is_empty() {
            let label = gtk::Label::new(Some("This project has no actions."));
            label.set_xalign(0.0);
            label.add_css_class("dim-label");
            content.append(&label);
        }
        for action in &info.actions {
            let btn = gtk::Button::new();
            btn.add_css_class("flat");
            btn.set_halign(gtk::Align::Fill);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let icon = gtk::Image::from_icon_name("system-run-symbolic");
            icon.set_valign(gtk::Align::Start);
            let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
            text.set_hexpand(true);
            let label = gtk::Label::new(Some(&action.label));
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let command = gtk::Label::new(Some(&action.command_line()));
            command.set_xalign(0.0);
            command.add_css_class("caption");
            command.add_css_class("dim-label");
            command.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            text.append(&label);
            text.append(&command);
            row.append(&icon);
            row.append(&text);
            btn.set_child(Some(&row));
            btn.set_tooltip_text(Some(&action.description));
            let weak = Rc::downgrade(self);
            let popover = self.project_popover.clone();
            let root = info.root.clone();
            let action = action.clone();
            btn.connect_clicked(move |_| {
                popover.popdown();
                if let Some(pane) = weak.upgrade() {
                    pane.window.run_project_action(root.clone(), action.clone());
                }
            });
            content.append(&btn);
        }
        self.project_popover.set_child(Some(&content));
    }

    /// Run an explicit command line in this pane's active tab terminal, opening
    /// the terminal pane if needed.
    pub fn run_in_terminal(self: &Rc<Self>, cwd: std::path::PathBuf, command: &str) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if !tab.terminal.is_visible() {
            tab.terminal.set_visible_flag(true);
            tab.terminal.root.set_visible(true);
            let height = tab.root.height();
            let position = tab.root.position();
            if position <= 0 || height > 0 && position > height {
                let new_pos = if height > 0 {
                    (height - 260).max(140)
                } else {
                    360
                };
                tab.root.set_position(new_pos);
            }
        }
        tab.terminal.run_command_line(Some(cwd), command);
        tab.terminal.grab_terminal_focus();
        self.window.update_actions();
    }

    fn rebuild_crumbs(self: &Rc<Self>, browser: &Rc<Browser>) {
        let crumbs = browser.crumbs();
        if self.state.borrow().crumbs == crumbs {
            return;
        }
        while let Some(child) = self.ui.crumbs_box.first_child() {
            self.ui.crumbs_box.remove(&child);
        }
        // Collapse long trails to first › … › last two crumbs.
        enum Item<'a> {
            Crumb(&'a Crumb),
            Ellipsis,
        }
        let mut items: Vec<Item> = Vec::new();
        if crumbs.len() > 4 {
            items.push(Item::Crumb(&crumbs[0]));
            items.push(Item::Ellipsis);
            for crumb in &crumbs[crumbs.len() - 2..] {
                items.push(Item::Crumb(crumb));
            }
        } else {
            for crumb in &crumbs {
                items.push(Item::Crumb(crumb));
            }
        }
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                let sep = gtk::Image::from_icon_name("go-next-symbolic");
                sep.set_pixel_size(10);
                sep.add_css_class("dim-label");
                self.ui.crumbs_box.append(&sep);
            }
            match item {
                Item::Ellipsis => {
                    let label = gtk::Label::new(Some("…"));
                    label.add_css_class("dim-label");
                    label.set_margin_start(4);
                    label.set_margin_end(4);
                    self.ui.crumbs_box.append(&label);
                }
                Item::Crumb(crumb) => {
                    let button = gtk::Button::new();
                    button.add_css_class("flat");
                    button.add_css_class("crumb-button");
                    button.set_tooltip_text(Some(&crumb.uri));
                    let mut text = crumb.label.clone();
                    let count = text.chars().count();
                    if count > 24 {
                        text = text.chars().take(23).collect::<String>() + "…";
                    }
                    let label = gtk::Label::new(Some(&text));
                    button.set_child(Some(&label));
                    let browser_clone = browser.clone();
                    let uri = crumb.uri.clone();
                    button.connect_clicked(move |_| {
                        browser_clone.navigate_uri(&uri, true);
                    });
                    self.ui.crumbs_box.append(&button);
                }
            }
        }
        self.state.borrow_mut().crumbs = crumbs;
    }

    pub fn focus_location_entry(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        let text = match browser.local_path() {
            Some(path) => format::shorten_home(&path),
            None => browser.uri(),
        };
        self.state.borrow_mut().location_editing = true;
        self.ui.location_entry.set_text(&text);
        self.ui.stack.set_visible_child_name("location");
        self.ui.location_entry.grab_focus();
        self.ui.location_entry.select_region(0, -1);
    }

    pub fn focus_location_entry_select_all(self: &Rc<Self>) {
        self.state.borrow_mut().location_editing = true;
        self.ui.location_entry.grab_focus();
        self.ui.location_entry.select_region(0, -1);
    }

    pub fn exit_location_edit(self: &Rc<Self>) {
        self.state.borrow_mut().location_editing = false;
        self.sync_toolbar();
        if let Some(b) = self.active_browser() {
            b.focus_view();
        }
    }

    pub fn submit_location_entry(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        let text = self.ui.location_entry.text().to_string();
        let cwd = browser.local_path();
        let home = glib::home_dir();
        match resolve_location(&text, cwd.as_deref(), &home) {
            Ok(target) => {
                self.state.borrow_mut().location_editing = false;
                match target {
                    LocationTarget::Path(path) => {
                        browser.navigate_file(gio::File::for_path(path), true);
                    }
                    LocationTarget::Uri(uri) => browser.navigate_uri(&uri, true),
                }
                self.sync_toolbar();
            }
            Err(message) => {
                self.window.toast(&message);
                self.ui.location_entry.grab_focus();
            }
        }
    }

    pub fn focus_filter_entry(self: &Rc<Self>) {
        self.ui.stack.set_visible_child_name("filter");
        self.ui.filter_entry.grab_focus();
        self.sync_toolbar();
    }

    pub fn toggle_filter_ui(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        if !browser.filter_text().is_empty() || self.ui.filter_entry.has_focus() {
            browser.clear_filter(true);
        } else {
            self.focus_filter_entry();
        }
    }

    pub fn filter_entry_escape(self: &Rc<Self>) {
        if let Some(browser) = self.active_browser() {
            browser.clear_filter(true);
        }
        self.sync_toolbar();
    }

    /// Enter in the filter entry: open the selected result and focus the view.
    pub fn filter_entry_activate(self: &Rc<Self>) {
        if let Some(browser) = self.active_browser() {
            browser.focus_view();
            browser.activate_selected();
        }
    }

    pub fn toggle_terminal(self: &Rc<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.terminal.is_visible() {
            self.hide_terminal(&tab);
        } else {
            self.show_terminal(&tab);
        }
        self.window.update_actions();
    }

    fn show_terminal(self: &Rc<Self>, tab: &Rc<TabWidget>) {
        let cwd = tab.browser.local_path();
        tab.terminal.ensure_shell(cwd);
        tab.terminal.set_visible_flag(true);
        tab.terminal.root.set_visible(true);
        let height = tab.root.height();
        let position = tab.root.position();
        if position <= 0 || height > 0 && position > height {
            let new_pos = if height > 0 {
                (height - 240).max(120)
            } else {
                360
            };
            tab.root.set_position(new_pos);
        }
        tab.terminal.grab_terminal_focus();
    }

    fn hide_terminal(self: &Rc<Self>, tab: &Rc<TabWidget>) {
        tab.terminal.set_visible_flag(false);
        tab.terminal.root.set_visible(false);
        tab.browser.focus_view();
    }

    pub fn set_active_tab_pinned(&self, pinned: bool) {
        if let Some(page) = self.tab_view.selected_page() {
            self.tab_view.set_page_pinned(&page, pinned);
        }
    }

    pub fn refresh_hidden_all(&self) {
        let tabs: Vec<Rc<TabWidget>> = self.tabs.borrow().clone();
        for tab in tabs {
            tab.browser.refresh_hidden();
        }
    }

    pub fn terminal_visible(&self) -> bool {
        self.active_tab()
            .map(|t| t.terminal.is_visible())
            .unwrap_or(false)
    }

    /// Switch focus to the other pane's active tab view.
    pub fn focus_from_other_pane(self: &Rc<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.browser.focus_view();
        }
    }
}
