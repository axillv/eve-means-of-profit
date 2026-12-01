//! PLEX's price from the one global market. PLEX trades in region 19000001 only, not in The Forge,
//! so the Fuzzwork file has no price for it and the order list is read here instead.
//!
//! No clock is read: the caller passes the time in, and the layer keeps the answer until ESI's
//! `Expires`.

#![deny(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::collections::BTreeMap;

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_esi::layer::Layer;

use crate::book::{Order, parse_orders};
use crate::error::MarketError;
use crate::fuzzwork::{Side, SummaryRow};

/// PLEX's type id.
pub const PLEX: TypeId = 44_992;
/// The one global market PLEX trades on.
pub const GLOBAL_PLEX_REGION: u64 = 19_000_001;
/// Most pages read. A larger `x-pages` is treated as a broken header.
const MAX_PAGES: u32 = 100;

/// Reads PLEX's orders from every page the first page names, through the shared ESI layer.
/// Any error gives no summary.
pub fn fetch_plex(
    layer: &mut Layer<'_>,
    now: i64,
) -> Result<BTreeMap<Side, SummaryRow>, MarketError> {
    let path = format!("/markets/{GLOBAL_PLEX_REGION}/orders/?type_id={PLEX}&order_type=all");
    let answers = layer
        .all_pages(now, &path, None, "market/plex", MAX_PAGES)
        .map_err(MarketError::from)?;
    let mut orders = Vec::new();
    for answer in &answers {
        orders.extend(plex_only(parse_orders(&answer.body.to_string())?));
    }
    summarise(&orders)
}

fn plex_only(orders: Vec<Order>) -> Vec<Order> {
    orders.into_iter().filter(|o| o.type_id == PLEX).collect()
}

/// The summary of each side. Walks each side from its best price; a side with no units is absent.
pub fn summarise(orders: &[Order]) -> Result<BTreeMap<Side, SummaryRow>, MarketError> {
    let mut out = BTreeMap::new();
    for (side, is_buy) in [(Side::Sell, false), (Side::Buy, true)] {
        let mut walk: Vec<&Order> = orders
            .iter()
            .filter(|o| o.is_buy == is_buy && o.volume_remain > 0)
            .collect();
        walk.sort_by(|a, b| {
            let by_price = if is_buy {
                b.price.cmp(&a.price)
            } else {
                a.price.cmp(&b.price)
            };
            by_price.then(a.order_id.cmp(&b.order_id))
        });
        if let Some(row) = summarise_side(&walk)? {
            out.insert(side, row);
        }
    }
    Ok(out)
}

/// One side's summary, from its orders already in walk order. `None` when there are no units.
fn summarise_side(walk: &[&Order]) -> Result<Option<SummaryRow>, MarketError> {
    let Some(first) = walk.first() else {
        return Ok(None);
    };
    let volume = walk
        .iter()
        .try_fold(0u64, |sum, o| sum.checked_add(o.volume_remain))
        .ok_or(MarketError::Overflow)?;
    let orders = u32::try_from(walk.len())
        .ok()
        .ok_or(MarketError::Overflow)?;
    let (total, _) = take_units(walk, volume)?;
    let five_units = volume
        .checked_mul(5)
        .ok_or(MarketError::Overflow)?
        .div_ceil(100);
    let (five_sum, five_taken) = take_units(walk, five_units)?;
    let min = walk.iter().map(|o| o.price).min().unwrap_or(first.price);
    let max = walk.iter().map(|o| o.price).max().unwrap_or(first.price);
    Ok(Some(SummaryRow {
        min,
        max,
        weighted_average: average(total, volume)?,
        median: price_at_unit(walk, volume.div_ceil(2))?,
        five_percent: average(five_sum, five_taken)?,
        volume,
        orders,
    }))
}

/// The sum of price × units over the first `units` units in walk order, and how many units that was.
fn take_units(walk: &[&Order], units: u64) -> Result<(i128, u64), MarketError> {
    let mut left = units;
    let mut sum: i128 = 0;
    let mut taken: u64 = 0;
    for order in walk {
        if left == 0 {
            break;
        }
        let here = order.volume_remain.min(left);
        let value = i128::from(order.price.ten_thousandths())
            .checked_mul(i128::from(here))
            .ok_or(MarketError::Overflow)?;
        sum = sum.checked_add(value).ok_or(MarketError::Overflow)?;
        taken = taken.checked_add(here).ok_or(MarketError::Overflow)?;
        left = left.checked_sub(here).ok_or(MarketError::Overflow)?;
    }
    Ok((sum, taken))
}

