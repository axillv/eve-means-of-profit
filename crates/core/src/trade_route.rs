//! One trade route row from two order books: fees, freight, caps and margin.
//!
//! The source sell orders are bought, the destination buy orders are sold into, and the walk stops
//! as soon as a slice misses the wanted margin. Fixed freight parts are charged once on the whole
//! run, so only the costs that grow with units decide how far the walk goes.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::fmt;

use crate::decimal::{UNIT, div_round};
use crate::fees::{BrokerFee, buy_order, instant_sell, sell_order};
use crate::freight::{CargoLine, FreightError, Packing, RateCard, quote};
use crate::industry::TypeId;
use crate::money::{Money, Rate};
use crate::profit::{Costs, ProfitError, SellMode, profit};
use crate::volume::Volume;

/// One order on a book: the price per unit and how many units are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub price: Money,
    pub units: u64,
}

/// A freighter's hold, 62,500 m³.
pub const DEFAULT_CARGO: Volume = Volume::from_ten_thousandths(625_000_000);

/// The two books and the settings of one route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteInput<'a> {
    pub type_id: TypeId,
    /// What the source sells: walked cheapest first.
    pub sell_orders: &'a [Order],
    /// What the destination buys: walked highest bid first.
    pub buy_orders: &'a [Order],
    pub unit_volume: Volume,
    pub cargo: Volume,
    /// No budget means no spending limit.
    pub budget: Option<Money>,
    pub mode: SellMode,
    pub tax: Rate,
    /// The broker fee of a buy order placed at the source, charged on the bid. `None` buys from
    /// the sell orders, with no broker fee.
    pub buy_fee: Option<BrokerFee>,
    /// Zero accepts any profit; otherwise the margin is a share of the sale price.
    pub min_margin: Rate,
    pub jumps: u32,
    /// No card means the player flies the cargo themselves.
    pub freight: Option<&'a RateCard>,
}

/// One item of a hold filled in the order the caller gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilledItem {
    pub type_id: TypeId,
    pub units: u64,
    pub avg_buy: Money,
}

/// What one hold holds, costs and leaves after freight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldFill {
    pub items: Vec<FilledItem>,
    pub volume: Volume,
    pub cost: Money,
    pub freight: Money,
    pub profit: Money,
}

/// The result of a viable route. A route that makes no profit has an empty row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteRow {
    pub units: u64,
    pub avg_buy: Money,
    pub avg_sell: Money,
    pub buy_spend: Money,
    /// The broker fee of the buy order, zero when buying from the sell orders.
    pub buy_fees: Money,
    pub run_profit: Money,
    pub net_per_unit: Money,
    pub profit_per_m3: Money,
}

/// Why the walk stopped before it filled the hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Stop {
    /// The next slice would miss the margin: its units, its source price, and its profit a unit.
    Margin {
        units: u64,
        price: Money,
        per_unit: Money,
    },
    /// The hold is full.
    Cargo,
    /// The budget is spent.
    Budget,
    /// The source has no more units for sale.
    #[default]
    SourceEmpty,
    /// A buy order of the player's own has used up the days of sales it may wait for.
    FillLimit,
    /// The destination has no more buy orders.
    DestinationEmpty,
}

/// One run's orders, costs and the reason the walk stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub row: RouteRow,
    /// The source orders touched, in walk order, with the units taken.
    pub bought: Vec<Order>,
    /// The destination orders touched, in walk order, with the units taken.
    pub sold: Vec<Order>,
    /// The source orders' totals summed.
    pub paid: Money,
    /// The destination orders' totals summed.
    pub received: Money,
    /// Sales tax on `received`.
    pub sales_tax: Money,
    /// Broker and structure SCC on the sale.
    pub broker: Money,
    /// The full freight quote.
    pub freight: Money,
    pub stop: Stop,
}

