//! The order books the Markets page draws from, and the rows worked out from them.
//!
//! No book is fetched here: a caller hands the page the books it has, or the page loads the books
//! the last run saved. Until then the table is empty.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Context, Id, Ui};
use mop_core::fees::{BrokerFee, npc_broker_rate, sales_tax_rate};
use mop_core::freight::RateCard;
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::price_step::one_step_under;
use mop_core::profit::SellMode;
use mop_core::route_warnings::{self, BookFacts, Warning, WarningInput};
use mop_core::trade_route::{self, RouteInput};
use mop_core::volume::Volume;
use mop_market::book::{self, StationRef};
use mop_market::history::{self, HistoryDay};
use mop_sde::RouteKind;
use mop_sde::Sde;
use mop_sde::map::StarMap;
use mop_store::FeeSettings;
use mop_store::freight::ServiceRow;
use mop_store::plans::SellMode as StoredSellMode;
use mop_store::trade_routes::TradeRouteSetup;

use crate::Shared;
use crate::build::state::type_name;
use crate::orders::rows::{age_label, grouped};
use crate::table::model::{Cell, Row};

use super::buy_style::{self, Style};
use super::picks::Picks;

/// One item's two books: what the source sells and what the destination bids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    pub type_id: TypeId,
    pub fetched_at: i64,
    pub unit_volume: Volume,
    pub sold_a_day: Option<u64>,
    /// The source region's units sold a day, which caps a run that waits on a buy order.
    pub source_sold_a_day: Option<u64>,
    /// The highest buy order at the source station: the bid is placed one step over it.
    pub best_bid: Option<Money>,
    /// The newest day of the sales history, kept but not shown on the page yet.
    pub history_at: Option<i64>,
    /// The middle of the destination's last 30 days, when the history is held.
    pub middle: Option<Money>,
    /// Destination buy orders that miss the station and outbid the best one that serves it.
    pub out_of_reach: Option<(u32, Money)>,
    /// What the source sells: walked cheapest first.
    pub sell: Vec<trade_route::Order>,
    /// What the destination buys: walked highest bid first.
    pub buy: Vec<trade_route::Order>,
    /// The lowest sell order at the destination station, for the copy-price button.
    pub best_ask: Option<Money>,
}

fn books_key() -> Id {
    Id::new("markets books")
}

/// Hands the page the books to draw. Called by the price update; the page itself never fetches.
pub fn seed(ctx: &Context, books: &[Book]) {
    ctx.data_mut(|data| data.insert_temp(books_key(), books.to_vec()));
}

/// The books held for the page, empty before any were handed over.
pub fn held(ctx: &Context) -> Vec<Book> {
    ctx.data(|data| data.get_temp::<Vec<Book>>(books_key()))
        .unwrap_or_default()
}

/// The books this frame draws.
pub(super) fn books(ui: &Ui) -> Vec<Book> {
    held(ui.ctx())
}

/// A station as the book code needs it: its id, system and the region its system sits in.
pub(super) fn station_ref(sde: &Sde, id: i64) -> Result<StationRef, String> {
    let station = sde
        .station(id)
        .map_err(|error| format!("Could not read the station: {error}"))?
        .ok_or_else(|| "The route's station is not in the game data.".to_owned())?;
    let system = sde
        .system(station.system_id)
        .map_err(|error| format!("Could not read the system: {error}"))?
        .ok_or_else(|| "The route's system is not in the game data.".to_owned())?;
    Ok(StationRef {
        id: u64::try_from(station.id)
            .map_err(|_outside| "A station id is outside the supported range.".to_owned())?,
        system: station.system_id,
        region: system.region_id,
    })
}

/// Gate jumps between two systems on the shortest route, when the map knows both.
fn jumps_between(star: &StarMap, from: u32, to: u32) -> Option<u32> {
    star.jumps(from, to, RouteKind::Shortest).ok().flatten()
}

