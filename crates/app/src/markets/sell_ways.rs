//! The two ways an item is sold at a hub, worked out side by side.
//!
//! "Sell now" sells into the hub's buy orders; "List" places a sell order one step under the
//! cheapest ask. Both totals are exact: tax, the list broker fee and freight are counted once.

use std::collections::BTreeMap;

use mop_core::fees::{BrokerFee, instant_sell, sell_order_per_unit};
use mop_core::freight::unit_charge;
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::price_step::one_step_under;
use mop_core::volume::Volume;
use mop_store::hubs::BuyStyle;
use mop_store::orders::OwnOrder;
use mop_store::plans::SellMode;

use crate::kit::fmt::Separators;
use crate::orders::rows::grouped;

use super::books::{self, Book};
use super::buy_style;
use super::freight::Freight;

/// Ten-thousandths of ISK in one cent.
const TEN_THOUSANDTHS_PER_CENT: i128 = 100;

/// Both ways' profit per unit in ten-thousandths of ISK, when that way has a price.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ways {
    /// Selling into the hub's buy orders.
    pub sell_now: Option<Money>,
    /// Listing one step under the hub's cheapest ask.
    pub list: Option<Money>,
}

impl Ways {
    /// The unit profit of `mode`, or `None` when that way has no price.
    pub fn profit(self, mode: SellMode) -> Option<Money> {
        match mode {
            SellMode::BuyOrders => self.sell_now,
            SellMode::SellOrder => self.list,
        }
    }

    /// Whether `mode` has a price and makes more than nothing.
    pub fn earns(self, mode: SellMode) -> bool {
        self.profit(mode).is_some_and(|profit| profit > Money::ZERO)
    }
}

/// The other way to sell.
pub fn other(mode: SellMode) -> SellMode {
    match mode {
        SellMode::BuyOrders => SellMode::SellOrder,
        SellMode::SellOrder => SellMode::BuyOrders,
    }
}

/// The way in use: the item's saved choice, else the hub or pair setting, unless that setting
/// loses money or has no price and the other way earns.
pub fn in_use(saved: Option<SellMode>, setting: SellMode, ways: Ways) -> SellMode {
    if let Some(saved) = saved {
        return saved;
    }
    let other = other(setting);
    if !ways.earns(setting) && ways.earns(other) {
        other
    } else {
        setting
    }
}

/// What one unit costs from the source: the goods price before the source fee, the full cost
/// including a source buy order's fee, and the fee itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceCost {
    pub goods: Money,
    pub unit_cost: Money,
    pub source_fee: Money,
}

/// The source cost of one unit, or `None` when the source has no usable price.
pub fn source_cost(book: &Book, style: BuyStyle, buy_fee: BrokerFee) -> Option<SourceCost> {
    let goods = match style {
        BuyStyle::SellOrders => book.sell.iter().map(|order| order.price).min()?,
        BuyStyle::BuyOrder => buy_style::bid(book)?,
    };
    let source_fee = match style {
        BuyStyle::SellOrders => Money::ZERO,
        BuyStyle::BuyOrder => books::fee_up(goods, buy_fee)?,
    };
    let unit_cost = goods.checked_add(source_fee)?;
    Some(SourceCost {
        goods,
        unit_cost,
        source_fee,
    })
}

/// The per-unit freight charge of one unit, or `None` when the card cannot carry one unit.
pub fn freight_unit(
    freight: &Freight,
    type_id: TypeId,
    unit_volume: Volume,
    goods: Money,
) -> Option<Money> {
    match freight.unit_card() {
        Some(card) => unit_charge(&card, type_id, unit_volume, goods)
            .ok()
            .map(|charge| charge.total),
        None => Some(Money::ZERO),
    }
}

