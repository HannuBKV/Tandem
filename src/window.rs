//! Main window state: layout, actions, keyboard controller and session
//! persistence.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gio::prelude::*;
use gtk::gdk;
use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::browser::Browser;
use crate::dialogs;
use crate::filter::SortKey;
use crate::ops::{self, OpErrorKind};
use crate::pane::{Pane, TabWidget};
use crate::session::{self, Session, Settings, ViewMode};
use crate::sidebar::Sidebar;
use crate::transfer::{OpKind, TransferManager};

pub struct WindowState {
    pub app: libadwaita::Application,
    pub window: libadwaita::ApplicationWindow,
    pub toast_overlay: libadwaita::ToastOverlay,
    pub toolbar: libadwaita::ToolbarView,
    pub paned: gtk::Paned,
    pub sidebar: OnceCell<Rc<Sidebar>>,
    pub panes: OnceCell<[Rc<Pane>; 2]>,
    pub transfer: OnceCell<Rc<TransferManager>>,
    pub settings: RefCell<Settings>,
    pub active_pane: Cell<usize>,
    sidebar_btn: gtk::ToggleButton,
    tandem_btn: gtk::ToggleButton,
    folder_btn: gtk::Button,
    title_widget: libadwaita::WindowTitle,
    /// Split position remembered while the window is in single-pane mode.
    tandem_split: Cell<Option<i32>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusCtx {
    FileView,
    LocationEntry,
    FilterEntry,
    Terminal,
    Other,
}

fn home_uri() -> String {
    gio::File::for_path(glib::home_dir()).uri().to_string()
}

impl WindowState {
    pub fn new(app: &libadwaita::Application) -> Rc<Self> {
        let settings = session::load_settings();
        let saved_session = session::load_session();
        let initial_session = saved_session
            .clone()
            .unwrap_or_else(|| Session::initial(&home_uri()));
        let show_hidden = settings.show_hidden;
        let sidebar_visible = settings.sidebar_visible;
        let tandem_on = settings.tandem;

        let window = libadwaita::ApplicationWindow::builder()
            .application(app)
            .title("Tandem")
            .default_width(initial_session.width)
            .default_height(initial_session.height)
            .build();

        let toast_overlay = libadwaita::ToastOverlay::new();
        let toolbar = libadwaita::ToolbarView::new();

        let header = libadwaita::HeaderBar::new();
        let sidebar_btn = gtk::ToggleButton::new();
        sidebar_btn.set_icon_name("sidebar-show-symbolic");
        sidebar_btn.set_tooltip_text(Some("Show Sidebar (F9)"));
        sidebar_btn.set_active(sidebar_visible);
        header.pack_start(&sidebar_btn);
        let tandem_btn = gtk::ToggleButton::new();
        tandem_btn.set_icon_name("view-dual-symbolic");
        tandem_btn.set_tooltip_text(Some("Tandem: Two Panes (F8)"));
        tandem_btn.set_active(tandem_on);
        header.pack_start(&tandem_btn);
        let folder_btn = gtk::Button::from_icon_name("folder-new-symbolic");
        folder_btn.set_tooltip_text(Some("New Folder (Ctrl+Shift+N)"));
        folder_btn.add_css_class("flat");
        header.pack_start(&folder_btn);
        let title_widget = libadwaita::WindowTitle::new("Tandem", "");
        header.set_title_widget(Some(&title_widget));
        let menu_btn = gtk::MenuButton::new();
        menu_btn.set_icon_name("open-menu-symbolic");
        menu_btn.set_menu_model(Some(&crate::menus::main_menu()));
        menu_btn.set_primary(true);
        menu_btn.set_tooltip_text(Some("Main Menu"));
        header.pack_end(&menu_btn);
        toolbar.add_top_bar(&header);

        let main_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        main_box.set_hexpand(true);
        main_box.set_vexpand(true);
        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_hexpand(true);
        paned.set_vexpand(true);
        paned.set_resize_start_child(true);
        paned.set_shrink_start_child(false);
        paned.set_resize_end_child(true);
        paned.set_shrink_end_child(false);

        let ws = Rc::new(WindowState {
            app: app.clone(),
            window: window.clone(),
            toast_overlay: toast_overlay.clone(),
            toolbar: toolbar.clone(),
            paned: paned.clone(),
            sidebar: OnceCell::new(),
            panes: OnceCell::new(),
            transfer: OnceCell::new(),
            settings: RefCell::new(settings),
            active_pane: Cell::new(usize::MAX),
            sidebar_btn: sidebar_btn.clone(),
            tandem_btn: tandem_btn.clone(),
            folder_btn: folder_btn.clone(),
            title_widget: title_widget.clone(),
            tandem_split: Cell::new(initial_session.pane_position),
        });

        // Sidebar.
        let sidebar = Sidebar::new(ws.clone());
        let _ = ws.sidebar.set(sidebar.clone());
        sidebar.root.set_visible(sidebar_visible);
        main_box.append(&sidebar.root);
        main_box.append(&paned);

        // Panes.
        let pane0 = Pane::new(ws.clone(), 0, &initial_session.panes[0]);
        let pane1 = Pane::new(ws.clone(), 1, &initial_session.panes[1]);
        let _ = ws.panes.set([pane0.clone(), pane1.clone()]);
        paned.set_start_child(Some(&pane0.root));
        paned.set_end_child(Some(&pane1.root));

        // Transfer bar.
        let transfer = TransferManager::new(ws.clone());
        let _ = ws.transfer.set(transfer.clone());
        toolbar.add_bottom_bar(&transfer.root);

        toolbar.set_content(Some(&main_box));
        toast_overlay.set_child(Some(&toolbar));
        window.set_content(Some(&toast_overlay));

        ws.register_actions(show_hidden, sidebar_visible);
        ws.install_key_controller();

        // Sidebar toggle button.
        {
            let weak = Rc::downgrade(&ws);
            sidebar_btn.connect_toggled(move |btn| {
                if let Some(ws) = weak.upgrade() {
                    ws.set_sidebar_visible(btn.is_active());
                }
            });
        }
        // Tandem (two panes) toggle button.
        {
            let weak = Rc::downgrade(&ws);
            tandem_btn.connect_toggled(move |btn| {
                if let Some(ws) = weak.upgrade() {
                    ws.set_tandem(btn.is_active());
                }
            });
        }
        // Create-folder button.
        {
            let weak = Rc::downgrade(&ws);
            folder_btn.connect_clicked(move |_| {
                if let Some(ws) = weak.upgrade() {
                    ws.new_folder_dialog();
                }
            });
        }

        // Close → save session and quit.
        {
            let ws = ws.clone();
            window.connect_close_request(move |_| {
                ws.save_now();
                ws.save_settings();
                let app = ws.app.clone();
                glib::idle_add_local_once(move || app.quit());
                glib::Propagation::Proceed
            });
        }

        // Initial active pane and pane split.
        ws.set_active_pane(initial_session.active_pane.min(1));
        ws.apply_tandem_visibility();
        ws.update_actions();
        let saved_pos = initial_session.pane_position;
        {
            let weak = Rc::downgrade(&ws);
            glib::idle_add_local_once(move || {
                if let Some(ws) = weak.upgrade() {
                    if ws.settings.borrow().tandem {
                        let width = ws.paned.width();
                        if width > 0 {
                            match saved_pos {
                                Some(pos) if pos > 100 && pos < width - 100 => {
                                    ws.paned.set_position(pos);
                                }
                                _ => ws.paned.set_position(width / 2),
                            }
                        }
                    }
                    if let Some(browser) = ws.active_browser() {
                        browser.focus_view();
                    }
                }
            });
        }
        ws
    }

