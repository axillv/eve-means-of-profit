//! The warnings a trade route row can carry: a better bid out of reach, a slow sale, a run that
//! rests on one order, a sale far over the 30-day price, a better style, and a cargo over the
//! courier's limit.
//!
//! Every warning carries the numbers its sentence needs; the words live in the application.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use crate::decimal::div_round;
use crate::money::{Money, Rate};
use crate::trade_route::{self, Order, Receipt, RouteInput, RouteRow};

/// Days of trade past which a slow sale is worth mentioning.
pub const DAYS_OF_TRADE: u64 = 3;
/// How far over the 30-day middle a sale must be to be worth mentioning.
pub const OVER_MIDDLE: Rate = Rate::from_ppm(200_000);
/// The share of the profit a rerun must keep for the run not to rest on one order.
pub const ONE_ORDER_SHARE: Rate = Rate::from_ppm(500_000);

/// The side of the trade an order sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderSide {
    /// A destination buy order.
    Buy,
    /// A source sell order.
    Sell,
}

/// Which other style pays more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Better {
    /// Selling into the buy orders now beats listing the cargo.
    SellNow,
    /// Buying from the sell orders now beats placing a buy order.
    BuyNow,
}

/// One warning, with the numbers its sentence shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// Bids in the destination region outbid the best one that reaches the station.
    OutOfReach { orders: u32, best: Money },
    /// The run sells slowly: its units are more than a few days of sales.
    DaysOfTrade {
        days: u64,
        units: u64,
        sold_a_day: u64,
    },
    /// The run rests on one order: without it, less than half the profit is left.
    RestsOnOrder {
        side: OrderSide,
        units: u64,
        price: Money,
        other_profit: Money,
        profit: Money,
    },
    /// The sale is far over the middle of the last 30 days.
    FarFromMiddle {
        percent: i64,
        sell: Money,
        middle: Money,
    },
    /// Another buy or sell style makes more.
    OtherPays {
        better: Better,
        other_profit: Money,
        profit: Money,
    },
    /// The cargo needs more courier contracts than the card allows one to carry.
    CourierContracts {
        contracts: u64,
        spend: Money,
        max_collateral: Money,
    },
}

impl Warning {
    /// The tag the row shows after the item's name.
    pub fn tag(&self) -> String {
        match self {
            Warning::OutOfReach { .. } => "better bid out of reach".to_owned(),
            Warning::DaysOfTrade { days, .. } => format!("{days} days of trade"),
            Warning::RestsOnOrder { .. } => "rests on one order".to_owned(),
            Warning::FarFromMiddle { percent, .. } => {
                format!("{percent}% over 30-day price")
            }
            Warning::OtherPays { better, .. } => match better {
                Better::SellNow => "selling now pays more".to_owned(),
                Better::BuyNow => "buying now pays more".to_owned(),
            },
            Warning::CourierContracts { contracts, .. } => {
                format!("{contracts} courier contracts")
            }
        }
    }
}

/// What the books say about the item, beyond the two sides the walk uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BookFacts {
    /// The destination's units sold a day, when the history is held.
    pub sold_a_day: Option<u64>,
    /// The middle of the destination's last 30 days, when the history is held.
    pub middle: Option<Money>,
    /// How many destination bids miss the station and outbid the best serving one, and the best.
    pub out_of_reach: Option<(u32, Money)>,
}

/// Everything the warnings are worked out from: the row, the input that made it, the other style's
/// rows and what the books say.
pub struct WarningInput<'a> {
    pub row: &'a RouteRow,
    pub input: &'a RouteInput<'a>,
    /// The run with the cargo sold into the buy orders now, when it differs from this row.
    pub sell_now: Option<&'a RouteRow>,
    /// The run with the cargo bought from the sell orders now, when it differs from this row.
    pub from_sell_orders: Option<&'a RouteRow>,
    pub book: BookFacts,
}