/// Both ways' profit per unit after tax, the list broker fee and freight.
pub fn unit_profits(
    book: &Book,
    unit_cost: Money,
    unit_freight: Money,
    tax: Rate,
    sell_fee: BrokerFee,
) -> Ways {
    let sell_now = book
        .buy
        .iter()
        .filter(|order| order.units > 0)
        .map(|order| order.price)
        .max()
        .and_then(|price| {
            let sale = instant_sell(price, tax).ok()?;
            sale.net.checked_sub(unit_cost)?.checked_sub(unit_freight)
        });
    let list = book.best_ask.and_then(one_step_under).and_then(|price| {
        let sale = sell_order_per_unit(price, sell_fee, tax).ok()?;
        sale.net.checked_sub(unit_cost)?.checked_sub(unit_freight)
    });
    Ways { sell_now, list }
}

/// The listed units of the player's own sell orders for one type, or `None` on overflow.
pub fn listed_units(orders: Option<&[OwnOrder]>) -> Option<u64> {
    let Some(orders) = orders else {
        return Some(0);
    };
    orders
        .iter()
        .try_fold(0_u64, |sum, order| sum.checked_add(order.volume_remain))
}

/// How long a list order takes to sell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeToSell {
    AtOnce,
    UnderADay,
    /// Whole days, rounded half up.
    Days(u64),
    NoSales,
}

/// The freight line of the comparison card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreightLine {
    NotCounted,
    SelfCarried,
    Unknown(String),
    Card,
}

/// One way's column in the comparison card. Amounts shown with a sign are stored as positive
/// magnitudes; `tax_fees` and `freight` are positive amounts taken away from the price.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Side {
    pub price: Option<Money>,
    pub tax_fees: Option<Money>,
    pub freight: Option<Money>,
    pub profit_unit: Option<Money>,
    pub units: Option<u64>,
    pub profit: Option<Money>,
    pub time: Option<TimeToSell>,
}

impl Side {
    fn missing() -> Self {
        Self {
            price: None,
            tax_fees: None,
            freight: None,
            profit_unit: None,
            units: None,
            profit: None,
            time: None,
        }
    }
}

/// Everything the comparison card shows for one item, already worked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    pub sell_now: Side,
    pub list: Side,
    pub source_label: String,
    pub source_price: Money,
    pub source_fee: Option<(Rate, Money)>,
    pub freight: FreightLine,
    pub excl_freight: bool,
    pub listed: u64,
    pub sold_week: Option<u64>,
}

/// The values one comparison card is worked out from.
#[derive(Debug, Clone)]
pub struct CompareInput<'a> {
    pub book: &'a Book,
    pub source_price: Money,
    pub unit_cost: Money,
    pub unit_freight: Money,
    pub tax: Rate,
    pub sell_fee: BrokerFee,
    pub source_fee_rate: Option<Rate>,
    pub freight: &'a Freight,
    /// The row's units to buy; zero shows all the buy orders that earn.
    pub units_to_buy: u64,
    pub listed: u64,
    pub sold_week: Option<u64>,
    pub source_label: String,
    pub ways: Ways,
}

/// Builds the comparison card of one row.
pub fn compare(input: &CompareInput<'_>) -> Comparison {
    let freight = match input.freight {
        Freight::NotCounted => FreightLine::NotCounted,
        Freight::Myself => FreightLine::SelfCarried,
        Freight::Unknown(reason) => FreightLine::Unknown(reason.clone()),
        Freight::Card { .. } => FreightLine::Card,
    };
    let excl_freight = matches!(input.freight, Freight::NotCounted | Freight::Unknown(_));
    let counted = matches!(input.freight, Freight::Card { .. });
    let source_price = cents(input.source_price)
        .and_then(from_cents)
        .unwrap_or(Money::ZERO);
    let source_fee_exact = input
        .unit_cost
        .checked_sub(input.source_price)
        .unwrap_or(Money::ZERO);
    let source_fee = cents(source_fee_exact)
        .and_then(from_cents)
        .unwrap_or(Money::ZERO);
    let source_fee = match input.source_fee_rate {
        Some(rate) if source_fee > Money::ZERO => Some((rate, source_fee)),
        _ => None,
    };
    let sell_now = sell_now_side(input, counted);
    let list = list_side(input, counted);
    Comparison {
        sell_now,
        list,
        source_label: input.source_label.clone(),
        source_price,
        source_fee,
        freight,
        excl_freight,
        listed: input.listed,
        sold_week: input.sold_week,
    }
}

