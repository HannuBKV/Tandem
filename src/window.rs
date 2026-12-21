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

use crate::batch::{self, BatchRule, PlanIssue};
use crate::browser::Browser;
use crate::dialogs;
use crate::filter::SortKey;
use crate::format;
use crate::links::linked_target;
use crate::ops::{self, OpErrorKind};
use crate::pane::{Pane, TabWidget};
use crate::quickjump::{QuickItem, QuickSwitcher};
use crate::session::{self, Session, Settings, ViewMode, Workspace};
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
    pub quickjump: OnceCell<QuickSwitcher>,
    workspaces: RefCell<session::WorkspaceMap>,
    linked_tabs: RefCell<Option<LinkedTabs>>,
    link_sync_guard: Cell<bool>,
    recent_dirs: RefCell<Vec<PathBuf>>,
}

#[derive(Clone)]
struct LinkedTabs {
    a: std::rc::Weak<TabWidget>,
    b: std::rc::Weak<TabWidget>,
    root_a: PathBuf,
    root_b: PathBuf,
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
            quickjump: OnceCell::new(),
            workspaces: RefCell::new(session::load_workspaces()),
            linked_tabs: RefCell::new(None),
            link_sync_guard: Cell::new(false),
            recent_dirs: RefCell::new(Vec::new()),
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

