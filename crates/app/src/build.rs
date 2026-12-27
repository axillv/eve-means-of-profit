//! The Build page: the saved plans, the parts of the one on screen, and what is left to buy for it.

pub(crate) mod actions;
pub mod buy_list;
pub(crate) mod buys;
pub(crate) mod chips;
pub(crate) mod costs;
pub(crate) mod data;
pub(crate) mod first_step;
pub(crate) mod inputs;
pub(crate) mod invention;
pub(crate) mod page;
pub(crate) mod parts;
pub(crate) mod plans_menu;
pub(crate) mod popover;
pub mod prices;
pub(crate) mod sources;
pub(crate) mod stages;
pub mod state;
pub(crate) mod stock;
pub(crate) mod tree;

pub(crate) use inputs::{PRICE_RULES, price_text, price_word};
pub use page::{BuildPage, show};

/// The setting that names the character the saved invention skills were read from. It is empty once a
/// level was set by hand.
pub(crate) const SKILLS_FROM: &str = "invention.skills_from";
