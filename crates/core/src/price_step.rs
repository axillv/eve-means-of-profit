//! One price step under a listed price: the price to paste into the sell window.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use crate::money::Money;

/// One whole hundredth of an ISK, in the ten-thousandths money keeps.
const ONE_HUNDREDTH: i64 = 100;

/// The smallest whole hundredth price above `price` whose number has at most four significant
/// digits: the price one step over the best buy order.
///
/// The price is counted in whole hundredths for the step, and a number with more than four digits
/// is rounded up with every digit after the fourth set to zero: 51,010.00 becomes 51,020.00 and
/// 4.4001 becomes 4.41. `None` for a negative price or a step that does not fit.
pub fn one_step_over(price: Money) -> Option<Money> {
    if price < Money::ZERO {
        return None;
    }
    let ten_thousandths = price.ten_thousandths();
    let whole = ten_thousandths.checked_div(ONE_HUNDREDTH)?;
    let step = whole.checked_add(1)?;
    // Divide out every digit past the fourth, then put the places back: the truncated step is
    // rounded up when any of those places was non-zero.
    let mut kept = step;
    let mut places = 1_i64;
    while kept >= 10_000 {
        kept = kept.checked_div(10)?;
        places = places.checked_mul(10)?;
    }
    let truncated = kept.checked_mul(places)?;
    let hundredths = if truncated == step {
        truncated
    } else {
        truncated.checked_add(places)?
    };
    hundredths
        .checked_mul(ONE_HUNDREDTH)
        .map(Money::from_ten_thousandths)
}

/// The largest whole hundredth price below `price` whose number has at most four significant
/// digits, never below 0.01 ISK: the price one step under the best sell order.
///
/// The price is counted in whole hundredths for the step, and a number with more than four digits
/// has every digit after the fourth set to zero: 63,000.00 becomes 62,990.00 and 4.4001 becomes
/// 4.40. `None` when no whole hundredth at or above 0.01 ISK is left.
pub fn one_step_under(price: Money) -> Option<Money> {
    if price <= Money::ZERO {
        return None;
    }
    let ten_thousandths = price.ten_thousandths();
    let whole = ten_thousandths.checked_div(ONE_HUNDREDTH)?;
    let remainder = ten_thousandths.checked_rem(ONE_HUNDREDTH)?;
    // An exact hundredth steps to the one below; a price between two hundredths goes to the lower.
    let step = if remainder == 0 {
        whole.checked_sub(1)?
    } else {
        whole
    };
    if step < 1 {
        return None;
    }
    let mut kept = step;
    let mut places = 1_i64;
    while kept >= 10_000 {
        kept = kept.checked_div(10)?;
        places = places.checked_mul(10)?;
    }
    let hundredths = kept.checked_mul(places)?;
    hundredths
        .checked_mul(ONE_HUNDREDTH)
        .map(Money::from_ten_thousandths)
}

#[cfg(test)]
mod tests {
    use super::{one_step_over, one_step_under};
    use crate::money::Money;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a price")
    }

    #[test]
    fn one_step_under_keeps_four_significant_digits() {
        for (price, step) in [
            ("63,000.00", "62,990.00"),
            ("4.40", "4.39"),
            ("4.4001", "4.40"),
            ("100.00", "99.99"),
            ("999.99", "999.90"),
            ("10,000.00", "9,999.00"),
            ("63,004.56", "63,000.00"),
            ("1,000,000.00", "999,900.00"),
            ("0.02", "0.01"),
        ] {
            assert_eq!(one_step_under(isk(price)), Some(isk(step)), "{price}");
        }
        assert_eq!(one_step_under(isk("0.01")), None);
    }

    #[test]
    fn one_step_over_keeps_four_significant_digits() {
        for (price, step) in [
            ("51,010.00", "51,020.00"),
            ("3.90", "3.91"),
            ("4.40", "4.41"),
            ("9,999.00", "10,000.00"),
            ("999,900.00", "1,000,000.00"),
        ] {
            assert_eq!(one_step_over(isk(price)), Some(isk(step)), "{price}");
        }
        assert_eq!(one_step_over(Money::parse_isk("-0.01").unwrap()), None);
        assert_eq!(one_step_over(Money::ZERO), Some(isk("0.01")));
    }
}
