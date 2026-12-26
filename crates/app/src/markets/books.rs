//! The order books the Markets page draws from, and the rows worked out from them.

use std::collections::BTreeSet;

use mop_core::fees::{
    BrokerFee, instant_sell, npc_broker_rate, sales_tax_rate, sell_order_per_unit,
};
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::trade_route;
use mop_core::volume::Volume;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_market::book::{self, StationRef};
use mop_market::history::{self, HistoryDay};
use mop_sde::RouteKind;
use mop_sde::Sde;
use mop_sde::map::StarMap;
use mop_store::FeeSettings;
use mop_store::hubs::Hub;

use super::flags::{self, Tag};
use crate::kit::marks::Tone;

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

/// The broker fee on a buy order placed at `from_station`: the hub's own structure rate when the
/// station is a structure and the hub sets one, else the NPC rate.
pub fn buy_broker(hub: Option<&Hub>, from_station: i64, fees: &FeeSettings) -> BrokerFee {
    if from_station >= FIRST_STRUCTURE_ID
        && let Some(owner) = hub.and_then(|hub| hub.buy_structure_fee)
    {
        return BrokerFee::structure(owner);
    }
    BrokerFee::Npc(broker_rate(fees))
}

/// The broker fee on a sell order placed at `to_station`: the hub's own structure rate when the
/// station is a structure and the hub sets one, else the NPC rate.
pub fn sell_broker(hub: Option<&Hub>, to_station: i64, fees: &FeeSettings) -> BrokerFee {
    if to_station >= FIRST_STRUCTURE_ID
        && let Some(owner) = hub.and_then(|hub| hub.sell_structure_fee)
    {
        return BrokerFee::structure(owner);
    }
    BrokerFee::Npc(broker_rate(fees))
}

/// The percentage shown for a broker fee: a structure's owner rate plus its SCC.
pub fn broker_percent(fee: BrokerFee) -> Rate {
    match fee {
        BrokerFee::Npc(rate) => rate,
        BrokerFee::Structure { owner, scc } => {
            // Stored owner rates are at most 50% and the SCC is 0.5%, so the sum cannot reach u32::MAX.
            Rate::from_ppm(owner.ppm().saturating_add(scc.ppm()))
        }
    }
}

/// `price` times the broker fee, rounded up to a ten-thousandth for each part, so it is never
/// below the exact fee.
pub fn fee_up(price: Money, fee: BrokerFee) -> Option<Money> {
    if price < Money::ZERO {
        return None;
    }
    let rates = match fee {
        BrokerFee::Npc(rate) => [Some(rate), None],
        BrokerFee::Structure { owner, scc } => [Some(owner), Some(scc)],
    };
    let mut total = Money::ZERO;
    for rate in rates.into_iter().flatten() {
        let product = i128::from(price.ten_thousandths()).checked_mul(i128::from(rate.ppm()))?;
        let part = product.checked_add(999_999)?.checked_div(1_000_000)?;
        total = total.checked_add(Money::from_ten_thousandths(i64::try_from(part).ok()?))?;
    }
    Some(total)
}

/// Units a source buy order can fill: the source's sales a day times the hub's days to fill, one
/// day when the hub sets none.
pub fn fill_units(source_sold_a_day: Option<u64>, fill_days: Option<u32>) -> Option<u64> {
    let days = u64::from(fill_days.unwrap_or(1));
    source_sold_a_day?.checked_mul(days)
}

