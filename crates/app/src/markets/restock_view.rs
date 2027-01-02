//! The Restock view: what to buy to keep the saved hub's stock list filled.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use egui::{Align, Id, Label, Layout, Rect, RichText, Ui, UiBuilder, vec2};
use mop_core::fees::BrokerFee;
use mop_core::freight::unit_charge;
use mop_core::industry::TypeId;
use mop_core::market_flags::{self, Limits, Quote};
use mop_core::money::{Money, Rate};
use mop_core::restock::{
    CapReason, DaysLeft, RestockItem, RestockRow, RestockSettings, SalesRate, Sold, chosen_sold,
    restock,
};
use mop_store::hubs::{BuyStyle, Hub, RateMode};
use mop_store::plans::SellMode;

use super::books::{self, Book, StationFees, broker_percent, buy_broker, sales_rate, sell_broker};
use super::buy_style;
use super::data::PageData;
use super::flags::{self, Tag};
use super::footer;
use super::freight::Freight;
use super::hover::{
    self, BrokerLine, FreightPart, HoverData, ProfitInput, ProfitReceipt, Restock as HoverRestock,
};
use super::inputs::{FeeProfile, Stand, StockValue};
use super::sell_ways::{self, Comparison, RowWays, Side, WayMap, Ways};
use crate::Shared;
use crate::kit::cards::table_card;
use crate::kit::controls::{self, ChipState};
use crate::kit::fmt::{self, Separators};
use crate::kit::marks::{self, State, Tone};
use crate::kit::numbers;
use crate::kit::one_of::one_of;
use crate::orders::rows::grouped;
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Direction, Row, SortKey};
use crate::theme::{Style, space};

/// The smallest saving, in percent, that earns a buy-order hint.
pub const MIN_ORDER_SAVE_PERCENT: i128 = 5;
/// The fewest days left that earns a buy-order hint.
pub const MIN_ORDER_DAYS: u64 = 3;

/// The position of the Days left column.
const DAYS_COLUMN: usize = 4;

/// The Margin chip's choices.
const MARGINS: [(Option<Rate>, &str); 7] = [
    (None, "None"),
    (Some(Rate::from_ppm(0)), "0%"),
    (Some(Rate::from_ppm(50_000)), "5%"),
    (Some(Rate::from_ppm(100_000)), "10%"),
    (Some(Rate::from_ppm(150_000)), "15%"),
    (Some(Rate::from_ppm(200_000)), "20%"),
    (Some(Rate::from_ppm(300_000)), "30%"),
];
/// The word a quantity the margin refused is led by.
const MARGIN_WORD: &str = "Margin";
const MARGIN_HOVER: &str = "Items earning less than this share of the sell price after fees and freight get no To buy. Missing prices: hub listing, else 30-day median.";

/// The Margin chip's list, kept between frames.
#[derive(Debug, Clone, Copy, Default)]
struct MarginMenu {
    open: bool,
    rect: Option<Rect>,
}

fn margin_menu_id() -> Id {
    Id::new("markets restock margin")
}

/// The word of one of the chip's choices, or the percentage of a margin that is not one of them.
fn margin_text(margin: Option<Rate>) -> String {
    if let Some((_, word)) = MARGINS.iter().find(|(choice, _)| *choice == margin) {
        return (*word).to_owned();
    }
    let ppm = margin.map_or(0, Rate::ppm);
    let fraction = format!("{:04}", ppm.rem_euclid(10_000));
    let fraction = fraction.trim_end_matches('0');
    let point = if fraction.is_empty() { "" } else { "." };
    format!("{}{point}{fraction}%", ppm.div_euclid(10_000))
}

/// What the caller passes in: worked out once when the page data loads, never per frame.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub items: &'a [RestockItem],
    pub names: &'a BTreeMap<TypeId, String>,
    pub region_name: &'a str,
    pub fees: &'a FeeProfile,
    pub character_id: Option<u64>,
    pub unknown_profit: &'a BTreeSet<TypeId>,
    pub left_out: usize,
    pub freight: &'a Freight,
    pub values: &'a BTreeMap<TypeId, StockValue>,
    pub ways: &'a WayMap,
    pub stands: &'a BTreeMap<TypeId, Stand>,
}

/// The rows drawn, in drawn order, for the footer, and whether the Buy orders list is showing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Drawn {
    pub shown: Vec<footer::Shown>,
    pub buy_orders: bool,
}

/// Which rows the table shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Filter {
    #[default]
    All,
    BuyNow,
    BuyOrders,
    Flagged,
}

impl Filter {
    fn index(self) -> usize {
        match self {
            Filter::All => 0,
            Filter::BuyNow => 1,
            Filter::BuyOrders => 2,
            Filter::Flagged => 3,
        }
    }

    fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Filter::All),
            1 => Some(Filter::BuyNow),
            2 => Some(Filter::BuyOrders),
            3 => Some(Filter::Flagged),
            _ => None,
        }
    }
}

/// One restock row with its item data, name, tags and buy style.
#[derive(Debug, Clone)]
struct Line {
    row: RestockRow,
    item: RestockItem,
    name: String,
    tags: Vec<Tag>,
    style: BuyStyle,
    profit: Option<ProfitReceipt>,
    profit_source: String,
    /// Both ways to sell this row and the way in use.
    row_ways: RowWays,
    /// The comparison card shown when hovering either sell profit.
    comparison: Option<Comparison>,
    /// The source station's short name for the row's cap reason.
    source_name: String,
    /// The hub median the margin was tested on, as its hover.
    median: Option<String>,
}

fn filter_id() -> Id {
    Id::new("markets restock filter")
}

fn error_id() -> Id {
    Id::new("markets restock error")
}

fn table_id(buy_orders: bool) -> Id {
    if buy_orders {
        Id::new("markets restock buy orders")
    } else {
        Id::new("markets restock table")
    }
}

fn settings_for(hub: &Hub) -> RestockSettings {
    let rate = match hub.rate_mode {
        RateMode::Region => SalesRate::Region,
        RateMode::Yours => SalesRate::Yours,
    };
    RestockSettings {
        rate,
        stock_days: u64::from(hub.stock_days),
        max_per_item: hub.max_per_item,
        budget: hub.budget,
        cargo: Some(hub.cargo),
    }
}

fn book_of(data: &PageData, type_id: TypeId) -> Option<&Book> {
    data.books.iter().find(|book| book.type_id == type_id)
}

fn lowest_sell(book: &Book) -> Option<Money> {
    book.sell.iter().map(|order| order.price).min()
}

fn order_price(data: &PageData, type_id: TypeId) -> Option<Money> {
    book_of(data, type_id).and_then(buy_style::bid)
}

fn ask_price(data: &PageData, type_id: TypeId) -> Option<Money> {
    book_of(data, type_id).and_then(lowest_sell)
}

fn own_sell_price(data: &PageData, type_id: TypeId) -> Option<Money> {
    data.dest_orders
        .sells
        .get(&type_id)
        .and_then(|orders| orders.iter().map(|order| order.price).min())
}

fn placed(data: &PageData, type_id: TypeId) -> bool {
    data.source_orders.buys.contains_key(&type_id)
}

fn style_of(data: &PageData, hub: &Hub, type_id: TypeId) -> BuyStyle {
    data.item_styles
        .get(&type_id)
        .copied()
        .unwrap_or(hub.buy_style)
}

fn hover_buy_style(style: BuyStyle) -> buy_style::Style {
    match style {
        BuyStyle::SellOrders => buy_style::Style::SellOrders,
        BuyStyle::BuyOrder => buy_style::Style::BuyOrder,
    }
}

/// The cap reason a hover receipt shows; the source's stock names the file's short station.
fn cap_label(cap: Option<CapReason>, source_name: &str) -> String {
    match cap {
        Some(CapReason::Listed) => {
            let name = if source_name.is_empty() {
                "Source"
            } else {
                source_name
            };
            format!("{name} stock")
        }
        Some(CapReason::StockDays) => "Stock days".to_owned(),
        Some(CapReason::Margin) => "Margin".to_owned(),
        Some(CapReason::PerItem) => "Max per item".to_owned(),
        Some(CapReason::Budget) => "Budget".to_owned(),
        Some(CapReason::Cargo) => "Cargo".to_owned(),
        None => "Nothing".to_owned(),
    }
}

/// The tags of one row: supply, then the hub bid, then price moves when a book is held.
fn tags_for(data: &PageData, hub: &Hub, fees: &FeeProfile, type_id: TypeId) -> Vec<Tag> {
    let mut tags = Vec::new();
    let reads = data.reads.get(&type_id).map_or(&[][..], Vec::as_slice);
    if let Some(tag) = flags::supply(reads) {
        tags.push(tag);
    }
    let Some(book) = book_of(data, type_id) else {
        return tags;
    };
    if let Some(tag) = books::bid_tag(book, Some(hub), hub.to_station, fees.sell_settings()) {
        tags.push(tag);
    }
    let source_quote = match lowest_sell(book) {
        Some(price) => Quote {
            price,
            middle: data
                .details
                .get(&type_id)
                .and_then(|detail| detail.source_middle),
        },
        None => Quote {
            price: Money::ZERO,
            middle: None,
        },
    };
    let hub_quote = match book.best_ask {
        Some(price) => Quote {
            price,
            middle: book.middle,
        },
        None => Quote {
            price: Money::ZERO,
            middle: None,
        },
    };
    let limits = Limits {
        spike: data.settings.spike,
        dip: data.settings.dip,
    };
    tags.extend(flags::movement_tags(&market_flags::flags(
        source_quote,
        hub_quote,
        limits,
    )));
    tags
}

/// A buy-order hint when the order saves enough and the stock lasts at least three days.
fn order_hint(buy_now: Money, order: Money, fee: BrokerFee, days: DaysLeft) -> Option<String> {
    let DaysLeft::Days(days) = days else {
        return None;
    };
    if days < MIN_ORDER_DAYS.checked_mul(10)? {
        return None;
    }
    let fee = books::fee_up(order, fee)?;
    let buy_now = i128::from(buy_now.ten_thousandths());
    let order = i128::from(order.ten_thousandths());
    if buy_now <= 0 || order < 0 {
        return None;
    }
    let fee_tt = i128::from(fee.ten_thousandths());
    let save = buy_now.checked_sub(order)?.checked_sub(fee_tt)?;
    let percent = save.checked_mul(100)?.checked_div(buy_now)?;
    if percent < MIN_ORDER_SAVE_PERCENT {
        return None;
    }
    Some(format!("Order \u{2212}{percent}%"))
}

fn row_order_hint(
    data: &PageData,
    hub: &Hub,
    fees: &FeeProfile,
    row: &RestockRow,
) -> Option<String> {
    let book = book_of(data, row.type_id)?;
    let buy_now = lowest_sell(book)?;
    let order = buy_style::bid(book)?;
    let fee = buy_broker(Some(hub), hub.from_station, fees.buy_settings());
    order_hint(buy_now, order, fee, row.days_left)
}

/// Sold out first, then days left, then no sales.
fn days_category(days: DaysLeft) -> u8 {
    match days {
        DaysLeft::SoldOut => 0,
        DaysLeft::Days(_) => 1,
        DaysLeft::NoSalesYet => 2,
    }
}

fn days_tenths(days: DaysLeft) -> Option<u64> {
    match days {
        DaysLeft::Days(tenths) => Some(tenths),
        DaysLeft::SoldOut | DaysLeft::NoSalesYet => None,
    }
}