/// One item's book as the page draws it, from the two regions' orders and its sales history.
#[expect(
    clippy::too_many_arguments,
    reason = "the caller hands the item, its time and volume, both books, both stations and the history"
)]
pub(super) fn book_of(
    type_id: TypeId,
    fetched_at: i64,
    unit_volume: Volume,
    sell: &[book::Order],
    buy: &[book::Order],
    from: StationRef,
    to: StationRef,
    star: &StarMap,
    days: &[HistoryDay],
    source_days: &[HistoryDay],
) -> Book {
    let serving_from =
        book::serving_orders(sell, from, from.region, |a, b| jumps_between(star, a, b));
    let sell = serving_from
        .iter()
        .filter(|order| !order.is_buy)
        .map(|order| trade_route::Order {
            price: order.price,
            units: order.volume_remain,
        })
        .collect();
    let best_bid = serving_from
        .iter()
        .filter(|order| order.is_buy)
        .map(|order| order.price)
        .max();
    let serving_to: Vec<_> =
        book::serving_orders(buy, to, to.region, |a, b| jumps_between(star, a, b));
    let best_ask = serving_to
        .iter()
        .filter(|order| !order.is_buy)
        .map(|order| order.price)
        .min();
    let best_serving = serving_to
        .iter()
        .filter(|order| order.is_buy)
        .map(|order| order.price)
        .max();
    let serving_ids: BTreeSet<u64> = serving_to.iter().map(|order| order.order_id).collect();
    let out_of_reach = best_serving.and_then(|best| {
        let missing: Vec<_> = buy
            .iter()
            .filter(|order| {
                order.is_buy && !serving_ids.contains(&order.order_id) && order.price > best
            })
            .collect();
        missing
            .iter()
            .map(|order| order.price)
            .max()
            .map(|highest| (u32::try_from(missing.len()).unwrap_or(u32::MAX), highest))
    });
    let buy = serving_to
        .into_iter()
        .filter(|order| order.is_buy)
        .map(|order| trade_route::Order {
            price: order.price,
            units: order.volume_remain,
        })
        .collect();
    let sold = history::summarise(days);
    let source_sold = history::summarise(source_days);
    let history_at = sold.as_ref().map(|day| day.last_day);
    let middle = sold.as_ref().map(|day| day.middle);
    Book {
        type_id,
        fetched_at,
        unit_volume,
        sold_a_day: sold.as_ref().map(|day| day.units_day),
        source_sold_a_day: source_sold.as_ref().map(|day| day.units_day),
        best_bid,
        sell,
        buy,
        best_ask,
        history_at,
        middle,
        out_of_reach,
    }
}

/// Drops the held books and marks the saved ones loaded, so a station change stays empty until the
/// player asks for new prices. Also drops the cached setup and route jumps for the old station.
pub(super) fn clear(ctx: &Context) {
    ctx.data_mut(|data| {
        data.remove_temp::<Vec<Book>>(books_key());
        data.insert_temp(loaded_key(), true);
        if let Some(mut cached) = data.get_temp::<Cached>(setup_key()) {
            cached.failed = false;
            cached.read_at = f64::MIN;
            data.insert_temp(setup_key(), cached);
        }
        data.remove_temp::<CachedJumps>(jumps_key());
    });
}

/// Reads the store again on the next frame, so a saved setup change shows at once.
pub(super) fn clear_cache(ctx: &Context) {
    ctx.data_mut(|data| {
        if let Some(mut cached) = data.get_temp::<Cached>(setup_key()) {
            cached.failed = false;
            cached.read_at = f64::MIN;
            data.insert_temp(setup_key(), cached);
        }
    });
}

fn loaded_key() -> Id {
    Id::new("markets saved books loaded")
}

fn marked_loaded(ui: &Ui) -> bool {
    ui.data(|data| data.get_temp::<bool>(loaded_key()))
        .unwrap_or(false)
}

fn mark_loaded(ui: &Ui) {
    ui.data_mut(|data| data.insert_temp(loaded_key(), true));
}

/// Puts back the saved prices' time, leaving it unset when none was saved or it cannot be read.
fn restore_prices(ui: &Ui, cx: &Shared) {
    let at = cx
        .store
        .setting("markets.prices_at")
        .ok()
        .flatten()
        .and_then(|text| text.parse::<i64>().ok());
    crate::markets::update::restore_prices_at(ui.ctx(), at);
}

/// Loads the books the last run saved, once per run, when this run has none yet.
pub(super) fn load_saved(ui: &Ui, cx: &mut Shared, setup: &TradeRouteSetup) {
    if !held(ui.ctx()).is_empty() || marked_loaded(ui) {
        return;
    }
    let Some(sde) = cx.sde.as_ref() else {
        return;
    };
    let prepared = (
        station_ref(sde, setup.from_station),
        station_ref(sde, setup.to_station),
        sde.star_map(),
    );
    let (from, to, star) = match prepared {
        (Ok(from), Ok(to), Ok(star)) => (from, to, star),
        (Err(text), _, _) | (_, Err(text), _) => {
            report_error(cx, format!("Could not load the saved market data: {text}"));
            mark_loaded(ui);
            return;
        }
        (_, _, Err(error)) => {
            report_error(cx, format!("Could not load the saved market data: {error}"));
            mark_loaded(ui);
            return;
        }
    };
    restore_prices(ui, cx);
    let (from_saved, to_saved) = match (
        cx.store.order_books(from.region),
        cx.store.order_books(to.region),
    ) {
        (Ok(from_saved), Ok(to_saved)) => (from_saved, to_saved),
        (Err(error), _) | (_, Err(error)) => {
            report_error(cx, format!("Could not load the saved market data: {error}"));
            mark_loaded(ui);
            return;
        }
    };
    let mut from_by_type = BTreeMap::new();
    for book in from_saved {
        from_by_type.insert(book.type_id, book);
    }
    let mut pairs: Vec<_> = to_saved
        .into_iter()
        .filter_map(|to_book| {
            from_by_type
                .remove(&to_book.type_id)
                .map(|from_book| (from_book, to_book))
        })
        .collect();
    let Some(newest) = pairs.iter().map(|(_, to_book)| to_book.fetched_at).max() else {
        mark_loaded(ui);
        return;
    };
    pairs.retain(|(_, to_book)| to_book.fetched_at == newest);
    let mut books = Vec::with_capacity(pairs.len());
    for (from_book, to_book) in pairs {
        let volume = {
            let Some(sde) = cx.sde.as_ref() else { break };
            let Some(item) = sde.item(to_book.type_id).ok().flatten() else {
                continue;
            };
            item.haul_volume()
        };
        let Some(volume) = volume else {
            continue;
        };
        let days = match cx.store.day_history(to_book.type_id, to.region) {
            Ok(days) => days,
            Err(error) => {
                report_error(cx, format!("Could not load the saved market data: {error}"));
                mark_loaded(ui);
                return;
            }
        };
        let source_days = match cx.store.day_history(to_book.type_id, from.region) {
            Ok(days) => days,
            Err(error) => {
                report_error(cx, format!("Could not load the saved market data: {error}"));
                mark_loaded(ui);
                return;
            }
        };
        books.push(book_of(
            to_book.type_id,
            to_book.fetched_at,
            volume,
            &from_book.orders,
            &to_book.orders,
            from,
            to,
            &star,
            &days,
            &source_days,
        ));
    }
    seed(ui.ctx(), &books);
    mark_loaded(ui);
}

