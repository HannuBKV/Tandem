//! Shared sidebar: places, bookmarks and mounted volumes.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gio::prelude::*;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::format;
use crate::window::WindowState;

pub struct Sidebar {
    pub root: gtk::Box,
    list: gtk::ListBox,
    window: Rc<WindowState>,
    rows: RefCell<Vec<(String, gtk::ListBoxRow)>>,
    place_ids: RefCell<Vec<String>>,
    hidden_place_ids: RefCell<Vec<String>>,
    vm: gio::VolumeMonitor,
    devices_expanded: Cell<bool>,
    hidden_places_expanded: Cell<bool>,
}

fn header_row(title: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.add_css_class("sidebar-heading");
    label.set_margin_start(12);
    label.set_margin_top(10);
    label.set_margin_bottom(4);
    let row = gtk::ListBoxRow::new();
    row.set_activatable(false);
    row.set_selectable(false);
    row.set_child(Some(&label));
    row
}

fn icon_name_from_gicon(icon: &gio::Icon) -> String {
    if let Ok(themed) = icon.clone().downcast::<gio::ThemedIcon>()
        && let Some(first) = themed.names().first()
        && !first.is_empty()
    {
        return first.to_string();
    }
    "drive-harddisk-symbolic".to_string()
}

impl Sidebar {
    pub fn new(window: Rc<WindowState>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("tandem-sidebar");
        root.set_size_request(160, -1);
        root.set_vexpand(true);

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_hexpand(true);
        scrolled.set_vexpand(true);
        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        list.set_selection_mode(gtk::SelectionMode::None);
        list.set_activate_on_single_click(true);
        scrolled.set_child(Some(&list));
        root.append(&scrolled);

        let sidebar = Rc::new(Sidebar {
            root,
            list,
            window,
            rows: RefCell::new(Vec::new()),
            place_ids: RefCell::new(Vec::new()),
            hidden_place_ids: RefCell::new(Vec::new()),
            vm: gio::VolumeMonitor::get(),
            devices_expanded: Cell::new(true),
            hidden_places_expanded: Cell::new(true),
        });
        {
            let weak = Rc::downgrade(&sidebar);
            sidebar.list.connect_row_activated(move |_list, row| {
                let Some(sidebar) = weak.upgrade() else {
                    return;
                };
                let uri = sidebar
                    .rows
                    .borrow()
                    .iter()
                    .find(|(_, r)| r.as_ptr() == row.as_ptr())
                    .map(|(uri, _)| uri.clone());
                if let Some(uri) = uri {
                    sidebar.window.navigate_active_uri(&uri);
                }
            });
        }
        {
            let weak = Rc::downgrade(&sidebar);
            let monitor = sidebar.vm.clone();
            monitor.connect_mount_added(move |_, _| {
                if let Some(s) = weak.upgrade() {
                    s.rebuild();
                }
            });
            let weak = Rc::downgrade(&sidebar);
            let monitor = sidebar.vm.clone();
            monitor.connect_mount_removed(move |_, _| {
                if let Some(s) = weak.upgrade() {
                    s.rebuild();
                }
            });
            let weak = Rc::downgrade(&sidebar);
            let monitor = sidebar.vm.clone();
            monitor.connect_mount_changed(move |_, _| {
                if let Some(s) = weak.upgrade() {
                    s.rebuild();
                }
            });
            let weak = Rc::downgrade(&sidebar);
            let monitor = sidebar.vm.clone();
            monitor.connect_volume_added(move |_, _| {
                if let Some(s) = weak.upgrade() {
                    s.rebuild();
                }
            });
            let weak = Rc::downgrade(&sidebar);
            let monitor = sidebar.vm.clone();
            monitor.connect_volume_removed(move |_, _| {
                if let Some(s) = weak.upgrade() {
                    s.rebuild();
                }
            });
            let weak = Rc::downgrade(&sidebar);
            let monitor = sidebar.vm.clone();
            monitor.connect_volume_changed(move |_, _| {
                if let Some(s) = weak.upgrade() {
                    s.rebuild();
                }
            });
        }
        sidebar.rebuild();
        sidebar
    }

