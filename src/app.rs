//! Application entry point.

use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::window::WindowState;

pub fn run() -> glib::ExitCode {
    let app = libadwaita::Application::builder()
        .application_id("dev.tandem.Tandem")
        .build();
    app.connect_startup(|_| {
        load_css();
        load_app_identity();
    });
    app.connect_activate(|app| {
        let ws = WindowState::new(app);
        ws.window.present();
    });
    app.run()
}

fn load_app_identity() {
    glib::set_application_name("Tandem");
    if let Some(display) = gtk::gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        if theme.has_icon("dev.tandem.Tandem") {
            gtk::Window::set_default_icon_name("dev.tandem.Tandem");
        }
    }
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