/// The service and the jumps it charges for, when the setup picked one.
#[derive(Clone)]
pub(super) struct Freight {
    name: String,
    pub(super) card: RateCard,
    pub(super) jumps: u32,
}

/// What the page reads from the store: the saved setup and its freight service.
#[derive(Clone)]
pub(crate) struct Resolved {
    pub setup: TradeRouteSetup,
    pub fees: FeeSettings,
    pub buy: buy_style::Buy,
    pub(super) freight: Option<Freight>,
    /// The chosen service's name when its jumps could not be worked out.
    unusable_service: Option<String>,
}

impl Resolved {
    pub(super) fn freight_name(&self) -> Option<&str> {
        self.freight
            .as_ref()
            .map(|freight| freight.name.as_str())
            .or(self.unusable_service.as_deref())
    }
}

/// The broker fee the player saved: a typed override, else the skill and standing rate.
pub(super) fn broker_rate(fees: &FeeSettings) -> Rate {
    fees.broker_override.unwrap_or_else(|| {
        npc_broker_rate(
            fees.broker_relations,
            fees.faction_standing,
            fees.corporation_standing,
        )
        .unwrap_or(DEFAULT_BROKER)
    })
}

/// The sales tax the player saved, with the game's default when the skill level is not usable.
pub(super) fn sales_rate(fees: &FeeSettings) -> Rate {
    sales_tax_rate(fees.accounting).unwrap_or(DEFAULT_SALES)
}

const DEFAULT_BROKER: Rate = Rate::from_ppm(30_000);
const DEFAULT_SALES: Rate = Rate::from_ppm(75_000);

fn setup_key() -> Id {
    Id::new("markets setup")
}

/// The store is read at most once a second; the frames in between reuse what was read.
pub(super) fn resolve(ui: &Ui, cx: &mut Shared) -> Resolved {
    let now = ui.input(|input| input.time);
    if let Some(kept) = ui.data(|data| data.get_temp::<Cached>(setup_key()))
        && (kept.failed || now - kept.read_at < SETUP_KEPT_SECS)
    {
        return kept.value;
    }
    let mut failed = false;
    let setup = match cx.store.trade_route_setup("Main run") {
        Ok(setup) => setup,
        Err(error) => {
            failed = true;
            report_error(cx, format!("Could not read the trade route setup: {error}"));
            TradeRouteSetup::default()
        }
    };
    let fees = match cx.store.fee_settings() {
        Ok(fees) => fees,
        Err(error) => {
            failed = true;
            report_error(cx, format!("Could not read the fees: {error}"));
            FeeSettings::default()
        }
    };
    let (freight, unusable_service) = freight(&setup, cx);
    failed |= unusable_service.is_some();
    let buy = buy_style::load(cx, ui.ctx());
    let value = Resolved {
        setup,
        fees,
        buy,
        freight,
        unusable_service,
    };
    ui.data_mut(|data| {
        data.insert_temp(
            setup_key(),
            Cached {
                read_at: now,
                failed,
                value: value.clone(),
            },
        );
    });
    value
}

const SETUP_KEPT_SECS: f64 = 1.0;

#[derive(Clone)]
struct Cached {
    read_at: f64,
    failed: bool,
    value: Resolved,
}

/// A notice once is enough: the page keeps drawing with the defaults.
fn report_error(cx: &mut Shared, text: String) {
    cx.notices.push(crate::status::Notice::error(text));
}

/// Finds the saved service by id, then the jumps it charges. A service with no usable jumps is
/// left out rather than charged for zero jumps; its name is kept so the chip still shows the
/// player's choice.
fn freight(setup: &TradeRouteSetup, cx: &mut Shared) -> (Option<Freight>, Option<String>) {
    let Some(id) = setup.service else {
        return (None, None);
    };
    let routes = match cx.store.routes() {
        Ok(routes) => routes,
        Err(error) => {
            report_error(cx, format!("Could not read the freight routes: {error}"));
            return (None, None);
        }
    };
    let Some(service) = routes
        .into_iter()
        .find_map(|route| match cx.store.services(route.id) {
            Ok(services) => services.into_iter().find(|service| service.id == id),
            Err(error) => {
                report_error(cx, format!("Could not read the freight services: {error}"));
                None
            }
        })
    else {
        return (None, None);
    };
    let Some(jumps) = jumps(service.jumps_override, setup, &service, cx) else {
        report_error(
            cx,
            format!("Could not work out the jumps for {} freight.", service.name),
        );
        return (None, Some(service.name));
    };
    (
        Some(Freight {
            name: service.name,
            card: service.card,
            jumps,
        }),
        None,
    )
}

