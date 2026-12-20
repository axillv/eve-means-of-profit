//! Restock quantities from sales rates, a stock target, and spending and cargo limits.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::cmp::Ordering;
use std::fmt;

use crate::industry::TypeId;
use crate::money::Money;
use crate::volume::Volume;

/// Which sales rate decides how many days of stock an item has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SalesRate {
    /// Units sold a day in the region.
    #[default]
    Region,
    /// Units sold a day by the player.
    Yours,
}

/// How long the listed units last at the chosen rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaysLeft {
    SoldOut,
    NoSalesYet,
    Days(u64),
}

/// What limited an item's final quantity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapReason {
    StockDays,
    PerItem,
    Budget,
    Cargo,
}

/// One stock item's listed count, sales rates, and per-unit values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestockItem {
    pub type_id: TypeId,
    pub listed: u64,
    pub region_sold_a_day: Option<u64>,
    pub your_sold_a_day: Option<u64>,
    pub unit_cost: Money,
    pub unit_profit: Money,
    pub unit_volume: Volume,
}

/// The stock target and limits applied to every item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestockSettings {
    pub rate: SalesRate,
    pub stock_days: u64,
    pub max_per_item: Money,
    pub budget: Option<Money>,
    pub cargo: Option<Volume>,
}

pub const DEFAULT_STOCK_DAYS: u64 = 7;
pub const DEFAULT_MAX_PER_ITEM: Money = Money::from_ten_thousandths(2_000_000_000_000);

impl Default for RestockSettings {
    fn default() -> Self {
        RestockSettings {
            rate: SalesRate::Region,
            stock_days: DEFAULT_STOCK_DAYS,
            max_per_item: DEFAULT_MAX_PER_ITEM,
            budget: None,
            cargo: None,
        }
    }
}

/// One item's days left and suggested buy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestockRow {
    pub type_id: TypeId,
    pub listed: u64,
    pub days_left: DaysLeft,
    pub to_buy: u64,
    pub cap: Option<CapReason>,
    pub volume: Volume,
    pub cost: Money,
    pub profit: Money,
}

/// The suggested rows in input order and their totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restock {
    pub rows: Vec<RestockRow>,
    pub items: u64,
    pub volume: Volume,
    pub cost: Money,
    pub profit: Money,
}

/// Why the restock could not be worked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestockError {
    OutOfRange,
}

impl fmt::Display for RestockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RestockError::OutOfRange => write!(f, "a restock value is outside the supported range"),
        }
    }
}

impl std::error::Error for RestockError {}

/// Precomputed values for one item before allocation.
#[derive(Clone, Copy)]
struct Prepared {
    rate: Option<u64>,
    days_left: DaysLeft,
    base: u64,
    cap: Option<CapReason>,
}

/// An item's input index, listed count, and precomputed values, sorted for allocation.
type Entry = (usize, u64, Prepared);

fn check_settings(settings: &RestockSettings) -> Result<(), RestockError> {
    if settings.max_per_item < Money::ZERO
        || settings.budget.is_some_and(|budget| budget < Money::ZERO)
        || settings
            .cargo
            .is_some_and(|cargo| cargo < Volume::default())
    {
        return Err(RestockError::OutOfRange);
    }
    Ok(())
}

fn check_item(item: &RestockItem) -> Result<(), RestockError> {
    if item.unit_volume < Volume::default() || item.unit_cost <= Money::ZERO {
        return Err(RestockError::OutOfRange);
    }
    Ok(())
}

/// The chosen rate, only when the source has a positive number of units a day.
fn chosen_rate(item: &RestockItem, rate: SalesRate) -> Option<u64> {
    let raw = match rate {
        SalesRate::Region => item.region_sold_a_day,
        SalesRate::Yours => item.your_sold_a_day,
    };
    raw.filter(|units| *units > 0)
}

