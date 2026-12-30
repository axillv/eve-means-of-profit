//! What a whole plan costs, what its products sell for, and what is left between the two.
//!
//! Integers only, checked arithmetic everywhere. An amount that is not known is left out of the sum
//! and named, so the caller can say what is missing.

#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::collections::BTreeMap;

use crate::industry::TypeId;
use crate::money::Money;

/// The parts of a plan's cost. Datacores and decryptors are bought, so they are in `to_buy`;
/// `invention` holds the invention jobs' fees alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CostParts {
    pub to_buy: Money,
    pub freight: Money,
    pub jobs: Money,
    pub invention: Money,
    /// The units taken from stock, at the price they would cost to buy.
    pub from_stock: Money,
    /// The units that jobs make over what the plan needs, at their market price. Taken off the
    /// cost, which can then be below zero.
    pub leftover: Money,
}

/// A plan's cost, what its products sell for, and the difference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlanTotals {
    pub cost: Money,
    pub sell: Money,
    pub profit: Money,
}

/// A sum that does not fit in money.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRange;

/// The value of some units, and the types with no price, which are left out of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Valued {
    pub value: Money,
    pub unpriced: Vec<TypeId>,
}

/// Adds up `units` at `prices`. A type with no units asks for no price.
pub fn value_of(
    units: impl IntoIterator<Item = (TypeId, u64)>,
    prices: &BTreeMap<TypeId, Money>,
) -> Result<Valued, OutOfRange> {
    let mut valued = Valued::default();
    for (type_id, units) in units {
        if units == 0 {
            continue;
        }
        let Some(price) = prices.get(&type_id) else {
            valued.unpriced.push(type_id);
            continue;
        };
        let line = price.checked_mul_qty(units).ok_or(OutOfRange)?;
        valued.value = valued.value.checked_add(line).ok_or(OutOfRange)?;
    }
    Ok(valued)
}

/// Adds up the parts of the cost, less the leftover, and takes that off what the products sell for.
pub fn plan_totals(parts: &CostParts, sell: Money) -> Result<PlanTotals, OutOfRange> {
    let cost = [
        parts.to_buy,
        parts.freight,
        parts.jobs,
        parts.invention,
        parts.from_stock,
    ]
    .into_iter()
    .try_fold(Money::ZERO, Money::checked_add)
    .and_then(|sum| sum.checked_sub(parts.leftover))
    .ok_or(OutOfRange)?;
    let profit = sell.checked_sub(cost).ok_or(OutOfRange)?;
    Ok(PlanTotals { cost, sell, profit })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUNINN: TypeId = 12_015;
    const MORPHITE: TypeId = 11_399;
    const RUPTURE: TypeId = 629;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).unwrap()
    }

    #[test]
    fn units_are_valued_exactly_and_an_unpriced_type_is_named() {
        let prices = BTreeMap::from([(MORPHITE, isk("41260.0001")), (MUNINN, isk("268400000.00"))]);
        let valued = value_of([(MORPHITE, 1_543), (RUPTURE, 9), (MUNINN, 9)], &prices).unwrap();
        // 1,543 x 41,260.0001 = 63,664,180.1543 and 9 x 268,400,000 = 2,415,600,000.
        assert_eq!(valued.value, isk("2479264180.1543"));
        assert_eq!(valued.unpriced, [RUPTURE]);
    }

    #[test]
    fn a_type_with_no_units_needs_no_price() {
        let valued = value_of([(RUPTURE, 0)], &BTreeMap::new()).unwrap();
        assert_eq!(valued, Valued::default());
    }

    #[test]
    fn the_cost_is_every_part_once_and_the_profit_is_what_is_left() {
        let parts = CostParts {
            to_buy: isk("1870000000.25"),
            freight: isk("81132900.00"),
            jobs: isk("58300000.10"),
            invention: isk("3200000.05"),
            from_stock: isk("63664180.00"),
            leftover: Money::ZERO,
        };
        let totals = plan_totals(&parts, isk("2593215900.00")).unwrap();
        assert_eq!(totals.cost, isk("2076297080.40"));
        assert_eq!(totals.profit, isk("516918819.60"));
        let loss = plan_totals(&parts, isk("2000000000.00")).unwrap();
        assert_eq!(loss.profit, isk("-76297080.40"));
    }

    #[test]
    fn a_sum_that_does_not_fit_is_an_error() {
        let most = Money::from_ten_thousandths(i64::MAX);
        let parts = CostParts {
            to_buy: most,
            jobs: Money::from_ten_thousandths(1),
            ..CostParts::default()
        };
        assert_eq!(plan_totals(&parts, Money::ZERO), Err(OutOfRange));
        let prices = BTreeMap::from([(MORPHITE, most)]);
        assert_eq!(value_of([(MORPHITE, 2)], &prices), Err(OutOfRange));
    }

    #[test]
    fn the_leftover_is_taken_off_the_cost_which_can_fall_below_zero() {
        let parts = CostParts {
            to_buy: isk("1000.00"),
            jobs: isk("148.00"),
            leftover: isk("4170000.00"),
            ..CostParts::default()
        };
        let totals = plan_totals(&parts, isk("2000.00")).unwrap();
        assert_eq!(totals.cost, isk("-4168852.00"));
        assert_eq!(totals.profit, isk("4170852.00"));
        let least = CostParts {
            leftover: Money::from_ten_thousandths(i64::MIN),
            ..CostParts::default()
        };
        assert_eq!(plan_totals(&least, Money::ZERO), Err(OutOfRange));
    }
}
