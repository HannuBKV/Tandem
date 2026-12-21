//! Dialogs: rename / new folder entry, confirmations, errors, About and the
//! keyboard shortcuts window.

use std::rc::Rc;

use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::window::WindowState;

/// Single-line text prompt (Rename, New Folder).
pub fn text_entry_dialog(
    window: &Rc<WindowState>,
    heading: &str,
    action_label: &str,
    initial: &str,
    select_stem: bool,
    validate: impl Fn(&str) -> bool + 'static,
    on_submit: impl Fn(String) + 'static,
) {
    let entry = gtk::Entry::new();
    entry.set_text(initial);
    entry.set_activates_default(true);
    entry.set_hexpand(true);
    if select_stem {
        // Select the name without its extension.
        let stem_chars = std::path::Path::new(initial)
            .file_stem()
            .map(|s| s.to_string_lossy().chars().count() as i32)
            .unwrap_or(initial.chars().count() as i32);
        entry.select_region(0, stem_chars);
    } else {
        entry.select_region(0, -1);
    }

    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body("")
        .extra_child(&entry)
        .build();
    dialog.add_response("cancel", "_Cancel");
    dialog.add_response("accept", action_label);
    dialog.set_response_appearance("accept", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("accept"));
    dialog.set_close_response("cancel");
    dialog.set_response_enabled("accept", validate(initial));
    dialog.set_focus(Some(&entry));

    {
        let dialog = dialog.clone();
        let validate = Rc::new(validate);
        // Character rules that do not depend on the filesystem.
        entry.connect_changed(move |entry| {
            let ok = validate(entry.text().as_str());
            dialog.set_response_enabled("accept", ok);
        });
    }
    let submit = Rc::new(on_submit);
    dialog.choose(
        Some(&window.window),
        None::<&gio::Cancellable>,
        move |response| {
            if response.as_str() == "accept" {
                let text = entry.text().to_string();
                submit(text);
            }
        },
    );
}

pub fn confirm_dialog(
    window: &Rc<WindowState>,
    heading: &str,
    body: &str,
    action_label: &str,
    destructive: bool,
    on_confirm: impl FnOnce() + 'static,
) {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", "_Cancel");
    dialog.add_response("accept", action_label);
    dialog.set_response_appearance(
        "accept",
        if destructive {
            libadwaita::ResponseAppearance::Destructive
        } else {
            libadwaita::ResponseAppearance::Suggested
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let callback = std::cell::RefCell::new(Some(on_confirm));
    dialog.choose(
        Some(&window.window),
        None::<&gio::Cancellable>,
        move |response| {
            if response.as_str() == "accept"
                && let Some(cb) = callback.borrow_mut().take()
            {
                cb();
            }
        },
    );
}

pub fn error_dialog(window: &Rc<WindowState>, heading: &str, body: &str) {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("close", "_Close");
    dialog.set_default_response(Some("close"));
    dialog.set_close_response("close");
    dialog.choose(Some(&window.window), None::<&gio::Cancellable>, |_| {});
}

pub fn show_about(window: &Rc<WindowState>) {
    let about = libadwaita::AboutDialog::builder()
        .application_name("Tandem")
        .application_icon("system-file-manager")
        .developer_name("Tandem Contributors")
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A dual-pane file manager for GNOME")
        .build();
    about.present(Some(&window.window));
}

const SHORTCUTS_UI: &str = r#"
<interface>
  <object class="GtkShortcutsWindow" id="shortcuts">
    <property name="modal">True</property>
    <child>
      <object class="GtkShortcutsSection">
        <property name="section-name">shortcuts</property>
        <property name="max-height">14</property>
        <child>
          <object class="GtkShortcutsGroup">
            <property name="title">Navigation</property>
            <child><object class="GtkShortcutsShortcut"><property name="title">Switch pane</property><property name="accelerator">&lt;Tab&gt;</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Edit location</property><property name="accelerator">&lt;Primary&gt;l</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Back</property><property name="accelerator">&lt;Alt&gt;Left</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Forward</property><property name="accelerator">&lt;Alt&gt;Right</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Parent folder</property><property name="accelerator">&lt;Alt&gt;Up</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Open</property><property name="accelerator">Return</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Filter this folder</property><property name="accelerator">&lt;Primary&gt;f</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Search file contents</property><property name="accelerator">&lt;Primary&gt;&lt;Shift&gt;f</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Jump to folder</property><property name="accelerator">&lt;Primary&gt;&lt;Shift&gt;l</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Command palette</property><property name="accelerator">&lt;Primary&gt;&lt;Shift&gt;p</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Reload / reconnect folder</property><property name="accelerator">&lt;Primary&gt;r</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Undo last action</property><property name="accelerator">&lt;Primary&gt;z</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Show hidden files</property><property name="accelerator">&lt;Primary&gt;h</property></object></child>
          </object>
        </child>
        <child>
          <object class="GtkShortcutsGroup">
            <property name="title">Tabs</property>
            <child><object class="GtkShortcutsShortcut"><property name="title">New tab</property><property name="accelerator">&lt;Primary&gt;t</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Close tab</property><property name="accelerator">&lt;Primary&gt;w</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Show sidebar</property><property name="accelerator">F9</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Toggle tandem panes</property><property name="accelerator">F8</property></object></child>
          </object>
        </child>
        <child>
          <object class="GtkShortcutsGroup">
            <property name="title">Files</property>
            <child><object class="GtkShortcutsShortcut"><property name="title">New folder</property><property name="accelerator">&lt;Primary&gt;&lt;Shift&gt;n</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Rename (multiple: batch)</property><property name="accelerator">F2</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Move to Trash</property><property name="accelerator">Delete</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Copy to other pane</property><property name="accelerator">F5</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Move to other pane</property><property name="accelerator">F6</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Select all</property><property name="accelerator">&lt;Primary&gt;a</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Toggle preview</property><property name="accelerator">space</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Toggle terminal</property><property name="accelerator">F4</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Vim navigation (when enabled)</property><property name="accelerator">j k h l g g G / : u</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">Bookmark this folder</property><property name="accelerator">&lt;Primary&gt;d</property></object></child>
            <child><object class="GtkShortcutsShortcut"><property name="title">List / grid view</property><property name="accelerator">&lt;Primary&gt;1 &lt;Primary&gt;2</property></object></child>
          </object>
        </child>
      </object>
    </child>
  </object>
</interface>
"#;

#[allow(deprecated)]
pub fn show_shortcuts(window: &Rc<WindowState>) {
    let builder = gtk::Builder::from_string(SHORTCUTS_UI);
    if let Some(shortcuts) = builder.object::<gtk::ShortcutsWindow>("shortcuts") {
        shortcuts.set_transient_for(Some(&window.window));
        shortcuts.present();
    }
}
