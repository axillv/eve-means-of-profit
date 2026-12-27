//! The kept contracts of the login characters, read from the user database on the worker.

use std::collections::BTreeSet;
use std::path::Path;

use mop_core::contracts::{self, ContractList, ReadTimes};
use mop_core::industry::TypeId;
use mop_store::Store;
use mop_store::contracts::KeptContract;

/// One login character the page lists, and when its other data was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: u64,
    pub name: String,
    pub times: ReadTimes,
    /// When EVE made the held contract list; `None` when the login may not read contracts, or they
    /// were never read.
    pub listed_at: Option<i64>,
}

/// One character's kept contracts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterContracts {
    pub listed: Listed,
    pub contracts: Vec<KeptContract>,
}

/// Reads the listed characters' kept contracts with its own store. Runs on the worker.
pub fn read(
    user_db: &Path,
    now: i64,
    characters: &[Listed],
) -> Result<Vec<CharacterContracts>, String> {
    let mut store = Store::open(user_db, now)
        .map_err(|error| format!("Could not open the store: {error}"))?
        .store;
    characters
        .iter()
        .map(|listed| {
            let contracts = store
                .contracts(listed.id)
                .map_err(|error| format!("Could not read the contracts: {error}"))?;
            Ok(CharacterContracts {
                listed: listed.clone(),
                contracts,
            })
        })
        .collect()
}

/// Brings each kept contract up to the newest copy any own character holds, as net worth does.
pub fn catch_up(characters: &mut [CharacterContracts], lists: Vec<ContractList<'_>>) {
    let newest = contracts::newest(lists);
    for character in characters {
        let Some(at) = character.listed.listed_at else {
            continue;
        };
        for kept in &mut character.contracts {
            contracts::catch_up(&mut kept.contract, at, &newest);
        }
    }
}

/// The item types, places and parties the contracts name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ids {
    pub types: BTreeSet<TypeId>,
    pub places: BTreeSet<i64>,
    pub parties: BTreeSet<i64>,
}

pub fn ids(characters: &[CharacterContracts]) -> Ids {
    let mut ids = Ids::default();
    for kept in characters.iter().flat_map(|character| &character.contracts) {
        let contract = &kept.contract;
        ids.types
            .extend(contract.items.list().iter().map(|item| item.type_id));
        ids.places.extend(
            [contract.start_location_id, contract.end_location_id]
                .into_iter()
                .flatten(),
        );
        ids.parties.extend(
            [
                contract.issuer_id,
                contract.issuer_corporation_id,
                contract.assignee_id,
                contract.acceptor_id,
            ]
            .into_iter()
            .filter(|id| *id > 0),
        );
    }
    ids
}