/// Why a route could not be worked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    OutOfRange,
    Freight(FreightError),
    Profit(ProfitError),
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RouteError::OutOfRange => write!(f, "the route is outside the supported range"),
            RouteError::Freight(error) => write!(f, "{error}"),
            RouteError::Profit(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for RouteError {}

fn empty_row() -> RouteRow {
    RouteRow {
        units: 0,
        avg_buy: Money::ZERO,
        avg_sell: Money::ZERO,
        buy_spend: Money::ZERO,
        buy_fees: Money::ZERO,
        run_profit: Money::ZERO,
        net_per_unit: Money::ZERO,
        profit_per_m3: Money::ZERO,
    }
}

fn check_input(input: &RouteInput) -> Result<(), RouteError> {
    let bad_price = input
        .sell_orders
        .iter()
        .chain(input.buy_orders)
        .any(|order| order.price < Money::ZERO || order.units == 0);
    if input.unit_volume <= Volume::default()
        || input.cargo < Volume::default()
        || input.budget.is_some_and(|budget| budget < Money::ZERO)
        || bad_price
    {
        return Err(RouteError::OutOfRange);
    }
    Ok(())
}

/// The cargo of a slice, valued at the cheapest source price: freight charges collateral on what
/// the player pays for the goods, not on the destination's bid.
fn cargo_line(input: &RouteInput, units: u64, value: Money) -> CargoLine {
    CargoLine {
        type_id: input.type_id,
        units,
        unit_volume: input.unit_volume,
        unit_value: value,
    }
}

/// The charge for carrying `units` with this card.
fn quote_total(
    card: &RateCard,
    input: &RouteInput,
    units: u64,
    value: Money,
) -> Result<Money, RouteError> {
    let cargo = cargo_line(input, units, value);
    quote(
        card,
        input.jumps,
        std::slice::from_ref(&cargo),
        Packing::TopUp,
    )
    .map(|quoted| quoted.total)
    .map_err(RouteError::Freight)
}

/// The broker fee charged on a buy order worth `materials`. No buy order means no fee.
fn buy_order_fee(input: &RouteInput, materials: Money) -> Result<Money, RouteError> {
    let Some(fee) = input.buy_fee else {
        return Ok(Money::ZERO);
    };
    match buy_order(materials, fee) {
        Ok(charge) => charge.total().ok_or(RouteError::OutOfRange),
        // A fee is only refused for an amount that does not fit, or a bad rate; both leave the
        // route outside the range it can price.
        Err(_error) => Err(RouteError::OutOfRange),
    }
}

/// What a slice of `units` at `price` spends: the bid plus the broker fee on that bid.
fn slice_spend(input: &RouteInput, price: Money, units: u64) -> Result<Money, RouteError> {
    let materials = price.checked_mul_qty(units).ok_or(RouteError::OutOfRange)?;
    materials
        .checked_add(buy_order_fee(input, materials)?)
        .ok_or(RouteError::OutOfRange)
}

/// The largest count up to `cap` whose bid and broker fee fit `budget_left`. Spending only grows
/// with units, so a binary search finds it exactly.
fn max_affordable(
    input: &RouteInput,
    price: Money,
    budget_left: Money,
    cap: u64,
) -> Result<u64, RouteError> {
    let mut low = 0_u64;
    let mut high = cap;
    while low < high {
        let span = high.checked_sub(low).ok_or(RouteError::OutOfRange)?;
        let mid = low
            .checked_add(
                span.checked_add(1)
                    .ok_or(RouteError::OutOfRange)?
                    .checked_div(2)
                    .ok_or(RouteError::OutOfRange)?,
            )
            .ok_or(RouteError::OutOfRange)?;
        if slice_spend(input, price, mid)? <= budget_left {
            low = mid;
        } else {
            high = mid.checked_sub(1).ok_or(RouteError::OutOfRange)?;
        }
    }
    Ok(low)
}

/// What the walk has bought and sold so far, and the sale-price margin to clear.
#[derive(Default)]
struct Walk {
    units: u64,
    materials: Money,
    gross: Money,
    threshold: Money,
    budget_left: Money,
    bought: Vec<Order>,
    sold: Vec<Order>,
    /// The book index of the order each line belongs to, so a second slice of one order joins it.
    bought_id: Option<usize>,
    sold_id: Option<usize>,
    stop: Stop,
}

/// What one slice did: taken, or refused with the profit a unit it would have made.
enum Slice {
    Taken,
    Refused(Money),
}

/// Records one order line, joining a second slice of the same order into its line.
fn add_line(
    lines: &mut Vec<Order>,
    last_id: &mut Option<usize>,
    id: usize,
    price: Money,
    units: u64,
) -> Result<(), RouteError> {
    if *last_id == Some(id)
        && let Some(last) = lines.last_mut()
    {
        last.units = last
            .units
            .checked_add(units)
            .ok_or(RouteError::OutOfRange)?;
        return Ok(());
    }
    lines.push(Order { price, units });
    *last_id = Some(id);
    Ok(())
}

impl Walk {
    /// The freight of one slice, with the fixed parts left out: only what grows with units.
    fn slice_freight(
        &self,
        card: Option<&RateCard>,
        input: &RouteInput,
        value: Money,
        take: u64,
    ) -> Result<Money, RouteError> {
        let Some(card) = card else {
            return Ok(Money::ZERO);
        };
        let after = quote_total(
            card,
            input,
            self.units.checked_add(take).ok_or(RouteError::OutOfRange)?,
            value,
        )?;
        let before = quote_total(card, input, self.units, value)?;
        after.checked_sub(before).ok_or(RouteError::OutOfRange)
    }

    /// Try one slice; on success add it to the run. The broker's minimum is charged on each slice
    /// in this check, as if it were a separate order, and only once on the finished run.
    fn take_slice(
        &mut self,
        input: &RouteInput,
        variable_card: Option<&RateCard>,
        value: Money,
        sell_price: Money,
        buy_price: Money,
        take: u64,
    ) -> Result<Slice, RouteError> {
        let materials = sell_price
            .checked_mul_qty(take)
            .ok_or(RouteError::OutOfRange)?;
        let gross = buy_price
            .checked_mul_qty(take)
            .ok_or(RouteError::OutOfRange)?;
        let buy_fee = buy_order_fee(input, materials)?;
        let spend = materials
            .checked_add(buy_fee)
            .ok_or(RouteError::OutOfRange)?;
        let freight = self.slice_freight(variable_card, input, value, take)?;
        let slice = profit(
            gross,
            input.mode,
            input.tax,
            &Costs {
                materials: spend,
                freight,
                ..Costs::default()
            },
        )
        .map_err(RouteError::Profit)?;

        let threshold = if input.min_margin == Rate::from_ppm(0) {
            Money::ZERO
        } else {
            buy_price
                .checked_mul_rate(input.min_margin)
                .ok_or(RouteError::OutOfRange)?
        };
        let per_unit = slice
            .profit
            .checked_div_qty(take)
            .ok_or(RouteError::OutOfRange)?;
        let accepted = if input.min_margin == Rate::from_ppm(0) {
            slice.profit > Money::ZERO
        } else {
            per_unit >= threshold
        };
        if !accepted {
            return Ok(Slice::Refused(per_unit));
        }
        self.threshold = threshold;
        self.units = self.units.checked_add(take).ok_or(RouteError::OutOfRange)?;
        self.materials = self
            .materials
            .checked_add(materials)
            .ok_or(RouteError::OutOfRange)?;
        self.gross = self
            .gross
            .checked_add(gross)
            .ok_or(RouteError::OutOfRange)?;
        if input.budget.is_some() {
            self.budget_left = self
                .budget_left
                .checked_sub(spend)
                .ok_or(RouteError::OutOfRange)?;
        }
        Ok(Slice::Taken)
    }
}

/// How many units at `price` the budget left still pays for; `u64::MAX` without a budget.
fn budget_units(
    input: &RouteInput,
    price: Money,
    budget_left: Money,
    cap: u64,
) -> Result<u64, RouteError> {
    match input.budget {
        // A buy order's broker fee grows with the units, so the count is found by spend.
        Some(_) if input.buy_fee.is_some() => max_affordable(input, price, budget_left, cap),
        Some(_) => u64::try_from(
            budget_left
                .ten_thousandths()
                .checked_div(price.ten_thousandths())
                .ok_or(RouteError::OutOfRange)?,
        )
        .map_err(|_error| RouteError::OutOfRange),
        None => Ok(u64::MAX),
    }
}

/// Walk the source orders cheapest first and the destination orders highest bid first, stopping as
/// soon as a slice misses the margin.
fn walk(
    input: &RouteInput,
    variable_card: Option<&RateCard>,
    value: Money,
) -> Result<Walk, RouteError> {
    let cap = u64::try_from(
        input
            .cargo
            .ten_thousandths()
            .checked_div(input.unit_volume.ten_thousandths())
            .ok_or(RouteError::OutOfRange)?,
    )
    .map_err(|_error| RouteError::OutOfRange)?;

    let mut sell: Vec<(usize, Money, u64)> = input
        .sell_orders
        .iter()
        .enumerate()
        .map(|(id, order)| (id, order.price, order.units))
        .collect();
    sell.sort_by_key(|(_, price, _)| *price);
    let mut buy: Vec<(usize, Money, u64)> = input
        .buy_orders
        .iter()
        .enumerate()
        .map(|(id, order)| (id, order.price, order.units))
        .collect();
    buy.sort_by(|(_, left, _), (_, right, _)| right.cmp(left));

    let mut result = Walk {
        budget_left: input.budget.unwrap_or(Money::ZERO),
        ..Walk::default()
    };
    let mut next_buy = 0_usize;
    let mut stop = Stop::SourceEmpty;

    'walk: for (sell_id, sell_price, sell_left) in &mut sell {
        while *sell_left > 0 {
            let room = cap
                .checked_sub(result.units)
                .ok_or(RouteError::OutOfRange)?;
            if room == 0 {
                stop = Stop::Cargo;
                break 'walk;
            }
            let by_budget =
                budget_units(input, *sell_price, result.budget_left, room.min(*sell_left))?;
            if by_budget == 0 {
                stop = Stop::Budget;
                break 'walk;
            }
            let take = room.min(*sell_left).min(by_budget);

            while let Some((_, _, buy_left)) = buy.get(next_buy) {
                if *buy_left > 0 {
                    break;
                }
                next_buy = next_buy.checked_add(1).ok_or(RouteError::OutOfRange)?;
            }
            let Some((buy_id, buy_price, buy_left)) = buy.get_mut(next_buy) else {
                stop = Stop::DestinationEmpty;
                break 'walk;
            };
            let take = take.min(*buy_left);
            if take == 0 {
                stop = Stop::DestinationEmpty;
                break 'walk;
            }

            match result.take_slice(input, variable_card, value, *sell_price, *buy_price, take)? {
                Slice::Taken => {}
                Slice::Refused(per_unit) => {
                    stop = Stop::Margin {
                        units: take,
                        price: *sell_price,
                        per_unit,
                    };
                    break 'walk;
                }
            }

            add_line(
                &mut result.bought,
                &mut result.bought_id,
                *sell_id,
                *sell_price,
                take,
            )?;
            add_line(
                &mut result.sold,
                &mut result.sold_id,
                *buy_id,
                *buy_price,
                take,
            )?;
            *sell_left = sell_left.checked_sub(take).ok_or(RouteError::OutOfRange)?;
            *buy_left = buy_left.checked_sub(take).ok_or(RouteError::OutOfRange)?;
        }
    }
    result.stop = stop;
    Ok(result)
}

