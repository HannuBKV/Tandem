//! Tandem — a dual-pane GNOME file manager.
//!
//! The crate is split into UI-independent logic (`filter`, `location`, `ops`,
//! `session`) that is unit-tested without a display, and the GTK/libadwaita
//! interface modules.

pub mod actions;
pub mod app;
pub mod archive;
pub mod batch;
pub mod browser;
pub mod dialogs;
pub mod dupes;
pub mod filter;
pub mod flat;
pub mod flat_ui;
pub mod format;
pub mod gitstatus;
pub mod hash;
pub mod keys;
pub mod links;
pub mod location;
pub mod menus;
pub mod model3d;
pub mod ops;
pub mod pane;
pub mod preview;
pub mod project;
pub mod quickjump;
pub mod search;
pub mod search_ui;
pub mod session;
pub mod sidebar;
pub mod sync;
pub mod terminal;
pub mod thumbs;
pub mod transfer;
pub mod undo;
pub mod window;
