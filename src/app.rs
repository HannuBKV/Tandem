//! Application entry point.

use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::window::WindowState;

pub fn run() -> glib::ExitCode {
    let app = libadwaita::Application::builder()
        .application_id("dev.tandem.Tandem")
        .build();
    app.connect_startup(|_| load_css());
    app.connect_activate(|app| {
        let ws = WindowState::new(app);
        ws.window.present();
    });
    app.run()
}

fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        #[allow(deprecated)]
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}
