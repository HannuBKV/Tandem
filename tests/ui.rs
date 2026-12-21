//! UI-level regression tests for the v0.1 acceptance scenarios that need a
//! running GTK main loop:
//!
//! 1. Switching tabs/panes while a large directory loads: navigation returns
//!    immediately and the late load never leaks into the new view.
//! 2. Switching tabs while a shell command runs: the command keeps running in
//!    its original terminal and the same shell survives the round trip.
//! 3. Starting with a missing bookmark / unavailable location: other tabs
//!    restore, the unavailable location shows the error state, and navigating
//!    to a valid folder recovers.
//!
//! Everything runs inside disposable temp directories with an isolated
//! `XDG_CONFIG_HOME`. If no display is available the test is skipped.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk::glib;
use vte4::prelude::*;

use gtk4 as gtk;
use tandem::session::{
    self, PaneSession, Session, Settings, TabSession, ViewMode, load_session_from,
};
use tandem::window::WindowState;

fn pump_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let ctx = glib::MainContext::default();
    let deadline = Instant::now() + timeout;
    loop {
        while ctx.pending() {
            ctx.iteration(false);
        }
        ctx.iteration(false);
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn touch_dir(path: &Path, names: &[&str]) {
    fs::create_dir_all(path).unwrap();
    for name in names {
        fs::write(path.join(name), b"x").unwrap();
    }
}

fn tab(location: String) -> TabSession {
    TabSession {
        location,
        view_mode: ViewMode::List,
        sort: Default::default(),
        pinned: false,
    }
}

#[test]
fn v01_acceptance_scenarios_with_ui() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("skipping UI acceptance test: no DISPLAY or WAYLAND_DISPLAY");
        return;
    }
    libadwaita::init().expect("libadwaita init");

    let tmp = tempfile::tempdir().unwrap();
    // Isolated config before any window is constructed.
    let isolated_config = tmp.path().join("config-initial");
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &isolated_config);
    }

    let app = libadwaita::Application::builder()
        .application_id("dev.tandem.UiAcceptanceTest")
        .build();
    let _ = app.register(None::<&gio::Cancellable>);

    // ---------------------------------------------------------------- 1 ----
    // Large directory + switching tab while it loads.
    let big_dir = tmp.path().join("big");
    fs::create_dir_all(&big_dir).unwrap();
    for i in 0..3000 {
        fs::write(big_dir.join(format!("file_{i:04}.txt")), b"").unwrap();
    }
    let small_dir = tmp.path().join("small");
    touch_dir(&small_dir, &["gamma.txt", "alpha.txt", "beta.txt"]);

    let ws1 = WindowState::new(&app);
    let pane0 = ws1.pane(0);
    let big_browser = pane0.active_browser().unwrap();

    let nav_start = Instant::now();
    big_browser.navigate_file(gio::File::for_path(&big_dir), true);
    let nav_elapsed = nav_start.elapsed();
    assert!(
        nav_elapsed < Duration::from_millis(500),
        "navigating a 3000-entry folder must return immediately, took {nav_elapsed:?}"
    );

    // Switch to a new tab, then redirect the original tab to a small folder
    // before the big directory finishes loading.
    pane0.new_tab_home();
    assert_eq!(pane0.tab_count(), 2);
    assert!(
        pump_until(Duration::from_millis(500), || {
            pane0
                .active_browser()
                .map(|b| b.uri().ends_with("/hannu") || b.uri() == "file:///home/hannu/")
                .unwrap_or(false)
        }),
        "new tab should point at Home"
    );
    big_browser.navigate_file(gio::File::for_path(&small_dir), true);

    assert!(
        pump_until(Duration::from_secs(15), || {
            !big_browser.is_loading() && big_browser.item_count() == 3
        }),
        "redirected tab should finish loading the small folder (loading={}, count={})",
        big_browser.is_loading(),
        big_browser.item_count()
    );
    assert_eq!(
        big_browser.item_names(),
        vec!["alpha.txt", "beta.txt", "gamma.txt"],
        "late results from the large directory must not leak into the new view"
    );
    assert!(big_browser.error_text().is_none());

    // ---------------------------------------------------------------- 2 ----
    // Shell keeps running across a tab switch.
    let shell_dir = tmp.path().join("shell-dir");
    touch_dir(&shell_dir, &["here.txt"]);
    ws1.set_active_pane(1);
    let pane1 = ws1.pane(1);
    let pane1_browser = pane1.active_browser().unwrap();
    pane1_browser.navigate_file(gio::File::for_path(&shell_dir), true);
    assert!(
        pump_until(Duration::from_secs(10), || {
            !pane1_browser.is_loading() && pane1_browser.item_count() == 1
        }),
        "pane 1 should load the shell fixture"
    );
    pane1.toggle_terminal();
    let shell_tab = pane1.active_tab().unwrap();
    assert!(
        pump_until(Duration::from_secs(10), || shell_tab.terminal.is_running()),
        "terminal shell should start"
    );
    let pid_before = shell_tab.terminal.child_pid();
    assert!(pid_before.is_some());

    let marker = tmp.path().join("shell_marker.txt");
    let command = format!("sleep 0.6; echo alive > {}\n", marker.display());
    shell_tab.terminal.terminal.feed_child(command.as_bytes());

    // Switch to another tab while the command is still sleeping.
    pane1.new_tab_home();
    assert!(
        pump_until(Duration::from_secs(5), || {
            fs::read_to_string(&marker)
                .map(|text| text.trim() == "alive")
                .unwrap_or(false)
        }),
        "command must keep running in the original terminal after switching tabs"
    );
    assert!(
        shell_tab.terminal.is_running(),
        "the original shell must still be running"
    );
    assert_eq!(
        shell_tab.terminal.child_pid(),
        pid_before,
        "the same shell process must survive tab switching"
    );

    // Switch back to the original tab: same live shell.
    let page = shell_tab.page.borrow().clone().unwrap();
    pane1.tab_view.set_selected_page(&page);
    assert!(
        pump_until(Duration::from_millis(500), || {
            pane1
                .active_browser()
                .map(|b| b.uri() == pane1_browser.uri())
                .unwrap_or(false)
        }),
        "switching back should reselect the original tab"
    );
    assert!(shell_tab.terminal.is_running());

    // ---------------------------------------------------------------- 3 ----
    // Restart with an unavailable location and a dead bookmark.
    let config_root = tmp.path().join("config-restore");
    let tandem_dir = config_root.join("tandem");
    let valid_dir = tmp.path().join("valid-restored");
    touch_dir(&valid_dir, &["one.txt", "two.txt"]);
    let recovered_dir = tmp.path().join("recovered");
    touch_dir(&recovered_dir, &["a.txt", "b.txt"]);
    let dead_location = "file:///nonexistent/tandem-ui-test-dead-path".to_string();
    let dead_bookmark = "file:///nonexistent/tandem-ui-test-dead-bookmark".to_string();

    let saved = Session {
        width: 1200,
        height: 760,
        pane_position: Some(600),
        active_pane: 1,
        panes: [
            PaneSession {
                tabs: vec![tab(gio::File::for_path(&valid_dir).uri().to_string())],
                active_tab: 0,
            },
            PaneSession {
                tabs: vec![tab(dead_location.clone())],
                active_tab: 0,
            },
        ],
    };
    let settings = Settings {
        bookmarks: vec![dead_bookmark.clone()],
        ..Settings::default()
    };
    session::save_session_to(&tandem_dir, &saved).unwrap();
    session::save_settings_to(&tandem_dir, &settings).unwrap();
    // Sanity: the saved session must load without trying to stat locations.
    assert_eq!(
        load_session_from(&tandem_dir).unwrap().panes[1].tabs[0].location,
        dead_location
    );

    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &config_root);
    }
    let ws2 = WindowState::new(&app);
    assert!(
        ws2.settings
            .borrow()
            .bookmarks
            .iter()
            .any(|b| b == &dead_bookmark),
        "bookmark from settings.json should load"
    );
    assert_eq!(ws2.active_pane.get(), 1);

    let r0 = ws2.pane(0).active_browser().unwrap();
    let r1 = ws2.pane(1).active_browser().unwrap();
    assert!(
        pump_until(Duration::from_secs(10), || {
            !r0.is_loading() && !r1.is_loading()
        }),
        "restored tabs should finish loading"
    );
    assert_eq!(
        r0.item_count(),
        2,
        "available pane should restore its files"
    );
    assert!(
        r1.error_text().is_some(),
        "unavailable saved location should be reported as an error state"
    );
    assert_eq!(
        ws2.pane(1).tab_count(),
        1,
        "unavailable location keeps its tab for recovery"
    );

    // Navigate the active pane to the dead bookmark: error state, no crash,
    // and the other pane is unaffected.
    ws2.navigate_active_uri(&dead_bookmark);
    assert!(
        pump_until(Duration::from_secs(5), || {
            !r1.is_loading() && r1.error_text().is_some()
        }),
        "dead bookmark should land on the recovery/error state"
    );
    assert_eq!(r0.item_count(), 2);
    assert_eq!(ws2.pane(0).tab_count(), 1);

    // Recovery: navigating to a valid folder clears the error and lists it.
    let recovered_uri = gio::File::for_path(&recovered_dir).uri().to_string();
    ws2.navigate_active_uri(&recovered_uri);
    assert!(
        pump_until(Duration::from_secs(5), || {
            !r1.is_loading() && r1.error_text().is_none() && r1.item_count() == 2
        }),
        "navigating to a valid folder should recover from the error state"
    );
    assert_eq!(r1.item_names(), vec!["a.txt", "b.txt"]);

    let _ = std::any::type_name::<gtk::Widget>();
}
