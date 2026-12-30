//! Restock quantities from sales rates, a stock target, and spending and cargo limits.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::cmp::Ordering;
use std::fmt;

use crate::decimal::div_round;
use crate::industry::TypeId;
use crate::money::{Money, Rate};
use crate::trade_route::Order;
use crate::volume::Volume;

/// Days in a week: weekly sales and the stock target meet here.
const DAYS_PER_WEEK: u64 = 7;
/// Tenths of a day in one whole day.
const TENTHS_PER_DAY: u64 = 10;
/// Parts per million in a whole.
const PPM_PER_WHOLE: i128 = 1_000_000;

/// Units sold over a number of days, kept apart so a rate is never rounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sold {
    pub units: u64,
    /// The days the units were sold in; never zero.
    pub days: u64,
}

impl Sold {
    /// Units sold over one week.
    pub const fn week(units: u64) -> Self {
        Sold {
            units,
            days: DAYS_PER_WEEK,
        }
    }

    /// Units sold a day in tenths, rounded half up.
    pub fn tenths_a_day(self) -> Option<i128> {
        div_round(
            i128::from(self.units).checked_mul(i128::from(TENTHS_PER_DAY))?,
            i128::from(self.days),
        )
    }

    /// Whether `listed` units last shorter, equally long or longer than `other_listed` at
    /// `other`'s rate, without rounding. `None` when the numbers are out of range.
    pub fn compare_lasting(self, listed: u64, other: Sold, other_listed: u64) -> Option<Ordering> {
        let lasting = |listed: u64, sold: Sold, by: u64| {
            u128::from(listed)
                .checked_mul(u128::from(sold.days))?
                .checked_mul(u128::from(by))
        };
        Some(lasting(listed, self, other.units)?.cmp(&lasting(other_listed, other, self.units)?))
    }
}

/// Which sales decide how many days of stock an item has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SalesRate {
    /// Units sold in the region over the period shown.
    #[default]
    Region,
    /// Units the player sold over the week.
    Yours,
}

/// How long the listed units last at the chosen rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaysLeft {
    SoldOut,
    NoSalesYet,
    /// Days left in tenths of a day, rounded half up.
    Days(u64),
}

/// What limited an item's final quantity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapReason {
    Listed,
    StockDays,
    Margin,
    PerItem,
    Budget,
    Cargo,
}

/// One stock item's listed count, sales rates, and per-unit values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestockItem {
    pub type_id: TypeId,
    pub listed: u64,
    /// The source station's sell orders when bought from sell orders, cheapest first; `None`
    /// when bought with a buy order and worked out at `unit_cost` as before.
    pub sell_orders: Option<Vec<Order>>,
    /// Units sold in the region over the period shown.
    pub region_sold: Option<Sold>,
    /// Units the player sold over the week.
    pub your_sold_a_week: Option<u64>,
    pub unit_cost: Money,
    pub unit_profit: Money,
    pub unit_volume: Volume,
    /// The most units, cheapest first, that earn the margin asked for; `None` when no margin
    /// limits the item.
    pub margin_units: Option<u64>,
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
struct Prepared {
    sold: Option<Sold>,
    days_left: DaysLeft,
    base: u64,
    cap: Option<CapReason>,
    sell: Option<SellPrepared>,
}

impl Prepared {
    fn days_left_tenths(&self) -> Option<u64> {
        match self.days_left {
            DaysLeft::Days(tenths) => Some(tenths),
            DaysLeft::SoldOut | DaysLeft::NoSalesYet => None,
        }
    }
}

/// A sell-order source's sorted orders and the limits they give.
struct SellPrepared {
    orders: Vec<Order>,
    wanted: u64,
    listed_units: u64,
    per_item_units: u64,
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
    if item.unit_volume < Volume::default() {
        return Err(RestockError::OutOfRange);
    }
    match &item.sell_orders {
        None => {
            if item.unit_cost <= Money::ZERO {
                return Err(RestockError::OutOfRange);
            }
        }
        Some(orders) if orders.is_empty() => {
            if item.unit_cost < Money::ZERO {
                return Err(RestockError::OutOfRange);
            }
        }
        Some(orders) => {
            if item.unit_cost < Money::ZERO {
                return Err(RestockError::OutOfRange);
            }
            if orders
                .iter()
                .any(|order| order.price <= Money::ZERO || order.units == 0)
            {
                return Err(RestockError::OutOfRange);
            }
        }
    }
    Ok(())
}

/// Copies the source orders and walks them cheapest first, keeping input order on a tie.
fn sorted_orders(orders: &[Order]) -> Vec<Order> {
    let mut sorted = orders.to_vec();
    sorted.sort_by_key(|order| order.price);
    sorted
}

/// All units listed across the orders.
fn listed_units(orders: &[Order]) -> Result<u64, RestockError> {
    orders.iter().try_fold(0_u64, |sum, order| {
        sum.checked_add(order.units).ok_or(RestockError::OutOfRange)
    })
}