/// Exact days left compare: listed units over the chosen units, without rounding.
fn compare_days(left: &Line, right: &Line, rate: SalesRate) -> Ordering {
    match (
        chosen_sold(&left.item, rate),
        chosen_sold(&right.item, rate),
    ) {
        (Some(left_sold), Some(right_sold)) => left_sold
            .compare_lasting(left.row.listed, right_sold, right.row.listed)
            .unwrap_or_else(|| {
                days_tenths(left.row.days_left).cmp(&days_tenths(right.row.days_left))
            }),
        _ => days_tenths(left.row.days_left).cmp(&days_tenths(right.row.days_left)),
    }
}

fn compare_lines(left: &Line, right: &Line, rate: SalesRate) -> Ordering {
    let left_category = days_category(left.row.days_left);
    let right_category = days_category(right.row.days_left);
    left_category
        .cmp(&right_category)
        .then_with(|| {
            if left_category == 1 {
                compare_days(left, right, rate)
            } else {
                Ordering::Equal
            }
        })
        .then_with(|| left.row.type_id.cmp(&right.row.type_id))
}

#[cfg(test)]
fn lines_from(data: &PageData, hub: &Hub, inputs: &Inputs<'_>, rows: &[RestockRow]) -> Vec<Line> {
    lines_from_named(data, hub, inputs, rows, "", None)
}

fn lines_from_named(
    data: &PageData,
    hub: &Hub,
    inputs: &Inputs<'_>,
    rows: &[RestockRow],
    source_name: &str,
    now: Option<i64>,
) -> Vec<Line> {
    let items: BTreeMap<TypeId, RestockItem> = inputs
        .items
        .iter()
        .map(|item| (item.type_id, item.clone()))
        .collect();
    let mut lines = Vec::with_capacity(rows.len());
    for row in rows {
        let type_id = row.type_id;
        let Some(item) = items.get(&type_id).cloned() else {
            continue;
        };
        let name = inputs
            .names
            .get(&type_id)
            .cloned()
            .unwrap_or_else(|| format!("type {type_id}"));
        let style = style_of(data, hub, type_id);
        let row_ways = inputs.ways.get(&type_id).copied().unwrap_or(RowWays {
            ways: Ways {
                sell_now: Some(item.unit_profit),
                list: None,
            },
            chosen: hub.sell_style,
        });
        let profit_source =
            receipt_source(data, type_id, style, source_name, now, &inputs.fees.sell);
        let sale = restock_sale(
            data,
            hub,
            inputs,
            row,
            &item,
            style,
            row_ways.ways,
            source_name,
        );
        let profit = sale.as_ref().and_then(|sale| {
            restock_receipt(
                inputs,
                sale,
                row_ways.chosen,
                source_name,
                inputs.unknown_profit.contains(&type_id),
            )
        });
        let comparison = sale.map(|sale| sale.comparison);
        let mut tags = tags_for(data, hub, inputs.fees, type_id);
        let mut median = None;
        match inputs.stands.get(&type_id) {
            Some(Stand::Median(price)) => median = Some(median_hover(inputs.region_name, *price)),
            Some(Stand::NoPrice) => tags.push(no_price_tag()),
            None => {}
        }
        lines.push(Line {
            row: *row,
            item,
            name,
            tags,
            style,
            profit,
            profit_source,
            row_ways,
            comparison,
            source_name: source_name.to_owned(),
            median,
        });
    }
    let rate = settings_for(hub).rate;
    lines.sort_by(|left, right| compare_lines(left, right, rate));
    lines
}

/// The hover naming the median the margin was tested on.
fn median_hover(region_name: &str, price: Money) -> String {
    format!("{region_name} 30d median {}", price.format_isk())
}

/// The tag of a row bought without a margin test.
fn no_price_tag() -> Tag {
    Tag {
        word: "No price",
        tone: Tone::Warn,
        hover: "No sell order here and fewer than 5 days with trades in 30, so the margin was not tested."
            .to_owned(),
    }
}

/// The small source and age line of a Restock row's profit receipt, with the seller's skills above.
fn receipt_source(
    data: &PageData,
    type_id: TypeId,
    style: BuyStyle,
    source_name: &str,
    now: Option<i64>,
    seller: &StationFees,
) -> String {
    let base = format!(
        "{}, ESI",
        hover::source_label(source_name, style == BuyStyle::BuyOrder)
    );
    let fetched_at = book_of(data, type_id).map(|book| book.fetched_at);
    let source_line = hover::source_text(&base, fetched_at, now);
    format!("{}\n{source_line}", seller.receipt_source())
}

/// One Restock row's sale worked out once from the goods' average paid price and freight there.
struct RestockSale {
    comparison: Comparison,
    paid: Money,
    buy_order: bool,
    buy_fee: BrokerFee,
    sell_fee: BrokerFee,
    source_fee: Money,
    freight_part: FreightPart,
}

/// The sale and its card of one Restock row, from the goods' average price paid for the row.
#[expect(
    clippy::too_many_arguments,
    reason = "one row's sale: page data, hub, inputs, row, item, buy style, ways and source"
)]
fn restock_sale(
    data: &PageData,
    hub: &Hub,
    inputs: &Inputs<'_>,
    row: &RestockRow,
    item: &RestockItem,
    style: BuyStyle,
    ways: Ways,
    source_name: &str,
) -> Option<RestockSale> {
    let book = book_of(data, row.type_id)?;
    let value = inputs.values.get(&row.type_id)?;
    let tax = sales_rate(inputs.fees.sell_settings());
    let sell_fee = sell_broker(Some(hub), hub.to_station, inputs.fees.sell_settings());
    let buy_fee = buy_broker(Some(hub), hub.from_station, inputs.fees.buy_settings());
    let buy_order = style == BuyStyle::BuyOrder;
    // With nobody selling at the source there is no price to pay, so there is no profit to show.
    if !buy_order && book.sell.is_empty() {
        return None;
    }
    // A row bought from sell orders paid the average of the orders taken; with no units bought
    // the cheapest source price stands.
    let paid = if !buy_order && row.to_buy > 0 {
        row.cost.checked_div_qty(row.to_buy)?
    } else {
        value.unit_value
    };
    let source_fee = if buy_order {
        item.unit_cost.checked_sub(value.unit_value)?
    } else {
        Money::ZERO
    };
    let (unit_freight, freight_part) = match inputs.freight {
        Freight::NotCounted => (Money::ZERO, FreightPart::NotCounted),
        Freight::Myself => (Money::ZERO, FreightPart::SelfCarried),
        Freight::Unknown(reason) => (Money::ZERO, FreightPart::Unknown(reason.clone())),
        Freight::Card { name, card, .. } => {
            let unit_card = super::freight::unit_card(card);
            let charge = unit_charge(&unit_card, row.type_id, book.unit_volume, paid).ok()?;
            let volume = if charge.volume > Money::ZERO {
                card.per_m3
                    .map(|rate| (book.unit_volume, rate, charge.volume))
            } else {
                None
            };
            let collateral = if charge.collateral > Money::ZERO {
                card.collateral.map(|rate| (rate, charge.collateral))
            } else {
                None
            };
            let fixed_note =
                card.per_jump.is_some() || card.per_contract.is_some() || card.minimum.is_some();
            (
                charge.total,
                FreightPart::Card {
                    name: name.clone(),
                    volume,
                    collateral,
                    fixed_note,
                },
            )
        }
    };
    let sold = match hub.rate_mode {
        RateMode::Region => item.region_sold,
        RateMode::Yours => item.your_sold_a_week.map(Sold::week),
    };
    let comparison = sell_ways::compare(&sell_ways::CompareInput {
        book,
        source_price: paid,
        unit_cost: paid.checked_add(source_fee)?,
        unit_freight,
        tax,
        sell_fee,
        source_fee_rate: buy_order.then(|| broker_percent(buy_fee)),
        freight: inputs.freight,
        units_to_buy: row.to_buy,
        listed: row.listed,
        sold,
        source_label: hover::source_label(source_name, buy_order),
        ways,
    });
    Some(RestockSale {
        comparison,
        paid,
        buy_order,
        buy_fee,
        sell_fee,
        source_fee,
        freight_part,
    })
}

/// The profit/unit receipt of one Restock row, from the same result its cells and card draw.
fn restock_receipt(
    inputs: &Inputs<'_>,
    sale: &RestockSale,
    chosen: SellMode,
    source_name: &str,
    unknown: bool,
) -> Option<ProfitReceipt> {
    if unknown {
        return None;
    }
    let side = sale.comparison.side(chosen);
    let sale_broker = if chosen == SellMode::SellOrder {
        Some(BrokerLine {
            rate: broker_percent(sale.sell_fee),
            amount: side.sale_fee?,
        })
    } else {
        None
    };
    let source_broker = sale.buy_order.then_some(BrokerLine {
        rate: broker_percent(sale.buy_fee),
        amount: sale.source_fee,
    });
    let source_label = hover::source_label(source_name, sale.buy_order);
    Some(hover::profit_receipt(&ProfitInput {
        price: side.price?,
        tax_rate: sales_rate(inputs.fees.sell_settings()),
        tax: side.tax?,
        sale_broker,
        source_label: &source_label,
        source_price: sale.paid,
        source_broker,
        freight: sale.freight_part.clone(),
        total: side.profit_unit?,
    }))
}

fn filter_counts(lines: &[Line]) -> [usize; 4] {
    let buy_now = lines
        .iter()
        .filter(|line| line.style == BuyStyle::SellOrders)
        .count();
    let buy_orders = lines
        .iter()
        .filter(|line| line.style == BuyStyle::BuyOrder)
        .count();
    let flagged = lines.iter().filter(|line| !line.tags.is_empty()).count();
    [lines.len(), buy_now, buy_orders, flagged]
}

fn kept_lines(lines: &[Line], filter: Filter) -> Vec<&Line> {
    lines
        .iter()
        .filter(|line| match filter {
            Filter::All => true,
            Filter::BuyNow => line.style == BuyStyle::SellOrders,
            Filter::BuyOrders => line.style == BuyStyle::BuyOrder,
            Filter::Flagged => !line.tags.is_empty(),
        })
        .collect()
}

fn missing_cell() -> Cell {
    Cell {
        text: fmt::MISSING.to_owned(),
        lead: None,
        note: None,
        plain: String::new(),
        key: SortKey::Missing,
    }
}

fn quantity_cell(value: u64) -> Cell {
    if value == 0 {
        Cell::int(0, fmt::MISSING)
    } else {
        Cell::int(i128::from(value), grouped(value))
    }
}

fn cost_cell(row: &RestockRow, sep: Separators) -> Cell {
    if row.to_buy == 0 {
        Cell::int(0, fmt::MISSING)
    } else {
        Cell {
            text: fmt::cell(row.cost, sep),
            lead: None,
            note: None,
            plain: row.cost.to_plain(),
            key: SortKey::Int(i128::from(row.cost.ten_thousandths())),
        }
    }
}

