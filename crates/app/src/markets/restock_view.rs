//! The Restock view: what to buy to keep the saved hub's stock list filled.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use egui::{Id, Label, Ui};
use mop_core::industry::TypeId;
use mop_core::market_flags::{self, Limits, Quote};
use mop_core::money::{Money, Rate};
use mop_core::restock::{
    CapReason, DaysLeft, RestockItem, RestockRow, RestockSettings, SalesRate, restock,
};
use mop_store::FeeSettings;
use mop_store::hubs::{BuyStyle, Hub, RateMode};
use mop_store::plans::SellMode;

use super::books::{Book, broker_rate};
use super::buy_style;
use super::data::PageData;
use super::flags::{self, Tag};
use super::footer;
use super::hover::{self, HoverData, Restock as HoverRestock};
use crate::Shared;
use crate::kit::controls::{self, ChipState};
use crate::kit::fmt::{self, Separators};
use crate::kit::marks::{self, State};
use crate::kit::numbers;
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

/// What the caller passes in: worked out once when the page data loads, never per frame.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub items: &'a [RestockItem],
    pub names: &'a BTreeMap<TypeId, String>,
    pub region_name: &'a str,
    pub fees: &'a FeeSettings,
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

/// The one-word cap reason a hover receipt shows.
fn cap_label(cap: Option<CapReason>) -> &'static str {
    match cap {
        Some(CapReason::StockDays) => "Stock days",
        Some(CapReason::PerItem) => "Max per item",
        Some(CapReason::Budget) => "Budget",
        Some(CapReason::Cargo) => "Cargo",
        None => "Nothing",
    }
}

