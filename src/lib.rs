//! Tandem — a dual-pane GNOME file manager.
//!
//! The crate is split into UI-independent logic (`filter`, `location`, `ops`,
//! `session`) that is unit-tested without a display, and the GTK/libadwaita
//! interface modules.

pub mod app;
pub mod filter;
pub mod location;
pub mod ops;
pub mod session;
