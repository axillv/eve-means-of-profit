//! Read-only access to jEveAssets' profile file: the characters it lists, and their
//! assets and blueprints. The file also holds login tokens; the reader never selects them.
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

mod error;
mod profiles;
mod read;
mod stockpiles;
mod tracker;
mod wallet;

pub use error::JeveError;
pub use profiles::{ProfileFile, list_profiles, profiles_dir, profiles_dir_in};
pub use read::{BlueprintKind, JeveCharacter, JeveData, OwnedBlueprint, ReadOptions, read_profile};
pub use stockpiles::{
    ImportedStockpile, LeftOut, StockpileImport, read_stockpiles, read_stockpiles_file,
};
pub use tracker::{read_tracker, tracker_path};
pub use wallet::{CharacterWallet, JeveWallet, WalletLine, WalletTrade, read_wallet};