/// The service's own count when it has one, else the fewest gate jumps between the two stations.
fn jumps(
    override_jumps: Option<u32>,
    setup: &TradeRouteSetup,
    service: &ServiceRow,
    cx: &Shared,
) -> Option<u32> {
    if let Some(jumps) = override_jumps {
        return Some(jumps);
    }
    let sde = cx.sde.as_ref()?;
    let from = station_system(sde, setup.from_station)?;
    let to = station_system(sde, setup.to_station)?;
    let star: StarMap = sde.star_map().ok()?;
    star.jumps(from, to, service.route_kind).ok()?
}

fn station_system(sde: &Sde, station: i64) -> Option<u32> {
    sde.station(station).ok()?.map(|station| station.system_id)
}

fn jumps_key() -> Id {
    Id::new("markets route jumps")
}

const JUMPS_KEPT_SECS: f64 = 1.0;

#[derive(Clone, Copy, Default)]
struct CachedJumps {
    at: f64,
    from: i64,
    to: i64,
    jumps: Option<u32>,
}

/// The shortest gate route between the two stations of the setup, when the game data has one.
/// The star map is walked at most once a second for a station pair, not on every repaint.
pub(super) fn route_jumps(ui: &Ui, setup: &TradeRouteSetup, cx: &Shared) -> Option<u32> {
    let now = ui.input(|input| input.time);
    if let Some(kept) = ui.data(|data| data.get_temp::<CachedJumps>(jumps_key()))
        && kept.from == setup.from_station
        && kept.to == setup.to_station
        && now - kept.at < JUMPS_KEPT_SECS
    {
        return kept.jumps;
    }
    let jumps = gate_jumps(setup, cx);
    ui.data_mut(|data| {
        data.insert_temp(
            jumps_key(),
            CachedJumps {
                at: now,
                from: setup.from_station,
                to: setup.to_station,
                jumps,
            },
        );
    });
    jumps
}

fn gate_jumps(setup: &TradeRouteSetup, cx: &Shared) -> Option<u32> {
    let sde = cx.sde.as_ref()?;
    let from = station_system(sde, setup.from_station)?;
    let to = station_system(sde, setup.to_station)?;
    let star: StarMap = sde.star_map().ok()?;
    star.jumps(from, to, RouteKind::Shortest).ok().flatten()
}

/// A side count: `21.0 k` for 21,000 and `3.2 M` for 3,200,000, exact counts below 10,000.
pub(super) fn short_count(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{}.{} M", value / 1_000_000, (value / 100_000) % 10)
    } else if value >= 10_000 {
        format!("{}.{} k", value / 1_000, (value / 100) % 10)
    } else {
        grouped(value)
    }
}

/// The units listed on a book's side of the trade, or `None` when the total is out of range.
fn listed(orders: &[trade_route::Order]) -> Option<u64> {
    orders
        .iter()
        .try_fold(0_u64, |sum, order| sum.checked_add(order.units))
}

pub(super) fn sell_mode(stored: StoredSellMode, fees: &FeeSettings) -> SellMode {
    match stored {
        StoredSellMode::BuyOrders => SellMode::BuyOrders,
        // A listed order pays the broker fee saved in Fees, not an assumed rate.
        StoredSellMode::SellOrder => SellMode::SellOrder(BrokerFee::Npc(broker_rate(fees))),
    }
}

/// One drawn row's extra data: the item, whether it is pinned or hidden, the price its copy button
/// offers, and the warnings its run earned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DrawnRow {
    pub type_id: TypeId,
    pub pinned: bool,
    pub hidden: bool,
    pub copy: Option<Money>,
    /// The bid a buy-order row's copy button offers.
    pub bid_copy: Option<Money>,
    pub warnings: Vec<Warning>,
}

