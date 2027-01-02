//! Wallet history read from the user database on the worker, the characters the Wallet page
//! lists, and each character's current asset value for its setup card.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mop_core::money::Money;
use mop_core::net_worth::{CharacterKey, Part, join_names, points};
use mop_store::Store;
use mop_store::hub_sales::Placement;
use mop_store::wallet::{JournalRow, TransactionRow};

use crate::Shared;
use crate::build::inputs::rule_name;
use crate::net_worth::data::load as net_worth_load;
use crate::session::{Session, Source};

/// One character the Wallet page lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: u64,
    pub name: String,
    /// Whether the character is logged in here. One known only from jEve is left out of the
    /// history when it has no kept wallet rows.
    pub login: bool,
}

/// Every listed character's kept wallet history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub characters: Vec<CharacterHistory>,
}

/// One character's kept wallet rows, in the order the store keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterHistory {
    pub id: u64,
    pub name: String,
    pub journal: Vec<JournalRow>,
    /// When EVE's journal was last read; `None` for a history that only an import gave.
    pub fetched_at: Option<i64>,
    pub transactions: Vec<TransactionRow>,
    pub placements: Vec<Placement>,
}

/// Each character's asset value at the newest net worth point, and the price rule behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worth {
    pub by_character: BTreeMap<u64, Money>,
    pub label: String,
}

/// The characters the Wallet page may list: the login characters in the session's order, then
/// jEve's characters the session takes from jEve, by name. Reads nothing from the store:
/// [`read_history`] drops a jEve character without kept wallet rows.
pub fn listed(session: &Session) -> Vec<Listed> {
    let mut out: Vec<Listed> = session
        .characters()
        .iter()
        .map(|character| Listed {
            id: character.id,
            name: character.name.clone(),
            login: true,
        })
        .collect();
    let login_ids: BTreeSet<u64> = out.iter().map(|character| character.id).collect();
    let Some(jeve) = session.jeve() else {
        return out;
    };
    let mut extra = Vec::new();
    for held in &jeve.characters {
        let Ok(id) = u64::try_from(held.character_id) else {
            continue;
        };
        if login_ids.contains(&id) || session.source(id) != Some(Source::Jeve) {
            continue;
        }
        extra.push(Listed {
            id,
            name: held.name.clone(),
            login: false,
        });
    }
    extra.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    out.extend(extra);
    out
}

/// Reads the listed characters' kept wallet rows with its own store. Runs on the worker.
pub fn read_history(user_db: &Path, now: i64, characters: &[Listed]) -> Result<History, String> {
    let mut store = Store::open(user_db, now)
        .map_err(|error| format!("Could not open the store: {error}"))?
        .store;
    let mut out = Vec::with_capacity(characters.len());
    for listed in characters {
        let journal = store
            .kept_journal(listed.id)
            .map_err(|error| format!("Could not read the wallet journal: {error}"))?;
        let transactions = store
            .kept_transactions(listed.id)
            .map_err(|error| format!("Could not read the wallet transactions: {error}"))?;
        if !listed.login && journal.is_empty() && transactions.is_empty() {
            continue;
        }
        let fetched_at = store
            .journal_fetched_at(listed.id)
            .map_err(|error| format!("Could not read the wallet journal: {error}"))?;
        let placements = store
            .placements(listed.id)
            .map_err(|error| format!("Could not read the wallet placements: {error}"))?;
        out.push(CharacterHistory {
            id: listed.id,
            name: listed.name.clone(),
            journal,
            fetched_at,
            transactions,
            placements,
        });
    }
    Ok(History { characters: out })
}

/// The ids to name: every trade's client, and the second party of every sales tax line.
pub fn party_ids(history: &History) -> BTreeSet<i64> {
    let mut ids = BTreeSet::new();
    for character in &history.characters {
        for row in &character.transactions {
            ids.insert(row.client_id);
        }
        for row in &character.journal {
            if row.ref_type == "transaction_tax"
                && let Some(second) = row.second_party_id
            {
                ids.insert(second);
            }
        }
    }
    ids
}

