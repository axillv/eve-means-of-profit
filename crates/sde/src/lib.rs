//! The game's static data: item names, volumes and blueprint recipes, kept in a local database.
//!
//! [`import`] reads a download and writes a fresh database. [`Sde`] answers queries from it.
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

pub mod decryptor;
pub mod error;
pub mod facility;
pub mod fetch;
pub mod import;
pub mod invention;
pub mod map;
pub mod query;
pub mod schema;
pub mod statements;
pub mod stations;

pub use error::SdeError;
pub use facility::{
    Facility, FacilityError, FacilityNeed, Rig, Security, Structure, StructureKind,
};
pub use fetch::{
    Fetch, FetchError, HttpFetch, LATEST_URL, download_and_import, download_and_prepare,
    latest_build, needs_update, update_due, zip_url,
};
pub use import::{ImportReport, import, install, prepare};
pub use invention::{InventionActivity, InventionProduct, SkillRequirement};
pub use map::{MapError, RouteKind, SolarSystem, StarMap};
pub use query::{Item, Sde, SdeBuild};
pub use stations::Station;