/// The parts of a card that grow with the units carried. Fixed charges are left out of the walk so
/// they cannot stop the first slice; they are charged once on the finished run.
fn variable_card(card: &RateCard) -> RateCard {
    RateCard {
        per_m3: card.per_m3,
        per_jump: None,
        per_contract: None,
        collateral: card.collateral,
        minimum: None,
        max_m3: card.max_m3,
        max_collateral: card.max_collateral,
    }
}

/// A run's profit for each cubic metre it fills.
fn per_m3(run_profit: Money, units: u64, input: &RouteInput) -> Result<Money, RouteError> {
    let value = div_round(
        i128::from(run_profit.ten_thousandths())
            .checked_mul(i128::from(UNIT))
            .ok_or(RouteError::OutOfRange)?,
        i128::from(units)
            .checked_mul(i128::from(input.unit_volume.ten_thousandths()))
            .ok_or(RouteError::OutOfRange)?,
    )
    .ok_or(RouteError::OutOfRange)?;
    Ok(Money::from_ten_thousandths(
        i64::try_from(value).map_err(|_error| RouteError::OutOfRange)?,
    ))
}

/// One worked run: the walk, its row, and the fees and freight that make up the row's profit.
struct Worked {
    walk: Walk,
    row: RouteRow,
    freight: Money,
    tax: Money,
    broker: Money,
}

/// Walk both books and work out the row and every line of the run that still clears the margin.
fn work(input: &RouteInput) -> Result<Worked, RouteError> {
    check_input(input)?;

    let value = input
        .sell_orders
        .iter()
        .map(|order| order.price)
        .min()
        .unwrap_or(Money::ZERO);
    let variable_card = input.freight.map(variable_card);
    let walk = walk(input, variable_card.as_ref(), value)?;

    let full_freight = match input.freight {
        Some(card) => quote_total(card, input, walk.units, value)?,
        None => Money::ZERO,
    };
    if walk.units == 0 {
        return Ok(Worked {
            walk,
            row: empty_row(),
            freight: Money::ZERO,
            tax: Money::ZERO,
            broker: Money::ZERO,
        });
    }
    // The broker fee is charged once on the finished buy order, not slice by slice.
    let buy_fees = buy_order_fee(input, walk.materials)?;
    let spend = walk
        .materials
        .checked_add(buy_fees)
        .ok_or(RouteError::OutOfRange)?;
    let run_profit = profit(
        walk.gross,
        input.mode,
        input.tax,
        &Costs {
            materials: spend,
            freight: full_freight,
            ..Costs::default()
        },
    )
    .map_err(RouteError::Profit)?
    .profit;

    let misses_margin = if input.min_margin == Rate::from_ppm(0) {
        run_profit <= Money::ZERO
    } else {
        run_profit
            .checked_div_qty(walk.units)
            .ok_or(RouteError::OutOfRange)?
            < walk.threshold
    };
    if misses_margin {
        return Ok(Worked {
            walk,
            row: empty_row(),
            freight: Money::ZERO,
            tax: Money::ZERO,
            broker: Money::ZERO,
        });
    }

    let profit_per_m3 = per_m3(run_profit, walk.units, input)?;

    let row = RouteRow {
        units: walk.units,
        avg_buy: walk
            .materials
            .checked_div_qty(walk.units)
            .ok_or(RouteError::OutOfRange)?,
        avg_sell: walk
            .gross
            .checked_div_qty(walk.units)
            .ok_or(RouteError::OutOfRange)?,
        buy_spend: spend,
        buy_fees,
        run_profit,
        net_per_unit: run_profit
            .checked_div_qty(walk.units)
            .ok_or(RouteError::OutOfRange)?,
        profit_per_m3,
    };
    let sale = match input.mode {
        SellMode::SellOrder(fee) => sell_order(walk.gross, fee, input.tax),
        SellMode::BuyOrders => instant_sell(walk.gross, input.tax),
    }
    .map_err(|error| RouteError::Profit(ProfitError::Fee(error)))?;
    let broker = sale
        .broker
        .checked_add(sale.scc)
        .ok_or(RouteError::OutOfRange)?;

    Ok(Worked {
        walk,
        row,
        freight: full_freight,
        tax: sale.tax,
        broker,
    })
}