    fn clear(&self) {
        self.list.remove_all();
        self.rows.borrow_mut().clear();
        self.place_ids.borrow_mut().clear();
        self.hidden_place_ids.borrow_mut().clear();
    }

    fn attach_place_menu(
        &self,
        row: &gtk::ListBoxRow,
        place_id: &str,
        label: &str,
        hidden_menu: bool,
    ) {
        let menu = gio::Menu::new();
        let action_name = if hidden_menu {
            "show-place"
        } else {
            "hide-place"
        };
        let item_label = if hidden_menu {
            format!("Show {label}")
        } else {
            format!("Hide {label}")
        };
        menu.append(Some(&item_label), Some(&format!("sidebar.{action_name}")));
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(row);
        popover.set_has_arrow(false);
        let group = gio::SimpleActionGroup::new();
        let action = gio::SimpleAction::new(action_name, None);
        let window = self.window.clone();
        let id = place_id.to_string();
        action.connect_activate(move |_, _| {
            if hidden_menu {
                window.show_place(&id);
            } else {
                window.hide_place(&id);
            }
        });
        group.add_action(&action);
        popover.insert_action_group("sidebar", Some(&group));
        let gesture = gtk::GestureClick::new();
        gesture.set_button(3);
        let popover_clone = popover.clone();
        gesture.connect_pressed(move |_, _, x, y| {
            let rect = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
            popover_clone.set_pointing_to(Some(&rect));
            popover_clone.popup();
        });
        row.add_controller(gesture);
    }

    fn attach_trash_menu(&self, row: &gtk::ListBoxRow) {
        let menu = gio::Menu::new();
        menu.append(Some("Empty Trash…"), Some("sidebar.empty-trash"));
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(row);
        popover.set_has_arrow(false);
        let group = gio::SimpleActionGroup::new();
        let empty = gio::SimpleAction::new("empty-trash", None);
        let window = self.window.clone();
        empty.connect_activate(move |_, _| {
            window.empty_trash_dialog();
        });
        group.add_action(&empty);
        popover.insert_action_group("sidebar", Some(&group));
        let gesture = gtk::GestureClick::new();
        gesture.set_button(3);
        let popover_clone = popover.clone();
        gesture.connect_pressed(move |_, _, x, y| {
            let rect = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
            popover_clone.set_pointing_to(Some(&rect));
            popover_clone.popup();
        });
        row.add_controller(gesture);
    }

    fn attach_bookmark_menu(&self, row: &gtk::ListBoxRow, uri: &str) {
        let menu = gio::Menu::new();
        menu.append(Some("Remove Bookmark"), Some("sidebar.remove"));
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(row);
        popover.set_has_arrow(false);
        let group = gio::SimpleActionGroup::new();
        let remove = gio::SimpleAction::new("remove", None);
        let uri_owned = uri.to_string();
        let window = self.window.clone();
        remove.connect_activate(move |_, _| {
            window.remove_bookmark_uri(&uri_owned);
        });
        group.add_action(&remove);
        popover.insert_action_group("sidebar", Some(&group));
        let gesture = gtk::GestureClick::new();
        gesture.set_button(3);
        let popover_clone = popover.clone();
        gesture.connect_pressed(move |_, _, x, y| {
            let rect = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
            popover_clone.set_pointing_to(Some(&rect));
            popover_clone.popup();
        });
        row.add_controller(gesture);
    }