/// One table row per book worth drawing, ordered by profit per m³, with each row's item, pin,
/// hide and copy data and its route (none for a pinned row without a profit and for a shown hidden
/// row) in the same order.
#[expect(
    clippy::too_many_lines,
    reason = "the whole table's rows, their extra data and routes are built in one pass"
)]
pub(super) fn rows<'a>(
    cx: &mut Shared,
    books: &'a [Book],
    prepared: &'a [Option<Vec<trade_route::Order>>],
    resolved: &'a Resolved,
    tax: Rate,
    picks: &Picks,
    show_hidden: bool,
) -> (Vec<Row>, Vec<DrawnRow>, Vec<Option<RouteInput<'a>>>) {
    let now = (cx.clock)();
    let card = resolved.freight.as_ref().map(|freight| &freight.card);
    let jumps = resolved.freight.as_ref().map_or(0, |freight| freight.jumps);
    let listing = matches!(resolved.setup.sell_mode, StoredSellMode::SellOrder);
    let buy_order = resolved.buy.style == Style::BuyOrder;
    let buy_fee = resolved.buy.fee(&resolved.fees);
    let mut found: Vec<(Option<Money>, Row, Option<RouteInput>, DrawnRow)> = Vec::new();
    for (index, book) in books.iter().enumerate() {
        let pinned = picks.pinned.contains(&book.type_id);
        let hidden = picks.hidden.contains(&book.type_id);
        if hidden && !show_hidden {
            continue;
        }
        let sell_orders = prepared
            .get(index)
            .and_then(|orders| orders.as_deref())
            .unwrap_or(&book.sell);
        let input = RouteInput {
            type_id: book.type_id,
            sell_orders,
            buy_orders: &book.buy,
            unit_volume: book.unit_volume,
            cargo: resolved.setup.cargo,
            budget: resolved.setup.budget,
            mode: sell_mode(resolved.setup.sell_mode, &resolved.fees),
            tax,
            buy_fee,
            min_margin: resolved.setup.min_margin,
            jumps,
            freight: card,
        };
        let result = trade_route::route(&input);
        let copy = if listing {
            book.best_ask.and_then(one_step_under)
        } else {
            None
        };
        let bid_copy = buy_order.then(|| buy_style::bid(book)).flatten();
        let (cells, profit, routed, warnings) = match result {
            Ok(result) if result.units > 0 => (
                normal_cells(cx, book, &result, now, buy_order),
                Some(result.profit_per_m3),
                !hidden,
                row_warnings(&input, &result, book, resolved, buy_order),
            ),
            Ok(_) if pinned || hidden => (
                held_cells(cx, book, now, buy_order, None),
                None,
                false,
                Vec::new(),
            ),
            Ok(_) => continue,
            Err(_) => (
                held_cells(cx, book, now, buy_order, Some("Could not price")),
                None,
                false,
                Vec::new(),
            ),
        };
        found.push((
            profit,
            Row {
                key: 0,
                depth: 0,
                cells,
            },
            routed.then_some(input),
            DrawnRow {
                type_id: book.type_id,
                pinned,
                hidden,
                copy,
                bid_copy,
                warnings,
            },
        ));
    }
    // A hidden item the books no longer hold still has a row while hidden rows are shown.
    if show_hidden {
        for &type_id in &picks.hidden {
            if books.iter().any(|book| book.type_id == type_id) {
                continue;
            }
            found.push((
                None,
                Row {
                    key: 0,
                    depth: 0,
                    cells: empty_cells(cx, type_id),
                },
                None,
                DrawnRow {
                    type_id,
                    pinned: false,
                    hidden: true,
                    copy: None,
                    bid_copy: None,
                    warnings: Vec::new(),
                },
            ));
        }
    }
    found.sort_by(|left, right| match (&left.0, &right.0) {
        (Some(a), Some(b)) => b.cmp(a).then_with(|| left.3.type_id.cmp(&right.3.type_id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => left.3.type_id.cmp(&right.3.type_id),
    });
    let mut rows = Vec::with_capacity(found.len());
    let mut drawn = Vec::with_capacity(found.len());
    let mut inputs = Vec::with_capacity(found.len());
    for (key, (_, mut row, input, extra)) in found.into_iter().enumerate() {
        row.key = u64::try_from(key).unwrap_or(u64::MAX);
        rows.push(row);
        drawn.push(extra);
        inputs.push(input);
    }
    (rows, drawn, inputs)
}

/// The warnings one profitable run earns. The other style is rerun only when the row uses a
/// non-default setting: selling now for a listed run, or buying from the sell orders for a run
/// that places its own buy order.
fn row_warnings(
    input: &RouteInput<'_>,
    row: &trade_route::RouteRow,
    book: &Book,
    resolved: &Resolved,
    buy_order: bool,
) -> Vec<Warning> {
    let sell_now = if resolved.setup.sell_mode == StoredSellMode::SellOrder {
        trade_route::route(&RouteInput {
            mode: SellMode::BuyOrders,
            ..*input
        })
        .ok()
        .filter(|other| other.units > 0)
    } else {
        None
    };
    let from_sell_orders = if buy_order {
        trade_route::route(&RouteInput {
            sell_orders: &book.sell,
            buy_fee: None,
            ..*input
        })
        .ok()
        .filter(|other| other.units > 0)
    } else {
        None
    };
    let facts = BookFacts {
        sold_a_day: book.sold_a_day,
        middle: book.middle,
        out_of_reach: book.out_of_reach,
    };
    route_warnings::warnings(&WarningInput {
        row,
        input,
        sell_now: sell_now.as_ref(),
        from_sell_orders: from_sell_orders.as_ref(),
        book: facts,
    })
}

/// The source orders each row walks. A buy-order style replaces every book's asks with the single
/// bid it will place; an empty list means the book gives no run, leaving only a pinned held row.
pub(super) fn prepared_orders(
    books: &[Book],
    buy: &buy_style::Buy,
) -> Vec<Option<Vec<trade_route::Order>>> {
    books
        .iter()
        .map(|book| match buy.style {
            Style::SellOrders => None,
            Style::BuyOrder => Some(buy_style::prepared_sell(book, buy).unwrap_or_default()),
        })
        .collect()
}

/// The cells of a row whose route makes a profit.
fn normal_cells(
    cx: &mut Shared,
    book: &Book,
    result: &trade_route::RouteRow,
    now: i64,
    buy_order: bool,
) -> Vec<Cell> {
    let buy = if buy_order {
        Cell {
            note: Some(sold_a_day_note(book.source_sold_a_day)),
            ..Cell::money(result.avg_buy)
        }
    } else {
        Cell {
            note: listed(&book.sell).map(short_count),
            ..Cell::money(result.avg_buy)
        }
    };
    vec![
        Cell::text(type_name(book.type_id, cx.sde.as_ref(), &mut cx.notices)),
        buy,
        Cell {
            note: Some(sold_a_day_note(book.sold_a_day)),
            ..Cell::money(result.avg_sell)
        },
        Cell::money(result.net_per_unit),
        Cell::money(result.profit_per_m3),
        Cell {
            lead: Some(grouped(result.units)),
            ..Cell::money(result.run_profit)
        },
        risk(book, now),
    ]
}

/// The cells of a pinned row without a profit, or a shown hidden one: the prices the books hold,
/// and dashes for everything the route would have worked out. `item_note` says on the item name
/// why the route could not be priced.
fn held_cells(
    cx: &mut Shared,
    book: &Book,
    now: i64,
    buy_order: bool,
    item_note: Option<&str>,
) -> Vec<Cell> {
    let buy = if buy_order {
        buy_style::bid(book).map_or_else(Cell::missing, |bid| Cell {
            note: Some(sold_a_day_note(book.source_sold_a_day)),
            ..Cell::money(bid)
        })
    } else {
        book.sell
            .iter()
            .map(|order| order.price)
            .min()
            .map_or_else(Cell::missing, |price| Cell {
                note: listed(&book.sell).map(short_count),
                ..Cell::money(price)
            })
    };
    let sell = book
        .buy
        .iter()
        .map(|order| order.price)
        .max()
        .map_or_else(Cell::missing, |price| Cell {
            note: Some(sold_a_day_note(book.sold_a_day)),
            ..Cell::money(price)
        });
    vec![
        Cell {
            note: item_note.map(str::to_owned),
            ..Cell::text(type_name(book.type_id, cx.sde.as_ref(), &mut cx.notices))
        },
        buy,
        sell,
        Cell::missing(),
        Cell::missing(),
        Cell::missing(),
        risk(book, now),
    ]
}

/// The cells of a shown hidden item no book holds: its name and dashes.
fn empty_cells(cx: &mut Shared, type_id: TypeId) -> Vec<Cell> {
    vec![
        Cell::text(type_name(type_id, cx.sde.as_ref(), &mut cx.notices)),
        Cell::missing(),
        Cell::missing(),
        Cell::missing(),
        Cell::missing(),
        Cell::missing(),
        Cell::missing(),
    ]
}

/// The sold-a-day note, or a dash when the history is not held.
fn sold_a_day_note(sold: Option<u64>) -> String {
    sold.map_or_else(
        || "—/day".to_owned(),
        |sold| format!("{}/day", short_count(sold)),
    )
}

/// How many buy orders the destination holds for the item, and how old the books are. The count
/// is the sort key, so clicking the column header actually reorders the bids.
fn risk(book: &Book, now: i64) -> Cell {
    // A `Vec` length always fits a `u64` on the platforms the app builds for, so the
    // fallback can never be reached.
    let count = u64::try_from(book.buy.len()).unwrap_or(u64::MAX);
    let bids = if count == 1 {
        "1 bid".to_owned()
    } else {
        format!("{} bids", grouped(count))
    };
    Cell {
        lead: Some(format!(
            "{bids} · {}",
            age_label(now.checked_sub(book.fetched_at))
        )),
        ..Cell::int(i128::from(count), String::new())
    }
}

/// The extra book data the Markets page draws beside each `Book`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookDetail {
    /// The source region's 30-day median price, when its history is held.
    pub source_middle: Option<Money>,
    /// Units the source region sold in the 7 days ending yesterday.
    pub source_sold_a_week: Option<u64>,
    /// Units the destination region sold in the 7 days ending yesterday.
    pub sold_a_week: Option<u64>,
    /// The destination's serving sell orders as (order id, price, units), lowest price first.
    pub sell: Vec<(u64, Money, u64)>,
}

/// Works out the extra book detail from the destination's serving sell orders and both histories.
pub fn book_detail(
    sell_orders: &[&book::Order],
    days: &[HistoryDay],
    source_days: &[HistoryDay],
    today: i64,
) -> BookDetail {
    let mut sell: Vec<(u64, Money, u64)> = sell_orders
        .iter()
        .map(|order| (order.order_id, order.price, order.volume_remain))
        .collect();
    sell.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    BookDetail {
        source_middle: history::summarise(source_days).map(|stat| stat.middle),
        source_sold_a_week: week_units(source_days, today),
        sold_a_week: week_units(days, today),
        sell,
    }
}

const WEEK_DAYS: i64 = 7;

/// Total units sold on the days from `today - 7` through `today - 1`, both ends counted.
fn week_units(days: &[HistoryDay], today: i64) -> Option<u64> {
    let last = today.checked_sub(1)?;
    let first = last.checked_sub(WEEK_DAYS.checked_sub(1)?)?;
    let mut sum: Option<u64> = None;
    for day in days
        .iter()
        .filter(|day| first <= day.day && day.day <= last)
    {
        sum = Some(sum.unwrap_or(0).checked_add(day.volume)?);
    }
    sum
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::sync::{Arc, Mutex};

    use mop_core::trade_route::Order;
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::*;
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::theme::Style as ThemeStyle;
    use crate::worker::Worker;

    const NOW: i64 = 1_765_450_923;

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

    fn shared(dir: &TempDir) -> Shared {
        Shared {
            sde: None,
            store: Store::open(&dir.path().join("user.sqlite"), NOW)
                .expect("the store opens")
                .store,
            worker: Worker::spawn(Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: ThemeStyle::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn resolved_with_max_m3(max_m3: &str) -> Resolved {
        Resolved {
            setup: TradeRouteSetup::default(),
            fees: FeeSettings::default(),
            buy: buy_style::Buy::default(),
            freight: Some(Freight {
                name: "Hauler".to_owned(),
                card: RateCard {
                    max_m3: Some(Volume::parse_decimal(max_m3).expect("a volume")),
                    ..RateCard::default()
                },
                jumps: 0,
            }),
            unusable_service: None,
        }
    }

    fn order(price: &str, units: u64) -> Order {
        Order {
            price: Money::parse_isk(price).expect("a price"),
            units,
        }
    }

    fn book() -> Book {
        Book {
            type_id: 34,
            fetched_at: 1_000_000,
            unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
            sold_a_day: Some(12_000),
            source_sold_a_day: Some(12_000),
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: vec![
                order("4.60", 100_000),
                order("4.50", 40_000),
                order("4.80", 300_000),
            ],
            buy: vec![order("5.05", 200_000)],
            best_ask: None,
        }
    }

    #[test]
    fn side_counts_shorten_only_past_ten_thousand() {
        assert_eq!(short_count(999), "999");
        assert_eq!(short_count(9_999), "9,999");
        assert_eq!(short_count(10_000), "10.0 k");
        assert_eq!(short_count(21_000), "21.0 k");
        assert_eq!(short_count(999_999), "999.9 k");
        assert_eq!(short_count(1_000_000), "1.0 M");
        assert_eq!(short_count(3_200_000), "3.2 M");
    }

    fn m(value: i64) -> Money {
        Money::from_ten_thousandths(value)
    }

    fn history_day(day: i64, average: i64, volume: u64) -> HistoryDay {
        HistoryDay {
            day,
            average: m(average),
            highest: m(average),
            lowest: m(average),
            volume,
            orders: 1,
        }
    }

    fn sell_order(order_id: u64, price: i64, volume_remain: u64) -> book::Order {
        book::Order {
            order_id,
            type_id: 34,
            location_id: 1,
            system_id: 1,
            is_buy: false,
            price: m(price),
            volume_remain,
            range: book::Range::Station,
        }
    }

    #[test]
    fn empty_inputs_have_no_detail() {
        assert_eq!(
            book_detail(&[], &[], &[], 20_500),
            BookDetail {
                source_middle: None,
                source_sold_a_week: None,
                sold_a_week: None,
                sell: Vec::new(),
            }
        );
    }

    #[test]
    fn the_source_middle_is_the_30_day_median() {
        let source_days = [
            history_day(20_493, 200_000, 0),
            history_day(20_494, 300_000, 0),
            history_day(20_499, 100_000, 0),
        ];
        let detail = book_detail(&[], &[], &source_days, 20_500);
        assert_eq!(detail.source_middle, Some(m(200_000)));
    }

    #[test]
    fn the_week_counts_seven_days_ending_yesterday() {
        let days = [
            history_day(20_493, 1, 1_000),
            history_day(20_494, 1, 30),
            history_day(20_500, 1, 70),
            history_day(20_501, 1, 500),
        ];
        let source_days = [
            history_day(20_493, 1, 500),
            history_day(20_494, 1, 3),
            history_day(20_499, 1, 7),
        ];
        let detail = book_detail(&[], &days, &source_days, 20_501);
        assert_eq!(detail.sold_a_week, Some(100));
        assert_eq!(detail.source_sold_a_week, Some(10));
    }

    #[test]
    fn the_week_window_starts_seven_days_before_yesterday() {
        let days = [
            history_day(20_493, 1, 1_000),
            history_day(20_494, 1, 30),
            history_day(20_500, 1, 70),
            history_day(20_501, 1, 500),
        ];
        let source_days = [
            history_day(20_493, 1, 500),
            history_day(20_494, 1, 3),
            history_day(20_499, 1, 7),
        ];
        let detail = book_detail(&[], &days, &source_days, 20_500);
        assert_eq!(detail.sold_a_week, Some(1_030));
        assert_eq!(detail.source_sold_a_week, Some(510));
    }

    #[test]
    fn sell_orders_are_lowest_price_first_with_their_ids() {
        let orders = [
            sell_order(30, 50_000, 100),
            sell_order(10, 40_000, 200),
            sell_order(20, 50_000, 50),
        ];
        let references: Vec<&book::Order> = orders.iter().collect();
        let detail = book_detail(&references, &[], &[], 20_500);
        assert_eq!(
            detail.sell,
            vec![
                (10, m(40_000), 200),
                (20, m(50_000), 50),
                (30, m(50_000), 100),
            ]
        );
    }

    #[test]
    fn a_side_that_overflows_has_no_count_instead_of_a_huge_one() {
        assert_eq!(listed(&[order("4.60", 100)]), Some(100));
        assert_eq!(listed(&[order("4.60", u64::MAX), order("4.50", 1)]), None);
    }

    #[test]
    fn the_books_keep_the_two_sides_apart() {
        let book = book();
        assert_eq!(book.sell.len(), 3);
        assert_eq!(book.buy, vec![order("5.05", 200_000)]);
        assert_eq!(book.sold_a_day, Some(12_000));
    }

    #[test]
    fn a_listed_order_pays_the_broker_fee_saved_in_fees() {
        let saved = FeeSettings {
            broker_override: Some(Rate::from_ppm(15_000)),
            ..FeeSettings::default()
        };
        assert_eq!(
            sell_mode(StoredSellMode::SellOrder, &saved),
            SellMode::SellOrder(BrokerFee::Npc(Rate::from_ppm(15_000)))
        );
        let run = |fees: &FeeSettings| {
            let mut book = book();
            book.sell = vec![order("4.00", 100_000)];
            book.buy = vec![order("5.05", 200_000)];
            let input = RouteInput {
                type_id: book.type_id,
                sell_orders: &book.sell,
                buy_orders: &book.buy,
                unit_volume: book.unit_volume,
                cargo: trade_route::DEFAULT_CARGO,
                budget: None,
                mode: sell_mode(StoredSellMode::SellOrder, fees),
                tax: sales_rate(fees),
                buy_fee: None,
                min_margin: Rate::from_ppm(0),
                jumps: 0,
                freight: None,
            };
            trade_route::route(&input).expect("a route")
        };
        let cheaper = run(&saved);
        let npc = run(&FeeSettings::default());
        assert_eq!(cheaper.units, 100_000);
        assert_eq!(
            cheaper.run_profit,
            Money::parse_isk("59,550.00").expect("an exact profit")
        );
        assert_eq!(
            npc.run_profit,
            Money::parse_isk("51,975.00").expect("an exact profit")
        );
        assert!(cheaper.run_profit > npc.run_profit);
    }

    #[test]
    fn a_route_error_keeps_every_ordinary_row_with_the_cause() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir);
        let mut other = book();
        other.type_id = 35;
        let books = vec![book(), other];
        let resolved = resolved_with_max_m3("0.005");
        let prepared = prepared_orders(&books, &resolved.buy);
        let (table, drawn, inputs) = rows(
            &mut cx,
            &books,
            &prepared,
            &resolved,
            sales_rate(&resolved.fees),
            &Picks::default(),
            false,
        );
        assert_eq!(table.len(), 2);
        assert_eq!(inputs, vec![None, None]);
        for (row, expected_type) in table.iter().zip([34, 35]) {
            let item = &row.cells[0];
            assert_eq!(item.text, format!("type {expected_type}"));
            assert_eq!(item.note.as_deref(), Some("Could not price"));
            assert_eq!(row.cells[4], Cell::missing());
        }
        assert!(drawn.iter().all(|row| row.warnings.is_empty()));
    }

    #[test]
    fn a_card_keeps_a_good_row_and_a_failed_row_together() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir);
        let mut failing = book();
        failing.type_id = 35;
        failing.unit_volume = Volume::parse_decimal("100").expect("a volume");
        let books = vec![book(), failing];
        let resolved = resolved_with_max_m3("50");
        let prepared = prepared_orders(&books, &resolved.buy);
        let (table, drawn, inputs) = rows(
            &mut cx,
            &books,
            &prepared,
            &resolved,
            sales_rate(&resolved.fees),
            &Picks::default(),
            false,
        );
        assert_eq!(table.len(), 2);
        let good = drawn
            .iter()
            .position(|row| row.type_id == 34)
            .expect("the good row");
        let failed = drawn
            .iter()
            .position(|row| row.type_id == 35)
            .expect("the failed row");
        assert!(inputs[good].is_some());
        assert!(inputs[failed].is_none());
        assert_eq!(table[good].cells[0].text, "type 34");
        assert_eq!(table[good].cells[0].note, None);
        assert_ne!(table[good].cells[4], Cell::missing());
        assert_eq!(table[failed].cells[0].text, "type 35");
        assert_eq!(
            table[failed].cells[0].note.as_deref(),
            Some("Could not price")
        );
        assert_eq!(table[failed].cells[4], Cell::missing());
        assert!(drawn[failed].warnings.is_empty());
    }
}
