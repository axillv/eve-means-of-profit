//! Jita prices from ESI: order books and price quotes read through the shared ESI layer.
//! Forge summary prices from Fuzzwork's whole-region file, with the same kind of refresh rules.
//! No UI and no clock: callers pass the current time in.
// Plain sums, decimal arithmetic, `as` and `/` are refused in this crate, so that a number that does
// not fit cannot become a wrong amount. Tests are left out, but a file may name these lints for its own.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::float_arithmetic,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

pub mod book;
pub mod error;
pub mod everef;
pub mod fuzzwork;
pub mod history;
pub mod http;
pub mod plex;
pub mod structure;