    pub fn pane(&self, idx: usize) -> Rc<Pane> {
        self.panes.get().expect("panes initialized")[idx].clone()
    }

    pub fn active_pane(&self) -> Rc<Pane> {
        self.pane(self.active_pane.get().min(1))
    }

    pub fn active_tab(&self) -> Option<Rc<TabWidget>> {
        self.panes.get()?;
        self.active_pane().active_tab()
    }

    pub fn active_browser(&self) -> Option<Rc<Browser>> {
        self.active_tab().map(|t| t.browser.clone())
    }

    pub fn transfer(&self) -> Rc<TransferManager> {
        self.transfer.get().expect("transfer initialized").clone()
    }

    pub fn set_active_pane(&self, idx: usize) {
        let idx = idx.min(1);
        if self.active_pane.get() == idx {
            return;
        }
        self.active_pane.set(idx);
        if let Some(panes) = self.panes.get() {
            for (i, pane) in panes.iter().enumerate() {
                if i == idx {
                    pane.root.add_css_class("focused");
                } else {
                    pane.root.remove_css_class("focused");
                }
            }
            if !self.settings.borrow().tandem {
                self.apply_tandem_visibility();
            }
        }
        self.update_actions();
    }

    pub fn focus_other_pane(&self) {
        if !self.settings.borrow().tandem {
            return;
        }
        let other = 1 - self.active_pane.get().min(1);
        self.set_active_pane(other);
        self.pane(other).focus_from_other_pane();
        self.update_actions();
    }

    fn action(&self, name: &str) -> Option<gio::SimpleAction> {
        self.window
            .lookup_action(name)
            .and_then(|a| a.downcast::<gio::SimpleAction>().ok())
    }

    fn set_enabled(&self, name: &str, enabled: bool) {
        if let Some(action) = self.action(name) {
            action.set_enabled(enabled);
        }
    }

    fn set_bool_state(&self, name: &str, value: bool) {
        if let Some(action) = self.action(name) {
            let variant = value.to_variant();
            if action.state() != Some(variant.clone()) {
                action.set_state(&variant);
            }
        }
    }

    fn set_str_state(&self, name: &str, value: &str) {
        if let Some(action) = self.action(name) {
            let variant = glib::Variant::from(value.to_string());
            if action.state() != Some(variant.clone()) {
                action.set_state(&variant);
            }
        }
    }

