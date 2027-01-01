//! The net worth page's read on the background worker, with its own store and game data.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mop_core::industry::TypeId;
use mop_core::net_worth::{CharacterKey, Part, joined};
use mop_sde::query::Sde;
use mop_store::Store;
use mop_store::net_worth::Account;

use super::ValuedPoint;
use super::load::{HiddenPoint, load, load_hidden};

/// What the net worth page reads at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    /// One valued point per day, oldest first.
    pub points: Vec<ValuedPoint>,
    /// The point before the last, valued at the last point's prices.
    pub repriced: Option<ValuedPoint>,
    /// The points the player took off the chart, of any date, newest first.
    pub hidden: Vec<HiddenPoint>,
    /// Why the prices could not be read; the points are then valued without any.
    pub price_error: Option<String>,
    /// Every character with any record, ids first then names.
    pub characters: Vec<CharacterKey>,
    /// The id of each known character's name, as the records were read with.
    pub known: BTreeMap<String, u64>,
    /// The player's accounts, by name.
    pub accounts: Vec<Account>,
    /// The names of the last point's unpriced types; one the game data does not hold is absent.
    pub names: BTreeMap<TypeId, String>,
}

/// Reads the net worth range from `from` to `now` with its own connections.
///
/// The store opens as the Wallet page's history read does. The game data is opened only when its
/// file exists, and a failed open is an error. Every part is shown and the PLEX vault counts. A
/// record that names a character in `known` counts as that character's.
pub fn read(
    user_db: &Path,
    sde_path: &Path,
    from: i64,
    now: i64,
    known: &BTreeMap<String, u64>,
) -> Result<Read, String> {
    let mut store = Store::open(user_db, now)
        .map_err(|error| format!("Could not open the store: {error}"))?
        .store;
    let sde = if sde_path.exists() {
        Some(
            Sde::open(sde_path)
                .map_err(|error| format!("Could not read the game data: {error}"))?,
        )
    } else {
        None
    };
    let shown: BTreeSet<Part> = Part::ALL.iter().copied().collect();
    let loaded = load(
        &mut store,
        sde.as_ref(),
        from,
        now,
        &shown,
        true,
        &BTreeSet::new(),
        known,
    )?;
    let hidden = load_hidden(&mut store, sde.as_ref(), known)?;
    let characters: Vec<CharacterKey> = store
        .net_worth_characters()
        .map_err(|error| format!("Could not read the net worth characters: {error}"))?
        .iter()
        .map(|key| joined(key, known))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let accounts = store
        .accounts()
        .map_err(|error| format!("Could not read the accounts: {error}"))?;
    let mut names = BTreeMap::new();
    if let (Some(sde), Some(last)) = (sde.as_ref(), loaded.points.last()) {
        for type_id in last.unpriced.keys() {
            if let Some(item) = sde
                .item(*type_id)
                .map_err(|error| format!("Could not read the game data: {error}"))?
            {
                names.insert(*type_id, item.name);
            }
        }
    }
    Ok(Read {
        points: loaded.points,
        repriced: loaded.previous_at_latest_prices,
        hidden,
        price_error: loaded.error,
        characters,
        known: known.clone(),
        accounts,
        names,
    })
}
