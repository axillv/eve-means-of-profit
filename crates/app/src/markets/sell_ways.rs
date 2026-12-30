//! The two ways an item is sold at a hub, worked out side by side.
//!
//! "Sell now" sells into the hub's buy orders; "List" places a sell order one step under the
//! cheapest ask. Both totals are exact: tax, the list broker fee and freight are counted once.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::BTreeMap;

use mop_core::fees::{BrokerFee, instant_sell, sell_order, sell_order_per_unit};
use mop_core::freight::unit_charge;
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::price_step::one_step_under;
use mop_core::restock::Sold;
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

/// The price one unit sells at in `mode`: the hub's best buy order, or one step under its
/// cheapest ask. `None` when there is no such price.
pub fn sale_price(book: &Book, mode: SellMode) -> Option<Money> {
    match mode {
        SellMode::BuyOrders => book
            .buy
            .iter()
            .filter(|order| order.units > 0)
            .map(|order| order.price)
            .max(),
        SellMode::SellOrder => book.best_ask.and_then(one_step_under),
    }
}

/// The profit per unit of one listing at `price`, after tax, the list broker fee, the unit
/// cost and freight; `None` when the sale does not fit.
pub fn listing_profit(
    price: Money,
    unit_cost: Money,
    unit_freight: Money,
    tax: Rate,
    sell_fee: BrokerFee,
) -> Option<Money> {
    let sale = sell_order_per_unit(price, sell_fee, tax).ok()?;
    sale.net.checked_sub(unit_cost)?.checked_sub(unit_freight)
}

/// Both ways' profit per unit after tax, the list broker fee and freight.
pub fn unit_profits(
    book: &Book,
    unit_cost: Money,
    unit_freight: Money,
    tax: Rate,
    sell_fee: BrokerFee,
) -> Ways {
    let sell_now = sale_price(book, SellMode::BuyOrders).and_then(|price| {
        let sale = instant_sell(price, tax).ok()?;
        sale.net.checked_sub(unit_cost)?.checked_sub(unit_freight)
    });
    let list = sale_price(book, SellMode::SellOrder)
        .and_then(|price| listing_profit(price, unit_cost, unit_freight, tax, sell_fee));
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Side {
    pub price: Option<Money>,
    pub tax_fees: Option<Money>,
    pub freight: Option<Money>,
    pub profit_unit: Option<Money>,
    pub units: Option<u64>,
    pub profit: Option<Money>,
    pub time: Option<TimeToSell>,
    /// The per-unit sales tax, rounded to cents for the hover receipt.
    pub tax: Option<Money>,
    /// The per-unit broker fee and structure SCC, rounded to cents for the hover receipt.
    pub sale_fee: Option<Money>,
    /// The exact total freight taken from `profit`.
    pub freight_taken: Option<Money>,
    /// The exact total profit before freight: `profit` plus `freight_taken`.
    pub before_freight: Option<Money>,
}

impl Side {
    fn missing() -> Self {
        Self::default()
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
    pub sold: Option<Sold>,
}

impl Comparison {
    /// The column of the way in use.
    pub fn side(&self, mode: SellMode) -> &Side {
        match mode {
            SellMode::BuyOrders => &self.sell_now,
            SellMode::SellOrder => &self.list,
        }
    }
}

/// The values one comparison card is worked out from.
#[derive(Debug, Clone)]
pub struct CompareInput<'a> {
    pub book: &'a Book,
    /// The goods' average price paid for one unit; the cheapest when `units_to_buy` is zero.
    pub source_price: Money,
    pub unit_cost: Money,
    pub unit_freight: Money,
    pub tax: Rate,
    pub sell_fee: BrokerFee,
    pub source_fee_rate: Option<Rate>,
    pub freight: &'a Freight,
    /// The row's units; both ways sell at most these.
    pub units_to_buy: u64,
    pub listed: u64,
    pub sold: Option<Sold>,
    pub source_label: String,
    pub ways: Ways,
}

/// The numbers one row's sales are worked out from.
#[derive(Debug, Clone, Copy)]
pub struct RowInput<'a> {
    pub book: &'a Book,
    /// The row's units: how many it has to sell.
    pub units: u64,
    /// The goods' average price paid for one unit; the cheapest when `units` is zero.
    pub paid: Money,
    /// The broker fee of a source buy order for one unit, or `None` for sell orders.
    pub buy_fee: Option<Money>,
    /// The freight of one unit at `paid`.
    pub unit_freight: Money,
    /// Whether a freight card charges the profit; otherwise the side has no freight line.
    pub freight_counted: bool,
    pub tax: Rate,
    pub sell_fee: BrokerFee,
}

