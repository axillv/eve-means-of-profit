//! EVE single sign-on for the app: add characters through EVE's login page, keep them logged in, and hand out access tokens for ESI calls.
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

pub mod auth;
pub mod blueprints;
pub mod callback;
pub mod character_data;
pub mod characters;
pub mod contracts;
pub mod error;
pub mod http;
pub mod industry;
pub mod jwt;
pub mod layer;
#[cfg(target_os = "macos")]
mod mac_keychain;
pub mod names;
pub mod permissions;
pub mod pkce;
pub mod places;
pub mod saved;
pub mod secrets;
#[cfg(any(target_os = "macos", test))]
mod shared_logins;
pub mod skills;
pub mod token;
pub mod wallet;