fn list_side(input: &CompareInput<'_>, freight_counted: bool) -> Side {
    let Some(price) = input.book.best_ask.and_then(one_step_under) else {
        return Side::missing();
    };
    let Ok(sale) = sell_order_per_unit(price, input.sell_fee, input.tax) else {
        return Side::missing();
    };
    let Some(tax_fees) = sale
        .tax
        .checked_add(sale.broker)
        .and_then(|value| value.checked_add(sale.scc))
    else {
        return Side::missing();
    };
    let Some(profit_unit) = input.ways.list else {
        return Side::missing();
    };
    let Some(profit) = profit_unit.checked_mul_qty(input.units_to_buy) else {
        return Side::missing();
    };
    let time = list_time(input.listed, input.units_to_buy, input.sold_week);
    build_side(
        input,
        price,
        tax_fees,
        profit_unit,
        profit,
        input.units_to_buy,
        time,
        freight_counted,
    )
}

fn sell_now_side(input: &CompareInput<'_>, freight_counted: bool) -> Side {
    if !input.book.buy.iter().any(|order| order.units > 0) {
        return Side::missing();
    }
    if let Some(walked) = walk_buy_orders(input) {
        let Some(tax_fees) = walked.tax_total.checked_div_qty(walked.units) else {
            return Side::missing();
        };
        let Some(profit_unit) = walked.profit_total.checked_div_qty(walked.units) else {
            return Side::missing();
        };
        return build_side(
            input,
            walked.price,
            tax_fees,
            profit_unit,
            walked.profit_total,
            walked.units,
            TimeToSell::AtOnce,
            freight_counted,
        );
    }
    // Nothing earns: show the best buy order's own unit profit and zero units taken.
    let Some(best) = input
        .book
        .buy
        .iter()
        .filter(|order| order.units > 0)
        .map(|order| order.price)
        .max()
    else {
        return Side::missing();
    };
    let Ok(sale) = instant_sell(best, input.tax) else {
        return Side::missing();
    };
    let Some(profit_unit) = input.ways.sell_now else {
        return Side::missing();
    };
    build_side(
        input,
        best,
        sale.tax,
        profit_unit,
        Money::ZERO,
        0,
        TimeToSell::AtOnce,
        freight_counted,
    )
}

struct Walked {
    units: u64,
    price: Money,
    tax_total: Money,
    profit_total: Money,
}

/// Walks the hub's buy orders from the highest price down, taking only orders that still earn.
fn walk_buy_orders(input: &CompareInput<'_>) -> Option<Walked> {
    let mut orders: Vec<_> = input
        .book
        .buy
        .iter()
        .filter(|order| order.units > 0)
        .copied()
        .collect();
    orders.sort_by_key(|order| std::cmp::Reverse(order.price));
    let cap = if input.units_to_buy > 0 {
        input.units_to_buy
    } else {
        u64::MAX
    };
    let mut remaining = cap;
    let mut units = 0_u64;
    let mut gross = Money::ZERO;
    let mut tax_total = Money::ZERO;
    let mut profit_total = Money::ZERO;
    for order in orders {
        if remaining == 0 {
            break;
        }
        let Ok(sale) = instant_sell(order.price, input.tax) else {
            break;
        };
        let Some(unit_profit) = sale
            .net
            .checked_sub(input.unit_cost)
            .and_then(|value| value.checked_sub(input.unit_freight))
        else {
            break;
        };
        if unit_profit <= Money::ZERO {
            break;
        }
        let take = remaining.min(order.units);
        if take == 0 {
            continue;
        }
        let slice_gross = order.price.checked_mul_qty(take)?;
        let slice_tax = sale.tax.checked_mul_qty(take)?;
        let slice_profit = unit_profit.checked_mul_qty(take)?;
        gross = gross.checked_add(slice_gross)?;
        tax_total = tax_total.checked_add(slice_tax)?;
        profit_total = profit_total.checked_add(slice_profit)?;
        units = units.checked_add(take)?;
        remaining = remaining.checked_sub(take)?;
    }
    if units == 0 {
        return None;
    }
    Some(Walked {
        units,
        price: gross.checked_div_qty(units)?,
        tax_total,
        profit_total,
    })
}