/// Both ways to sell one row, worked out once from its units and the price actually paid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowSides {
    pub sell_now: Side,
    pub list: Side,
}

impl RowSides {
    fn missing() -> Self {
        Self {
            sell_now: Side::missing(),
            list: Side::missing(),
        }
    }
}

/// Works out one row's two ways to sell from its units, the goods' average price paid for them
/// (the cheapest when there are none), any source buy order's fee and the freight of one unit at
/// that average.
///
/// The listed order's broker fee is charged once on the whole order for the total profit; the
/// per-unit lines use the rates rounded to cents so the comparison card's lines add up.
pub fn row(input: &RowInput<'_>) -> RowSides {
    let buy_fee = input.buy_fee.unwrap_or(Money::ZERO);
    let Some(unit_cost) = input.paid.checked_add(buy_fee) else {
        return RowSides::missing();
    };
    RowSides {
        sell_now: sell_now_sale(input, unit_cost),
        list: list_sale(input, unit_cost),
    }
}

/// One listed sell order's numbers: per-unit lines and the whole order's exact total.
fn list_sale(input: &RowInput<'_>, unit_cost: Money) -> Side {
    let Some(price) = input.book.best_ask.and_then(one_step_under) else {
        return Side::missing();
    };
    let Ok(unit_sale) = sell_order_per_unit(price, input.sell_fee, input.tax) else {
        return Side::missing();
    };
    let Some(fee) = unit_sale.broker.checked_add(unit_sale.scc) else {
        return Side::missing();
    };
    let Some(profit_unit) = unit_sale
        .net
        .checked_sub(unit_cost)
        .and_then(|value| value.checked_sub(input.unit_freight))
    else {
        return Side::missing();
    };
    let Some(profit) = list_profit(input, price, unit_cost) else {
        return Side::missing();
    };
    let Some(freight_taken) = input.unit_freight.checked_mul_qty(input.units) else {
        return Side::missing();
    };
    let Some(before_freight) = profit.checked_add(freight_taken) else {
        return Side::missing();
    };
    shown_side(
        input,
        price,
        unit_sale.tax,
        fee,
        profit_unit,
        input.units,
        profit,
        freight_taken,
        before_freight,
    )
}

/// The exact total profit of a listed order: its broker and sales tax are charged once on the
/// whole order's value, and no fee is charged when no units are listed.
fn list_profit(input: &RowInput<'_>, price: Money, unit_cost: Money) -> Option<Money> {
    if input.units == 0 {
        return Some(Money::ZERO);
    }
    let gross = price.checked_mul_qty(input.units)?;
    let sale = sell_order(gross, input.sell_fee, input.tax).ok()?;
    let cost = unit_cost.checked_mul_qty(input.units)?;
    let freight = input.unit_freight.checked_mul_qty(input.units)?;
    sale.net.checked_sub(cost)?.checked_sub(freight)
}

