//! The EVE permissions the app knows, in the four groups the login dialog shows, with the scope
//! strings EVE uses and their labels.

/// The scope that reads a character's assets.
pub const ASSETS: &str = "esi-assets.read_assets.v1";
/// The scope that reads structure names.
pub const STRUCTURE_NAMES: &str = "esi-universe.read_structures.v1";
/// The scope that reads a character's market orders.
pub const MARKET_ORDERS: &str = "esi-markets.read_character_orders.v1";
/// The scope that reads a structure's market orders.
pub const STRUCTURE_MARKETS: &str = "esi-markets.structure_markets.v1";
/// The scope that searches player structures.
pub const STRUCTURE_SEARCH: &str = "esi-search.search_structures.v1";
/// The scope that reads a character's industry jobs.
pub const JOBS: &str = "esi-industry.read_character_jobs.v1";
/// The scope that reads a character's wallet.
pub const WALLET: &str = "esi-wallet.read_character_wallet.v1";
/// The scope that reads a character's contracts.
pub const CONTRACTS: &str = "esi-contracts.read_character_contracts.v1";
/// The scope that reads a character's skills.
pub const SKILLS: &str = "esi-skills.read_skills.v1";
/// The scope that reads a character's standings.
pub const STANDINGS: &str = "esi-characters.read_standings.v1";
/// The scope that opens item windows in the game client.
pub const ITEM_WINDOWS: &str = "esi-ui.open_window.v1";

/// One permission: what it is called and the scope EVE is asked for.
pub struct Permission {
    pub label: &'static str,
    pub scope: &'static str,
}

/// A group of permissions with the title above them.
pub struct Group {
    pub title: &'static str,
    pub items: &'static [Permission],
}

pub const GROUPS: [Group; 4] = [
    Group {
        title: "Used now",
        items: &[
            Permission {
                label: "Assets",
                scope: ASSETS,
            },
            Permission {
                label: "Structure names",
                scope: STRUCTURE_NAMES,
            },
            Permission {
                label: "Market orders",
                scope: MARKET_ORDERS,
            },
            Permission {
                label: "Structure markets",
                scope: STRUCTURE_MARKETS,
            },
            Permission {
                label: "Structure search",
                scope: STRUCTURE_SEARCH,
            },
            Permission {
                label: "Jobs",
                scope: JOBS,
            },
            Permission {
                label: "Wallet",
                scope: WALLET,
            },
            Permission {
                label: "Contracts",
                scope: CONTRACTS,
            },
            Permission {
                label: "Skills",
                scope: SKILLS,
            },
            Permission {
                label: "Standings",
                scope: STANDINGS,
            },
        ],
    },
    Group {
        title: "Not used yet",
        items: &[
            Permission {
                label: "Waypoints",
                scope: "esi-ui.write_waypoint.v1",
            },
            Permission {
                label: "Blueprints",
                scope: "esi-characters.read_blueprints.v1",
            },
            Permission {
                label: "Mining ledger",
                scope: "esi-industry.read_character_mining.v1",
            },
            Permission {
                label: "Loyalty points",
                scope: "esi-characters.read_loyalty.v1",
            },
            Permission {
                label: "Planetary colonies",
                scope: "esi-planets.manage_planets.v1",
            },
            Permission {
                label: "Location",
                scope: "esi-location.read_location.v1",
            },
            Permission {
                label: "Implants",
                scope: "esi-clones.read_implants.v1",
            },
            Permission {
                label: "Clones",
                scope: "esi-clones.read_clones.v1",
            },
            Permission {
                label: "Skill queue",
                scope: "esi-skills.read_skillqueue.v1",
            },
            Permission {
                label: "Fittings",
                scope: "esi-fittings.read_fittings.v1",
            },
            Permission {
                label: "R&D agents",
                scope: "esi-characters.read_agents_research.v1",
            },
        ],
    },
    Group {
        title: "Corporation",
        items: &[
            Permission {
                label: "Roles",
                scope: "esi-characters.read_corporation_roles.v1",
            },
            Permission {
                label: "Assets",
                scope: "esi-assets.read_corporation_assets.v1",
            },
            Permission {
                label: "Blueprints",
                scope: "esi-corporations.read_blueprints.v1",
            },
            Permission {
                label: "Jobs",
                scope: "esi-industry.read_corporation_jobs.v1",
            },
            Permission {
                label: "Orders",
                scope: "esi-markets.read_corporation_orders.v1",
            },
            Permission {
                label: "Contracts",
                scope: "esi-contracts.read_corporation_contracts.v1",
            },
            Permission {
                label: "Wallets",
                scope: "esi-wallet.read_corporation_wallets.v1",
            },
            Permission {
                label: "Division names",
                scope: "esi-corporations.read_divisions.v1",
            },
            Permission {
                label: "Structures",
                scope: "esi-corporations.read_structures.v1",
            },
            Permission {
                label: "Mining",
                scope: "esi-industry.read_corporation_mining.v1",
            },
        ],
    },
    Group {
        title: "In-game actions",
        items: &[Permission {
            label: "Item windows",
            scope: ITEM_WINDOWS,
        }],
    },
];