/// Every warning the row earns, in the order the row and the receipt show them.
pub fn warnings(data: &WarningInput<'_>) -> Vec<Warning> {
    let mut found = Vec::new();
    if let Some((orders, best)) = data.book.out_of_reach {
        found.push(Warning::OutOfReach { orders, best });
    }
    if let Some(sold_a_day) = data.book.sold_a_day
        && sold_a_day > 0
        && let Some(days) = days_of_trade(data.row.units, sold_a_day)
        && days > DAYS_OF_TRADE
    {
        found.push(Warning::DaysOfTrade {
            days,
            units: data.row.units,
            sold_a_day,
        });
    }
    if let Some(warning) = rests_on_one_order(data) {
        found.push(warning);
    }
    if let Some(middle) = data.book.middle
        && middle > Money::ZERO
        && let Some(percent) = percent_over(data.row.avg_sell, middle)
    {
        found.push(Warning::FarFromMiddle {
            percent,
            sell: data.row.avg_sell,
            middle,
        });
    }
    if let Some(other) = data.sell_now.filter(|other| pays_more(other, data.row)) {
        found.push(Warning::OtherPays {
            better: Better::SellNow,
            other_profit: other.run_profit,
            profit: data.row.run_profit,
        });
    }
    if let Some(other) = data
        .from_sell_orders
        .filter(|other| pays_more(other, data.row))
    {
        found.push(Warning::OtherPays {
            better: Better::BuyNow,
            other_profit: other.run_profit,
            profit: data.row.run_profit,
        });
    }
    if let Some(warning) = courier_contracts(data) {
        found.push(warning);
    }
    found
}

/// Days of sales the units are, rounded up. `None` for no sales or a count that overflows.
fn days_of_trade(units: u64, sold_a_day: u64) -> Option<u64> {
    let one_less = sold_a_day.checked_sub(1)?;
    units.checked_add(one_less)?.checked_div(sold_a_day)
}

/// The percentage the sale is over the middle. `None` until it is strictly over the limit.
fn percent_over(sell: Money, middle: Money) -> Option<i64> {
    let sell = i128::from(sell.ten_thousandths());
    let middle = i128::from(middle.ten_thousandths());
    let over = sell.checked_sub(middle)?;
    let limit = middle.checked_mul(i128::from(OVER_MIDDLE.ppm()))?;
    if over.checked_mul(1_000_000)? <= limit {
        return None;
    }
    let percent = div_round(over.checked_mul(100)?, middle)?;
    i64::try_from(percent).ok()
}

/// Whether the other run makes a profit at all and strictly more than this one.
fn pays_more(other: &RouteRow, row: &RouteRow) -> bool {
    other.units > 0 && other.run_profit > row.run_profit
}

/// The order the run rests on: the largest it uses on either side by units listed, the destination
/// on a tie. Removing it and walking the books again shows the warning when under half the profit
/// is left.
fn rests_on_one_order(data: &WarningInput<'_>) -> Option<Warning> {
    let row = data.row;
    if row.units == 0 {
        return None;
    }
    let receipt: Receipt = trade_route::receipt(data.input).ok()?;
    let (side, index, order) = largest_used(data, &receipt)?;
    let mut sell = data.input.sell_orders.to_vec();
    let mut buy = data.input.buy_orders.to_vec();
    match side {
        OrderSide::Sell => {
            sell.remove(index);
        }
        OrderSide::Buy => {
            buy.remove(index);
        }
    }
    let other_profit = match trade_route::route(&RouteInput {
        sell_orders: &sell,
        buy_orders: &buy,
        ..*data.input
    }) {
        Ok(rerun) if rerun.units > 0 => rerun.run_profit,
        Ok(_) | Err(_) => Money::ZERO,
    };
    let half = row.run_profit.checked_mul_rate(ONE_ORDER_SHARE)?;
    if other_profit >= half {
        return None;
    }
    Some(Warning::RestsOnOrder {
        side,
        units: order.units,
        price: order.price,
        other_profit,
        profit: row.run_profit,
    })
}