/// Days the listed units last, rounded up.
fn days_left(listed: u64, rate: Option<u64>) -> Result<DaysLeft, RestockError> {
    if listed == 0 {
        return Ok(DaysLeft::SoldOut);
    }
    let Some(rate) = rate else {
        return Ok(DaysLeft::NoSalesYet);
    };
    let one_less = rate.checked_sub(1).ok_or(RestockError::OutOfRange)?;
    let days = listed
        .checked_add(one_less)
        .ok_or(RestockError::OutOfRange)?
        .checked_div(rate)
        .ok_or(RestockError::OutOfRange)?;
    Ok(DaysLeft::Days(days))
}

/// Whole units an amount of ten-thousandths buys at a positive unit amount.
fn units_in(total: i64, unit: i64) -> Result<u64, RestockError> {
    let count = total.checked_div(unit).ok_or(RestockError::OutOfRange)?;
    u64::try_from(count).map_err(|_error| RestockError::OutOfRange)
}

fn category(days: DaysLeft) -> u8 {
    match days {
        DaysLeft::SoldOut => 0,
        DaysLeft::Days(_) => 1,
        DaysLeft::NoSalesYet => 2,
    }
}

/// Sold out first, then soonest days left, then no sales; ties keep input order.
fn compare_order(left: &Entry, right: &Entry) -> Ordering {
    let a = &left.2;
    let b = &right.2;
    let a_category = category(a.days_left);
    let b_category = category(b.days_left);
    a_category.cmp(&b_category).then_with(|| {
        if a_category != 1 {
            return Ordering::Equal;
        }
        match (a.rate, b.rate) {
            (Some(a_rate), Some(b_rate)) => {
                // A u64 times a u64 always fits in u128, so this cannot saturate.
                let a_scaled = u128::from(left.1).saturating_mul(u128::from(b_rate));
                let b_scaled = u128::from(right.1).saturating_mul(u128::from(a_rate));
                a_scaled.cmp(&b_scaled)
            }
            _ => Ordering::Equal,
        }
    })
}

fn prepare(items: &[RestockItem], settings: &RestockSettings) -> Result<Vec<Entry>, RestockError> {
    let mut entries = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let rate = chosen_rate(item, settings.rate);
        let days = days_left(item.listed, rate)?;
        let wanted = match rate {
            Some(rate) => {
                let target = rate
                    .checked_mul(settings.stock_days)
                    .ok_or(RestockError::OutOfRange)?;
                if target > item.listed {
                    target
                        .checked_sub(item.listed)
                        .ok_or(RestockError::OutOfRange)?
                } else {
                    0
                }
            }
            None => 0,
        };
        let per_item_units = units_in(
            settings.max_per_item.ten_thousandths(),
            item.unit_cost.ten_thousandths(),
        )?;
        let base = wanted.min(per_item_units);
        let cap = if rate.is_some() && wanted == 0 {
            Some(CapReason::StockDays)
        } else if per_item_units < wanted {
            Some(CapReason::PerItem)
        } else {
            None
        };
        entries.push((
            index,
            item.listed,
            Prepared {
                rate,
                days_left: days,
                base,
                cap,
            },
        ));
    }
    entries.sort_by(compare_order);
    Ok(entries)
}

