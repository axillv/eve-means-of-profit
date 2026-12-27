//! How each open order stands in its own market, and in its region when its hub counts it.

use std::collections::BTreeSet;
use std::fmt;

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::price_step::{one_step_over, one_step_under};
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_market::book::{Order as BookOrder, StationRef, serves};
use mop_store::OrderBook;
use mop_store::hubs::{Hub, Reach};

/// How old a book may be before its numbers are marked stale, in seconds (one day).
pub const STALE_AFTER_SECS: i64 = 86_400;

/// One open order as the comparison sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub order_id: i64,
    pub type_id: TypeId,
    pub sell: bool,
    pub price: Money,
    pub left: u64,
    pub location_id: i64,
    pub region: u32,
    pub system: Option<u32>,
    pub expires: i64,
}

/// Where an order stands in its market.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Behind,
    Near(Option<u32>),
    First,
    Stale,
    Unread,
    Expired,
}

impl Standing {
    /// Whether someone else is ahead of the order, in its own market or nearby in the region.
    pub fn is_behind(self) -> bool {
        matches!(self, Standing::Behind | Standing::Near(_))
    }

    /// The sort order of standings, best first.
    pub fn rank(self) -> i128 {
        match self {
            Standing::Behind => 0,
            Standing::Near(_) => 1,
            Standing::First => 2,
            Standing::Stale => 3,
            Standing::Expired => 4,
            Standing::Unread => 5,
        }
    }
}

/// A better rival in the region, outside the order's own market.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Near {
    pub price: Money,
    pub system: u32,
    pub jumps: Option<u32>,
    pub gap: Money,
}

/// Everything known about how one order stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compared {
    pub standing: Standing,
    pub best: Option<Money>,
    pub market_best: Option<Money>,
    pub gap: Option<Money>,
    pub position: Option<u64>,
    pub units_ahead: Option<u64>,
    pub first_place: Option<Money>,
    pub near: Option<Near>,
    pub read_at: Option<i64>,
}

/// A comparison result that does not fit in money or a unit count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRange;

impl fmt::Display for OutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the order comparison is out of range")
    }
}

impl std::error::Error for OutOfRange {}

/// A better rival outside the own market, before the gap is worked out.
struct NearPick {
    price: Money,
    system: u32,
    jumps: Option<u32>,
}

/// What scanning the book found.
struct Scan {
    own_best_rival: Option<Money>,
    ahead: u64,
    units_ahead: u64,
    near: Option<NearPick>,
}

/// Which reach an order's hubs give it: any matching hub at Region wins, and no hub is Market.
pub fn reach_of(order_sell: bool, location_id: i64, hubs: &[Hub]) -> Reach {
    let mut reach = Reach::Market;
    for hub in hubs {
        let (station, hub_reach) = if order_sell {
            (hub.to_station, hub.undercut)
        } else {
            (hub.from_station, hub.outbid)
        };
        if station == location_id && hub_reach == Reach::Region {
            reach = Reach::Region;
        }
    }
    reach
}

/// The newest of the books, given newest first, that says something about the order's market. A
/// region's book holds a structure's orders only when that structure was read with it.
pub fn book_for(books: &[OrderBook], location_id: i64) -> Option<&OrderBook> {
    books
        .iter()
        .find(|book| location_id < FIRST_STRUCTURE_ID || holds_location(book, location_id))
}