/// Whole units the budget pays for, walking the orders cheapest first and taking the last in part.
fn max_units_within(orders: &[Order], budget: Money) -> Result<u64, RestockError> {
    let mut left = budget;
    let mut units = 0_u64;
    for order in orders {
        if left <= Money::ZERO {
            break;
        }
        let price = order.price.ten_thousandths();
        let affordable = left
            .ten_thousandths()
            .checked_div(price)
            .ok_or(RestockError::OutOfRange)?;
        let affordable = u64::try_from(affordable).map_err(|_error| RestockError::OutOfRange)?;
        let take = order.units.min(affordable);
        if take == 0 {
            continue;
        }
        let spent = order
            .price
            .checked_mul_qty(take)
            .ok_or(RestockError::OutOfRange)?;
        left = left.checked_sub(spent).ok_or(RestockError::OutOfRange)?;
        units = units.checked_add(take).ok_or(RestockError::OutOfRange)?;
    }
    Ok(units)
}

/// Whether `profit` is at least `margin` of the sale `price`, without rounding.
pub fn earns_margin(profit: Money, price: Money, margin: Rate) -> bool {
    // An i64 amount times at most u32::MAX fits an i128, so neither product is ever missing.
    let earned = i128::from(profit.ten_thousandths()).checked_mul(PPM_PER_WHOLE);
    let asked = i128::from(price.ten_thousandths()).checked_mul(i128::from(margin.ppm()));
    earned
        .zip(asked)
        .is_some_and(|(earned, asked)| earned >= asked)
}

/// The chosen source's units sold, only when it has a positive number.
pub fn chosen_sold(item: &RestockItem, rate: SalesRate) -> Option<Sold> {
    let raw = match rate {
        SalesRate::Region => item.region_sold,
        SalesRate::Yours => item.your_sold_a_week.map(Sold::week),
    };
    raw.filter(|sold| sold.units > 0)
}

/// Days the listed units last, in tenths of a day rounded half up.
fn days_left(listed: u64, sold: Option<Sold>) -> Result<DaysLeft, RestockError> {
    if listed == 0 {
        return Ok(DaysLeft::SoldOut);
    }
    let Some(sold) = sold else {
        return Ok(DaysLeft::NoSalesYet);
    };
    let numerator = listed
        .checked_mul(sold.days)
        .and_then(|value| value.checked_mul(TENTHS_PER_DAY))
        .ok_or(RestockError::OutOfRange)?;
    let tenths = div_round(i128::from(numerator), i128::from(sold.units))
        .and_then(|tenths| u64::try_from(tenths).ok())
        .ok_or(RestockError::OutOfRange)?;
    Ok(DaysLeft::Days(tenths))
}

/// `value` divided by `divisor`, rounded up; `divisor` must not be zero.
fn ceil_div(value: u64, divisor: u64) -> Result<u64, RestockError> {
    let quotient = value.checked_div(divisor).ok_or(RestockError::OutOfRange)?;
    let remainder = value.checked_rem(divisor).ok_or(RestockError::OutOfRange)?;
    if remainder == 0 {
        Ok(quotient)
    } else {
        quotient.checked_add(1).ok_or(RestockError::OutOfRange)
    }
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
        match (a.sold, b.sold) {
            (Some(a_sold), Some(b_sold)) => a_sold
                .compare_lasting(left.1, b_sold, right.1)
                .unwrap_or_else(|| a.days_left_tenths().cmp(&b.days_left_tenths())),
            _ => Ordering::Equal,
        }
    })
}

/// Units to bring so the market holds `stock_days` of sales: the sales of those days, rounded up,
/// less what is already listed.
pub fn wanted_units(sold: Sold, stock_days: u64, listed: u64) -> Result<u64, RestockError> {
    let sales = sold
        .units
        .checked_mul(stock_days)
        .ok_or(RestockError::OutOfRange)?;
    let target = ceil_div(sales, sold.days)?;
    if target > listed {
        target.checked_sub(listed).ok_or(RestockError::OutOfRange)
    } else {
        Ok(0)
    }
}

fn prepare(items: &[RestockItem], settings: &RestockSettings) -> Result<Vec<Entry>, RestockError> {
    let mut entries = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let sold = chosen_sold(item, settings.rate);
        let days = days_left(item.listed, sold)?;
        let wanted = match sold {
            Some(sold) => wanted_units(sold, settings.stock_days, item.listed)?,
            None => 0,
        };
        let (base, cap, sell) = match &item.sell_orders {
            Some(orders) => {
                let orders = sorted_orders(orders);
                let listed_units = listed_units(&orders)?;
                let per_item_units = max_units_within(&orders, settings.max_per_item)?;
                (
                    0,
                    None,
                    Some(SellPrepared {
                        orders,
                        wanted,
                        listed_units,
                        per_item_units,
                    }),
                )
            }
            None => {
                let per_item_units = units_in(
                    settings.max_per_item.ten_thousandths(),
                    item.unit_cost.ten_thousandths(),
                )?;
                let margin_units = item.margin_units.unwrap_or(u64::MAX);
                let base = wanted.min(margin_units).min(per_item_units);
                let cap = if sold.is_some() && wanted == 0 {
                    Some(CapReason::StockDays)
                } else if margin_units < wanted && margin_units <= per_item_units {
                    Some(CapReason::Margin)
                } else if per_item_units < wanted {
                    Some(CapReason::PerItem)
                } else {
                    None
                };
                (base, cap, None)
            }
        };
        entries.push((
            index,
            item.listed,
            Prepared {
                sold,
                days_left: days,
                base,
                cap,
                sell,
            },
        ));
    }
    entries.sort_by(compare_order);
    Ok(entries)
}

