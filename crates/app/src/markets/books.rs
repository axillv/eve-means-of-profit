//! The order books the Markets page draws from, and the rows worked out from them.
//!
//! No book is fetched here: a caller hands the page the books it has. Until then the table is empty.

use egui::{Context, Id, Ui};
use mop_core::fees::BrokerFee;
use mop_core::freight::RateCard;
use mop_core::industry::TypeId;
use mop_core::money::Rate;
use mop_core::profit::SellMode;
use mop_core::trade_route::{self, RouteInput};
use mop_core::volume::Volume;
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

/// One item's two books: what the source sells and what the destination bids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    pub type_id: TypeId,
    pub fetched_at: i64,
    pub unit_volume: Volume,
    pub sold_a_day: Option<u64>,
    /// What the source sells: walked cheapest first.
    pub sell: Vec<trade_route::Order>,
    /// What the destination buys: walked highest bid first.
    pub buy: Vec<trade_route::Order>,
}

fn books_key() -> Id {
    Id::new("markets books")
}

/// Hands the page the books to draw. Called by the price update; the page itself never fetches.
pub fn seed(ctx: &Context, books: &[Book]) {
    ctx.data_mut(|data| data.insert_temp(books_key(), books.to_vec()));
}

/// The books this frame draws, empty before any were handed over.
pub(super) fn books(ui: &Ui) -> Vec<Book> {
    ui.data(|data| data.get_temp::<Vec<Book>>(books_key()))
        .unwrap_or_default()
}

/// The service and the jumps it charges for, when the setup picked one.
#[derive(Clone)]
pub(super) struct Freight {
    name: String,
    card: RateCard,
    jumps: u32,
}

/// What the page reads from the store: the saved setup and its freight service.
#[derive(Clone)]
pub(super) struct Resolved {
    pub setup: TradeRouteSetup,
    pub fees: FeeSettings,
    pub(super) freight: Option<Freight>,
}

impl Resolved {
    pub(super) fn freight_name(&self) -> Option<&str> {
        self.freight.as_ref().map(|freight| freight.name.as_str())
    }
}

fn setup_key() -> Id {
    Id::new("markets setup")
}

/// The store is read at most once a second; the frames in between reuse what was read.
pub(super) fn resolve(ui: &Ui, cx: &mut Shared) -> Resolved {
    let now = ui.input(|input| input.time);
    if let Some(kept) = ui.data(|data| data.get_temp::<Cached>(setup_key()))
        && now - kept.read_at < SETUP_KEPT_SECS
    {
        return kept.value;
    }
    let setup = match cx.store.trade_route_setup("Main run") {
        Ok(setup) => setup,
        Err(error) => {
            report_error(cx, format!("Could not read the trade route setup: {error}"));
            TradeRouteSetup::default()
        }
    };
    let fees = match cx.store.fee_settings() {
        Ok(fees) => fees,
        Err(error) => {
            report_error(cx, format!("Could not read the fees: {error}"));
            FeeSettings::default()
        }
    };
    let freight = freight(&setup, cx);
    let value = Resolved {
        setup,
        fees,
        freight,
    };
    ui.data_mut(|data| {
        data.insert_temp(
            setup_key(),
            Cached {
                read_at: now,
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
    value: Resolved,
}

/// A notice once is enough: the page keeps drawing with the defaults.
fn report_error(cx: &mut Shared, text: String) {
    cx.notices.push(crate::status::Notice::error(text));
}

/// Finds the saved service by id, then the jumps it charges. A service with no usable jumps is
/// left out rather than charged for zero jumps.
fn freight(setup: &TradeRouteSetup, cx: &mut Shared) -> Option<Freight> {
    let id = setup.service?;
    let routes = match cx.store.routes() {
        Ok(routes) => routes,
        Err(error) => {
            report_error(cx, format!("Could not read the freight routes: {error}"));
            return None;
        }
    };
    let service = routes
        .into_iter()
        .find_map(|route| match cx.store.services(route.id) {
            Ok(services) => services.into_iter().find(|service| service.id == id),
            Err(error) => {
                report_error(cx, format!("Could not read the freight services: {error}"));
                None
            }
        })?;
    let jumps = jumps(service.jumps_override, setup, &service, cx)?;
    Some(Freight {
        name: service.name,
        card: service.card,
        jumps,
    })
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

fn sell_mode(stored: StoredSellMode) -> SellMode {
    match stored {
        StoredSellMode::BuyOrders => SellMode::BuyOrders,
        // No Fees setup is read for the broker fee yet, so a listed order pays the NPC rate.
        StoredSellMode::SellOrder => SellMode::SellOrder(BrokerFee::Npc(Rate::from_ppm(30_000))),
    }
}

/// One table row per book that still makes a profit, ordered by profit per m³.
pub(super) fn rows(ui: &Ui, cx: &mut Shared, books: &[Book], tax: Rate) -> Vec<Row> {
    let resolved = resolve(ui, cx);
    let now = (cx.clock)();
    let mut found: Vec<_> = books
        .iter()
        .filter_map(|book| {
            let card = resolved.freight.as_ref().map(|freight| &freight.card);
            let input = RouteInput {
                type_id: book.type_id,
                sell_orders: &book.sell,
                buy_orders: &book.buy,
                unit_volume: book.unit_volume,
                cargo: resolved.setup.cargo,
                budget: resolved.setup.budget,
                mode: sell_mode(resolved.setup.sell_mode),
                tax,
                min_margin: resolved.setup.min_margin,
                jumps: resolved.freight.as_ref().map_or(0, |freight| freight.jumps),
                freight: card,
            };
            let Ok(result) = trade_route::route(&input) else {
                return None;
            };
            (result.units > 0).then_some((book, result))
        })
        .collect();
    found.sort_by(|left, right| {
        right
            .1
            .profit_per_m3
            .cmp(&left.1.profit_per_m3)
            .then_with(|| left.0.type_id.cmp(&right.0.type_id))
    });
    found
        .into_iter()
        .enumerate()
        .map(|(key, (book, result))| Row {
            key: u64::try_from(key).unwrap_or(u64::MAX),
            depth: 0,
            cells: vec![
                Cell::text(type_name(book.type_id, cx.sde.as_ref(), &mut cx.notices)),
                Cell::money(result.avg_buy),
                Cell::money(result.avg_sell),
                Cell::money(result.net_per_unit),
                Cell::money(result.profit_per_m3),
                Cell::int(
                    i128::from(result.units),
                    format!(
                        "{} · {}",
                        grouped(result.units),
                        result.run_profit.format_isk()
                    ),
                ),
                risk(book, now),
            ],
        })
        .collect()
}

/// Competing orders need the source buy and destination sell books, which a `Book` does not hold.
fn risk(book: &Book, now: i64) -> Cell {
    match book.sold_a_day {
        Some(sold) => Cell::text(format!(
            "{} · {} · —",
            grouped(sold),
            age_label(now.checked_sub(book.fetched_at))
        )),
        None => Cell::missing(),
    }
}

#[cfg(test)]
mod tests {
    use mop_core::money::Money;
    use mop_core::trade_route::Order;

    use super::*;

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
            sell: vec![
                order("4.60", 100_000),
                order("4.50", 40_000),
                order("4.80", 300_000),
            ],
            buy: vec![order("5.05", 200_000)],
        }
    }

    #[test]
    fn the_books_keep_the_two_sides_apart() {
        let book = book();
        assert_eq!(book.sell.len(), 3);
        assert_eq!(book.buy, vec![order("5.05", 200_000)]);
        assert_eq!(book.sold_a_day, Some(12_000));
    }
}
