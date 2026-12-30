//! What each followed hub needs for the items a stockpile follows, worked out as the Markets
//! page's Restock works it out before its buying limits. No network.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::industry::TypeId;
use mop_core::restock;
use mop_core::stockpile::HubNeeds;
use mop_store::hub_sales::Sales;
use mop_store::hubs::RateMode;
use mop_store::orders::OwnOrder;

use crate::Shared;
use crate::build::state::push_error;
use crate::markets::week_sales::{self, WeekSales};
use crate::session::Session;

/// What one hub needs of one item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HubNeed {
    pub(crate) hub_name: String,
    /// Units sold a week at the chosen rate, or `None` when it is not known.
    pub(crate) sold_a_week: Option<u64>,
    pub(crate) stock_days: u64,
    /// Stock days of sales, rounded up, before what is listed is taken off.
    pub(crate) wanted: u64,
    pub(crate) listed: u64,
    /// Units to bring so the hub holds its stock days of sales.
    pub(crate) short: u64,
    /// When the hub read that gave the rate was saved, if a hub read was used.
    pub(crate) read_at: Option<i64>,
}

/// Works out the hub needs of every followed `(hub id, type id)`, returning a need for each
/// wanted key. A need whose rate is not known has `sold_a_week` `None`.
#[expect(
    clippy::too_many_lines,
    reason = "one pass reads each hub once and works out every followed item"
)]
pub(crate) fn load(
    cx: &mut Shared,
    wanted: &BTreeSet<(i64, TypeId)>,
    now: i64,
) -> BTreeMap<(i64, TypeId), HubNeed> {
    let mut out = BTreeMap::new();
    let mut by_hub: BTreeMap<i64, BTreeSet<TypeId>> = BTreeMap::new();
    for &(hub_id, type_id) in wanted {
        by_hub.entry(hub_id).or_default().insert(type_id);
    }
    let all_characters = all_characters(&cx.session);
    let mut region_weeks: BTreeMap<u32, Option<WeekSales>> = BTreeMap::new();
    for (hub_id, types) in by_hub {
        let hub = match cx.store.hub(hub_id) {
            Ok(hub) => hub,
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read hub {hub_id}: {error}"),
                );
                for type_id in types {
                    out.insert((hub_id, type_id), unknown(format!("hub {hub_id}"), 0));
                }
                continue;
            }
        };
        let stock_days = u64::from(hub.stock_days);
        let Ok(characters) = must_characters(cx, hub.id, &all_characters) else {
            for type_id in types {
                out.insert((hub_id, type_id), unknown(hub.name.clone(), stock_days));
            }
            continue;
        };
        let orders = match cx.store.station_orders(hub.to_station, &characters) {
            Ok(orders) => orders.sells,
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read the orders at the hub: {error}"),
                );
                for type_id in types {
                    out.insert((hub_id, type_id), unknown(hub.name.clone(), stock_days));
                }
                continue;
            }
        };
        let stock_list: BTreeSet<TypeId> = match cx.store.hub_stock(hub.id) {
            Ok(list) => list.into_iter().collect(),
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read the hub's stock list: {error}"),
                );
                BTreeSet::new()
            }
        };
        let region = destination_region(cx, hub.to_station);
        let sales = if hub.rate_mode == RateMode::Yours {
            match cx.store.hub_sales(
                hub.to_station,
                hub.from_station,
                &characters,
                region.unwrap_or(0),
                now,
            ) {
                Ok(sales) => Some(sales),
                Err(error) => {
                    push_error(
                        &mut cx.notices,
                        format!("Could not read the hub's sales: {error}"),
                    );
                    None
                }
            }
        } else {
            None
        };
        if let Some(region) = region
            && !region_weeks.contains_key(&region)
        {
            let held = week_sales::held(cx, region, now);
            region_weeks.insert(region, held);
        }
        for type_id in types {
            let Some(listed) = listed_units(&orders, type_id) else {
                push_error(
                    &mut cx.notices,
                    format!(
                        "Could not add up what {} lists of type {type_id}.",
                        hub.name
                    ),
                );
                out.insert((hub_id, type_id), unknown(hub.name.clone(), stock_days));
                continue;
            };
            let (week, read_at) = match hub.rate_mode {
                RateMode::Region => region_rate(cx, &hub, type_id, region, &region_weeks),
                RateMode::Yours => {
                    let own = own_week(sales.as_ref(), type_id);
                    if stock_list.contains(&type_id) {
                        (own, None)
                    } else {
                        match own {
                            Some(units) if units > 0 => (Some(units), None),
                            _ => region_rate(cx, &hub, type_id, region, &region_weeks),
                        }
                    }
                }
            };
            let need = match week {
                Some(week) => match week_need(week, stock_days, listed) {
                    Ok((wanted, short)) => HubNeed {
                        hub_name: hub.name.clone(),
                        sold_a_week: Some(week),
                        stock_days,
                        wanted,
                        listed,
                        short,
                        read_at,
                    },
                    Err(error) => {
                        push_error(
                            &mut cx.notices,
                            format!(
                                "Could not work out how much {} needs of type {type_id}: {error}",
                                hub.name
                            ),
                        );
                        HubNeed {
                            hub_name: hub.name.clone(),
                            sold_a_week: None,
                            stock_days,
                            wanted: 0,
                            listed,
                            short: 0,
                            read_at: None,
                        }
                    }
                },
                None => HubNeed {
                    hub_name: hub.name.clone(),
                    sold_a_week: None,
                    stock_days,
                    wanted: 0,
                    listed,
                    short: 0,
                    read_at: None,
                },
            };
            out.insert((hub_id, type_id), need);
        }
    }
    out
}