/// The hub bid/ask tag after fees, priced at the destination's broker fee.
pub fn bid_tag(book: &Book, hub: Option<&Hub>, to_station: i64, fees: &FeeSettings) -> Option<Tag> {
    let fee = sell_broker(hub, to_station, fees);
    if matches!(fee, BrokerFee::Npc(_)) {
        return flags::bid(book, fees);
    }
    let best_bid = book
        .buy
        .iter()
        .filter(|order| order.units > 0)
        .map(|order| order.price)
        .max()?;
    let ask = book.best_ask?;
    let tax = sales_rate(fees);
    let sell_now = instant_sell(best_bid, tax).ok()?.net;
    let list_net = sell_order_per_unit(ask, fee, tax).ok()?.net;
    if sell_now < list_net {
        return None;
    }
    Some(Tag {
        word: "Bid",
        tone: Tone::Good,
        hover: format!(
            "Bid: sell now {}, listing {}",
            sell_now.format_isk(),
            list_net.format_isk()
        ),
    })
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
    use mop_core::fees::broker_charge;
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

    const NPC_STATION: i64 = 60_003_760;
    const STRUCTURE: i64 = FIRST_STRUCTURE_ID + 1;

    fn structure_hub(buy: Option<&str>, sell: Option<&str>) -> Hub {
        Hub {
            buy_structure_fee: buy.map(|text| Rate::parse_percent(text).expect("a rate")),
            sell_structure_fee: sell.map(|text| Rate::parse_percent(text).expect("a rate")),
            ..Hub::default()
        }
    }

    fn fee_total(fee: BrokerFee) -> Money {
        broker_charge(Money::parse_isk("10,000,000.00").expect("an amount"), fee)
            .expect("a charge")
            .total()
            .expect("a total")
    }

    #[test]
    fn a_structure_fee_adds_its_scc_to_the_listing_fee() {
        let hub = structure_hub(Some("5"), Some("5"));
        let fees = FeeSettings::default();
        let structure = sell_broker(Some(&hub), STRUCTURE, &fees);
        assert_eq!(
            structure,
            BrokerFee::Structure {
                owner: Rate::from_ppm(50_000),
                scc: Rate::from_ppm(5_000),
            }
        );
        assert_eq!(fee_total(structure), m(5_500_000_000));
        assert_eq!(
            fee_total(structure),
            Money::parse_isk("550,000.00").expect("a fee")
        );
        assert_eq!(broker_percent(structure).to_percent_string(), "5.5");

        // The same hub at an NPC station pays the NPC rate only, 300,000 on 10M.
        let npc = sell_broker(Some(&hub), NPC_STATION, &fees);
        assert_eq!(npc, BrokerFee::Npc(Rate::from_ppm(30_000)));
        assert_eq!(
            fee_total(npc),
            Money::parse_isk("300,000.00").expect("a fee")
        );

        // A structure with no fee set on the hub also pays the NPC rate.
        let unset = sell_broker(Some(&structure_hub(None, None)), STRUCTURE, &fees);
        assert_eq!(unset, BrokerFee::Npc(Rate::from_ppm(30_000)));
        assert_eq!(
            fee_total(unset),
            Money::parse_isk("300,000.00").expect("a fee")
        );
    }

    #[test]
    fn a_buy_order_uses_the_buy_structure_fee_only_at_a_structure() {
        let hub = structure_hub(Some("5"), None);
        let fees = FeeSettings::default();
        let structure = buy_broker(Some(&hub), STRUCTURE, &fees);
        assert_eq!(
            structure,
            BrokerFee::Structure {
                owner: Rate::from_ppm(50_000),
                scc: Rate::from_ppm(5_000),
            }
        );
        assert_eq!(
            fee_total(structure),
            Money::parse_isk("550,000.00").expect("a fee")
        );
        assert_eq!(
            buy_broker(Some(&hub), NPC_STATION, &fees),
            BrokerFee::Npc(Rate::from_ppm(30_000))
        );
        assert_eq!(
            buy_broker(None, STRUCTURE, &fees),
            BrokerFee::Npc(Rate::from_ppm(30_000))
        );
    }

    #[test]
    fn fee_up_rounds_up_each_structure_part_and_fill_days_multiply_sales() {
        let fee = BrokerFee::structure(Rate::parse_percent("5").expect("a rate"));
        assert_eq!(
            fee_up(Money::parse_isk("10,000,000.00").expect("an amount"), fee),
            Some(Money::parse_isk("550,000.00").expect("a fee"))
        );
        assert_eq!(
            fee_up(Money::parse_isk("-1.00").expect("an amount"), fee),
            None
        );
        assert_eq!(fill_units(Some(1_000), Some(7)), Some(7_000));
        assert_eq!(fill_units(Some(1_000), Some(1)), Some(1_000));
        assert_eq!(fill_units(Some(1_000), None), Some(1_000));
        assert_eq!(fill_units(None, Some(7)), None);
        assert_eq!(fill_units(Some(u64::MAX), Some(7)), None);
    }

    #[test]
    fn bid_tag_uses_the_destination_structure_fee_and_scc() {
        // Selling now at 96.00 nets 88.80; listing at 100.00 at a 5% + 0.5% structure pays
        // 5.00 broker, 0.50 SCC and 7.50 tax, netting 87.00, so the bid tag speaks. At an NPC
        // station the 3% broker and tax net 89.50, so it does not.
        let mut book = book();
        book.buy = vec![order("96.00", 10)];
        book.best_ask = Some(Money::parse_isk("100.00").expect("an ask"));
        let hub = structure_hub(None, Some("5"));
        let fees = FeeSettings::default();
        assert_eq!(
            bid_tag(&book, Some(&hub), STRUCTURE, &fees),
            Some(Tag {
                word: "Bid",
                tone: Tone::Good,
                hover: "Bid: sell now 88.80, listing 87.00".to_owned(),
            })
        );
        assert_eq!(bid_tag(&book, Some(&hub), NPC_STATION, &fees), None);
    }
}
