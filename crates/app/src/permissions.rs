//! The permissions the player ticks before a login, and what each page needs from the login
//! characters.

use std::collections::BTreeSet;

use mop_esi::characters::Character;
use mop_esi::permissions as scopes;
use mop_store::{Store, StoreError};

use crate::rail::Page;

/// The settings key of the ticked permissions.
const KEY: &str = "login.permissions";

/// What a new login asks for until the player changes it: the group "Used now" and Item windows.
pub fn defaults() -> BTreeSet<&'static str> {
    let mut ticked: BTreeSet<&'static str> = scopes::GROUPS[0]
        .items
        .iter()
        .map(|item| item.scope)
        .collect();
    ticked.insert(scopes::ITEM_WINDOWS);
    ticked
}

/// The saved ticks, or the defaults when none were saved. Unknown names in the saved text are
/// ignored; if nothing known is left, the defaults.
pub fn load(store: &Store) -> Result<BTreeSet<&'static str>, StoreError> {
    let Some(text) = store.setting(KEY)? else {
        return Ok(defaults());
    };
    let ticked: BTreeSet<&'static str> = text
        .lines()
        .map(str::trim)
        .filter_map(|line| {
            scopes::GROUPS
                .iter()
                .flat_map(|group| group.items)
                .map(|item| item.scope)
                .find(|scope| *scope == line)
        })
        .collect();
    if ticked.is_empty() {
        Ok(defaults())
    } else {
        Ok(ticked)
    }
}

/// Saves the ticks, one scope per line in GROUPS order.
pub fn save(store: &mut Store, ticked: &BTreeSet<&'static str>) -> Result<(), StoreError> {
    let text = in_order(ticked).join("\n");
    store.set_setting(KEY, &text)
}

/// The ticked scopes in GROUPS order, for the login.
pub fn in_order(ticked: &BTreeSet<&'static str>) -> Vec<&'static str> {
    scopes::GROUPS
        .iter()
        .flat_map(|group| group.items)
        .filter(|item| ticked.contains(item.scope))
        .map(|item| item.scope)
        .collect()
}

/// What one permission is missing from: its label and the names of the login characters without
/// it, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub label: &'static str,
    pub characters: Vec<String>,
}

/// The scopes `page` needs, in GROUPS order.
fn needed(page: Page) -> &'static [&'static str] {
    match page {
        Page::Markets => &[
            scopes::STRUCTURE_NAMES,
            scopes::MARKET_ORDERS,
            scopes::STRUCTURE_MARKETS,
            scopes::STRUCTURE_SEARCH,
            scopes::WALLET,
        ],
        Page::Orders => &[scopes::STRUCTURE_NAMES, scopes::MARKET_ORDERS],
        Page::Stockpiles | Page::Build => &[
            scopes::ASSETS,
            scopes::STRUCTURE_NAMES,
            scopes::MARKET_ORDERS,
            scopes::JOBS,
        ],
        Page::WhatToBuild | Page::Today => &[
            scopes::ASSETS,
            scopes::STRUCTURE_NAMES,
            scopes::MARKET_ORDERS,
            scopes::JOBS,
            scopes::WALLET,
        ],
        Page::Assets => &[scopes::ASSETS, scopes::STRUCTURE_NAMES],
        Page::NetWorth => &[
            scopes::ASSETS,
            scopes::MARKET_ORDERS,
            scopes::JOBS,
            scopes::WALLET,
            scopes::CONTRACTS,
        ],
        Page::Wallet => &[scopes::STRUCTURE_NAMES, scopes::WALLET],
        Page::Contracts => &[scopes::STRUCTURE_NAMES, scopes::CONTRACTS],
        Page::Jobs => &[scopes::STRUCTURE_NAMES, scopes::JOBS],
        Page::Setup => &[scopes::STRUCTURE_NAMES, scopes::SKILLS, scopes::STANDINGS],
        Page::Characters => &[],
    }
}

