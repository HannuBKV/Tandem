//! Gio::Menu models for the header bar menu and the per-pane menu.

fn item(label: &str, action: &str, target: Option<&glib::Variant>) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), target);
    item
}

fn str_target(value: &str) -> glib::Variant {
    glib::Variant::from(value.to_string())
}

fn section(name: Option<&str>, items: Vec<gio::MenuItem>) -> gio::Menu {
    let menu = gio::Menu::new();
    for item in items {
        menu.append_item(&item);
    }
    if name.is_some() {
        // Section labels are attached by the caller through a wrapper menu.
    }
    menu
}

fn append_section(parent: &gio::Menu, label: Option<&str>, menu: &gio::Menu) {
    parent.append_section(label, menu);
}

/// Context menu shown when right-clicking empty space in the file view.
pub fn background_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append(Some("New _Folder…"), Some("win.new-folder"));
    menu.append(Some("New _File…"), Some("win.new-file"));
    menu
}

/// Menu shown from the hamburger button in each pane toolbar.
pub fn pane_menu() -> gio::Menu {
    let menu = gio::Menu::new();

    append_section(
        &menu,
        None,
        &section(
            None,
            vec![
                item("New _Tab", "win.new-tab", None),
                item("New _Folder…", "win.new-folder", None),
                item("New _File…", "win.new-file", None),
                item("_Rename…", "win.rename", None),
                item("_Batch Rename…", "win.batch-rename", None),
                item("_Undo Last Action", "win.undo", None),
                item("Move to _Trash", "win.trash", None),
                item("Copy to Other Pane", "win.copy-other", None),
                item("Move to Other Pane", "win.move-other", None),
                item("_Link / Unlink Tabs", "win.link-tabs", None),
            ],
        ),
    );
    append_section(
        &menu,
        None,
        &section(
            None,
            vec![
                item("_Jump to Folder…", "win.jump-folder", None),
                item("Search File _Contents…", "win.search-contents", None),
                item("_Command Palette", "win.command-palette", None),
                item("_Reload Folder", "win.reload", None),
                item("Connect to _Server…", "win.connect-server", None),
            ],
        ),
    );
    append_section(
        &menu,
        Some("Tools"),
        &section(
            None,
            vec![
                item("One-Way _Sync to Other Pane…", "win.sync-folder", None),
                item("Find _Duplicates…", "win.find-duplicates", None),
                item("Show SHA-256 _Checksum…", "win.checksum", None),
                item("Flat Recursive View", "win.flat-view", None),
                item("Vim Navigation", "win.vim-navigation", None),
                item("_Custom Actions…", "win.custom-actions-edit", None),
                item("_Run Custom Action…", "win.custom-actions-run", None),
                item("Customize _Shortcuts…", "win.customize-shortcuts", None),
            ],
        ),
    );
    append_section(
        &menu,
        Some("Project"),
        &section(
            None,
            vec![
                item("Project _Actions…", "win.project-actions", None),
                item("Launch _Hermes Here", "win.launch-hermes", None),
            ],
        ),
    );
    append_section(
        &menu,
        Some("Sort by"),
        &section(
            None,
            vec![
                item("_Name", "win.sort-key", Some(&str_target("name"))),
                item("_Size", "win.sort-key", Some(&str_target("size"))),
                item("_Modified", "win.sort-key", Some(&str_target("modified"))),
                item("_Type", "win.sort-key", Some(&str_target("type"))),
                item("Folders First", "win.folders-first", None),
                item("Descending", "win.sort-reverse", None),
            ],
        ),
    );
    append_section(
        &menu,
        Some("View"),
        &section(
            None,
            vec![
                item("List View", "win.view-mode", Some(&str_target("list"))),
                item("Grid View", "win.view-mode", Some(&str_target("grid"))),
                item("Show Preview", "win.toggle-preview", None),
                item("Terminal", "win.toggle-terminal", None),
                item("Pin Tab", "win.pin-tab", None),
            ],
        ),
    );
    menu
}

/// Menu shown from the main header bar menu button.
pub fn main_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    append_section(
        &menu,
        None,
        &section(
            None,
            vec![
                item("New _Tab", "win.new-tab", None),
                item("New _Folder…", "win.new-folder", None),
                item("New _File…", "win.new-file", None),
                item("_Batch Rename…", "win.batch-rename", None),
                item("_Undo Last Action", "win.undo", None),
                item("Open _Terminal", "win.toggle-terminal", None),
            ],
        ),
    );
    append_section(
        &menu,
        Some("Tools"),
        &section(
            None,
            vec![
                item("One-Way _Sync to Other Pane…", "win.sync-folder", None),
                item("Find _Duplicates…", "win.find-duplicates", None),
                item("Show SHA-256 _Checksum…", "win.checksum", None),
                item("Flat Recursive View", "win.flat-view", None),
                item("Vim Navigation", "win.vim-navigation", None),
                item("_Custom Actions…", "win.custom-actions-edit", None),
                item("_Run Custom Action…", "win.custom-actions-run", None),
                item("Customize _Shortcuts…", "win.customize-shortcuts", None),
            ],
        ),
    );
    append_section(
        &menu,
        Some("Project"),
        &section(
            None,
            vec![
                item("Project _Actions…", "win.project-actions", None),
                item("Launch _Hermes Here", "win.launch-hermes", None),
            ],
        ),
    );
    append_section(
        &menu,
        None,
        &section(
            None,
            vec![
                item("_Jump to Folder…", "win.jump-folder", None),
                item("Search File _Contents…", "win.search-contents", None),
                item("_Command Palette", "win.command-palette", None),
                item("_Reload Folder", "win.reload", None),
                item("Connect to _Server…", "win.connect-server", None),
            ],
        ),
    );
    append_section(
        &menu,
        Some("Workspaces"),
        &section(
            None,
            vec![
                item("_Save Workspace…", "win.save-workspace", None),
                item("_Open Workspace…", "win.open-workspace", None),
            ],
        ),
    );
    append_section(
        &menu,
        None,
        &section(
            None,
            vec![
                item("Bookmark This Folder", "win.bookmark-add", None),
                item("Remove Bookmark", "win.bookmark-remove", None),
                item("Show Hidden Files", "win.toggle-hidden", None),
                item("Show Sidebar", "win.toggle-sidebar", None),
                item("Tandem View (Two Panes)", "win.toggle-tandem", None),
                item("Link / Unlink Tabs", "win.link-tabs", None),
            ],
        ),
    );
    append_section(
        &menu,
        None,
        &section(
            None,
            vec![
                item("List View", "win.view-mode", Some(&str_target("list"))),
                item("Grid View", "win.view-mode", Some(&str_target("grid"))),
            ],
        ),
    );
    append_section(
        &menu,
        None,
        &section(
            None,
            vec![
                item("_Keyboard Shortcuts", "win.shortcuts", None),
                item("_About Tandem", "win.about", None),
                item("_Quit", "win.quit", None),
            ],
        ),
    );
    menu
}