/// Selling into the hub's buy orders: the average over the orders taken that still earn, at most
/// the row's units; when none earns, the best buy order's own result with no units taken.
#[expect(
    clippy::too_many_lines,
    reason = "one row's sell-now walk over the hub's buy orders and the no-buyer fallback"
)]
fn sell_now_sale(input: &RowInput<'_>, unit_cost: Money) -> Side {
    let mut orders: Vec<_> = input
        .book
        .buy
        .iter()
        .filter(|order| order.units > 0)
        .copied()
        .collect();
    orders.sort_by_key(|order| std::cmp::Reverse(order.price));
    let Some(&best) = orders.first() else {
        return Side::missing();
    };
    let mut remaining = input.units;
    let mut units = 0_u64;
    let mut gross = Money::ZERO;
    let mut tax_total = Money::ZERO;
    let mut profit_total = Money::ZERO;
    for order in &orders {
        if remaining == 0 {
            break;
        }
        let Ok(sale) = instant_sell(order.price, input.tax) else {
            break;
        };
        let Some(unit_profit) = sale
            .net
            .checked_sub(unit_cost)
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
        let (Some(slice_gross), Some(slice_tax), Some(slice_profit)) = (
            order.price.checked_mul_qty(take),
            sale.tax.checked_mul_qty(take),
            unit_profit.checked_mul_qty(take),
        ) else {
            break;
        };
        let (
            Some(next_units),
            Some(next_gross),
            Some(next_tax),
            Some(next_profit),
            Some(next_remaining),
        ) = (
            units.checked_add(take),
            gross.checked_add(slice_gross),
            tax_total.checked_add(slice_tax),
            profit_total.checked_add(slice_profit),
            remaining.checked_sub(take),
        )
        else {
            break;
        };
        units = next_units;
        gross = next_gross;
        tax_total = next_tax;
        profit_total = next_profit;
        remaining = next_remaining;
    }
    if units > 0 {
        let (Some(price), Some(tax), Some(profit_unit), Some(freight_taken), Some(before_freight)) = (
            gross.checked_div_qty(units),
            tax_total.checked_div_qty(units),
            profit_total.checked_div_qty(units),
            input.unit_freight.checked_mul_qty(units),
            input
                .unit_freight
                .checked_mul_qty(units)
                .and_then(|freight| profit_total.checked_add(freight)),
        ) else {
            return Side::missing();
        };
        return shown_side(
            input,
            price,
            tax,
            Money::ZERO,
            profit_unit,
            units,
            profit_total,
            freight_taken,
            before_freight,
        );
    }
    let Ok(sale) = instant_sell(best.price, input.tax) else {
        return Side::missing();
    };
    let Some(profit_unit) = sale
        .net
        .checked_sub(unit_cost)
        .and_then(|value| value.checked_sub(input.unit_freight))
    else {
        return Side::missing();
    };
    shown_side(
        input,
        best.price,
        sale.tax,
        Money::ZERO,
        profit_unit,
        0,
        Money::ZERO,
        Money::ZERO,
        Money::ZERO,
    )
}

/// Rounds one unit's parts to cents and makes the displayed cost lines add up to the profit.
#[expect(
    clippy::too_many_arguments,
    reason = "one side of a comparison: price, tax, fees, profit, units and its exact totals"
)]
fn shown_side(
    input: &RowInput<'_>,
    price: Money,
    tax: Money,
    fee: Money,
    profit_unit: Money,
    units: u64,
    profit: Money,
    freight_taken: Money,
    before_freight: Money,
) -> Side {
    let buy_fee = input.buy_fee.unwrap_or(Money::ZERO);
    let (Some(price_c), Some(tax_c), Some(fee_c), Some(profit_c), Some(source_c), Some(buy_fee_c)) = (
        cents(price),
        cents(tax),
        cents(fee),
        cents(profit_unit),
        cents(input.paid),
        cents(buy_fee),
    ) else {
        return Side::missing();
    };
    let Some(tax_fees_c) = tax_c.checked_add(fee_c) else {
        return Side::missing();
    };
    let (tax_fees_c, freight_c) = if input.freight_counted {
        let Some(freight_c) = price_c
            .checked_sub(tax_fees_c)
            .and_then(|value| value.checked_sub(source_c))
            .and_then(|value| value.checked_sub(buy_fee_c))
            .and_then(|value| value.checked_sub(profit_c))
        else {
            return Side::missing();
        };
        (tax_fees_c, Some(freight_c))
    } else {
        let Some(tax_fees_c) = price_c
            .checked_sub(source_c)
            .and_then(|value| value.checked_sub(buy_fee_c))
            .and_then(|value| value.checked_sub(profit_c))
        else {
            return Side::missing();
        };
        (tax_fees_c, None)
    };
    Side {
        price: from_cents(price_c),
        tax_fees: from_cents(tax_fees_c),
        freight: freight_c.and_then(from_cents),
        profit_unit: from_cents(profit_c),
        units: Some(units),
        profit: Some(profit),
        time: None,
        tax: from_cents(tax_c),
        sale_fee: from_cents(fee_c),
        freight_taken: Some(freight_taken),
        before_freight: Some(before_freight),
    }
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
    let source_price = input.source_price;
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
    let buy_fee = input
        .unit_cost
        .checked_sub(input.source_price)
        .filter(|fee| *fee > Money::ZERO);
    let sides = row(&RowInput {
        book: input.book,
        units: input.units_to_buy,
        paid: input.source_price,
        buy_fee,
        unit_freight: input.unit_freight,
        freight_counted: counted,
        tax: input.tax,
        sell_fee: input.sell_fee,
    });
    let mut sell_now = sides.sell_now;
    if sell_now.price.is_some() {
        sell_now.time = Some(TimeToSell::AtOnce);
    }
    let mut list = sides.list;
    if list.price.is_some() {
        list.time = Some(list_time(input.listed, input.units_to_buy, input.sold));
    }
    Comparison {
        sell_now,
        list,
        source_label: input.source_label.clone(),
        source_price,
        source_fee,
        freight,
        excl_freight,
        listed: input.listed,
        sold: input.sold,
    }
}