/// What `page` needs and some login character lacks, in GROUPS order. Empty when nothing is
/// missing or nobody is logged in.
pub fn missing(page: Page, characters: &[Character]) -> Vec<Missing> {
    if characters.is_empty() {
        return Vec::new();
    }
    let needed = needed(page);
    let mut missing = Vec::new();
    for group in &scopes::GROUPS {
        for item in group.items {
            if !needed.contains(&item.scope) {
                continue;
            }
            let without: Vec<String> = characters
                .iter()
                .filter(|character| !character.permits(item.scope))
                .map(|character| character.name.clone())
                .collect();
            if !without.is_empty() {
                missing.push(Missing {
                    label: item.label,
                    characters: without,
                });
            }
        }
    }
    missing
}

/// `Not permitted: Market orders (Kessa Dorn, Tamo Rhul), Structure names (Kessa Dorn)`, or `None`
/// when nothing is missing.
pub fn missing_text(missing: &[Missing]) -> Option<String> {
    if missing.is_empty() {
        return None;
    }
    let parts: Vec<String> = missing
        .iter()
        .map(|entry| format!("{} ({})", entry.label, entry.characters.join(", ")))
        .collect();
    Some(format!("Not permitted: {}", parts.join(", ")))
}

#[cfg(test)]
mod tests {
    use mop_esi::characters::Login;
    use tempfile::TempDir;

    use super::*;

    const ELEVEN: [&str; 11] = [
        scopes::ASSETS,
        scopes::STRUCTURE_NAMES,
        scopes::MARKET_ORDERS,
        scopes::STRUCTURE_MARKETS,
        scopes::STRUCTURE_SEARCH,
        scopes::JOBS,
        scopes::WALLET,
        scopes::CONTRACTS,
        scopes::SKILLS,
        scopes::STANDINGS,
        scopes::ITEM_WINDOWS,
    ];

    fn open_store() -> (TempDir, Store) {
        let dir = TempDir::new().expect("a temp folder");
        let store = Store::open(&dir.path().join("user.sqlite"), 1_000)
            .expect("the store opens")
            .store;
        (dir, store)
    }

    fn character(name: &str, scopes: &[&str]) -> Character {
        Character {
            id: 1,
            name: name.to_owned(),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
            added_at: 0,
            login: Login::Ok,
        }
    }

    #[test]
    fn defaults_are_the_used_now_group_and_item_windows() {
        let defaults = defaults();
        assert_eq!(defaults.len(), 11);
        let expected: BTreeSet<&str> = ELEVEN.into_iter().collect();
        assert_eq!(defaults, expected);
        assert_eq!(in_order(&defaults), ELEVEN);
    }

    #[test]
    fn save_and_load_round_trip_in_groups_order() {
        let (_dir, mut store) = open_store();
        let ticked: BTreeSet<&'static str> =
            [scopes::WALLET, scopes::ASSETS, scopes::ITEM_WINDOWS].into();
        save(&mut store, &ticked).expect("save");
        assert_eq!(
            store.setting(KEY).expect("read"),
            Some(format!(
                "{}\n{}\n{}",
                scopes::ASSETS,
                scopes::WALLET,
                scopes::ITEM_WINDOWS
            ))
        );
        assert_eq!(load(&store).expect("load"), ticked);
    }

    #[test]
    fn load_defaults_when_missing_empty_or_only_unknown_lines() {
        let (_dir, mut store) = open_store();
        assert_eq!(load(&store).expect("missing"), defaults());
        store
            .set_setting(KEY, &format!("made.up\n{}\nnot-a-scope", scopes::ASSETS))
            .expect("unknown lines");
        assert_eq!(
            load(&store).expect("unknown"),
            BTreeSet::from([scopes::ASSETS])
        );
        store.set_setting(KEY, "").expect("empty");
        assert_eq!(load(&store).expect("empty"), defaults());
        store
            .set_setting(KEY, "made.up\nnot-a-scope")
            .expect("only unknown");
        assert_eq!(load(&store).expect("only unknown"), defaults());
    }