/// Rounds one unit's parts to cents and makes the displayed cost lines add up exactly.
#[expect(
    clippy::too_many_arguments,
    reason = "one side of a comparison: price, fees, profit, units, time and whether freight is counted"
)]
fn build_side(
    input: &CompareInput<'_>,
    price: Money,
    tax_fees: Money,
    profit_unit: Money,
    profit: Money,
    units: u64,
    time: TimeToSell,
    freight_counted: bool,
) -> Side {
    let (Some(price_c), Some(tax_c), Some(profit_c), Some(source_c), Some(source_fee_c)) = (
        cents(price),
        cents(tax_fees),
        cents(profit_unit),
        cents(input.source_price),
        cents(
            input
                .unit_cost
                .checked_sub(input.source_price)
                .unwrap_or(Money::ZERO),
        ),
    ) else {
        return Side::missing();
    };
    let (tax_c, freight_c) = if freight_counted {
        let Some(freight_c) = price_c
            .checked_sub(tax_c)
            .and_then(|value| value.checked_sub(source_c))
            .and_then(|value| value.checked_sub(source_fee_c))
            .and_then(|value| value.checked_sub(profit_c))
        else {
            return Side::missing();
        };
        (tax_c, Some(freight_c))
    } else {
        let Some(tax_c) = price_c
            .checked_sub(source_c)
            .and_then(|value| value.checked_sub(source_fee_c))
            .and_then(|value| value.checked_sub(profit_c))
        else {
            return Side::missing();
        };
        (tax_c, None)
    };
    Side {
        price: from_cents(price_c),
        tax_fees: from_cents(tax_c),
        freight: freight_c.and_then(from_cents),
        profit_unit: from_cents(profit_c),
        units: Some(units),
        profit: Some(profit),
        time: Some(time),
    }
}

fn list_time(listed: u64, units: u64, sold_week: Option<u64>) -> TimeToSell {
    let Some(sold_week) = sold_week.filter(|week| *week > 0) else {
        return TimeToSell::NoSales;
    };
    let Some(total) = listed.checked_add(units) else {
        return TimeToSell::NoSales;
    };
    if total == 0 {
        return TimeToSell::UnderADay;
    }
    let Some(numerator) = i128::from(total).checked_mul(7) else {
        return TimeToSell::NoSales;
    };
    let denominator = i128::from(sold_week);
    let Some(doubled) = numerator.checked_mul(2) else {
        return TimeToSell::NoSales;
    };
    if doubled < denominator {
        return TimeToSell::UnderADay;
    }
    let Some(rounded) = doubled
        .checked_add(denominator)
        .and_then(|value| value.checked_div(denominator.checked_mul(2)?))
    else {
        return TimeToSell::NoSales;
    };
    let Ok(days) = u64::try_from(rounded) else {
        return TimeToSell::NoSales;
    };
    if days == 0 {
        TimeToSell::UnderADay
    } else {
        TimeToSell::Days(days)
    }
}

fn cents(amount: Money) -> Option<i128> {
    let raw = i128::from(amount.ten_thousandths());
    let magnitude = raw.checked_abs()?;
    let rounded = magnitude
        .checked_add(50)?
        .checked_div(TEN_THOUSANDTHS_PER_CENT)?;
    if raw < 0 {
        rounded.checked_neg()
    } else {
        Some(rounded)
    }
}

fn from_cents(cents: i128) -> Option<Money> {
    cents
        .checked_mul(TEN_THOUSANDTHS_PER_CENT)
        .and_then(|value| i64::try_from(value).ok())
        .map(Money::from_ten_thousandths)
}