/// A whole number grouped with the player's separators.
fn grouped_with(value: u64, sep: Separators) -> String {
    let digits = value.to_string();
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

/// Units sold a day: one decimal under 10, else whole and grouped, as `kit::fmt::per_day`.
fn per_day_text(sold: Sold, sep: Separators) -> String {
    let Some(tenths) = sold.tenths_a_day() else {
        return "0".to_owned();
    };
    if tenths < 100 {
        if tenths == 0 {
            return "0".to_owned();
        }
        let Some(whole) = tenths.checked_div(10) else {
            return "0".to_owned();
        };
        let Some(part) = tenths.checked_rem(10) else {
            return "0".to_owned();
        };
        return format!("{whole}{}{part}", sep.decimal());
    }
    let Some(rounded) = tenths
        .checked_add(5)
        .and_then(|value| value.checked_div(10))
    else {
        return "0".to_owned();
    };
    let Ok(whole) = u64::try_from(rounded) else {
        return "0".to_owned();
    };
    grouped_with(whole, sep)
}

/// Days left in tenths: one decimal under 10, else whole, rounded half up.
fn days_left_text(tenths: u64, sep: Separators) -> String {
    if tenths < 100 {
        let Some(whole) = tenths.checked_div(10) else {
            return "0.0".to_owned();
        };
        let Some(part) = tenths.checked_rem(10) else {
            return "0.0".to_owned();
        };
        return format!("{whole}{}{part}", sep.decimal());
    }
    let Some(whole) = tenths
        .checked_add(5)
        .and_then(|value| value.checked_div(10))
    else {
        return "0".to_owned();
    };
    grouped_with(whole, sep)
}

/// The copied form of a number written with a comma between groups: the same number, ungrouped.
fn plain_number(shown: &str) -> String {
    shown.replace(',', "")
}

fn days_cell(days: DaysLeft, sep: Separators) -> Cell {
    match days {
        DaysLeft::SoldOut => Cell {
            text: State::SoldOut.word().to_owned(),
            lead: None,
            note: None,
            plain: String::new(),
            key: SortKey::Int(-1),
        },
        DaysLeft::Days(days) => Cell {
            plain: plain_number(&days_left_text(days, Separators::CommaDot)),
            ..Cell::int(i128::from(days), days_left_text(days, sep))
        },
        DaysLeft::NoSalesYet => Cell {
            text: "No sales yet".to_owned(),
            lead: None,
            note: None,
            plain: String::new(),
            key: SortKey::Missing,
        },
    }
}

/// Units sold a day, led by how far the last 7 days are from the 30-day average when it is much.
fn sold_cell(sold: Option<Sold>, change: Option<i64>, sep: Separators) -> Cell {
    sold.map_or_else(missing_cell, |sold| Cell {
        lead: change.map(books::change_text),
        plain: plain_number(&per_day_text(sold, Separators::CommaDot)),
        ..Cell::int(i128::from(sold.units), per_day_text(sold, sep))
    })
}

fn status_cell(data: &PageData, type_id: TypeId) -> Cell {
    if placed(data, type_id) {
        Cell::text("Placed")
    } else {
        Cell::text("Not placed")
    }
}

/// Whether the margin left the row with nothing to buy.
fn refused_by_margin(row: &RestockRow) -> bool {
    row.to_buy == 0 && row.cap == Some(CapReason::Margin)
}

fn restock_cells(
    line: &Line,
    data: &PageData,
    hub: &Hub,
    inputs: &Inputs<'_>,
    filter: Filter,
    sep: Separators,
) -> Vec<Cell> {
    let row = &line.row;
    let price = own_sell_price(data, row.type_id).map_or_else(missing_cell, Cell::money);
    let mut buy = quantity_cell(row.to_buy);
    if matches!(
        row.cap,
        Some(
            CapReason::Listed
                | CapReason::Margin
                | CapReason::PerItem
                | CapReason::Budget
                | CapReason::Cargo
        )
    ) {
        buy.lead = Some("Capped".to_owned());
    }
    if refused_by_margin(row) {
        buy.lead = Some(MARGIN_WORD.to_owned());
    }
    if filter == Filter::All {
        buy.note = row_order_hint(data, hub, inputs.fees, row);
    }
    vec![
        Cell::text(line.name.clone()),
        Cell::int(i128::from(row.listed), grouped(row.listed)),
        price,
        sold_cell(
            line.item.region_sold,
            data.details
                .get(&row.type_id)
                .and_then(|detail| detail.change),
            sep,
        ),
        days_cell(row.days_left, sep),
        buy,
        cost_cell(row, sep),
        sell_cell(line, SellMode::BuyOrders, sep),
        sell_cell(line, SellMode::SellOrder, sep),
    ]
}

/// A sell-way cell: the unit profit from the row's one result, or the dash when it has no price.
fn sell_cell(line: &Line, mode: SellMode, sep: Separators) -> Cell {
    let Some(profit) = line
        .comparison
        .as_ref()
        .and_then(|comparison| comparison.side(mode).profit_unit)
    else {
        return missing_cell();
    };
    Cell {
        text: fmt::cell(profit, sep).replace('-', "\u{2212}"),
        lead: None,
        note: None,
        plain: profit.to_plain(),
        key: SortKey::Int(i128::from(profit.ten_thousandths())),
    }
}

/// The words and colour of one sell-way number, and whether it can be clicked.
fn sell_way_look(
    style: &Style,
    line: &Line,
    mode: SellMode,
    sep: Separators,
) -> (String, crate::theme::text::Text, egui::Color32, bool) {
    let chosen = line.row_ways.chosen == mode;
    let profit = line
        .comparison
        .as_ref()
        .and_then(|comparison| comparison.side(mode).profit_unit);
    let text = profit.map_or_else(
        || fmt::MISSING.to_owned(),
        |profit| fmt::cell(profit, sep).replace('-', "\u{2212}"),
    );
    let font = crate::theme::text::Text {
        semibold: chosen && profit.is_some(),
        ..crate::theme::text::BODY
    };
    let color = if !chosen {
        style.mute
    } else {
        match profit {
            Some(value) if value > Money::ZERO => style.pos,
            Some(value) if value < Money::ZERO => style.stale,
            Some(_) => style.text,
            None => style.mute,
        }
    };
    let clickable = !chosen && profit.is_some();
    (text, font, color, clickable)
}

fn buy_order_cells(line: &Line, data: &PageData) -> Vec<Cell> {
    let row = &line.row;
    let order = order_price(data, row.type_id);
    let ask = ask_price(data, row.type_id);
    let saves = match (ask, order) {
        (Some(ask), Some(order)) => ask
            .checked_sub(order)
            .map_or_else(missing_cell, Cell::money),
        (Some(_), None) | (None, _) => missing_cell(),
    };
    let total = order
        .and_then(|order| order.checked_mul_qty(row.to_buy))
        .map_or_else(missing_cell, Cell::money);
    let quantity = if refused_by_margin(row) {
        Cell {
            lead: Some(MARGIN_WORD.to_owned()),
            ..quantity_cell(row.to_buy)
        }
    } else {
        Cell::int(i128::from(row.to_buy), grouped(row.to_buy))
    };
    vec![
        Cell::text(line.name.clone()),
        quantity,
        order.map_or_else(missing_cell, Cell::money),
        ask.map_or_else(missing_cell, Cell::money),
        saves,
        total,
        status_cell(data, row.type_id),
    ]
}

fn table_rows(
    lines: &[&Line],
    data: &PageData,
    hub: &Hub,
    inputs: &Inputs<'_>,
    filter: Filter,
    sep: Separators,
) -> Vec<Row> {
    let buy_orders = filter == Filter::BuyOrders;
    lines
        .iter()
        .map(|line| Row {
            key: u64::from(line.row.type_id),
            depth: 0,
            cells: if buy_orders {
                buy_order_cells(line, data)
            } else {
                restock_cells(line, data, hub, inputs, filter, sep)
            },
        })
        .collect()
}

/// What the units to buy earn before shared freight, from the way the row is marked: nothing
/// for no units, and `None` when the way has no price. Only the units the buyers take count, as
/// in Explore; a row whose buy orders take none adds nothing.
fn before_freight(to_buy: u64, side: Option<&Side>) -> Option<Money> {
    if to_buy == 0 {
        return Some(Money::ZERO);
    }
    side.and_then(|side| side.before_freight)
}

fn shown_row(line: &Line, data: &PageData, inputs: &Inputs<'_>, buy_orders: bool) -> footer::Shown {
    let order_price = order_price(data, line.row.type_id);
    let total = order_price.and_then(|order| order.checked_mul_qty(line.row.to_buy));
    let cost = if buy_orders {
        total.unwrap_or(line.row.cost)
    } else {
        line.row.cost
    };
    let value = inputs
        .values
        .get(&line.row.type_id)
        .copied()
        .unwrap_or_default();
    let chosen = line
        .comparison
        .as_ref()
        .map(|comparison| comparison.side(line.row_ways.chosen));
    let profit = chosen.and_then(|side| side.profit).unwrap_or(Money::ZERO);
    let profit_before_freight = before_freight(line.row.to_buy, chosen);
    let unit_value = if line.style == BuyStyle::SellOrders && line.row.to_buy > 0 {
        line.row
            .cost
            .checked_div_qty(line.row.to_buy)
            .unwrap_or(value.unit_value)
    } else {
        value.unit_value
    };
    footer::Shown {
        name: line.name.clone(),
        type_id: line.row.type_id,
        units: line.row.to_buy,
        volume: line.row.volume,
        unit_volume: line.item.unit_volume,
        unit_value,
        cost,
        profit,
        profit_before_freight,
        no_sale_price: line.row.to_buy > 0 && profit_before_freight.is_none(),
        order_price,
        placed: placed(data, line.row.type_id),
    }
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

fn columns(buy_orders: bool) -> Vec<Column> {
    if buy_orders {
        vec![
            column("item", "Item", ColumnKind::Text, 200.0),
            column("qty", "Qty", ColumnKind::Number, 65.0),
            column("order", "Order price", ColumnKind::Money, 105.0),
            column("ask", "Source sell", ColumnKind::Money, 105.0),
            column("saves", "Saves/unit", ColumnKind::Money, 100.0),
            column("total", "Total", ColumnKind::Money, 105.0),
            column("status", "Status", ColumnKind::Text, 95.0),
        ]
    } else {
        vec![
            column("item", "Item", ColumnKind::Text, 200.0),
            column("listed", "Listed", ColumnKind::Number, 74.0),
            column("price", "Price", ColumnKind::Money, 126.0),
            column("sold", "Sold/day", ColumnKind::Number, 118.0),
            column("days", "Days left", ColumnKind::Number, 92.0),
            column("buy", "To buy", ColumnKind::Number, 118.0),
            column("cost", "Cost", ColumnKind::Money, 84.0),
            column("sell_now", "Sell now", ColumnKind::Money, 96.0),
            column("list", "List", ColumnKind::Money, 96.0),
        ]
    }
}

/// The hover receipt of one row's Item cell.
fn hover_row(
    ui: &mut Ui,
    style: &Style,
    data: &PageData,
    hub: &Hub,
    inputs: &Inputs<'_>,
    line: &Line,
) {
    let Some(book) = book_of(data, line.row.type_id) else {
        return;
    };
    let Some(detail) = data.details.get(&line.row.type_id) else {
        return;
    };
    let own_sells = data
        .dest_orders
        .sells
        .get(&line.row.type_id)
        .map_or(&[][..], Vec::as_slice);
    let item_sales = data.sales.items.get(&line.row.type_id);
    let chosen = line.row_ways.chosen;
    let sell_list = chosen == SellMode::SellOrder;
    let profit_sell_now = line
        .comparison
        .as_ref()
        .and_then(|comparison| comparison.sell_now.profit_unit);
    let profit_list = line
        .comparison
        .as_ref()
        .and_then(|comparison| comparison.list.profit_unit);
    let rate = match hub.rate_mode {
        RateMode::Region => line.item.region_sold,
        RateMode::Yours => line.item.your_sold_a_week.map(Sold::week),
    }
    .filter(|sold| sold.units > 0);
    let sep = numbers::style(ui.ctx()).separators;
    let sold = rate.map_or_else(|| fmt::MISSING.to_owned(), |sold| per_day_text(sold, sep));
    let stock = format!("{} days", hub.stock_days);
    let listed = grouped(line.row.listed);
    let restock_lines = [
        ("Sold/day", sold.as_str()),
        ("Stock", stock.as_str()),
        ("Listed", listed.as_str()),
    ];
    let source = data.hub_label();
    let cap_label = cap_label(line.row.cap, &line.source_name);
    let hover = HoverData {
        title: &line.name,
        kind: "Restock",
        book,
        detail,
        own_sells,
        item_sales,
        character_sales: &[],
        region_name: inputs.region_name,
        tags: &line.tags,
        sell_fee: sell_broker(Some(hub), hub.to_station, inputs.fees.sell_settings()),
        profit_sell_now,
        profit_list,
        sell_list,
        buy_now: lowest_sell(book),
        buy_order: buy_style::bid(book),
        buy_style: hover_buy_style(line.style),
        restock: Some(HoverRestock {
            lines: &restock_lines,
            cap_label: &cap_label,
            to_buy: Some(line.row.to_buy),
        }),
        source: &source,
        excl_freight: matches!(inputs.freight, Freight::NotCounted | Freight::Unknown(_)),
    };
    hover::show(ui, style, &hover);
}

/// Draws the Price cell and, when it has a profit receipt, shows it on hover.
fn price_cell(ui: &mut Ui, style: &Style, data: &PageData, line: &Line) -> bool {
    let price = own_sell_price(data, line.row.type_id);
    let text = price.map_or_else(|| fmt::MISSING.to_owned(), |price| price.format_isk());
    let label = RichText::new(text)
        .font(crate::theme::text::BODY.font())
        .color(style.text);
    let response = ui.add(Label::new(label).selectable(false));
    let medians = price_lines(data, line.row.type_id);
    if line.profit.is_some() || medians.is_some() || line.median.is_some() {
        response.on_hover_ui(|ui| {
            if let Some(receipt) = &line.profit {
                hover::show_profit(ui, style, &line.name, receipt, &line.profit_source);
            }
            if let Some(medians) = &medians {
                ui.label(medians);
            }
            if let Some(median) = &line.median {
                ui.label(median);
            }
        });
    }
    true
}

/// Both ends' prices against their 30-day and 7-day medians.
fn price_lines(data: &PageData, type_id: TypeId) -> Option<String> {
    books::price_lines(book_of(data, type_id)?, data.details.get(&type_id)?)
}

/// The one-entry buy-style menu of an Item cell.
fn item_menu(ui: &mut Ui, line: &Line, pending_style: &mut Option<(TypeId, BuyStyle)>) {
    let (next, label) = match line.style {
        BuyStyle::SellOrders => (BuyStyle::BuyOrder, "Buy with a buy order"),
        BuyStyle::BuyOrder => (BuyStyle::SellOrders, "Buy from sell orders"),
    };
    if ui.button(label).clicked() {
        *pending_style = Some((line.row.type_id, next));
        ui.close();
    }
}

/// Opens the menu on a right-click over a hover-only widget, so the table row keeps its hover fill.
fn right_click_menu(ui: &Ui, response: &egui::Response, menu: impl FnOnce(&mut Ui)) {
    let clicked = ui.rect_contains_pointer(response.rect)
        && ui.input(|input| input.pointer.button_clicked(egui::PointerButton::Secondary));
    let popup = egui::Popup::context_menu(response);
    let popup = if clicked {
        popup.open_memory(Some(egui::SetOpenCommand::Bool(true)))
    } else {
        popup
    };
    popup.show(menu);
}

/// The Item cell: the name, its tags, the hover receipt and the buy-style menu.
fn item_cell(
    ui: &mut Ui,
    style: &Style,
    data: &PageData,
    hub: &Hub,
    inputs: &Inputs<'_>,
    line: &Line,
    pending_style: &mut Option<(TypeId, BuyStyle)>,
) {
    ui.spacing_mut().item_spacing.x = space::XS;
    crate::table::cell_icon(ui, ui.max_rect().height(), line.row.type_id);
    let name = ui.add(Label::new(line.name.as_str()).selectable(false));
    let name = if book_of(data, line.row.type_id).is_some()
        && data.details.contains_key(&line.row.type_id)
    {
        name.on_hover_ui(|ui| hover_row(ui, style, data, hub, inputs, line))
    } else {
        name
    };
    right_click_menu(ui, &name, |ui| item_menu(ui, line, pending_style));
    for tag in &line.tags {
        let hover = match tag.word {
            "Spike" | "Dip" => price_lines(data, line.row.type_id),
            _ => None,
        };
        let response = marks::tag(ui, style, tag.word, tag.tone)
            .on_hover_text(hover.unwrap_or_else(|| tag.hover.clone()));
        right_click_menu(ui, &response, |ui| item_menu(ui, line, pending_style));
    }
}

/// Draws the Restock card of the saved hub, if one is loaded: the view tabs and chips on the
/// left, the filter segments on the right, then the table and its footer.
#[expect(
    clippy::too_many_lines,
    reason = "one card: its header controls, table body, footer and the clicks collected for after it"
)]
pub fn show(
    ui: &mut Ui,
    cx: &mut Shared,
    data: &mut PageData,
    inputs: &Inputs<'_>,
    tabs: &mut dyn FnMut(&mut Ui),
) -> Drawn {
    let Some(hub) = data.hub.clone() else {
        ui.data_mut(|data| {
            data.remove_temp::<String>(error_id());
        });
        return Drawn::default();
    };
    let style = cx.style;
    let density = cx.density;
    let settings = settings_for(&hub);
    let result = match restock(inputs.items, &settings) {
        Ok(result) => {
            ui.data_mut(|data| {
                data.remove_temp::<String>(error_id());
            });
            result
        }
        Err(error) => {
            let text = format!("Could not work out the restock: {error}");
            let already = ui
                .data(|data| data.get_temp::<String>(error_id()))
                .as_deref()
                == Some(text.as_str());
            if !already {
                ui.data_mut(|data| {
                    data.insert_temp(error_id(), text.clone());
                });
                cx.notices.push(Notice::error(text));
            }
            return Drawn::default();
        }
    };
    let source_name = {
        let full = cx.session.place_label(hub.from_station, cx.sde.as_ref());
        super::short_station(&full)
    };
    let now = (cx.clock)();
    let lines = lines_from_named(data, &hub, inputs, &result.rows, &source_name, Some(now));
    let counts = filter_counts(&lines);
    let sep: Separators = numbers::style(ui.ctx()).separators;
    let initial_filter = ui
        .data(|data| data.get_temp::<Filter>(filter_id()))
        .unwrap_or_default();
    let active_filter = std::cell::Cell::new(initial_filter);
    let mut rate_clicked = false;
    let mut pending_style = None;
    let mut pending_sell: Option<(TypeId, SellMode)> = None;
    let mut drawn_shown = Vec::new();
    let mut drawn_buy_orders = false;
    let rate = match hub.rate_mode {
        RateMode::Region => "Region",
        RateMode::Yours => "Yours",
    };
    let stock = format!("{} days", hub.stock_days);
    let max = format!("{}/item", fmt::short(hub.max_per_item, sep));
    let margin = data.margin;
    let mut menu = ui
        .data(|data| data.get_temp::<MarginMenu>(margin_menu_id()))
        .unwrap_or_default();
    let mut pending_margin = None;
    table_card(
        ui,
        &style,
        |ui| {
            tabs(ui);
            if controls::compact_chip(ui, &style, "Rate", rate, ChipState::Plain).clicked() {
                rate_clicked = true;
            }
            controls::compact_chip(ui, &style, "Stock", &stock, ChipState::Plain);
            controls::compact_chip(ui, &style, "Max", &max, ChipState::Plain);
            pending_margin = one_of(
                ui,
                &style,
                margin_menu_id(),
                "Margin",
                &margin_text(margin),
                &MARGINS,
                &mut menu.open,
                &mut menu.rect,
                true,
                Some(MARGIN_HOVER),
            );
            if inputs.left_out > 0 {
                ui.add(Label::new(
                    RichText::new(format!("{} items have no price yet", inputs.left_out))
                        .color(style.mute),
                ));
            }
        },
        |ui| {
            let [all, buy_now, buy_orders, flagged] = counts;
            let segments = [
                ("All", all),
                ("Buy now", buy_now),
                ("Buy orders", buy_orders),
                ("Flagged", flagged),
            ];
            if let Some(index) =
                controls::segments(ui, &style, &segments, active_filter.get().index())
                && let Some(next) = Filter::from_index(index)
            {
                active_filter.set(next);
            }
        },
        |ui| {
            let filter = active_filter.get();
            let kept = kept_lines(&lines, filter);
            let buy_orders = filter == Filter::BuyOrders;
            let rows = table_rows(&kept, data, &hub, inputs, filter, sep);
            let columns = columns(buy_orders);
            let table_id = table_id(buy_orders);
            let lines_by_key: BTreeMap<u64, &Line> = kept
                .iter()
                .map(|line| (u64::from(line.row.type_id), *line))
                .collect();
            let table_height = (ui.available_height() - footer::HEIGHT).max(0.0);
            let (table_rect, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), table_height),
                egui::Sense::hover(),
            );
            let shown = {
                let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
                    let Some(line) = lines_by_key.get(&key).copied() else {
                        return false;
                    };
                    match column {
                        "item" => {
                            item_cell(ui, &style, data, &hub, inputs, line, &mut pending_style);
                            true
                        }
                        "price" => price_cell(ui, &style, data, line),
                        // Hover only: the table still draws the cell.
                        "buy" | "qty" => {
                            if let Some(median) = &line.median
                                && refused_by_margin(&line.row)
                            {
                                let id = ui.id().with("median");
                                ui.interact(ui.max_rect(), id, egui::Sense::hover())
                                    .on_hover_text(median);
                            }
                            false
                        }
                        "sell_now" | "list" => {
                            let mode = if column == "sell_now" {
                                SellMode::BuyOrders
                            } else {
                                SellMode::SellOrder
                            };
                            let (text, font, color, clickable) =
                                sell_way_look(&style, line, mode, sep);
                            let label =
                                Label::new(RichText::new(text).font(font.font()).color(color))
                                    .selectable(false);
                            let response = if clickable {
                                ui.add(label.sense(egui::Sense::click()))
                            } else {
                                ui.add(label)
                            };
                            if clickable && response.clicked() {
                                pending_sell = Some((line.row.type_id, mode));
                            }
                            if let Some(comparison) = &line.comparison {
                                response.on_hover_ui(|ui| {
                                    hover::show_comparison(ui, &style, &line.name, comparison, sep);
                                });
                            }
                            true
                        }
                        "days" => {
                            if matches!(line.row.days_left, DaysLeft::SoldOut) {
                                marks::state(ui, &style, State::SoldOut, false);
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    }
                };
                let table = Table::new(table_id, &columns).no_arrows().fill();
                let table = if buy_orders {
                    table
                } else {
                    table.start(BTreeSet::new(), Some((DAYS_COLUMN, Direction::Ascending)))
                };
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(table_rect)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        table.show_with(ui, &style, density, &rows, None, &mut draw);
                    },
                );
                drop(draw);
                let order = crate::table::shown_order(ui.ctx(), table_id).unwrap_or_else(|| {
                    kept.iter()
                        .map(|line| u64::from(line.row.type_id))
                        .collect()
                });
                order
                    .iter()
                    .filter_map(|key| {
                        lines_by_key
                            .get(key)
                            .copied()
                            .map(|line| shown_row(line, data, inputs, buy_orders))
                    })
                    .collect::<Vec<_>>()
            };
            if buy_orders {
                footer::buy_orders_footer(
                    ui,
                    cx,
                    &shown,
                    inputs.character_id,
                    true,
                    inputs.freight,
                );
            } else {
                footer::multibuy_footer(ui, cx, &shown, true, inputs.freight);
            }
            drawn_shown = shown;
            drawn_buy_orders = buy_orders;
        },
    );
    ui.data_mut(|data| data.insert_temp(margin_menu_id(), menu));
    if let Some(next) = pending_margin
        && next != margin
    {
        match cx.store.set_hub_margin(hub.id, next) {
            Ok(()) => data.invalidate(),
            Err(error) => cx
                .notices
                .push(Notice::error(format!("Could not save the margin: {error}"))),
        }
    }
    if rate_clicked {
        let next = match hub.rate_mode {
            RateMode::Region => RateMode::Yours,
            RateMode::Yours => RateMode::Region,
        };
        let mut changed = hub.clone();
        changed.rate_mode = next;
        match cx.store.save_hub(&changed) {
            Ok(()) => data.invalidate(),
            Err(error) => cx
                .notices
                .push(Notice::error(format!("Could not save the hub: {error}"))),
        }
    }
    if let Some((type_id, next_style)) = pending_style {
        match cx.store.set_item_style(hub.id, type_id, Some(next_style)) {
            Ok(()) => data.invalidate(),
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the buy style: {error}"
            ))),
        }
    }
    if let Some((type_id, next_sell)) = pending_sell {
        match cx.store.set_item_sell(hub.id, type_id, next_sell) {
            Ok(()) => {
                data.note_sell_choice(type_id, next_sell);
                data.invalidate();
            }
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the sell style: {error}"
            ))),
        }
    }
    let filter = active_filter.get();
    if filter != initial_filter {
        ui.data_mut(|data| {
            data.insert_temp(filter_id(), filter);
        });
    }
    Drawn {
        shown: drawn_shown,
        buy_orders: drawn_buy_orders,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell as Flag;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use egui::{Rect, Vec2, pos2, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_core::money::Rate;
    use mop_core::volume::Volume;
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, FeeSettings, Store};
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::kit::marks::Tone;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::theme::height;
    use crate::worker::Worker;

    const NOW: i64 = 1_800_000_000;

    fn tt_money(count: i64) -> Money {
        Money::from_ten_thousandths(count)
    }

    fn tt_volume(count: i64) -> Volume {
        Volume::from_ten_thousandths(count)
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn a_row(type_id: TypeId, days_left: DaysLeft) -> RestockRow {
        RestockRow {
            type_id,
            listed: 10,
            days_left,
            to_buy: 0,
            cap: None,
            volume: Volume::default(),
            cost: Money::ZERO,
            profit: Money::ZERO,
        }
    }

    fn an_item(type_id: TypeId, listed: u64) -> RestockItem {
        RestockItem {
            type_id,
            listed,
            sell_orders: None,
            region_sold: Some(Sold::week(70)),
            your_sold_a_week: Some(35),
            unit_cost: tt_money(1_000),
            unit_profit: tt_money(100),
            unit_volume: tt_volume(1),
            margin_units: None,
        }
    }

    fn a_line(type_id: TypeId, style: BuyStyle, tagged: bool) -> Line {
        Line {
            row: a_row(type_id, DaysLeft::Days(10)),
            item: an_item(type_id, 10),
            name: format!("Item {type_id}"),
            tags: if tagged {
                vec![Tag {
                    word: "Spike",
                    tone: Tone::Warn,
                    hover: "Spike: hub 25%".to_owned(),
                }]
            } else {
                Vec::new()
            },
            style,
            profit: None,
            profit_source: String::new(),
            row_ways: RowWays {
                ways: Ways {
                    sell_now: Some(tt_money(100)),
                    list: Some(tt_money(100)),
                },
                chosen: SellMode::BuyOrders,
            },
            comparison: None,
            source_name: "Jita".to_owned(),
            median: None,
        }
    }

    #[test]
    fn copied_rates_and_days_are_the_numbers_on_screen() {
        // 13,300 a week is 1,900 a day; 6 a week is 0.9 a day. The keys stay exact for sorting.
        let sold = sold_cell(Some(Sold::week(13_300)), None, Separators::DotComma);
        assert_eq!((sold.text.as_str(), sold.plain.as_str()), ("1.900", "1900"));
        assert_eq!(sold.key, SortKey::Int(13_300));
        let slow = sold_cell(Some(Sold::week(6)), None, Separators::DotComma);
        assert_eq!((slow.text.as_str(), slow.plain.as_str()), ("0,9", "0.9"));
        let days = days_cell(DaysLeft::Days(5), Separators::CommaDot);
        assert_eq!((days.text.as_str(), days.plain.as_str()), ("0.5", "0.5"));
        assert_eq!(days.key, SortKey::Int(5));
    }

    #[test]
    fn columns_and_days_left_order() {
        let data = PageData::default();
        let hub = Hub::default();
        let items: Vec<RestockItem> = [7u32, 6, 9, 8]
            .into_iter()
            .map(|type_id| an_item(type_id, 10))
            .collect();
        let names = BTreeMap::from([
            (7, "Seven".to_owned()),
            (6, "Six".to_owned()),
            (9, "Nine".to_owned()),
            (8, "Eight".to_owned()),
        ]);
        let fees = FeeProfile::from_settings(FeeSettings::default());
        let unknown_profit = BTreeSet::new();
        let freight = Freight::NotCounted;
        let values = BTreeMap::new();
        let ways = WayMap::new();
        let inputs = Inputs {
            items: &items,
            names: &names,
            region_name: "The Forge",
            fees: &fees,
            character_id: None,
            unknown_profit: &unknown_profit,
            left_out: 0,
            freight: &freight,
            values: &values,
            ways: &ways,
            stands: &BTreeMap::new(),
        };
        let rows = vec![
            a_row(7, DaysLeft::Days(30)),
            a_row(6, DaysLeft::Days(10)),
            a_row(9, DaysLeft::NoSalesYet),
            a_row(8, DaysLeft::SoldOut),
        ];
        let lines = lines_from(&data, &hub, &inputs, &rows);
        let kept = kept_lines(&lines, Filter::All);
        let model = table_rows(
            &kept,
            &data,
            &hub,
            &inputs,
            Filter::All,
            Separators::CommaDot,
        );
        let model_columns = columns(false);
        let labels: Vec<&str> = model_columns
            .iter()
            .map(|column| column.label.as_str())
            .collect();
        assert_eq!(
            labels,
            vec![
                "Item",
                "Listed",
                "Price",
                "Sold/day",
                "Days left",
                "To buy",
                "Cost",
                "Sell now",
                "List"
            ]
        );
        let keys: Vec<u64> = model.iter().map(|row| row.key).collect();
        assert_eq!(keys, vec![8, 6, 7, 9]);
    }

    #[test]
    fn region_and_yours_rates_work_out_days_and_keep_region_sold() {
        let data = PageData::default();
        let items = [an_item(34, 20)];
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let fees = FeeProfile::from_settings(FeeSettings::default());
        let unknown_profit = BTreeSet::new();
        let freight = Freight::NotCounted;
        let values = BTreeMap::new();
        let ways = WayMap::new();
        let inputs = Inputs {
            items: &items,
            names: &names,
            region_name: "The Forge",
            fees: &fees,
            character_id: None,
            unknown_profit: &unknown_profit,
            left_out: 0,
            freight: &freight,
            values: &values,
            ways: &ways,
            stands: &BTreeMap::new(),
        };
        let mut hub = Hub::default();
        let region = settings_for(&hub);
        let result = restock(&items, &region).expect("a restock");
        assert_eq!(
            (result.rows[0].days_left, result.rows[0].to_buy),
            (DaysLeft::Days(20), 50)
        );
        let lines = lines_from(&data, &hub, &inputs, &result.rows);
        let kept = kept_lines(&lines, Filter::All);
        let model = table_rows(
            &kept,
            &data,
            &hub,
            &inputs,
            Filter::All,
            Separators::CommaDot,
        );
        assert_eq!(model[0].cells[3].text, "10");

        hub.rate_mode = RateMode::Yours;
        let yours = settings_for(&hub);
        let result = restock(&items, &yours).expect("a restock");
        assert_eq!(
            (result.rows[0].days_left, result.rows[0].to_buy),
            (DaysLeft::Days(40), 15)
        );
        let lines = lines_from(&data, &hub, &inputs, &result.rows);
        let kept = kept_lines(&lines, Filter::All);
        let model = table_rows(
            &kept,
            &data,
            &hub,
            &inputs,
            Filter::All,
            Separators::CommaDot,
        );
        assert_eq!(model[0].cells[3].text, "10");
    }

    #[test]
    fn counts_and_buy_orders_filter() {
        let lines = vec![
            a_line(1, BuyStyle::SellOrders, false),
            a_line(2, BuyStyle::BuyOrder, false),
            a_line(3, BuyStyle::BuyOrder, true),
        ];
        assert_eq!(filter_counts(&lines), [3, 1, 2, 1]);
        let ids: Vec<TypeId> = kept_lines(&lines, Filter::BuyOrders)
            .iter()
            .map(|line| line.row.type_id)
            .collect();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn sold_and_days_texts_follow_one_decimal_under_ten() {
        assert_eq!(per_day_text(Sold::week(0), Separators::CommaDot), "0");
        assert_eq!(per_day_text(Sold::week(6), Separators::CommaDot), "0.9");
        assert_eq!(per_day_text(Sold::week(44), Separators::CommaDot), "6.3");
        assert_eq!(per_day_text(Sold::week(70), Separators::CommaDot), "10");
        assert_eq!(per_day_text(Sold::week(315), Separators::CommaDot), "45");
        assert_eq!(
            per_day_text(Sold::week(13_300), Separators::CommaDot),
            "1,900"
        );
        assert_eq!(per_day_text(Sold::week(44), Separators::DotComma), "6,3");
        assert_eq!(
            per_day_text(Sold::week(13_300), Separators::DotComma),
            "1.900"
        );
        assert_eq!(days_left_text(5, Separators::CommaDot), "0.5");
        assert_eq!(days_left_text(30, Separators::CommaDot), "3.0");
        assert_eq!(days_left_text(35, Separators::CommaDot), "3.5");
        assert_eq!(days_left_text(140, Separators::CommaDot), "14");
        assert_eq!(days_left_text(145, Separators::CommaDot), "15");
        assert_eq!(days_left_text(35, Separators::DotComma), "3,5");
    }

    #[test]
    fn days_left_order_compares_the_exact_ratio_not_the_rounded_tenth() {
        let longer = Line {
            row: RestockRow {
                listed: 121,
                ..a_row(1, DaysLeft::Days(8))
            },
            item: RestockItem {
                listed: 121,
                region_sold: Some(Sold::week(1_000)),
                ..an_item(1, 121)
            },
            name: "Longer".to_owned(),
            tags: Vec::new(),
            style: BuyStyle::SellOrders,
            profit: None,
            profit_source: String::new(),
            row_ways: RowWays {
                ways: Ways {
                    sell_now: Some(tt_money(100)),
                    list: Some(tt_money(100)),
                },
                chosen: SellMode::BuyOrders,
            },
            comparison: None,
            source_name: "Jita".to_owned(),
            median: None,
        };
        let shorter = Line {
            row: RestockRow {
                listed: 116,
                ..a_row(2, DaysLeft::Days(8))
            },
            item: RestockItem {
                listed: 116,
                region_sold: Some(Sold::week(1_000)),
                ..an_item(2, 116)
            },
            name: "Shorter".to_owned(),
            tags: Vec::new(),
            style: BuyStyle::SellOrders,
            profit: None,
            profit_source: String::new(),
            row_ways: RowWays {
                ways: Ways {
                    sell_now: Some(tt_money(100)),
                    list: Some(tt_money(100)),
                },
                chosen: SellMode::BuyOrders,
            },
            comparison: None,
            source_name: "Jita".to_owned(),
            median: None,
        };
        assert_eq!(
            compare_lines(&shorter, &longer, SalesRate::Region),
            Ordering::Less
        );
    }

    #[test]
    fn order_hint_needs_savings_five_percent_and_three_days() {
        let fee = BrokerFee::Npc(Rate::from_ppm(30_000));
        assert_eq!(
            order_hint(isk("100.00"), isk("90.00"), fee, DaysLeft::Days(30)),
            Some("Order −7%".to_owned())
        );
        assert_eq!(
            order_hint(isk("100.00"), isk("90.00"), fee, DaysLeft::Days(20)),
            None
        );
        assert_eq!(
            order_hint(isk("100.00"), isk("95.00"), fee, DaysLeft::Days(30)),
            None
        );
        // A 5% structure with 0.5% SCC pays 4.95 on a 90.00 bid instead of 2.70, leaving
        // 5.05 saved: 5% of 100.00, not 7%.
        let structure = BrokerFee::structure(Rate::parse_percent("5").expect("a rate"));
        assert_eq!(
            order_hint(isk("100.00"), isk("90.00"), structure, DaysLeft::Days(30)),
            Some("Order −5%".to_owned())
        );
    }

    /// A network that never answers; these tests start no reads.
    struct NoFetch;

    impl Fetch for NoFetch {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    /// A market that never answers; no price is read in these tests.
    struct NoHttp;

    impl BytesHttp for NoHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    fn shared(dir: &TempDir) -> Shared {
        Shared {
            sde: None,
            store: Store::open(&dir.path().join("user.sqlite"), NOW)
                .expect("the store opens")
                .store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    struct Bench {
        cx: Shared,
        data: PageData,
        items: Vec<RestockItem>,
        names: BTreeMap<TypeId, String>,
        region: String,
        fees: FeeProfile,
        character_id: Option<u64>,
        unknown_profit: BTreeSet<TypeId>,
        left_out: usize,
        freight: Freight,
        values: BTreeMap<TypeId, StockValue>,
        ways: WayMap,
        stands: BTreeMap<TypeId, Stand>,
        drawn: Drawn,
        card_rect: Rect,
    }

    fn restock_harness(size: Vec2, bench: Bench) -> Harness<'static, Bench> {
        let style = bench.cx.style;
        let ready = Rc::new(Flag::new(false));
        let ready_out = Rc::clone(&ready);
        let mut harness = Harness::builder().with_size(size).build_ui_state(
            move |ui, state: &mut Bench| {
                style.apply(ui.ctx());
                if !ready_out.replace(true) {
                    return;
                }
                let inputs = Inputs {
                    items: &state.items,
                    names: &state.names,
                    region_name: &state.region,
                    fees: &state.fees,
                    character_id: state.character_id,
                    unknown_profit: &state.unknown_profit,
                    left_out: state.left_out,
                    freight: &state.freight,
                    values: &state.values,
                    ways: &state.ways,
                    stands: &state.stands,
                };
                let mut tabs = |ui: &mut Ui| {
                    crate::kit::tabs::view_tabs(ui, &style, &["Restock", "Explore"], 0);
                };
                let drawn = show(ui, &mut state.cx, &mut state.data, &inputs, &mut tabs);
                state.drawn = drawn;
                state.card_rect = ui.min_rect();
            },
            bench,
        );
        harness.run_steps(2);
        harness
    }

    #[test]
    fn the_margin_chip_saves_the_hubs_margin_and_says_when_it_cannot() {
        let dir = TempDir::new().expect("a temporary directory");
        let bench = saved_bench(
            &dir,
            vec![an_item(34, 20)],
            BTreeMap::from([(34, "Tritanium".to_owned())]),
        );
        let hub = bench.data.hub.as_ref().expect("a hub").id;
        let mut harness = restock_harness(vec2(1092.0, 500.0), bench);
        let pick = |harness: &mut Harness<'_, Bench>, chip: &str, option: &str| {
            harness.get_by_label(chip).click();
            harness.run_steps(2);
            harness.get_by_label(option).click();
            harness.run_steps(2);
            let state = harness.state_mut();
            let mut notices = Vec::new();
            state
                .data
                .ensure(&mut state.cx.store, &[], 10_000_043, NOW, &mut notices);
            harness.run_steps(2);
        };
        pick(&mut harness, "Margin 0%", "5%");
        assert_eq!(
            harness.state_mut().cx.store.hub_margin(hub).expect("saved"),
            Some(Rate::from_ppm(50_000))
        );
        pick(&mut harness, "Margin 5%", "None");
        assert_eq!(
            harness.state_mut().cx.store.hub_margin(hub).expect("saved"),
            None
        );
        assert!(harness.query_by_label("Margin None").is_some());

        harness
            .state_mut()
            .cx
            .store
            .delete_hub(hub)
            .expect("delete");
        harness.get_by_label("Margin None").click();
        harness.run_steps(2);
        harness.get_by_label("10%").click();
        harness.run_steps(2);
        let said: Vec<&str> = harness
            .state()
            .cx
            .notices
            .iter()
            .map(|notice| notice.text.as_str())
            .collect();
        assert_eq!(said, ["Could not save the margin: not found"]);
    }

    #[test]
    fn a_margin_that_is_not_a_choice_is_written_as_its_percentage() {
        assert_eq!(margin_text(None), "None");
        assert_eq!(margin_text(Some(Rate::from_ppm(0))), "0%");
        assert_eq!(margin_text(Some(Rate::from_ppm(300_000))), "30%");
        assert_eq!(margin_text(Some(Rate::from_ppm(25_000))), "2.5%");
        assert_eq!(margin_text(Some(Rate::from_ppm(70_000))), "7%");
    }

    #[test]
    fn a_refused_row_says_margin_and_a_partly_refused_one_says_capped() {
        let data = PageData::default();
        let hub = Hub::default();
        let inputs = Inputs {
            items: &[],
            names: &BTreeMap::new(),
            region_name: "",
            fees: &FeeProfile::from_settings(FeeSettings::default()),
            character_id: None,
            unknown_profit: &BTreeSet::new(),
            left_out: 0,
            freight: &Freight::NotCounted,
            values: &BTreeMap::new(),
            ways: &WayMap::new(),
            stands: &BTreeMap::new(),
        };
        let mut line = a_line(34, BuyStyle::SellOrders, false);
        line.row.cap = Some(CapReason::Margin);
        for (to_buy, lead, text) in [(0, "Margin", fmt::MISSING), (5, "Capped", "5")] {
            line.row.to_buy = to_buy;
            let cells = restock_cells(
                &line,
                &data,
                &hub,
                &inputs,
                Filter::All,
                Separators::CommaDot,
            );
            assert_eq!(cells[5].lead.as_deref(), Some(lead));
            assert_eq!(cells[5].text, text);
        }
        line.row.to_buy = 0;
        let cells = buy_order_cells(&line, &data);
        assert_eq!(cells[1].lead.as_deref(), Some("Margin"));
        assert_eq!(cells[1].text, fmt::MISSING);
        line.row.cap = None;
        let cells = buy_order_cells(&line, &data);
        assert_eq!(
            (cells[1].lead.as_deref(), cells[1].text.as_str()),
            (None, "0")
        );
        assert_eq!(cap_label(Some(CapReason::Margin), "Jita"), "Margin");

        // Units to buy with no card have no profit to count; no units add nothing.
        line.row.to_buy = 4;
        let shown = shown_row(&line, &data, &inputs, false);
        assert_eq!(
            (shown.profit_before_freight, shown.no_sale_price),
            (None, true)
        );
        line.row.to_buy = 0;
        let shown = shown_row(&line, &data, &inputs, false);
        assert_eq!(
            (shown.profit_before_freight, shown.no_sale_price),
            (Some(Money::ZERO), false)
        );
    }

    #[test]
    fn the_footer_counts_only_the_units_the_buy_orders_take() {
        let side = |units: u64, before: &str| Side {
            units: Some(units),
            before_freight: Some(isk(before)),
            ..Side::default()
        };
        assert_eq!(before_freight(0, None), Some(Money::ZERO));
        assert_eq!(before_freight(5, None), None);
        assert_eq!(before_freight(5, Some(&Side::default())), None);
        assert_eq!(
            before_freight(10, Some(&side(10, "1,000.00"))),
            Some(isk("1,000.00"))
        );
        // Buy orders take 3 of 10 units for 100.00: only those 3 units count, as in Explore.
        assert_eq!(
            before_freight(10, Some(&side(3, "100.00"))),
            Some(isk("100.00"))
        );
        assert_eq!(
            before_freight(2, Some(&side(3, "-100.00"))),
            Some(isk("-100.00"))
        );
        // No buy order earns: the row adds nothing.
        let losing = Side {
            units: Some(0),
            profit_unit: Some(isk("-5.00")),
            freight: Some(isk("2.00")),
            before_freight: Some(Money::ZERO),
            ..Side::default()
        };
        assert_eq!(before_freight(4, Some(&losing)), Some(Money::ZERO));
        // A row with no buyer at all has no profit to count.
        let missing = Side {
            before_freight: None,
            ..Side::default()
        };
        assert_eq!(before_freight(4, Some(&missing)), None);
    }

    #[test]
    fn rate_chip_saves_yours_and_show_draws_item_and_capped() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir);
        let hub_id = cx.store.add_hub("Main").expect("add hub");
        let mut data = PageData::default();
        data.select_saved(hub_id);
        let mut notices = Vec::new();
        data.ensure(&mut cx.store, &[], 10_000_043, NOW, &mut notices);
        assert!(data.hub.is_some());

        let items = vec![RestockItem {
            type_id: 34,
            listed: 20,
            sell_orders: None,
            region_sold: Some(Sold::week(70)),
            your_sold_a_week: Some(35),
            unit_cost: tt_money(100_000_000_000),
            unit_profit: tt_money(100),
            unit_volume: tt_volume(1),
            margin_units: None,
        }];
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let bench = Bench {
            cx,
            data,
            items,
            names,
            region: "The Forge".to_owned(),
            fees: FeeProfile::default(),
            character_id: None,
            unknown_profit: BTreeSet::new(),
            left_out: 0,
            freight: Freight::NotCounted,
            values: BTreeMap::new(),
            ways: WayMap::new(),
            stands: BTreeMap::new(),
            drawn: Drawn::default(),
            card_rect: Rect::NOTHING,
        };
        let mut harness = restock_harness(vec2(900.0, 400.0), bench);
        assert!(harness.query_by_label("Tritanium").is_some());
        assert!(harness.query_by_label_contains("Capped").is_some());
        assert_eq!(harness.state().drawn.shown.len(), 1);
        harness.get_by_label("Rate Region").click();
        harness.run_steps(2);
        assert_eq!(
            harness
                .state_mut()
                .cx
                .store
                .hub(hub_id)
                .expect("the hub")
                .rate_mode,
            RateMode::Yours
        );
    }

    fn saved_bench(
        dir: &TempDir,
        items: Vec<RestockItem>,
        names: BTreeMap<TypeId, String>,
    ) -> Bench {
        let mut cx = shared(dir);
        let hub_id = cx.store.add_hub("Main").expect("add hub");
        let mut data = PageData::default();
        data.select_saved(hub_id);
        let mut notices = Vec::new();
        data.ensure(&mut cx.store, &[], 10_000_043, NOW, &mut notices);
        assert!(data.hub.is_some());
        Bench {
            cx,
            data,
            items,
            names,
            region: "The Forge".to_owned(),
            fees: FeeProfile::default(),
            character_id: None,
            unknown_profit: BTreeSet::new(),
            left_out: 0,
            freight: Freight::NotCounted,
            values: BTreeMap::new(),
            ways: WayMap::new(),
            stands: BTreeMap::new(),
            drawn: Drawn::default(),
            card_rect: Rect::NOTHING,
        }
    }

    fn header_rects(harness: &Harness<'_, Bench>, labels: &[&str]) -> Vec<Rect> {
        labels
            .iter()
            .map(|label| harness.get_by_label(label).rect())
            .collect()
    }

    #[test]
    fn restock_header_controls_fit_on_one_row_at_card_width_1076() {
        let dir = TempDir::new().expect("a temporary directory");
        let bench = saved_bench(
            &dir,
            vec![an_item(34, 20)],
            BTreeMap::from([(34, "Tritanium".to_owned())]),
        );
        let harness = restock_harness(vec2(1092.0, 500.0), bench);
        let labels = [
            "Restock",
            "Explore",
            "Rate Region",
            "Stock 7 days",
            "Max 200M/item",
            "Margin 0%",
            "All 1",
            "Buy now 1",
            "Buy orders 0",
            "Flagged 0",
        ];
        let rects = header_rects(&harness, &labels);
        let card = harness.state().card_rect;
        assert!(
            (card.width() - 1076.0).abs() < 1.0,
            "card is {} wide",
            card.width()
        );
        let centre = rects[0].center().y;
        for (label, rect) in labels.iter().zip(&rects) {
            assert!(
                (rect.center().y - centre).abs() <= 1.0,
                "{label} centre is {} not {centre}",
                rect.center().y
            );
            assert!(
                rect.left() >= card.left()
                    && rect.right() <= card.right()
                    && rect.top() >= card.top()
                    && rect.bottom() <= card.bottom(),
                "{label} at {rect:?} is outside the card {card:?}"
            );
        }
        for (index, (label, rect)) in labels.iter().zip(&rects).enumerate() {
            for (other_label, other) in labels.iter().zip(&rects).skip(index + 1) {
                assert!(
                    !rect.intersects(*other),
                    "{label} {rect:?} overlaps {other_label} {other:?}"
                );
            }
        }
    }

    #[test]
    fn restock_footer_reaches_card_bottom_and_keeps_rows_above_it_at_two_heights() {
        let ids: Vec<TypeId> = (100..106).collect();
        let items: Vec<RestockItem> = ids.iter().map(|&id| an_item(id, 10)).collect();
        let names: BTreeMap<TypeId, String> =
            ids.iter().map(|&id| (id, format!("Item {id}"))).collect();
        for height in [320.0_f32, 520.0_f32] {
            let dir = TempDir::new().expect("a temporary directory");
            let bench = saved_bench(&dir, items.clone(), names.clone());
            let harness = restock_harness(vec2(1092.0, height), bench);
            let card = harness.state().card_rect;
            let items_label = harness.get_by_label("Items").rect();
            let footer_bottom = items_label.center().y + height::CARD_FOOTER / 2.0;
            let footer_top = items_label.center().y - height::CARD_FOOTER / 2.0;
            // The frame's one point border sits below the content the footer closes.
            let card_inner_bottom = card.bottom() - 1.0;
            assert!(
                (footer_bottom - card_inner_bottom).abs() <= 0.01,
                "at height {height}: footer bottom {footer_bottom} card inner bottom {card_inner_bottom}"
            );
            let mut last_row_bottom = f32::MIN;
            for node in harness.query_all_by_label_contains("Item ") {
                let rect = node.rect();
                if rect.top() >= card.top() && rect.top() < footer_bottom {
                    last_row_bottom = last_row_bottom.max(rect.bottom());
                }
            }
            assert!(
                last_row_bottom <= footer_top,
                "at height {height}: a row reaches {last_row_bottom} past footer top {footer_top}"
            );
        }
    }

    #[test]
    fn restock_footer_shows_profit_and_left_out_text_shows_only_when_positive() {
        let dir = TempDir::new().expect("a temporary directory");
        let items = vec![an_item(34, 20)];
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let harness = restock_harness(vec2(1092.0, 400.0), saved_bench(&dir, items, names));
        assert!(harness.query_by_label("Profit").is_some());
        assert!(harness.query_by_label("Items").is_some());
        assert!(harness.query_by_label("Volume").is_some());
        assert!(harness.query_by_label("Freight").is_some());
        assert!(harness.query_by_label("Not counted").is_some());
        assert!(
            harness
                .query_by_label("2 items have no price yet")
                .is_none()
        );

        let dir = TempDir::new().expect("a temporary directory");
        let mut bench = saved_bench(
            &dir,
            vec![an_item(34, 20)],
            BTreeMap::from([(34, "Tritanium".to_owned())]),
        );
        bench.left_out = 2;
        let harness = restock_harness(vec2(1092.0, 400.0), bench);
        assert!(
            harness
                .query_by_label("2 items have no price yet")
                .is_some()
        );
    }

    #[test]
    fn restock_footer_shows_the_shared_freight_total() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut bench = saved_bench(
            &dir,
            vec![an_item(34, 20)],
            BTreeMap::from([(34, "Tritanium".to_owned())]),
        );
        // The card has only a 5,000 ISK minimum; the small run's linear charge is zero, so
        // the shared quote is the minimum.
        bench.freight = Freight::Card {
            name: "Own rates".to_owned(),
            card: mop_core::freight::RateCard {
                minimum: Some(isk("5,000.00")),
                ..mop_core::freight::RateCard::default()
            },
            jumps: 0,
        };
        bench.values.insert(
            34,
            StockValue {
                unit_value: isk("0.10"),
                unit_freight: isk("0.01"),
            },
        );
        let harness = restock_harness(vec2(1092.0, 400.0), bench);
        assert!(harness.query_by_label("Freight").is_some());
        assert!(harness.query_by_label("5,000").is_some());
        assert!(harness.query_by_label("Profit").is_some());
    }

    #[test]
    fn a_restock_receipt_adds_up_to_a_loss_and_marks_it() {
        use crate::markets::books::BookDetail;
        use crate::markets::inputs::{self, Places};

        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        data.books = vec![Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: Volume::from_ten_thousandths(10_000),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: vec![mop_core::trade_route::Order {
                price: isk("100.00"),
                units: 1_000,
            }],
            buy: vec![mop_core::trade_route::Order {
                price: isk("110.00"),
                units: 1_000,
            }],
            best_ask: None,
        }];
        data.details = BTreeMap::from([(
            34,
            BookDetail {
                source_middle: None,
                source_sold_a_week: None,
                sold_a_week: Some(70),
                sell: Vec::new(),
                ..BookDetail::default()
            },
        )]);
        let card = mop_core::freight::RateCard {
            per_m3: Some(isk("2.00")),
            ..mop_core::freight::RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let fees = FeeSettings::default();
        let places = Places {
            from: "Jita".to_owned(),
            to: "Amarr".to_owned(),
            region: "Domain".to_owned(),
        };
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let built = inputs::build(
            &data,
            &fees,
            &places,
            |type_id| names.get(&type_id).cloned().unwrap_or_default(),
            &[],
            &freight,
        );
        let restocked = restock(&built.items, &RestockSettings::default()).expect("a restock");
        let inputs = Inputs {
            items: &built.items,
            names: &built.names,
            region_name: &built.region,
            fees: &built.fees,
            character_id: None,
            unknown_profit: &built.unknown_profit,
            left_out: built.left_out,
            freight: &built.freight,
            values: &built.values,
            ways: &built.ways,
            stands: &built.stands,
        };
        let hub = Hub::default();
        let lines = lines_from_named(&data, &hub, &inputs, &restocked.rows, "Jita", Some(0));
        let line = lines.first().expect("one line");
        assert_eq!(line.item.unit_profit, isk("-0.25"));
        let receipt = line.profit.as_ref().expect("a profit receipt");
        let lines: Vec<(&str, &str, bool)> = receipt
            .lines
            .iter()
            .map(|line| (line.label.as_str(), line.value.as_str(), line.indent))
            .collect();
        assert_eq!(
            lines,
            vec![
                ("Price", "110.00", false),
                ("Sales tax 7.5%", "−8.25", false),
                ("Jita sell", "−100.00", false),
                ("Freight, Own rates", "−2.00", false),
                ("1 m³ at 2.00", "−2.00", true),
            ]
        );
        assert_eq!(receipt.total_value, "−0.25");
        assert_eq!(receipt.total_tone, crate::kit::notes::ValueTone::Bad);
    }

    fn average_paid_fixture() -> (PageData, crate::markets::inputs::PageInputs) {
        average_paid_fixture_with(true)
    }

    /// The average paid item, with its two source sell orders or with none.
    fn average_paid_fixture_with(sellers: bool) -> (PageData, crate::markets::inputs::PageInputs) {
        use crate::markets::books::BookDetail;
        use crate::markets::inputs::{self, Places};

        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        data.books = vec![Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: Volume::from_ten_thousandths(10_000),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: vec![
                mop_core::trade_route::Order {
                    price: isk("800,000.00"),
                    units: 60,
                },
                mop_core::trade_route::Order {
                    price: isk("762,300.00"),
                    units: 100,
                },
            ],
            buy: vec![mop_core::trade_route::Order {
                price: isk("1,000,000.00"),
                units: 1_000,
            }],
            best_ask: None,
        }];
        data.details = BTreeMap::from([(
            34,
            BookDetail {
                source_middle: None,
                source_sold_a_week: None,
                sold_a_week: Some(240),
                sell: Vec::new(),
                ..BookDetail::default()
            },
        )]);
        if !sellers {
            for book in &mut data.books {
                book.sell.clear();
            }
        }
        let fees = FeeSettings::default();
        let places = Places {
            from: "Jita".to_owned(),
            to: "Amarr".to_owned(),
            region: "Domain".to_owned(),
        };
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let built = inputs::build(
            &data,
            &fees,
            &places,
            |type_id| names.get(&type_id).cloned().unwrap_or_default(),
            &[],
            &Freight::NotCounted,
        );
        (data, built)
    }

    #[test]
    fn a_restock_receipt_shows_the_average_price_paid_and_adds_up() {
        let (data, built) = average_paid_fixture();
        assert_eq!(
            built.items[0]
                .sell_orders
                .as_ref()
                .map(|orders| orders.len()),
            Some(2)
        );
        let restocked = restock(&built.items, &RestockSettings::default()).expect("a restock");
        let row = &restocked.rows[0];
        assert_eq!(
            (row.to_buy, row.cost, row.cap),
            (160, isk("124,230,000.00"), Some(CapReason::Listed))
        );
        let inputs = Inputs {
            items: &built.items,
            names: &built.names,
            region_name: &built.region,
            fees: &built.fees,
            character_id: None,
            unknown_profit: &built.unknown_profit,
            left_out: built.left_out,
            freight: &built.freight,
            values: &built.values,
            ways: &built.ways,
            stands: &built.stands,
        };
        let hub = Hub::default();
        let lines = lines_from_named(&data, &hub, &inputs, &restocked.rows, "Jita", Some(0));
        let line = lines.first().expect("one line");
        let receipt = line.profit.as_ref().expect("a profit receipt");
        let receipt_lines: Vec<(&str, &str)> = receipt
            .lines
            .iter()
            .map(|line| (line.label.as_str(), line.value.as_str()))
            .collect();
        assert_eq!(
            receipt_lines,
            vec![
                ("Price", "1,000,000.00"),
                ("Sales tax 7.5%", "−75,000.00"),
                ("Jita sell", "−776,437.50"),
                ("Freight", "Not counted"),
            ]
        );
        assert_eq!(receipt.total_value, "148,562.50");
        assert_eq!(cap_label(row.cap, "Jita"), "Jita stock");
    }

    #[test]
    fn an_item_nobody_sells_at_the_source_shows_no_profit() {
        let (data, built) = average_paid_fixture_with(false);
        let restocked = restock(&built.items, &RestockSettings::default()).expect("a restock");
        let inputs = Inputs {
            items: &built.items,
            names: &built.names,
            region_name: &built.region,
            fees: &built.fees,
            character_id: None,
            unknown_profit: &built.unknown_profit,
            left_out: built.left_out,
            freight: &built.freight,
            values: &built.values,
            ways: &built.ways,
            stands: &built.stands,
        };
        let hub = Hub::default();
        let lines = lines_from_named(&data, &hub, &inputs, &restocked.rows, "Jita", Some(0));
        let line = lines.first().expect("the row stays");
        assert!(line.comparison.is_none(), "no card without a price paid");
        let kept = kept_lines(&lines, Filter::All);
        let sep = Separators::CommaDot;
        let model = table_rows(&kept, &data, &hub, &inputs, Filter::All, sep);
        assert_eq!(model[0].cells[7].text, fmt::MISSING, "Sell now");
        assert_eq!(model[0].cells[8].text, fmt::MISSING, "List");
    }

    #[test]
    fn a_restock_row_uses_the_units_average_paid_and_listed_cap() {
        let (data, built) = average_paid_fixture();
        let restocked = restock(&built.items, &RestockSettings::default()).expect("a restock");
        let inputs = Inputs {
            items: &built.items,
            names: &built.names,
            region_name: &built.region,
            fees: &built.fees,
            character_id: None,
            unknown_profit: &built.unknown_profit,
            left_out: built.left_out,
            freight: &built.freight,
            values: &built.values,
            ways: &built.ways,
            stands: &built.stands,
        };
        let hub = Hub::default();
        let lines = lines_from_named(&data, &hub, &inputs, &restocked.rows, "Jita", Some(0));
        let line = lines.first().expect("one line");
        let shown = shown_row(line, &data, &inputs, false);
        assert_eq!(shown.units, 160);
        assert_eq!(shown.cost, isk("124,230,000.00"));
        assert_eq!(shown.unit_value, isk("776,437.50"));
        assert_eq!(shown.profit, isk("23,770,000.00"));
        assert_eq!(shown.profit_before_freight, Some(isk("23,770,000.00")));
        assert_eq!(footer::multibuy_text(&[shown]), "Tritanium\t160");

        let kept = kept_lines(&lines, Filter::All);
        let model = table_rows(
            &kept,
            &data,
            &hub,
            &inputs,
            Filter::All,
            Separators::CommaDot,
        );
        assert_eq!(model[0].cells[5].lead.as_deref(), Some("Capped"));
    }

    fn freight_average_fixture(list: bool) -> (PageData, crate::markets::inputs::PageInputs) {
        use crate::markets::books::BookDetail;
        use crate::markets::inputs::{self, Places};

        let mut data = PageData::default();
        data.stock = BTreeSet::from([587]);
        if list {
            data.any_item_sells.insert(587, SellMode::SellOrder);
        }
        let order = |price: Money, units: u64| mop_core::trade_route::Order { price, units };
        data.books = vec![Book {
            type_id: 587,
            fetched_at: 0,
            unit_volume: Volume::parse_decimal("5").expect("a volume"),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: vec![order(isk("762,300.00"), 100), order(isk("800,000.00"), 60)],
            buy: vec![order(isk("1,000,000.00"), 1_000)],
            best_ask: Some(isk("1,090,000.00")),
        }];
        data.details = BTreeMap::from([(
            587,
            BookDetail {
                source_middle: None,
                source_sold_a_week: None,
                sold_a_week: Some(240),
                sell: Vec::new(),
                ..BookDetail::default()
            },
        )]);
        // Accounting 5 charges 3.375% sales tax and the typed broker rate is 1%.
        let fees = FeeSettings {
            accounting: 5,
            broker_override: Some(Rate::parse_percent("1").expect("a broker rate")),
            ..FeeSettings::default()
        };
        let card = mop_core::freight::RateCard {
            per_m3: Some(isk("300.00")),
            collateral: Some(Rate::parse_percent("1").expect("a collateral rate")),
            ..mop_core::freight::RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let places = Places {
            from: "Jita 4-4".to_owned(),
            to: "Amarr 8-8".to_owned(),
            region: "Domain".to_owned(),
        };
        let built = inputs::build(
            &data,
            &fees,
            &places,
            |type_id| {
                if type_id == 587 {
                    "Hobgoblin II".to_owned()
                } else {
                    String::new()
                }
            },
            &[],
            &freight,
        );
        (data, built)
    }

    #[test]
    fn the_160_hobgoblins_show_the_average_paid_in_the_cells_card_receipt_and_footer() {
        // 100 at 762,300 and 60 at 800,000 cost 124,230,000, average 776,437.50. Freight at
        // that average: 5 m³ at 300 = 1,500 and 1% collateral of 776,437.50 = 7,764.375,
        // 9,264.375 a unit (1,482,300 for 160).
        // Sell now at 1,000,000, 3.375% tax: 33,750 tax; 966,250 - 776,437.50 - 9,264.375 =
        // 180,548.125, rounded to 180,548.13 a unit and 28,887,700 for 160.
        // List at 1,089,000, 3.375% tax and 1% broker: 1,041,356.25 - 776,437.50 -
        // 9,264.375 = 255,654.375, rounded to 255,654.38 a unit; the whole order makes
        // 174,240,000 - 5,880,600 tax - 1,742,400 broker - 124,230,000 cost - 1,482,300
        // freight = 40,904,700.
        for list in [false, true] {
            let (data, built) = freight_average_fixture(list);
            let restocked = restock(&built.items, &RestockSettings::default()).expect("a restock");
            let row = &restocked.rows[0];
            assert_eq!(
                (row.to_buy, row.cost, row.cap),
                (160, isk("124,230,000.00"), Some(CapReason::Listed))
            );
            let inputs = Inputs {
                items: &built.items,
                names: &built.names,
                region_name: &built.region,
                fees: &built.fees,
                character_id: None,
                unknown_profit: &built.unknown_profit,
                left_out: built.left_out,
                freight: &built.freight,
                values: &built.values,
                ways: &built.ways,
                stands: &built.stands,
            };
            let hub = Hub::default();
            let lines = lines_from_named(&data, &hub, &inputs, &restocked.rows, "Jita", Some(0));
            let line = lines.first().expect("one line");
            let comparison = line.comparison.as_ref().expect("a card");
            assert_eq!(comparison.sell_now.profit_unit, Some(isk("180,548.13")));
            assert_eq!(comparison.list.profit_unit, Some(isk("255,654.38")));
            assert_eq!(comparison.sell_now.profit, Some(isk("28,887,700.00")));
            assert_eq!(comparison.list.profit, Some(isk("40,904,700.00")));
            assert_eq!(comparison.sell_now.freight, Some(isk("9,264.37")));
            assert_eq!(comparison.list.freight, Some(isk("9,264.37")));
            assert_eq!(
                comparison.sell_now.before_freight,
                Some(isk("30,370,000.00"))
            );
            assert_eq!(comparison.list.before_freight, Some(isk("42,387,000.00")));

            let kept = kept_lines(&lines, Filter::All);
            let model = table_rows(
                &kept,
                &data,
                &hub,
                &inputs,
                Filter::All,
                Separators::CommaDot,
            );
            // The cells show the same per-unit results as the card, rounded for the column.
            assert_eq!(model[0].cells[7].text, "180,548");
            assert_eq!(model[0].cells[8].text, "255,654");

            let receipt = line.profit.as_ref().expect("a profit receipt");
            let receipt_lines: Vec<(&str, &str, bool)> = receipt
                .lines
                .iter()
                .map(|line| (line.label.as_str(), line.value.as_str(), line.indent))
                .collect();
            let shown = shown_row(line, &data, &inputs, false);
            if list {
                assert_eq!(
                    receipt_lines,
                    vec![
                        ("Price", "1,089,000.00", false),
                        ("Sales tax 3.375%", "−36,753.75", false),
                        ("Broker fee 1%", "−10,890.00", false),
                        ("Jita sell", "−776,437.50", false),
                        ("Freight, Own rates", "−9,264.37", false),
                        ("5 m³ at 300.00", "−1,500.00", true),
                        ("Collateral 1%", "−7,764.37", true),
                    ]
                );
                assert_eq!(receipt.total_value, "255,654.38");
                assert_eq!(shown.profit, isk("40,904,700.00"));
                assert_eq!(shown.profit_before_freight, Some(isk("42,387,000.00")));
            } else {
                assert_eq!(
                    receipt_lines,
                    vec![
                        ("Price", "1,000,000.00", false),
                        ("Sales tax 3.375%", "−33,750.00", false),
                        ("Jita sell", "−776,437.50", false),
                        ("Freight, Own rates", "−9,264.37", false),
                        ("5 m³ at 300.00", "−1,500.00", true),
                        ("Collateral 1%", "−7,764.37", true),
                    ]
                );
                assert_eq!(receipt.total_value, "180,548.13");
                assert_eq!(shown.profit, isk("28,887,700.00"));
                assert_eq!(shown.profit_before_freight, Some(isk("30,370,000.00")));
            }
            assert_eq!(
                shown.profit_before_freight,
                comparison.side(line.row_ways.chosen).before_freight
            );
            // The footer takes the shared freight, 1,482,300, off the profit before freight.
            let footer = footer::totals(&[shown], Separators::CommaDot, &built.freight);
            assert_eq!(footer.profit, if list { "40.9M" } else { "28.9M" });
        }
    }

    #[test]
    fn a_refused_buy_order_names_the_median_on_hover() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut item = an_item(34, 20);
        item.margin_units = Some(0);
        let mut bench = saved_bench(
            &dir,
            vec![item],
            BTreeMap::from([(34, "Tritanium".to_owned())]),
        );
        if let Some(hub) = bench.data.hub.as_mut() {
            hub.buy_style = BuyStyle::BuyOrder;
        }
        bench.stands.insert(34, Stand::Median(isk("1,000,000.00")));
        let mut harness = restock_harness(vec2(1076.0, 400.0), bench);
        harness.get_by_label("Buy orders 1").click();
        harness.run_steps(2);
        // The cell is painted, so it is found by its column and its row.
        let column = harness.get_by_label("Qty").rect().center().x;
        let row = harness.get_by_label("Tritanium").rect().center().y;
        harness.hover_at(pos2(column, row));
        harness.run_steps(40);
        assert!(
            harness
                .query_by_label_contains("The Forge 30d median")
                .is_some()
        );
    }

    #[test]
    fn restock_buy_orders_filter_shows_open_next_in_game() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut bench = saved_bench(
            &dir,
            vec![an_item(34, 20)],
            BTreeMap::from([(34, "Tritanium".to_owned())]),
        );
        if let Some(hub) = bench.data.hub.as_mut() {
            hub.buy_style = BuyStyle::BuyOrder;
        }
        bench.data.books = vec![Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: Volume::from_ten_thousandths(100),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: Some(isk("60.00")),
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: Some(isk("63.00")),
        }];
        bench.character_id = Some(9001);
        let mut harness = restock_harness(vec2(1076.0, 400.0), bench);
        harness.get_by_label("Buy orders 1").click();
        harness.run_steps(2);
        assert!(harness.query_by_label("Open next in game").is_some());
    }

    #[test]
    fn right_click_on_an_item_name_changes_its_buy_style() {
        let dir = TempDir::new().expect("a temporary directory");
        let bench = saved_bench(
            &dir,
            vec![an_item(34, 20)],
            BTreeMap::from([(34, "Tritanium".to_owned())]),
        );
        let hub = bench.data.hub.as_ref().expect("a hub").id;
        let mut harness = restock_harness(vec2(1076.0, 400.0), bench);
        harness.get_by_label("Tritanium").click_secondary();
        harness.run_steps(2);
        assert!(
            harness.query_by_label("Buy with a buy order").is_some(),
            "the right-click menu on the item name opens"
        );
        harness.get_by_label("Buy with a buy order").click();
        harness.run_steps(2);
        assert_eq!(
            harness
                .state_mut()
                .cx
                .store
                .hub_item_style(hub, 34)
                .expect("the style reads"),
            BuyStyle::BuyOrder
        );
    }
}