        let _ = ws.quickjump.set(QuickSwitcher::new(&ws.toolbar));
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
        self.set_enabled("rename", local_dir && selection >= 1);
        self.set_enabled("batch-rename", local_dir && selection >= 2);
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
        self.set_enabled("search-contents", local_dir);
        self.set_enabled("reload", browser.is_some());
        self.set_enabled("jump-folder", browser.is_some());
        self.set_enabled("command-palette", true);
        self.set_enabled("connect-server", true);
        let tab_is_local = |t: &Option<Rc<TabWidget>>| -> bool {
            t.as_ref()
                .map(|t| t.browser.local_path().is_some())
                .unwrap_or(false)
        };
        let link_enabled = tandem && tab_is_local(&tab) && tab_is_local(&other.active_tab());
        self.set_enabled("link-tabs", link_enabled);
        self.set_bool_state("link-tabs", self.active_tab_linked());
        self.set_enabled("save-workspace", true);
        self.set_enabled("open-workspace", !self.workspaces.borrow().is_empty());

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
        simple_action!("jump-folder", WindowState::open_jump_folder);
        simple_action!("command-palette", WindowState::open_command_palette);
        simple_action!("search-contents", |ws| {
            if let Some(b) = ws.active_browser() {
                b.enter_content_search();
            }
        });
        simple_action!("reload", |ws| {
            if let Some(b) = ws.active_browser() {
                b.reload_or_remount();
            }
        });
        simple_action!("connect-server", WindowState::connect_server_dialog);
        simple_action!("batch-rename", WindowState::batch_rename_dialog);
        simple_action!("save-workspace", WindowState::save_workspace_dialog);
        simple_action!("open-workspace", WindowState::open_workspace_chooser);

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
        {
            let action = gio::SimpleAction::new_stateful("link-tabs", None, &false.to_variant());
            let ws = self.clone();
            action.connect_change_state(move |action, value| {
                let new_value = value.and_then(|v| v.get::<bool>()).unwrap_or(false);
                action.set_state(&new_value.to_variant());
                ws.set_tab_link(new_value);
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
        if infos.is_empty() {
            return;
        }
        if infos.len() > 1 {
            self.batch_rename_dialog();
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

    fn batch_rename_dialog(self: &Rc<Self>) {
        let Some(browser) = self.active_browser() else {
            return;
        };
        let Some(dir) = browser.local_path() else {
            self.toast("Batch rename works in local folders only");
            return;
        };
        let sources: Vec<PathBuf> = browser
            .selected_infos()
            .iter()
            .filter_map(|info| browser.file_for_info(info).and_then(|f| f.path()))
            .collect();
        if sources.len() < 2 {
            self.rename_dialog();
            return;
        }
        let count = sources.len();
        let folder_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string());

        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_margin_top(4);
        let mode = gtk::DropDown::from_strings(&["Name Pattern", "Find and Replace"]);
        mode.set_selected(0);
        content.append(&mode);

        let pattern_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let pattern_entry = gtk::Entry::new();
        pattern_entry.set_text("{name}");
        pattern_entry.set_placeholder_text(Some("{name}_{n}"));
        let pattern_hint = gtk::Label::new(Some(
            "Tokens: {name} original name without extension · {ext} extension · {n} counter. The extension is kept automatically unless {ext} is used.",
        ));
        pattern_hint.set_wrap(true);
        pattern_hint.set_xalign(0.0);
        pattern_hint.add_css_class("dim-label");
        pattern_hint.add_css_class("caption");
        pattern_box.append(&pattern_entry);
        pattern_box.append(&pattern_hint);
        content.append(&pattern_box);

        let replace_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        replace_box.set_visible(false);
        let find_entry = gtk::Entry::new();
        find_entry.set_placeholder_text(Some("Find (in the name; extension untouched)"));
        let replace_entry = gtk::Entry::new();
        replace_entry.set_placeholder_text(Some("Replace with"));
        replace_box.append(&find_entry);
        replace_box.append(&replace_entry);
        content.append(&replace_box);

        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.add_css_class("batch-preview");
        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_min_content_height(170);
        scrolled.set_max_content_height(240);
        scrolled.set_propagate_natural_height(true);
        scrolled.set_child(Some(&list));
        scrolled.add_css_class("batch-preview-frame");
        content.append(&scrolled);

        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        status.add_css_class("dim-label");
        content.append(&status);

        let dialog = libadwaita::AlertDialog::builder()
            .heading("Batch Rename")
            .body(format!(
                "Rename {count} selected items in “{folder_name}”. The list below updates before anything is changed."
            ))
            .extra_child(&content)
            .prefer_wide_layout(true)
            .build();
        dialog.add_response("cancel", "_Cancel");
        dialog.add_response("rename", "_Rename");
        dialog.set_response_appearance("rename", libadwaita::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("rename"));
        dialog.set_close_response("cancel");
        dialog.set_response_enabled("rename", false);

        let update: Rc<dyn Fn()> = {
            let sources = sources.clone();
            let dir = dir.clone();
            let dialog = dialog.clone();
            let pattern_entry = pattern_entry.clone();
            let find_entry = find_entry.clone();
            let replace_entry = replace_entry.clone();
            let mode = mode.clone();
            let list = list.clone();
            let status = status.clone();
            Rc::new(move || {
                let rule = if mode.selected() == 0 {
                    BatchRule::Pattern {
                        pattern: pattern_entry.text().to_string(),
                    }
                } else {
                    BatchRule::Replace {
                        find: find_entry.text().to_string(),
                        replace: replace_entry.text().to_string(),
                    }
                };
                let dir_for_exists = dir.clone();
                let items = batch::plan(&rule, &sources, move |name| {
                    dir_for_exists.join(name).symlink_metadata().is_ok()
                });
                while let Some(child) = list.first_child() {
                    list.remove(&child);
                }
                for (i, item) in items.iter().enumerate() {
                    if i >= 200 {
                        break;
                    }
                    let row = gtk::ListBoxRow::new();
                    row.set_activatable(false);
                    row.set_selectable(false);
                    let boxh = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    boxh.set_margin_top(3);
                    boxh.set_margin_bottom(3);
                    boxh.set_margin_start(8);
                    boxh.set_margin_end(8);
                    let old = gtk::Label::new(Some(&item.old_name));
                    old.set_xalign(0.0);
                    old.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                    old.set_hexpand(true);
                    let arrow = gtk::Label::new(Some("→"));
                    arrow.add_css_class("dim-label");
                    let new = gtk::Label::new(Some(&item.new_name));
                    new.set_xalign(0.0);
                    new.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                    new.set_hexpand(true);
                    match item.issue {
                        Some(PlanIssue::Unchanged) => {
                            old.add_css_class("dim-label");
                            new.add_css_class("dim-label");
                        }
                        Some(PlanIssue::InvalidName)
                        | Some(PlanIssue::Duplicate)
                        | Some(PlanIssue::Collision) => {
                            new.add_css_class("error");
                        }
                        None => {}
                    }
                    boxh.append(&old);
                    boxh.append(&arrow);
                    boxh.append(&new);
                    if let Some(issue) = item.issue {
                        let tag = match issue {
                            PlanIssue::Unchanged => "unchanged",
                            PlanIssue::InvalidName => "invalid name",
                            PlanIssue::Duplicate => "duplicate",
                            PlanIssue::Collision => "already exists",
                        };
                        let label = gtk::Label::new(Some(tag));
                        label.add_css_class("caption");
                        if issue == PlanIssue::Unchanged {
                            label.add_css_class("dim-label");
                        } else {
                            label.add_css_class("error");
                        }
                        boxh.append(&label);
                    }
                    row.set_child(Some(&boxh));
                    list.append(&row);
                }
                let all_errors = items.iter().filter(|i| i.has_error()).count();
                let changes = items.iter().filter(|i| i.issue.is_none()).count();
                let label = if all_errors > 0 {
                    format!(
                        "{all_errors} conflict{} need attention — rename disabled",
                        if all_errors == 1 { "" } else { "s" }
                    )
                } else if changes == 0 {
                    "Nothing to rename yet".to_string()
                } else {
                    format!(
                        "{changes} file{} will be renamed",
                        if changes == 1 { "" } else { "s" }
                    )
                };
                status.set_text(&label);
                if all_errors > 0 {
                    status.add_css_class("error");
                } else {
                    status.remove_css_class("error");
                }
                dialog.set_response_enabled("rename", all_errors == 0 && changes > 0);
                dialog.set_response_label(
                    "rename",
                    &format!(
                        "_Rename {} File{}",
                        changes,
                        if changes == 1 { "" } else { "s" }
                    ),
                );
            })
        };

        {
            let update = update.clone();
            let pattern_box = pattern_box.clone();
            let replace_box = replace_box.clone();
            mode.connect_selected_notify(move |mode| {
                let is_pattern = mode.selected() == 0;
                pattern_box.set_visible(is_pattern);
                replace_box.set_visible(!is_pattern);
                update();
            });
        }
        for entry in [&pattern_entry, &find_entry, &replace_entry] {
            let update = update.clone();
            entry.connect_changed(move |_| update());
        }

        {
            let ws = self.clone();
            let browser = browser.clone();
            let dir = dir.clone();
            let sources = sources.clone();
            let mode = mode.clone();
            let pattern_entry = pattern_entry.clone();
            let find_entry = find_entry.clone();
            let replace_entry = replace_entry.clone();
            dialog.choose(
                Some(&self.window),
                None::<&gio::Cancellable>,
                move |response| {
                    if response.as_str() != "rename" {
                        return;
                    }
                    let rule = if mode.selected() == 0 {
                        BatchRule::Pattern {
                            pattern: pattern_entry.text().to_string(),
                        }
                    } else {
                        BatchRule::Replace {
                            find: find_entry.text().to_string(),
                            replace: replace_entry.text().to_string(),
                        }
                    };
                    let dir_for_exists = dir.clone();
                    let items = batch::plan(&rule, &sources, |name| {
                        dir_for_exists.join(name).symlink_metadata().is_ok()
                    });
                    if batch::has_errors(&items) {
                        return;
                    }
                    let changes = batch::changes(&items);
                    if changes.is_empty() {
                        return;
                    }
                    let n = changes.len();
                    match ops::batch_rename(&changes) {
                        Ok(paths) => {
                            ws.toast(&format!(
                                "Renamed {n} file{}",
                                if n == 1 { "" } else { "s" }
                            ));
                            if let Some(first) = paths.first() {
                                browser.reveal_path(first);
                            }
                        }
                        Err(err) => ws.error_dialog("Couldn't Batch Rename", &err.message),
                    }
                },
            );
        }
        update();
    }

    pub fn quickjump_is_open(&self) -> bool {
        self.quickjump.get().map(|q| q.is_open()).unwrap_or(false)
    }

    pub fn open_jump_folder(self: &Rc<Self>) {
        let Some(q) = self.quickjump.get().cloned() else {
            return;
        };
        // (path, subtitle, extra keywords)
        let mut entries: Vec<(PathBuf, String, &'static str)> = Vec::new();
        for dir in self.recent_dirs.borrow().iter() {
            entries.push((
                dir.clone(),
                format!("Recent · {}", format::shorten_home(dir)),
                "recent visited",
            ));
        }
        for bookmark in self.settings.borrow().bookmarks.iter() {
            if let Some(path) = gio::File::for_uri(bookmark).path() {
                entries.push((
                    path.clone(),
                    format!("Bookmark · {}", format::shorten_home(&path)),
                    "bookmark favorite",
                ));
            }
        }
        for (label, udir) in [
            ("Home", None),
            ("Documents", Some(glib::UserDirectory::Documents)),
            ("Downloads", Some(glib::UserDirectory::Downloads)),
            ("Pictures", Some(glib::UserDirectory::Pictures)),
            ("Music", Some(glib::UserDirectory::Music)),
            ("Videos", Some(glib::UserDirectory::Videos)),
            ("Desktop", Some(glib::UserDirectory::Desktop)),
        ] {
            let dir = match udir {
                Some(u) => glib::user_special_dir(u),
                None => Some(glib::home_dir()),
            };
            if let Some(dir) = dir
                && dir.is_dir()
            {
                entries.push((dir, format!("Place · {label}"), "place home folder"));
            }
        }
        if let Some(current) = self.active_browser().and_then(|b| b.local_path()) {
            // Ancestors.
            let mut parent = current.parent().map(|p| p.to_path_buf());
            let mut guard = 0;
            while let Some(dir) = parent {
                entries.push((
                    dir.clone(),
                    "Parent folder".to_string(),
                    "parent up ancestor",
                ));
                if dir == glib::home_dir() || dir.parent().is_none() || guard > 20 {
                    break;
                }
                parent = dir.parent().map(|p| p.to_path_buf());
                guard += 1;
            }
            // Immediate subfolders.
            if let Ok(read) = std::fs::read_dir(&current) {
                let mut subs: Vec<PathBuf> = read
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                subs.sort();
                let remaining = 250usize.saturating_sub(entries.len());
                for dir in subs.into_iter().take(remaining) {
                    entries.push((
                        dir,
                        format!("Subfolder of {}", format::shorten_home(&current)),
                        "subfolder child",
                    ));
                }
            }
        }
        let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        let mut items: Vec<QuickItem> = Vec::new();
        for (dir, subtitle, keywords) in entries {
            if !seen.insert(dir.clone()) {
                continue;
            }
            let title = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/".to_string());
            let icon = if dir == glib::home_dir() {
                "user-home-symbolic"
            } else {
                "folder-symbolic"
            };
            let ws = self.clone();
            let uri = gio::File::for_path(&dir).uri().to_string();
            items.push(QuickItem {
                title,
                subtitle,
                icon: icon.to_string(),
                keywords: format!("{keywords} folder dir"),
                action: Rc::new(move || ws.navigate_active_uri(&uri)),
            });
        }
        q.open(items, "Jump to folder — type a name or path…");
    }

    pub fn open_command_palette(self: &Rc<Self>) {
        let Some(q) = self.quickjump.get().cloned() else {
            return;
        };
        let mut items: Vec<QuickItem> = Vec::new();
        macro_rules! push_cmd {
            ($title:expr, $sub:expr, $icon:expr, $kw:expr, |$w:ident| $body:expr) => {{
                let $w = self.clone();
                items.push(QuickItem {
                    title: $title.to_string(),
                    subtitle: $sub.to_string(),
                    icon: $icon.to_string(),
                    keywords: $kw.to_string(),
                    action: Rc::new(move || $body),
                });
            }};
        }
        push_cmd!(
            "New Tab",
            "Open a new tab in the active pane",
            "tab-new-symbolic",
            "tab create",
            |w| w.active_pane().new_tab_home()
        );
        push_cmd!(
            "New Folder…",
            "Create a folder in the current folder",
            "folder-new-symbolic",
            "mkdir create",
            |w| w.new_folder_dialog()
        );
        push_cmd!(
            "Jump to Folder…",
            "Quickly go to a known or nearby folder",
            "folder-symbolic",
            "goto location recent",
            |w| w.open_jump_folder()
        );
        push_cmd!(
            "Search File Contents…",
            "Ripgrep search in the current folder",
            "system-search-symbolic",
            "ripgrep grep find text",
            |w| {
                if let Some(b) = w.active_browser() {
                    b.enter_content_search();
                }
            }
        );
        push_cmd!(
            "Rename…",
            "Rename the selection (F2)",
            "edit-rename-symbolic",
            "rename",
            |w| w.rename_dialog()
        );
        push_cmd!(
            "Batch Rename…",
            "Rename selected files with a live preview",
            "edit-rename-symbolic",
            "rename batch pattern replace",
            |w| w.batch_rename_dialog()
        );
        push_cmd!(
            "Move to Trash",
            "Trash the selected items",
            "user-trash-symbolic",
            "delete trash",
            |w| w.trash_selection()
        );
        push_cmd!(
            "Copy to Other Pane",
            "Copy selection to the opposite pane (F5)",
            "edit-copy-symbolic",
            "copy transfer",
            |w| w.transfer_selection(OpKind::Copy)
        );
        push_cmd!(
            "Move to Other Pane",
            "Move selection to the opposite pane (F6)",
            "go-jump-symbolic",
            "move transfer",
            |w| w.transfer_selection(OpKind::Move)
        );
        push_cmd!(
            "Link / Unlink Tabs",
            "Mirror relative navigation between pane tabs",
            "link-symbolic",
            "link tabs sync",
            |w| w.toggle_tab_link()
        );
        push_cmd!(
            "Toggle Hidden Files",
            "Show or hide dotfiles (Ctrl+H)",
            "view-reveal-symbolic",
            "hidden dotfiles",
            |w| {
                let v = !w.settings.borrow().show_hidden;
                w.set_show_hidden(v);
            }
        );
        push_cmd!(
            "Show / Hide Sidebar",
            "Toggle the sidebar (F9)",
            "sidebar-show-symbolic",
            "sidebar places",
            |w| {
                let v = !w.settings.borrow().sidebar_visible;
                w.set_sidebar_visible(v);
            }
        );
        push_cmd!(
            "Toggle Tandem Two-Pane Mode",
            "Switch between two panes and one column (F8)",
            "view-dual-symbolic",
            "tandem panes single column",
            |w| w.toggle_tandem()
        );
        push_cmd!(
            "List View",
            "Show files as a list (Ctrl+1)",
            "view-list-symbolic",
            "view list",
            |w| {
                if let Some(b) = w.active_browser() {
                    b.set_view_mode(ViewMode::List);
                    b.focus_view();
                }
            }
        );
        push_cmd!(
            "Grid View",
            "Show files as icons (Ctrl+2)",
            "view-grid-symbolic",
            "view grid icons",
            |w| {
                if let Some(b) = w.active_browser() {
                    b.set_view_mode(ViewMode::Grid);
                    b.focus_view();
                }
            }
        );
        for (key, label) in [
            (SortKey::Name, "Sort by Name"),
            (SortKey::Size, "Sort by Size"),
            (SortKey::Modified, "Sort by Modified"),
            (SortKey::Type, "Sort by Type"),
        ] {
            let w = self.clone();
            items.push(QuickItem {
                title: label.to_string(),
                subtitle: "Change the sort order".to_string(),
                icon: "view-sort-ascending-symbolic".to_string(),
                keywords: "sort order".to_string(),
                action: Rc::new(move || {
                    if let Some(b) = w.active_browser() {
                        b.set_sort_key(key);
                        b.focus_view();
                    }
                }),
            });
        }
        push_cmd!(
            "Toggle Folders First",
            "Keep folders at the top",
            "view-sort-descending-symbolic",
            "sort folders first",
            |w| {
                if let Some(b) = w.active_browser() {
                    let v = !b.sort_spec().folders_first;
                    b.set_folders_first(v);
                    b.focus_view();
                }
            }
        );
        push_cmd!(
            "Toggle Descending Sort",
            "Reverse the sort direction",
            "view-sort-descending-symbolic",
            "sort reverse descending",
            |w| {
                if let Some(b) = w.active_browser() {
                    let v = !b.sort_spec().ascending;
                    b.set_sort_ascending(v);
                    b.focus_view();
                }
            }
        );
        push_cmd!(
            "Toggle Preview",
            "Show or hide the preview panel (Space)",
            "preview-symbolic",
            "preview panel image",
            |w| {
                if let Some(b) = w.active_browser() {
                    b.toggle_preview();
                }
            }
        );
        push_cmd!(
            "Toggle Terminal",
            "Show or hide the terminal (F4)",
            "utilities-terminal-symbolic",
            "terminal shell",
            |w| w.active_pane().toggle_terminal()
        );
        push_cmd!(
            "Bookmark This Folder",
            "Add the current folder to the sidebar",
            "bookmark-new-symbolic",
            "bookmark favorite",
            |w| w.add_bookmark_active()
        );
        push_cmd!(
            "Remove Bookmark",
            "Remove the current folder bookmark",
            "user-bookmarks-symbolic",
            "bookmark remove",
            |w| w.remove_bookmark_active()
        );
        push_cmd!(
            "Reload Folder",
            "Reload or reconnect the current folder (Ctrl+R)",
            "view-refresh-symbolic",
            "refresh reload retry",
            |w| {
                if let Some(b) = w.active_browser() {
                    b.reload_or_remount();
                }
            }
        );
        push_cmd!(
            "Connect to Server…",
            "Mount SFTP, SMB or WebDAV through GVFS",
            "network-server-symbolic",
            "remote sftp smb webdav dav mount server",
            |w| w.connect_server_dialog()
        );
        push_cmd!(
            "Save Workspace…",
            "Remember the current tabs and split",
            "document-save-symbolic",
            "workspace save layout",
            |w| w.save_workspace_dialog()
        );
        push_cmd!(
            "Open Workspace…",
            "Restore a saved workspace",
            "folder-open-symbolic",
            "workspace open restore layout",
            |w| w.open_workspace_chooser()
        );
        let saved: Vec<String> = self.workspaces.borrow().keys().cloned().collect();
        for name in saved {
            let w = self.clone();
            let name2 = name.clone();
            let subtitle = self
                .workspaces
                .borrow()
                .get(&name)
                .map(|ws| self.workspace_summary(ws))
                .unwrap_or_default();
            items.push(QuickItem {
                title: format!("Open Workspace: {name}"),
                subtitle,
                icon: "folder-symbolic".to_string(),
                keywords: "workspace layout".to_string(),
                action: Rc::new(move || w.apply_workspace_named(&name2)),
            });
        }
        push_cmd!(
            "Keyboard Shortcuts",
            "Show all shortcuts",
            "input-keyboard-symbolic",
            "help shortcuts keys",
            |w| dialogs::show_shortcuts(&w)
        );
        push_cmd!(
            "About Tandem",
            "About this app",
            "help-about-symbolic",
            "about version",
            |w| dialogs::show_about(&w)
        );
        push_cmd!(
            "Quit Tandem",
            "Save the session and close",
            "application-exit-symbolic",
            "quit exit close",
            |w| w.save_quit()
        );
        q.open(items, "Run a command…");
    }

    pub fn connect_server_dialog(self: &Rc<Self>) {
        let ws = self.clone();
        dialogs::text_entry_dialog(
            self,
            "Connect to Server",
            "_Connect",
            "sftp://",
            false,
            |text| {
                let t = text.trim();
                t.contains("://")
                    && matches!(
                        t.split("://").next().unwrap_or(""),
                        "sftp" | "smb" | "dav" | "davs" | "ftp" | "afp" | "nfs"
                    )
            },
            move |uri| {
                ws.navigate_active_uri(uri.trim());
            },
        );
    }

    // ---- Workspaces -------------------------------------------------------

    pub fn save_workspace_named(self: &Rc<Self>, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let session = self.build_session();
        let workspace = Workspace {
            panes: session.panes.clone(),
            active_pane: session.active_pane,
            pane_position: Some(self.paned.position()),
        };
        {
            let mut map = self.workspaces.borrow_mut();
            map.insert(name.to_string(), workspace);
            if let Err(err) = session::save_workspaces(&map) {
                self.toast(&format!("Couldn't save workspace: {err}"));
                return;
            }
        }
        self.toast(&format!("Saved workspace “{name}”"));
        self.update_actions();
    }

    pub fn save_workspace_dialog(self: &Rc<Self>) {
        let ws = self.clone();
        dialogs::text_entry_dialog(
            self,
            "Save Workspace",
            "_Save",
            "Workspace",
            false,
            |name| {
                let t = name.trim();
                !t.is_empty() && t.len() <= 60 && !t.contains('/')
            },
            move |name| {
                let name = name.trim().to_string();
                if name.is_empty() {
                    return;
                }
                if ws.workspaces.borrow().contains_key(&name) {
                    let ws2 = ws.clone();
                    let name2 = name.clone();
                    dialogs::confirm_dialog(
                        &ws,
                        "Replace Workspace?",
                        &format!(
                            "A workspace named “{name}” already exists. Saving replaces its tabs and split."
                        ),
                        "_Replace",
                        true,
                        move || ws2.save_workspace_named(&name2),
                    );
                } else {
                    ws.save_workspace_named(&name);
                }
            },
        );
    }

    pub fn workspace_names(&self) -> Vec<String> {
        self.workspaces.borrow().keys().cloned().collect()
    }

    pub fn workspace_summary(&self, workspace: &Workspace) -> String {
        let mut names: Vec<String> = Vec::new();
        let mut tabs_total = 0usize;
        for pane in &workspace.panes {
            tabs_total += pane.tabs.len();
            let loc = pane
                .tabs
                .get(pane.active_tab.min(pane.tabs.len().saturating_sub(1)))
                .map(|t| t.location.clone());
            names.push(match loc {
                Some(uri) => format::display_name_for_file(&gio::File::for_uri(&uri)),
                None => "Home".to_string(),
            });
        }
        format!(
            "{}  ⇄  {} · {} tab{}",
            names[0],
            names[1],
            tabs_total,
            if tabs_total == 1 { "" } else { "s" }
        )
    }

    pub fn apply_workspace_named(self: &Rc<Self>, name: &str) {
        let Some(workspace) = self.workspaces.borrow().get(name).cloned() else {
            self.toast(&format!("Workspace “{name}” not found"));
            return;
        };
        if !self.settings.borrow().tandem {
            self.set_tandem(true);
        }
        let pane0 = self.pane(0);
        let pane1 = self.pane(1);
        pane0.apply_tabs(&workspace.panes[0]);
        pane1.apply_tabs(&workspace.panes[1]);
        self.set_active_pane(workspace.active_pane.min(1));
        if let Some(pos) = workspace.pane_position {
            let weak = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(ws) = weak.upgrade() {
                    let width = ws.paned.width();
                    if width > 0 && pos > 100 && pos < width - 100 {
                        ws.paned.set_position(pos);
                    }
                }
            });
        }
        if let Some(b) = self.active_browser() {
            b.focus_view();
        }
        self.toast(&format!("Opened workspace “{name}”"));
        self.update_actions();
    }

    pub fn open_workspace_chooser(self: &Rc<Self>) {
        let Some(q) = self.quickjump.get().cloned() else {
            return;
        };
        let entries: Vec<(String, Workspace)> = self
            .workspaces
            .borrow()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if entries.is_empty() {
            self.toast("No saved workspaces yet — use Save Workspace first");
            return;
        }
        let items: Vec<QuickItem> = entries
            .into_iter()
            .map(|(name, ws_data)| {
                let ws = self.clone();
                let name2 = name.clone();
                QuickItem {
                    subtitle: self.workspace_summary(&ws_data),
                    title: name,
                    icon: "folder-symbolic".to_string(),
                    keywords: "workspace layout open restore".to_string(),
                    action: Rc::new(move || ws.apply_workspace_named(&name2)),
                }
            })
            .collect();
        q.open(items, "Open workspace…");
    }

    // ---- Linked tabs ------------------------------------------------------

    pub fn active_tab_linked(&self) -> bool {
        let Some(tab) = self.active_tab() else {
            return false;
        };
        let Some(link) = self.linked_tabs.borrow().clone() else {
            return false;
        };
        let is_tab = |w: &std::rc::Weak<TabWidget>| {
            w.upgrade().map(|t| Rc::ptr_eq(&t, &tab)).unwrap_or(false)
        };
        is_tab(&link.a) || is_tab(&link.b)
    }

    pub fn set_tab_link(self: &Rc<Self>, on: bool) {
        if !on {
            self.unlink_tabs(None);
            return;
        }
        if !self.settings.borrow().tandem {
            self.toast("Linked tabs need two panes — turn Tandem on first");
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let other_pane = self.pane(1 - self.active_pane.get().min(1));
        let Some(other) = other_pane.active_tab() else {
            return;
        };
        if Rc::ptr_eq(&tab, &other) || self.active_tab_linked() {
            return;
        }
        let (Some(root_a), Some(root_b)) = (tab.browser.local_path(), other.browser.local_path())
        else {
            self.toast("Linked tabs work with local folders only");
            return;
        };
        self.unlink_tabs(None);
        for page_tab in [&tab, &other] {
            if let Some(page) = page_tab.page.borrow().as_ref() {
                page.set_indicator_icon(Some(&gio::ThemedIcon::new("link-symbolic")));
                page.set_indicator_tooltip("Linked with the other pane");
            }
        }
        *self.linked_tabs.borrow_mut() = Some(LinkedTabs {
            a: Rc::downgrade(&tab),
            b: Rc::downgrade(&other),
            root_a,
            root_b,
        });
        self.toast(&format!(
            "Linked “{}” ⟷ “{}” — navigation mirrors relative paths",
            tab.browser.display_name(),
            other.browser.display_name()
        ));
        self.update_actions();
    }

    pub fn toggle_tab_link(self: &Rc<Self>) {
        self.set_tab_link(!self.active_tab_linked());
    }

    pub fn unlink_tabs(self: &Rc<Self>, reason: Option<&str>) {
        let Some(link) = self.linked_tabs.borrow_mut().take() else {
            return;
        };
        for weak in [link.a, link.b] {
            if let Some(tab) = weak.upgrade()
                && let Some(page) = tab.page.borrow().as_ref()
            {
                page.set_indicator_icon(None::<&gio::ThemedIcon>);
                page.set_indicator_tooltip("");
            }
        }
        if let Some(reason) = reason {
            self.toast(reason);
        }
        self.update_actions();
    }

    pub fn tab_closing(self: &Rc<Self>, tab: &Rc<TabWidget>) {
        let involves = {
            let link = self.linked_tabs.borrow();
            match link.as_ref() {
                Some(link) => {
                    let is_tab = |w: &std::rc::Weak<TabWidget>| {
                        w.upgrade().map(|t| Rc::ptr_eq(&t, tab)).unwrap_or(false)
                    };
                    is_tab(&link.a) || is_tab(&link.b)
                }
                None => false,
            }
        };
        if involves {
            self.unlink_tabs(None);
        }
    }

    pub fn record_recent(&self, file: &gio::File) {
        if let Some(path) = file.path()
            && path.is_dir()
        {
            let mut recent = self.recent_dirs.borrow_mut();
            recent.retain(|p| p != &path);
            recent.insert(0, path);
            recent.truncate(30);
        }
    }

    /// Called by a browser after navigating. Records recent folders and, when
    /// the browser's tab is linked, mirrors the relative path in its partner.
    pub fn on_browser_navigated(self: &Rc<Self>, browser: &Rc<Browser>, target: &gio::File) {
        self.record_recent(target);
        if self.link_sync_guard.get() {
            return;
        }
        let Some(link) = self.linked_tabs.borrow().clone() else {
            return;
        };
        let (Some(a), Some(b)) = (link.a.upgrade(), link.b.upgrade()) else {
            self.unlink_tabs(None);
            return;
        };
        let (this_root, other, other_root) = if Rc::ptr_eq(&a.browser, browser) {
            (link.root_a.as_path(), b.clone(), link.root_b.as_path())
        } else if Rc::ptr_eq(&b.browser, browser) {
            (link.root_b.as_path(), a.clone(), link.root_a.as_path())
        } else {
            return;
        };
        let Some(target_path) = target.path() else {
            self.unlink_tabs(Some("Tabs unlinked — the folder left local storage"));
            return;
        };
        match linked_target(this_root, other_root, &target_path) {
            Some(dest) => {
                let dest_file = gio::File::for_path(&dest);
                if other.browser.uri() != dest_file.uri().as_str() {
                    if dest.is_dir() {
                        self.link_sync_guard.set(true);
                        other.browser.navigate_file(dest_file, false);
                        self.link_sync_guard.set(false);
                    } else {
                        self.toast(&format!(
                            "Linked folder not found: {}",
                            format::shorten_home(&dest)
                        ));
                    }
                }
            }
            None => {
                self.unlink_tabs(Some("Tabs unlinked — navigation left the linked folder"));
            }
        }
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
                    Some('l') if shift => {
                        ws.open_jump_folder();
                        return glib::Propagation::Stop;
                    }
                    Some('f') if shift => {
                        if let Some(b) = ws.active_browser() {
                            b.enter_content_search();
                        }
                        return glib::Propagation::Stop;
                    }
                    Some('p') if shift => {
                        ws.open_command_palette();
                        return glib::Propagation::Stop;
                    }
                    Some('r') => {
                        if let Some(b) = ws.active_browser() {
                            b.reload_or_remount();
                        }
                        return glib::Propagation::Stop;
                    }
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
            if ws.quickjump_is_open() {
                return glib::Propagation::Proceed;
            }
            if key == gdk::Key::Escape
                && !ctrl
                && !alt
                && let Some(b) = ws.active_browser()
                && b.search_active()
            {
                b.exit_search();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::F8 && !ctrl && !alt {
                ws.toggle_tandem();
                return glib::Propagation::Stop;
            }
            if ctrl && !alt {
                match lower {
                    Some('l') if shift => {
                        ws.open_jump_folder();
                        return glib::Propagation::Stop;
                    }
                    Some('f') if shift => {
                        if let Some(b) = ws.active_browser() {
                            b.enter_content_search();
                        }
                        return glib::Propagation::Stop;
                    }
                    Some('p') if shift => {
                        ws.open_command_palette();
                        return glib::Propagation::Stop;
                    }
                    Some('r') => {
                        if let Some(b) = ws.active_browser() {
                            b.reload_or_remount();
                        }
                        return glib::Propagation::Stop;
                    }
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
