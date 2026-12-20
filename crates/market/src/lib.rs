//! Jita prices from ESI: order books and price quotes read through the shared ESI layer.
//! Forge summary prices from Fuzzwork's whole-region file, with the same kind of refresh rules.
//! No UI and no clock: callers pass the current time in.

pub mod book;
pub mod error;
pub mod everef;
pub mod fuzzwork;
pub mod history;
pub mod http;
pub mod plex;
pub mod structure;