fn allocate(
    items: &[RestockItem],
    settings: &RestockSettings,
    entries: &[Entry],
) -> Result<Restock, RestockError> {
    let mut budget_left = settings.budget;
    let mut cargo_left = settings.cargo;
    let mut rows: Vec<Option<RestockRow>> = vec![None; items.len()];
    let mut total_items = 0_u64;
    let mut total_volume = Volume::default();
    let mut total_cost = Money::ZERO;
    let mut total_profit = Money::ZERO;

    for &(index, _listed, ref prepared) in entries {
        let item = items.get(index).ok_or(RestockError::OutOfRange)?;
        let budget_units = match budget_left {
            Some(left) => units_in(left.ten_thousandths(), item.unit_cost.ten_thousandths())?,
            None => u64::MAX,
        };
        let cargo_units = match cargo_left {
            Some(left) if item.unit_volume > Volume::default() => {
                units_in(left.ten_thousandths(), item.unit_volume.ten_thousandths())?
            }
            _ => u64::MAX,
        };
        let to_buy = prepared.base.min(budget_units).min(cargo_units);
        let cap = if to_buy < prepared.base {
            if budget_units <= cargo_units {
                Some(CapReason::Budget)
            } else {
                Some(CapReason::Cargo)
            }
        } else {
            prepared.cap
        };
        let volume = item
            .unit_volume
            .checked_mul_qty(to_buy)
            .ok_or(RestockError::OutOfRange)?;
        let cost = item
            .unit_cost
            .checked_mul_qty(to_buy)
            .ok_or(RestockError::OutOfRange)?;
        let profit = item
            .unit_profit
            .checked_mul_qty(to_buy)
            .ok_or(RestockError::OutOfRange)?;
        if let Some(left) = budget_left {
            budget_left = Some(left.checked_sub(cost).ok_or(RestockError::OutOfRange)?);
        }
        if let Some(left) = cargo_left {
            let remaining = left
                .ten_thousandths()
                .checked_sub(volume.ten_thousandths())
                .ok_or(RestockError::OutOfRange)?;
            cargo_left = Some(Volume::from_ten_thousandths(remaining));
        }
        if to_buy > 0 {
            total_items = total_items.checked_add(1).ok_or(RestockError::OutOfRange)?;
        }
        total_volume = total_volume
            .checked_add(volume)
            .ok_or(RestockError::OutOfRange)?;
        total_cost = total_cost
            .checked_add(cost)
            .ok_or(RestockError::OutOfRange)?;
        total_profit = total_profit
            .checked_add(profit)
            .ok_or(RestockError::OutOfRange)?;
        let slot = rows.get_mut(index).ok_or(RestockError::OutOfRange)?;
        *slot = Some(RestockRow {
            type_id: item.type_id,
            listed: item.listed,
            days_left: prepared.days_left,
            to_buy,
            cap,
            volume,
            cost,
            profit,
        });
    }

    let rows = rows
        .into_iter()
        .map(|row| row.ok_or(RestockError::OutOfRange))
        .collect::<Result<Vec<RestockRow>, RestockError>>()?;
    Ok(Restock {
        rows,
        items: total_items,
        volume: total_volume,
        cost: total_cost,
        profit: total_profit,
    })
}

/// Works out each item's days left and quantity to buy within the settings' limits.
pub fn restock(items: &[RestockItem], settings: &RestockSettings) -> Result<Restock, RestockError> {
    check_settings(settings)?;
    for item in items {
        check_item(item)?;
    }
    let entries = prepare(items, settings)?;
    allocate(items, settings, &entries)
}

#[cfg(test)]
mod tests {
    use super::{
        CapReason, DEFAULT_MAX_PER_ITEM, DEFAULT_STOCK_DAYS, DaysLeft, Restock, RestockError,
        RestockItem, RestockRow, RestockSettings, SalesRate, restock,
    };
    use crate::money::Money;
    use crate::volume::Volume;

    fn isk(amount: i64) -> Money {
        Money::from_ten_thousandths(amount.checked_mul(10_000).unwrap())
    }

    fn m3(whole: i64) -> Volume {
        Volume::from_ten_thousandths(whole.checked_mul(10_000).unwrap())
    }

    fn tt_money(count: i64) -> Money {
        Money::from_ten_thousandths(count)
    }

    fn tt_volume(count: i64) -> Volume {
        Volume::from_ten_thousandths(count)
    }

    fn item(
        type_id: u32,
        listed: u64,
        region: Option<u64>,
        yours: Option<u64>,
        unit_cost: Money,
        unit_profit: Money,
        unit_volume: Volume,
    ) -> RestockItem {
        RestockItem {
            type_id,
            listed,
            region_sold_a_day: region,
            your_sold_a_day: yours,
            unit_cost,
            unit_profit,
            unit_volume,
        }
    }