/// The largest order the receipt's lines used: its side, its place in that side's list and the
/// order itself. The destination wins a tie; a buy order of the player's own skips the source side.
fn largest_used(data: &WarningInput<'_>, receipt: &Receipt) -> Option<(OrderSide, usize, Order)> {
    let buy = used_order(data.input.buy_orders, &receipt.sold);
    // A buy order of the player's own is placed at the source, so only the destination counts.
    if data.input.buy_fee.is_some() {
        return buy.map(|(index, order)| (OrderSide::Buy, index, order));
    }
    let sell = used_order(data.input.sell_orders, &receipt.bought);
    match (sell, buy) {
        (Some(sell), Some(buy)) if buy.1.units >= sell.1.units => {
            Some((OrderSide::Buy, buy.0, buy.1))
        }
        (Some(sell), _) => Some((OrderSide::Sell, sell.0, sell.1)),
        (None, Some(buy)) => Some((OrderSide::Buy, buy.0, buy.1)),
        (None, None) => None,
    }
}

/// The order one side's receipt lines used, with the smallest listed count that still covers the
/// line: a partly used order is not confused with a larger one at the same price.
fn used_order(orders: &[Order], lines: &[Order]) -> Option<(usize, Order)> {
    let mut best: Option<(usize, Order)> = None;
    for line in lines {
        let found = orders
            .iter()
            .enumerate()
            .filter(|(_, order)| order.price == line.price && order.units >= line.units)
            .min_by_key(|(_, order)| order.units);
        let Some((index, order)) = found else {
            continue;
        };
        if best.is_none_or(|(_, best)| order.units > best.units) {
            best = Some((index, *order));
        }
    }
    best
}

/// The cargo needing more contracts than the courier's largest one carries.
fn courier_contracts(data: &WarningInput<'_>) -> Option<Warning> {
    let max_collateral = data.input.freight?.max_collateral?;
    if max_collateral <= Money::ZERO || data.row.buy_spend <= max_collateral {
        return None;
    }
    let spend = i128::from(data.row.buy_spend.ten_thousandths());
    let max = i128::from(max_collateral.ten_thousandths());
    let up = spend.checked_add(max.checked_sub(1)?)?;
    let contracts = u64::try_from(up.checked_div(max)?).ok()?;
    Some(Warning::CourierContracts {
        contracts,
        spend: data.row.buy_spend,
        max_collateral,
    })
}

