//! Tandem — a dual-pane GNOME file manager.
//!
//! The crate is split into UI-independent logic (`filter`, `location`, `ops`,
//! `session`) that is unit-tested without a display, and the GTK/libadwaita
//! interface modules.

pub mod app;
pub mod archive;
pub mod batch;
pub mod browser;
pub mod dialogs;
pub mod filter;
pub mod format;
pub mod links;
pub mod location;
pub mod menus;
pub mod ops;
pub mod pane;
pub mod preview;
pub mod quickjump;
pub mod search;
pub mod search_ui;
pub mod session;
pub mod sidebar;
pub mod terminal;
pub mod transfer;
pub mod window;