/// The tags of one row: supply, then the hub bid, then price moves when a book is held.
fn tags_for(data: &PageData, fees: &FeeSettings, type_id: TypeId) -> Vec<Tag> {
    let mut tags = Vec::new();
    let reads = data.reads.get(&type_id).map_or(&[][..], Vec::as_slice);
    if let Some(tag) = flags::supply(reads) {
        tags.push(tag);
    }
    let Some(book) = book_of(data, type_id) else {
        return tags;
    };
    if let Some(tag) = flags::bid(book, fees) {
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
fn order_hint(buy_now: Money, order: Money, fee: Rate, days: DaysLeft) -> Option<String> {
    let DaysLeft::Days(days) = days else {
        return None;
    };
    if days < MIN_ORDER_DAYS {
        return None;
    }
    let buy_now = i128::from(buy_now.ten_thousandths());
    let order = i128::from(order.ten_thousandths());
    if buy_now <= 0 || order < 0 {
        return None;
    }
    let ppm = i128::from(fee.ppm());
    let fee_isk = order
        .checked_mul(ppm)?
        .checked_add(999_999)?
        .checked_div(1_000_000)?;
    let save = buy_now.checked_sub(order)?.checked_sub(fee_isk)?;
    let percent = save.checked_mul(100)?.checked_div(buy_now)?;
    if percent < MIN_ORDER_SAVE_PERCENT {
        return None;
    }
    Some(format!("Order \u{2212}{percent}%"))
}

fn row_order_hint(data: &PageData, fees: &FeeSettings, row: &RestockRow) -> Option<String> {
    let book = book_of(data, row.type_id)?;
    let buy_now = lowest_sell(book)?;
    let order = buy_style::bid(book)?;
    order_hint(buy_now, order, broker_rate(fees), row.days_left)
}

fn days_rank(days: DaysLeft) -> Option<i128> {
    match days {
        DaysLeft::SoldOut => Some(-1),
        DaysLeft::Days(days) => Some(i128::from(days)),
        DaysLeft::NoSalesYet => None,
    }
}

fn compare_lines(left: &Line, right: &Line) -> Ordering {
    match (
        days_rank(left.row.days_left),
        days_rank(right.row.days_left),
    ) {
        (Some(left_days), Some(right_days)) => left_days
            .cmp(&right_days)
            .then_with(|| left.row.type_id.cmp(&right.row.type_id)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => left.row.type_id.cmp(&right.row.type_id),
    }
}

fn lines_from(data: &PageData, hub: &Hub, inputs: &Inputs<'_>, rows: &[RestockRow]) -> Vec<Line> {
    let items: BTreeMap<TypeId, RestockItem> = inputs
        .items
        .iter()
        .map(|item| (item.type_id, *item))
        .collect();
    let mut lines = Vec::with_capacity(rows.len());
    for row in rows {
        let type_id = row.type_id;
        let Some(item) = items.get(&type_id).copied() else {
            continue;
        };
        let name = inputs
            .names
            .get(&type_id)
            .cloned()
            .unwrap_or_else(|| format!("type {type_id}"));
        lines.push(Line {
            row: *row,
            item,
            name,
            tags: tags_for(data, inputs.fees, type_id),
            style: style_of(data, hub, type_id),
        });
    }
    lines.sort_by(compare_lines);
    lines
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

fn quantity_cell(value: u64) -> Cell {
    if value == 0 {
        Cell::int(0, "—")
    } else {
        Cell::int(i128::from(value), grouped(value))
    }
}

fn cost_cell(row: &RestockRow) -> Cell {
    if row.to_buy == 0 {
        Cell::int(0, "—")
    } else {
        Cell::money(row.cost)
    }
}

fn days_cell(days: DaysLeft) -> Cell {
    match days {
        DaysLeft::SoldOut => Cell {
            text: State::SoldOut.word().to_owned(),
            lead: None,
            note: None,
            plain: String::new(),
            key: SortKey::Int(-1),
        },
        DaysLeft::Days(days) => Cell::int(i128::from(days), grouped(days)),
        DaysLeft::NoSalesYet => Cell {
            text: "No sales yet".to_owned(),
            lead: None,
            note: None,
            plain: String::new(),
            key: SortKey::Missing,
        },
    }
}

fn sold_cell(rate: Option<u64>) -> Cell {
    rate.map_or_else(Cell::missing, |units| {
        Cell::int(i128::from(units), grouped(units))
    })
}

fn status_cell(data: &PageData, type_id: TypeId) -> Cell {
    if placed(data, type_id) {
        Cell::text("Placed")
    } else {
        Cell::text("Not placed")
    }
}

fn restock_cells(line: &Line, data: &PageData, inputs: &Inputs<'_>, filter: Filter) -> Vec<Cell> {
    let row = &line.row;
    let price = own_sell_price(data, row.type_id).map_or_else(Cell::missing, Cell::money);
    let mut buy = quantity_cell(row.to_buy);
    if matches!(
        row.cap,
        Some(CapReason::PerItem | CapReason::Budget | CapReason::Cargo)
    ) {
        buy.lead = Some("Capped".to_owned());
    }
    if filter == Filter::All {
        buy.note = row_order_hint(data, inputs.fees, row);
    }
    vec![
        Cell::text(line.name.clone()),
        Cell::int(i128::from(row.listed), grouped(row.listed)),
        price,
        sold_cell(line.item.region_sold_a_day),
        days_cell(row.days_left),
        buy,
        cost_cell(row),
    ]
}

fn buy_order_cells(line: &Line, data: &PageData) -> Vec<Cell> {
    let row = &line.row;
    let order = order_price(data, row.type_id);
    let ask = ask_price(data, row.type_id);
    let saves = match (ask, order) {
        (Some(ask), Some(order)) => ask
            .checked_sub(order)
            .map_or_else(Cell::missing, Cell::money),
        (Some(_), None) | (None, _) => Cell::missing(),
    };
    let total = order
        .and_then(|order| order.checked_mul_qty(row.to_buy))
        .map_or_else(Cell::missing, Cell::money);
    vec![
        Cell::text(line.name.clone()),
        Cell::int(i128::from(row.to_buy), grouped(row.to_buy)),
        order.map_or_else(Cell::missing, Cell::money),
        ask.map_or_else(Cell::missing, Cell::money),
        saves,
        total,
        status_cell(data, row.type_id),
    ]
}

fn table_rows(lines: &[&Line], data: &PageData, inputs: &Inputs<'_>, filter: Filter) -> Vec<Row> {
    let buy_orders = filter == Filter::BuyOrders;
    lines
        .iter()
        .map(|line| Row {
            key: u64::from(line.row.type_id),
            depth: 0,
            cells: if buy_orders {
                buy_order_cells(line, data)
            } else {
                restock_cells(line, data, inputs, filter)
            },
        })
        .collect()
}

fn shown_row(line: &Line, data: &PageData, buy_orders: bool) -> footer::Shown {
    let order_price = order_price(data, line.row.type_id);
    let total = order_price.and_then(|order| order.checked_mul_qty(line.row.to_buy));
    let cost = if buy_orders {
        total.unwrap_or(line.row.cost)
    } else {
        line.row.cost
    };
    footer::Shown {
        name: line.name.clone(),
        type_id: line.row.type_id,
        units: line.row.to_buy,
        volume: line.row.volume,
        cost,
        profit: line.row.profit,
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

fn columns(buy_orders: bool) -> [Column; 7] {
    if buy_orders {
        [
            column("item", "Item", ColumnKind::Text, 200.0),
            column("qty", "Qty", ColumnKind::Number, 65.0),
            column("order", "Order price", ColumnKind::Money, 105.0),
            column("ask", "Source sell", ColumnKind::Money, 105.0),
            column("saves", "Saves/unit", ColumnKind::Money, 100.0),
            column("total", "Total", ColumnKind::Money, 105.0),
            column("status", "Status", ColumnKind::Text, 95.0),
        ]
    } else {
        [
            column("item", "Item", ColumnKind::Text, 200.0),
            column("listed", "Listed", ColumnKind::Number, 70.0),
            column("price", "Price", ColumnKind::Money, 105.0),
            column("sold", "Sold/day", ColumnKind::Number, 80.0),
            column("days", "Days left", ColumnKind::Number, 80.0),
            column("buy", "To buy", ColumnKind::Number, 115.0),
            column("cost", "Cost", ColumnKind::Money, 110.0),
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
    let sell_list = hub.sell_style == SellMode::SellOrder;
    let (profit_sell_now, profit_list) = if sell_list {
        (None, Some(line.item.unit_profit))
    } else {
        (Some(line.item.unit_profit), None)
    };
    let rate = match hub.rate_mode {
        RateMode::Region => line.item.region_sold_a_day,
        RateMode::Yours => line.item.your_sold_a_day,
    }
    .filter(|units| *units > 0);
    let sold = rate.map_or_else(|| "—".to_owned(), grouped);
    let stock = format!("{} days", hub.stock_days);
    let listed = grouped(line.row.listed);
    let restock_lines = [
        ("Sold/day", sold.as_str()),
        ("Stock", stock.as_str()),
        ("Listed", listed.as_str()),
    ];
    let source = data.hub_label();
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
        fees: inputs.fees,
        profit_sell_now,
        profit_list,
        sell_list,
        buy_now: lowest_sell(book),
        buy_order: buy_style::bid(book),
        buy_style: hover_buy_style(line.style),
        restock: Some(HoverRestock {
            lines: &restock_lines,
            cap_label: cap_label(line.row.cap),
            to_buy: Some(line.row.to_buy),
        }),
        source: &source,
    };
    hover::show(ui, style, &hover);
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
    let name = ui.add(Label::new(line.name.as_str()).selectable(false));
    let name = if book_of(data, line.row.type_id).is_some()
        && data.details.contains_key(&line.row.type_id)
    {
        name.on_hover_ui(|ui| hover_row(ui, style, data, hub, inputs, line))
    } else {
        name
    };
    name.context_menu(|ui| item_menu(ui, line, pending_style));
    for tag in &line.tags {
        let response = marks::tag(ui, style, tag.word, tag.tone).on_hover_text(tag.hover.as_str());
        response.context_menu(|ui| item_menu(ui, line, pending_style));
    }
}

/// The settings chips and the filter segments, returning the filter to show this frame.
fn controls(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    data: &mut PageData,
    hub: &Hub,
    counts: [usize; 4],
) -> Filter {
    let sep: Separators = numbers::style(ui.ctx()).separators;
    let rate = match hub.rate_mode {
        RateMode::Region => "Region",
        RateMode::Yours => "Yours",
    };
    let stock = format!("{} days", hub.stock_days);
    let max = format!("{}/item", fmt::short(hub.max_per_item, sep));
    ui.horizontal(|ui| {
        if controls::compact_chip(ui, style, "Rate", rate, ChipState::Plain).clicked() {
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
        controls::compact_chip(ui, style, "Stock", &stock, ChipState::Plain);
        controls::compact_chip(ui, style, "Max", &max, ChipState::Plain);
    });
    let mut filter = ui
        .data(|data| data.get_temp::<Filter>(filter_id()))
        .unwrap_or_default();
    let [all, buy_now, buy_orders, flagged] = counts;
    let segments = [
        ("All", all),
        ("Buy now", buy_now),
        ("Buy orders", buy_orders),
        ("Flagged", flagged),
    ];
    if let Some(index) = controls::segments(ui, style, &segments, filter.index())
        && let Some(next) = Filter::from_index(index)
    {
        filter = next;
        ui.data_mut(|data| {
            data.insert_temp(filter_id(), next);
        });
    }
    filter
}

/// Draws the Restock table of the saved hub, if one is loaded.
pub fn show(ui: &mut Ui, cx: &mut Shared, data: &mut PageData, inputs: &Inputs<'_>) -> Drawn {
    let Some(hub) = data.hub.clone() else {
        ui.data_mut(|data| {
            data.remove_temp::<String>(error_id());
        });
        return Drawn::default();
    };
    let style = cx.style;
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
    let lines = lines_from(data, &hub, inputs, &result.rows);
    let counts = filter_counts(&lines);
    let filter = controls(ui, &style, cx, data, &hub, counts);
    let kept = kept_lines(&lines, filter);
    let buy_orders = filter == Filter::BuyOrders;
    let rows = table_rows(&kept, data, inputs, filter);
    let columns = columns(buy_orders);
    let table_id = table_id(buy_orders);
    let lines_by_key: BTreeMap<u64, &Line> = kept
        .iter()
        .map(|line| (u64::from(line.row.type_id), *line))
        .collect();
    let mut pending_style = None;
    {
        let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            let Some(line) = lines_by_key.get(&key).copied() else {
                return false;
            };
            match column {
                "item" => {
                    item_cell(ui, &style, data, &hub, inputs, line, &mut pending_style);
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
        let table = Table::new(table_id, &columns).no_arrows();
        let table = if buy_orders {
            table
        } else {
            table.start(BTreeSet::new(), Some((DAYS_COLUMN, Direction::Ascending)))
        };
        table.show_with(ui, &style, cx.density, &rows, None, &mut draw);
    }
    if let Some((type_id, next_style)) = pending_style {
        match cx.store.set_item_style(hub.id, type_id, Some(next_style)) {
            Ok(()) => data.invalidate(),
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the buy style: {error}"
            ))),
        }
    }
    let order = crate::table::shown_order(ui.ctx(), table_id).unwrap_or_else(|| {
        kept.iter()
            .map(|line| u64::from(line.row.type_id))
            .collect()
    });
    let shown = order
        .iter()
        .filter_map(|key| {
            lines_by_key
                .get(key)
                .copied()
                .map(|line| shown_row(line, data, buy_orders))
        })
        .collect();
    Drawn { shown, buy_orders }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell as Flag;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_core::volume::Volume;
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::kit::marks::Tone;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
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
            region_sold_a_day: Some(10),
            your_sold_a_day: Some(5),
            unit_cost: tt_money(1_000),
            unit_profit: tt_money(100),
            unit_volume: tt_volume(1),
        }
    }

    fn a_line(type_id: TypeId, style: BuyStyle, tagged: bool) -> Line {
        Line {
            row: a_row(type_id, DaysLeft::Days(1)),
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
        }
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
        let fees = FeeSettings::default();
        let inputs = Inputs {
            items: &items,
            names: &names,
            region_name: "The Forge",
            fees: &fees,
        };
        let rows = vec![
            a_row(7, DaysLeft::Days(3)),
            a_row(6, DaysLeft::Days(1)),
            a_row(9, DaysLeft::NoSalesYet),
            a_row(8, DaysLeft::SoldOut),
        ];
        let lines = lines_from(&data, &hub, &inputs, &rows);
        let kept = kept_lines(&lines, Filter::All);
        let model = table_rows(&kept, &data, &inputs, Filter::All);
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
                "Cost"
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
        let fees = FeeSettings::default();
        let inputs = Inputs {
            items: &items,
            names: &names,
            region_name: "The Forge",
            fees: &fees,
        };
        let mut hub = Hub::default();
        let region = settings_for(&hub);
        let result = restock(&items, &region).expect("a restock");
        assert_eq!(
            (result.rows[0].days_left, result.rows[0].to_buy),
            (DaysLeft::Days(2), 50)
        );
        let lines = lines_from(&data, &hub, &inputs, &result.rows);
        let kept = kept_lines(&lines, Filter::All);
        let model = table_rows(&kept, &data, &inputs, Filter::All);
        assert_eq!(model[0].cells[3].text, "10");

        hub.rate_mode = RateMode::Yours;
        let yours = settings_for(&hub);
        let result = restock(&items, &yours).expect("a restock");
        assert_eq!(
            (result.rows[0].days_left, result.rows[0].to_buy),
            (DaysLeft::Days(4), 15)
        );
        let lines = lines_from(&data, &hub, &inputs, &result.rows);
        let kept = kept_lines(&lines, Filter::All);
        let model = table_rows(&kept, &data, &inputs, Filter::All);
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
    fn order_hint_needs_savings_five_percent_and_three_days() {
        let fee = Rate::from_ppm(30_000);
        assert_eq!(
            order_hint(isk("100.00"), isk("90.00"), fee, DaysLeft::Days(3)),
            Some("Order −7%".to_owned())
        );
        assert_eq!(
            order_hint(isk("100.00"), isk("90.00"), fee, DaysLeft::Days(2)),
            None
        );
        assert_eq!(
            order_hint(isk("100.00"), isk("95.00"), fee, DaysLeft::Days(3)),
            None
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
        fees: FeeSettings,
        drawn: Drawn,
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
            region_sold_a_day: Some(10),
            your_sold_a_day: Some(5),
            unit_cost: tt_money(100_000_000_000),
            unit_profit: tt_money(100),
            unit_volume: tt_volume(1),
        }];
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let style = cx.style;
        let ready = Rc::new(Flag::new(false));
        let ready_out = Rc::clone(&ready);
        let bench = Bench {
            cx,
            data,
            items,
            names,
            region: "The Forge".to_owned(),
            fees: FeeSettings::default(),
            drawn: Drawn::default(),
        };
        let mut harness = Harness::builder()
            .with_size(vec2(900.0, 400.0))
            .build_ui_state(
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
                    };
                    let drawn = show(ui, &mut state.cx, &mut state.data, &inputs);
                    state.drawn = drawn;
                },
                bench,
            );
        harness.run_steps(2);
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
}