    pub fn toast(&self, message: &str) {
        let toast = libadwaita::Toast::new(message);
        self.toast_overlay.add_toast(toast);
    }

    pub fn error_dialog(self: &Rc<Self>, heading: &str, body: &str) {
        dialogs::error_dialog(self, heading, body);
    }

    pub fn activate(self: &Rc<Self>, name: &str) {
        gio::prelude::ActionGroupExt::activate_action(&self.window, name, None);
    }

    pub fn update_actions(&self) {
        if self.panes.get().is_none() {
            return;
        }
        let active_idx = self.active_pane.get().min(1);
        let pane = self.pane(active_idx);
        let other = self.pane(1 - active_idx);
        let tab = self.active_tab();
        let browser = tab.as_ref().map(|t| t.browser.clone());
        let other_browser = other.active_browser();

        let local_dir = browser.as_ref().map(|b| b.is_local_dir()).unwrap_or(false);
        let selection = browser.as_ref().map(|b| b.selection_count()).unwrap_or(0);
        let other_local_dir = other_browser
            .as_ref()
            .map(|b| b.is_local_dir())
            .unwrap_or(false);
        let current_uri = browser.as_ref().map(|b| b.uri()).unwrap_or_default();

        self.set_enabled(
            "go-back",
            browser.as_ref().map(|b| b.can_go_back()).unwrap_or(false),
        );
        self.set_enabled(
            "go-forward",
            browser
                .as_ref()
                .map(|b| b.can_go_forward())
                .unwrap_or(false),
        );
        self.set_enabled(
            "go-up",
            browser.as_ref().map(|b| b.can_go_up()).unwrap_or(false),
        );
        let tandem = self.settings.borrow().tandem;
        self.set_enabled("new-folder", local_dir);
        self.folder_btn.set_sensitive(local_dir);
        self.set_enabled("rename", local_dir && selection == 1);
        self.set_enabled("trash", local_dir && selection >= 1);
        self.set_enabled(
            "copy-other",
            tandem && local_dir && selection >= 1 && other_local_dir,
        );
        self.set_enabled(
            "move-other",
            tandem && local_dir && selection >= 1 && other_local_dir,
        );
        self.set_enabled("select-all", browser.is_some());
        self.set_enabled("activate", selection >= 1);
        self.set_enabled(
            "bookmark-add",
            local_dir && !self.is_bookmarked(&current_uri),
        );
        self.set_enabled("bookmark-remove", self.is_bookmarked(&current_uri));
        self.set_enabled("close-tab", pane.tab_count() > 1);
        self.set_enabled("pin-tab", tab.is_some());

        let settings = self.settings.borrow();
        self.set_bool_state("toggle-hidden", settings.show_hidden);
        self.set_bool_state("toggle-sidebar", settings.sidebar_visible);
        self.set_bool_state("toggle-tandem", settings.tandem);
        drop(settings);
        self.tandem_btn.set_tooltip_text(Some(if tandem {
            "Tandem: Two Panes (F8)"
        } else {
            "Single Pane — Click for Tandem (F8)"
        }));

        self.set_bool_state(
            "toggle-preview",
            browser.as_ref().map(|b| b.show_preview()).unwrap_or(false),
        );
        self.set_bool_state("toggle-terminal", pane.terminal_visible());
        let mode_str = browser
            .as_ref()
            .map(|b| b.view_mode().as_str().to_string())
            .unwrap_or_else(|| "list".to_string());
        self.set_str_state("view-mode", &mode_str);
        let sort = browser.as_ref().map(|b| b.sort_spec()).unwrap_or_default();
        self.set_str_state("sort-key", sort.key.as_str());
        self.set_bool_state("sort-reverse", !sort.ascending);
        self.set_bool_state("folders-first", sort.folders_first);
        if let Some(tab) = &tab
            && let Some(page) = tab.page.borrow().as_ref()
        {
            self.set_bool_state("pin-tab", page.is_pinned());
        }
        if let Some(sidebar) = self.sidebar.get() {
            sidebar.update_active();
        }
        let left_name = self
            .pane(0)
            .active_browser()
            .map(|b| b.display_name())
            .unwrap_or_default();
        let right_name = self
            .pane(1)
            .active_browser()
            .map(|b| b.display_name())
            .unwrap_or_default();
        let subtitle = if !tandem {
            if active_idx == 0 {
                left_name
            } else {
                right_name
            }
        } else if left_name == right_name {
            left_name
        } else {
            format!("{left_name}  ⇄  {right_name}")
        };
        self.title_widget.set_subtitle(&subtitle);
    }