    #[test]
    fn missing_for_every_page_with_only_item_windows() {
        let login = [character("Kessa Dorn", &[scopes::ITEM_WINDOWS])];
        let expected: [(Page, &[&str]); 13] = [
            (
                Page::Markets,
                &[
                    "Structure names",
                    "Market orders",
                    "Structure markets",
                    "Structure search",
                    "Wallet",
                ],
            ),
            (Page::Orders, &["Structure names", "Market orders"]),
            (
                Page::Stockpiles,
                &["Assets", "Structure names", "Market orders", "Jobs"],
            ),
            (
                Page::Build,
                &["Assets", "Structure names", "Market orders", "Jobs"],
            ),
            (
                Page::WhatToBuild,
                &[
                    "Assets",
                    "Structure names",
                    "Market orders",
                    "Jobs",
                    "Wallet",
                ],
            ),
            (Page::Assets, &["Assets", "Structure names"]),
            (
                Page::NetWorth,
                &["Assets", "Market orders", "Jobs", "Wallet", "Contracts"],
            ),
            (Page::Wallet, &["Structure names", "Wallet"]),
            (Page::Contracts, &["Structure names", "Contracts"]),
            (Page::Jobs, &["Structure names", "Jobs"]),
            (Page::Setup, &["Structure names", "Skills", "Standings"]),
            (
                Page::Today,
                &[
                    "Assets",
                    "Structure names",
                    "Market orders",
                    "Jobs",
                    "Wallet",
                ],
            ),
            (Page::Characters, &[]),
        ];
        for (page, labels) in expected {
            let missing = missing(page, &login);
            let found: Vec<&str> = missing.iter().map(|entry| entry.label).collect();
            assert_eq!(found, labels, "{page:?}");
            for entry in &missing {
                assert_eq!(entry.characters, vec!["Kessa Dorn".to_owned()]);
            }
        }
        let pages: Vec<Page> = expected.iter().map(|(page, _)| *page).collect();
        assert_eq!(pages.len(), Page::ALL.len());
        for page in Page::ALL {
            assert!(pages.contains(&page), "{page:?}");
        }
    }

    #[test]
    fn missing_is_empty_with_an_empty_scope_set_or_no_login() {
        let unknown = [character("Kessa Dorn", &[])];
        for page in Page::ALL {
            assert!(missing(page, &unknown).is_empty(), "{page:?}");
            assert!(missing(page, &[]).is_empty(), "{page:?}");
        }
    }

    #[test]
    fn missing_text_names_the_missing_permissions_and_characters() {
        let kessa = character("Kessa Dorn", &[scopes::ITEM_WINDOWS]);
        let tamo = character("Tamo Rhul", &[scopes::STRUCTURE_NAMES]);
        let entries = missing(Page::Orders, &[kessa, tamo]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].label, "Structure names");
        assert_eq!(entries[0].characters, vec!["Kessa Dorn".to_owned()]);
        assert_eq!(entries[1].label, "Market orders");
        assert_eq!(
            entries[1].characters,
            vec!["Kessa Dorn".to_owned(), "Tamo Rhul".to_owned()]
        );
        assert_eq!(
            missing_text(&entries),
            Some(
                "Not permitted: Structure names (Kessa Dorn), Market orders (Kessa Dorn, Tamo Rhul)"
                    .to_owned()
            )
        );
        let in_example_order = [
            Missing {
                label: "Market orders",
                characters: vec!["Kessa Dorn".to_owned(), "Tamo Rhul".to_owned()],
            },
            Missing {
                label: "Structure names",
                characters: vec!["Kessa Dorn".to_owned()],
            },
        ];
        assert_eq!(
            missing_text(&in_example_order),
            Some(
                "Not permitted: Market orders (Kessa Dorn, Tamo Rhul), Structure names (Kessa Dorn)"
                    .to_owned()
            )
        );
        assert_eq!(missing_text(&[]), None);
    }
}