#[cfg(test)]
mod tests {
    use super::{Better, BookFacts, OrderSide, Warning, WarningInput, warnings};
    use crate::fees::BrokerFee;
    use crate::freight::RateCard;
    use crate::money::{Money, Rate};
    use crate::profit::SellMode;
    use crate::trade_route::{DEFAULT_CARGO, Order, RouteInput, RouteRow, route};
    use crate::volume::Volume;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an amount")
    }

    fn m3(text: &str) -> Volume {
        Volume::parse_decimal(text).expect("a volume")
    }

    fn order(price: &str, units: u64) -> Order {
        Order {
            price: isk(price),
            units,
        }
    }

    fn row(units: u64, avg_sell: &str, run_profit: &str) -> RouteRow {
        RouteRow {
            units,
            avg_buy: Money::ZERO,
            avg_sell: isk(avg_sell),
            buy_spend: Money::ZERO,
            buy_fees: Money::ZERO,
            run_profit: isk(run_profit),
            net_per_unit: Money::ZERO,
            profit_per_m3: Money::ZERO,
        }
    }

    fn input<'a>(sell: &'a [Order], buy: &'a [Order]) -> RouteInput<'a> {
        RouteInput {
            type_id: 34,
            sell_orders: sell,
            buy_orders: buy,
            unit_volume: m3("0.01"),
            cargo: DEFAULT_CARGO,
            budget: None,
            mode: SellMode::BuyOrders,
            tax: Rate::from_ppm(0),
            buy_fee: None,
            min_margin: Rate::from_ppm(0),
            jumps: 0,
            freight: None,
        }
    }

    fn facts() -> BookFacts {
        BookFacts::default()
    }

    fn empty<'a>(run: &'a RouteInput<'a>, row: &'a RouteRow) -> WarningInput<'a> {
        WarningInput {
            row,
            input: run,
            sell_now: None,
            from_sell_orders: None,
            book: facts(),
        }
    }

    #[test]
    fn a_reachable_bid_raises_only_its_one_warning() {
        let sell = [order("6.00", 100)];
        let buy = [order("5.00", 100)];
        let run = input(&sell, &buy);
        let row = route(&run).expect("a route");
        let mut data = empty(&run, &row);
        assert!(warnings(&data).is_empty());
        data.book.out_of_reach = Some((2, isk("63,500.00")));
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0],
            Warning::OutOfReach {
                orders: 2,
                best: isk("63,500.00")
            }
        );
        assert_eq!(found[0].tag(), "better bid out of reach");
    }

    #[test]
    fn three_days_of_trade_pass_and_one_unit_more_warns() {
        let sell = [order("6.00", 1_000)];
        let buy = [order("5.00", 1_000)];
        let run = input(&sell, &buy);
        let quiet = row(96, "5.00", "1.00");
        let mut data = empty(&run, &quiet);
        data.book.sold_a_day = Some(32);
        assert!(warnings(&data).is_empty(), "exactly three days is quiet");
        let row = row(97, "5.00", "1.00");
        let mut data = empty(&run, &row);
        data.book.sold_a_day = Some(32);
        let found = warnings(&data);
        assert_eq!(found.len(), 1, "one unit more is four days");
        assert_eq!(
            found[0],
            Warning::DaysOfTrade {
                days: 4,
                units: 97,
                sold_a_day: 32
            }
        );
        assert_eq!(found[0].tag(), "4 days of trade");
        data.book.sold_a_day = Some(0);
        assert!(warnings(&data).is_empty(), "no sales means no warning");
        data.book.sold_a_day = None;
        assert!(warnings(&data).is_empty(), "no history means no warning");
    }

    #[test]
    fn a_run_setting_half_its_profit_on_one_order_is_told() {
        let sell = [order("100.00", 500), order("900.00", 500)];
        let buy = [order("2,000.00", 1_000)];
        let run = input(&sell, &buy);
        let row = route(&run).expect("a route");
        let mut data = empty(&run, &row);
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        let Warning::RestsOnOrder {
            side,
            units,
            price,
            other_profit,
            profit,
        } = found[0].clone()
        else {
            panic!("the run rests on one order");
        };
        assert_eq!(side, OrderSide::Buy);
        assert_eq!(units, 1_000);
        assert_eq!(price, isk("2,000.00"));
        assert_eq!(other_profit, Money::ZERO, "no bid is left to sell into");
        assert_eq!(profit, row.run_profit);
        assert_eq!(found[0].tag(), "rests on one order");

        // Two bids of their own leave half the run, which is not under half.
        let sell = [order("100.00", 500), order("900.00", 500)];
        let buy = [order("2,000.00", 500), order("2,000.00", 500)];
        let run = input(&sell, &buy);
        let row = route(&run).expect("a route");
        data = empty(&run, &row);
        assert!(warnings(&data).is_empty(), "the rerun keeps over half");
    }

    #[test]
    fn a_sale_at_twenty_percent_over_the_middle_passes_and_more_warns() {
        let sell = [order("6.00", 100)];
        let buy = [order("5.00", 100)];
        let run = input(&sell, &buy);
        let quiet = row(100, "120.00", "1.00");
        let mut data = empty(&run, &quiet);
        data.book.middle = Some(isk("100.00"));
        assert!(
            warnings(&data).is_empty(),
            "exactly twenty percent is quiet"
        );
        let warned = row(100, "120.01", "1.00");
        let data = WarningInput {
            book: BookFacts {
                middle: Some(isk("100.00")),
                ..facts()
            },
            ..empty(&run, &warned)
        };
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0],
            Warning::FarFromMiddle {
                percent: 20,
                sell: isk("120.01"),
                middle: isk("100.00")
            }
        );
        let warned = row(100, "138.00", "1.00");
        let mut data = WarningInput {
            book: BookFacts {
                middle: Some(isk("100.00")),
                ..facts()
            },
            ..empty(&run, &warned)
        };
        assert_eq!(
            warnings(&data)[0],
            Warning::FarFromMiddle {
                percent: 38,
                sell: isk("138.00"),
                middle: isk("100.00")
            }
        );
        assert_eq!(warnings(&data)[0].tag(), "38% over 30-day price");
        data.book.middle = Some(Money::ZERO);
        assert!(warnings(&data).is_empty(), "no positive middle, no warning");
    }

    #[test]
    fn a_run_that_sells_nothing_does_not_pay_more() {
        let sell = [order("6.00", 100)];
        let buy = [order("5.00", 100)];
        let run = input(&sell, &buy);
        let row = row(100, "5.00", "3,140,000.00");
        let mut data = empty(&run, &row);
        let empty_style = RouteRow {
            units: 0,
            run_profit: Money::parse_isk("3,200,000.00").expect("a profit"),
            ..row
        };
        data.sell_now = Some(&empty_style);
        assert!(
            warnings(&data).is_empty(),
            "a run that sells nothing does not pay more"
        );
    }

    #[test]
    fn a_run_resting_on_a_source_order_names_it() {
        let sell = [order("100.00", 1_000)];
        let buy = [order("2,000.00", 500)];
        let run = input(&sell, &buy);
        let row = route(&run).expect("a route");
        assert_eq!(row.units, 500);
        let data = empty(&run, &row);
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        let Warning::RestsOnOrder {
            side,
            units,
            price,
            other_profit,
            profit,
        } = found[0].clone()
        else {
            panic!("the run rests on one order");
        };
        assert_eq!(side, OrderSide::Sell);
        assert_eq!(units, 1_000);
        assert_eq!(price, isk("100.00"));
        assert_eq!(other_profit, Money::ZERO);
        assert_eq!(profit, row.run_profit);
    }

    #[test]
    fn an_order_at_another_price_does_not_cover_a_line() {
        let sell = [order("100.00", 1_000), order("1,800.00", 500)];
        let buy = [order("2,000.00", 500)];
        let run = input(&sell, &buy);
        let row = route(&run).expect("a route");
        assert_eq!(row.units, 500);
        let data = empty(&run, &row);
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        let Warning::RestsOnOrder {
            side, units, price, ..
        } = found[0].clone()
        else {
            panic!("the run rests on one order");
        };
        assert_eq!(side, OrderSide::Sell);
        assert_eq!(units, 1_000);
        assert_eq!(price, isk("100.00"));
    }

    #[test]
    fn an_equal_second_order_does_not_replace_the_first() {
        let sell = [order("100.00", 1_000), order("100.00", 1_000)];
        let buy = [order("2,000.00", 1_000), order("1,000.00", 1_000)];
        let run = input(&sell, &buy);
        let row = route(&run).expect("a route");
        assert_eq!(row.units, 2_000);
        let data = empty(&run, &row);
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        let Warning::RestsOnOrder {
            side, units, price, ..
        } = found[0].clone()
        else {
            panic!("the run rests on one order");
        };
        assert_eq!(side, OrderSide::Buy);
        assert_eq!(units, 1_000);
        assert_eq!(price, isk("2,000.00"));
    }

    #[test]
    fn a_later_larger_order_replaces_an_earlier_smaller_one() {
        let sell = [order("100.00", 1_000), order("100.00", 1_000)];
        let buy = [order("2,000.00", 500), order("1,900.00", 1_500)];
        let run = input(&sell, &buy);
        let row = route(&run).expect("a route");
        assert_eq!(row.units, 2_000);
        let data = empty(&run, &row);
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        let Warning::RestsOnOrder {
            side, units, price, ..
        } = found[0].clone()
        else {
            panic!("the run rests on one order");
        };
        assert_eq!(side, OrderSide::Buy);
        assert_eq!(units, 1_500);
        assert_eq!(price, isk("1,900.00"));
    }

    #[test]
    fn another_style_that_makes_more_is_told() {
        let sell = [order("6.00", 100)];
        let buy = [order("5.00", 100)];
        let run = input(&sell, &buy);
        let row = row(100, "5.00", "3,140,000.00");
        let mut data = empty(&run, &row);
        let same = RouteRow {
            run_profit: row.run_profit,
            ..row
        };
        data.sell_now = Some(&same);
        assert!(warnings(&data).is_empty(), "an equal run does not win");
        let better = RouteRow {
            run_profit: Money::parse_isk("3,200,000.00").expect("a profit"),
            ..row
        };
        data.sell_now = Some(&better);
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0],
            Warning::OtherPays {
                better: Better::SellNow,
                other_profit: better.run_profit,
                profit: row.run_profit
            }
        );
        assert_eq!(found[0].tag(), "selling now pays more");

        let from_sell = RouteRow {
            run_profit: Money::parse_isk("3,300,000.00").expect("a profit"),
            ..row
        };
        data = empty(&run, &row);
        data.from_sell_orders = Some(&from_sell);
        assert_eq!(warnings(&data)[0].tag(), "buying now pays more");
    }

    #[test]
    fn a_cargo_exactly_at_the_courier_limit_is_quiet_and_over_it_warns() {
        let sell = [order("6.00", 100)];
        let buy = [order("5.00", 100)];
        let mut run = input(&sell, &buy);
        let mut row = row(100, "5.00", "1.00");
        let limit = isk("3,000,000,000.00");
        let card = RateCard {
            max_collateral: Some(limit),
            ..RateCard::default()
        };
        run.freight = Some(&card);
        row.buy_spend = limit;
        let data = empty(&run, &row);
        assert!(
            warnings(&data).is_empty(),
            "exactly the limit is one contract"
        );
        let row = RouteRow {
            buy_spend: limit
                .checked_add(Money::from_ten_thousandths(1))
                .expect("fits"),
            ..row
        };
        let data = empty(&run, &row);
        let found = warnings(&data);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0],
            Warning::CourierContracts {
                contracts: 2,
                spend: row.buy_spend,
                max_collateral: limit
            }
        );
        assert_eq!(found[0].tag(), "2 courier contracts");
        run.freight = None;
        let data = empty(&run, &row);
        assert!(
            warnings(&data).is_empty(),
            "flying it yourself has no limit"
        );
    }

    #[test]
    fn picture_row_warnings() {
        let sell = [order("662.00", 918)];
        let buy = [order("4,414.00", 1_000), order("1,085.00", 1_085)];
        let run = RouteInput {
            tax: Rate::parse_percent("7.5").expect("a rate"),
            ..input(&sell, &buy)
        };
        let row = route(&run).expect("a route");
        assert_eq!(row.units, 918);
        let data = WarningInput {
            book: BookFacts {
                sold_a_day: Some(32),
                ..facts()
            },
            ..empty(&run, &row)
        };
        let found = warnings(&data);
        assert_eq!(found.len(), 2, "the row has two warnings");
        assert_eq!(
            found[0],
            Warning::DaysOfTrade {
                days: 29,
                units: 918,
                sold_a_day: 32
            }
        );
        assert_eq!(
            found[1],
            Warning::RestsOnOrder {
                side: OrderSide::Buy,
                units: 1_000,
                price: isk("4,414.00"),
                other_profit: isk("313,611.75"),
                profit: isk("3,140,432.10")
            }
        );
        assert_eq!(found[0].tag(), "29 days of trade");
        assert_eq!(found[1].tag(), "rests on one order");
    }

    #[test]
    fn a_buy_order_of_the_player_skips_the_source_side() {
        let sell = [order("100.00", 2_000)];
        let buy = [order("2,000.00", 500)];
        let mut run = input(&sell, &buy);
        run.buy_fee = Some(BrokerFee::Npc(Rate::from_ppm(30_000)));
        let row = route(&run).expect("a route");
        let data = empty(&run, &row);
        let found = warnings(&data);
        let Warning::RestsOnOrder { side, .. } = found[0] else {
            panic!("the run rests on one order");
        };
        assert_eq!(
            side,
            OrderSide::Buy,
            "the player's own order is not counted"
        );
    }
}