fn list_time(listed: u64, units: u64, sold: Option<Sold>) -> TimeToSell {
    let Some(sold) = sold.filter(|sold| sold.units > 0) else {
        return TimeToSell::NoSales;
    };
    let Some(total) = listed.checked_add(units) else {
        return TimeToSell::NoSales;
    };
    if total == 0 {
        return TimeToSell::UnderADay;
    }
    let Some(numerator) = i128::from(total).checked_mul(i128::from(sold.days)) else {
        return TimeToSell::NoSales;
    };
    let denominator = i128::from(sold.units);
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
pub fn per_day_text(sold: Sold, sep: Separators) -> String {
    let tenths = sold.tenths_a_day().unwrap_or(0);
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
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0
            && len
                .checked_sub(index)
                .is_some_and(|left| left.is_multiple_of(3))
        {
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
            sold: Some(Sold::week(315)),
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
    fn the_160_hobgoblins_use_the_average_paid_and_freight_on_it_for_both_ways() {
        // Paid 124,230,000 for 160: 100 at 762,300 and 60 at 800,000, average 776,437.50.
        // Freight at that average: 5 m³ * 300 = 1,500 and 1% of 776,437.50 = 7,764.375,
        // total 9,264.375 a unit (1,482,300 for 160).
        // Sell now at 1,000,000 with 3.37% tax: 1,000,000 - 33,700 - 776,437.50 -
        // 9,264.375 = 180,598.125, rounded to cents 180,598.13; 160 units make 28,895,700.
        // List at 1,089,000 with 3.37% tax and 1% broker: 1,041,410.70 - 776,437.50 -
        // 9,264.375 = 255,708.825, rounded to cents 255,708.83; 160 units make 40,913,412.
        // The card's freight is the cent left so its lines add up: 9,264.37 a unit.
        let book = book(&[("1,000,000.00", 1_000)], Some("1,090,000.00"));
        let sale = row(&RowInput {
            book: &book,
            units: 160,
            paid: isk("776,437.50"),
            buy_fee: None,
            unit_freight: isk("9,264.375"),
            freight_counted: true,
            tax: tax(),
            sell_fee: broker(),
        });
        assert_eq!(sale.sell_now.price, Some(isk("1,000,000.00")));
        assert_eq!(sale.sell_now.tax_fees, Some(isk("33,700.00")));
        assert_eq!(sale.sell_now.freight, Some(isk("9,264.37")));
        assert_eq!(sale.sell_now.profit_unit, Some(isk("180,598.13")));
        assert_eq!(sale.sell_now.units, Some(160));
        assert_eq!(sale.sell_now.profit, Some(isk("28,895,700.00")));
        assert_eq!(sale.sell_now.freight_taken, Some(isk("1,482,300.00")));
        assert_eq!(sale.sell_now.before_freight, Some(isk("30,378,000.00")));
        assert_eq!(sale.list.price, Some(isk("1,089,000.00")));
        assert_eq!(sale.list.tax_fees, Some(isk("47,589.30")));
        assert_eq!(sale.list.freight, Some(isk("9,264.37")));
        assert_eq!(sale.list.profit_unit, Some(isk("255,708.83")));
        assert_eq!(sale.list.units, Some(160));
        assert_eq!(sale.list.profit, Some(isk("40,913,412.00")));
        assert_eq!(sale.list.freight_taken, Some(isk("1,482,300.00")));
        assert_eq!(sale.list.before_freight, Some(isk("42,395,712.00")));
    }

    #[test]
    fn a_row_with_zero_units_pays_the_cheapest_and_asks_for_nothing() {
        // With no units bought the cheapest source price 762,300 and its freight 9,123 stand.
        // The unit results are the best buy order's and the list price's; total profit is zero.
        let book = book(&[("1,000,000.00", 1_000)], Some("1,090,000.00"));
        let sale = row(&RowInput {
            book: &book,
            units: 0,
            paid: isk("762,300.00"),
            buy_fee: None,
            unit_freight: isk("9,123.00"),
            freight_counted: true,
            tax: tax(),
            sell_fee: broker(),
        });
        assert_eq!(sale.sell_now.price, Some(isk("1,000,000.00")));
        assert_eq!(sale.sell_now.profit_unit, Some(isk("194,877.00")));
        assert_eq!(sale.sell_now.units, Some(0));
        assert_eq!(sale.sell_now.profit, Some(Money::ZERO));
        assert_eq!(sale.sell_now.freight, Some(isk("9,123.00")));
        assert_eq!(sale.sell_now.freight_taken, Some(Money::ZERO));
        assert_eq!(sale.sell_now.before_freight, Some(Money::ZERO));
        assert_eq!(sale.list.price, Some(isk("1,089,000.00")));
        assert_eq!(sale.list.profit_unit, Some(isk("269,987.70")));
        assert_eq!(sale.list.units, Some(0));
        assert_eq!(sale.list.profit, Some(Money::ZERO));
        assert_eq!(sale.list.before_freight, Some(Money::ZERO));

        // No buy order earns: the best buy order's loss shows and none are wanted.
        let losing = self::book(&[("500,000.00", 10)], Some("600,000.00"));
        let sale = row(&RowInput {
            book: &losing,
            units: 10,
            paid: isk("600,000.00"),
            buy_fee: None,
            unit_freight: Money::ZERO,
            freight_counted: true,
            tax: tax(),
            sell_fee: broker(),
        });
        // 500,000 less 3.37% tax = 483,150; less 600,000 cost = -116,850.
        assert_eq!(sale.sell_now.profit_unit, Some(isk("-116,850.00")));
        assert_eq!(sale.sell_now.units, Some(0));
        assert_eq!(sale.sell_now.profit, Some(Money::ZERO));
        assert_eq!(sale.sell_now.before_freight, Some(Money::ZERO));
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
        assert_eq!(
            list_time(22, 262, Some(Sold::week(315))),
            TimeToSell::Days(6)
        );
        assert_eq!(
            list_time(0, 1, Some(Sold::week(700))),
            TimeToSell::UnderADay
        );
        assert_eq!(list_time(0, 5, Some(Sold::week(70))), TimeToSell::Days(1));
        assert_eq!(list_time(0, 0, None), TimeToSell::NoSales);
        assert_eq!(list_time(0, 0, Some(Sold::week(0))), TimeToSell::NoSales);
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
        // 100 at 1,000,000 earn 194,877 a unit (19,487,700); 50 at 900,000 earn:
        // 900,000 - 30,330 tax - 762,300 - 9,123 = 98,247 a unit (4,912,350).
        // The average is 24,400,050 / 150 = 162,667.00 a unit.
        assert_eq!(comparison.sell_now.profit_unit, Some(isk("162,667.00")));
        assert_eq!(comparison.sell_now.profit, Some(isk("24,400,050.00")));
        assert_eq!(
            comparison.sell_now.before_freight,
            Some(isk("25,768,500.00"))
        );
    }
}