/// Compares `order` with the market in its book, excluding the player's own orders.
pub fn compare(
    order: &Order,
    book: Option<&OrderBook>,
    reach: Reach,
    own: &BTreeSet<u64>,
    jumps: &dyn Fn(u32, u32) -> Option<u32>,
    now: i64,
) -> Result<Compared, OutOfRange> {
    if order.expires <= now {
        return Ok(empty(Standing::Expired));
    }
    let Some(book) = book else {
        return Ok(empty(Standing::Unread));
    };
    if order.location_id >= FIRST_STRUCTURE_ID && !holds_location(book, order.location_id) {
        return Ok(empty(Standing::Unread));
    }
    let scan = scan_book(order, book, reach, own, jumps)?;
    let market_best = match scan.own_best_rival {
        Some(best) => better_price(best, order.price, order.sell),
        None => order.price,
    };
    let position = scan.ahead.checked_add(1).ok_or(OutOfRange)?;
    let stale = is_stale(book.fetched_at, now);
    let read_at = Some(book.fetched_at);
    if scan.ahead > 0 {
        let gap = gap_between(order.price, market_best, order.sell)?;
        let first_place = if order.sell {
            one_step_under(market_best)
        } else {
            one_step_over(market_best)
        };
        let standing = if stale {
            Standing::Stale
        } else {
            Standing::Behind
        };
        return Ok(Compared {
            standing,
            best: Some(market_best),
            market_best: Some(market_best),
            gap: Some(gap),
            position: Some(position),
            units_ahead: Some(scan.units_ahead),
            first_place,
            near: None,
            read_at,
        });
    }
    if let Some(pick) = scan.near {
        let gap = gap_between(order.price, pick.price, order.sell)?;
        let standing = if stale {
            Standing::Stale
        } else {
            Standing::Near(pick.jumps)
        };
        return Ok(Compared {
            standing,
            best: Some(pick.price),
            market_best: Some(market_best),
            gap: Some(gap),
            position: Some(position),
            units_ahead: Some(scan.units_ahead),
            first_place: None,
            near: Some(Near {
                price: pick.price,
                system: pick.system,
                jumps: pick.jumps,
                gap,
            }),
            read_at,
        });
    }
    let standing = if stale {
        Standing::Stale
    } else {
        Standing::First
    };
    Ok(Compared {
        standing,
        best: Some(market_best),
        market_best: Some(market_best),
        gap: None,
        position: Some(position),
        units_ahead: Some(scan.units_ahead),
        first_place: None,
        near: None,
        read_at,
    })
}

fn empty(standing: Standing) -> Compared {
    Compared {
        standing,
        best: None,
        market_best: None,
        gap: None,
        position: None,
        units_ahead: None,
        first_place: None,
        near: None,
        read_at: None,
    }
}

/// Whether the book holds any order at a structure's location.
fn holds_location(book: &OrderBook, location_id: i64) -> bool {
    match u64::try_from(location_id) {
        Ok(id) => book.orders.iter().any(|order| order.location_id == id),
        Err(_) => false,
    }
}

/// An id as the books keep it; an id below zero is in no book.
fn book_id(id: i64) -> Option<u64> {
    u64::try_from(id).ok()
}

fn scan_book(
    order: &Order,
    book: &OrderBook,
    reach: Reach,
    own: &BTreeSet<u64>,
    jumps: &dyn Fn(u32, u32) -> Option<u32>,
) -> Result<Scan, OutOfRange> {
    let this_id = book_id(order.order_id);
    let station_id = book_id(order.location_id);
    let mut scan = Scan {
        own_best_rival: None,
        ahead: 0,
        units_ahead: 0,
        near: None,
    };
    for rival in &book.orders {
        // Rivals are the same side and type; the player's other orders and this one are ignored.
        if rival.type_id != order.type_id
            || rival.is_buy == order.sell
            || own.contains(&rival.order_id)
            || this_id == Some(rival.order_id)
        {
            continue;
        }
        let in_own_market = in_own_market(order, rival, station_id, book, jumps);
        if in_own_market {
            scan.own_best_rival = Some(match scan.own_best_rival {
                Some(best) => better_price(best, rival.price, order.sell),
                None => rival.price,
            });
            if strictly_better(rival.price, order.price, order.sell) {
                scan.ahead = scan.ahead.checked_add(1).ok_or(OutOfRange)?;
                scan.units_ahead = scan
                    .units_ahead
                    .checked_add(rival.volume_remain)
                    .ok_or(OutOfRange)?;
            }
        } else if reach == Reach::Region && strictly_better(rival.price, order.price, order.sell) {
            let distance = order.system.and_then(|from| jumps(from, rival.system_id));
            let candidate = NearPick {
                price: rival.price,
                system: rival.system_id,
                jumps: distance,
            };
            let replace = match &scan.near {
                Some(current) => near_beats(&candidate, current, order.sell),
                None => true,
            };
            if replace {
                scan.near = Some(candidate);
            }
        }
    }
    Ok(scan)
}