/// The needs as the core stockpile calculation reads them: only the keys whose rate is known.
pub(crate) fn core_needs(needs: &BTreeMap<(i64, TypeId), HubNeed>) -> HubNeeds {
    needs
        .iter()
        .filter(|(_, need)| need.sold_a_week.is_some())
        .map(|(key, need)| (*key, need.short))
        .collect()
}

/// The characters to read at the hub: the hub's chosen ones, or every login character when none
/// are chosen.
fn must_characters(cx: &mut Shared, hub_id: i64, all: &[u64]) -> Result<Vec<u64>, ()> {
    match cx.store.hub_characters(hub_id) {
        Ok(chosen) if chosen.is_empty() => Ok(all.to_vec()),
        Ok(chosen) => {
            let mut out = Vec::with_capacity(chosen.len());
            for id in chosen {
                match u64::try_from(id) {
                    Ok(id) => out.push(id),
                    Err(_) => {
                        push_error(
                            &mut cx.notices,
                            format!("Hub {hub_id} lists a character id that is not valid."),
                        );
                        return Err(());
                    }
                }
            }
            Ok(out)
        }
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the hub's characters: {error}"),
            );
            Err(())
        }
    }
}

fn all_characters(session: &Session) -> Vec<u64> {
    session
        .characters()
        .iter()
        .map(|character| character.id)
        .collect()
}

fn destination_region(cx: &Shared, station: i64) -> Option<u32> {
    crate::stockpiles::locate(cx.sde.as_ref()?, &cx.session, station).map(|(_, region)| region)
}

fn listed_units(orders: &BTreeMap<TypeId, Vec<OwnOrder>>, type_id: TypeId) -> Option<u64> {
    crate::markets::sell_ways::listed_units(orders.get(&type_id).map(Vec::as_slice))
}

/// The region's week of sales: the newest saved hub read for the item, else the saved price
/// history for the destination region. `None` when neither knows.
fn region_rate(
    cx: &mut Shared,
    hub: &mop_store::hubs::Hub,
    type_id: TypeId,
    region: Option<u32>,
    region_weeks: &BTreeMap<u32, Option<WeekSales>>,
) -> (Option<u64>, Option<i64>) {
    if let Ok(hub_id) = u64::try_from(hub.id) {
        match cx.store.hub_reads(hub_id, type_id, 1) {
            Ok(reads) => {
                if let Some(read) = reads.last() {
                    return (Some(read.region_7d_units), Some(read.at));
                }
            }
            Err(error) => push_error(
                &mut cx.notices,
                format!("Could not read the hub's saved reads: {error}"),
            ),
        }
    }
    let Some(region) = region else {
        return (None, None);
    };
    let Some(Some(week)) = region_weeks.get(&region) else {
        return (None, None);
    };
    (Some(week.units.get(&type_id).copied().unwrap_or(0)), None)
}

/// The player's own units of the item sold over the week, as Markets reads them. `None` when the
/// wallets were not read.
fn own_week(sales: Option<&Sales>, type_id: TypeId) -> Option<u64> {
    let sales = sales?;
    sales.sales?;
    Some(sales.items.get(&type_id).map_or(0, |item| item.units))
}

/// The hub's stock days of sales rounded up, and what is short of it after listed units.
fn week_need(week: u64, stock_days: u64, listed: u64) -> Result<(u64, u64), restock::RestockError> {
    let total = week
        .checked_mul(stock_days)
        .ok_or(restock::RestockError::OutOfRange)?;
    let wanted = total.div_ceil(7);
    let short = restock::wanted_units(restock::Sold::week(week), stock_days, listed)?;
    Ok((wanted, short))
}