    fn register_actions(self: &Rc<Self>, show_hidden: bool, sidebar_visible: bool) {
        // Simple actions.
        macro_rules! simple_action {
            ($name:expr, $body:expr) => {{
                let action = gio::SimpleAction::new($name, None);
                let ws = self.clone();
                action.connect_activate(move |_, _| {
                    let f: fn(&Rc<WindowState>) = $body;
                    f(&ws);
                });
                self.window.add_action(&action);
            }};
        }
        simple_action!("new-tab", |ws| ws.active_pane().new_tab_home());
        simple_action!("close-tab", |ws| ws.active_pane().close_active_tab());
        simple_action!("new-folder", WindowState::new_folder_dialog);
        simple_action!("rename", WindowState::rename_dialog);
        simple_action!("trash", WindowState::trash_selection);
        simple_action!("copy-other", |ws| ws.transfer_selection(OpKind::Copy));
        simple_action!("move-other", |ws| ws.transfer_selection(OpKind::Move));
        simple_action!("select-all", |ws| {
            if let Some(b) = ws.active_browser() {
                b.select_all();
            }
        });
        simple_action!("activate", |ws| {
            if let Some(b) = ws.active_browser() {
                b.activate_selected();
            }
        });
        simple_action!("bookmark-add", WindowState::add_bookmark_active);
        simple_action!("bookmark-remove", WindowState::remove_bookmark_active);
        simple_action!("go-back", |ws| {
            if let Some(b) = ws.active_browser() {
                b.go_back();
            }
        });
        simple_action!("go-forward", |ws| {
            if let Some(b) = ws.active_browser() {
                b.go_forward();
            }
        });
        simple_action!("go-up", |ws| {
            if let Some(b) = ws.active_browser() {
                b.go_up();
            }
        });
        simple_action!("edit-location", |ws| {
            ws.active_pane().focus_location_entry();
        });
        simple_action!("focus-filter", |ws| {
            ws.active_pane().focus_filter_entry();
        });
        simple_action!("shortcuts", |ws| dialogs::show_shortcuts(ws));
        simple_action!("about", |ws| dialogs::show_about(ws));
        simple_action!("quit", |ws| {
            ws.window.close();
        });

        // Stateful boolean toggles handled via change-state.
        {
            let action =
                gio::SimpleAction::new_stateful("toggle-hidden", None, &show_hidden.to_variant());
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let new_value = value.and_then(|v| v.get::<bool>()).unwrap_or(false);
                action.set_state(&new_value.to_variant());
                ws.set_show_hidden(new_value);
            });
            self.window.add_action(&action);
        }
        {
            let action = gio::SimpleAction::new_stateful(
                "toggle-sidebar",
                None,
                &sidebar_visible.to_variant(),
            );
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let new_value = value.and_then(|v| v.get::<bool>()).unwrap_or(false);
                action.set_state(&new_value.to_variant());
                ws.set_sidebar_visible(new_value);
            });
            self.window.add_action(&action);
        }
        {
            let tandem = self.settings.borrow().tandem;
            let action =
                gio::SimpleAction::new_stateful("toggle-tandem", None, &tandem.to_variant());
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let new_value = value.and_then(|v| v.get::<bool>()).unwrap_or(true);
                action.set_state(&new_value.to_variant());
                ws.set_tandem(new_value);
            });
            self.window.add_action(&action);
        }
        {
            let action =
                gio::SimpleAction::new_stateful("toggle-preview", None, &false.to_variant());
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let new_value = value.and_then(|v| v.get::<bool>()).unwrap_or(false);
                action.set_state(&new_value.to_variant());
                if let Some(b) = ws.active_browser() {
                    b.set_preview_visible(new_value);
                }
                ws.update_actions();
            });
            self.window.add_action(&action);
        }
        {
            let action =
                gio::SimpleAction::new_stateful("toggle-terminal", None, &false.to_variant());
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let new_value = value.and_then(|v| v.get::<bool>()).unwrap_or(false);
                action.set_state(&new_value.to_variant());
                let pane = ws.active_pane();
                if pane.terminal_visible() != new_value {
                    pane.toggle_terminal();
                }
                ws.update_actions();
            });
            self.window.add_action(&action);
        }
        {
            let action = gio::SimpleAction::new_stateful("pin-tab", None, &false.to_variant());
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let new_value = value.and_then(|v| v.get::<bool>()).unwrap_or(false);
                action.set_state(&new_value.to_variant());
                ws.active_pane().set_active_tab_pinned(new_value);
                ws.update_actions();
            });
            self.window.add_action(&action);
        }
        {
            let action = gio::SimpleAction::new_stateful(
                "view-mode",
                Some(glib::VariantTy::STRING),
                &glib::Variant::from("list".to_string()),
            );
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let value_str = value.and_then(|v| v.str()).unwrap_or("list").to_string();
                action.set_state(&glib::Variant::from(value_str.clone()));
                if let Some(mode) = ViewMode::from_str(&value_str)
                    && let Some(b) = ws.active_browser()
                {
                    b.set_view_mode(mode);
                    b.focus_view();
                }
                ws.update_actions();
            });
            self.window.add_action(&action);
        }
        {
            let action = gio::SimpleAction::new_stateful(
                "sort-key",
                Some(glib::VariantTy::STRING),
                &glib::Variant::from("name".to_string()),
            );
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let value_str = value.and_then(|v| v.str()).unwrap_or("name").to_string();
                action.set_state(&glib::Variant::from(value_str.clone()));
                if let Some(key) = SortKey::from_str(&value_str)
                    && let Some(b) = ws.active_browser()
                {
                    b.set_sort_key(key);
                    b.focus_view();
                }
                ws.update_actions();
            });
            self.window.add_action(&action);
        }
        {
            let action = gio::SimpleAction::new_stateful("sort-reverse", None, &false.to_variant());
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let descending = value.and_then(|v| v.get::<bool>()).unwrap_or(false);
                action.set_state(&descending.to_variant());
                if let Some(b) = ws.active_browser() {
                    b.set_sort_ascending(!descending);
                    b.focus_view();
                }
                ws.update_actions();
            });
            self.window.add_action(&action);
        }
        {
            let action = gio::SimpleAction::new_stateful("folders-first", None, &true.to_variant());
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let new_value = value.and_then(|v| v.get::<bool>()).unwrap_or(true);
                action.set_state(&new_value.to_variant());
                if let Some(b) = ws.active_browser() {
                    b.set_folders_first(new_value);
                    b.focus_view();
                }
                ws.update_actions();
            });
            self.window.add_action(&action);
        }
    }

    fn install_key_controller(self: &Rc<Self>) {
        let controller = gtk::EventControllerKey::new();
        controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        controller.connect_key_pressed(move |_, key, code, mods| match weak.upgrade() {
            Some(ws) => handle_key(&ws, key, code, mods),
            None => glib::Propagation::Proceed,
        });
        self.window.add_controller(controller);
    }

    fn focus_context(&self) -> FocusCtx {
        let Some(focus) = gtk::prelude::GtkWindowExt::focus(&self.window) else {
            return FocusCtx::Other;
        };
        if focus.is::<gtk::Button>()
            || focus.is::<gtk::ToggleButton>()
            || focus.is::<gtk::MenuButton>()
        {
            return FocusCtx::Other;
        }
        let mut current = Some(focus);
        while let Some(widget) = current {
            let name = widget.widget_name();
            if name == "tandem-location-entry" {
                return FocusCtx::LocationEntry;
            }
            if name == "tandem-filter-entry" {
                return FocusCtx::FilterEntry;
            }
            if widget.has_css_class("tandem-terminal") {
                return FocusCtx::Terminal;
            }
            if widget.has_css_class("file-view") {
                return FocusCtx::FileView;
            }
            current = widget.parent();
        }
        FocusCtx::Other
    }

    pub fn set_show_hidden(self: &Rc<Self>, show: bool) {
        let changed = {
            let mut settings = self.settings.borrow_mut();
            if settings.show_hidden == show {
                false
            } else {
                settings.show_hidden = show;
                true
            }
        };
        if changed {
            self.save_settings();
        }
        for pane in [self.pane(0), self.pane(1)] {
            pane.refresh_hidden_all();
        }
        self.update_actions();
        if let Some(b) = self.active_browser() {
            b.focus_view();
        }
    }

    pub fn set_sidebar_visible(self: &Rc<Self>, visible: bool) {
        let changed = {
            let mut settings = self.settings.borrow_mut();
            if settings.sidebar_visible == visible {
                false
            } else {
                settings.sidebar_visible = visible;
                true
            }
        };
        if let Some(sidebar) = self.sidebar.get() {
            sidebar.root.set_visible(visible);
        }
        if self.sidebar_btn.is_active() != visible {
            self.sidebar_btn.set_active(visible);
        }
        if changed {
            self.save_settings();
        }
        self.update_actions();
    }

    fn apply_tandem_visibility(&self) {
        let Some(panes) = self.panes.get() else {
            return;
        };
        let tandem = self.settings.borrow().tandem;
        let active = self.active_pane.get().min(1);
        let widget_ptr = |w: &gtk::Widget| w.as_ptr().cast::<std::ffi::c_void>();
        if tandem {
            panes[0].root.set_visible(true);
            panes[1].root.set_visible(true);
            let start_is_pane0 = self
                .paned
                .start_child()
                .map(|c| std::ptr::eq(widget_ptr(&c), widget_ptr(panes[0].root.upcast_ref())))
                .unwrap_or(false);
            if !start_is_pane0 {
                self.paned.set_start_child(Some(&panes[0].root));
            }
            let end_is_pane1 = self
                .paned
                .end_child()
                .map(|c| std::ptr::eq(widget_ptr(&c), widget_ptr(panes[1].root.upcast_ref())))
                .unwrap_or(false);
            if !end_is_pane1 {
                self.paned.set_end_child(Some(&panes[1].root));
            }
        } else {
            // Single column: keep only the active pane attached (as the start
            // child) so it fills the window; the hidden pane keeps its tabs
            // and location alive.
            for pane in panes.iter() {
                pane.root.set_visible(true);
            }
            let active_root: &gtk::Widget = panes[active].root.upcast_ref();
            let start_is_active = self
                .paned
                .start_child()
                .map(|c| std::ptr::eq(widget_ptr(&c), widget_ptr(active_root)))
                .unwrap_or(false);
            if self.paned.end_child().is_some() {
                self.paned.set_end_child(None::<&gtk::Widget>);
            }
            if !start_is_active {
                self.paned.set_start_child(Some(&panes[active].root));
            }
        }
    }

    /// Switch between tandem (two panes) and single-column mode. The inactive
    /// pane keeps its tabs and location while hidden; the active pane fills the
    /// window in single mode.
    pub fn set_tandem(self: &Rc<Self>, on: bool) {
        let was = self.settings.borrow().tandem;
        if was == on {
            self.apply_tandem_visibility();
            if self.tandem_btn.is_active() != on {
                self.tandem_btn.set_active(on);
            }
            return;
        }
        if was && !on {
            let pos = self.paned.position();
            if pos > 0 {
                self.tandem_split.set(Some(pos));
            }
        }
        self.settings.borrow_mut().tandem = on;
        self.save_settings();
        self.apply_tandem_visibility();
        if self.tandem_btn.is_active() != on {
            self.tandem_btn.set_active(on);
        }
        if on {
            let saved = self.tandem_split.take();
            let weak = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(ws) = weak.upgrade() {
                    let width = ws.paned.width();
                    if width > 0 {
                        match saved {
                            Some(pos) if pos > 100 && pos < width - 100 => {
                                ws.paned.set_position(pos);
                            }
                            _ => ws.paned.set_position(width / 2),
                        }
                    }
                    if let Some(browser) = ws.active_browser() {
                        browser.focus_view();
                    }
                }
            });
        } else if let Some(browser) = self.active_browser() {
            browser.focus_view();
        }
        self.update_actions();
    }

    pub fn toggle_tandem(self: &Rc<Self>) {
        let new_value = !self.settings.borrow().tandem;
        self.set_tandem(new_value);
    }

    pub fn save_settings(&self) {
        if let Err(err) = session::save_settings(&self.settings.borrow()) {
            eprintln!("tandem: couldn't save settings: {err}");
        }
    }

    pub fn is_bookmarked(&self, uri: &str) -> bool {
        self.settings
            .borrow()
            .bookmarks
            .iter()
            .any(|bookmark| bookmark == uri)
    }

    pub fn add_bookmark_active(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        if browser.is_in_trash() {
            return;
        }
        let uri = browser.uri();
        let added = {
            let mut settings = self.settings.borrow_mut();
            if settings.bookmarks.contains(&uri) {
                false
            } else {
                settings.bookmarks.push(uri.clone());
                true
            }
        };
        if added {
            self.save_settings();
            if let Some(sidebar) = self.sidebar.get() {
                sidebar.rebuild();
            }
            self.toast(&format!("Bookmarked “{}”", browser.display_name()));
        }
        self.update_actions();
    }

    pub fn remove_bookmark_active(self: &Rc<Self>) {
        if let Some(browser) = self.active_browser() {
            let uri = browser.uri();
            self.remove_bookmark_uri(&uri);
        }
    }

    pub fn remove_bookmark_uri(self: &Rc<Self>, uri: &str) {
        {
            let mut settings = self.settings.borrow_mut();
            settings.bookmarks.retain(|bookmark| bookmark != uri);
        }
        self.save_settings();
        if let Some(sidebar) = self.sidebar.get() {
            sidebar.rebuild();
        }
        self.update_actions();
    }

    pub fn toggle_bookmark_active(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        if browser.is_in_trash() {
            return;
        }
        if self.is_bookmarked(&browser.uri()) {
            self.remove_bookmark_active();
            self.toast("Bookmark removed");
        } else {
            self.add_bookmark_active();
        }
    }

    pub fn navigate_active_uri(self: &Rc<Self>, uri: &str) {
        let Some(pane) = self
            .panes
            .get()
            .map(|p| p[self.active_pane.get().min(1)].clone())
        else {
            return;
        };
        if let Some(browser) = pane.active_browser() {
            browser.navigate_uri(uri, true);
        }
    }

    fn new_folder_dialog(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        let Some(dir) = browser.local_path() else {
            self.toast("New folders can only be created in local folders");
            return;
        };
        let ws = self.clone();
        let browser_clone = browser.clone();
        dialogs::text_entry_dialog(
            self,
            "New Folder",
            "_Create",
            "Untitled Folder",
            false,
            |name| ops::validate_name(name).is_ok(),
            move |name| match ops::create_folder(&dir, &name) {
                Ok(path) => {
                    browser_clone.reveal_path(&path);
                }
                Err(err) => {
                    ws.error_dialog("Couldn't Create Folder", &err.message);
                }
            },
        );
    }

    fn rename_dialog(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        if !browser.is_local_dir() {
            return;
        }
        let infos = browser.selected_infos();
        if infos.len() != 1 {
            return;
        }
        let info = &infos[0];
        let Some(file) = browser.file_for_info(info) else {
            return;
        };
        let Some(src_path) = file.path() else {
            self.toast("Renaming is only available for local files");
            return;
        };
        let current = info.display_name().to_string();
        let ws = self.clone();
        let browser_clone = browser.clone();
        dialogs::text_entry_dialog(
            self,
            "Rename",
            "_Rename",
            &current,
            true,
            |name| ops::validate_name(name).is_ok(),
            move |new_name| match ops::rename_path(&src_path, &new_name, false) {
                Ok(new_path) => {
                    browser_clone.reveal_path(&new_path);
                }
                Err(err) if err.kind == OpErrorKind::Exists => {
                    let ws2 = ws.clone();
                    let browser2 = browser_clone.clone();
                    let src2 = src_path.clone();
                    let name2 = new_name.clone();
                    dialogs::confirm_dialog(
                        &ws,
                        "Replace Existing Item?",
                        &format!(
                            "“{new_name}” already exists in this folder. Replacing it overwrites it."
                        ),
                        "_Replace",
                        true,
                        move || match ops::rename_path(&src2, &name2, true) {
                            Ok(new_path) => {
                                browser2.reveal_path(&new_path);
                            }
                            Err(err) => {
                                ws2.error_dialog("Couldn't Rename", &err.message);
                            }
                        },
                    );
                }
                Err(err) => {
                    ws.error_dialog("Couldn't Rename", &err.message);
                }
            },
        );
    }

    fn trash_selection(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        if !browser.is_local_dir() {
            self.toast("Items can only be moved to Trash from local folders");
            return;
        }
        let paths: Vec<PathBuf> = browser
            .selected_files()
            .iter()
            .filter_map(|file| file.path())
            .collect();
        if paths.is_empty() {
            return;
        }
        self.transfer().start_trash(paths);
    }

    fn transfer_selection(self: &Rc<Self>, kind: OpKind) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        let paths: Vec<PathBuf> = browser
            .selected_files()
            .iter()
            .filter_map(|file| file.path())
            .collect();
        if paths.is_empty() {
            self.toast("Select files first");
            return;
        }
        let other = self.pane(1 - self.active_pane.get().min(1));
        let Some(other_browser) = other.active_browser() else {
            return;
        };
        let Some(dest_dir) = other_browser.local_path() else {
            self.toast("The other pane must show a local folder");
            return;
        };
        if browser.local_path().as_deref() == Some(dest_dir.as_path()) {
            self.toast("Source and destination are the same folder");
            return;
        }
        let dest_label = other_browser.display_name();
        match kind {
            OpKind::Copy => self.transfer().start_copy(paths, dest_dir, dest_label),
            OpKind::Move => self.transfer().start_move(paths, dest_dir, dest_label),
            OpKind::Trash => {}
        }
    }

    pub fn build_session(&self) -> Session {
        let Some(panes) = self.panes.get() else {
            return Session::default();
        };
        let width = {
            let w = self.window.width();
            if w > 100 {
                w
            } else {
                self.window.default_width()
            }
        };
        let height = {
            let h = self.window.height();
            if h > 100 {
                h
            } else {
                self.window.default_height()
            }
        };
        Session {
            width,
            height,
            pane_position: Some(self.paned.position()),
            active_pane: self.active_pane.get().min(1),
            panes: [panes[0].pane_session(), panes[1].pane_session()],
        }
    }

    pub fn save_now(&self) {
        let session = self.build_session();
        if let Err(err) = session::save_session(&session) {
            eprintln!("tandem: couldn't save session: {err}");
        }
    }

    fn save_quit(self: &Rc<Self>) {
        self.save_now();
        self.save_settings();
        self.window.close();
    }
}

