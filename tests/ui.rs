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
use tandem::actions::UserAction;
use tandem::keys::{BindAction, ShortcutsConfig};
use tandem::ops;
use tandem::session::{
    self, PaneSession, Session, Settings, TabSession, ViewMode, load_session_from,
};
use tandem::undo::UndoOp;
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

    // ---------------------------------------------------------------- 4 ----
    // Linked tabs mirror relative navigation; leaving the root unlinks.
    let left_root = tmp.path().join("linked-left");
    let right_root = tmp.path().join("linked-right");
    touch_dir(&left_root.join("Textures"), &["rock.png"]);
    touch_dir(&right_root.join("Textures"), &["rock.png"]);
    touch_dir(&left_root, &["notes.txt"]);
    touch_dir(&right_root, &["notes.txt"]);

    let ws3 = WindowState::new(&app);
    ws3.set_active_pane(0);
    let lb0 = ws3.pane(0).active_browser().unwrap();
    let lb1 = ws3.pane(1).active_browser().unwrap();
    lb0.navigate_file(gio::File::for_path(&left_root), true);
    lb1.navigate_file(gio::File::for_path(&right_root), true);
    assert!(pump_until(Duration::from_secs(10), || {
        !lb0.is_loading() && !lb1.is_loading() && lb0.item_count() >= 2 && lb1.item_count() >= 2
    }));
    ws3.set_tab_link(true);
    assert!(ws3.active_tab_linked(), "link should be active");

    lb0.navigate_file(gio::File::for_path(left_root.join("Textures")), true);
    let expected_left = gio::File::for_path(left_root.join("Textures"))
        .uri()
        .to_string();
    let expected_right = gio::File::for_path(right_root.join("Textures"))
        .uri()
        .to_string();
    assert!(
        pump_until(Duration::from_secs(5), || {
            lb1.uri() == expected_right && !lb1.is_loading() && lb1.item_count() == 1
        }),
        "linked tab should follow relative path; right uri = {}",
        lb1.uri()
    );
    assert_eq!(lb0.uri(), expected_left);

    // ---------------------------------------------------------------- 5 ----
    // Saved workspaces restore tabs, locations and active pane.
    ws3.set_active_pane(0);
    ws3.save_workspace_named("linked layout");
    assert!(ws3.workspace_names().iter().any(|n| n == "linked layout"));
    assert!(
        session::load_workspaces_from(&tandem_dir).contains_key("linked layout"),
        "workspace should be persisted to workspaces.json"
    );

    // Navigating outside the linked root breaks the link and leaves the
    // partner tab where it was.
    let outside = tmp.path().join("outside");
    touch_dir(&outside, &["outside.txt"]);
    lb0.navigate_file(gio::File::for_path(&outside), true);
    assert!(
        pump_until(Duration::from_secs(5), || !ws3.active_tab_linked()),
        "leaving the linked root should unlink"
    );
    assert_eq!(lb1.uri(), expected_right, "partner stays after unlink");

    // Mutate the window, then restore the saved workspace.
    ws3.pane(1).new_tab_home();
    ws3.set_active_pane(1);
    assert_eq!(ws3.pane(1).tab_count(), 2);
    ws3.apply_workspace_named("linked layout");
    // Applying a workspace replaces the tabs (and their browser widgets).
    let lb0 = ws3.pane(0).active_browser().unwrap();
    let lb1 = ws3.pane(1).active_browser().unwrap();
    assert!(
        pump_until(Duration::from_secs(10), || {
            lb0.uri() == expected_left
                && lb1.uri() == expected_right
                && !lb0.is_loading()
                && !lb1.is_loading()
        }),
        "workspace should restore pane locations (left={}, right={})",
        lb0.uri(),
        lb1.uri()
    );
    assert_eq!(ws3.active_pane.get(), 0);
    assert_eq!(ws3.pane(0).tab_count(), 1);
    assert_eq!(ws3.pane(1).tab_count(), 1);

    // ---------------------------------------------------------------- 6 ----
    // Archive browsing through the GVFS archive backend.
    if Path::new("/usr/libexec/gvfsd-archive").exists()
        && std::process::Command::new("zip").arg("-v").output().is_ok()
    {
        let zsrc = tmp.path().join("zip-src");
        touch_dir(&zsrc.join("sub"), &["hello.txt"]);
        touch_dir(&zsrc, &["README.md"]);
        let zip_path = tmp.path().join("bundle.zip");
        let status = std::process::Command::new("zip")
            .arg("-qr")
            .arg(&zip_path)
            .arg(".")
            .current_dir(&zsrc)
            .status()
            .unwrap();
        assert!(status.success());
        let holder = tmp.path().join("zip-holder");
        touch_dir(&holder, &["other.txt"]);
        ws3.set_active_pane(0);
        lb0.navigate_file(gio::File::for_path(&holder), true);
        assert!(pump_until(Duration::from_secs(10), || {
            !lb0.is_loading() && lb0.item_count() == 1
        }));
        lb0.open_archive(gio::File::for_path(&zip_path));
        assert!(
            pump_until(Duration::from_secs(20), || {
                lb0.uri().starts_with("archive://") && !lb0.is_loading() && lb0.item_count() == 2
            }),
            "archive browse failed: uri={} err={:?}",
            lb0.uri(),
            lb0.error_text()
        );
        let names = lb0.item_names();
        assert!(names.contains(&"README.md".to_string()), "{names:?}");
        assert!(names.contains(&"sub".to_string()), "{names:?}");
        let sub_pos = names.iter().position(|n| n == "sub").unwrap() as u32;
        lb0.activate_pos(sub_pos);
        assert!(
            pump_until(Duration::from_secs(10), || {
                !lb0.is_loading() && lb0.item_count() == 1
            }),
            "inner archive folder should load"
        );
        assert_eq!(lb0.item_names(), vec!["hello.txt".to_string()]);
        let crumbs = lb0.crumbs();
        assert_eq!(crumbs.first().map(|c| c.label.as_str()), Some("bundle.zip"));
        assert_eq!(crumbs.last().map(|c| c.label.as_str()), Some("sub"));
    } else {
        eprintln!("skipping archive scenario: gvfsd-archive or zip missing");
    }

    // ---------------------------------------------------------------- 7 ----
    // PDF and video previews (external helpers: pdftocairo, GStreamer).
    let have_pdf = std::process::Command::new("pdftocairo")
        .arg("-v")
        .output()
        .is_ok();
    let have_video = std::process::Command::new("gst-launch-1.0")
        .arg("--version")
        .output()
        .is_ok()
        && std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok();
    if have_pdf || have_video {
        let media = tmp.path().join("media");
        fs::create_dir_all(&media).unwrap();
        if have_pdf {
            write_minimal_pdf(&media.join("sample.pdf"), "Tandem PDF preview");
        }
        if have_video {
            let status = std::process::Command::new("ffmpeg")
                .args([
                    "-y",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=size=320x180:rate=10",
                    "-t",
                    "1",
                    "-c:v",
                    "libvpx",
                    "-b:v",
                    "300k",
                ])
                .arg(media.join("clip.webm"))
                .status()
                .unwrap();
            assert!(status.success(), "ffmpeg test clip generation failed");
        }
        ws3.set_active_pane(0);
        lb0.navigate_file(gio::File::for_path(&media), true);
        let expected_items = (have_pdf as u32) + (have_video as u32);
        assert!(pump_until(Duration::from_secs(10), || {
            !lb0.is_loading() && lb0.item_count() == expected_items
        }));
        lb0.set_preview_visible(true);
        if have_pdf {
            let names = lb0.item_names();
            let pos = names.iter().position(|n| n == "sample.pdf").unwrap() as u32;
            lb0.select_pos_for_test(pos);
            assert!(
                pump_until(Duration::from_secs(20), || {
                    lb0.preview.current_page().as_deref() == Some("image")
                        && lb0.preview.image_caption().contains("PDF")
                }),
                "PDF preview failed: page={:?} caption={:?}",
                lb0.preview.current_page(),
                lb0.preview.image_caption()
            );
        }
        if have_video {
            let names = lb0.item_names();
            let pos = names.iter().position(|n| n == "clip.webm").unwrap() as u32;
            lb0.select_pos_for_test(pos);
            assert!(
                pump_until(Duration::from_secs(25), || {
                    lb0.preview.current_page().as_deref() == Some("image")
                        && lb0.preview.image_caption().contains("Video")
                }),
                "video preview failed: page={:?} caption={:?}",
                lb0.preview.current_page(),
                lb0.preview.image_caption()
            );
        }
        lb0.set_preview_visible(false);
    } else {
        eprintln!("skipping PDF/video preview scenario: helpers missing");
    }

    // ---------------------------------------------------------------- 8 ----
    // v0.3: git indicators, flat recursive view, Vim selection movement,
    // undo, custom action execution and configurable shortcut loading.
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok()
    {
        let repo = tmp.path().join("grepo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("keep.txt"), b"keep").unwrap();
        fs::write(repo.join("src/main.rs"), b"fn main() {}").unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        fs::write(repo.join("keep.txt"), b"modified").unwrap();
        fs::write(repo.join("new.txt"), b"new").unwrap();
        fs::write(repo.join("src/main.rs"), b"fn main() { changed }").unwrap();
        ws3.set_active_pane(0);
        lb0.navigate_file(gio::File::for_path(&repo), true);
        assert!(
            pump_until(Duration::from_secs(15), || {
                lb0.git_mark_for("keep.txt").as_deref() == Some("M")
                    && lb0.git_mark_for("new.txt").as_deref() == Some("U")
                    && lb0.git_mark_for("src").as_deref() == Some("•")
            }),
            "git marks missing: keep={:?} new={:?} src={:?}",
            lb0.git_mark_for("keep.txt"),
            lb0.git_mark_for("new.txt"),
            lb0.git_mark_for("src")
        );
        assert_eq!(lb0.git_branch().as_deref(), Some("main"));
        assert!(
            lb0.status_text().contains("git:main"),
            "status: {}",
            lb0.status_text()
        );
        lb0.navigate_file(gio::File::for_path(repo.join("src")), true);
        assert!(
            pump_until(Duration::from_secs(15), || {
                lb0.git_mark_for("main.rs").as_deref() == Some("M")
            }),
            "subfolder git mark missing: {:?} err={:?}",
            lb0.git_mark_for("main.rs"),
            lb0.error_text()
        );
    } else {
        eprintln!("skipping git scenario: git not installed");
    }

    // Flat recursive view with in-memory filter.
    let flatroot = tmp.path().join("flatroot");
    touch_dir(&flatroot.join("a"), &["one.txt", "two.log"]);
    touch_dir(&flatroot.join("a/b"), &["three.txt"]);
    touch_dir(&flatroot.join(".hidden"), &["secret.txt"]);
    touch_dir(&flatroot, &["top.txt"]);
    lb0.navigate_file(gio::File::for_path(&flatroot), true);
    assert!(pump_until(Duration::from_secs(10), || {
        !lb0.is_loading() && lb0.item_count() == 2
    }));
    lb0.enter_flat_view();
    assert!(lb0.flat_active());
    assert!(
        pump_until(Duration::from_secs(10), || lb0.flat.item_count() == 4),
        "flat items: {:?} status={:?}",
        lb0.flat.item_labels(),
        lb0.flat.status_text()
    );
    assert_eq!(
        lb0.flat.item_labels(),
        vec!["a/b/three.txt", "a/one.txt", "a/two.log", "top.txt"]
    );
    lb0.flat.debug_set_query("three");
    assert_eq!(lb0.flat.item_count(), 1);
    assert_eq!(lb0.flat.item_labels(), vec!["a/b/three.txt"]);
    lb0.exit_flat_view();
    assert!(!lb0.flat_active());

    // Vim-style selection helpers used by j/k/gg/G.
    lb0.navigate_file(gio::File::for_path(&flatroot), true);
    assert!(pump_until(Duration::from_secs(10), || {
        !lb0.is_loading() && lb0.item_count() == 2
    }));
    let names = lb0.item_names();
    assert_eq!(names, vec!["a".to_string(), "top.txt".to_string()]);
    lb0.select_first();
    assert_eq!(lb0.selected_infos()[0].display_name(), names[0].as_str());
    lb0.move_selection(1);
    assert_eq!(lb0.selected_infos()[0].display_name(), names[1].as_str());
    lb0.move_selection(1);
    assert_eq!(lb0.selected_infos()[0].display_name(), names[1].as_str());
    lb0.select_last();
    assert_eq!(lb0.selected_infos()[0].display_name(), names[1].as_str());
    lb0.move_selection(-1);
    assert_eq!(lb0.selected_infos()[0].display_name(), names[0].as_str());

    // Undo rename and new folder (and an empty-queue undo is a no-op toast).
    let undo_dir = tmp.path().join("undo-dir");
    fs::create_dir_all(&undo_dir).unwrap();
    let old_path = undo_dir.join("old.txt");
    fs::write(&old_path, b"undo me").unwrap();
    let new_path = ops::rename_path(&old_path, "new.txt", false).unwrap();
    ws3.push_undo(UndoOp::Rename {
        from: old_path.clone(),
        to: new_path.clone(),
    });
    ws3.undo_last();
    assert!(
        old_path.exists() && !new_path.exists(),
        "undo rename failed"
    );
    let created = ops::create_folder(&undo_dir, "Created").unwrap();
    ws3.push_undo(UndoOp::NewFolder {
        path: created.clone(),
    });
    ws3.undo_last();
    assert!(!created.exists(), "undo new folder failed");
    ws3.undo_last();

    // Custom action execution through the real command spawn path.
    if let Some(dir_path) = lb0.local_path() {
        let marker = tmp.path().join("custom-action-ran.txt");
        let target = dir_path.join("top.txt");
        let action = UserAction {
            name: "Record".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), format!("echo %f > {}", marker.display())],
            extensions: vec!["txt".into()],
            directories_only: false,
        };
        assert!(action.matches(std::slice::from_ref(&target)));
        ws3.run_user_action(action, vec![target.clone()], dir_path);
        assert!(
            pump_until(Duration::from_secs(5), || marker.exists()),
            "custom action marker missing"
        );
        assert_eq!(
            fs::read_to_string(&marker).unwrap().trim(),
            target.to_string_lossy()
        );
    }

    // Configurable shortcuts: shortcuts.json is loaded and matched.
    let mut cfg = ShortcutsConfig::default();
    cfg.set(BindAction::ToggleHidden, "Ctrl+Alt+H");
    cfg.save_to(&tandem_dir).unwrap();
    let ws5 = WindowState::new(&app);
    let ctrl_alt = gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::ALT_MASK;
    assert_eq!(
        ws5.shortcut_action(gtk::gdk::Key::from_name("h").unwrap(), ctrl_alt),
        Some(BindAction::ToggleHidden)
    );
    assert_eq!(
        ws5.shortcut_action(
            gtk::gdk::Key::from_name("h").unwrap(),
            gtk::gdk::ModifierType::CONTROL_MASK
        ),
        None
    );

    // ---------------------------------------------------------------- 9 ----
    // v0.4: project detection, ancestor-root resolution, OBJ preview, explicit
    // terminal command execution and the Hermes launcher.
    let proj = tmp.path().join("devproj");
    fs::create_dir_all(proj.join("sub")).unwrap();
    fs::write(
        proj.join("package.json"),
        r#"{"name":"uiproj","scripts":{"test":"printf node-script-ran > node-marker.txt","build":"echo build"}}"#,
    )
    .unwrap();
    fs::write(
        proj.join("sub/model.obj"),
        "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nf 1 2 3\nf 1 2 4\n",
    )
    .unwrap();
    ws3.set_active_pane(0);
    lb0.navigate_file(gio::File::for_path(&proj), true);
    assert!(pump_until(Duration::from_secs(10), || {
        !lb0.is_loading() && lb0.item_count() == 2
    }));
    let info = ws3.pane(0).project_info().expect("Node project expected");
    assert_eq!(info.kind, tandem::project::ProjectKind::Node);
    assert_eq!(info.name, "uiproj");
    let lines: Vec<String> = info.actions.iter().map(|a| a.command_line()).collect();
    assert!(lines.contains(&"npm install".to_string()));
    assert!(lines.contains(&"npm run test".to_string()));
    assert!(lines.contains(&"npm run build".to_string()));

    // Running the detected project action executes the script in the terminal.
    let test_action = info
        .actions
        .iter()
        .find(|a| a.command_line() == "npm run test")
        .unwrap()
        .clone();
    let node_marker = proj.join("node-marker.txt");
    ws3.run_project_action(proj.clone(), test_action);
    assert!(
        pump_until(Duration::from_secs(20), || node_marker.exists()),
        "project action (npm run test) did not run"
    );
    assert_eq!(
        fs::read_to_string(&node_marker).unwrap().trim(),
        "node-script-ran"
    );

    // Let the directory monitor add the new file to the active listing before
    // navigating away (settles the GtkDirectoryList monitor/set_file race).
    assert!(pump_until(Duration::from_secs(5), || {
        lb0.item_count() == 3 && lb0.item_names().iter().any(|n| n == "node-marker.txt")
    }));

    // A subfolder still resolves the nearest project root.
    lb0.navigate_file(gio::File::for_path(proj.join("sub")), true);
    assert!(
        pump_until(Duration::from_secs(10), || {
            !lb0.is_loading() && lb0.item_count() == 1
        }),
        "sub items={:?} loading={} err={:?}",
        lb0.item_names(),
        lb0.is_loading(),
        lb0.error_text()
    );
    let sub_info = ws3.active_project().expect("ancestor project");
    assert_eq!(sub_info.root, proj);
    assert_eq!(sub_info.kind, tandem::project::ProjectKind::Node);

    // CPU OBJ preview (no external helper needed).
    let names = lb0.item_names();
    let pos = names.iter().position(|n| n == "model.obj").unwrap() as u32;
    lb0.set_preview_visible(true);
    lb0.select_pos_for_test(pos);
    assert!(
        pump_until(Duration::from_secs(10), || {
            lb0.preview.current_page().as_deref() == Some("image")
                && lb0.preview.image_caption().starts_with("3D · OBJ")
        }),
        "OBJ preview failed: page={:?} caption={:?}",
        lb0.preview.current_page(),
        lb0.preview.image_caption()
    );
    assert_eq!(
        lb0.preview.image_caption(),
        "3D · OBJ · 4 vertices · 2 triangles"
    );
    lb0.set_preview_visible(false);

    // Explicit command execution in the embedded terminal.
    let terminal_marker = tmp.path().join("terminal-marker.txt");
    let quoted_marker = tandem::project::shell_quote(&terminal_marker.to_string_lossy());
    ws3.run_in_terminal(
        proj.clone(),
        &format!("printf 'ran-in-terminal' > {quoted_marker}"),
    );
    assert!(
        pump_until(Duration::from_secs(15), || terminal_marker.exists()),
        "terminal command did not run"
    );
    assert_eq!(
        fs::read_to_string(&terminal_marker).unwrap(),
        "ran-in-terminal"
    );
    assert!(ws3.pane(0).terminal_visible());

    // Hermes launcher runs in the detected project root (even from a subfolder).
    let hermes_script = tmp.path().join("mock-hermes.sh");
    let hermes_marker = tmp.path().join("hermes-marker.txt");
    let quoted_hermes_marker = tandem::project::shell_quote(&hermes_marker.to_string_lossy());
    fs::write(
        &hermes_script,
        format!("#!/bin/sh\npwd > {quoted_hermes_marker}\n"),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hermes_script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    unsafe {
        std::env::set_var("TANDEM_HERMES", &hermes_script);
    }
    ws3.launch_hermes();
    assert!(
        pump_until(Duration::from_secs(20), || hermes_marker.exists()),
        "Hermes launcher did not run"
    );
    let launched_from = fs::read_to_string(&hermes_marker).unwrap();
    assert_eq!(
        std::path::Path::new(launched_from.trim())
            .canonicalize()
            .unwrap(),
        proj.canonicalize().unwrap()
    );
    unsafe {
        std::env::remove_var("TANDEM_HERMES");
    }

    // --------------------------------------------------------------- 10 ----
    // Listings refresh after file operations instead of going stale until
    // navigating away and back (the GtkDirectoryList monitor misses temp/rename
    // style operations). Also covers the hidden pane in single-column mode.
    let refresh_dir = tmp.path().join("refresh-single");
    let dest_dir = tmp.path().join("refresh-dest");
    fs::create_dir_all(&refresh_dir).unwrap();
    fs::create_dir_all(&dest_dir).unwrap();
    for name in ["a.txt", "b.txt"] {
        fs::write(refresh_dir.join(name), b"x").unwrap();
    }
    ws3.set_tandem(false);
    ws3.set_active_pane(0);
    lb0.navigate_file(gio::File::for_path(&refresh_dir), true);
    lb1.navigate_file(gio::File::for_path(&dest_dir), true);
    assert!(pump_until(Duration::from_secs(10), || {
        !lb0.is_loading() && lb0.item_count() == 2
    }));
    // External creation still arrives through the directory monitor.
    fs::write(refresh_dir.join("c.txt"), b"x").unwrap();
    assert!(
        pump_until(Duration::from_secs(3), || {
            lb0.item_names().iter().any(|n| n == "c.txt")
        }),
        "single-column listing missed external file: {:?}",
        lb0.item_names()
    );
    // Trash action updates the visible single column immediately.
    let pos = lb0.item_names().iter().position(|n| n == "b.txt").unwrap() as u32;
    lb0.select_pos_for_test(pos);
    ws3.activate("trash");
    assert!(
        pump_until(Duration::from_secs(5), || {
            !lb0.item_names().iter().any(|n| n == "b.txt")
        }),
        "trash did not refresh the listing: {:?}",
        lb0.item_names()
    );
    // New-folder / rename action path: reload + reveal selects the new name.
    let new_folder = ops::create_folder(&refresh_dir, "Fresh Folder").unwrap();
    lb0.reload_and_reveal(&new_folder);
    assert!(
        pump_until(Duration::from_secs(5), || {
            lb0.item_names().iter().any(|n| n == "Fresh Folder")
        }),
        "reload_and_reveal missed the new folder: {:?}",
        lb0.item_names()
    );
    let renamed = ops::rename_path(&new_folder, "Renamed Folder", false).unwrap();
    lb0.reload_and_reveal(&renamed);
    assert!(
        pump_until(Duration::from_secs(5), || {
            lb0.item_names().iter().any(|n| n == "Renamed Folder")
                && !lb0.item_names().iter().any(|n| n == "Fresh Folder")
        }),
        "reload_and_reveal left stale rename state: {:?}",
        lb0.item_names()
    );
    // The hidden pane in single-column mode refreshes too.
    fs::write(dest_dir.join("hidden-refresh.txt"), b"x").unwrap();
    ws3.refresh_dirs(std::slice::from_ref(&dest_dir));
    assert!(
        pump_until(Duration::from_secs(5), || {
            lb1.item_names().iter().any(|n| n == "hidden-refresh.txt")
        }),
        "hidden pane did not refresh: {:?}",
        lb1.item_names()
    );

    // Back to tandem: copy to the other pane refreshes both listings without
    // navigating away.
    fs::remove_file(dest_dir.join("hidden-refresh.txt")).unwrap();
    ws3.set_tandem(true);
    assert!(pump_until(Duration::from_secs(2), || {
        ws3.settings.borrow().tandem
    }));
    lb1.navigate_file(gio::File::for_path(&dest_dir), true);
    assert!(pump_until(Duration::from_secs(10), || {
        !lb0.is_loading() && lb0.item_count() == 3 && !lb1.is_loading() && lb1.item_count() == 0
    }));
    let pos = lb0.item_names().iter().position(|n| n == "a.txt").unwrap() as u32;
    lb0.select_pos_for_test(pos);
    ws3.activate("copy-other");
    assert!(
        pump_until(Duration::from_secs(10), || {
            lb1.item_names().iter().any(|n| n == "a.txt")
        }),
        "copy did not refresh destination listing: l0={:?} l1={:?}",
        lb0.item_names(),
        lb1.item_names()
    );
    // Move removes the source row and adds the destination row live.
    let pos = lb0.item_names().iter().position(|n| n == "c.txt").unwrap() as u32;
    lb0.select_pos_for_test(pos);
    ws3.activate("move-other");
    assert!(
        pump_until(Duration::from_secs(10), || {
            !lb0.item_names().iter().any(|n| n == "c.txt")
                && lb1.item_names().iter().any(|n| n == "c.txt")
        }),
        "move did not refresh both listings: l0={:?} l1={:?}",
        lb0.item_names(),
        lb1.item_names()
    );

    // Fresh tandem-mode copy (no prior single-column detach) also refreshes.
    let src2 = tmp.path().join("refresh-src2");
    let dst2 = tmp.path().join("refresh-dst2");
    fs::create_dir_all(&src2).unwrap();
    fs::create_dir_all(&dst2).unwrap();
    fs::write(src2.join("s.txt"), b"x").unwrap();
    ws3.set_active_pane(0);
    lb0.navigate_file(gio::File::for_path(&src2), true);
    lb1.navigate_file(gio::File::for_path(&dst2), true);
    assert!(pump_until(Duration::from_secs(10), || {
        !lb0.is_loading() && lb0.item_count() == 1 && !lb1.is_loading() && lb1.item_count() == 0
    }));
    lb0.select_pos_for_test(0);
    ws3.activate("copy-other");
    assert!(
        pump_until(Duration::from_secs(10), || {
            lb1.item_names().iter().any(|n| n == "s.txt")
        }),
        "fresh copy did not refresh destination: {:?}",
        lb1.item_names()
    );

    // Sidebar is drag-resizable via a GtkPaned and remembers its width.
    ws3.set_sidebar_visible(true);
    assert!(
        pump_until(Duration::from_secs(2), || {
            ws3.sidebar_paned.start_child().is_some()
        }),
        "sidebar paned has no start child when visible"
    );
    ws3.sidebar_paned.set_position(310);
    assert!(
        pump_until(Duration::from_secs(2), || {
            ws3.settings.borrow().sidebar_width == 310
        }),
        "sidebar width not tracked: {}",
        ws3.settings.borrow().sidebar_width
    );
    assert!(
        pump_until(Duration::from_secs(3), || {
            session::load_settings_from(&tandem_dir).sidebar_width == 310
        }),
        "sidebar width not saved to settings.json: {}",
        fs::read_to_string(tandem_dir.join("settings.json")).unwrap_or_default()
    );
    ws3.set_sidebar_visible(false);
    assert!(
        ws3.sidebar_paned.start_child().is_none(),
        "sidebar paned should drop its start child when hidden"
    );
    ws3.set_sidebar_visible(true);
    assert!(
        ws3.sidebar_paned.start_child().is_some(),
        "sidebar should come back when shown"
    );
    assert_eq!(
        ws3.sidebar_paned.position(),
        310,
        "sidebar width should be restored after toggling visibility"
    );

    // Places can be hidden and restored; hidden places appear in a dedicated
    // "Hidden Places" section and the choice persists in settings.json.
    let sidebar = ws3.sidebar.get().unwrap().clone();
    assert!(
        sidebar
            .visible_place_ids()
            .iter()
            .any(|id| id == "templates"),
        "Templates should be a visible place by default: {:?}",
        sidebar.visible_place_ids()
    );
    ws3.hide_place("templates");
    assert!(
        !sidebar
            .visible_place_ids()
            .iter()
            .any(|id| id == "templates"),
        "hidden place still listed in Places: {:?}",
        sidebar.visible_place_ids()
    );
    assert!(
        sidebar
            .visible_place_ids()
            .iter()
            .any(|id| id == "documents"),
        "hiding one place must keep the others: {:?}",
        sidebar.visible_place_ids()
    );
    assert!(
        sidebar
            .hidden_place_ids()
            .iter()
            .any(|id| id == "templates"),
        "hidden place missing from the Hidden Places section: {:?}",
        sidebar.hidden_place_ids()
    );
    // Hidden Places is collapsible like Devices and still tracks hidden ids
    // while collapsed.
    assert!(sidebar.hidden_places_expanded());
    sidebar.set_hidden_places_expanded(false);
    assert!(!sidebar.hidden_places_expanded());
    assert!(
        sidebar
            .hidden_place_ids()
            .iter()
            .any(|id| id == "templates"),
        "collapsed Hidden Places lost its ids: {:?}",
        sidebar.hidden_place_ids()
    );
    sidebar.set_hidden_places_expanded(true);
    assert!(sidebar.hidden_places_expanded());
    assert!(
        session::load_settings_from(&tandem_dir)
            .hidden_places
            .iter()
            .any(|id| id == "templates"),
        "hidden place was not saved"
    );
    ws3.show_place("templates");
    assert!(
        sidebar
            .visible_place_ids()
            .iter()
            .any(|id| id == "templates"),
        "restored place missing from Places: {:?}",
        sidebar.visible_place_ids()
    );
    assert!(
        sidebar.hidden_place_ids().is_empty(),
        "hidden places section should be empty after restoring: {:?}",
        sidebar.hidden_place_ids()
    );
    assert!(
        session::load_settings_from(&tandem_dir)
            .hidden_places
            .is_empty(),
        "restoring a place was not saved"
    );

    // Trash can never be hidden (it is emptied from its right-click menu).
    ws3.hide_place("trash");
    assert!(
        sidebar.visible_place_ids().iter().any(|id| id == "trash"),
        "Trash should never leave Places: {:?}",
        sidebar.visible_place_ids()
    );
    assert!(
        !sidebar.hidden_place_ids().iter().any(|id| id == "trash"),
        "Trash should not appear in Hidden Places: {:?}",
        sidebar.hidden_place_ids()
    );
    assert!(
        !ws3.settings
            .borrow()
            .hidden_places
            .iter()
            .any(|id| id == "trash"),
        "Trash must not be stored as a hidden place"
    );

    // New File action is available in local folders; creating a file through
    // the same ops + reload_and_reveal path the dialog uses updates the list.
    let newfile_dir = tmp.path().join("newfile-action");
    fs::create_dir_all(&newfile_dir).unwrap();
    ws3.set_active_pane(0);
    lb0.navigate_file(gio::File::for_path(&newfile_dir), true);
    assert!(pump_until(Duration::from_secs(10), || {
        !lb0.is_loading() && lb0.item_count() == 0
    }));
    assert!(
        ws3.window.is_action_enabled("new-file"),
        "new-file action should be enabled in a local folder"
    );
    let created_file = ops::create_file(&newfile_dir, "created-by-test.txt").unwrap();
    lb0.reload_and_reveal(&created_file);
    assert!(
        pump_until(Duration::from_secs(5), || {
            lb0.item_names().iter().any(|n| n == "created-by-test.txt")
        }),
        "new file not shown after reload_and_reveal: {:?}",
        lb0.item_names()
    );

    let _ = std::any::type_name::<gtk::Widget>();
}

/// Write a minimal valid one-page PDF with a single text line.
fn write_minimal_pdf(path: &Path, text: &str) {
    let content = format!("BT /F1 24 Tf 40 90 Td ({text}) Tj ET\n");
    let objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = vec![0usize];
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for off in &offsets[1..] {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    fs::write(path, out).unwrap();
}