fn unknown(hub_name: String, stock_days: u64) -> HubNeed {
    HubNeed {
        hub_name,
        sold_a_week: None,
        stock_days,
        wanted: 0,
        listed: 0,
        short: 0,
        read_at: None,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use mop_core::money::Money;
    use mop_core::restock::{RestockSettings, SalesRate, restock};
    use mop_core::trade_route::Order;
    use mop_core::volume::Volume;
    use mop_esi::characters::{Character, Login};
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_market::history::HistoryDay;
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::changes::OrderRow;
    use mop_store::hub_reads::HubRead;
    use mop_store::hubs::RateMode;
    use mop_store::wallet::TransactionRow;
    use mop_store::{Density, FeeSettings, Store};
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::markets::books::{Book, BookDetail};
    use crate::markets::data::PageData as MarketsData;
    use crate::markets::freight::Freight;
    use crate::markets::inputs;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000;
    const MAIN: u64 = 2_112_000_001;
    const ALT: u64 = 2_112_000_002;
    const JITA_4_4: i64 = 60_003_760;
    const TRITANIUM: TypeId = 34;

    struct NoFetch;

    impl Fetch for NoFetch {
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

    fn fixture_sde(dir: &TempDir) -> Sde {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        import(&source, &db).expect("the fixture imports");
        Sde::open(&db).expect("the fixture opens")
    }

    fn shared(dir: &TempDir) -> Shared {
        let store = Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: Some(fixture_sde(dir)),
            store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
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
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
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

    fn hub(cx: &mut Shared, rate_mode: RateMode) -> i64 {
        let id = cx.store.add_hub("Hub").expect("the hub is made");
        let mut saved = cx.store.hub(id).expect("the hub reads");
        saved.to_station = JITA_4_4;
        saved.rate_mode = rate_mode;
        saved.stock_days = 7;
        cx.store.save_hub(&saved).expect("the hub is saved");
        id
    }

    fn choose(cx: &mut Shared, hub_id: i64, characters: &[u64]) {
        let chosen: BTreeSet<i64> = characters
            .iter()
            .map(|id| i64::try_from(*id).expect("an id that fits"))
            .collect();
        cx.store
            .set_hub_characters(hub_id, &chosen)
            .expect("the characters are saved");
    }

    fn sell_order(order_id: i64, units: u64) -> OrderRow {
        OrderRow {
            order_id,
            type_id: TRITANIUM,
            location_id: JITA_4_4,
            is_buy: false,
            price: Money::from_ten_thousandths(50_000),
            volume_remain: units,
        }
    }

    fn orders(cx: &mut Shared, character_id: u64, order_id: i64, units: u64) {
        cx.store
            .record_orders(character_id, NOW, &[sell_order(order_id, units)])
            .expect("the orders are saved");
    }

    fn save_read(cx: &mut Shared, hub_id: i64, region_week: u64) {
        cx.store
            .save_hub_read(&HubRead {
                hub: u64::try_from(hub_id).expect("a positive hub id"),
                type_id: TRITANIUM,
                at: NOW,
                listed_units: 0,
                seller_count: 0,
                your_7d_units: 0,
                region_7d_units: region_week,
            })
            .expect("the read is saved");
    }

    fn wants(hub_id: i64) -> BTreeSet<(i64, TypeId)> {
        BTreeSet::from([(hub_id, TRITANIUM)])
    }

    #[test]
    fn seven_stock_days_of_fourteen_a_week_with_five_listed_wants_fourteen_and_is_short_nine() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);
        save_read(&mut cx, hub_id, 14);

        let needs = load(&mut cx, &wants(hub_id), NOW);
        let need = needs
            .get(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.sold_a_week, Some(14));
        assert_eq!(need.stock_days, 7);
        assert_eq!(need.wanted, 14);
        assert_eq!(need.listed, 5);
        assert_eq!(need.short, 9);
        assert_eq!(need.read_at, Some(NOW));
        assert_eq!(
            core_needs(&needs).get(&(hub_id, TRITANIUM)).copied(),
            Some(9)
        );
    }

    #[test]
    fn listed_above_wanted_is_short_zero() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 20);
        save_read(&mut cx, hub_id, 14);

        let need = load(&mut cx, &wants(hub_id), NOW)
            .remove(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.wanted, 14);
        assert_eq!(need.listed, 20);
        assert_eq!(need.short, 0);
    }

    #[test]
    fn no_read_and_no_history_leaves_the_rate_unknown() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);

        let needs = load(&mut cx, &wants(hub_id), NOW);
        let need = needs
            .get(&(hub_id, TRITANIUM))
            .expect("the need is still returned");
        assert_eq!(need.sold_a_week, None);
        assert_eq!(need.short, 0);
        assert!(core_needs(&needs).is_empty(), "the key is left out of core");
    }

    #[test]
    fn another_characters_orders_do_not_count_when_the_hub_has_chosen_characters() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        cx.session.put_character(character(ALT, "Alt"));
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);
        orders(&mut cx, ALT, 2, 100);
        save_read(&mut cx, hub_id, 14);

        let need = load(&mut cx, &wants(hub_id), NOW)
            .remove(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.listed, 5);
        assert_eq!(need.short, 9);
    }

    #[test]
    fn yours_mode_leaves_a_stock_item_unknown_without_wallets_and_falls_back_to_region_otherwise() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        let hub_id = hub(&mut cx, RateMode::Yours);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);
        save_read(&mut cx, hub_id, 14);
        cx.store
            .set_stock_item(hub_id, TRITANIUM)
            .expect("the item is on the stock list");

        let needs = load(&mut cx, &wants(hub_id), NOW);
        let on_list = needs
            .get(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(on_list.sold_a_week, None);
        assert_eq!(on_list.short, 0);
        assert!(core_needs(&needs).is_empty());

        cx.store
            .remove_stock_item(hub_id, TRITANIUM)
            .expect("the item leaves the stock list");
        let needs = load(&mut cx, &wants(hub_id), NOW);
        let off_list = needs
            .get(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(off_list.sold_a_week, Some(14));
        assert_eq!(off_list.short, 9);
    }

    #[test]
    fn unreadable_hub_characters_make_the_need_unknown() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);
        save_read(&mut cx, hub_id, 14);
        let other = rusqlite::Connection::open(dir.path().join("user.sqlite"))
            .expect("the user store opens");
        other
            .execute_batch("DROP TABLE hub_characters;")
            .expect("the character table is dropped");

        let needs = load(&mut cx, &wants(hub_id), NOW);
        let need = needs
            .get(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.sold_a_week, None);
        assert_eq!(need.short, 0);
        assert!(core_needs(&needs).is_empty());
    }

    #[test]
    fn unreadable_hub_orders_make_the_need_unknown() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);
        save_read(&mut cx, hub_id, 14);
        let other = rusqlite::Connection::open(dir.path().join("user.sqlite"))
            .expect("the user store opens");
        other
            .execute_batch("DROP TABLE order_state;")
            .expect("the order table is dropped");

        let needs = load(&mut cx, &wants(hub_id), NOW);
        let need = needs
            .get(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.sold_a_week, None);
        assert_eq!(need.short, 0);
        assert!(core_needs(&needs).is_empty());
    }

    #[test]
    fn listed_units_that_overflow_make_the_need_unknown() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        let big = u64::try_from(i64::MAX).expect("a positive volume");
        cx.store
            .record_orders(
                2_112_000_001,
                NOW,
                &[sell_order(1, big), sell_order(2, big), sell_order(3, big)],
            )
            .expect("the orders are saved");
        save_read(&mut cx, hub_id, 14);

        let needs = load(&mut cx, &wants(hub_id), NOW);
        let need = needs
            .get(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.sold_a_week, None);
        assert_eq!(need.short, 0);
        assert!(core_needs(&needs).is_empty());
    }

    #[test]
    fn the_hub_need_equals_the_markets_inputs_and_core_restock_for_the_same_store() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);
        save_read(&mut cx, hub_id, 14);
        cx.store
            .set_stock_item(hub_id, TRITANIUM)
            .expect("the item is on the stock list");

        let need = load(&mut cx, &wants(hub_id), NOW)
            .remove(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.short, 9);
        assert_eq!(restocked(&mut cx, hub_id, SalesRate::Region, Some(14)), 9);
    }

    #[test]
    fn the_hub_need_equals_restock_at_the_players_own_sales() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        let hub_id = hub(&mut cx, RateMode::Yours);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);
        // The region sold 14, the player 21: the player's own count is used.
        save_read(&mut cx, hub_id, 14);
        cx.store
            .set_stock_item(hub_id, TRITANIUM)
            .expect("the item is on the stock list");
        let station = cx.store.hub(hub_id).expect("the hub reads").to_station;
        cx.store
            .save_transactions(
                2_112_000_001,
                NOW,
                &[TransactionRow {
                    transaction_id: 1,
                    at: NOW - 3_600,
                    client_id: 1,
                    is_buy: false,
                    is_personal: true,
                    journal_ref_id: 1,
                    location_id: station,
                    quantity: 21,
                    type_id: TRITANIUM,
                    unit_price: Money::parse_isk("5.00").expect("a price"),
                }],
            )
            .expect("the sale is saved");

        let need = load(&mut cx, &wants(hub_id), NOW)
            .remove(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.sold_a_week, Some(21));
        assert_eq!(need.short, 16);
        assert_eq!(restocked(&mut cx, hub_id, SalesRate::Yours, Some(14)), 16);
    }

    #[test]
    fn the_hub_need_equals_restock_at_the_saved_price_history() {
        const DAY: i64 = 86_400;
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.put_character(character(MAIN, "Main"));
        let hub_id = hub(&mut cx, RateMode::Region);
        choose(&mut cx, hub_id, &[MAIN]);
        orders(&mut cx, MAIN, 1, 5);
        cx.store
            .set_stock_item(hub_id, TRITANIUM)
            .expect("the item is on the stock list");
        // No hub read is saved: a week of 3 a day in the hub's region is what is known.
        let now = 100 * DAY;
        let price = Money::parse_isk("5.00").expect("a price");
        let rows: Vec<(TypeId, HistoryDay)> = (93..100)
            .map(|day| {
                (
                    TRITANIUM,
                    HistoryDay {
                        day,
                        average: price,
                        highest: price,
                        lowest: price,
                        volume: 3,
                        orders: 1,
                    },
                )
            })
            .collect();
        cx.store
            .add_day_history(10_000_002, &rows)
            .expect("the history is saved");
        for (key, value) in [
            ("market_data.have_from", "93"),
            ("market_data.have_to", "99"),
            ("market_data.have_regions", "all"),
        ] {
            cx.store.set_setting(key, value).expect("the days are kept");
        }

        let need = load(&mut cx, &wants(hub_id), now)
            .remove(&(hub_id, TRITANIUM))
            .expect("the need is returned");
        assert_eq!(need.sold_a_week, Some(21));
        assert_eq!(need.short, 16);
        let week = week_sales::held(&cx, 10_000_002, now)
            .and_then(|week| week.units.get(&TRITANIUM).copied());
        assert_eq!(restocked(&mut cx, hub_id, SalesRate::Region, week), 16);
    }

    /// What Restock on the Markets page buys of Tritanium for the saved hub, from the same store.
    fn restocked(cx: &mut Shared, hub_id: i64, rate: SalesRate, region_week: Option<u64>) -> u64 {
        let hub_row = cx.store.hub(hub_id).expect("the hub reads");
        let chosen = cx
            .store
            .hub_characters(hub_id)
            .expect("the characters read")
            .into_iter()
            .map(|id| u64::try_from(id).expect("a positive id"))
            .collect::<Vec<_>>();
        let mut markets = MarketsData::default();
        markets.active = crate::markets::data::PageHub::Saved(hub_id);
        markets.hub = Some(hub_row.clone());
        markets.stock = cx
            .store
            .hub_stock(hub_id)
            .expect("the stock list reads")
            .into_iter()
            .collect();
        markets.characters = chosen.iter().copied().collect();
        markets.dest_orders = cx
            .store
            .station_orders(hub_row.to_station, &chosen)
            .expect("the orders read");
        markets.sales = cx
            .store
            .hub_sales(hub_row.to_station, hub_row.from_station, &chosen, 0, NOW)
            .expect("the sales read");
        markets.books = vec![Book {
            type_id: TRITANIUM,
            fetched_at: NOW,
            unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: vec![Order {
                price: Money::parse_isk("5.00").expect("a price"),
                units: 1_000,
            }],
            buy: Vec::new(),
            best_ask: None,
        }];
        markets.details.insert(
            TRITANIUM,
            BookDetail {
                source_middle: None,
                source_sold_a_week: None,
                sold_a_week: region_week,
                sell: Vec::new(),
                ..BookDetail::default()
            },
        );
        let places = inputs::Places {
            from: "Jita".to_owned(),
            to: "Jita".to_owned(),
            region: "The Forge".to_owned(),
        };
        let built = inputs::build(
            &markets,
            &FeeSettings::default(),
            &places,
            |_| "Tritanium".to_owned(),
            &[],
            &Freight::NotCounted,
        );
        let settings = RestockSettings {
            rate,
            stock_days: 7,
            max_per_item: hub_row.max_per_item,
            budget: None,
            cargo: None,
        };
        let restocked = restock(&built.items, &settings).expect("a restock");
        assert_eq!(restocked.rows.len(), 1);
        assert_eq!(restocked.rows[0].type_id, TRITANIUM);
        restocked.rows[0].to_buy
    }
}