fn handle_key(
    ws: &Rc<WindowState>,
    key: gdk::Key,
    _code: u32,
    mods: gdk::ModifierType,
) -> glib::Propagation {
    let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = mods.contains(gdk::ModifierType::ALT_MASK);
    let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
    let superm = mods.contains(gdk::ModifierType::SUPER_MASK);
    let ch = key.to_unicode();
    let lower = ch.map(|c| c.to_ascii_lowercase());
    let ctx = ws.focus_context();
    match ctx {
        FocusCtx::Terminal => {
            if key == gdk::Key::F4 && !ctrl && !alt {
                ws.active_pane().toggle_terminal();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::F1 && !ctrl && !alt {
                dialogs::show_shortcuts(ws);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
        FocusCtx::LocationEntry => {
            if key == gdk::Key::Escape && !ctrl && !alt {
                ws.active_pane().exit_location_edit();
                return glib::Propagation::Stop;
            }
            if (key == gdk::Key::Return || key == gdk::Key::KP_Enter) && !ctrl && !alt {
                ws.active_pane().submit_location_entry();
                return glib::Propagation::Stop;
            }
            if ctrl && lower == Some('l') {
                ws.active_pane().focus_location_entry_select_all();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
        FocusCtx::FilterEntry => {
            if key == gdk::Key::Escape && !ctrl && !alt {
                ws.active_pane().filter_entry_escape();
                return glib::Propagation::Stop;
            }
            if (key == gdk::Key::Return || key == gdk::Key::KP_Enter) && !ctrl && !alt {
                ws.active_pane().filter_entry_activate();
                return glib::Propagation::Stop;
            }
            if ctrl && lower == Some('l') {
                ws.active_pane().focus_location_entry();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
        FocusCtx::FileView => {
            if ctrl && !alt {
                match lower {
                    Some('l') => {
                        ws.active_pane().focus_location_entry();
                        return glib::Propagation::Stop;
                    }
                    Some('t') => {
                        ws.active_pane().new_tab_home();
                        return glib::Propagation::Stop;
                    }
                    Some('w') => {
                        ws.active_pane().close_active_tab();
                        return glib::Propagation::Stop;
                    }
                    Some('h') => {
                        let new_value = !ws.settings.borrow().show_hidden;
                        ws.set_show_hidden(new_value);
                        return glib::Propagation::Stop;
                    }
                    Some('d') => {
                        ws.toggle_bookmark_active();
                        return glib::Propagation::Stop;
                    }
                    Some('a') => {
                        if let Some(b) = ws.active_browser() {
                            b.select_all();
                        }
                        return glib::Propagation::Stop;
                    }
                    Some('f') => {
                        ws.active_pane().focus_filter_entry();
                        return glib::Propagation::Stop;
                    }
                    Some('n') if shift => {
                        ws.new_folder_dialog();
                        return glib::Propagation::Stop;
                    }
                    Some('q') => {
                        ws.save_quit();
                        return glib::Propagation::Stop;
                    }
                    Some('1') => {
                        if let Some(b) = ws.active_browser() {
                            b.set_view_mode(ViewMode::List);
                            b.focus_view();
                        }
                        return glib::Propagation::Stop;
                    }
                    Some('2') => {
                        if let Some(b) = ws.active_browser() {
                            b.set_view_mode(ViewMode::Grid);
                            b.focus_view();
                        }
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            if alt && !ctrl {
                match key {
                    gdk::Key::Left => {
                        if let Some(b) = ws.active_browser() {
                            b.go_back();
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::Right => {
                        if let Some(b) = ws.active_browser() {
                            b.go_forward();
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::Up => {
                        if let Some(b) = ws.active_browser() {
                            b.go_up();
                        }
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            match key {
                gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {
                    ws.focus_other_pane();
                    return glib::Propagation::Stop;
                }
                gdk::Key::Escape => {
                    if let Some(b) = ws.active_browser() {
                        b.escape_from_view();
                    }
                    return glib::Propagation::Stop;
                }
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    if let Some(b) = ws.active_browser() {
                        b.activate_selected();
                    }
                    return glib::Propagation::Stop;
                }
                gdk::Key::BackSpace => {
                    if let Some(b) = ws.active_browser() {
                        b.filter_backspace();
                    }
                    return glib::Propagation::Stop;
                }
                gdk::Key::Delete | gdk::Key::KP_Delete => {
                    ws.trash_selection();
                    return glib::Propagation::Stop;
                }
                gdk::Key::F1 => {
                    dialogs::show_shortcuts(ws);
                    return glib::Propagation::Stop;
                }
                gdk::Key::F2 => {
                    ws.rename_dialog();
                    return glib::Propagation::Stop;
                }
                gdk::Key::F4 => {
                    ws.active_pane().toggle_terminal();
                    return glib::Propagation::Stop;
                }
                gdk::Key::F5 => {
                    ws.transfer_selection(OpKind::Copy);
                    return glib::Propagation::Stop;
                }
                gdk::Key::F6 => {
                    ws.transfer_selection(OpKind::Move);
                    return glib::Propagation::Stop;
                }
                gdk::Key::F8 => {
                    ws.toggle_tandem();
                    return glib::Propagation::Stop;
                }
                gdk::Key::F9 => {
                    let new_value = !ws.settings.borrow().sidebar_visible;
                    ws.set_sidebar_visible(new_value);
                    return glib::Propagation::Stop;
                }
                _ => {}
            }
            if ch == Some(' ') && !ctrl && !alt && !superm {
                if let Some(b) = ws.active_browser() {
                    b.toggle_preview();
                }
                return glib::Propagation::Stop;
            }
            if !ctrl
                && !alt
                && !superm
                && let Some(c) = ch
                && !c.is_control()
            {
                if let Some(b) = ws.active_browser() {
                    b.type_char(c);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
        FocusCtx::Other => {
            if key == gdk::Key::F8 && !ctrl && !alt {
                ws.toggle_tandem();
                return glib::Propagation::Stop;
            }
            if ctrl && !alt {
                match lower {
                    Some('l') => {
                        ws.active_pane().focus_location_entry();
                        return glib::Propagation::Stop;
                    }
                    Some('t') => {
                        ws.active_pane().new_tab_home();
                        return glib::Propagation::Stop;
                    }
                    Some('w') => {
                        ws.active_pane().close_active_tab();
                        return glib::Propagation::Stop;
                    }
                    Some('q') => {
                        ws.save_quit();
                        return glib::Propagation::Stop;
                    }
                    Some('f') => {
                        ws.active_pane().focus_filter_entry();
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        }
    }
}
