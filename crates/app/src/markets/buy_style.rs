//! The buy style of an item and the two numbers a buy-order row draws: the bid to place and a
//! rate written with two decimals.

use mop_core::money::{Money, Rate};
use mop_core::price_step::one_step_over;

use super::books::Book;

/// How the source's cargo is bought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// Buy from the sell orders at the asking price, with no broker fee.
    #[default]
    SellOrders,
    /// Place a buy order one step over the best bid and wait.
    BuyOrder,
}

/// The bid to place: one price step over the best buy order at the source.
pub fn bid(book: &Book) -> Option<Money> {
    book.best_bid.and_then(one_step_over)
}

/// A rate as the chip and the menu write it: two decimals, `1.00` and `3.50`.
pub fn percent_two(rate: Rate) -> String {
    let ppm = u64::from(rate.ppm());
    let whole = ppm.checked_div(10_000).unwrap_or(0);
    let hundredths = ppm
        .checked_rem(10_000)
        .and_then(|rest| rest.checked_div(100))
        .unwrap_or(0);
    format!("{whole}.{hundredths:02}")
}

#[cfg(test)]
mod tests {
    use mop_core::money::{Money, Rate};
    use mop_core::price_step::one_step_over;
    use mop_core::volume::Volume;

    use super::percent_two;
    use crate::markets::books::Book;

    fn book(best_bid: Option<&str>, sold: Option<u64>) -> Book {
        Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
            sold_a_day: None,
            source_sold_a_day: sold,
            best_bid: best_bid.map(|price| Money::parse_isk(price).expect("a bid")),
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: None,
        }
    }

    #[test]
    fn the_bid_is_one_step_over_the_best_buy_order() {
        assert_eq!(
            super::bid(&book(Some("51,010.00"), None)),
            Some(Money::parse_isk("51,020.00").expect("the bid"))
        );
        assert_eq!(super::bid(&book(None, None)), None);
        assert_eq!(
            one_step_over(Money::parse_isk("51,010.00").expect("a price")),
            Some(Money::parse_isk("51,020.00").expect("the bid"))
        );
    }

    #[test]
    fn a_saved_percent_reads_with_two_decimals() {
        assert_eq!(percent_two(Rate::from_ppm(10_000)), "1.00");
        assert_eq!(percent_two(Rate::from_ppm(15_000)), "1.50");
        assert_eq!(percent_two(Rate::from_ppm(30_000)), "3.00");
        assert_eq!(percent_two(Rate::from_ppm(0)), "0.00");
    }
}