fn in_own_market(
    order: &Order,
    rival: &BookOrder,
    station_id: Option<u64>,
    book: &OrderBook,
    jumps: &dyn Fn(u32, u32) -> Option<u32>,
) -> bool {
    if order.sell {
        return station_id == Some(rival.location_id);
    }
    // Without a known system a bid cannot test its range, so only the same station counts.
    let Some(system) = order.system else {
        return station_id == Some(rival.location_id);
    };
    let Some(id) = station_id else {
        return false;
    };
    serves(
        rival,
        StationRef {
            id,
            system,
            region: order.region,
        },
        book.region,
        jumps,
    )
}

fn strictly_better(candidate: Money, than: Money, sell: bool) -> bool {
    if sell {
        candidate < than
    } else {
        candidate > than
    }
}

fn better_price(left: Money, right: Money, sell: bool) -> Money {
    if strictly_better(left, right, sell) {
        left
    } else {
        right
    }
}

fn near_beats(candidate: &NearPick, current: &NearPick, sell: bool) -> bool {
    if candidate.price != current.price {
        return strictly_better(candidate.price, current.price, sell);
    }
    match (candidate.jumps, current.jumps) {
        (Some(candidate_jumps), Some(current_jumps)) => candidate_jumps < current_jumps,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

fn gap_between(price: Money, other: Money, sell: bool) -> Result<Money, OutOfRange> {
    let gap = if sell {
        price.checked_sub(other)
    } else {
        other.checked_sub(price)
    };
    gap.ok_or(OutOfRange)
}

fn is_stale(fetched_at: i64, now: i64) -> bool {
    i128::from(now)
        .checked_sub(i128::from(fetched_at))
        .is_some_and(|age| age > i128::from(STALE_AFTER_SECS))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use mop_core::money::Money;
    use mop_esi::places::FIRST_STRUCTURE_ID;
    use mop_market::book::{Order as BookOrder, Range};
    use mop_store::OrderBook;
    use mop_store::hubs::{Hub, Reach};

    use super::{Compared, Near, Order, OutOfRange, Standing, compare, reach_of};

    const NOW: i64 = 1_000_000;
    const FORGE: u32 = 10_000_002;
    const JITA: i64 = 60_003_760;
    const AMARR: i64 = 60_008_494;
    const JITA_SYSTEM: u32 = 30_000_142;
    const AMARR_SYSTEM: u32 = 30_002_187;
    const SYSTEM_A: u32 = 30_000_001;
    const SYSTEM_B: u32 = 30_000_002;
    const SYSTEM_C: u32 = 30_000_003;
    const STATION_A: i64 = 60_000_101;
    const STATION_B: i64 = 60_000_102;
    const HOBGOBLIN_II: u32 = 2456;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("ISK")
    }

    fn order(
        order_id: i64,
        sell: bool,
        price: &str,
        location_id: i64,
        system: Option<u32>,
        expires: i64,
    ) -> Order {
        Order {
            order_id,
            type_id: HOBGOBLIN_II,
            sell,
            price: isk(price),
            left: 10,
            location_id,
            region: FORGE,
            system,
            expires,
        }
    }

    fn book_order(
        order_id: u64,
        sell: bool,
        price: &str,
        location_id: i64,
        system: u32,
        volume: u64,
        range: Range,
    ) -> BookOrder {
        BookOrder {
            order_id,
            type_id: HOBGOBLIN_II,
            location_id: u64::try_from(location_id).expect("positive location"),
            system_id: system,
            is_buy: !sell,
            price: isk(price),
            volume_remain: volume,
            range,
        }
    }

    fn book(fetched_at: i64, orders: Vec<BookOrder>) -> OrderBook {
        OrderBook {
            region: FORGE,
            type_id: HOBGOBLIN_II,
            fetched_at,
            orders,
        }
    }

    fn only(standing: Standing) -> Compared {
        Compared {
            standing,
            best: None,
            market_best: None,
            gap: None,
            position: None,
            units_ahead: None,
            first_place: None,
            near: None,
            read_at: None,
        }
    }

    #[test]
    fn undercut_order_behind_two_rivals_has_position_gap_and_first_place() {
        let order = order(
            1,
            true,
            "1,089,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![
                book_order(
                    10,
                    true,
                    "1,079,000.00",
                    JITA,
                    JITA_SYSTEM,
                    100,
                    Range::Station,
                ),
                book_order(
                    11,
                    true,
                    "1,079,000.00",
                    JITA,
                    JITA_SYSTEM,
                    40,
                    Range::Station,
                ),
                book_order(
                    12,
                    true,
                    "1,090,000.00",
                    JITA,
                    JITA_SYSTEM,
                    500,
                    Range::Station,
                ),
            ],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        let got = compare(&order, Some(&book), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Behind);
        assert_eq!(got.best, Some(isk("1,079,000.00")));
        assert_eq!(got.market_best, Some(isk("1,079,000.00")));
        assert_eq!(got.gap, Some(isk("10,000.00")));
        assert_eq!(got.position, Some(3));
        assert_eq!(got.units_ahead, Some(140));
        assert_eq!(got.first_place, Some(isk("1,078,000.00")));
        assert_eq!(got.near, None);
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn outbid_buy_order_behind_rivals_at_the_same_station() {
        let order = order(1, false, "391.11", JITA, Some(JITA_SYSTEM), NOW + 3_600);
        let book = book(
            NOW - 60,
            vec![
                book_order(10, false, "392.50", JITA, JITA_SYSTEM, 70, Range::Station),
                book_order(11, false, "392.50", JITA, JITA_SYSTEM, 30, Range::Station),
            ],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        let got = compare(&order, Some(&book), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Behind);
        assert_eq!(got.best, Some(isk("392.50")));
        assert_eq!(got.market_best, Some(isk("392.50")));
        assert_eq!(got.gap, Some(isk("1.39")));
        assert_eq!(got.position, Some(3));
        assert_eq!(got.units_ahead, Some(100));
        assert_eq!(got.first_place, Some(isk("392.60")));
        assert_eq!(got.near, None);
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn equal_price_is_not_ahead_and_stays_first() {
        let order = order(
            1,
            true,
            "1,089,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                true,
                "1,089,000.00",
                JITA,
                JITA_SYSTEM,
                500,
                Range::Station,
            )],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        let got = compare(&order, Some(&book), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::First);
        assert_eq!(got.best, Some(isk("1,089,000.00")));
        assert_eq!(got.market_best, Some(isk("1,089,000.00")));
        assert_eq!(got.gap, None);
        assert_eq!(got.position, Some(1));
        assert_eq!(got.units_ahead, Some(0));
        assert_eq!(got.first_place, None);
        assert_eq!(got.near, None);
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn own_second_order_and_this_order_are_not_rivals() {
        let order = order(
            1,
            true,
            "1,089,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![
                book_order(
                    1,
                    true,
                    "1,089,000.00",
                    JITA,
                    JITA_SYSTEM,
                    10,
                    Range::Station,
                ),
                book_order(
                    2,
                    true,
                    "1,000,000.00",
                    JITA,
                    JITA_SYSTEM,
                    20,
                    Range::Station,
                ),
            ],
        );
        let own = BTreeSet::from([2]);
        let jumps = |_from: u32, _to: u32| None;
        let got = compare(&order, Some(&book), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::First);
        assert_eq!(got.best, Some(isk("1,089,000.00")));
        assert_eq!(got.market_best, Some(isk("1,089,000.00")));
        assert_eq!(got.position, Some(1));
        assert_eq!(got.units_ahead, Some(0));
    }

    #[test]
    fn bid_one_jump_away_with_one_jump_range_is_behind() {
        let order = order(1, false, "391.11", JITA, Some(JITA_SYSTEM), NOW + 3_600);
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                false,
                "396.20",
                AMARR,
                AMARR_SYSTEM,
                100,
                Range::Jumps(1),
            )],
        );
        let own = BTreeSet::new();
        let jumps = |from: u32, to: u32| match (from, to) {
            (JITA_SYSTEM, AMARR_SYSTEM) | (AMARR_SYSTEM, JITA_SYSTEM) => Some(1),
            _ => None,
        };
        let got = compare(&order, Some(&book), Reach::Region, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Behind);
        assert_eq!(got.best, Some(isk("396.20")));
        assert_eq!(got.market_best, Some(isk("396.20")));
        assert_eq!(got.gap, Some(isk("5.09")));
        assert_eq!(got.position, Some(2));
        assert_eq!(got.units_ahead, Some(100));
        assert_eq!(got.first_place, Some(isk("396.30")));
        assert_eq!(got.near, None);
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn bid_one_jump_away_with_station_range_is_near_under_region() {
        let order = order(1, false, "391.11", JITA, Some(JITA_SYSTEM), NOW + 3_600);
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                false,
                "396.20",
                AMARR,
                AMARR_SYSTEM,
                100,
                Range::Station,
            )],
        );
        let own = BTreeSet::new();
        let jumps = |from: u32, to: u32| match (from, to) {
            (JITA_SYSTEM, AMARR_SYSTEM) | (AMARR_SYSTEM, JITA_SYSTEM) => Some(1),
            _ => None,
        };
        let got = compare(&order, Some(&book), Reach::Region, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Near(Some(1)));
        assert_eq!(got.best, Some(isk("396.20")));
        assert_eq!(got.market_best, Some(isk("391.11")));
        assert_eq!(got.gap, Some(isk("5.09")));
        assert_eq!(got.position, Some(1));
        assert_eq!(got.units_ahead, Some(0));
        assert_eq!(got.first_place, None);
        assert_eq!(
            got.near,
            Some(Near {
                price: isk("396.20"),
                system: AMARR_SYSTEM,
                jumps: Some(1),
                gap: isk("5.09"),
            })
        );
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn bid_one_jump_away_with_station_range_is_first_under_market() {
        let order = order(1, false, "391.11", JITA, Some(JITA_SYSTEM), NOW + 3_600);
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                false,
                "396.20",
                AMARR,
                AMARR_SYSTEM,
                100,
                Range::Station,
            )],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| Some(1);
        let got = compare(&order, Some(&book), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::First);
        assert_eq!(got.best, Some(isk("391.11")));
        assert_eq!(got.market_best, Some(isk("391.11")));
        assert_eq!(got.gap, None);
        assert_eq!(got.position, Some(1));
        assert_eq!(got.units_ahead, Some(0));
        assert_eq!(got.first_place, None);
        assert_eq!(got.near, None);
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn sell_at_another_station_in_the_region_is_near_under_region() {
        let order = order(
            1,
            true,
            "1,089,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                true,
                "1,070,000.00",
                AMARR,
                AMARR_SYSTEM,
                50,
                Range::Station,
            )],
        );
        let own = BTreeSet::new();
        let jumps = |from: u32, to: u32| {
            if from == JITA_SYSTEM && to == AMARR_SYSTEM {
                Some(2)
            } else {
                None
            }
        };
        let got = compare(&order, Some(&book), Reach::Region, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Near(Some(2)));
        assert_eq!(got.best, Some(isk("1,070,000.00")));
        assert_eq!(got.market_best, Some(isk("1,089,000.00")));
        assert_eq!(got.gap, Some(isk("19,000.00")));
        assert_eq!(got.position, Some(1));
        assert_eq!(got.units_ahead, Some(0));
        assert_eq!(
            got.near,
            Some(Near {
                price: isk("1,070,000.00"),
                system: AMARR_SYSTEM,
                jumps: Some(2),
                gap: isk("19,000.00"),
            })
        );
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn no_book_is_unread() {
        let order = order(
            1,
            true,
            "1,089,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        assert_eq!(
            compare(&order, None, Reach::Market, &own, &jumps, NOW),
            Ok(only(Standing::Unread))
        );
    }

    #[test]
    fn structure_without_orders_at_its_location_is_unread() {
        let structure = FIRST_STRUCTURE_ID + 1;
        let order = order(
            1,
            true,
            "1,089,000.00",
            structure,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                true,
                "1,079,000.00",
                JITA,
                JITA_SYSTEM,
                100,
                Range::Station,
            )],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        assert_eq!(
            compare(&order, Some(&book), Reach::Market, &own, &jumps, NOW),
            Ok(only(Standing::Unread))
        );
    }

    #[test]
    fn structure_with_its_orders_in_the_book_is_compared() {
        let structure = FIRST_STRUCTURE_ID + 1;
        let order = order(
            1,
            true,
            "1,089,000.00",
            structure,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                true,
                "1,079,000.00",
                structure,
                JITA_SYSTEM,
                120,
                Range::Station,
            )],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        let got = compare(&order, Some(&book), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Behind);
        assert_eq!(got.best, Some(isk("1,079,000.00")));
        assert_eq!(got.market_best, Some(isk("1,079,000.00")));
        assert_eq!(got.gap, Some(isk("10,000.00")));
        assert_eq!(got.position, Some(2));
        assert_eq!(got.units_ahead, Some(120));
        assert_eq!(got.first_place, Some(isk("1,078,000.00")));
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn book_exactly_one_day_old_is_not_stale_but_a_second_more_is_stale() {
        let order = order(
            1,
            true,
            "1,089,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let orders = vec![book_order(
            10,
            true,
            "1,079,000.00",
            JITA,
            JITA_SYSTEM,
            100,
            Range::Station,
        )];
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        let fresh = book(NOW - 86_400, orders.clone());
        let got =
            compare(&order, Some(&fresh), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Behind);
        assert_eq!(got.read_at, Some(NOW - 86_400));
        assert_eq!(got.gap, Some(isk("10,000.00")));
        assert_eq!(got.first_place, Some(isk("1,078,000.00")));

        let old = book(NOW - 86_401, orders);
        let got = compare(&order, Some(&old), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Stale);
        assert_eq!(got.read_at, Some(NOW - 86_401));
        assert_eq!(got.best, Some(isk("1,079,000.00")));
        assert_eq!(got.market_best, Some(isk("1,079,000.00")));
        assert_eq!(got.gap, Some(isk("10,000.00")));
        assert_eq!(got.position, Some(2));
        assert_eq!(got.units_ahead, Some(100));
        assert_eq!(got.first_place, Some(isk("1,078,000.00")));
        assert_eq!(got.near, None);
    }

    #[test]
    fn order_expired_at_now_is_expired_and_one_second_later_is_not() {
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                true,
                "1,079,000.00",
                JITA,
                JITA_SYSTEM,
                100,
                Range::Station,
            )],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        let expired = order(1, true, "1,089,000.00", JITA, Some(JITA_SYSTEM), NOW);
        assert_eq!(
            compare(&expired, Some(&book), Reach::Market, &own, &jumps, NOW),
            Ok(only(Standing::Expired))
        );
        let live = order(1, true, "1,089,000.00", JITA, Some(JITA_SYSTEM), NOW + 1);
        let got = compare(&live, Some(&book), Reach::Market, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Behind);
        assert_eq!(got.read_at, Some(NOW - 60));
    }

    #[test]
    fn reach_of_uses_the_matching_hub_side_and_any_region_wins() {
        fn market_hub() -> Hub {
            Hub::default()
        }
        fn region_under_hub() -> Hub {
            Hub {
                undercut: Reach::Region,
                ..Hub::default()
            }
        }
        fn region_out_hub() -> Hub {
            Hub {
                outbid: Reach::Region,
                ..Hub::default()
            }
        }
        assert_eq!(reach_of(true, AMARR, &[market_hub()]), Reach::Market);
        assert_eq!(reach_of(false, JITA, &[market_hub()]), Reach::Market);
        assert_eq!(reach_of(true, AMARR, &[region_out_hub()]), Reach::Market);
        assert_eq!(reach_of(true, AMARR, &[region_under_hub()]), Reach::Region);
        assert_eq!(reach_of(false, JITA, &[region_under_hub()]), Reach::Market);
        assert_eq!(reach_of(false, JITA, &[region_out_hub()]), Reach::Region);
        assert_eq!(
            reach_of(true, AMARR, &[market_hub(), region_under_hub()]),
            Reach::Region
        );
        assert_eq!(
            reach_of(false, JITA, &[market_hub(), region_out_hub()]),
            Reach::Region
        );
        assert_eq!(
            reach_of(true, JITA, &[region_under_hub(), region_out_hub()]),
            Reach::Market
        );
        assert_eq!(
            reach_of(false, AMARR, &[region_under_hub(), region_out_hub()]),
            Reach::Market
        );
    }

    #[test]
    fn rival_bid_at_another_station_in_the_same_system_is_near_with_zero_jumps() {
        let order = order(1, false, "391.11", JITA, Some(JITA_SYSTEM), NOW + 3_600);
        let book = book(
            NOW - 60,
            vec![book_order(
                10,
                false,
                "396.20",
                STATION_A,
                JITA_SYSTEM,
                100,
                Range::Station,
            )],
        );
        let own = BTreeSet::new();
        let jumps = |from: u32, to: u32| {
            if from == to { Some(0) } else { None }
        };
        let got = compare(&order, Some(&book), Reach::Region, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Near(Some(0)));
        assert_eq!(got.best, Some(isk("396.20")));
        assert_eq!(got.market_best, Some(isk("391.11")));
        assert_eq!(got.gap, Some(isk("5.09")));
        assert_eq!(
            got.near,
            Some(Near {
                price: isk("396.20"),
                system: JITA_SYSTEM,
                jumps: Some(0),
                gap: isk("5.09"),
            })
        );
    }

    #[test]
    fn near_takes_best_price_before_jumps() {
        let order = order(
            1,
            true,
            "1,000,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![
                book_order(
                    10,
                    true,
                    "890,000.00",
                    STATION_A,
                    SYSTEM_A,
                    10,
                    Range::Station,
                ),
                book_order(
                    11,
                    true,
                    "900,000.00",
                    STATION_B,
                    SYSTEM_B,
                    10,
                    Range::Station,
                ),
            ],
        );
        let own = BTreeSet::new();
        let jumps = |from: u32, to: u32| match (from, to) {
            (JITA_SYSTEM, SYSTEM_A) | (SYSTEM_A, JITA_SYSTEM) => Some(2),
            (JITA_SYSTEM, SYSTEM_B) | (SYSTEM_B, JITA_SYSTEM) => Some(4),
            _ => None,
        };
        let got = compare(&order, Some(&book), Reach::Region, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Near(Some(2)));
        assert_eq!(got.best, Some(isk("890,000.00")));
        assert_eq!(got.gap, Some(isk("110,000.00")));
        assert_eq!(
            got.near,
            Some(Near {
                price: isk("890,000.00"),
                system: SYSTEM_A,
                jumps: Some(2),
                gap: isk("110,000.00"),
            })
        );
    }

    #[test]
    fn near_takes_fewest_jumps_among_equal_prices() {
        let order = order(
            1,
            true,
            "1,000,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![
                book_order(
                    10,
                    true,
                    "900,000.00",
                    STATION_A,
                    SYSTEM_A,
                    10,
                    Range::Station,
                ),
                book_order(
                    11,
                    true,
                    "900,000.00",
                    STATION_B,
                    SYSTEM_B,
                    10,
                    Range::Station,
                ),
            ],
        );
        let own = BTreeSet::new();
        let jumps = |from: u32, to: u32| match (from, to) {
            (JITA_SYSTEM, SYSTEM_A) | (SYSTEM_A, JITA_SYSTEM) => Some(4),
            (JITA_SYSTEM, SYSTEM_B) | (SYSTEM_B, JITA_SYSTEM) => Some(2),
            _ => None,
        };
        let got = compare(&order, Some(&book), Reach::Region, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Near(Some(2)));
        assert_eq!(got.best, Some(isk("900,000.00")));
        assert_eq!(
            got.near,
            Some(Near {
                price: isk("900,000.00"),
                system: SYSTEM_B,
                jumps: Some(2),
                gap: isk("100,000.00"),
            })
        );
    }

    #[test]
    fn near_puts_unknown_jumps_last() {
        let order = order(
            1,
            true,
            "1,000,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![
                book_order(
                    10,
                    true,
                    "900,000.00",
                    STATION_A,
                    SYSTEM_C,
                    10,
                    Range::Station,
                ),
                book_order(
                    11,
                    true,
                    "900,000.00",
                    STATION_B,
                    SYSTEM_B,
                    10,
                    Range::Station,
                ),
            ],
        );
        let own = BTreeSet::new();
        let jumps = |from: u32, to: u32| match (from, to) {
            (JITA_SYSTEM, SYSTEM_B) | (SYSTEM_B, JITA_SYSTEM) => Some(4),
            _ => None,
        };
        let got = compare(&order, Some(&book), Reach::Region, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Near(Some(4)));
        assert_eq!(
            got.near,
            Some(Near {
                price: isk("900,000.00"),
                system: SYSTEM_B,
                jumps: Some(4),
                gap: isk("100,000.00"),
            })
        );
    }

    #[test]
    fn buy_without_known_system_counts_only_same_location_as_own_market() {
        let order = order(1, false, "391.11", JITA, None, NOW + 3_600);
        let book = book(
            NOW - 60,
            vec![
                book_order(10, false, "392.00", JITA, JITA_SYSTEM, 10, Range::Region),
                book_order(11, false, "400.00", AMARR, AMARR_SYSTEM, 20, Range::Region),
            ],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| Some(1);
        let got = compare(&order, Some(&book), Reach::Region, &own, &jumps, NOW).expect("compared");
        assert_eq!(got.standing, Standing::Behind);
        assert_eq!(got.best, Some(isk("392.00")));
        assert_eq!(got.market_best, Some(isk("392.00")));
        assert_eq!(got.gap, Some(isk("0.89")));
        assert_eq!(got.position, Some(2));
        assert_eq!(got.units_ahead, Some(10));
        assert_eq!(got.first_place, Some(isk("392.10")));
    }

    #[test]
    fn units_ahead_overflow_is_out_of_range() {
        let order = order(
            1,
            true,
            "1,089,000.00",
            JITA,
            Some(JITA_SYSTEM),
            NOW + 3_600,
        );
        let book = book(
            NOW - 60,
            vec![
                book_order(
                    10,
                    true,
                    "1,079,000.00",
                    JITA,
                    JITA_SYSTEM,
                    u64::MAX,
                    Range::Station,
                ),
                book_order(
                    11,
                    true,
                    "1,079,000.00",
                    JITA,
                    JITA_SYSTEM,
                    1,
                    Range::Station,
                ),
            ],
        );
        let own = BTreeSet::new();
        let jumps = |_from: u32, _to: u32| None;
        assert_eq!(
            compare(&order, Some(&book), Reach::Market, &own, &jumps, NOW),
            Err(OutOfRange)
        );
    }

    #[test]
    fn standing_helpers_rank_and_report_behind() {
        assert!(Standing::Behind.is_behind());
        assert!(Standing::Near(Some(1)).is_behind());
        assert!(Standing::Near(None).is_behind());
        assert!(!Standing::First.is_behind());
        assert!(!Standing::Stale.is_behind());
        assert!(!Standing::Expired.is_behind());
        assert!(!Standing::Unread.is_behind());
        assert_eq!(Standing::Behind.rank(), 0);
        assert_eq!(Standing::Near(None).rank(), 1);
        assert_eq!(Standing::First.rank(), 2);
        assert_eq!(Standing::Stale.rank(), 3);
        assert_eq!(Standing::Expired.rank(), 4);
        assert_eq!(Standing::Unread.rank(), 5);
    }
}