    #[test]
    fn default_settings_keep_a_week_of_stock() {
        let settings = RestockSettings::default();
        assert_eq!(settings.rate, SalesRate::Region);
        assert_eq!(settings.stock_days, DEFAULT_STOCK_DAYS);
        assert_eq!(settings.stock_days, 7);
        assert_eq!(settings.max_per_item, DEFAULT_MAX_PER_ITEM);
        assert_eq!(settings.budget, None);
        assert_eq!(settings.cargo, None);
        assert_eq!(SalesRate::default(), SalesRate::Region);
    }

    #[test]
    fn stock_days_and_per_item_bind() {
        let items = [
            item(1, 315, Some(45), None, isk(1_000), isk(100), m3(1)),
            item(
                2,
                45,
                Some(45),
                None,
                isk(10_000_000),
                isk(500_000),
                tt_volume(25_000),
            ),
        ];
        let result = restock(&items, &RestockSettings::default()).unwrap();
        let expected = vec![
            RestockRow {
                type_id: 1,
                listed: 315,
                days_left: DaysLeft::Days(7),
                to_buy: 0,
                cap: Some(CapReason::StockDays),
                volume: Volume::default(),
                cost: Money::ZERO,
                profit: Money::ZERO,
            },
            RestockRow {
                type_id: 2,
                listed: 45,
                days_left: DaysLeft::Days(1),
                to_buy: 20,
                cap: Some(CapReason::PerItem),
                volume: Volume::from_ten_thousandths(500_000),
                cost: isk(200_000_000),
                profit: isk(10_000_000),
            },
        ];
        assert_eq!(result.rows, expected);
    }