/// Each character's assets at the newest net worth point, valued at the point's prices and the
/// saved price rule. Only that point is valued, however old it is.
pub fn worth(cx: &mut Shared) -> Result<Worth, String> {
    let rule = cx
        .store
        .value_price()
        .map_err(|error| format!("Could not read the value price: {error}"))?;
    let label = format!("Assets at {}", rule_name(rule));
    let now = (cx.clock)();
    let known = crate::net_worth::known_names(&cx.store, &cx.session)
        .map_err(|error| format!("Could not read net worth: {error}"))?;
    // The records of one moment carry each character's latest one before it.
    let mut records = cx
        .store
        .records(now, now)
        .map_err(|error| format!("Could not read net worth: {error}"))?;
    join_names(&mut records, &known);
    // Not the newest record: imported history the app's own data wins over makes no point.
    let latest = points(&records).points.last().map(|point| point.at);
    let mut newest = None;
    if let Some(from) = latest {
        let mut loaded = net_worth_load::load(
            &mut cx.store,
            cx.sde.as_ref(),
            from,
            now,
            &BTreeSet::from([Part::Assets]),
            false,
            &BTreeSet::new(),
            &known,
        )?;
        if let Some(error) = loaded.error {
            return Err(error);
        }
        newest = loaded.points.pop();
    }
    let mut by_character = BTreeMap::new();
    if let Some(point) = newest {
        for (key, member) in point.members {
            if let CharacterKey::Id(id) = key {
                let assets = member
                    .parts
                    .get(&Part::Assets)
                    .copied()
                    .unwrap_or(Money::ZERO);
                by_character.insert(id, assets);
            }
        }
    }
    Ok(Worth {
        by_character,
        label,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::sync::Arc;

    use egui::Context;
    use mop_core::industry::TypeId;
    use mop_core::money::Money;
    use mop_core::net_worth::{CharacterKey, Record, Snapshot};
    use mop_core::stock::CharacterAssets;
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::places::StructureNames;
    use mop_jeve::{JeveCharacter, JeveData};
    use mop_market::book::PriceRule;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse, Side, SummaryRow};
    use mop_sde::{Fetch, FetchError};
    use mop_store::Density;
    use mop_store::hub_sales::Placement;
    use mop_store::price_history::PointPrices;
    use mop_store::wallet::{JournalRow, TransactionRow};
    use tempfile::TempDir;

    use super::{History, Listed, listed, party_ids, read_history, worth};
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Saved, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_800_000_000;
    const CHARACTER_A: u64 = 90_000_001;
    const CHARACTER_B: u64 = 90_000_002;
    const TYPE_A: TypeId = 34;
    const TYPE_B: TypeId = 35;

    struct NoNetwork;

    impl Fetch for NoNetwork {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    struct NoHttp;

    impl BytesHttp for NoHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    struct NoPlex;

    impl Http for NoPlex {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn shared(dir: &TempDir) -> Shared {
        let store = mop_store::Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: None,
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(NoPlex),
            copy_notices: Arc::new(std::sync::Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: mop_esi::industry::IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn journal(id: i64, at: i64, ref_type: &str, second: Option<i64>) -> JournalRow {
        JournalRow {
            id,
            at,
            ref_type: ref_type.to_owned(),
            ref_id: None,
            first_party_id: None,
            second_party_id: second,
            amount: Some(isk("-10.00")),
            balance: Some(isk("990.00")),
            reason: None,
            tax: None,
            tax_receiver_id: None,
            context_id: None,
            context_id_type: None,
            description: format!("line {id}"),
        }
    }

    fn transaction(id: i64, at: i64, client: i64) -> TransactionRow {
        TransactionRow {
            transaction_id: id,
            at,
            client_id: client,
            is_buy: false,
            is_personal: true,
            journal_ref_id: id,
            location_id: 60_003_760,
            quantity: 5,
            type_id: TYPE_A,
            unit_price: isk("100.00"),
        }
    }

    fn placement(order_id: i64, location_id: i64, issued: i64) -> Placement {
        Placement {
            order_id,
            location_id,
            issued,
        }
    }

    fn character(id: u64, name: &str) -> Character {
        Character {
            id,
            name: name.to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn jeve_character(id: i64, name: &str) -> JeveCharacter {
        JeveCharacter {
            character_id: id,
            name: name.to_owned(),
            shown: true,
            login_expired: false,
            assets_updated: None,
            assets: CharacterAssets {
                character_id: id,
                updated: None,
                assets: Vec::new(),
            },
            blueprints: Vec::new(),
        }
    }

    fn jeve(characters: Vec<JeveCharacter>) -> JeveData {
        JeveData {
            characters,
            skipped_corporations: 0,
            orphan_rows: 0,
            unnamed_rows: 0,
        }
    }

    #[test]
    fn a_worker_read_returns_the_kept_rows_in_listed_order() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("user.sqlite");
        {
            let mut store = mop_store::Store::open(&path, NOW).expect("open").store;
            store
                .save_journal(
                    CHARACTER_A,
                    NOW,
                    &[journal(20, NOW - 20, "bounty_prizes", None)],
                )
                .expect("save journal");
            store
                .save_transactions(CHARACTER_A, NOW, &[transaction(7, NOW - 10, 5001)])
                .expect("save transactions");
            store
                .record_placements(CHARACTER_A, &[placement(55, 60_003_760, NOW - 30)])
                .expect("save placements");
            store
                .import_journal(CHARACTER_B, &[journal(10, NOW - 40, "insurance", None)])
                .expect("import journal");
        }
        // Mute is known only from jEve and has no kept rows, so the read leaves it out.
        let characters = [
            Listed {
                id: 90_000_009,
                name: "Mute".to_owned(),
                login: false,
            },
            Listed {
                id: CHARACTER_A,
                name: "Kessa Dorn".to_owned(),
                login: true,
            },
            Listed {
                id: CHARACTER_B,
                name: "Tamo Rhul".to_owned(),
                login: false,
            },
        ];
        let history = read_history(&path, NOW, &characters).expect("read");
        assert_eq!(history.characters.len(), 2);
        let first = &history.characters[0];
        assert_eq!(first.id, CHARACTER_A);
        assert_eq!(first.fetched_at, Some(NOW));
        assert_eq!(first.name, "Kessa Dorn");
        assert_eq!(
            first.journal,
            vec![journal(20, NOW - 20, "bounty_prizes", None)]
        );
        assert_eq!(first.transactions, vec![transaction(7, NOW - 10, 5001)]);
        assert_eq!(first.placements, vec![placement(55, 60_003_760, NOW - 30)]);
        let second = &history.characters[1];
        assert_eq!(second.id, CHARACTER_B);
        assert_eq!(second.fetched_at, None, "an import is not a fetch");
        assert_eq!(
            second.journal,
            vec![journal(10, NOW - 40, "insurance", None)]
        );
        assert!(second.transactions.is_empty());
        assert!(second.placements.is_empty());
        assert_eq!(party_ids(&history), BTreeSet::from([5001]));
    }

    #[test]
    fn party_ids_include_transaction_clients_and_sales_tax_second_parties() {
        let history = History {
            characters: vec![
                super::CharacterHistory {
                    id: CHARACTER_A,
                    name: "Kessa Dorn".to_owned(),
                    journal: vec![
                        journal(1, NOW, "transaction_tax", Some(7001)),
                        journal(2, NOW, "brokers_fee", Some(7002)),
                        journal(3, NOW, "transaction_tax", None),
                    ],
                    fetched_at: None,
                    transactions: vec![transaction(1, NOW, 5001), transaction(2, NOW, 5001)],
                    placements: Vec::new(),
                },
                super::CharacterHistory {
                    id: CHARACTER_B,
                    name: "Tamo Rhul".to_owned(),
                    journal: vec![journal(4, NOW, "transaction_tax", Some(7003))],
                    fetched_at: None,
                    transactions: vec![transaction(3, NOW, 5002)],
                    placements: Vec::new(),
                },
            ],
        };
        assert_eq!(
            party_ids(&history),
            BTreeSet::from([5001, 5002, 7001, 7003])
        );
    }

    #[test]
    fn listed_puts_login_characters_first_then_jeve_characters_by_name() {
        let dir = tempfile::tempdir().expect("dir");
        let mut cx = shared(&dir);
        cx.session.set_saved(Saved {
            characters: vec![character(CHARACTER_A, "Kessa Dorn")],
            data: Vec::new(),
            structures: StructureNames::new(),
        });
        cx.session.set_jeve(Some(jeve(vec![
            jeve_character(90_000_003, "Zed"),
            jeve_character(90_000_004, "alpha"),
            jeve_character(i64::try_from(CHARACTER_A).expect("id"), "Kessa Dorn"),
        ])));
        let listed = listed(&cx.session);

        assert_eq!(
            listed,
            vec![
                Listed {
                    id: CHARACTER_A,
                    name: "Kessa Dorn".to_owned(),
                    login: true,
                },
                Listed {
                    id: 90_000_004,
                    name: "alpha".to_owned(),
                    login: false,
                },
                Listed {
                    id: 90_000_003,
                    name: "Zed".to_owned(),
                    login: false,
                },
            ]
        );
    }

    #[test]
    fn worth_values_each_characters_assets_from_the_newest_points_price_copy() {
        let dir = tempfile::tempdir().expect("dir");
        let mut cx = shared(&dir);
        let at = NOW - 60;
        add_point(
            &mut cx,
            at,
            &[(CHARACTER_A, TYPE_A, 10), (CHARACTER_B, TYPE_B, 3)],
        );
        cx.store
            .save_point_prices(&point_copy(at, &[(TYPE_A, "100.00"), (TYPE_B, "200.00")]))
            .expect("price copy");

        let worth = worth(&mut cx).expect("worth");

        assert_eq!(
            worth,
            super::Worth {
                by_character: BTreeMap::from([
                    (CHARACTER_A, isk("1,000.00")),
                    (CHARACTER_B, isk("600.00")),
                ]),
                label: "Assets at Forge sell 5%".to_owned(),
            }
        );
    }

    #[test]
    fn imported_history_newer_than_the_apps_records_leaves_the_asset_worth() {
        let dir = tempfile::tempdir().expect("dir");
        let mut cx = shared(&dir);
        cx.session.put_character(Character {
            id: CHARACTER_A,
            name: "Kessa Dorn".to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        });
        let at = NOW - 120;
        add_point(&mut cx, at, &[(CHARACTER_A, TYPE_A, 10)]);
        cx.store
            .save_point_prices(&point_copy(at, &[(TYPE_A, "100.00")]))
            .expect("price copy");
        cx.store
            .import_records(&[Record {
                character: CharacterKey::Name("Kessa Dorn".to_owned()),
                at: NOW - 60,
                snapshot: Snapshot::Imported(BTreeMap::from([(
                    mop_core::net_worth::Part::Assets,
                    isk("5.00"),
                )])),
            }])
            .expect("the import is written");

        let worth = worth(&mut cx).expect("worth");

        assert_eq!(
            worth.by_character,
            BTreeMap::from([(CHARACTER_A, isk("1,000.00"))])
        );
    }

    #[test]
    fn worth_looks_in_the_last_thirty_days_then_all_history() {
        let dir = tempfile::tempdir().expect("dir");
        let mut cx = shared(&dir);
        let ten_days = NOW - 10 * 86_400;
        add_point(&mut cx, ten_days, &[(CHARACTER_A, TYPE_A, 10)]);
        cx.store
            .save_point_prices(&point_copy(ten_days, &[(TYPE_A, "100.00")]))
            .expect("price copy");
        cx.store
            .set_value_price(PriceRule::BuyFivePercent)
            .expect("saved rule");
        let thirty = worth(&mut cx).expect("worth in thirty days");
        assert_eq!(
            thirty.by_character.get(&CHARACTER_A).copied(),
            Some(isk("1,000.00"))
        );
        assert_eq!(thirty.label, "Assets at Forge buy 5%");

        let dir = tempfile::tempdir().expect("dir");
        let mut cx = shared(&dir);
        let long_ago = NOW - 100 * 86_400;
        add_point(&mut cx, long_ago, &[(CHARACTER_B, TYPE_B, 3)]);
        cx.store
            .save_point_prices(&point_copy(long_ago, &[(TYPE_B, "200.00")]))
            .expect("price copy");
        let all = worth(&mut cx).expect("worth in all history");
        assert_eq!(
            all.by_character.get(&CHARACTER_B).copied(),
            Some(isk("600.00"))
        );
    }

    #[test]
    fn the_worth_label_names_the_saved_rule_as_settings_does() {
        let dir = tempfile::tempdir().expect("dir");
        let mut cx = shared(&dir);
        for (rule, label) in [
            (PriceRule::WalkSell, "Assets at Forge sell 5%"),
            (PriceRule::SellFivePercent, "Assets at Forge sell 5%"),
            (PriceRule::LowestSell, "Assets at Forge sell min"),
            (
                PriceRule::SellWeightedAverage,
                "Assets at Forge sell average",
            ),
            (PriceRule::SellMedian, "Assets at Forge sell median"),
            (PriceRule::HighestBuy, "Assets at Forge buy max"),
            (PriceRule::BuyFivePercent, "Assets at Forge buy 5%"),
            (PriceRule::BuyWeightedAverage, "Assets at Forge buy average"),
            (PriceRule::BuyMedian, "Assets at Forge buy median"),
        ] {
            cx.store.set_value_price(rule).expect("saved rule");
            assert_eq!(worth(&mut cx).expect("worth").label, label, "{rule:?}");
        }
    }

    fn add_point(cx: &mut Shared, at: i64, holdings: &[(u64, TypeId, u64)]) {
        for (character, type_id, quantity) in holdings {
            let mut assets = BTreeMap::new();
            assets.insert(*type_id, *quantity);
            cx.store
                .add_record(&Record {
                    character: CharacterKey::Id(*character),
                    at,
                    snapshot: Snapshot::Seen(mop_core::net_worth::Holdings {
                        wallet: Some(isk("5.00")),
                        assets: Some(assets),
                        sell_orders: None,
                        buy_escrow: None,
                        jobs_output: None,
                        contracts: None,
                    }),
                })
                .expect("point record");
        }
    }

    fn point_copy(at: i64, prices: &[(TypeId, &str)]) -> PointPrices {
        let rows: BTreeMap<_, _> = prices
            .iter()
            .flat_map(|(type_id, price)| {
                let price = isk(price);
                let row = SummaryRow {
                    min: price,
                    max: price,
                    weighted_average: price,
                    median: price,
                    five_percent: price,
                    volume: 1_000,
                    orders: 4,
                };
                [
                    ((*type_id, Side::Sell), row.clone()),
                    ((*type_id, Side::Buy), row),
                ]
            })
            .collect();
        PointPrices {
            at,
            published_at: Some(at.saturating_sub(60)),
            rows,
        }
    }

    #[test]
    fn a_point_without_a_price_copy_values_nothing_for_its_assets() {
        let dir = tempfile::tempdir().expect("dir");
        let mut cx = shared(&dir);
        add_point(&mut cx, NOW - 60, &[(CHARACTER_A, TYPE_A, 10)]);

        let worth = worth(&mut cx).expect("worth");

        assert_eq!(
            worth.by_character.get(&CHARACTER_A).copied(),
            Some(Money::ZERO)
        );
        assert_eq!(worth.label, "Assets at Forge sell 5%");
    }
}