    fn make_uri_row(&self, label: &str, icon_name: &str, uri: &str) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::new();
        row.set_activatable(true);
        let child = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        child.set_margin_start(10);
        child.set_margin_end(8);
        child.set_margin_top(5);
        child.set_margin_bottom(5);
        let icon = gtk::Image::from_icon_name(icon_name);
        icon.set_pixel_size(16);
        let text = gtk::Label::new(Some(label));
        text.set_xalign(0.0);
        text.set_hexpand(true);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        child.append(&icon);
        child.append(&text);
        row.set_child(Some(&child));
        if let Some(path) = gio::File::for_uri(uri).path() {
            row.set_tooltip_text(Some(&format::shorten_home(&path)));
        } else if !uri.is_empty() {
            row.set_tooltip_text(Some(uri));
        }
        row
    }

    fn add_uri_row(&self, label: &str, icon_name: &str, uri: &str, bookmark: bool) {
        let row = self.make_uri_row(label, icon_name, uri);
        if bookmark {
            self.attach_bookmark_menu(&row, uri);
        }
        self.list.append(&row);
        self.rows.borrow_mut().push((uri.to_string(), row));
    }

    fn add_place_row(&self, place_id: &str, label: &str, icon_name: &str, uri: &str) {
        let row = self.make_uri_row(label, icon_name, uri);
        if place_id == "trash" {
            self.attach_trash_menu(&row);
        } else {
            self.attach_place_menu(&row, place_id, label, false);
        }
        self.list.append(&row);
        self.place_ids.borrow_mut().push(place_id.to_string());
        self.rows.borrow_mut().push((uri.to_string(), row));
    }

    fn add_hidden_place_row(
        &self,
        place_id: &str,
        label: &str,
        icon_name: &str,
        uri: Option<&str>,
    ) {
        let uri_text = uri.unwrap_or("");
        let row = self.make_uri_row(label, icon_name, uri_text);
        row.add_css_class("hidden-place-row");
        if uri.is_none() {
            row.set_activatable(false);
        }
        let child = row
            .child()
            .and_then(|w| w.downcast::<gtk::Box>().ok())
            .expect("place row box");
        let show_btn = gtk::Button::with_label("Show");
        show_btn.add_css_class("flat");
        show_btn.add_css_class("caption");
        show_btn.set_valign(gtk::Align::Center);
        show_btn.set_tooltip_text(Some(&format!("Show {label} in Places")));
        let window = self.window.clone();
        let id = place_id.to_string();
        show_btn.connect_clicked(move |_| {
            window.show_place(&id);
        });
        child.append(&show_btn);
        self.attach_place_menu(&row, place_id, label, true);
        self.list.append(&row);
        if let Some(uri) = uri {
            self.rows.borrow_mut().push((uri.to_string(), row));
        }
    }

    pub fn visible_place_ids(&self) -> Vec<String> {
        self.place_ids.borrow().clone()
    }

    pub fn hidden_place_ids(&self) -> Vec<String> {
        self.hidden_place_ids.borrow().clone()
    }

    pub fn hidden_places_expanded(&self) -> bool {
        self.hidden_places_expanded.get()
    }

    pub fn set_hidden_places_expanded(self: &Rc<Self>, expanded: bool) {
        if self.hidden_places_expanded.get() != expanded {
            self.hidden_places_expanded.set(expanded);
            self.rebuild();
        }
    }

    fn add_header(&self, title: &str) {
        self.list.append(&header_row(title));
    }

    /// Section header with a disclosure arrow. Clicking it toggles the
    /// section (used for Devices).
    fn add_collapsible_header(&self, title: &str, expanded: bool, on_toggle: Rc<dyn Fn()>) {
        let row = gtk::ListBoxRow::new();
        row.set_activatable(false);
        row.set_selectable(false);
        let child = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        child.set_margin_start(10);
        child.set_margin_end(8);
        child.set_margin_top(10);
        child.set_margin_bottom(4);
        let arrow = gtk::Image::from_icon_name(if expanded {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        });
        arrow.set_pixel_size(12);
        arrow.add_css_class("dim-label");
        let label = gtk::Label::new(Some(title));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.add_css_class("sidebar-heading");
        child.append(&arrow);
        child.append(&label);
        let button = gtk::Button::new();
        button.set_child(Some(&child));
        button.add_css_class("flat");
        button.add_css_class("sidebar-section-header");
        button.set_tooltip_text(Some(if expanded {
            "Click to collapse"
        } else {
            "Click to expand"
        }));
        button.connect_clicked(move |_| on_toggle());
        row.set_child(Some(&button));
        self.list.append(&row);
    }

    pub fn rebuild(self: &Rc<Self>) {
        self.clear();
        // Places. Hidden places are remembered by stable id and shown in a
        // dimmed "Hidden Places" section where they can be restored.
        self.add_header("Places");
        let home = glib::home_dir();
        let hidden_ids: Vec<String> = self.window.settings.borrow().hidden_places.clone();
        let mut places: Vec<(&str, &str, &str, Option<String>)> = vec![(
            "home",
            "Home",
            "user-home-symbolic",
            Some(gio::File::for_path(&home).uri().to_string()),
        )];
        let specials = [
            (
                glib::UserDirectory::Documents,
                "documents",
                "Documents",
                "folder-documents-symbolic",
            ),
            (
                glib::UserDirectory::Downloads,
                "downloads",
                "Downloads",
                "folder-download-symbolic",
            ),
            (
                glib::UserDirectory::Music,
                "music",
                "Music",
                "folder-music-symbolic",
            ),
            (
                glib::UserDirectory::Pictures,
                "pictures",
                "Pictures",
                "folder-pictures-symbolic",
            ),
            (
                glib::UserDirectory::Videos,
                "videos",
                "Videos",
                "folder-videos-symbolic",
            ),
            (
                glib::UserDirectory::Desktop,
                "desktop",
                "Desktop",
                "user-desktop-symbolic",
            ),
            (
                glib::UserDirectory::Templates,
                "templates",
                "Templates",
                "folder-templates-symbolic",
            ),
            (
                glib::UserDirectory::PublicShare,
                "public",
                "Public",
                "folder-publicshare-symbolic",
            ),
        ];
        for (dir, id, label, icon) in specials {
            // Prefer the XDG user dir; fall back to the conventional folder
            // under $HOME when user-dirs.dirs is missing (fresh or isolated
            // XDG_CONFIG_HOME), so Downloads/Pictures/etc. always show up when
            // those folders exist.
            let resolved = glib::user_special_dir(dir)
                .filter(|p| p.is_dir())
                .or_else(|| {
                    let fallback = home.join(label);
                    if fallback.is_dir() {
                        Some(fallback)
                    } else {
                        None
                    }
                });
            let uri = resolved.map(|path| gio::File::for_path(&path).uri().to_string());
            places.push((id, label, icon, uri));
        }
        places.push((
            "trash",
            "Trash",
            "user-trash-symbolic",
            Some("trash:///".to_string()),
        ));
        for (id, label, icon, uri) in &places {
            if *id != "trash" && hidden_ids.iter().any(|hidden| hidden.as_str() == *id) {
                continue;
            }
            if let Some(uri) = uri {
                self.add_place_row(id, label, icon, uri);
            }
        }

        // Bookmarks.
        let bookmarks = self.window.settings.borrow().bookmarks.clone();
        if !bookmarks.is_empty() {
            self.add_header("Bookmarks");
            for uri in &bookmarks {
                let label = format::display_name_for_file(&gio::File::for_uri(uri));
                self.add_uri_row(&label, "folder-bookmark-symbolic", uri, true);
            }
        }

        // Mounted volumes (local drives plus remote GVFS mounts such as
        // sftp://, smb:// and dav://; archive mounts are internal to browsing).
        let mut volumes: Vec<(String, String, String, gio::Mount)> = Vec::new();
        for mount in self.vm.mounts() {
            let root = mount.root();
            let uri = root.uri().to_string();
            let scheme = root.uri_scheme().map(|s| s.to_string()).unwrap_or_default();
            let is_remote = matches!(
                scheme.as_str(),
                "sftp" | "smb" | "dav" | "davs" | "ftp" | "afp" | "nfs" | "network"
            );
            if scheme == "archive" {
                continue;
            }
            if !is_remote {
                let Some(path) = root.path() else { continue };
                if path == Path::new("/") {
                    continue;
                }
            }
            let volume = mount.volume();
            if !is_remote && volume.is_none() && mount.drive().is_none() {
                continue;
            }
            let label = match &volume {
                Some(v) => v.name().to_string(),
                None => mount.name().to_string(),
            };
            let icon = match &volume {
                Some(v) => icon_name_from_gicon(&v.symbolic_icon()),
                None if is_remote => "folder-remote-symbolic".to_string(),
                None => "drive-harddisk-symbolic".to_string(),
            };
            volumes.push((label, icon, uri, mount));
        }
        if !volumes.is_empty() {
            let expanded = self.devices_expanded.get();
            let weak = Rc::downgrade(self);
            let toggle: Rc<dyn Fn()> = Rc::new(move || {
                if let Some(sidebar) = weak.upgrade() {
                    sidebar
                        .devices_expanded
                        .set(!sidebar.devices_expanded.get());
                    sidebar.rebuild();
                }
            });
            self.add_collapsible_header("Devices", expanded, toggle);
            if expanded {
                for (label, icon, uri, mount) in volumes {
                    let row = self.build_volume_row(&label, &icon, &uri, &mount);
                    self.list.append(&row);
                    self.rows.borrow_mut().push((uri, row));
                }
            }
        }

        let hidden_places: Vec<&(&str, &str, &str, Option<String>)> = places
            .iter()
            .filter(|place| {
                place.0 != "trash" && hidden_ids.iter().any(|hidden| hidden.as_str() == place.0)
            })
            .collect();
        if !hidden_places.is_empty() {
            self.hidden_place_ids
                .borrow_mut()
                .extend(hidden_places.iter().map(|(id, _, _, _)| id.to_string()));
            let expanded = self.hidden_places_expanded.get();
            let weak = Rc::downgrade(self);
            let toggle: Rc<dyn Fn()> = Rc::new(move || {
                if let Some(sidebar) = weak.upgrade() {
                    sidebar.set_hidden_places_expanded(!sidebar.hidden_places_expanded());
                }
            });
            self.add_collapsible_header("Hidden Places", expanded, toggle);
            if expanded {
                for (id, label, icon, uri) in hidden_places {
                    self.add_hidden_place_row(id, label, icon, uri.as_deref());
                }
            }
        }
        self.update_active();
    }

    fn build_volume_row(
        &self,
        label: &str,
        icon_name: &str,
        uri: &str,
        mount: &gio::Mount,
    ) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::new();
        row.set_activatable(true);
        let child = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        child.set_margin_start(10);
        child.set_margin_end(6);
        child.set_margin_top(5);
        child.set_margin_bottom(5);
        let icon = gtk::Image::from_icon_name(icon_name);
        icon.set_pixel_size(16);
        let text = gtk::Label::new(Some(label));
        text.set_xalign(0.0);
        text.set_hexpand(true);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        child.append(&icon);
        child.append(&text);
        if mount.can_eject() || mount.can_unmount() {
            let eject = gtk::Button::from_icon_name("media-eject-symbolic");
            eject.add_css_class("flat");
            eject.add_css_class("circular");
            eject.set_tooltip_text(Some(if mount.can_eject() {
                "Eject"
            } else {
                "Unmount"
            }));
            let mount = mount.clone();
            let window = self.window.clone();
            eject.connect_clicked(move |_| {
                let window_clone = window.clone();
                let fail = move |err: glib::Error| {
                    window_clone.toast(&format!("Couldn't eject: {}", err.message()));
                };
                if mount.can_eject() {
                    mount.eject_with_operation(
                        gio::MountUnmountFlags::NONE,
                        None::<&gio::MountOperation>,
                        None::<&gio::Cancellable>,
                        move |res| {
                            if let Err(err) = res {
                                fail(err);
                            }
                        },
                    );
                } else {
                    mount.unmount_with_operation(
                        gio::MountUnmountFlags::NONE,
                        None::<&gio::MountOperation>,
                        None::<&gio::Cancellable>,
                        move |res| {
                            if let Err(err) = res {
                                fail(err);
                            }
                        },
                    );
                }
            });
            child.append(&eject);
        }
        row.set_child(Some(&child));
        if let Some(path) = gio::File::for_uri(uri).path() {
            row.set_tooltip_text(Some(&format::shorten_home(&path)));
        } else {
            row.set_tooltip_text(Some(uri));
        }
        row
    }

    pub fn update_active(&self) {
        let active_uri = self.window.active_browser().map(|b| b.uri());
        for (uri, row) in self.rows.borrow().iter() {
            if Some(uri) == active_uri.as_ref() {
                row.add_css_class("active-place");
            } else {
                row.remove_css_class("active-place");
            }
        }
    }
}
