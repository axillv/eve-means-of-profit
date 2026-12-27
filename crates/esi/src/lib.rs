//! EVE single sign-on for the app: add characters through EVE's login page, keep them logged in, and hand out access tokens for ESI calls.

pub mod auth;
pub mod blueprints;
pub mod callback;
pub mod character_data;
pub mod characters;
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