    #[test]
    fn smallest_cap_wins_and_budget_is_reported() {
        let items = [item(
            3,
            45,
            Some(45),
            None,
            isk(10_000_000),
            isk(500_000),
            tt_volume(25_000),
        )];
        let settings = RestockSettings {
            budget: Some(isk(25_000_000)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        let expected = vec![RestockRow {
            type_id: 3,
            listed: 45,
            days_left: DaysLeft::Days(1),
            to_buy: 2,
            cap: Some(CapReason::Budget),
            volume: m3(5),
            cost: isk(20_000_000),
            profit: isk(1_000_000),
        }];
        assert_eq!(result.rows, expected);
    }

    #[test]
    fn cargo_fills_sold_out_first_then_soonest_days_left() {
        let items = [
            item(4, 90, Some(45), None, isk(1_000), isk(250), m3(10)),
            item(5, 0, Some(10), None, isk(1_000), isk(250), m3(10)),
        ];
        let settings = RestockSettings {
            cargo: Some(m3(1_000)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        let expected = vec![
            RestockRow {
                type_id: 4,
                listed: 90,
                days_left: DaysLeft::Days(2),
                to_buy: 30,
                cap: Some(CapReason::Cargo),
                volume: m3(300),
                cost: isk(30_000),
                profit: isk(7_500),
            },
            RestockRow {
                type_id: 5,
                listed: 0,
                days_left: DaysLeft::SoldOut,
                to_buy: 70,
                cap: None,
                volume: m3(700),
                cost: isk(70_000),
                profit: isk(17_500),
            },
        ];
        assert_eq!(result.rows, expected);
        assert_eq!(result.items, 2);
        assert_eq!(result.volume, m3(1_000));
        assert_eq!(result.cost, isk(100_000));
        assert_eq!(result.profit, isk(25_000));
    }

    #[test]
    fn yours_rate_never_falls_back_and_sold_out_wins_over_no_sales() {
        let items = [
            item(6, 90, Some(45), None, isk(1_000), isk(250), m3(10)),
            item(7, 0, None, Some(10), isk(1_000), isk(250), m3(10)),
            item(8, 0, None, None, isk(1_000), isk(250), m3(10)),
        ];
        let settings = RestockSettings {
            rate: SalesRate::Yours,
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        let expected = vec![
            RestockRow {
                type_id: 6,
                listed: 90,
                days_left: DaysLeft::NoSalesYet,
                to_buy: 0,
                cap: None,
                volume: Volume::default(),
                cost: Money::ZERO,
                profit: Money::ZERO,
            },
            RestockRow {
                type_id: 7,
                listed: 0,
                days_left: DaysLeft::SoldOut,
                to_buy: 70,
                cap: None,
                volume: m3(700),
                cost: isk(70_000),
                profit: isk(17_500),
            },
            RestockRow {
                type_id: 8,
                listed: 0,
                days_left: DaysLeft::SoldOut,
                to_buy: 0,
                cap: None,
                volume: Volume::default(),
                cost: Money::ZERO,
                profit: Money::ZERO,
            },
        ];
        assert_eq!(result.rows, expected);

        let region_result = restock(&items, &RestockSettings::default()).unwrap();
        let region = RestockRow {
            type_id: 6,
            listed: 90,
            days_left: DaysLeft::Days(2),
            to_buy: 225,
            cap: None,
            volume: m3(2_250),
            cost: isk(225_000),
            profit: isk(56_250),
        };
        assert_eq!(region_result.rows.first(), Some(&region));
    }

    #[test]
    fn integer_maths_only_and_bad_inputs_are_errors() {
        let items = [item(
            9,
            0,
            Some(1),
            None,
            tt_money(1),
            tt_money(-1),
            tt_volume(1),
        )];
        let result = restock(&items, &RestockSettings::default()).unwrap();
        let expected = vec![RestockRow {
            type_id: 9,
            listed: 0,
            days_left: DaysLeft::SoldOut,
            to_buy: 7,
            cap: None,
            volume: tt_volume(7),
            cost: tt_money(7),
            profit: tt_money(-7),
        }];
        assert_eq!(result.rows, expected);

        let overflow = [item(
            9,
            0,
            Some(u64::MAX),
            None,
            tt_money(1),
            tt_money(-1),
            tt_volume(1),
        )];
        assert_eq!(
            restock(&overflow, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );

        let free = [item(
            9,
            0,
            Some(1),
            None,
            Money::ZERO,
            tt_money(-1),
            tt_volume(1),
        )];
        assert_eq!(
            restock(&free, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );
    }

    #[test]
    fn budget_wins_ties_and_later_limits_do_not_replace_a_provisional_cap() {
        let items = [item(10, 0, Some(10), None, isk(1_000), isk(250), m3(10))];
        let tie = RestockSettings {
            budget: Some(isk(30_000)),
            cargo: Some(m3(300)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &tie).unwrap();
        let row = RestockRow {
            type_id: 10,
            listed: 0,
            days_left: DaysLeft::SoldOut,
            to_buy: 30,
            cap: Some(CapReason::Budget),
            volume: m3(300),
            cost: isk(30_000),
            profit: isk(7_500),
        };
        assert_eq!(result.rows, vec![row]);

        let exact = RestockSettings {
            budget: Some(isk(70_000)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &exact).unwrap();
        assert_eq!(result.rows.first().map(|row| row.cap), Some(None));

        let enough = [item(12, 70, Some(10), None, isk(1_000), isk(250), m3(10))];
        let stock_days = RestockSettings {
            max_per_item: Money::ZERO,
            ..RestockSettings::default()
        };
        let result = restock(&enough, &stock_days).unwrap();
        assert_eq!(
            result.rows.first().map(|row| (row.to_buy, row.cap)),
            Some((0, Some(CapReason::StockDays)))
        );
    }

    #[test]
    fn zero_cargo_buys_nothing_for_items_that_take_space() {
        let items = [item(11, 0, Some(10), None, isk(1_000), isk(250), m3(10))];
        let settings = RestockSettings {
            cargo: Some(Volume::default()),
            ..RestockSettings::default()
        };
        let result: Restock = restock(&items, &settings).unwrap();
        assert_eq!(
            result
                .rows
                .first()
                .map(|row| (row.to_buy, row.cap, row.volume)),
            Some((0, Some(CapReason::Cargo), Volume::default()))
        );
        assert_eq!(result.items, 0);
    }
}
