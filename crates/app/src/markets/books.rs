//! The order books the Markets page draws from, and the rows worked out from them.

use std::collections::BTreeSet;

use mop_core::fees::{npc_broker_rate, sales_tax_rate};
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::trade_route;
use mop_core::volume::Volume;
use mop_market::book::{self, StationRef};
use mop_market::history::{self, HistoryDay};
use mop_sde::RouteKind;
use mop_sde::Sde;
use mop_sde::map::StarMap;
use mop_store::FeeSettings;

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
    use mop_core::trade_route::Order;
    use mop_market::book;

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
    fn the_books_keep_the_two_sides_apart() {
        let book = book();
        assert_eq!(book.sell.len(), 3);
        assert_eq!(book.buy, vec![order("5.05", 200_000)]);
        assert_eq!(book.sold_a_day, Some(12_000));
    }
}