/// Walk both books and work out the row of the run that still clears the margin.
pub fn route(input: &RouteInput) -> Result<RouteRow, RouteError> {
    Ok(work(input)?.row)
}

/// Walk both books and give every order line, fee and the stop of the run.
pub fn receipt(input: &RouteInput) -> Result<Receipt, RouteError> {
    let Worked {
        walk,
        row,
        freight,
        tax,
        broker,
    } = work(input)?;
    if row.units == 0 {
        return Ok(Receipt {
            row,
            bought: Vec::new(),
            sold: Vec::new(),
            paid: Money::ZERO,
            received: Money::ZERO,
            sales_tax: Money::ZERO,
            broker: Money::ZERO,
            freight: Money::ZERO,
            stop: walk.stop,
        });
    }
    Ok(Receipt {
        row,
        bought: walk.bought,
        sold: walk.sold,
        paid: walk.materials,
        received: walk.gross,
        sales_tax: tax,
        broker,
        freight,
        stop: walk.stop,
    })
}

/// Fill one hold from the inputs in the order given, spending what is left of the budget on each
/// one. The margin stop sees the freight that grows with units; the whole quote, with its fixed
/// parts and contract minimums, is charged once on the finished hold.
pub fn fill_hold(
    inputs: &[RouteInput<'_>],
    cargo: Volume,
    budget: Option<Money>,
    jumps: u32,
    card: Option<&RateCard>,
) -> Result<HoldFill, RouteError> {
    let variable = card.map(variable_card);
    let mut cargo_left = cargo;
    let mut budget_left = budget;
    let mut items = Vec::new();
    let mut lines = Vec::new();
    let mut volume = Volume::default();
    let mut cost = Money::ZERO;
    let mut profit = Money::ZERO;

    for input in inputs {
        if cargo_left == Volume::default() || budget_left == Some(Money::ZERO) {
            break;
        }
        let row_input = RouteInput {
            cargo: cargo_left,
            budget: budget_left,
            jumps,
            freight: variable.as_ref(),
            ..*input
        };
        let row = route(&row_input)?;
        if row.units == 0 {
            break;
        }
        // The row's profit already pays its variable freight; add it back so the one quote over
        // the whole hold below charges it once, not twice. `route` priced it at the cheapest sell.
        let row_freight = match variable.as_ref() {
            Some(variable) => {
                let value = input
                    .sell_orders
                    .iter()
                    .map(|order| order.price)
                    .min()
                    .unwrap_or(Money::ZERO);
                quote_total(variable, &row_input, row.units, value)?
            }
            None => Money::ZERO,
        };
        let used = input
            .unit_volume
            .checked_mul_qty(row.units)
            .ok_or(RouteError::OutOfRange)?;
        cargo_left = Volume::from_ten_thousandths(
            cargo_left
                .ten_thousandths()
                .checked_sub(used.ten_thousandths())
                .ok_or(RouteError::OutOfRange)?,
        );
        if let Some(left) = budget_left {
            budget_left = Some(
                left.checked_sub(row.buy_spend)
                    .ok_or(RouteError::OutOfRange)?,
            );
        }
        volume = volume.checked_add(used).ok_or(RouteError::OutOfRange)?;
        cost = cost
            .checked_add(row.buy_spend)
            .ok_or(RouteError::OutOfRange)?;
        profit = profit
            .checked_add(row.run_profit)
            .and_then(|sum| sum.checked_add(row_freight))
            .ok_or(RouteError::OutOfRange)?;
        items.push(FilledItem {
            type_id: input.type_id,
            units: row.units,
            avg_buy: row.avg_buy,
        });
        lines.push(CargoLine {
            type_id: input.type_id,
            units: row.units,
            unit_volume: input.unit_volume,
            unit_value: row.avg_buy,
        });
    }

    let freight = match card {
        Some(card) => {
            quote(card, jumps, &lines, Packing::TopUp)
                .map_err(RouteError::Freight)?
                .total
        }
        None => Money::ZERO,
    };
    Ok(HoldFill {
        items,
        volume,
        cost,
        freight,
        profit: profit.checked_sub(freight).ok_or(RouteError::OutOfRange)?,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_CARGO, FilledItem, HoldFill, Order, Receipt, RouteError, RouteInput, RouteRow,
        Stop, fill_hold, receipt, route,
    };
    use crate::fees::BrokerFee;
    use crate::freight::RateCard;
    use crate::money::{Money, Rate};
    use crate::profit::SellMode;
    use crate::volume::Volume;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).unwrap()
    }

    fn m3(text: &str) -> Volume {
        Volume::parse_decimal(text).unwrap()
    }

    fn rate(text: &str) -> Rate {
        Rate::parse_percent(text).unwrap()
    }

    fn order(price: &str, units: u64) -> Order {
        Order {
            price: isk(price),
            units,
        }
    }

    fn row(
        units: u64,
        avg_buy: &str,
        avg_sell: &str,
        buy_spend: &str,
        run_profit: &str,
        net_per_unit: &str,
        profit_per_m3: i64,
    ) -> RouteRow {
        RouteRow {
            units,
            avg_buy: isk(avg_buy),
            avg_sell: isk(avg_sell),
            buy_spend: isk(buy_spend),
            buy_fees: Money::ZERO,
            run_profit: isk(run_profit),
            net_per_unit: isk(net_per_unit),
            profit_per_m3: Money::from_ten_thousandths(profit_per_m3),
        }
    }

    /// Checks that a receipt's row, lines and fees agree with the route and add up.
    fn receipt_agrees(input: &RouteInput) -> Receipt {
        let receipt = receipt(input).expect("a receipt");
        assert_eq!(receipt.row, route(input).expect("a route"));
        let net = receipt
            .received
            .checked_sub(receipt.sales_tax)
            .and_then(|net| net.checked_sub(receipt.broker))
            .and_then(|net| net.checked_sub(receipt.freight))
            .and_then(|net| net.checked_sub(receipt.paid))
            .and_then(|net| net.checked_sub(receipt.row.buy_fees))
            .expect("the receipt's lines add up");
        assert_eq!(net, receipt.row.run_profit);
        receipt
    }

    /// The defaults of a route: instant sell at 7.5% tax, no margin, no budget and self-fly.
    fn input<'a>(sell: &'a [Order], buy: &'a [Order]) -> RouteInput<'a> {
        RouteInput {
            type_id: 34,
            sell_orders: sell,
            buy_orders: buy,
            unit_volume: m3("0.01"),
            cargo: DEFAULT_CARGO,
            budget: None,
            mode: SellMode::BuyOrders,
            tax: rate("7.5"),
            buy_fee: None,
            min_margin: Rate::from_ppm(0),
            jumps: 0,
            freight: None,
        }
    }

    #[test]
    fn any_profit_walks_both_books() {
        let sell = [
            order("4.60", 100_000),
            order("4.50", 40_000),
            order("4.80", 300_000),
        ];
        let buy = [order("5.05", 200_000)];
        let run = input(&sell, &buy);
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(
            result,
            row(
                140_000, "4.5714", "5.05", "640000", "13975", "0.0998", 99_821,
            )
        );
        assert_eq!(
            sell,
            [
                order("4.60", 100_000),
                order("4.50", 40_000),
                order("4.80", 300_000),
            ]
        );
        assert_eq!(buy, [order("5.05", 200_000)]);
    }

    #[test]
    fn a_minimum_margin_stops_early() {
        let sell = [
            order("4.50", 40_000),
            order("4.60", 100_000),
            order("4.80", 300_000),
        ];
        let buy = [order("5.05", 200_000)];
        let run = RouteInput {
            min_margin: rate("3"),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(
            result,
            row(40_000, "4.50", "5.05", "180000", "6850", "0.1713", 171_250)
        );
    }

    #[test]
    fn a_margin_uses_the_sell_price() {
        let sell = [order("4.6232", 1)];
        let buy = [order("5.05", 1)];
        let run = RouteInput {
            min_margin: rate("1"),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(result, row(0, "0", "0", "0", "0", "0", 0));
    }

    #[test]
    fn a_rejected_slice_keeps_the_last_accepted_threshold() {
        let sell = [order("4.5595", 5_000_000), order("4.60", 2_000_000)];
        let buy = [order("5.20", 5_000_000), order("5.00", 2_000_000)];
        let card = RateCard {
            minimum: Some(isk("1000000")),
            ..RateCard::default()
        };
        let run = RouteInput {
            min_margin: rate("1"),
            freight: Some(&card),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(result, row(0, "0", "0", "0", "0", "0", 0));
    }

    #[test]
    fn a_sell_order_pays_broker_and_freight() {
        let sell = [order("3000000", 20)];
        let buy = [order("3500000", 20)];
        let card = RateCard {
            per_m3: Some(isk("1000")),
            per_contract: Some(isk("100000")),
            ..RateCard::default()
        };
        let run = RouteInput {
            type_id: 44_992,
            unit_volume: m3("0.02"),
            mode: SellMode::SellOrder(BrokerFee::Npc(rate("3"))),
            jumps: 5,
            freight: Some(&card),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(
            result,
            row(
                20,
                "3000000",
                "3500000",
                "60000000",
                "2549600",
                "127480",
                63_740_000_000,
            )
        );
    }

    #[test]
    fn a_buy_order_charges_the_broker_fee_on_the_bid() {
        let sell = [order("51020.00", 10)];
        let buy = [order("63000.00", 10)];
        let station = route(&RouteInput {
            unit_volume: m3("1"),
            buy_fee: Some(BrokerFee::Npc(rate("3"))),
            ..input(&sell, &buy)
        })
        .unwrap();
        assert_eq!(
            station,
            RouteRow {
                buy_spend: isk("525506.00"),
                buy_fees: isk("15306.00"),
                ..row(
                    10,
                    "51020.00",
                    "63000.00",
                    "525506.00",
                    "57244.00",
                    "5724.40",
                    57_244_000,
                )
            }
        );

        let structure = route(&RouteInput {
            unit_volume: m3("1"),
            buy_fee: Some(BrokerFee::structure(rate("1"))),
            ..input(&sell, &buy)
        })
        .unwrap();
        assert_eq!(
            structure,
            RouteRow {
                buy_spend: isk("517853.00"),
                buy_fees: isk("7653.00"),
                ..row(
                    10,
                    "51020.00",
                    "63000.00",
                    "517853.00",
                    "64897.00",
                    "6489.70",
                    64_897_000,
                )
            }
        );
    }

    #[test]
    fn buy_order_receipt_adds_up() {
        let sell = [order("51020.00", 10)];
        let buy = [order("63000.00", 10)];
        let run = RouteInput {
            unit_volume: m3("1"),
            buy_fee: Some(BrokerFee::Npc(rate("3"))),
            ..input(&sell, &buy)
        };
        let receipt = receipt_agrees(&run);
        assert_eq!(receipt.row.buy_fees, isk("15306.00"));
        assert!(
            receipt.paid < receipt.row.buy_spend,
            "the paid materials leave out the buy order's fee"
        );
    }

    #[test]
    fn a_budget_counts_the_buy_order_fee() {
        let sell = [order("51020.00", 1_000_000)];
        let buy = [order("63000.00", 1_000_000)];
        let with_fee = route(&RouteInput {
            unit_volume: m3("1"),
            budget: Some(isk("1,020,400.00")),
            buy_fee: Some(BrokerFee::Npc(rate("3"))),
            ..input(&sell, &buy)
        })
        .unwrap();
        assert_eq!(with_fee.units, 19);
        assert_eq!(with_fee.buy_spend, isk("998,461.40"));
        assert_eq!(with_fee.buy_fees, isk("29,081.40"));
        assert_eq!(with_fee.net_per_unit, isk("5,724.40"));

        let without_fee = route(&RouteInput {
            unit_volume: m3("1"),
            budget: Some(isk("1,020,400.00")),
            ..input(&sell, &buy)
        })
        .unwrap();
        assert_eq!(without_fee.units, 20);
    }

    #[test]
    fn a_freight_minimum_does_not_stop_the_walk() {
        let sell = [order("4.00", 100_000), order("4.00", 6_150_000)];
        let buy = [order("4.60", 6_250_000)];
        let card = RateCard {
            minimum: Some(isk("1000000")),
            ..RateCard::default()
        };
        let run = RouteInput {
            freight: Some(&card),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(
            result,
            row(
                6_250_000, "4.00", "4.60", "25000000", "593750", "0.095", 95_000
            )
        );
    }

    #[test]
    fn a_budget_caps_the_walk() {
        let sell = [order("2.50", 1_000_000)];
        let buy = [order("3.00", 1_000_000)];
        let run = RouteInput {
            budget: Some(isk("1000000")),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(
            result,
            row(
                400_000, "2.50", "3.00", "1000000", "110000", "0.275", 275_000
            )
        );
    }

    #[test]
    fn freight_per_m3_stops_a_marginal_source_order() {
        let sell = [order("8.00", 50), order("9.80", 50)];
        let buy = [order("10.00", 100)];
        let card = RateCard {
            per_m3: Some(isk("1.00")),
            ..RateCard::default()
        };
        let run = RouteInput {
            unit_volume: m3("1"),
            tax: Rate::from_ppm(0),
            freight: Some(&card),
            ..input(&sell, &buy)
        };
        let receipt = receipt_agrees(&run);
        assert_eq!(receipt.row.units, 50);
        assert_eq!(receipt.row.run_profit, isk("50.00"));
    }

    #[test]
    fn a_zero_budget_with_a_buy_order_fee_buys_nothing() {
        let sell = [order("10.00", 10)];
        let buy = [order("20.00", 10)];
        let run = RouteInput {
            budget: Some(Money::ZERO),
            buy_fee: Some(BrokerFee::Npc(rate("3"))),
            ..input(&sell, &buy)
        };
        let receipt = receipt(&run).expect("a receipt");
        assert_eq!(receipt.row.units, 0);
        assert_eq!(receipt.stop, Stop::Budget);
    }

    #[test]
    fn a_buy_order_fee_counts_the_minimum_on_the_walk() {
        let sell = [order("1.00", 10)];
        let buy = [order("20.00", 10)];
        let run = RouteInput {
            tax: Rate::from_ppm(0),
            buy_fee: Some(BrokerFee::Npc(rate("3"))),
            ..input(&sell, &buy)
        };
        let result = route(&run).expect("a route");
        assert_eq!(result.units, 10);
    }

    #[test]
    fn a_zero_price_with_a_budget_is_out_of_range() {
        let sell = [order("0.00", 10)];
        let buy = [order("5.00", 10)];
        let run = RouteInput {
            budget: Some(isk("100.00")),
            tax: Rate::from_ppm(0),
            ..input(&sell, &buy)
        };
        assert_eq!(route(&run), Err(RouteError::OutOfRange));
    }

    #[test]
    fn an_exact_minimum_margin_is_kept() {
        let sell = [order("9.00", 1)];
        let buy = [order("10.00", 1)];
        let run = RouteInput {
            min_margin: rate("10"),
            tax: Rate::from_ppm(0),
            ..input(&sell, &buy)
        };
        let result = route(&run).expect("a route");
        receipt_agrees(&run);
        assert_eq!(result.units, 1);
    }

    #[test]
    fn a_slice_with_zero_profit_is_refused() {
        let sell = [order("5.00", 10)];
        let buy = [order("5.00", 10)];
        let run = RouteInput {
            tax: Rate::from_ppm(0),
            ..input(&sell, &buy)
        };
        let receipt = receipt(&run).expect("a receipt");
        assert_eq!(receipt.row, row(0, "0", "0", "0", "0", "0", 0));
        assert_eq!(
            receipt.stop,
            Stop::Margin {
                units: 10,
                price: isk("5.00"),
                per_unit: Money::ZERO
            }
        );
    }

    #[test]
    fn a_destination_depth_caps_the_walk() {
        let sell = [order("100", 20_000)];
        let buy = [order("110", 12_000)];
        let run = RouteInput {
            unit_volume: m3("5"),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(
            result,
            row(12_000, "100", "110", "1200000", "21000", "1.75", 3_500)
        );
    }

    #[test]
    fn a_cargo_cap_floors() {
        let sell = [order("1.00", 10_000)];
        let buy = [order("2.00", 10_000)];
        let run = RouteInput {
            unit_volume: m3("0.0002"),
            cargo: m3("1.0001"),
            tax: Rate::from_ppm(0),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(
            result,
            row(5_000, "1", "2", "5000", "5000", "1", 50_000_000)
        );
    }

    #[test]
    fn a_negative_price_is_an_error() {
        let negative = [order("-0.0001", 10)];
        let buy = [order("5", 10)];
        let bad_price = input(&negative, &buy);
        assert_eq!(route(&bad_price), Err(RouteError::OutOfRange));
        assert_eq!(receipt(&bad_price), Err(RouteError::OutOfRange));

        let sell = [order("4", 10)];
        let bad_volume = RouteInput {
            unit_volume: m3("0"),
            ..input(&sell, &buy)
        };
        assert_eq!(route(&bad_volume), Err(RouteError::OutOfRange));
        assert_eq!(receipt(&bad_volume), Err(RouteError::OutOfRange));
    }

    #[test]
    fn a_zero_price_is_allowed() {
        let sell = [order("0.00", 10)];
        let buy = [order("5.00", 10)];
        let run = RouteInput {
            tax: Rate::from_ppm(0),
            ..input(&sell, &buy)
        };
        let result = route(&run).expect("a zero price is in range");
        assert_eq!(result.units, 10);
    }

    #[test]
    fn check_input_rejects_negative_cargo_and_budget_but_allows_zero() {
        let sell = [order("4", 10)];
        let buy = [order("5", 10)];
        let base = input(&sell, &buy);
        assert_eq!(super::check_input(&base), Ok(()));

        let zero_cargo = RouteInput {
            cargo: Volume::default(),
            ..base
        };
        assert_eq!(super::check_input(&zero_cargo), Ok(()));

        let negative_cargo = RouteInput {
            cargo: Volume::from_ten_thousandths(-1),
            ..base
        };
        assert_eq!(
            super::check_input(&negative_cargo),
            Err(RouteError::OutOfRange)
        );

        let zero_budget = RouteInput {
            budget: Some(Money::ZERO),
            ..base
        };
        assert_eq!(super::check_input(&zero_budget), Ok(()));

        let negative_budget = RouteInput {
            budget: Some(Money::from_ten_thousandths(-1)),
            ..base
        };
        assert_eq!(
            super::check_input(&negative_budget),
            Err(RouteError::OutOfRange)
        );
    }

    #[test]
    fn a_loss_makes_an_empty_row() {
        let sell = [order("4.50", 95_000_000)];
        let buy = [order("4.00", 95_000_000)];
        let run = RouteInput {
            cargo: m3("950000"),
            ..input(&sell, &buy)
        };
        let result = route(&run).unwrap();
        receipt_agrees(&run);
        assert_eq!(result, row(0, "0", "0", "0", "0", "0", 0));
    }

    #[test]
    fn the_fill_walks_rows_in_order_until_the_hold_is_full() {
        let tritanium = [order("4.00", 100_000)];
        let tritanium_buy = [order("4.60", 100_000)];
        let pyerite = [order("4.00", 6_150_000)];
        let pyerite_buy = [order("4.35", 6_150_000)];
        let inputs = [
            RouteInput {
                type_id: 34,
                ..input(&tritanium, &tritanium_buy)
            },
            RouteInput {
                type_id: 35,
                ..input(&pyerite, &pyerite_buy)
            },
        ];
        assert_eq!(
            fill_hold(&inputs, DEFAULT_CARGO, None, 0, None).expect("a full hold"),
            HoldFill {
                items: vec![
                    FilledItem {
                        type_id: 34,
                        units: 100_000,
                        avg_buy: isk("4.00"),
                    },
                    FilledItem {
                        type_id: 35,
                        units: 6_150_000,
                        avg_buy: isk("4.00"),
                    },
                ],
                volume: m3("62500"),
                cost: isk("25000000"),
                freight: Money::ZERO,
                profit: isk("171562.50"),
            }
        );
    }

    #[test]
    fn a_budget_that_runs_out_mid_item_takes_a_partial_run() {
        let cheap = [order("1.00", 400_000)];
        let cheap_buy = [order("2.00", 400_000)];
        let dear = [order("2.50", 1_000_000)];
        let dear_buy = [order("3.00", 1_000_000)];
        let inputs = [
            RouteInput {
                type_id: 34,
                ..input(&cheap, &cheap_buy)
            },
            RouteInput {
                type_id: 35,
                ..input(&dear, &dear_buy)
            },
        ];
        let fill = fill_hold(&inputs, DEFAULT_CARGO, Some(isk("1000000")), 0, None)
            .expect("a partial second run");
        assert_eq!(
            fill.items,
            vec![
                FilledItem {
                    type_id: 34,
                    units: 400_000,
                    avg_buy: isk("1.00"),
                },
                FilledItem {
                    type_id: 35,
                    units: 240_000,
                    avg_buy: isk("2.50"),
                },
            ]
        );
        assert_eq!(fill.volume, m3("6400"));
        assert_eq!(fill.cost, isk("1000000"));
        assert_eq!(fill.freight, Money::ZERO);
        assert_eq!(fill.profit, isk("406000"));
    }

    #[test]
    fn a_smaller_hold_uses_the_remaining_cargo_not_the_item_cargo() {
        let sell = [order("4.00", 1_000)];
        let buy = [order("5.00", 1_000)];
        let inputs = [input(&sell, &buy)];
        let fill = fill_hold(&inputs, m3("5"), None, 0, None).expect("a hold");
        assert_eq!(
            fill.items,
            vec![FilledItem {
                type_id: 34,
                units: 500,
                avg_buy: isk("4.00"),
            }]
        );
        assert_eq!(fill.volume, m3("5"));
    }

    #[test]
    fn an_empty_hold_or_spent_budget_stops_before_reading_an_item() {
        let sell = [order("-1.00", 10)];
        let buy = [order("5.00", 10)];
        let inputs = [input(&sell, &buy)];
        let empty = HoldFill {
            items: Vec::new(),
            volume: Volume::default(),
            cost: Money::ZERO,
            freight: Money::ZERO,
            profit: Money::ZERO,
        };
        assert_eq!(
            fill_hold(&inputs, Volume::default(), None, 0, None),
            Ok(empty.clone())
        );
        assert_eq!(
            fill_hold(&inputs, DEFAULT_CARGO, Some(Money::ZERO), 0, None),
            Ok(empty)
        );
    }

    #[test]
    fn a_freight_minimum_is_charged_once_on_the_filled_hold() {
        let tritanium = [order("4.00", 100_000)];
        let tritanium_buy = [order("4.60", 100_000)];
        let pyerite = [order("4.00", 100_000)];
        let pyerite_buy = [order("4.60", 100_000)];
        let inputs = [
            RouteInput {
                type_id: 34,
                ..input(&tritanium, &tritanium_buy)
            },
            RouteInput {
                type_id: 35,
                ..input(&pyerite, &pyerite_buy)
            },
        ];
        let card = RateCard {
            minimum: Some(isk("1000000")),
            ..RateCard::default()
        };
        let fill = fill_hold(&inputs, DEFAULT_CARGO, None, 0, Some(&card)).expect("one contract");
        assert_eq!(fill.items.len(), 2);
        assert_eq!(fill.volume, m3("2000"));
        assert_eq!(fill.cost, isk("800000"));
        assert_eq!(fill.freight, isk("1000000"));
        assert_eq!(fill.profit, isk("-949000"));
    }

    #[test]
    fn freight_per_m3_is_charged_once_on_the_filled_hold() {
        let tritanium = [order("4.00", 100_000)];
        let tritanium_buy = [order("4.60", 100_000)];
        let pyerite = [order("4.00", 100_000)];
        let pyerite_buy = [order("4.60", 100_000)];
        let inputs = [
            RouteInput {
                type_id: 34,
                ..input(&tritanium, &tritanium_buy)
            },
            RouteInput {
                type_id: 35,
                ..input(&pyerite, &pyerite_buy)
            },
        ];
        let card = RateCard {
            per_m3: Some(isk("1")),
            ..RateCard::default()
        };
        let fill = fill_hold(&inputs, DEFAULT_CARGO, None, 0, Some(&card)).expect("one contract");
        assert_eq!(fill.volume, m3("2000"));
        // 2,000 m³ at 1 ISK: the 51,000 ISK profit without freight loses 2,000 once.
        assert_eq!(fill.freight, isk("2000"));
        assert_eq!(fill.profit, isk("49000"));
    }

    #[test]
    fn nothing_fitting_leaves_an_empty_fill() {
        let sell = [order("5.00", 100_000)];
        let buy = [order("4.00", 100_000)];
        let inputs = [input(&sell, &buy)];
        let empty = HoldFill {
            items: Vec::new(),
            volume: Volume::default(),
            cost: Money::ZERO,
            freight: Money::ZERO,
            profit: Money::ZERO,
        };
        assert_eq!(
            fill_hold(&inputs, DEFAULT_CARGO, None, 0, None),
            Ok(empty.clone())
        );
        assert_eq!(fill_hold(&[], DEFAULT_CARGO, None, 0, None), Ok(empty));
    }

    #[test]
    fn an_out_of_range_fill_is_an_error() {
        let negative = [order("-0.0001", 10)];
        let buy = [order("5", 10)];
        let inputs = [input(&negative, &buy)];
        assert_eq!(
            fill_hold(&inputs, DEFAULT_CARGO, None, 0, None),
            Err(RouteError::OutOfRange)
        );
    }

    #[test]
    fn errors_say_what_is_wrong() {
        assert_eq!(
            RouteError::OutOfRange.to_string(),
            "the route is outside the supported range"
        );
        let as_error: &dyn std::error::Error = &RouteError::OutOfRange;
        assert_eq!(
            as_error.to_string(),
            "the route is outside the supported range"
        );
    }

    #[test]
    fn the_receipt_matches_the_picture_example() {
        let sell = [
            order("56,900.00", 1_200),
            order("57,070.00", 795),
            order("58,250.00", 1_008),
        ];
        let buy = [order("63,010.00", 1_500), order("62,970.00", 1_503)];
        let run = RouteInput {
            unit_volume: m3("0.1"),
            ..input(&sell, &buy)
        };
        let receipt = receipt_agrees(&run);
        assert_eq!(receipt.row.units, 1_995);
        assert_eq!(receipt.paid, isk("113,650,650.00"));
        assert_eq!(receipt.received, isk("125,685,150.00"));
        assert_eq!(receipt.sales_tax, isk("9,426,386.25"));
        assert_eq!(receipt.broker, Money::ZERO);
        assert_eq!(receipt.freight, Money::ZERO);
        assert_eq!(receipt.row.run_profit, isk("2,608,113.75"));
        assert_eq!(
            receipt.bought,
            vec![order("56,900.00", 1_200), order("57,070.00", 795)]
        );
        assert_eq!(
            receipt.sold,
            vec![order("63,010.00", 1_500), order("62,970.00", 495)]
        );
        assert_eq!(
            receipt.stop,
            Stop::Margin {
                units: 1_008,
                price: isk("58,250.00"),
                per_unit: isk("-2.75"),
            }
        );
    }

    #[test]
    fn the_receipt_stops_for_the_margin() {
        let sell = [
            order("56,900.00", 1_200),
            order("57,070.00", 795),
            order("58,250.00", 1_008),
        ];
        let buy = [order("63,010.00", 1_500), order("62,970.00", 1_503)];
        let run = RouteInput {
            unit_volume: m3("0.1"),
            ..input(&sell, &buy)
        };
        assert!(matches!(
            receipt(&run).expect("a receipt").stop,
            Stop::Margin { .. }
        ));
    }

    #[test]
    fn the_receipt_stops_at_the_hold() {
        let sell = [order("1.00", 100)];
        let buy = [order("2.00", 100)];
        let run = RouteInput {
            unit_volume: m3("1"),
            cargo: m3("50"),
            ..input(&sell, &buy)
        };
        let receipt = receipt_agrees(&run);
        assert_eq!(receipt.row.units, 50);
        assert_eq!(receipt.stop, Stop::Cargo);
    }

    #[test]
    fn the_receipt_stops_at_the_budget() {
        let sell = [order("1.00", 1_000)];
        let buy = [order("2.00", 1_000)];
        let run = RouteInput {
            budget: Some(isk("100.00")),
            ..input(&sell, &buy)
        };
        let receipt = receipt_agrees(&run);
        assert_eq!(receipt.row.units, 100);
        assert_eq!(receipt.stop, Stop::Budget);
    }

    #[test]
    fn the_receipt_stops_at_the_source_book() {
        let sell = [order("1.00", 100)];
        let buy = [order("2.00", 1_000)];
        let run = input(&sell, &buy);
        let receipt = receipt_agrees(&run);
        assert_eq!(receipt.row.units, 100);
        assert_eq!(receipt.stop, Stop::SourceEmpty);
    }

    #[test]
    fn the_receipt_stops_at_the_destination_book() {
        let sell = [order("1.00", 1_000)];
        let buy = [order("2.00", 100)];
        let run = input(&sell, &buy);
        let receipt = receipt_agrees(&run);
        assert_eq!(receipt.row.units, 100);
        assert_eq!(receipt.stop, Stop::DestinationEmpty);
    }
}
