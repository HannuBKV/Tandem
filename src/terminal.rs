//! Per-tab terminal: one VTE shell created on demand in the tab's directory.
//!
//! The shell is started with the directory as its working directory at spawn
//! time only. Nothing is ever injected into a running shell.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;
use vte4::prelude::*;

use crate::window::WindowState;

struct TermState {
    child: Option<glib::Pid>,
    exited: bool,
    spawned_cwd: Option<PathBuf>,
    visible: Cell<bool>,
    /// Command line queued until the freshly spawned shell has a PTY.
    pending_input: RefCell<Option<String>>,
}

pub struct TerminalPane {
    /// Stack with the VTE terminal and a message page for unsupported locations.
    pub root: gtk::Stack,
    pub terminal: vte4::Terminal,
    message: gtk::Label,
    state: Rc<RefCell<TermState>>,
    window: Rc<WindowState>,
}

impl TerminalPane {
    pub fn new(window: Rc<WindowState>) -> Rc<Self> {
        let root = gtk::Stack::new();
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_size_request(-1, 120);

        let terminal = vte4::Terminal::new();
        terminal.set_hexpand(true);
        terminal.set_vexpand(true);
        terminal.set_scrollback_lines(20000);
        terminal.set_cursor_blink_mode(vte4::CursorBlinkMode::On);
        terminal.add_css_class("tandem-terminal");

        let message = gtk::Label::new(None);
        message.set_wrap(true);
        message.set_justify(gtk::Justification::Center);
        message.set_hexpand(true);
        message.set_vexpand(true);
        message.add_css_class("dim-label");

        root.add_named(&terminal, Some("terminal"));
        root.add_named(&message, Some("message"));
        root.set_visible_child_name("terminal");

        let state = Rc::new(RefCell::new(TermState {
            child: None,
            exited: false,
            spawned_cwd: None,
            visible: Cell::new(false),
            pending_input: RefCell::new(None),
        }));

        let pane = Rc::new(TerminalPane {
            root,
            terminal,
            message,
            state,
            window,
        });
        {
            let pane_weak = Rc::downgrade(&pane);
            pane.terminal.connect_child_exited(move |_, _status| {
                if let Some(pane) = pane_weak.upgrade() {
                    let mut st = pane.state.borrow_mut();
                    st.child = None;
                    st.exited = true;
                }
            });
        }
        pane
    }

    pub fn is_visible(&self) -> bool {
        self.state.borrow().visible.get()
    }

    /// Show or hide the terminal widget (state only; the owner manages layout).
    pub fn set_visible_flag(&self, visible: bool) {
        self.state.borrow().visible.set(visible);
    }

    pub fn is_running(&self) -> bool {
        let st = self.state.borrow();
        st.child.is_some() && !st.exited
    }

    /// Make sure a shell is running for the tab, starting one in `cwd` when
    /// needed. An existing shell is never sent a directory change: the shell
    /// keeps whatever directory the user navigated it to.
    pub fn ensure_shell(self: &Rc<Self>, cwd: Option<PathBuf>) {
        if self.is_running() {
            self.root.set_visible_child_name("terminal");
            return;
        }
        let Some(cwd) = cwd else {
            self.message
                .set_text("Terminal is only available for local folders.");
            self.root.set_visible_child_name("message");
            return;
        };
        if !cwd.is_dir() {
            self.message.set_text(&format!(
                "The folder {} is not available, so a terminal can't be started here.",
                cwd.display()
            ));
            self.root.set_visible_child_name("message");
            return;
        }
        // Non-UTF-8 paths cannot be passed to spawn_async; fall back to home.
        let dir = match cwd.to_str() {
            Some(s) => s.to_string(),
            None => glib::home_dir().to_string_lossy().into_owned(),
        };
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/bash".to_string());
        let mut env: Vec<String> = std::env::vars()
            .filter(|(k, _)| k != "TERM" && k != "COLORTERM")
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        env.push("TERM=xterm-256color".to_string());
        env.push("COLORTERM=truecolor".to_string());
        let env_refs: Vec<&str> = env.iter().map(|s| s.as_str()).collect();

        self.state.borrow_mut().exited = false;
        self.state.borrow_mut().spawned_cwd = Some(PathBuf::from(&dir));
        self.root.set_visible_child_name("terminal");

        let state = self.state.clone();
        let window = self.window.clone();
        let weak = Rc::downgrade(self);
        self.terminal.spawn_async(
            vte4::PtyFlags::DEFAULT,
            Some(&dir),
            &[shell.as_str()],
            &env_refs,
            glib::SpawnFlags::SEARCH_PATH,
            || {},
            -1,
            None::<&gio::Cancellable>,
            move |result| match result {
                Ok(pid) => {
                    state.borrow_mut().child = Some(pid);
                    let pending = state.borrow().pending_input.borrow_mut().take();
                    if let Some(pane) = weak.upgrade() {
                        if let Some(text) = pending {
                            pane.terminal.feed_child(text.as_bytes());
                        }
                        pane.window.update_actions();
                    }
                }
                Err(err) => {
                    state.borrow_mut().exited = true;
                    state.borrow().pending_input.borrow_mut().take();
                    window.toast(&format!("Couldn't start the terminal: {}", err.message()));
                }
            },
        );
    }

    /// Run an explicit command line in the tab's terminal, starting a shell in
    /// `cwd` if needed. A running shell receives `cd -- <cwd> && <command>`;
    /// output stays visible and the command can be interrupted with Ctrl+C.
    pub fn run_command_line(self: &Rc<Self>, cwd: Option<PathBuf>, command: &str) {
        let Some(cwd) = cwd else {
            self.message
                .set_text("Commands can only run in local folders.");
            self.root.set_visible_child_name("message");
            return;
        };
        if !cwd.is_dir() {
            self.message.set_text(&format!(
                "The folder {} is not available, so the command can't run here.",
                cwd.display()
            ));
            self.root.set_visible_child_name("message");
            return;
        }
        let line = format!(
            "cd -- {} && {}\n",
            crate::project::shell_quote(&cwd.to_string_lossy()),
            command
        );
        if self.is_running() {
            self.root.set_visible_child_name("terminal");
            self.terminal.feed_child(line.as_bytes());
        } else {
            self.state.borrow().pending_input.borrow_mut().replace(line);
            self.ensure_shell(Some(cwd));
        }
    }

    pub fn child_pid(&self) -> Option<glib::Pid> {
        self.state.borrow().child
    }

    pub fn grab_terminal_focus(&self) {
        if self.root.visible_child_name().as_deref() == Some("terminal") {
            self.terminal.grab_focus();
        }
    }
}
