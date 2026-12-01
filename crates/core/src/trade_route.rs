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
    pub run_profit: Money,
    pub net_per_unit: Money,
    pub profit_per_m3: Money,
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

/// What the walk has bought and sold so far, and the sale-price margin to clear.
#[derive(Default)]
struct Walk {
    units: u64,
    materials: Money,
    gross: Money,
    threshold: Money,
    budget_left: Money,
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
    ) -> Result<bool, RouteError> {
        let materials = sell_price
            .checked_mul_qty(take)
            .ok_or(RouteError::OutOfRange)?;
        let gross = buy_price
            .checked_mul_qty(take)
            .ok_or(RouteError::OutOfRange)?;
        let freight = self.slice_freight(variable_card, input, value, take)?;
        let slice = profit(
            gross,
            input.mode,
            input.tax,
            &Costs {
                materials,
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
        let accepted = if input.min_margin == Rate::from_ppm(0) {
            slice.profit > Money::ZERO
        } else {
            slice
                .profit
                .checked_div_qty(take)
                .ok_or(RouteError::OutOfRange)?
                >= threshold
        };
        if accepted {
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
                    .checked_sub(materials)
                    .ok_or(RouteError::OutOfRange)?;
            }
        }
        Ok(accepted)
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

    let mut sell: Vec<(Money, u64)> = input
        .sell_orders
        .iter()
        .map(|order| (order.price, order.units))
        .collect();
    sell.sort_by_key(|(price, _)| *price);
    let mut buy: Vec<(Money, u64)> = input
        .buy_orders
        .iter()
        .map(|order| (order.price, order.units))
        .collect();
    buy.sort_by(|(left, _), (right, _)| right.cmp(left));

    let mut result = Walk {
        budget_left: input.budget.unwrap_or(Money::ZERO),
        ..Walk::default()
    };
    let mut next_buy = 0_usize;

    'walk: for (sell_price, sell_left) in &mut sell {
        while *sell_left > 0 {
            let room = cap
                .checked_sub(result.units)
                .ok_or(RouteError::OutOfRange)?;
            if room == 0 {
                break 'walk;
            }
            let by_budget = match input.budget {
                Some(_) => u64::try_from(
                    result
                        .budget_left
                        .ten_thousandths()
                        .checked_div(sell_price.ten_thousandths())
                        .ok_or(RouteError::OutOfRange)?,
                )
                .map_err(|_error| RouteError::OutOfRange)?,
                None => u64::MAX,
            };
            if by_budget == 0 {
                break 'walk;
            }
            let take = room.min(*sell_left).min(by_budget);

            while let Some((_, buy_left)) = buy.get(next_buy) {
                if *buy_left > 0 {
                    break;
                }
                next_buy = next_buy.checked_add(1).ok_or(RouteError::OutOfRange)?;
            }
            let Some((buy_price, buy_left)) = buy.get_mut(next_buy) else {
                break 'walk;
            };
            let take = take.min(*buy_left);
            if take == 0 {
                break 'walk;
            }

            let accepted =
                result.take_slice(input, variable_card, value, *sell_price, *buy_price, take)?;
            if !accepted {
                break 'walk;
            }

            *sell_left = sell_left.checked_sub(take).ok_or(RouteError::OutOfRange)?;
            *buy_left = buy_left.checked_sub(take).ok_or(RouteError::OutOfRange)?;
        }
    }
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

/// Walk both books and work out the row of the run that still clears the margin.
pub fn route(input: &RouteInput) -> Result<RouteRow, RouteError> {
    check_input(input)?;

    let value = input
        .sell_orders
        .iter()
        .map(|order| order.price)
        .min()
        .unwrap_or(Money::ZERO);
    let variable_card = input.freight.map(variable_card);
    let result = walk(input, variable_card.as_ref(), value)?;

    let full_freight = match input.freight {
        Some(card) => quote_total(card, input, result.units, value)?,
        None => Money::ZERO,
    };
    let run_profit = profit(
        result.gross,
        input.mode,
        input.tax,
        &Costs {
            materials: result.materials,
            freight: full_freight,
            ..Costs::default()
        },
    )
    .map_err(RouteError::Profit)?
    .profit;

    if result.units == 0 {
        return Ok(empty_row());
    }
    let misses_margin = if input.min_margin == Rate::from_ppm(0) {
        run_profit <= Money::ZERO
    } else {
        run_profit
            .checked_div_qty(result.units)
            .ok_or(RouteError::OutOfRange)?
            < result.threshold
    };
    if misses_margin {
        return Ok(empty_row());
    }

    let per_m3 = div_round(
        i128::from(run_profit.ten_thousandths())
            .checked_mul(i128::from(UNIT))
            .ok_or(RouteError::OutOfRange)?,
        i128::from(result.units)
            .checked_mul(i128::from(input.unit_volume.ten_thousandths()))
            .ok_or(RouteError::OutOfRange)?,
    )
    .ok_or(RouteError::OutOfRange)?;

    Ok(RouteRow {
        units: result.units,
        avg_buy: result
            .materials
            .checked_div_qty(result.units)
            .ok_or(RouteError::OutOfRange)?,
        avg_sell: result
            .gross
            .checked_div_qty(result.units)
            .ok_or(RouteError::OutOfRange)?,
        buy_spend: result.materials,
        run_profit,
        net_per_unit: run_profit
            .checked_div_qty(result.units)
            .ok_or(RouteError::OutOfRange)?,
        profit_per_m3: Money::from_ten_thousandths(
            i64::try_from(per_m3).map_err(|_error| RouteError::OutOfRange)?,
        ),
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
        DEFAULT_CARGO, FilledItem, HoldFill, Order, RouteError, RouteInput, RouteRow, fill_hold,
        route,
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
            run_profit: isk(run_profit),
            net_per_unit: isk(net_per_unit),
            profit_per_m3: Money::from_ten_thousandths(profit_per_m3),
        }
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
        let result = route(&input(&sell, &buy)).unwrap();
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
        let result = route(&RouteInput {
            min_margin: rate("3"),
            ..input(&sell, &buy)
        })
        .unwrap();
        assert_eq!(
            result,
            row(40_000, "4.50", "5.05", "180000", "6850", "0.1713", 171_250)
        );
    }

    #[test]
    fn a_margin_uses_the_sell_price() {
        let sell = [order("4.6232", 1)];
        let buy = [order("5.05", 1)];
        let result = route(&RouteInput {
            min_margin: rate("1"),
            ..input(&sell, &buy)
        })
        .unwrap();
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
        let result = route(&RouteInput {
            min_margin: rate("1"),
            freight: Some(&card),
            ..input(&sell, &buy)
        })
        .unwrap();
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
        let result = route(&RouteInput {
            type_id: 44_992,
            unit_volume: m3("0.02"),
            mode: SellMode::SellOrder(BrokerFee::Npc(rate("3"))),
            jumps: 5,
            freight: Some(&card),
            ..input(&sell, &buy)
        })
        .unwrap();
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
    fn a_freight_minimum_does_not_stop_the_walk() {
        let sell = [order("4.00", 100_000), order("4.00", 6_150_000)];
        let buy = [order("4.60", 6_250_000)];
        let card = RateCard {
            minimum: Some(isk("1000000")),
            ..RateCard::default()
        };
        let result = route(&RouteInput {
            freight: Some(&card),
            ..input(&sell, &buy)
        })
        .unwrap();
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
        let result = route(&RouteInput {
            budget: Some(isk("1000000")),
            ..input(&sell, &buy)
        })
        .unwrap();
        assert_eq!(
            result,
            row(
                400_000, "2.50", "3.00", "1000000", "110000", "0.275", 275_000
            )
        );
    }

    #[test]
    fn a_destination_depth_caps_the_walk() {
        let sell = [order("100", 20_000)];
        let buy = [order("110", 12_000)];
        let result = route(&RouteInput {
            unit_volume: m3("5"),
            ..input(&sell, &buy)
        })
        .unwrap();
        assert_eq!(
            result,
            row(12_000, "100", "110", "1200000", "21000", "1.75", 3_500)
        );
    }

    #[test]
    fn a_cargo_cap_floors() {
        let sell = [order("1.00", 10_000)];
        let buy = [order("2.00", 10_000)];
        let result = route(&RouteInput {
            unit_volume: m3("0.0002"),
            cargo: m3("1.0001"),
            tax: Rate::from_ppm(0),
            ..input(&sell, &buy)
        })
        .unwrap();
        assert_eq!(
            result,
            row(5_000, "1", "2", "5000", "5000", "1", 50_000_000)
        );
    }

    #[test]
    fn a_negative_price_is_an_error() {
        let negative = [order("-0.0001", 10)];
        let buy = [order("5", 10)];
        assert_eq!(route(&input(&negative, &buy)), Err(RouteError::OutOfRange));

        let sell = [order("4", 10)];
        assert_eq!(
            route(&RouteInput {
                unit_volume: m3("0"),
                ..input(&sell, &buy)
            }),
            Err(RouteError::OutOfRange)
        );
    }

    #[test]
    fn a_loss_makes_an_empty_row() {
        let sell = [order("4.50", 95_000_000)];
        let buy = [order("4.00", 95_000_000)];
        let result = route(&RouteInput {
            cargo: m3("950000"),
            ..input(&sell, &buy)
        })
        .unwrap();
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
}