/// What the chosen limits allow for one sell-order item, its cap reason, cost and profit.
struct SellTake {
    to_buy: u64,
    cap: Option<CapReason>,
    cost: Money,
    profit: Money,
}

/// Walks the source orders cheapest first, taking `to_buy` units and summing their cost.
fn sell_take(
    item: &RestockItem,
    prepared: &Prepared,
    sell: &SellPrepared,
    budget_left: Option<Money>,
    cargo_left: Option<Volume>,
) -> Result<SellTake, RestockError> {
    let budget_units = match budget_left {
        Some(left) => max_units_within(&sell.orders, left)?,
        None => u64::MAX,
    };
    let cargo_units = match cargo_left {
        Some(left) if item.unit_volume > Volume::default() => {
            units_in(left.ten_thousandths(), item.unit_volume.ten_thousandths())?
        }
        _ => u64::MAX,
    };
    let margin_units = item.margin_units.unwrap_or(u64::MAX);
    let to_buy = sell
        .wanted
        .min(sell.listed_units)
        .min(margin_units)
        .min(sell.per_item_units)
        .min(budget_units)
        .min(cargo_units);
    let cap = if sell.listed_units == 0 {
        Some(CapReason::Listed)
    } else if prepared.sold.is_some() && sell.wanted == 0 {
        Some(CapReason::StockDays)
    } else if to_buy < sell.wanted {
        // The smallest limit is the one that gave the units bought; ties go in the listed order.
        [
            (sell.listed_units, CapReason::Listed),
            (margin_units, CapReason::Margin),
            (sell.per_item_units, CapReason::PerItem),
            (budget_units, CapReason::Budget),
            (cargo_units, CapReason::Cargo),
        ]
        .into_iter()
        .find_map(|(units, reason)| (units == to_buy).then_some(reason))
    } else {
        None
    };
    let mut remaining = to_buy;
    let mut cost = Money::ZERO;
    let mut profit = Money::ZERO;
    for order in &sell.orders {
        if remaining == 0 {
            break;
        }
        let take = remaining.min(order.units);
        if take == 0 {
            continue;
        }
        let spend = order
            .price
            .checked_mul_qty(take)
            .ok_or(RestockError::OutOfRange)?;
        cost = cost.checked_add(spend).ok_or(RestockError::OutOfRange)?;
        let above = order
            .price
            .checked_sub(item.unit_cost)
            .ok_or(RestockError::OutOfRange)?;
        let unit_profit = item
            .unit_profit
            .checked_sub(above)
            .ok_or(RestockError::OutOfRange)?;
        let slice_profit = unit_profit
            .checked_mul_qty(take)
            .ok_or(RestockError::OutOfRange)?;
        profit = profit
            .checked_add(slice_profit)
            .ok_or(RestockError::OutOfRange)?;
        remaining = remaining
            .checked_sub(take)
            .ok_or(RestockError::OutOfRange)?;
    }
    if remaining > 0 {
        return Err(RestockError::OutOfRange);
    }
    Ok(SellTake {
        to_buy,
        cap,
        cost,
        profit,
    })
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

    for (index, _listed, prepared) in entries {
        let index = *index;
        let item = items.get(index).ok_or(RestockError::OutOfRange)?;
        let (to_buy, cap, cost, profit) = match &prepared.sell {
            Some(sell) => {
                let take = sell_take(item, prepared, sell, budget_left, cargo_left)?;
                (take.to_buy, take.cap, take.cost, take.profit)
            }
            None => {
                let budget_units = match budget_left {
                    Some(left) => {
                        units_in(left.ten_thousandths(), item.unit_cost.ten_thousandths())?
                    }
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
                let cost = item
                    .unit_cost
                    .checked_mul_qty(to_buy)
                    .ok_or(RestockError::OutOfRange)?;
                let profit = item
                    .unit_profit
                    .checked_mul_qty(to_buy)
                    .ok_or(RestockError::OutOfRange)?;
                (to_buy, cap, cost, profit)
            }
        };
        let volume = item
            .unit_volume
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
        RestockItem, RestockRow, RestockSettings, SalesRate, Sold, earns_margin, restock,
    };
    use crate::money::{Money, Rate};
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
        region_week: Option<u64>,
        your_week: Option<u64>,
        unit_cost: Money,
        unit_profit: Money,
        unit_volume: Volume,
    ) -> RestockItem {
        RestockItem {
            type_id,
            listed,
            sell_orders: None,
            region_sold: region_week.map(Sold::week),
            your_sold_a_week: your_week,
            unit_cost,
            unit_profit,
            unit_volume,
            margin_units: None,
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
            item(1, 315, Some(315), None, isk(1_000), isk(100), m3(1)),
            item(
                2,
                45,
                Some(315),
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
                days_left: DaysLeft::Days(70),
                to_buy: 0,
                cap: Some(CapReason::StockDays),
                volume: Volume::default(),
                cost: Money::ZERO,
                profit: Money::ZERO,
            },
            RestockRow {
                type_id: 2,
                listed: 45,
                days_left: DaysLeft::Days(10),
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
            Some(315),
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
            days_left: DaysLeft::Days(10),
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
            item(4, 90, Some(315), None, isk(1_000), isk(250), m3(10)),
            item(5, 0, Some(70), None, isk(1_000), isk(250), m3(10)),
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
                days_left: DaysLeft::Days(20),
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
            item(6, 90, Some(315), None, isk(1_000), isk(250), m3(10)),
            item(7, 0, None, Some(70), isk(1_000), isk(250), m3(10)),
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
            days_left: DaysLeft::Days(20),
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
            Some(7),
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
        let items = [item(10, 0, Some(70), None, isk(1_000), isk(250), m3(10))];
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

        let enough = [item(12, 70, Some(70), None, isk(1_000), isk(250), m3(10))];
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
        let items = [item(11, 0, Some(70), None, isk(1_000), isk(250), m3(10))];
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

    #[test]
    fn slow_sellers_use_exact_weeks_for_days_left_and_target() {
        let slow = [item(20, 3, Some(6), None, isk(1_000), isk(100), m3(1))];
        let result = restock(&slow, &RestockSettings::default()).unwrap();
        assert_eq!(
            (
                result.rows[0].days_left,
                result.rows[0].to_buy,
                result.rows[0].cap
            ),
            (DaysLeft::Days(35), 3, None)
        );

        let fast = [item(21, 22, Some(315), None, isk(1_000), isk(100), m3(1))];
        let result = restock(&fast, &RestockSettings::default()).unwrap();
        assert_eq!(
            (
                result.rows[0].days_left,
                result.rows[0].to_buy,
                result.rows[0].cap
            ),
            (DaysLeft::Days(5), 293, None)
        );
    }

    #[test]
    fn sold_out_and_small_weekly_targets_keep_their_meaning() {
        let sold_out = [item(22, 0, Some(315), None, isk(1_000), isk(100), m3(1))];
        let result = restock(&sold_out, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].days_left, DaysLeft::SoldOut);
        assert_eq!(result.rows[0].to_buy, 315);

        let settings = RestockSettings {
            stock_days: 1,
            ..RestockSettings::default()
        };
        let one_a_week = [item(23, 0, Some(1), None, isk(1_000), isk(100), m3(1))];
        let result = restock(&one_a_week, &settings).unwrap();
        assert_eq!(result.rows[0].days_left, DaysLeft::SoldOut);
        assert_eq!(result.rows[0].to_buy, 1);
        assert_eq!(result.rows[0].cap, None);

        let no_sales = [item(24, 5, None, None, isk(1_000), isk(100), m3(1))];
        let result = restock(&no_sales, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].days_left, DaysLeft::NoSalesYet);
        assert_eq!(result.rows[0].to_buy, 0);
    }

    #[test]
    fn days_left_round_half_up_to_tenths_and_overflow_is_an_error() {
        let half = [item(25, 1, Some(4), None, isk(1_000), isk(100), m3(1))];
        let result = restock(&half, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].days_left, DaysLeft::Days(18));

        let overflowing_days = [item(
            26,
            u64::MAX,
            Some(1),
            None,
            tt_money(1),
            tt_money(1),
            tt_volume(1),
        )];
        assert_eq!(
            restock(&overflowing_days, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );

        let overflowing_target = [item(
            27,
            0,
            Some(2),
            None,
            tt_money(1),
            tt_money(1),
            tt_volume(1),
        )];
        let settings = RestockSettings {
            stock_days: u64::MAX,
            ..RestockSettings::default()
        };
        assert_eq!(
            restock(&overflowing_target, &settings),
            Err(RestockError::OutOfRange)
        );
    }

    fn sell_item(
        type_id: u32,
        listed: u64,
        week: Option<u64>,
        orders: Vec<crate::trade_route::Order>,
        unit_cost: Money,
        unit_profit: Money,
        unit_volume: Volume,
    ) -> RestockItem {
        RestockItem {
            type_id,
            listed,
            sell_orders: Some(orders),
            region_sold: week.map(Sold::week),
            your_sold_a_week: None,
            unit_cost,
            unit_profit,
            unit_volume,
            margin_units: None,
        }
    }

    fn order(price: Money, units: u64) -> crate::trade_route::Order {
        crate::trade_route::Order { price, units }
    }

    fn two_orders() -> Vec<crate::trade_route::Order> {
        vec![order(isk(800_000), 60), order(isk(762_300), 100)]
    }

    #[test]
    fn sell_orders_walk_cheapest_first_up_to_the_units_listed() {
        let items = [sell_item(
            30,
            0,
            Some(240),
            two_orders(),
            isk(762_300),
            isk(50_000),
            m3(1),
        )];
        let result = restock(&items, &RestockSettings::default()).unwrap();
        let row = &result.rows[0];
        assert_eq!(row.to_buy, 160);
        assert_eq!(row.cost, isk(124_230_000));
        assert_eq!(row.cap, Some(CapReason::Listed));
        // 100 units at 762,300 make 50,000 each; 60 at 800,000 make 12,300 less a unit.
        assert_eq!(row.profit, isk(5_738_000));
        assert_eq!(row.volume, m3(160));
        assert_eq!(result.cost, isk(124_230_000));
    }

    #[test]
    fn sell_orders_take_the_last_order_in_part_for_per_item_budget_and_cargo() {
        let items = [sell_item(
            31,
            0,
            Some(240),
            two_orders(),
            isk(762_300),
            isk(50_000),
            m3(1),
        )];
        let per_item = RestockSettings {
            max_per_item: isk(100_000_000),
            ..RestockSettings::default()
        };
        let result = restock(&items, &per_item).unwrap();
        assert_eq!(result.rows[0].to_buy, 129);
        assert_eq!(result.rows[0].cost, isk(99_430_000));
        assert_eq!(result.rows[0].cap, Some(CapReason::PerItem));

        let budget = RestockSettings {
            budget: Some(isk(100_000_000)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &budget).unwrap();
        assert_eq!(result.rows[0].to_buy, 129);
        assert_eq!(result.rows[0].cost, isk(99_430_000));
        assert_eq!(result.rows[0].cap, Some(CapReason::Budget));

        let cargo = RestockSettings {
            cargo: Some(m3(129)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &cargo).unwrap();
        assert_eq!(result.rows[0].to_buy, 129);
        assert_eq!(result.rows[0].cost, isk(99_430_000));
        assert_eq!(result.rows[0].cap, Some(CapReason::Cargo));
    }

    #[test]
    fn sell_orders_buy_the_whole_cheapest_order_without_a_cap_when_wanted_is_met() {
        let items = [sell_item(
            32,
            0,
            Some(80),
            two_orders(),
            isk(762_300),
            isk(50_000),
            m3(1),
        )];
        let result = restock(&items, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].to_buy, 80);
        assert_eq!(result.rows[0].cost, isk(60_984_000));
        assert_eq!(result.rows[0].cap, None);
        assert_eq!(result.rows[0].profit, isk(4_000_000));
    }

    #[test]
    fn nothing_listed_at_the_source_stays_capped_by_listed() {
        let items = [sell_item(
            33,
            0,
            Some(240),
            Vec::new(),
            Money::ZERO,
            Money::ZERO,
            m3(1),
        )];
        let result = restock(&items, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].to_buy, 0);
        assert_eq!(result.rows[0].cost, Money::ZERO);
        assert_eq!(result.rows[0].profit, Money::ZERO);
        assert_eq!(result.rows[0].volume, Volume::default());
        assert_eq!(result.rows[0].cap, Some(CapReason::Listed));
        assert_eq!(result.items, 0);
        assert_eq!(result.cost, Money::ZERO);
    }

    #[test]
    fn listed_wins_a_tie_and_smaller_limits_win_over_it() {
        let tied_limits = [sell_item(
            34,
            0,
            Some(240),
            two_orders(),
            isk(762_300),
            isk(50_000),
            m3(1),
        )];
        // 160 units listed, 100M per item and budget both buy 129: per item comes before budget.
        let settings = RestockSettings {
            max_per_item: isk(100_000_000),
            budget: Some(isk(100_000_000)),
            ..RestockSettings::default()
        };
        let result = restock(&tied_limits, &settings).unwrap();
        assert_eq!(result.rows[0].to_buy, 129);
        assert_eq!(result.rows[0].cap, Some(CapReason::PerItem));

        // Enough budget and per-item to take every listed unit: listed wins the 160-unit tie.
        let settings = RestockSettings {
            budget: Some(isk(200_000_000)),
            ..RestockSettings::default()
        };
        let result = restock(&tied_limits, &settings).unwrap();
        assert_eq!(result.rows[0].to_buy, 160);
        assert_eq!(result.rows[0].cap, Some(CapReason::Listed));
    }

    #[test]
    fn sell_orders_keep_the_input_allocation_order_between_items() {
        let items = [
            sell_item(
                35,
                0,
                Some(70),
                two_orders(),
                isk(762_300),
                isk(50_000),
                m3(1),
            ),
            sell_item(
                36,
                0,
                Some(70),
                two_orders(),
                isk(762_300),
                isk(50_000),
                m3(1),
            ),
        ];
        let settings = RestockSettings {
            budget: Some(isk(80_000_000)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        assert_eq!(
            (
                result.rows[0].to_buy,
                result.rows[0].cost,
                result.rows[0].cap
            ),
            (70, isk(53_361_000), None)
        );
        assert_eq!(
            (
                result.rows[1].to_buy,
                result.rows[1].cost,
                result.rows[1].cap
            ),
            (34, isk(25_918_200), Some(CapReason::Budget))
        );
    }

    #[test]
    fn overflowing_sell_order_lists_or_profits_are_errors() {
        let too_many_listed = [sell_item(
            37,
            0,
            Some(1),
            vec![order(isk(1), u64::MAX), order(isk(1), 1)],
            isk(1),
            isk(1),
            m3(1),
        )];
        assert_eq!(
            restock(&too_many_listed, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );

        let profit_overflow = [sell_item(
            38,
            0,
            Some(2),
            vec![order(isk(1), 2)],
            isk(1),
            Money::from_ten_thousandths(i64::MAX),
            m3(1),
        )];
        assert_eq!(
            restock(&profit_overflow, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );
    }

    #[test]
    fn a_month_of_sales_is_not_rounded_to_a_week() {
        use super::wanted_units;
        // 1,564 in 30 days is 52.1 a day: seven days are 364.9, so 365.
        let month = Sold {
            units: 1_564,
            days: 30,
        };
        assert_eq!(month.tenths_a_day(), Some(521));
        assert_eq!(wanted_units(month, 7, 160), Ok(205));
        // One unit in 30 days still counts as a sale.
        let slow = Sold { units: 1, days: 30 };
        assert_eq!(wanted_units(slow, 7, 0), Ok(1));
        assert_eq!(slow.tenths_a_day(), Some(0));
        let mut one = item(1, 160, None, None, isk(1), isk(1), m3(1));
        one.region_sold = Some(month);
        let settings = RestockSettings {
            max_per_item: isk(1_000_000),
            ..RestockSettings::default()
        };
        let made = restock(&[one], &settings).expect("a restock");
        assert_eq!(made.rows[0].days_left, DaysLeft::Days(31));
        assert_eq!(made.rows[0].to_buy, 205);
    }

    #[test]
    fn lasting_is_compared_across_different_periods() {
        use std::cmp::Ordering;
        let week = Sold::week(70);
        let month = Sold {
            units: 300,
            days: 30,
        };
        assert_eq!(week.compare_lasting(50, month, 50), Some(Ordering::Equal));
        assert_eq!(week.compare_lasting(50, month, 51), Some(Ordering::Less));
        let huge = Sold {
            units: u64::MAX,
            days: 30,
        };
        assert_eq!(huge.compare_lasting(u64::MAX, huge, 1), None);
    }

    #[test]
    fn restock_error_displays_its_message() {
        assert_eq!(
            RestockError::OutOfRange.to_string(),
            "a restock value is outside the supported range"
        );
    }

    #[test]
    fn days_left_tenths_keeps_days_and_drops_other_states() {
        let prepared = |days_left| super::Prepared {
            sold: None,
            days_left,
            base: 0,
            cap: None,
            sell: None,
        };
        assert_eq!(prepared(DaysLeft::Days(18)).days_left_tenths(), Some(18));
        assert_eq!(prepared(DaysLeft::SoldOut).days_left_tenths(), None);
        assert_eq!(prepared(DaysLeft::NoSalesYet).days_left_tenths(), None);
    }

    #[test]
    fn ordering_categories_rank_sold_out_then_days_then_no_sales() {
        use super::category;
        assert_eq!(category(DaysLeft::SoldOut), 0);
        assert_eq!(category(DaysLeft::Days(1)), 1);
        assert_eq!(category(DaysLeft::NoSalesYet), 2);
    }

    #[test]
    fn settings_validation_rejects_negative_values_and_allows_zero_budget() {
        let items = [sell_item(
            40,
            0,
            Some(70),
            vec![order(isk(1_000), 100)],
            isk(1_000),
            isk(500),
            m3(1),
        )];
        let negative_max = RestockSettings {
            max_per_item: tt_money(-1),
            ..RestockSettings::default()
        };
        assert_eq!(
            restock(&items, &negative_max),
            Err(RestockError::OutOfRange)
        );

        let negative_budget = RestockSettings {
            budget: Some(tt_money(-1)),
            ..RestockSettings::default()
        };
        assert_eq!(
            restock(&items, &negative_budget),
            Err(RestockError::OutOfRange)
        );

        let negative_cargo = RestockSettings {
            cargo: Some(tt_volume(-1)),
            ..RestockSettings::default()
        };
        assert_eq!(
            restock(&items, &negative_cargo),
            Err(RestockError::OutOfRange)
        );

        let zero_budget = RestockSettings {
            budget: Some(Money::ZERO),
            ..RestockSettings::default()
        };
        let result = restock(&items, &zero_budget).unwrap();
        assert_eq!(result.rows[0].to_buy, 0);
        assert_eq!(result.rows[0].cap, Some(CapReason::Budget));
    }

    #[test]
    fn item_validation_rejects_negative_volume_and_allows_zero_volume() {
        let negative = [item(
            41,
            0,
            Some(70),
            None,
            isk(1_000),
            isk(100),
            tt_volume(-1),
        )];
        assert_eq!(
            restock(&negative, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );

        let zero = [item(
            42,
            0,
            Some(70),
            None,
            isk(1_000),
            isk(100),
            Volume::default(),
        )];
        let result = restock(&zero, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].to_buy, 70);
        assert_eq!(result.rows[0].volume, Volume::default());
    }

    #[test]
    fn empty_sell_orders_check_unit_cost_sign() {
        let positive = [sell_item(
            43,
            0,
            Some(70),
            Vec::new(),
            isk(1_000),
            isk(500),
            m3(1),
        )];
        let result = restock(&positive, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].to_buy, 0);
        assert_eq!(result.rows[0].cap, Some(CapReason::Listed));

        let zero = [sell_item(
            44,
            0,
            Some(70),
            Vec::new(),
            Money::ZERO,
            isk(500),
            m3(1),
        )];
        let result = restock(&zero, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].cap, Some(CapReason::Listed));

        let negative = [sell_item(
            45,
            0,
            Some(70),
            Vec::new(),
            tt_money(-1),
            isk(500),
            m3(1),
        )];
        assert_eq!(
            restock(&negative, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );
    }

    #[test]
    fn sell_orders_check_unit_cost_sign_and_reject_bad_orders() {
        let zero_cost = [sell_item(
            46,
            0,
            Some(70),
            vec![order(isk(1_000), 100)],
            Money::ZERO,
            isk(100_000),
            m3(1),
        )];
        let result = restock(&zero_cost, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].to_buy, 70);
        assert_eq!(result.rows[0].cap, None);

        let negative_cost = [sell_item(
            47,
            0,
            Some(70),
            vec![order(isk(1_000), 100)],
            tt_money(-1),
            isk(100_000),
            m3(1),
        )];
        assert_eq!(
            restock(&negative_cost, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );

        let zero_units = [sell_item(
            48,
            0,
            Some(70),
            vec![order(isk(1_000), 0)],
            isk(1_000),
            isk(100),
            m3(1),
        )];
        assert_eq!(
            restock(&zero_units, &RestockSettings::default()),
            Err(RestockError::OutOfRange)
        );
    }

    #[test]
    fn allocation_orders_soonest_days_first() {
        let items = [
            item(50, 50, Some(70), None, isk(1_000), isk(100), m3(10)),
            item(51, 10, Some(70), None, isk(1_000), isk(100), m3(10)),
        ];
        let settings = RestockSettings {
            cargo: Some(m3(300)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        assert_eq!((result.rows[0].to_buy, result.rows[1].to_buy), (0, 30));
        assert_eq!(result.rows[0].cap, Some(CapReason::Cargo));
        assert_eq!(result.rows[1].cap, Some(CapReason::Cargo));
    }

    #[test]
    fn zero_weekly_sales_are_no_sales_not_an_error() {
        let items = [item(52, 100, Some(0), None, isk(1_000), isk(100), m3(1))];
        let result = restock(&items, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].days_left, DaysLeft::NoSalesYet);
        assert_eq!(result.rows[0].to_buy, 0);
    }

    #[test]
    fn per_item_equal_to_wanted_has_no_cap() {
        let items = [item(53, 0, Some(70), None, isk(1_000), isk(100), m3(1))];
        let settings = RestockSettings {
            max_per_item: isk(70_000),
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        assert_eq!(result.rows[0].to_buy, 70);
        assert_eq!(result.rows[0].cap, None);
    }

    #[test]
    fn zero_volume_sell_item_ignores_cargo_limit() {
        let items = [sell_item(
            54,
            0,
            Some(70),
            vec![order(isk(1_000), 100)],
            isk(1_000),
            isk(500),
            Volume::default(),
        )];
        let settings = RestockSettings {
            cargo: Some(m3(100)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        assert_eq!(result.rows[0].to_buy, 70);
        assert_eq!(result.rows[0].cap, None);
        assert_eq!(result.rows[0].volume, Volume::default());
    }

    #[test]
    fn zero_volume_item_ignores_cargo_limit() {
        let items = [item(
            55,
            0,
            Some(70),
            None,
            isk(1_000),
            isk(100),
            Volume::default(),
        )];
        let settings = RestockSettings {
            cargo: Some(m3(100)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        assert_eq!(result.rows[0].to_buy, 70);
        assert_eq!(result.rows[0].cap, None);
        assert_eq!(result.volume, Volume::default());
    }

    #[test]
    fn sell_orders_cap_none_when_wanted_equals_listed_units() {
        let items = [sell_item(
            56,
            0,
            Some(160),
            two_orders(),
            isk(762_300),
            isk(50_000),
            m3(1),
        )];
        let result = restock(&items, &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].to_buy, 160);
        assert_eq!(result.rows[0].cap, None);
    }

    #[test]
    fn a_margin_is_met_exactly_and_missed_by_one_ten_thousandth() {
        let none_asked = Rate::from_ppm(0);
        assert!(earns_margin(Money::ZERO, isk(100), none_asked));
        assert!(!earns_margin(tt_money(-1), isk(100), none_asked));
        // 5% of 100 ISK is 5 ISK.
        let five = Rate::from_ppm(50_000);
        assert!(earns_margin(isk(5), isk(100), five));
        assert!(!earns_margin(tt_money(49_999), isk(100), five));
        // 5% of 0.0003 ISK is 0.000015 ISK, so 0 does not reach it and 0.0001 does.
        assert!(!earns_margin(Money::ZERO, tt_money(3), five));
        assert!(earns_margin(tt_money(1), tt_money(3), five));
        let huge = Money::from_ten_thousandths(i64::MAX);
        assert!(earns_margin(huge, huge, Rate::from_ppm(1_000_000)));
        assert!(!earns_margin(huge, huge, Rate::from_ppm(u32::MAX)));
    }

    /// 100 units at 762,300 and 60 at 800,000, wanting 150, with `margin_units` of them earning
    /// enough.
    fn margin_item(type_id: u32, margin_units: Option<u64>) -> RestockItem {
        RestockItem {
            margin_units,
            ..sell_item(
                type_id,
                0,
                Some(150),
                two_orders(),
                isk(762_300),
                isk(50_000),
                m3(1),
            )
        }
    }

    #[test]
    fn a_margin_buys_only_the_passing_units_cheapest_first() {
        // 120 pass: 100 at 762,300 earn 50,000 each, 20 at 800,000 earn 12,300 each.
        let result = restock(&[margin_item(60, Some(120))], &RestockSettings::default()).unwrap();
        let row = &result.rows[0];
        assert_eq!((row.to_buy, row.cap), (120, Some(CapReason::Margin)));
        assert_eq!(row.cost, isk(92_230_000));
        assert_eq!(row.profit, isk(5_246_000));
        assert_eq!(row.volume, m3(120));
        assert_eq!(result.items, 1);
        assert_eq!(result.cost, isk(92_230_000));
        assert_eq!(result.profit, isk(5_246_000));

        // Enough units pass for all that is wanted, so nothing limits the row.
        let result = restock(&[margin_item(60, Some(160))], &RestockSettings::default()).unwrap();
        assert_eq!((result.rows[0].to_buy, result.rows[0].cap), (150, None));
    }

    #[test]
    fn an_item_failing_the_margin_buys_nothing_and_leaves_the_budget_and_cargo() {
        let items = [margin_item(61, Some(0)), margin_item(62, None)];
        let settings = RestockSettings {
            budget: Some(isk(76_230_000)),
            cargo: Some(m3(100)),
            ..RestockSettings::default()
        };
        let result = restock(&items, &settings).unwrap();
        let first = &result.rows[0];
        assert_eq!((first.to_buy, first.cap), (0, Some(CapReason::Margin)));
        assert_eq!((first.cost, first.profit), (Money::ZERO, Money::ZERO));
        assert_eq!(first.volume, Volume::default());
        assert_eq!(result.rows[1].to_buy, 100);
        assert_eq!(result.items, 1);
        assert_eq!(result.cost, isk(76_230_000));
    }

    #[test]
    fn margin_ties_come_after_listed_and_before_the_other_limits() {
        let cap = |margin: u64, week: u64, settings: &RestockSettings| {
            let item = RestockItem {
                region_sold: Some(Sold::week(week)),
                ..margin_item(63, Some(margin))
            };
            let result = restock(&[item], settings).unwrap();
            (result.rows[0].to_buy, result.rows[0].cap)
        };
        // 160 units are listed and all 160 pass: listed is named.
        assert_eq!(
            cap(160, 240, &RestockSettings::default()),
            (160, Some(CapReason::Listed))
        );
        // Margin, max per item, budget and cargo all give 129 units.
        let all = RestockSettings {
            max_per_item: isk(100_000_000),
            budget: Some(isk(100_000_000)),
            cargo: Some(m3(129)),
            ..RestockSettings::default()
        };
        assert_eq!(cap(129, 240, &all), (129, Some(CapReason::Margin)));
        assert_eq!(cap(130, 240, &all), (129, Some(CapReason::PerItem)));
        // Nothing wanted still reads as stock days.
        let enough = RestockItem {
            listed: 150,
            ..margin_item(64, Some(0))
        };
        let result = restock(&[enough], &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].cap, Some(CapReason::StockDays));
        // An empty source stays listed.
        let empty = RestockItem {
            margin_units: Some(0),
            ..sell_item(65, 0, Some(70), Vec::new(), isk(1), isk(1), m3(1))
        };
        let result = restock(&[empty], &RestockSettings::default()).unwrap();
        assert_eq!(result.rows[0].cap, Some(CapReason::Listed));
    }

    #[test]
    fn a_margin_limits_a_buy_order_item_ahead_of_max_per_item() {
        let one = |margin_units: Option<u64>, settings: &RestockSettings| {
            let item = RestockItem {
                margin_units,
                ..item(66, 0, Some(70), None, isk(1_000), isk(250), m3(10))
            };
            let result = restock(&[item], settings).unwrap();
            (result.rows[0].to_buy, result.rows[0].cap)
        };
        let settings = RestockSettings::default();
        assert_eq!(one(Some(0), &settings), (0, Some(CapReason::Margin)));
        assert_eq!(one(Some(u64::MAX), &settings), (70, None));
        let small = RestockSettings {
            max_per_item: isk(30_000),
            budget: Some(isk(30_000)),
            ..RestockSettings::default()
        };
        assert_eq!(one(Some(30), &small), (30, Some(CapReason::Margin)));
        assert_eq!(one(Some(31), &small), (30, Some(CapReason::PerItem)));
        assert_eq!(one(Some(0), &small), (0, Some(CapReason::Margin)));
    }
}