/// A rate of units sold a day, written whole from ten up and with one decimal below.
pub fn per_day_text(week_units: u64, sep: Separators) -> String {
    let product = i128::from(week_units).checked_mul(10).unwrap_or(0);
    let quotient = product.checked_div(7).unwrap_or(0);
    let remainder = product.checked_rem(7).unwrap_or(0);
    let tenths = if remainder.checked_mul(2).unwrap_or(0) >= 7 {
        quotient.checked_add(1).unwrap_or(quotient)
    } else {
        quotient
    };
    if tenths < 100 {
        if tenths == 0 {
            return "0".to_owned();
        }
        let whole = tenths.checked_div(10).unwrap_or(0);
        let part = tenths.checked_rem(10).unwrap_or(0);
        return format!("{whole}{}{part}", sep.decimal());
    }
    let rounded = tenths
        .checked_add(5)
        .unwrap_or(tenths)
        .checked_div(10)
        .unwrap_or(0);
    let Ok(whole) = u64::try_from(rounded) else {
        return "0".to_owned();
    };
    let digits = whole.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(sep.group());
        }
        out.push(digit);
    }
    out
}

/// A count of units grouped for the player's separators.
pub fn grouped_units(value: u64) -> String {
    grouped(value)
}

/// Both ways and the way in use for one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowWays {
    pub ways: Ways,
    pub chosen: SellMode,
}

/// All the ways of every type keyed by type, for the Restock view.
pub type WayMap = BTreeMap<TypeId, RowWays>;

#[cfg(test)]
mod tests {
    use mop_core::money::{Money, Rate};
    use mop_core::volume::Volume;

    use super::*;
    use crate::markets::books::Book;
    use crate::markets::freight::Freight;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn book(buy: &[(&str, u64)], best_ask: Option<&str>) -> Book {
        Book {
            type_id: 587,
            fetched_at: 0,
            unit_volume: Volume::parse_decimal("5").expect("a volume"),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: buy
                .iter()
                .map(|(price, units)| mop_core::trade_route::Order {
                    price: isk(price),
                    units: *units,
                })
                .collect(),
            best_ask: best_ask.map(isk),
        }
    }

    fn tax() -> Rate {
        Rate::parse_percent("3.37").expect("a tax rate")
    }

    fn broker() -> BrokerFee {
        BrokerFee::Npc(Rate::parse_percent("1").expect("a broker rate"))
    }

    fn picture_freight() -> Freight {
        Freight::Card {
            name: "Alliance courier".to_owned(),
            card: mop_core::freight::RateCard::default(),
            jumps: 0,
        }
    }

    fn picture_input<'a>(book: &'a Book, freight: &'a Freight) -> CompareInput<'a> {
        let unit_cost = isk("762,300.00");
        let unit_freight = isk("9,123.00");
        let ways = unit_profits(book, unit_cost, unit_freight, tax(), broker());
        CompareInput {
            book,
            source_price: unit_cost,
            unit_cost,
            unit_freight,
            tax: tax(),
            sell_fee: broker(),
            source_fee_rate: None,
            freight,
            units_to_buy: 262,
            listed: 22,
            sold_week: Some(315),
            source_label: "Jita sell".to_owned(),
            ways,
        }
    }

    #[test]
    fn the_picture_hobgoblin_has_both_ways_and_their_totals() {
        let book = book(&[("1,000,000.00", 120)], Some("1,090,000.00"));
        let freight = picture_freight();
        let input = picture_input(&book, &freight);
        assert_eq!(
            input.ways,
            Ways {
                sell_now: Some(isk("194,877.00")),
                list: Some(isk("269,987.70")),
            }
        );
        let comparison = compare(&input);
        assert_eq!(comparison.sell_now.price, Some(isk("1,000,000.00")));
        assert_eq!(comparison.sell_now.tax_fees, Some(isk("33,700.00")));
        assert_eq!(comparison.sell_now.profit_unit, Some(isk("194,877.00")));
        assert_eq!(comparison.sell_now.units, Some(120));
        assert_eq!(comparison.sell_now.profit, Some(isk("23,385,240.00")));
        assert_eq!(comparison.sell_now.time, Some(TimeToSell::AtOnce));

        assert_eq!(comparison.list.price, Some(isk("1,089,000.00")));
        assert_eq!(comparison.list.tax_fees, Some(isk("47,589.30")));
        assert_eq!(comparison.list.profit_unit, Some(isk("269,987.70")));
        assert_eq!(comparison.list.units, Some(262));
        assert_eq!(comparison.list.profit, Some(isk("70,736,777.40")));
        assert_eq!(comparison.list.time, Some(TimeToSell::Days(6)));
        assert_eq!(comparison.source_price, isk("762,300.00"));
        assert_eq!(comparison.sell_now.freight, Some(isk("9,123.00")));
        assert_eq!(comparison.list.freight, Some(isk("9,123.00")));
    }