/// The price of the unit at 1-based `position` in walk order. The caller keeps `position` within the volume.
fn price_at_unit(walk: &[&Order], position: u64) -> Result<Money, MarketError> {
    let mut seen: u64 = 0;
    for order in walk {
        seen = seen
            .checked_add(order.volume_remain)
            .ok_or(MarketError::Overflow)?;
        if seen >= position {
            return Ok(order.price);
        }
    }
    Err(MarketError::Overflow)
}

/// `sum / units` rounded half away from zero to whole ten-thousandths. Zero units gives `Overflow`.
fn average(sum: i128, units: u64) -> Result<Money, MarketError> {
    let den = i128::from(units);
    let magnitude = sum.unsigned_abs();
    let rounded = round_half_up(magnitude, den)?;
    let signed = if sum < 0 {
        rounded.checked_neg().ok_or(MarketError::Overflow)?
    } else {
        rounded
    };
    let count = i64::try_from(signed).ok().ok_or(MarketError::Overflow)?;
    Ok(Money::from_ten_thousandths(count))
}

fn round_half_up(magnitude: u128, den: i128) -> Result<i128, MarketError> {
    let den = u128::try_from(den).ok().ok_or(MarketError::Overflow)?;
    let numer = magnitude
        .checked_mul(2)
        .and_then(|x| x.checked_add(den))
        .ok_or(MarketError::Overflow)?;
    let denom = den.checked_mul(2).ok_or(MarketError::Overflow)?;
    let q = numer.checked_div(denom).ok_or(MarketError::Overflow)?;
    i128::try_from(q).ok().ok_or(MarketError::Overflow)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};

    use super::*;

    use crate::book::Range;

    const NOW: i64 = 1_800_000_000;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A fake ESI: answers from a queue and records every request the layer sends.
    #[derive(Clone, Default)]
    struct Fake {
        replies: Arc<Mutex<VecDeque<HttpResponse>>>,
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl Fake {
        fn new(replies: Vec<HttpResponse>) -> Self {
            Self {
                replies: Arc::new(Mutex::new(replies.into())),
                calls: Arc::default(),
            }
        }

        /// The URLs asked so far, in order.
        fn asked(&self) -> Vec<String> {
            locked(&self.calls)
                .iter()
                .map(|call| call.url.clone())
                .collect()
        }
    }

    impl Http for Fake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            locked(&self.replies)
                .pop_front()
                .ok_or_else(|| EsiError::Network("no answer in the test".to_owned()))
        }
    }

    fn page(status: u16, pages: Option<u32>, body: &str) -> HttpResponse {
        let mut headers = Vec::new();
        if let Some(pages) = pages {
            headers.push(("x-pages".to_owned(), pages.to_string()));
        }
        HttpResponse {
            status,
            headers,
            body: body.as_bytes().to_vec(),
        }
    }

    /// A 420 that names how long every request must wait.
    fn error_limited(reset: u64) -> HttpResponse {
        HttpResponse {
            status: 420,
            headers: vec![("x-esi-error-limit-reset".to_owned(), reset.to_string())],
            body: Vec::new(),
        }
    }

    fn json(id: u64, is_buy: bool, price: &str, units: u64) -> String {
        format!(
            r#"{{"order_id":{id},"type_id":44992,"location_id":60000001,"system_id":30000142,"is_buy_order":{is_buy},"price":{price},"volume_remain":{units},"range":"region"}}"#
        )
    }

    fn order(id: u64, is_buy: bool, price: &str, units: u64) -> Order {
        Order {
            order_id: id,
            type_id: PLEX,
            location_id: 60_000_001,
            system_id: 30_000_142,
            is_buy,
            price: money(price),
            volume_remain: units,
            range: Range::Region,
        }
    }

    fn money(text: &str) -> Money {
        Money::parse_decimal(text).expect("test price")
    }

    #[test]
    fn sell_side_summary() {
        let orders = [
            order(1, false, "5200000.00", 30),
            order(2, false, "5250000.00", 50),
            order(3, false, "5400000.00", 20),
        ];
        let got = summarise(&orders).expect("summary");
        let sell = &got[&Side::Sell];
        assert_eq!(sell.volume, 100);
        assert_eq!(sell.orders, 3);
        assert_eq!(sell.min, money("5200000.00"));
        assert_eq!(sell.max, money("5400000.00"));
        assert_eq!(sell.weighted_average, money("5265000.00"));
        assert_eq!(sell.median, money("5250000.00"));
        assert_eq!(sell.five_percent, money("5200000.00"));
        assert!(!got.contains_key(&Side::Buy));
    }

    #[test]
    fn five_percent_rounds_units_up_and_buy_side_walks_high_first() {
        let sell = summarise(&[
            order(1, false, "5200000.00", 3),
            order(2, false, "5250000.00", 70),
        ])
        .expect("summary");
        assert_eq!(sell[&Side::Sell].five_percent, money("5212500.00"));

        let buy = summarise(&[
            order(3, true, "5100000.00", 10),
            order(4, true, "5000000.00", 30),
        ])
        .expect("summary");
        let row = &buy[&Side::Buy];
        assert_eq!(row.volume, 40);
        assert_eq!(row.weighted_average, money("5025000.00"));
        assert_eq!(row.median, money("5000000.00"));
        assert_eq!(row.five_percent, money("5100000.00"));
    }

    #[test]
    fn rounding_is_half_away_from_zero() {
        let down = summarise(&[order(1, false, "1.0001", 1), order(2, false, "1.0000", 2)])
            .expect("summary");
        assert_eq!(down[&Side::Sell].weighted_average, money("1.0000"));

        let half = summarise(&[order(3, false, "1.0002", 1), order(4, false, "1.0001", 1)])
            .expect("summary");
        assert_eq!(half[&Side::Sell].weighted_average, money("1.0002"));
    }

    #[test]
    fn zero_unit_orders_are_ignored() {
        let got = summarise(&[order(1, false, "2.0000", 0)]).expect("summary");
        assert!(got.is_empty());
    }

    #[test]
    fn fetch_reads_every_page() {
        let fake = Fake::new(vec![
            page(
                200,
                Some(2),
                &format!("[{}]", json(1, false, "5200000.00", 30)),
            ),
            page(
                200,
                None,
                &format!("[{}]", json(2, false, "5250000.00", 70)),
            ),
        ]);
        let dir = tempfile::tempdir().expect("dir");
        let mut layer = Layer::open(dir.path(), &fake).expect("open");
        let got = fetch_plex(&mut layer, NOW).expect("fetch");
        assert_eq!(got[&Side::Sell].volume, 100);
        assert_eq!(got[&Side::Sell].orders, 2);
        assert_eq!(
            fake.asked(),
            vec![
                "https://esi.evetech.net/markets/19000001/orders/?type_id=44992&order_type=all&page=1",
                "https://esi.evetech.net/markets/19000001/orders/?type_id=44992&order_type=all&page=2",
            ]
        );
    }

    #[test]
    fn fetch_errors_give_no_summary() {
        let fail_page_2 = Fake::new(vec![page(200, Some(2), "[]"), page(503, None, "")]);
        let fail_dir = tempfile::tempdir().expect("dir");
        let mut fail_layer = Layer::open(fail_dir.path(), &fail_page_2).expect("open");
        assert_eq!(
            fetch_plex(&mut fail_layer, NOW),
            Err(MarketError::Http { status: 503 })
        );

        let limited = Fake::new(vec![error_limited(30)]);
        let limited_dir = tempfile::tempdir().expect("dir");
        let mut limited_layer = Layer::open(limited_dir.path(), &limited).expect("open");
        assert_eq!(
            fetch_plex(&mut limited_layer, NOW),
            Err(MarketError::RateLimited {
                retry_after_secs: 30
            })
        );

        let too_many = Fake::new(vec![page(200, Some(101), "[]")]);
        let many_dir = tempfile::tempdir().expect("dir");
        let mut many_layer = Layer::open(many_dir.path(), &too_many).expect("open");
        assert_eq!(
            fetch_plex(&mut many_layer, NOW),
            Err(MarketError::BadHeader {
                name: "x-pages",
                value: "101".to_owned(),
            })
        );
    }

    #[test]
    fn one_hundred_pages_is_accepted() {
        let replies = (1..=100)
            .map(|page_number| {
                let header = if page_number == 1 { Some(100) } else { None };
                page(200, header, "[]")
            })
            .collect();
        let fake = Fake::new(replies);
        let dir = tempfile::tempdir().expect("dir");
        let mut layer = Layer::open(dir.path(), &fake).expect("open");
        let got = fetch_plex(&mut layer, NOW).expect("fetch");
        assert!(got.is_empty());
        assert_eq!(fake.asked().len(), 100);
    }

    #[test]
    fn a_negative_average_rounds_away_from_zero() {
        assert_eq!(average(-3, 2), Ok(Money::from_ten_thousandths(-2)));
    }
}