/// The label of `scope`, or `None` when the app does not know it.
pub fn label(scope: &str) -> Option<&'static str> {
    GROUPS
        .iter()
        .flat_map(|group| group.items)
        .find(|item| item.scope == scope)
        .map(|item| item.label)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::auth::SCOPES;
    use crate::characters::{Character, Login};
    use crate::error::EsiError;

    #[test]
    fn the_table_holds_all_32_scopes_once_in_the_four_groups() {
        let lengths: Vec<usize> = GROUPS.iter().map(|group| group.items.len()).collect();
        assert_eq!(lengths, vec![10, 11, 10, 1]);
        let titles: Vec<&str> = GROUPS.iter().map(|group| group.title).collect();
        assert_eq!(
            titles,
            vec!["Used now", "Not used yet", "Corporation", "In-game actions"]
        );
        let table: Vec<(&str, &str)> = GROUPS
            .iter()
            .flat_map(|group| group.items.iter().map(|item| (item.label, item.scope)))
            .collect();
        assert_eq!(
            table,
            vec![
                ("Assets", "esi-assets.read_assets.v1"),
                ("Structure names", "esi-universe.read_structures.v1"),
                ("Market orders", "esi-markets.read_character_orders.v1"),
                ("Structure markets", "esi-markets.structure_markets.v1"),
                ("Structure search", "esi-search.search_structures.v1"),
                ("Jobs", "esi-industry.read_character_jobs.v1"),
                ("Wallet", "esi-wallet.read_character_wallet.v1"),
                ("Contracts", "esi-contracts.read_character_contracts.v1"),
                ("Skills", "esi-skills.read_skills.v1"),
                ("Standings", "esi-characters.read_standings.v1"),
                ("Waypoints", "esi-ui.write_waypoint.v1"),
                ("Blueprints", "esi-characters.read_blueprints.v1"),
                ("Mining ledger", "esi-industry.read_character_mining.v1"),
                ("Loyalty points", "esi-characters.read_loyalty.v1"),
                ("Planetary colonies", "esi-planets.manage_planets.v1"),
                ("Location", "esi-location.read_location.v1"),
                ("Implants", "esi-clones.read_implants.v1"),
                ("Clones", "esi-clones.read_clones.v1"),
                ("Skill queue", "esi-skills.read_skillqueue.v1"),
                ("Fittings", "esi-fittings.read_fittings.v1"),
                ("R&D agents", "esi-characters.read_agents_research.v1"),
                ("Roles", "esi-characters.read_corporation_roles.v1"),
                ("Assets", "esi-assets.read_corporation_assets.v1"),
                ("Blueprints", "esi-corporations.read_blueprints.v1"),
                ("Jobs", "esi-industry.read_corporation_jobs.v1"),
                ("Orders", "esi-markets.read_corporation_orders.v1"),
                ("Contracts", "esi-contracts.read_corporation_contracts.v1"),
                ("Wallets", "esi-wallet.read_corporation_wallets.v1"),
                ("Division names", "esi-corporations.read_divisions.v1"),
                ("Structures", "esi-corporations.read_structures.v1"),
                ("Mining", "esi-industry.read_corporation_mining.v1"),
                ("Item windows", "esi-ui.open_window.v1"),
            ]
        );
        let scopes: BTreeSet<&str> = table.iter().map(|(_, scope)| *scope).collect();
        let expected: BTreeSet<&str> = SCOPES.into_iter().collect();
        assert_eq!(scopes, expected);
    }

    #[test]
    fn label_names_each_scope_and_returns_none_for_an_unknown_one() {
        for group in &GROUPS {
            for item in group.items {
                assert_eq!(label(item.scope), Some(item.label));
            }
        }
        assert_eq!(label("made.up.scope"), None);
    }

    #[test]
    fn permits_holds_the_scope_and_an_empty_list_allows_everything() {
        let character = |scopes: &[&str]| Character {
            id: 1,
            name: "Pilot".to_owned(),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
            added_at: 0,
            login: Login::Ok,
        };
        let held = character(&[ASSETS, WALLET]);
        assert!(held.permits(ASSETS));
        assert!(held.permits(WALLET));
        assert!(!held.permits(MARKET_ORDERS));
        let unknown = character(&[]);
        assert!(unknown.permits(ASSETS));
        assert!(unknown.permits(MARKET_ORDERS));
    }

    #[test]
    fn no_permission_names_the_label_and_what_to_do() {
        let error = EsiError::NoPermission {
            permission: "Market orders",
        };
        assert_eq!(
            error.to_string(),
            "the login has no permission for Market orders. Tick it under Characters, Permissions, then log in again"
        );
    }
}