    #[test]
    fn choose_prefers_a_saved_choice_then_the_setting_and_falls_back_when_it_loses() {
        let earns_both = Ways {
            sell_now: Some(isk("10.00")),
            list: Some(isk("20.00")),
        };
        assert_eq!(
            in_use(Some(SellMode::SellOrder), SellMode::BuyOrders, earns_both),
            SellMode::SellOrder
        );
        assert_eq!(
            in_use(None, SellMode::BuyOrders, earns_both),
            SellMode::BuyOrders
        );
        let only_list = Ways {
            sell_now: Some(isk("-1.00")),
            list: Some(isk("20.00")),
        };
        assert_eq!(
            in_use(None, SellMode::BuyOrders, only_list),
            SellMode::SellOrder
        );
        assert_eq!(
            in_use(Some(SellMode::BuyOrders), SellMode::BuyOrders, only_list),
            SellMode::BuyOrders
        );
        let no_sell_now = Ways {
            sell_now: None,
            list: Some(isk("20.00")),
        };
        assert_eq!(
            in_use(None, SellMode::BuyOrders, no_sell_now),
            SellMode::SellOrder
        );
        let neither = Ways {
            sell_now: Some(isk("-1.00")),
            list: Some(isk("-2.00")),
        };
        assert_eq!(
            in_use(None, SellMode::BuyOrders, neither),
            SellMode::BuyOrders
        );
    }

    #[test]
    fn a_way_without_a_price_shows_no_value() {
        let book = book(&[], None);
        let ways = unit_profits(&book, isk("100.00"), Money::ZERO, tax(), broker());
        assert_eq!(ways, Ways::default());
        let freight = picture_freight();
        let input = picture_input(&book, &freight);
        let comparison = compare(&input);
        assert_eq!(comparison.sell_now, Side::missing());
        assert_eq!(comparison.list, Side::missing());
    }

    #[test]
    fn list_time_rounds_with_a_plus_and_under_half_a_day() {
        assert_eq!(list_time(22, 262, Some(315)), TimeToSell::Days(6));
        assert_eq!(list_time(0, 1, Some(700)), TimeToSell::UnderADay);
        assert_eq!(list_time(0, 5, Some(70)), TimeToSell::Days(1));
        assert_eq!(list_time(0, 0, None), TimeToSell::NoSales);
        assert_eq!(list_time(0, 0, Some(0)), TimeToSell::NoSales);
    }

    #[test]
    fn sell_now_walks_orders_at_their_real_prices() {
        let book = book(
            &[("1,000,000.00", 100), ("900,000.00", 100)],
            Some("1,090,000.00"),
        );
        let freight = picture_freight();
        let mut input = picture_input(&book, &freight);
        input.units_to_buy = 100;
        let comparison = compare(&input);
        assert_eq!(comparison.sell_now.units, Some(100));
        // One average price line of the order walked.
        assert_eq!(comparison.sell_now.price, Some(isk("1,000,000.00")));
        assert_eq!(comparison.sell_now.profit_unit, Some(isk("194,877.00")));
        assert_eq!(comparison.sell_now.profit, Some(isk("19,487,700.00")));

        let mut both = input;
        both.units_to_buy = 150;
        let comparison = compare(&both);
        assert_eq!(comparison.sell_now.units, Some(150));
        assert_eq!(comparison.sell_now.price, Some(isk("966,666.67")));
    }
}
