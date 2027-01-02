//! The Explore table: every item worth hauling for a saved hub or an unsaved pair, one number per
//! cell, with the filters and settings above it. The caller draws the card around it and the
//! footer under it.

use std::collections::BTreeMap;
use std::sync::Arc;

use egui::{Align, Context, Id, Label, Layout, RichText, Sense, Ui, UiBuilder, vec2};
use mop_core::explore::{ExploreInput, HubPrice, Source};
use mop_core::fees::BrokerFee;
use mop_core::freight::{UnitCharge, unit_charge};
use mop_core::industry::TypeId;
use mop_core::market_flags::{self, Limits, Quote};
use mop_core::money::{Money, Rate};
use mop_core::price_step::{one_step_over, one_step_under};
use mop_core::profit::SellMode as RouteSellMode;
use mop_core::restock::{self, DEFAULT_STOCK_DAYS, Sold};
use mop_core::trade_route::{Order, RouteInput, RouteRow, receipt as route_receipt};
use mop_core::volume::Volume;
use mop_store::hubs::{BuyStyle, PriceMode, RateMode};
use mop_store::orders::OwnOrder;
use mop_store::plans::SellMode;
use mop_store::trade_routes::{DEFAULT_FROM_STATION, DEFAULT_TO_STATION};

use crate::Shared;
use crate::kit::cards::table_card;
use crate::kit::controls::{self, ChipState};
use crate::kit::fmt::{self, Separators};
use crate::kit::marks;
use crate::kit::{self, ButtonKind};
use crate::orders::rows::grouped;
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row, SortKey};
use crate::theme::Style;

use super::books::{self, Book};
use super::buy_style;
use super::data::{PageData, PageHub};
use super::flags::{self, Tag};
use super::footer;
use super::freight::Freight;
use super::hover::{self, FreightPart, HoverData, ProfitInput, ProfitReceipt};
use super::inputs::FeeProfile;
use super::sell_ways::{self, Comparison};

/// Days in a week: the sales history is kept by the week and shown by the day.
/// The sold-a-day minimum of an unsaved pair.
pub(super) const UNSAVED_MIN_SOLD: u32 = 5;
/// The default number of rows of an unsaved pair.
const DEFAULT_TOP_N: u32 = 50;

/// What the caller passes in: worked out once when the page data loads, never per frame.
pub struct Inputs<'a> {
    pub names: &'a BTreeMap<TypeId, String>,
    pub hub_name: &'a str,
    pub region_name: &'a str,
    pub source_name: &'a str,
    pub fees: &'a FeeProfile,
    pub cargo: Volume,
    pub budget: Option<Money>,
    pub freight: &'a Freight,
    pub character_id: Option<u64>,
    pub left_out: usize,
}

/// The rows drawn, in drawn order, for the footer, and whether the Buy orders list is showing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drawn {
    pub shown: Vec<footer::Shown>,
    pub buy_orders: bool,
}

/// Which rows the table keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Filter {
    #[default]
    All,
    BuyNow,
    BuyOrders,
    Flagged,
}

/// The choices the view keeps in egui's temporary memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kept {
    filter: Filter,
    top_n: u32,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            filter: Filter::All,
            top_n: DEFAULT_TOP_N,
        }
    }
}

fn state_id() -> Id {
    Id::new("markets explore view")
}

fn cache_id() -> Id {
    state_id().with("built")
}

fn load_kept(ctx: &Context) -> Kept {
    ctx.data(|data| data.get_temp::<Kept>(state_id()))
        .unwrap_or_default()
}

fn keep(ctx: &Context, kept: Kept) {
    ctx.data_mut(|data| data.insert_temp(state_id(), kept));
}

/// The number of rows the unsaved pair's Explore view asks for.
pub(crate) fn pair_top_n(ctx: &Context) -> u32 {
    load_kept(ctx).top_n
}

#[cfg(test)]
pub(crate) fn set_pair_top_n(ctx: &Context, top_n: u32) {
    let mut kept = load_kept(ctx);
    kept.top_n = top_n;
    keep(ctx, kept);
}

/// The settings one build uses, from the hub or from the defaults of an unsaved pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Config {
    filter: Filter,
    top_n: u32,
    min_sold_per_day: u32,
    buy_style: BuyStyle,
}

/// The four counts over the items kept before the filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Counts {
    all: usize,
    buy_now: usize,
    buy_orders: usize,
    flagged: usize,
}

/// One drawn row's metadata, kept beside the table row for drawing and actions.
#[derive(Debug, Clone)]
struct ItemMeta {
    type_id: TypeId,
    name: String,
    book_index: usize,
    tags: Vec<Tag>,
    in_stock: bool,
    hidden: bool,
    style: BuyStyle,
    hover_style: buy_style::Style,
    profit_sell_now: Option<Money>,
    profit_list: Option<Money>,
    sell_list: bool,
    buy_now: Option<Money>,
    buy_order: Option<Money>,
    profit_receipt: Option<ProfitReceipt>,
    profit_source: String,
    fetched_at: i64,
    chosen: SellMode,
    comparison: Comparison,
}

/// The whole calculation of one frame, with nothing drawn.
#[derive(Debug, Clone)]
struct Built {
    columns: Vec<Column>,
    rows: Vec<Row>,
    counts: Counts,
    shown: Vec<footer::Shown>,
    items: Vec<ItemMeta>,
    failed: usize,
    buy_orders: bool,
}

/// Everything the built table depends on besides the item names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheKey {
    revision: u64,
    config: Config,
    show_hidden: bool,
    separators: Separators,
    hub_name: String,
    region_name: String,
    source_name: String,
    fees: FeeProfile,
    cargo: Volume,
    budget: Option<Money>,
    freight: Freight,
}

impl CacheKey {
    fn new(data: &PageData, inputs: &Inputs<'_>, config: Config, separators: Separators) -> Self {
        Self {
            revision: data.revision(),
            config,
            show_hidden: data.show_hidden,
            separators,
            hub_name: inputs.hub_name.to_owned(),
            region_name: inputs.region_name.to_owned(),
            source_name: inputs.source_name.to_owned(),
            fees: inputs.fees.clone(),
            cargo: inputs.cargo,
            budget: inputs.budget,
            freight: inputs.freight.clone(),
        }
    }
}

/// The last built table and the key it was built from, kept in egui's temporary memory.
#[derive(Debug, Clone)]
struct Cached {
    key: CacheKey,
    built: Arc<Built>,
    builds: u64,
}

/// What one price attempt produced.
enum PriceAttempt {
    /// The source could not be priced because a needed setting was missing.
    Missing,
    /// The route calculation failed.
    Failed,
    Priced(Priced),
}

/// One priced run.
#[derive(Clone, Copy)]
struct Priced {
    row: RouteRow,
}

/// Draws the Explore card for `data`: the view tabs, chips and filter segments in one header, then
/// the table and its footer. Returns the rows drawn and whether the Buy orders list is showing.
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
    let context = ui.ctx().clone();
    let mut kept = load_kept(&context);
    let config = match &data.hub {
        Some(hub) => Config {
            filter: kept.filter,
            top_n: hub.top_n,
            min_sold_per_day: hub.min_sold_per_day,
            buy_style: hub.buy_style,
        },
        None => Config {
            filter: kept.filter,
            top_n: kept.top_n,
            min_sold_per_day: UNSAVED_MIN_SOLD,
            buy_style: data.any_buy_style,
        },
    };
    let sep = kit::numbers::style(&context).separators;
    let built = build_cached(&context, data, inputs, config, sep);
    let mut config = config;
    let style = cx.style;
    let density = cx.density;
    let now = (cx.clock)();
    let table_id = Id::new("markets explore table");
    let mut top_clicked = false;
    let mut filter_click = None;
    let mut pending_actions: Vec<PendingAction> = Vec::new();
    let mut drawn_shown = Vec::new();
    let mut drawn_buy_orders = built.buy_orders;
    let could_not_price = built.failed.checked_add(inputs.left_out);
    table_card(
        ui,
        &style,
        |ui| {
            tabs(ui);
            if controls::compact_chip(
                ui,
                &style,
                "Top",
                &config.top_n.to_string(),
                ChipState::Plain,
            )
            .clicked()
            {
                top_clicked = true;
            }
            controls::compact_chip(
                ui,
                &style,
                "Min",
                &format!("{} sold/day", config.min_sold_per_day),
                ChipState::Plain,
            );
            if let Some(count) = could_not_price
                && count > 0
            {
                ui.add(Label::new(
                    RichText::new(format!("{count} items could not be priced")).color(style.mute),
                ));
            }
        },
        |ui| {
            let counts = built.counts;
            let items = [
                ("All", counts.all),
                ("Buy now", counts.buy_now),
                ("Buy orders", counts.buy_orders),
                ("Flagged", counts.flagged),
            ];
            let selected = match config.filter {
                Filter::All => 0,
                Filter::BuyNow => 1,
                Filter::BuyOrders => 2,
                Filter::Flagged => 3,
            };
            if let Some(clicked) = controls::segments(ui, &style, &items, selected) {
                let next = match clicked {
                    0 => Filter::All,
                    1 => Filter::BuyNow,
                    2 => Filter::BuyOrders,
                    _ => Filter::Flagged,
                };
                filter_click = Some(next);
            }
        },
        |ui| {
            let table_height = (ui.available_height() - footer::HEIGHT).max(0.0);
            let (table_rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
            {
                let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
                    if !matches!(
                        column,
                        "item" | "source" | "sell_now" | "list" | "m3" | "profit"
                    ) {
                        return false;
                    }
                    let Some(meta) = built
                        .items
                        .iter()
                        .find(|meta| u64::from(meta.type_id) == key)
                    else {
                        return false;
                    };
                    match column {
                        "item" => {
                            draw_item_cell(ui, &style, data, inputs, meta, &mut pending_actions);
                        }
                        "source" => {
                            let price = meta
                                .buy_now
                                .map_or(fmt::MISSING.to_owned(), |price| fmt::cell(price, sep));
                            let response = ui.add(Label::new(price).selectable(false));
                            if let Some(medians) = price_lines(data, meta) {
                                response.on_hover_text(medians);
                            }
                        }
                        "sell_now" | "list" => {
                            let mode = if column == "sell_now" {
                                SellMode::BuyOrders
                            } else {
                                SellMode::SellOrder
                            };
                            draw_sell_cell(
                                ui,
                                &style,
                                meta,
                                mode,
                                sep,
                                data.hub.as_ref().map(|hub| hub.id),
                                &mut pending_actions,
                            );
                        }
                        _ => {
                            if !draw_profit_cell(ui, &style, &built, meta, column, now) {
                                return false;
                            }
                        }
                    }
                    true
                };
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(table_rect)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        Table::new(table_id, &built.columns)
                            .no_arrows()
                            .fill()
                            .show_with(ui, &style, density, &built.rows, None, &mut draw);
                    },
                );
                drop(draw);
            }
            let order = crate::table::shown_order(ui.ctx(), table_id)
                .unwrap_or_else(|| built.rows.iter().map(|row| row.key).collect());
            let shown_by_key: BTreeMap<u64, &footer::Shown> = built
                .rows
                .iter()
                .map(|row| row.key)
                .zip(built.shown.iter())
                .collect();
            let shown: Vec<footer::Shown> = order
                .iter()
                .filter_map(|key| shown_by_key.get(key).map(|shown| (*shown).clone()))
                .collect();
            if built.buy_orders {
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
            drawn_buy_orders = built.buy_orders;
        },
    );
    if top_clicked {
        let next = match config.top_n {
            50 => 100,
            100 => 200,
            _ => DEFAULT_TOP_N,
        };
        set_top_n(cx, data, &context, &mut kept, &mut config, next);
    }
    if let Some(next) = filter_click {
        kept.filter = next;
        keep(&context, kept);
    }
    for pending in pending_actions {
        apply_action(pending.action, pending.hub_id, pending.type_id, cx, data);
    }
    Drawn {
        shown: drawn_shown,
        buy_orders: drawn_buy_orders,
    }
}

/// Returns the last built table when its key still matches, else builds and keeps a new one.
fn build_cached(
    context: &Context,
    data: &PageData,
    inputs: &Inputs<'_>,
    config: Config,
    sep: Separators,
) -> Arc<Built> {
    // `names` is left out of the key: the caller changes the names only when the page data
    // loads, and every load moves the data revision.
    let key = CacheKey::new(data, inputs, config, sep);
    if let Some(cached) = context.data(|data| data.get_temp::<Cached>(cache_id()))
        && cached.key == key
    {
        return Arc::clone(&cached.built);
    }
    let built = Arc::new(build(data, inputs, config, sep));
    let builds = context
        .data(|data| data.get_temp::<Cached>(cache_id()))
        .map_or(1, |cached| {
            // A build count cannot reach the top of u64 in the life of a window, so this cannot saturate.
            cached.builds.saturating_add(1)
        });
    context.data_mut(|data| {
        data.insert_temp(
            cache_id(),
            Cached {
                key,
                built: Arc::clone(&built),
                builds,
            },
        );
    });
    built
}

/// Saves a Top click on a saved hub, or keeps it for an unsaved pair.
fn set_top_n(
    cx: &mut Shared,
    data: &mut PageData,
    context: &Context,
    kept: &mut Kept,
    config: &mut Config,
    next: u32,
) {
    if let Some(mut changed) = data.hub.clone() {
        changed.top_n = next;
        match cx.store.save_hub(&changed) {
            Ok(()) => {
                data.hub = Some(changed);
                data.invalidate();
            }
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the hub's top items: {error}"
            ))),
        }
    } else {
        kept.top_n = next;
        config.top_n = next;
        keep(context, *kept);
    }
}

/// The broker fees on the two sides of the route.
#[derive(Debug, Clone, Copy)]
struct RouteFees {
    buy: BrokerFee,
    sell: BrokerFee,
}

/// The route's source and destination station ids: the hub's when loaded, else the active pair.
fn stations(data: &PageData) -> (i64, i64) {
    if let Some(hub) = data.hub.as_ref() {
        return (hub.from_station, hub.to_station);
    }
    match data.active {
        PageHub::Any {
            from_station,
            to_station,
        } => (from_station, to_station),
        PageHub::Saved(_) => (DEFAULT_FROM_STATION, DEFAULT_TO_STATION),
    }
}

/// How much of one item Explore suggests at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wanted {
    units: u64,
    max_cost: Option<Money>,
}

/// The amount Restock would ask for: the hub's stock days of sales, less the units already listed,
/// for at most its ISK per item. An unsaved pair takes the usual stock days and has no ISK limit.
/// A hub that goes by the player's own sales has none for a new item, so its region's sales count.
/// `None` when a number is out of range.
fn wanted_units(data: &PageData, type_id: TypeId, region: Option<Sold>) -> Option<Wanted> {
    let (stock_days, max_cost, rate) = match data.hub.as_ref() {
        Some(hub) => (
            u64::from(hub.stock_days),
            Some(hub.max_per_item),
            hub.rate_mode,
        ),
        None => (DEFAULT_STOCK_DAYS, None, RateMode::Region),
    };
    let sold = match rate {
        RateMode::Region => region,
        RateMode::Yours => {
            let yours = super::inputs::your_week(data, type_id);
            if data.stock.contains(&type_id) {
                yours.map(Sold::week)
            } else {
                yours.filter(|units| *units > 0).map(Sold::week).or(region)
            }
        }
    };
    let listed = sell_ways::listed_units(data.dest_orders.sells.get(&type_id).map(Vec::as_slice))?;
    let units = restock::wanted_units(sold.unwrap_or(Sold::week(0)), stock_days, listed).ok()?;
    Some(Wanted { units, max_cost })
}

/// The cheapest `units` of the orders, the last one in part.
fn first_units(orders: &[Order], units: u64) -> Vec<Order> {
    let mut sorted = orders.to_vec();
    sorted.sort_by_key(|order| order.price);
    let mut left = units;
    let mut taken = Vec::new();
    for order in sorted {
        let units = order.units.min(left);
        if units == 0 {
            break;
        }
        // `units` is at most `left`, so this cannot saturate.
        left = left.saturating_sub(units);
        taken.push(Order { units, ..order });
    }
    taken
}

/// Works out the columns, rows, counts and footer rows of the Explore view from `data`.
#[expect(
    clippy::too_many_lines,
    reason = "one pass builds every kept row, its tags, counts, cells and footer row"
)]
fn build(data: &PageData, inputs: &Inputs<'_>, config: Config, sep: Separators) -> Built {
    let hub = data.hub.as_ref();
    let (from_station, to_station) = stations(data);
    let fees = RouteFees {
        buy: books::buy_broker(hub, from_station, inputs.fees.buy_settings()),
        sell: books::sell_broker(hub, to_station, inputs.fees.sell_settings()),
    };
    let fill_days = hub.and_then(|hub| hub.fill_days);
    let tax = books::sales_rate(inputs.fees.sell_settings());
    let limits = Limits {
        spike: data.settings.spike,
        dip: data.settings.dip,
    };
    let columns = columns(inputs.region_name, inputs.source_name);
    let setting = hub.map_or(data.any_sell_mode, |hub| hub.sell_style);
    let mut failed = 0usize;
    let mut counts = Counts::default();
    let mut candidates: Vec<Candidate> = Vec::new();
    for (book_index, book) in data.books.iter().enumerate() {
        let Some(detail) = data.details.get(&book.type_id) else {
            continue;
        };
        let style = data
            .item_styles
            .get(&book.type_id)
            .copied()
            .unwrap_or(config.buy_style);
        let Some(cost) = sell_ways::source_cost(book, style, fees.buy) else {
            failed = failed.saturating_add(1);
            continue;
        };
        let Some(cheapest_freight) =
            sell_ways::freight_unit(inputs.freight, book.type_id, book.unit_volume, cost.goods)
        else {
            failed = failed.saturating_add(1);
            continue;
        };
        let ways = sell_ways::unit_profits(book, cost.unit_cost, cheapest_freight, tax, fees.sell);
        let saved = data.sell_choice(book.type_id);
        let chosen = sell_ways::in_use(saved, setting, ways);
        let mode = match chosen {
            SellMode::BuyOrders => PriceMode::SellNow,
            SellMode::SellOrder => PriceMode::List,
        };
        let region_sold = detail.sold(data.period());
        let Some(wanted) = wanted_units(data, book.type_id, region_sold) else {
            failed = failed.saturating_add(1);
            continue;
        };
        let receipt = match price_book(book, inputs, style, mode, fees, fill_days, tax, wanted) {
            PriceAttempt::Priced(receipt) => receipt,
            PriceAttempt::Missing | PriceAttempt::Failed => {
                // A failed count cannot overflow: it is bounded by the length of `data.books`.
                failed = failed.saturating_add(1);
                continue;
            }
        };
        if receipt.row.units == 0 {
            continue;
        }
        let current = receipt.row;
        let buy_order = style == BuyStyle::BuyOrder;
        let paid = if current.units > 0 {
            current.avg_buy
        } else {
            cost.goods
        };
        let Some(source_fee) = (if buy_order {
            cost.unit_cost.checked_sub(cost.goods)
        } else {
            Some(Money::ZERO)
        }) else {
            failed = failed.saturating_add(1);
            continue;
        };
        let charge = match inputs.freight {
            Freight::Card { card, .. } => {
                let unit_card = super::freight::unit_card(card);
                match unit_charge(&unit_card, book.type_id, book.unit_volume, paid) {
                    Ok(charge) => Some(charge),
                    Err(_) => {
                        failed = failed.saturating_add(1);
                        continue;
                    }
                }
            }
            Freight::NotCounted | Freight::Myself | Freight::Unknown(_) => None,
        };
        let unit_freight = charge.as_ref().map_or(Money::ZERO, |charge| charge.total);
        let Some(unit_cost) = paid.checked_add(source_fee) else {
            failed = failed.saturating_add(1);
            continue;
        };
        let listed =
            sell_ways::listed_units(data.dest_orders.sells.get(&book.type_id).map(Vec::as_slice))
                .unwrap_or(0);
        let source_label = hover::source_label(inputs.source_name, buy_order);
        let comparison = sell_ways::compare(&sell_ways::CompareInput {
            book,
            source_price: paid,
            unit_cost,
            unit_freight,
            tax,
            sell_fee: fees.sell,
            source_fee_rate: buy_order.then(|| books::broker_percent(fees.buy)),
            freight: inputs.freight,
            units_to_buy: current.units,
            listed,
            sold: region_sold,
            source_label: source_label.clone(),
            ways,
        });
        let chosen_side = *comparison.side(chosen);
        let Some(profit) = chosen_side.profit else {
            continue;
        };
        if profit <= Money::ZERO {
            continue;
        }
        let Some(units_taken) = chosen_side.units else {
            continue;
        };
        let Some(region_sold) = region_sold else {
            continue;
        };
        let Some(sold) = region_sold.units.checked_div(region_sold.days) else {
            continue;
        };
        if sold < u64::from(config.min_sold_per_day) {
            continue;
        }
        if data.hidden.contains(&book.type_id) && !data.show_hidden {
            continue;
        }
        let lowest_sell = book.sell.iter().map(|order| order.price).min();
        let profit_sell_now = comparison.sell_now.profit_unit;
        let profit_list = comparison.list.profit_unit;
        let mut tags = Vec::new();
        if let Some(reads) = data.reads.get(&book.type_id)
            && let Some(tag) = flags::supply(reads)
        {
            tags.push(tag);
        }
        if let Some(tag) = books::bid_tag(book, hub, to_station, inputs.fees.sell_settings()) {
            tags.push(tag);
        }
        let source_quote = Quote {
            price: lowest_sell.unwrap_or(Money::ZERO),
            middle: lowest_sell.and(detail.source_middle),
        };
        let hub_quote = Quote {
            price: book.best_ask.unwrap_or(Money::ZERO),
            middle: book.best_ask.and(book.middle),
        };
        tags.extend(flags::movement_tags(&market_flags::flags(
            source_quote,
            hub_quote,
            limits,
        )));
        // Each count is over the items kept so far and cannot exceed the book count.
        counts.all = counts.all.saturating_add(1);
        match style {
            BuyStyle::SellOrders => counts.buy_now = counts.buy_now.saturating_add(1),
            BuyStyle::BuyOrder => {
                counts.buy_orders = counts.buy_orders.saturating_add(1);
            }
        }
        if !tags.is_empty() {
            counts.flagged = counts.flagged.saturating_add(1);
        }
        let Some(volume) = book.unit_volume.checked_mul_qty(current.units) else {
            failed = failed.saturating_add(1);
            continue;
        };
        let Some(profit_per_m3) = per_m3(profit, units_taken, book.unit_volume) else {
            failed = failed.saturating_add(1);
            continue;
        };
        let cost_total = current.buy_spend;
        let name = inputs
            .names
            .get(&book.type_id)
            .cloned()
            .unwrap_or_else(|| fmt::MISSING.to_owned());
        let order_price = buy_style::bid(book);
        let cells = vec![
            Cell::text(name.clone()),
            lowest_sell.map_or_else(missing_cell, |price| money_cell(price, sep)),
            sell_cell(comparison.sell_now.profit_unit, sep),
            sell_cell(comparison.list.profit_unit, sep),
            sold_cell(region_sold, detail.change, sep),
            money_cell(profit_per_m3, sep),
            Cell::int(i128::from(current.units), grouped(current.units)),
            money_cell(profit, sep),
        ];
        let profit_receipt = explore_profit(
            &comparison,
            &chosen_side,
            charge.as_ref(),
            buy_order,
            source_fee,
            book,
            inputs,
            chosen,
            tax,
            fees,
        );
        let profit_source = format!("{}\n{source_label}, ESI", inputs.fees.sell.receipt_source());
        let meta = ItemMeta {
            type_id: book.type_id,
            name: name.clone(),
            book_index,
            tags,
            in_stock: data.stock.contains(&book.type_id),
            hidden: data.hidden.contains(&book.type_id),
            style,
            hover_style: hover_style(style),
            profit_sell_now,
            profit_list,
            sell_list: chosen == SellMode::SellOrder,
            buy_now: lowest_sell,
            buy_order: order_price,
            profit_receipt,
            profit_source,
            fetched_at: book.fetched_at,
            chosen,
            comparison,
        };
        let shown = footer::Shown {
            name,
            type_id: book.type_id,
            units: current.units,
            volume,
            unit_volume: book.unit_volume,
            unit_value: paid,
            cost: cost_total,
            profit,
            profit_before_freight: chosen_side.before_freight,
            no_sale_price: false,
            order_price,
            placed: data.source_orders.buys.contains_key(&book.type_id),
        };
        candidates.push(Candidate {
            type_id: book.type_id,
            profit_per_m3,
            cells,
            meta,
            shown,
        });
    }
    candidates.retain(|candidate| match config.filter {
        Filter::All => true,
        Filter::BuyNow => candidate.meta.style == BuyStyle::SellOrders,
        Filter::BuyOrders => candidate.meta.style == BuyStyle::BuyOrder,
        Filter::Flagged => !candidate.meta.tags.is_empty(),
    });
    candidates.sort_by(|left, right| {
        right
            .profit_per_m3
            .cmp(&left.profit_per_m3)
            .then_with(|| left.type_id.cmp(&right.type_id))
    });
    let limit = usize::try_from(config.top_n).unwrap_or(usize::MAX);
    candidates.truncate(limit);
    let mut rows = Vec::with_capacity(candidates.len());
    let mut items = Vec::with_capacity(candidates.len());
    let mut shown = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        rows.push(Row {
            key: u64::from(candidate.type_id),
            depth: 0,
            cells: candidate.cells,
        });
        items.push(candidate.meta);
        shown.push(candidate.shown);
    }
    Built {
        columns,
        rows,
        counts,
        shown,
        items,
        failed,
        buy_orders: config.filter == Filter::BuyOrders,
    }
}

/// One kept item before the filter, sort and cap.
struct Candidate {
    type_id: TypeId,
    profit_per_m3: Money,
    cells: Vec<Cell>,
    meta: ItemMeta,
    shown: footer::Shown,
}

/// The Explore table's columns, with both ways to sell side by side.
fn columns(region_name: &str, source_name: &str) -> Vec<Column> {
    let sold_label = if region_name.is_empty() {
        "Sold/day".to_owned()
    } else {
        format!("Sold/day ({region_name})")
    };
    vec![
        Column {
            id: "item",
            label: "Item".to_owned(),
            kind: ColumnKind::Text,
            width: 240.0,
        },
        Column {
            id: "source",
            label: format!("{source_name} sell"),
            kind: ColumnKind::Money,
            width: 104.0,
        },
        Column {
            id: "sell_now",
            label: "Sell now".to_owned(),
            kind: ColumnKind::Money,
            width: 104.0,
        },
        Column {
            id: "list",
            label: "List".to_owned(),
            kind: ColumnKind::Money,
            width: 104.0,
        },
        Column {
            id: "sold",
            label: sold_label,
            kind: ColumnKind::Number,
            width: 156.0,
        },
        Column {
            id: "m3",
            label: "ISK/m³".to_owned(),
            kind: ColumnKind::Money,
            width: 104.0,
        },
        Column {
            id: "qty",
            label: "Qty".to_owned(),
            kind: ColumnKind::Number,
            width: 84.0,
        },
        Column {
            id: "profit",
            label: "Profit".to_owned(),
            kind: ColumnKind::Money,
            width: 96.0,
        },
    ]
}

/// A sell-way cell: the unit profit or the dash when that way has no price.
fn sell_cell(profit: Option<Money>, sep: Separators) -> Cell {
    let Some(profit) = profit else {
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

/// The units sold a day, keeping the period's units for the exact order, led by how far the last 7
/// days are from the 30-day average when it is much.
fn sold_cell(sold: Sold, change: Option<i64>, sep: Separators) -> Cell {
    Cell {
        text: sell_ways::per_day_text(sold, sep),
        lead: change.map(books::change_text),
        note: None,
        plain: sell_ways::per_day_text(sold, Separators::CommaDot),
        key: SortKey::Int(i128::from(sold.units)),
    }
}

/// A missing cell, drawn as the Markets dash.
fn missing_cell() -> Cell {
    Cell {
        text: fmt::MISSING.to_owned(),
        lead: None,
        note: None,
        plain: String::new(),
        key: SortKey::Missing,
    }
}

/// A money cell: short text, exact copy text and a sort key in ten-thousandths.
fn money_cell(amount: Money, sep: Separators) -> Cell {
    Cell {
        text: fmt::cell(amount, sep),
        lead: None,
        note: None,
        plain: amount.to_plain(),
        key: SortKey::Int(i128::from(amount.ten_thousandths())),
    }
}

/// The run profit per cubic metre of the units carried, rounded like the core route.
fn per_m3(run_profit: Money, units: u64, unit_volume: Volume) -> Option<Money> {
    let numerator = i128::from(run_profit.ten_thousandths()).checked_mul(10_000)?;
    let denominator = i128::from(units).checked_mul(i128::from(unit_volume.ten_thousandths()))?;
    let quotient = numerator.checked_div(denominator)?;
    let remainder = numerator.checked_rem(denominator)?;
    let away = if remainder.checked_abs()?.checked_mul(2)? < denominator.checked_abs()? {
        0
    } else {
        numerator.signum().checked_mul(denominator.signum())?
    };
    let value = quotient.checked_add(away)?;
    i64::try_from(value).ok().map(Money::from_ten_thousandths)
}

/// The Profit/unit receipt of one Explore row, from the row's one sale result.
#[expect(
    clippy::too_many_arguments,
    reason = "one row's receipt: comparison, chosen side, freight charge, source, book, inputs, way, tax and fees"
)]
fn explore_profit(
    comparison: &Comparison,
    side: &sell_ways::Side,
    charge: Option<&UnitCharge>,
    buy_order: bool,
    source_fee: Money,
    book: &Book,
    inputs: &Inputs<'_>,
    chosen: SellMode,
    tax_rate: Rate,
    fees: RouteFees,
) -> Option<ProfitReceipt> {
    let price = side.price?;
    let tax = side.tax?;
    let total = side.profit_unit?;
    let sale_broker = if chosen == SellMode::SellOrder {
        Some(hover::BrokerLine {
            rate: books::broker_percent(fees.sell),
            amount: side.sale_fee?,
        })
    } else {
        None
    };
    let source_broker = buy_order.then_some(hover::BrokerLine {
        rate: books::broker_percent(fees.buy),
        amount: source_fee,
    });
    let source_label = hover::source_label(inputs.source_name, buy_order);
    let freight = match inputs.freight {
        Freight::NotCounted => FreightPart::NotCounted,
        Freight::Myself => FreightPart::SelfCarried,
        Freight::Unknown(reason) => FreightPart::Unknown(reason.clone()),
        Freight::Card { name, card, .. } => {
            let charge = charge?;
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
            FreightPart::Card {
                name: name.clone(),
                volume,
                collateral,
                fixed_note,
            }
        }
    };
    Some(hover::profit_receipt(&ProfitInput {
        price,
        tax_rate,
        tax,
        sale_broker,
        source_label: &source_label,
        source_price: comparison.source_price,
        source_broker,
        freight,
        total,
    }))
}

/// Prices one book under `mode` for `style`, or says why it could not be priced.
#[expect(
    clippy::too_many_arguments,
    reason = "one row's price comes from the book, the page inputs, the fees and the units wanted"
)]
fn price_book(
    book: &Book,
    inputs: &Inputs<'_>,
    style: BuyStyle,
    mode: PriceMode,
    fees: RouteFees,
    fill_days: Option<u32>,
    tax: Rate,
    wanted: Wanted,
) -> PriceAttempt {
    let cheapest;
    let source = match style {
        BuyStyle::SellOrders => {
            cheapest = first_units(&book.sell, wanted.units);
            Source::SellOrders(&cheapest)
        }
        BuyStyle::BuyOrder => {
            let Some(units) = books::fill_units(book.source_sold_a_day, fill_days) else {
                return PriceAttempt::Missing;
            };
            let Some(best_bid) = book.best_bid else {
                return PriceAttempt::Missing;
            };
            Source::BuyOrder {
                best_bid,
                units: units.min(wanted.units),
                fee: fees.buy,
            }
        }
    };
    let hub_price = match mode {
        PriceMode::SellNow => HubPrice::SellNow,
        PriceMode::List => HubPrice::List,
    };
    let row_card = inputs.freight.unit_card();
    let input = ExploreInput {
        type_id: book.type_id,
        source,
        hub_buy_orders: &book.buy,
        hub_best_ask: book.best_ask,
        unit_volume: book.unit_volume,
        cargo: inputs.cargo,
        budget: match (inputs.budget, wanted.max_cost) {
            (Some(budget), Some(max)) => Some(budget.min(max)),
            (budget, max) => budget.or(max),
        },
        hub_price,
        list_fee: fees.sell,
        tax,
        min_margin: Rate::from_ppm(0),
        jumps: inputs.freight.jumps(),
        freight: row_card.as_ref(),
    };
    let single;
    let (sell_orders, buy_fee): (&[Order], Option<BrokerFee>) = match input.source {
        Source::SellOrders(orders) => (orders, None),
        Source::BuyOrder {
            best_bid,
            units,
            fee,
        } => {
            if units == 0 {
                (&[], Some(fee))
            } else {
                let Some(price) = one_step_over(best_bid) else {
                    return PriceAttempt::Failed;
                };
                single = [Order { price, units }];
                (&single, Some(fee))
            }
        }
    };
    let listed;
    let (buy_orders, route_mode): (&[Order], RouteSellMode) = match input.hub_price {
        HubPrice::SellNow => (input.hub_buy_orders, RouteSellMode::BuyOrders),
        HubPrice::List => match input.hub_best_ask.and_then(one_step_under) {
            Some(price) => {
                listed = [Order {
                    price,
                    units: u64::MAX,
                }];
                (&listed, RouteSellMode::SellOrder(input.list_fee))
            }
            None => (&[], RouteSellMode::BuyOrders),
        },
    };
    let route_input = RouteInput {
        type_id: input.type_id,
        sell_orders,
        buy_orders,
        unit_volume: input.unit_volume,
        cargo: input.cargo,
        budget: input.budget,
        mode: route_mode,
        tax: input.tax,
        buy_fee,
        min_margin: input.min_margin,
        jumps: input.jumps,
        freight: input.freight,
    };
    match route_receipt(&route_input) {
        Ok(receipt) => PriceAttempt::Priced(Priced { row: receipt.row }),
        Err(_) => PriceAttempt::Failed,
    }
}

/// A saved hub's buy style as the hover receipt shows it.
fn hover_style(style: BuyStyle) -> buy_style::Style {
    match style {
        BuyStyle::SellOrders => buy_style::Style::SellOrders,
        BuyStyle::BuyOrder => buy_style::Style::BuyOrder,
    }
}

/// Draws one sell-way cell: bold and coloured when in use, muted otherwise; clicking the other
/// profit asks the caller to save it, and hovering either shows the comparison card.
fn draw_sell_cell(
    ui: &mut Ui,
    style: &Style,
    meta: &ItemMeta,
    mode: SellMode,
    sep: Separators,
    hub_id: Option<i64>,
    pending: &mut Vec<PendingAction>,
) {
    let chosen = meta.chosen == mode;
    let profit = meta.comparison.side(mode).profit_unit;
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
    let label = Label::new(RichText::new(text).font(font.font()).color(color)).selectable(false);
    let response = if clickable {
        ui.add(label.sense(Sense::click()))
    } else {
        ui.add(label)
    };
    if clickable && response.clicked() {
        pending.push(PendingAction {
            action: ItemAction::SetSell(mode),
            hub_id,
            type_id: meta.type_id,
        });
    }
    response.on_hover_ui(|ui| {
        hover::show_comparison(ui, style, &meta.name, &meta.comparison, sep);
    });
}

/// Draws a Profit/unit, ISK/m³ or Profit cell and shows its profit receipt on hover.
fn draw_profit_cell(
    ui: &mut Ui,
    style: &Style,
    built: &Built,
    meta: &ItemMeta,
    column: &str,
    now: i64,
) -> bool {
    let Some(column_index) = built.columns.iter().position(|entry| entry.id == column) else {
        return false;
    };
    let Some(row) = built
        .rows
        .iter()
        .find(|row| row.key == u64::from(meta.type_id))
    else {
        return false;
    };
    let Some(cell) = row.cells.get(column_index) else {
        return false;
    };
    let label = RichText::new(cell.text.as_str())
        .font(crate::theme::text::BODY.font())
        .color(style.text);
    let response = ui.add(Label::new(label).selectable(false));
    if let Some(receipt) = &meta.profit_receipt {
        response.on_hover_ui(|ui| {
            let source = hover::source_text(&meta.profit_source, Some(meta.fetched_at), Some(now));
            hover::show_profit(ui, style, &meta.name, receipt, &source);
        });
    }
    true
}

/// Both ends' prices against their 30-day and 7-day medians.
fn price_lines(data: &PageData, meta: &ItemMeta) -> Option<String> {
    books::price_lines(
        data.books.get(meta.book_index)?,
        data.details.get(&meta.type_id)?,
    )
}

/// Draws the Item cell: the picture, name with its hover receipt, tags, stock word, hover button
/// and menu. A clicked action is collected in `pending` to run after the card is drawn.
#[expect(
    clippy::too_many_lines,
    reason = "one cell: its picture, receipt, tags, stock word, hover button and context menu"
)]
fn draw_item_cell(
    ui: &mut Ui,
    style: &Style,
    data: &PageData,
    inputs: &Inputs<'_>,
    meta: &ItemMeta,
    pending: &mut Vec<PendingAction>,
) {
    let hub_id = data.hub.as_ref().map(|hub| hub.id);
    let cell_response = hub_id.map(|_| {
        ui.interact(
            ui.max_rect(),
            ui.id().with(("markets explore item", meta.type_id)),
            Sense::click(),
        )
    });
    crate::table::cell_icon(ui, ui.max_rect().height(), meta.type_id);
    let name_response = ui.add(Label::new(meta.name.as_str()).selectable(false));
    {
        let source = data.hub_label();
        let book = data.books.get(meta.book_index);
        let detail = data.details.get(&meta.type_id);
        if let (Some(book), Some(detail)) = (book, detail) {
            let own_sells: &[OwnOrder] = data
                .dest_orders
                .sells
                .get(&meta.type_id)
                .map_or(&[], Vec::as_slice);
            let item_sales = data.sales.items.get(&meta.type_id);
            let character_sales: &[(&str, Option<Money>)] = &[];
            let (_, to_station) = stations(data);
            let sell_fee =
                books::sell_broker(data.hub.as_ref(), to_station, inputs.fees.sell_settings());
            name_response.on_hover_ui(|ui| {
                let hover = HoverData {
                    title: &meta.name,
                    kind: "Explore",
                    book,
                    detail,
                    own_sells,
                    item_sales,
                    character_sales,
                    region_name: inputs.region_name,
                    tags: &meta.tags,
                    sell_fee,
                    profit_sell_now: meta.profit_sell_now,
                    profit_list: meta.profit_list,
                    sell_list: meta.sell_list,
                    buy_now: meta.buy_now,
                    buy_order: meta.buy_order,
                    buy_style: meta.hover_style,
                    restock: None,
                    source: &source,
                    excl_freight: matches!(
                        inputs.freight,
                        Freight::NotCounted | Freight::Unknown(_)
                    ),
                };
                hover::show(ui, style, &hover);
            });
        }
    }
    for tag in &meta.tags {
        let hover = match tag.word {
            "Spike" | "Dip" => price_lines(data, meta),
            _ => None,
        };
        marks::tag(ui, style, tag.word, tag.tone)
            .on_hover_text(hover.unwrap_or_else(|| tag.hover.clone()));
    }
    if meta.in_stock {
        ui.add(Label::new(RichText::new("In stock").color(style.mute)).selectable(false));
    }
    let hovered = ui.rect_contains_pointer(ui.max_rect());
    if hovered
        && !meta.in_stock
        && let Some(hub_id) = hub_id
        && kit::add_small_button(ui, style, "+ Stock list", ButtonKind::Plain).clicked()
    {
        pending.push(PendingAction {
            action: ItemAction::AddStock,
            hub_id: Some(hub_id),
            type_id: meta.type_id,
        });
    }
    if let Some(response) = cell_response {
        response.context_menu(|ui| {
            let mut action = None;
            let stock_label = if meta.in_stock {
                "Remove from stock list"
            } else {
                "+ Stock list"
            };
            if kit::add_small_button(ui, style, stock_label, ButtonKind::Plain).clicked() {
                action = Some(if meta.in_stock {
                    ItemAction::RemoveStock
                } else {
                    ItemAction::AddStock
                });
                ui.close();
            }
            let hide_label = if meta.hidden { "Show again" } else { "Hide" };
            if kit::add_small_button(ui, style, hide_label, ButtonKind::Plain).clicked() {
                action = Some(if meta.hidden {
                    ItemAction::Show
                } else {
                    ItemAction::Hide
                });
                ui.close();
            }
            let (style_label, next_style) = if meta.style == BuyStyle::BuyOrder {
                ("Buy from sell orders", BuyStyle::SellOrders)
            } else {
                ("Buy with a buy order", BuyStyle::BuyOrder)
            };
            if kit::add_small_button(ui, style, style_label, ButtonKind::Plain).clicked() {
                action = Some(ItemAction::SetStyle(next_style));
                ui.close();
            }
            if let Some(action) = action {
                pending.push(PendingAction {
                    action,
                    hub_id,
                    type_id: meta.type_id,
                });
            }
        });
    }
}

/// One item action from the hover button or the Item cell's menu, waiting for the card to finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingAction {
    action: ItemAction,
    hub_id: Option<i64>,
    type_id: TypeId,
}

/// One item action from the hover button or the Item cell's menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemAction {
    AddStock,
    RemoveStock,
    Hide,
    Show,
    SetStyle(BuyStyle),
    SetSell(SellMode),
}

/// Saves one item action and marks the page snapshot stale; a failed save is one error notice.
fn apply_action(
    action: ItemAction,
    hub_id: Option<i64>,
    type_id: TypeId,
    cx: &mut Shared,
    data: &mut PageData,
) {
    if let ItemAction::SetSell(mode) = action {
        if let Some(hub_id) = hub_id {
            match cx.store.set_item_sell(hub_id, type_id, mode) {
                Ok(()) => {
                    data.note_sell_choice(type_id, mode);
                    data.invalidate();
                }
                Err(error) => cx
                    .notices
                    .push(Notice::error(format!("Could not update the item: {error}"))),
            }
        } else {
            data.note_sell_choice(type_id, mode);
        }
        return;
    }
    let hub_id = hub_id.unwrap_or_default();
    let result = match action {
        ItemAction::AddStock => cx.store.set_stock_item(hub_id, type_id),
        ItemAction::RemoveStock => cx.store.remove_stock_item(hub_id, type_id),
        ItemAction::Hide => cx.store.set_hidden(hub_id, type_id, true),
        ItemAction::Show => cx.store.set_hidden(hub_id, type_id, false),
        ItemAction::SetStyle(style) => cx.store.set_item_style(hub_id, type_id, Some(style)),
        ItemAction::SetSell(_) => Ok(()),
    };
    match result {
        Ok(()) => data.invalidate(),
        Err(error) => cx
            .notices
            .push(Notice::error(format!("Could not update the item: {error}"))),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::sync::{Arc, Mutex};

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_core::explore;
    use mop_core::fees::BrokerFee;
    use mop_core::freight::{CargoLine, RateCard};
    use mop_core::money::{Money, Rate};
    use mop_core::trade_route::Order;
    use mop_core::volume::Volume;
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::hub_sales::ItemSales;
    use mop_store::hubs::{BuyStyle, Hub, PriceMode};
    use mop_store::{Density, FeeSettings, Store};
    use tempfile::TempDir;

    use super::books::BookDetail;
    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::kit::fmt::Separators;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::theme::{Style, height};
    use crate::worker::Worker;

    const NOW: i64 = 1_800_000_000;
    const ALL: &[u64] = &[9001];
    const TO_REGION: u32 = 10_000_043;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn book(type_id: TypeId) -> Book {
        Book {
            type_id,
            fetched_at: 0,
            unit_volume: Volume::from_ten_thousandths(100),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: vec![Order {
                price: isk("4.00"),
                units: 10_000,
            }],
            buy: vec![
                Order {
                    price: isk("6.00"),
                    units: 6_000,
                },
                Order {
                    price: isk("5.50"),
                    units: 4_000,
                },
            ],
            best_ask: Some(isk("6.50")),
        }
    }

    /// The same book at prices where the broker fee is above its 100 ISK minimum, so the hub bid
    /// does not tag every row.
    fn rich_book(type_id: TypeId) -> Book {
        Book {
            sell: vec![Order {
                price: isk("4,000.00"),
                units: 10_000,
            }],
            buy: vec![
                Order {
                    price: isk("6,000.00"),
                    units: 6_000,
                },
                Order {
                    price: isk("5,500.00"),
                    units: 4_000,
                },
            ],
            best_ask: Some(isk("6,500.00")),
            ..book(type_id)
        }
    }

    fn detail(sold_week: Option<u64>) -> BookDetail {
        BookDetail {
            source_middle: None,
            source_sold_a_week: None,
            sold_a_week: sold_week,
            sell: Vec::new(),
            ..BookDetail::default()
        }
    }

    fn base_config() -> Config {
        Config {
            filter: Filter::All,
            top_n: DEFAULT_TOP_N,
            min_sold_per_day: UNSAVED_MIN_SOLD,
            buy_style: BuyStyle::SellOrders,
        }
    }

    fn explore_fees() -> FeeSettings {
        FeeSettings {
            broker_override: Some(Rate::from_ppm(30_000)),
            ..FeeSettings::default()
        }
    }

    #[test]
    fn one_book_shows_the_same_quantity_and_each_modes_profit() {
        let mut data = PageData::default();
        data.books = vec![book(34)];
        data.details = BTreeMap::from([(34, detail(Some(100_000)))]);
        let names: BTreeMap<TypeId, String> = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let freight = Freight::NotCounted;
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Heimatar",
            fees: &fees,
            cargo: Volume::from_ten_thousandths(1_000_000),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };

        let sell_now = build(&data, &inputs, base_config(), Separators::CommaDot);
        assert_eq!(
            sell_now.columns.get(2).map(|column| column.label.as_str()),
            Some("Sell now")
        );
        assert_eq!(
            sell_now.columns.get(3).map(|column| column.label.as_str()),
            Some("List")
        );
        assert_eq!(sell_now.rows.len(), 1);
        let row = sell_now.rows.first().expect("one row");
        assert_eq!(
            row.cells.get(6).map(|cell| cell.text.as_str()),
            Some("10,000")
        );
        let core_sell_now = explore::price(&ExploreInput {
            type_id: 34,
            source: Source::SellOrders(&data.books[0].sell),
            hub_buy_orders: &data.books[0].buy,
            hub_best_ask: data.books[0].best_ask,
            unit_volume: data.books[0].unit_volume,
            cargo: inputs.cargo,
            budget: inputs.budget,
            hub_price: HubPrice::SellNow,
            list_fee: BrokerFee::Npc(books::broker_rate(fees.sell_settings())),
            tax: books::sales_rate(fees.sell_settings()),
            min_margin: Rate::from_ppm(0),
            jumps: inputs.freight.jumps(),
            freight: None,
        })
        .expect("the core price");
        assert_eq!(
            sell_now.shown.first().map(|shown| shown.profit),
            Some(core_sell_now.run_profit)
        );
        assert_eq!(core_sell_now.run_profit, isk("13,650.00"));

        data.any_sell_mode = SellMode::SellOrder;
        let list = build(
            &data,
            &inputs,
            Config { ..base_config() },
            Separators::CommaDot,
        );
        let row = list.rows.first().expect("one row");
        assert_eq!(
            row.cells.get(6).map(|cell| cell.text.as_str()),
            Some("10,000")
        );
        let core_list = explore::price(&ExploreInput {
            type_id: 34,
            source: Source::SellOrders(&data.books[0].sell),
            hub_buy_orders: &data.books[0].buy,
            hub_best_ask: data.books[0].best_ask,
            unit_volume: data.books[0].unit_volume,
            cargo: inputs.cargo,
            budget: inputs.budget,
            hub_price: HubPrice::List,
            list_fee: BrokerFee::Npc(books::broker_rate(fees.sell_settings())),
            tax: books::sales_rate(fees.sell_settings()),
            min_margin: Rate::from_ppm(0),
            jumps: inputs.freight.jumps(),
            freight: None,
        })
        .expect("the core price");
        assert_eq!(
            list.shown.first().map(|shown| shown.profit),
            Some(core_list.run_profit)
        );
        assert_eq!(core_list.run_profit, isk("18,085.50"));
    }

    /// What Restock asks for of one item that sells 431 a week in the region.
    fn restock_amount(
        hub: &Hub,
        book: &Book,
        listed: u64,
        yours: Option<u64>,
        cargo: Volume,
    ) -> u64 {
        let item = restock::RestockItem {
            type_id: book.type_id,
            listed,
            sell_orders: Some(book.sell.clone()),
            region_sold: Some(Sold::week(431)),
            your_sold_a_week: yours,
            unit_cost: isk("4.00"),
            unit_profit: Money::ZERO,
            unit_volume: book.unit_volume,
            margin_units: None,
        };
        let settings = restock::RestockSettings {
            rate: match hub.rate_mode {
                RateMode::Region => restock::SalesRate::Region,
                RateMode::Yours => restock::SalesRate::Yours,
            },
            stock_days: u64::from(hub.stock_days),
            max_per_item: hub.max_per_item,
            budget: None,
            cargo: Some(cargo),
        };
        let asked = restock::restock(&[item], &settings).expect("the restock");
        asked.rows[0].to_buy
    }

    /// One item that sells 431 a week in the region, with the player's own listing and sales.
    fn amount_data(hub: Option<Hub>, listed: u64, yours: Option<u64>, stocked: bool) -> PageData {
        let mut data = PageData::default();
        data.books = vec![book(34)];
        data.details = BTreeMap::from([(34, detail(Some(431)))]);
        data.any_sell_mode = SellMode::SellOrder;
        data.hub = hub;
        if listed > 0 {
            let own = OwnOrder {
                order_id: 11,
                character_id: 9001,
                price: isk("6.00"),
                volume_remain: listed,
            };
            data.dest_orders.sells = BTreeMap::from([(34, vec![own])]);
        }
        if stocked {
            data.stock = BTreeSet::from([34]);
        }
        if let Some(units) = yours {
            data.sales.sales = Some(Money::ZERO);
            let sold = ItemSales {
                units,
                region_units: None,
            };
            data.sales.items.insert(34, sold);
        }
        data
    }

    #[test]
    fn explore_asks_for_the_amount_restock_asks_for() {
        let hub = |stock_days, max: &str, rate_mode| Hub {
            stock_days,
            max_per_item: isk(max),
            rate_mode,
            ..Hub::default()
        };
        // (hub, listed, the player's sales, on the stock list, units)
        let cases = [
            (None, 0, None, false, 431),
            (
                Some(hub(7, "200000000.00", RateMode::Region)),
                0,
                None,
                true,
                431,
            ),
            (
                Some(hub(7, "200000000.00", RateMode::Region)),
                31,
                None,
                true,
                400,
            ),
            (
                Some(hub(14, "200000000.00", RateMode::Region)),
                0,
                None,
                true,
                862,
            ),
            (Some(hub(7, "400.00", RateMode::Region)), 0, None, true, 100),
            (
                Some(hub(7, "200000000.00", RateMode::Yours)),
                0,
                Some(20),
                true,
                20,
            ),
            (
                Some(hub(7, "200000000.00", RateMode::Yours)),
                0,
                Some(0),
                false,
                431,
            ),
        ];
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let freight = Freight::NotCounted;
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Jita",
            fees: &fees,
            cargo: Volume::from_ten_thousandths(1_000_000),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        for (hub, listed, yours, stocked, units) in cases {
            let data = amount_data(hub.clone(), listed, yours, stocked);
            let config = Config {
                min_sold_per_day: 0,
                ..base_config()
            };
            let built = build(&data, &inputs, config, Separators::CommaDot);
            let text = built.rows.first().and_then(|row| row.cells.get(6));
            assert_eq!(
                text.map(|cell| cell.text.clone()),
                Some(units.to_string()),
                "{hub:?}, {listed} listed, {yours:?} sold by the player"
            );
            if let Some(hub) = hub.filter(|_| stocked) {
                let asked = restock_amount(&hub, &data.books[0], listed, yours, inputs.cargo);
                assert_eq!(asked, units, "Restock's own answer");
            }
        }
    }

    #[test]
    fn the_cheapest_orders_are_taken_first_and_the_last_in_part() {
        let order = |price: &str, units| Order {
            price: isk(price),
            units,
        };
        let orders = [order("5.00", 10), order("4.00", 30), order("6.00", 10)];
        assert_eq!(
            first_units(&orders, 35),
            [order("4.00", 30), order("5.00", 5)]
        );
        assert_eq!(first_units(&orders, 30), [order("4.00", 30)]);
        assert_eq!(first_units(&orders, 0), []);
    }

    #[test]
    fn counts_filters_and_the_top_cap_follow_the_six_books() {
        let mut data = PageData::default();
        let mut books = Vec::new();
        let mut details = BTreeMap::new();
        for id in 34..=39 {
            let sold_week = if id == 39 { Some(28) } else { Some(70) };
            let mut entry = rich_book(id);
            if id == 35 || id == 36 {
                entry.best_bid = Some(isk("4,600.00"));
                entry.source_sold_a_day = Some(10_000);
                data.item_styles.insert(id, BuyStyle::BuyOrder);
            }
            books.push(entry);
            let mut extra = detail(sold_week);
            if id == 38 {
                extra.source_middle = Some(isk("3,000.00"));
            }
            details.insert(id, extra);
        }
        data.books = books;
        data.details = details;
        let names: BTreeMap<TypeId, String> =
            (34..=39).map(|id| (id, format!("Item {id}"))).collect();
        let fees = FeeProfile::from_settings(explore_fees());
        let freight = Freight::NotCounted;
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Heimatar",
            fees: &fees,
            cargo: Volume::from_ten_thousandths(1_000_000),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };

        let all = build(&data, &inputs, base_config(), Separators::CommaDot);
        assert_eq!(
            [
                all.counts.all,
                all.counts.buy_now,
                all.counts.buy_orders,
                all.counts.flagged,
            ],
            [5, 3, 2, 1]
        );
        let only_orders = build(
            &data,
            &inputs,
            Config {
                filter: Filter::BuyOrders,
                ..base_config()
            },
            Separators::CommaDot,
        );
        assert_eq!(
            only_orders
                .items
                .iter()
                .map(|meta| meta.type_id)
                .collect::<Vec<_>>(),
            vec![35, 36]
        );
        assert!(only_orders.buy_orders);
        let top_two = build(
            &data,
            &inputs,
            Config {
                top_n: 2,
                ..base_config()
            },
            Separators::CommaDot,
        );
        assert_eq!(top_two.rows.len(), 2);
    }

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
            worker: Worker::spawn(Context::default(), Box::new(NoFetch)),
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

    struct State {
        shared: Shared,
        data: PageData,
        names: BTreeMap<TypeId, String>,
        fees: FeeProfile,
        cargo: Volume,
        source_name: String,
        character_id: Option<u64>,
        left_out: usize,
        freight: Freight,
        drawn: Option<Drawn>,
        card_rect: egui::Rect,
    }

    fn harness(state: State) -> Harness<'static, State> {
        harness_sized(state, vec2(1200.0, 500.0))
    }

    fn harness_sized(state: State, size: egui::Vec2) -> Harness<'static, State> {
        let style = state.shared.style;
        let mut first = true;
        let mut harness = Harness::builder().with_size(size).build_ui_state(
            move |ui, state: &mut State| {
                style.apply(ui.ctx());
                if first {
                    first = false;
                    return;
                }
                let State {
                    shared,
                    data,
                    names,
                    fees,
                    cargo,
                    source_name,
                    character_id,
                    left_out,
                    freight,
                    drawn,
                    card_rect,
                } = state;
                let inputs = Inputs {
                    names,
                    hub_name: "Amamake",
                    region_name: "Heimatar",
                    source_name,
                    fees,
                    cargo: *cargo,
                    budget: None,
                    freight,
                    character_id: *character_id,
                    left_out: *left_out,
                };
                let mut tabs = |ui: &mut Ui| {
                    kit::tabs::view_tabs(ui, &style, &["Restock", "Explore"], 1);
                };
                *drawn = Some(show(ui, shared, data, &inputs, &mut tabs));
                *card_rect = ui.min_rect();
            },
            state,
        );
        harness.run_steps(2);
        harness
    }

    fn saved_state(dir: &TempDir) -> State {
        let mut shared = shared(dir);
        let hub = shared.store.add_hub("Amamake").expect("add hub");
        shared.store.set_stock_item(hub, 34).expect("stock item 34");
        let mut data = PageData::default();
        data.select_saved(hub);
        let mut notices = Vec::new();
        data.ensure(&mut shared.store, ALL, TO_REGION, NOW, &mut notices);
        data.accept_books(vec![book(34)], BTreeMap::from([(34, detail(Some(70)))]));
        data.ensure(&mut shared.store, ALL, TO_REGION, NOW, &mut notices);
        State {
            shared,
            data,
            names: BTreeMap::from([(34, "Tritanium".to_owned())]),
            fees: FeeProfile::from_settings(explore_fees()),
            cargo: Volume::from_ten_thousandths(1_000_000),
            source_name: "Heimatar".to_owned(),
            character_id: None,
            left_out: 0,
            freight: Freight::NotCounted,
            drawn: None,
            card_rect: egui::Rect::NOTHING,
        }
    }

    fn build_count(harness: &Harness<'_, State>) -> u64 {
        harness
            .ctx
            .data(|data| data.get_temp::<Cached>(cache_id()))
            .map_or(0, |cached| cached.builds)
    }

    #[test]
    fn hiding_removes_the_item_from_the_stock_list() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = saved_state(&dir);
        let hub = state.shared.store.hubs().expect("hubs")[0].id;
        let mut harness = harness(state);
        harness.get_by_label("Tritanium").click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Hide").click();
        harness.run_steps(2);
        let store = &mut harness.state_mut().shared.store;
        assert_eq!(store.hub_hidden(hub).expect("hidden"), vec![34]);
        assert!(store.hub_stock(hub).expect("stock").is_empty());
    }

    #[test]
    fn a_top_click_saves_on_a_hub_and_is_only_kept_for_an_unsaved_pair() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = saved_state(&dir);
        let hub = state.shared.store.hubs().expect("hubs")[0].id;
        let mut saved = harness(state);
        saved.get_by_label("Top 50").click();
        saved.run_steps(2);
        assert_eq!(
            saved
                .state_mut()
                .shared
                .store
                .hub(hub)
                .expect("the hub")
                .top_n,
            100
        );
        assert!(saved.query_by_label("Top 100").is_some());

        let mut unsaved_shared = shared(&dir);
        let other = unsaved_shared.store.add_hub("Other").expect("add hub");
        let data = PageData::default();
        let state = State {
            shared: unsaved_shared,
            data,
            names: BTreeMap::new(),
            fees: FeeProfile::from_settings(explore_fees()),
            cargo: Volume::from_ten_thousandths(1_000_000),
            source_name: "Heimatar".to_owned(),
            character_id: None,
            left_out: 0,
            freight: Freight::NotCounted,
            drawn: None,
            card_rect: egui::Rect::NOTHING,
        };
        let mut unsaved = harness(state);
        unsaved.get_by_label("Top 50").click();
        unsaved.run_steps(2);
        assert_eq!(
            unsaved
                .state_mut()
                .shared
                .store
                .hub(other)
                .expect("the hub")
                .top_n,
            50
        );
        assert!(unsaved.query_by_label("Top 100").is_some());
    }

    #[test]
    fn show_finds_the_name_stock_word_and_hub_header() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut shared = shared(&dir);
        let hub_id = shared.store.add_hub("Amamake").expect("add hub");
        let mut data = PageData::default();
        data.hub = Some(Hub {
            id: hub_id,
            name: "Amamake".to_owned(),
            ..Hub::default()
        });
        data.stock.insert(34);
        data.books = vec![book(34)];
        data.details.insert(34, detail(Some(70)));
        let state = State {
            shared,
            data,
            names: BTreeMap::from([(34, "Tritanium".to_owned())]),
            fees: FeeProfile::from_settings(explore_fees()),
            cargo: Volume::from_ten_thousandths(1_000_000),
            source_name: "Heimatar".to_owned(),
            character_id: None,
            left_out: 0,
            freight: Freight::NotCounted,
            drawn: None,
            card_rect: egui::Rect::NOTHING,
        };
        let harness = harness(state);
        assert!(harness.query_by_label("Tritanium").is_some());
        assert!(harness.query_by_label("In stock").is_some());
        assert!(harness.query_by_label("Sell now").is_some());
        assert!(harness.query_by_label("List").is_some());
    }

    #[test]
    fn an_override_on_an_item_not_in_stock_is_loaded_and_counted_as_a_buy_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut shared = shared(&dir);
        let hub = shared.store.add_hub("Amamake").expect("add hub");
        shared.store.set_stock_item(hub, 34).expect("stock item 34");
        shared
            .store
            .set_item_style(hub, 35, Some(BuyStyle::BuyOrder))
            .expect("override item 35");
        let mut data = PageData::default();
        data.select_saved(hub);
        let mut notices = Vec::new();
        data.ensure(&mut shared.store, ALL, TO_REGION, NOW, &mut notices);
        assert_eq!(data.item_styles.get(&35), Some(&BuyStyle::BuyOrder));
        assert!(!data.stock.contains(&35));

        let mut buy_order_book = rich_book(35);
        buy_order_book.best_bid = Some(isk("4,600.00"));
        buy_order_book.source_sold_a_day = Some(10_000);
        data.accept_books(
            vec![book(34), buy_order_book],
            BTreeMap::from([(34, detail(Some(100_000))), (35, detail(Some(100_000)))]),
        );
        let names: BTreeMap<TypeId, String> =
            BTreeMap::from([(34, "Tritanium".to_owned()), (35, "Pyerite".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let freight = Freight::NotCounted;
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Heimatar",
            fees: &fees,
            cargo: Volume::from_ten_thousandths(1_000_000),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        let built = build(
            &data,
            &inputs,
            Config {
                filter: Filter::BuyOrders,
                ..base_config()
            },
            Separators::CommaDot,
        );
        assert_eq!(built.counts.buy_orders, 1);
        assert_eq!(
            built
                .items
                .iter()
                .map(|meta| meta.type_id)
                .collect::<Vec<_>>(),
            vec![35]
        );
        let route_fees = RouteFees {
            buy: books::buy_broker(data.hub.as_ref(), stations(&data).0, fees.buy_settings()),
            sell: books::sell_broker(data.hub.as_ref(), stations(&data).1, fees.sell_settings()),
        };
        let PriceAttempt::Priced(receipt) = price_book(
            &data.books[1],
            &inputs,
            BuyStyle::BuyOrder,
            PriceMode::SellNow,
            route_fees,
            data.hub.as_ref().and_then(|hub| hub.fill_days),
            books::sales_rate(fees.sell_settings()),
            wanted_units(
                &data,
                data.books[1].type_id,
                data.details[&data.books[1].type_id].sold(books::Period::Week),
            )
            .expect("the amount"),
        ) else {
            panic!("the buy-order row prices");
        };
        let row = receipt.row;
        assert_eq!(row.buy_fees, isk("1,380,300.00"));
        assert_eq!(row.buy_spend, isk("47,390,300.00"));
        assert_eq!(
            built.shown.first().map(|shown| shown.cost),
            Some(row.buy_spend)
        );
    }

    #[test]
    fn footer_rows_follow_the_table_order_after_a_header_click() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shared = shared(&dir);
        let mut data = PageData::default();
        data.books = vec![rich_book(34), rich_book(35)];
        data.details = BTreeMap::from([(34, detail(Some(70))), (35, detail(Some(70)))]);
        let state = State {
            shared,
            data,
            names: BTreeMap::from([(34, "Zeta".to_owned()), (35, "Alpha".to_owned())]),
            fees: FeeProfile::from_settings(explore_fees()),
            cargo: Volume::from_ten_thousandths(1_000_000),
            source_name: "Heimatar".to_owned(),
            character_id: None,
            left_out: 0,
            freight: Freight::NotCounted,
            drawn: None,
            card_rect: egui::Rect::NOTHING,
        };
        let mut harness = harness(state);
        let shown_names = |harness: &Harness<'_, State>| {
            harness
                .state()
                .drawn
                .as_ref()
                .expect("shown rows")
                .shown
                .iter()
                .map(|shown| shown.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown_names(&harness), vec!["Zeta", "Alpha"]);
        harness.get_by_label("Item").click();
        harness.run_steps(2);
        assert_eq!(shown_names(&harness), vec!["Alpha", "Zeta"]);
        harness.get_by_label("Item").click();
        harness.run_steps(2);
        assert_eq!(shown_names(&harness), vec!["Zeta", "Alpha"]);
    }

    #[test]
    fn the_built_table_is_kept_until_its_key_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut harness = harness(saved_state(&dir));
        assert_eq!(build_count(&harness), 1);
        harness.run_steps(1);
        assert_eq!(build_count(&harness), 1);

        harness.get_by_label("Buy now 1").click();
        harness.run_steps(2);
        assert_eq!(build_count(&harness), 2);

        harness.state_mut().cargo = Volume::from_ten_thousandths(2_000_000);
        harness.run_steps(1);
        assert_eq!(build_count(&harness), 3);

        harness
            .state_mut()
            .data
            .accept_books(vec![book(34)], BTreeMap::from([(34, detail(Some(70)))]));
        harness.run_steps(1);
        assert_eq!(build_count(&harness), 4);

        harness.state_mut().freight = Freight::Myself;
        harness.run_steps(1);
        assert_eq!(build_count(&harness), 5);
        harness.run_steps(1);
        assert_eq!(build_count(&harness), 5);
    }

    fn header_rects(harness: &Harness<'_, State>, labels: &[&str]) -> Vec<egui::Rect> {
        labels
            .iter()
            .map(|label| harness.get_by_label(label).rect())
            .collect()
    }

    #[test]
    fn explore_header_controls_fit_on_one_row_at_card_width_1076() {
        let dir = tempfile::tempdir().expect("tempdir");
        let harness = harness_sized(saved_state(&dir), vec2(1092.0, 500.0));
        let labels = [
            "Restock",
            "Explore",
            "Top 50",
            "Min 5 sold/day",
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
    fn explore_footer_reaches_card_bottom_and_keeps_rows_above_it_at_two_heights() {
        let ids: Vec<TypeId> = (100..106).collect();
        for height in [320.0_f32, 520.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let shared = shared(&dir);
            let mut data = PageData::default();
            data.books = ids.iter().map(|&id| book(id)).collect();
            data.details = ids.iter().map(|&id| (id, detail(Some(70)))).collect();
            let names = ids.iter().map(|&id| (id, format!("Row {id}"))).collect();
            let state = State {
                shared,
                data,
                names,
                fees: FeeProfile::from_settings(explore_fees()),
                cargo: Volume::from_ten_thousandths(1_000_000),
                source_name: "Heimatar".to_owned(),
                character_id: None,
                left_out: 0,
                freight: Freight::NotCounted,
                drawn: None,
                card_rect: egui::Rect::NOTHING,
            };
            let harness = harness_sized(state, vec2(1092.0, height));
            let card = harness.state().card_rect;
            let items_label = harness.get_by_label("Items").rect();
            let footer_bottom = items_label.center().y + height::CARD_FOOTER / 2.0;
            let footer_top = items_label.center().y - height::CARD_FOOTER / 2.0;
            let card_inner_bottom = card.bottom() - 1.0;
            assert!(
                (footer_bottom - card_inner_bottom).abs() <= 0.01,
                "at height {height}: footer bottom {footer_bottom} card inner bottom {card_inner_bottom}"
            );
            let mut last_row_bottom = f32::MIN;
            for node in harness.query_all_by_label_contains("Row ") {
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
    fn explore_footer_has_profit_and_buy_orders_opens_next_in_game() {
        let dir = tempfile::tempdir().expect("tempdir");
        let profit_harness = harness(saved_state(&dir));
        assert_eq!(profit_harness.query_all_by_label("Profit").count(), 2);
        assert!(profit_harness.query_by_label("Items").is_some());
        assert!(profit_harness.query_by_label("Volume").is_some());
        assert!(profit_harness.query_by_label("Cost").is_some());

        let dir = tempfile::tempdir().expect("tempdir");
        let shared = shared(&dir);
        let mut buy_order_book = rich_book(34);
        buy_order_book.best_bid = Some(isk("4,600.00"));
        buy_order_book.source_sold_a_day = Some(10_000);
        let mut data = PageData::default();
        data.hub = Some(Hub {
            id: 1,
            name: "Amamake".to_owned(),
            buy_style: BuyStyle::BuyOrder,
            ..Hub::default()
        });
        data.books = vec![buy_order_book];
        data.details = BTreeMap::from([(34, detail(Some(70)))]);
        let state = State {
            shared,
            data,
            names: BTreeMap::from([(34, "Tritanium".to_owned())]),
            fees: FeeProfile::from_settings(explore_fees()),
            cargo: Volume::from_ten_thousandths(1_000_000),
            source_name: "Heimatar".to_owned(),
            character_id: Some(9001),
            left_out: 0,
            freight: Freight::NotCounted,
            drawn: None,
            card_rect: egui::Rect::NOTHING,
        };
        let mut harness = harness(state);
        harness.get_by_label("Buy orders 1").click();
        harness.run_steps(2);
        assert!(harness.query_by_label("Open next in game").is_some());
    }

    #[test]
    fn explore_columns_use_the_source_name_and_drop_empty_region_brackets() {
        let with_region = columns("Heimatar", "Heimatar");
        assert_eq!(with_region[1].label, "Heimatar sell");
        assert_eq!(with_region[4].label, "Sold/day (Heimatar)");
        let no_region = columns("", "Source");
        assert_eq!(no_region[1].label, "Source sell");
        assert_eq!(no_region[4].label, "Sold/day");
    }

    #[test]
    fn explore_left_out_adds_to_the_items_that_could_not_be_priced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = saved_state(&dir);
        state.left_out = 2;
        let harness = harness(state);
        assert!(
            harness
                .get_by_label("2 items could not be priced")
                .rect()
                .width()
                > 0.0
        );
    }

    #[test]
    fn explore_rows_pay_only_the_part_of_freight_that_grows_with_units() {
        // Hobgoblin II: 5 m³, bought at 762,300 ISK and sold into a 1,000,000 ISK buy order.
        // 10 units fit in 50 m³. Sales tax 7.5%: gross 10,000,000, tax 750,000; materials
        // 7,623,000; profit before freight 1,627,000.
        // Card: 300 ISK/m³, 1% collateral, 50,000 ISK/jump, 100,000 ISK/contract, minimum
        // 5,000,000. A row pays only 300 * 50 + 1% of 7,623,000 = 15,000 + 76,230 = 91,230:
        // profit 1,535,770, Profit/unit 153,577 and ISK/m³ 30,715.4.
        let mut data = PageData::default();
        let mut hobgoblin = book(587);
        hobgoblin.unit_volume = Volume::parse_decimal("5").expect("a volume");
        hobgoblin.sell = vec![Order {
            price: isk("762,300.00"),
            units: 100,
        }];
        hobgoblin.buy = vec![Order {
            price: isk("1,000,000.00"),
            units: 100,
        }];
        data.books = vec![hobgoblin];
        data.details = BTreeMap::from([(587, detail(Some(70)))]);
        let names = BTreeMap::from([(587, "Hobgoblin II".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let card = RateCard {
            per_m3: Some(isk("300.00")),
            per_jump: Some(isk("50,000.00")),
            per_contract: Some(isk("100,000.00")),
            collateral: Some(Rate::parse_percent("1").expect("a rate")),
            minimum: Some(isk("5,000,000.00")),
            ..RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 1,
        };
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Heimatar",
            fees: &fees,
            cargo: Volume::parse_decimal("50").expect("a volume"),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        let built = build(&data, &inputs, base_config(), Separators::CommaDot);
        assert_eq!(built.failed, 0);
        assert_eq!(built.rows.len(), 1);
        let row = built.shown.first().expect("one row");
        assert_eq!(row.profit, isk("1,535,770.00"));
        assert_eq!(row.profit_before_freight, Some(isk("1,627,000.00")));
        assert_eq!(row.unit_value, isk("762,300.00"));
        assert_eq!(
            row.unit_volume,
            Volume::parse_decimal("5").expect("a volume")
        );
        let cells = &built.rows[0].cells;
        assert_eq!(cells[2].text, "153,577");
        assert_eq!(cells[5].text, "30,715");
        assert_eq!(cells[7].text, "1.5M");

        // Footer: the shared quote has one contract and one jump: 15,000 + 76,230 + 50,000 +
        // 100,000 = 241,230, below the 5,000,000 minimum, so freight is 5M.
        // Footer profit: 1,627,000 - 5,000,000 = -3,373,000, shown as -3.4M.
        let totals = footer::totals(&built.shown, Separators::CommaDot, &freight);
        assert_eq!(totals.freight, "5M");
        assert_eq!(totals.profit, "-3.4M");
        assert_eq!(totals.profit_tone, kit::frame::ValueTone::Bad);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one test builds, prices and checks a full two-order run and its receipt"
    )]
    fn a_run_over_two_source_orders_charges_collateral_on_the_average_paid() {
        use mop_core::freight::shared_quote;

        let mut data = PageData::default();
        let mut hobgoblin = book(587);
        hobgoblin.unit_volume = Volume::parse_decimal("5").expect("a volume");
        hobgoblin.sell = vec![
            Order {
                price: isk("762,300.00"),
                units: 10,
            },
            Order {
                price: isk("800,000.00"),
                units: 10,
            },
        ];
        hobgoblin.buy = vec![Order {
            price: isk("1,000,000.00"),
            units: 100,
        }];
        data.books = vec![hobgoblin];
        data.details = BTreeMap::from([(587, detail(Some(70)))]);
        let names = BTreeMap::from([(587, "Hobgoblin II".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let card = RateCard {
            per_m3: Some(isk("300.00")),
            collateral: Some(Rate::parse_percent("1").expect("a rate")),
            per_contract: Some(isk("50,000.00")),
            ..RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card: card.clone(),
            jumps: 0,
        };
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Jita",
            fees: &fees,
            cargo: Volume::parse_decimal("100").expect("a volume"),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        let built = build(&data, &inputs, base_config(), Separators::CommaDot);
        assert_eq!(built.failed, 0);
        assert_eq!(built.rows.len(), 1);
        let row = built.shown.first().expect("one row");
        // 20 units: paid 15,623,000 at an average 781,150. Sales 20,000,000; tax 7.5% =
        // 1,500,000; profit before freight 2,877,000. Freight on avg_buy: 300 * 100 m³ =
        // 30,000 and 1% of 15,623,000 = 156,230, total 186,230; profit 2,690,770.
        // Profit/unit on that average: 1,000,000 - 75,000 - 781,150 - 9,311.50 = 134,538.50.
        // ISK/m³: 2,690,770 over 100 m³ = 26,907.70, shown as whole ISK 26,908.
        assert_eq!(row.volume, Volume::parse_decimal("100").expect("a volume"));
        assert_eq!(row.unit_value, isk("781,150.00"));
        assert_eq!(row.profit, isk("2,690,770.00"));
        assert_eq!(row.profit_before_freight, Some(isk("2,877,000.00")));
        let cells = &built.rows[0].cells;
        assert_eq!(cells[2].text, "134,539");
        assert_eq!(cells[5].text, "26,908");
        // The footer's shared quote adds the 50,000 contract charge once on top of the row's
        // unit freight, so the row's profit minus that fixed part equals the footer's profit.
        let shared = shared_quote(
            &card,
            0,
            &[CargoLine {
                type_id: 587,
                units: 20,
                unit_volume: row.unit_volume,
                unit_value: row.unit_value,
            }],
        )
        .expect("a quote");
        let fixed = shared
            .quote
            .total
            .checked_sub(isk("186,230.00"))
            .expect("the fixed part");
        assert_eq!(fixed, isk("50,000.00"));
        let footer_profit = row
            .profit_before_freight
            .and_then(|before| before.checked_sub(shared.quote.total))
            .expect("a footer profit");
        assert_eq!(footer_profit, isk("2,640,770.00"));
        assert_eq!(
            row.profit.checked_sub(fixed).expect("row minus fixed"),
            footer_profit
        );
        let receipt = built.items[0]
            .profit_receipt
            .as_ref()
            .expect("a profit receipt");
        let lines: Vec<(&str, &str, bool)> = receipt
            .lines
            .iter()
            .filter(|line| !line.value.is_empty())
            .map(|line| (line.label.as_str(), line.value.as_str(), line.indent))
            .collect();
        assert_eq!(
            lines,
            vec![
                ("Price", "1,000,000.00", false),
                ("Sales tax 7.5%", "−75,000.00", false),
                ("Jita sell", "−781,150.00", false),
                ("Freight, Own rates", "−9,311.50", false),
                ("5 m³ at 300.00", "−1,500.00", true),
                ("Collateral 1%", "−7,811.50", true),
            ]
        );
        assert!(
            receipt
                .lines
                .iter()
                .any(|line| line.label == "Jumps, contract and minimum: in the footer")
        );
        assert_eq!(receipt.total_label, "Profit/unit");
        assert_eq!(receipt.total_value, "134,538.50");
    }

    #[test]
    fn myself_gives_the_same_explore_numbers_as_not_counted() {
        let mut data = PageData::default();
        data.books = vec![book(34)];
        data.details = BTreeMap::from([(34, detail(Some(100_000)))]);
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let myself = Freight::Myself;
        let not_counted = Freight::NotCounted;
        let with_me = build(
            &data,
            &Inputs {
                names: &names,
                hub_name: "Amamake",
                region_name: "Heimatar",
                source_name: "Heimatar",
                fees: &fees,
                cargo: Volume::from_ten_thousandths(1_000_000),
                budget: None,
                freight: &myself,
                character_id: None,
                left_out: 0,
            },
            base_config(),
            Separators::CommaDot,
        );
        let without = build(
            &data,
            &Inputs {
                names: &names,
                hub_name: "Amamake",
                region_name: "Heimatar",
                source_name: "Heimatar",
                fees: &fees,
                cargo: Volume::from_ten_thousandths(1_000_000),
                budget: None,
                freight: &not_counted,
                character_id: None,
                left_out: 0,
            },
            base_config(),
            Separators::CommaDot,
        );
        assert_eq!(with_me.rows, without.rows);
        assert_eq!(with_me.shown[0].profit, without.shown[0].profit);
        assert_eq!(with_me.shown[0].profit, isk("13,650.00"));
        let me_totals = footer::totals(&with_me.shown, Separators::CommaDot, &myself);
        let none_totals = footer::totals(&without.shown, Separators::CommaDot, &not_counted);
        assert_eq!(me_totals.freight, "0");
        assert_eq!(none_totals.freight, "Not counted");
        assert_eq!(me_totals.profit, none_totals.profit);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one test fixes the 160 Hobgoblins' cell, card, receipt and footer numbers in both ways"
    )]
    fn the_160_hobgoblins_match_cell_card_receipt_and_footer_in_explore() {
        // Same 160 Hobgoblins as Restock: average paid 776,437.50, freight at that average
        // 9,264.375 a unit. Sell now at 1,000,000, 3.375% tax: 180,548.125 -> 180,548.13 a unit
        // and 28,887,700 for 160. List at 1,089,000: 255,654.375 -> 255,654.38 a unit and
        // 174,240,000 - 5,880,600 tax - 1,742,400 broker - 124,230,000 cost - 1,482,300
        // freight = 40,904,700 for 160.
        let order = |price: Money, units: u64| Order { price, units };
        let mut hobgoblin = book(587);
        hobgoblin.unit_volume = Volume::parse_decimal("5").expect("a volume");
        hobgoblin.sell = vec![order(isk("762,300.00"), 100), order(isk("800,000.00"), 60)];
        hobgoblin.buy = vec![order(isk("1,000,000.00"), 1_000)];
        hobgoblin.best_ask = Some(isk("1,090,000.00"));
        let card = RateCard {
            per_m3: Some(isk("300.00")),
            collateral: Some(Rate::parse_percent("1").expect("a rate")),
            ..RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let fees = FeeProfile::from_settings(FeeSettings {
            accounting: 5,
            broker_override: Some(Rate::parse_percent("1").expect("a broker rate")),
            ..FeeSettings::default()
        });
        for list in [false, true] {
            let mut data = PageData::default();
            data.any_sell_mode = if list {
                SellMode::SellOrder
            } else {
                SellMode::BuyOrders
            };
            data.books = vec![hobgoblin.clone()];
            data.details = BTreeMap::from([(587, detail(Some(240)))]);
            let names = BTreeMap::from([(587, "Hobgoblin II".to_owned())]);
            let inputs = Inputs {
                names: &names,
                hub_name: "Amamake",
                region_name: "Heimatar",
                source_name: "Jita",
                fees: &fees,
                cargo: Volume::parse_decimal("1000").expect("a volume"),
                budget: None,
                freight: &freight,
                character_id: None,
                left_out: 0,
            };
            let built = build(&data, &inputs, base_config(), Separators::CommaDot);
            assert_eq!(built.failed, 0);
            assert_eq!(built.rows.len(), 1);
            let row = built.shown.first().expect("one row");
            let meta = built.items.first().expect("one item");
            assert_eq!(
                meta.comparison.sell_now.profit_unit,
                Some(isk("180,548.13"))
            );
            assert_eq!(meta.comparison.list.profit_unit, Some(isk("255,654.38")));
            assert_eq!(meta.profit_sell_now, Some(isk("180,548.13")));
            assert_eq!(meta.profit_list, Some(isk("255,654.38")));
            let cells = &built.rows[0].cells;
            assert_eq!(cells[2].text, "180,548");
            assert_eq!(cells[3].text, "255,654");
            let receipt = meta.profit_receipt.as_ref().expect("a receipt");
            let receipt_lines: Vec<(&str, &str)> = receipt
                .lines
                .iter()
                .map(|line| (line.label.as_str(), line.value.as_str()))
                .collect();
            if list {
                assert_eq!(
                    receipt_lines,
                    vec![
                        ("Price", "1,089,000.00"),
                        ("Sales tax 3.375%", "−36,753.75"),
                        ("Broker fee 1%", "−10,890.00"),
                        ("Jita sell", "−776,437.50"),
                        ("Freight, Own rates", "−9,264.37"),
                        ("5 m³ at 300.00", "−1,500.00"),
                        ("Collateral 1%", "−7,764.37"),
                    ]
                );
                assert_eq!(receipt.total_value, "255,654.38");
                assert_eq!(cells[5].text, "51,131");
                assert_eq!(cells[7].text, "40.9M");
                assert_eq!(row.profit, isk("40,904,700.00"));
                assert_eq!(row.profit_before_freight, Some(isk("42,387,000.00")));
            } else {
                assert_eq!(
                    receipt_lines,
                    vec![
                        ("Price", "1,000,000.00"),
                        ("Sales tax 3.375%", "−33,750.00"),
                        ("Jita sell", "−776,437.50"),
                        ("Freight, Own rates", "−9,264.37"),
                        ("5 m³ at 300.00", "−1,500.00"),
                        ("Collateral 1%", "−7,764.37"),
                    ]
                );
                assert_eq!(receipt.total_value, "180,548.13");
                assert_eq!(cells[5].text, "36,110");
                assert_eq!(cells[7].text, "28.9M");
                assert_eq!(row.profit, isk("28,887,700.00"));
                assert_eq!(row.profit_before_freight, Some(isk("30,370,000.00")));
            }
            let totals = footer::totals(&built.shown, Separators::CommaDot, &freight);
            assert_eq!(totals.freight, "1.5M");
            assert_eq!(totals.profit, if list { "40.9M" } else { "28.9M" });
        }
    }

    #[test]
    fn a_row_that_loses_money_after_freight_disappears_from_explore() {
        // Tritanium: 1 m³, bought at 100 ISK and sold into a 110 ISK buy order.
        // Tax 7.5% on 110 = 8.25, net 101.75; profit before freight 1.75 ISK a unit.
        // Card 2 ISK/m³: freight 2 ISK a unit, so the slice loses 0.25 ISK a unit and the row
        // is left out of the explore table (an unsaved pair, as data.hub is None).
        let mut data = PageData::default();
        let mut tritanium = book(34);
        tritanium.unit_volume = Volume::parse_decimal("1").expect("a volume");
        tritanium.sell = vec![Order {
            price: isk("100.00"),
            units: 1_000,
        }];
        tritanium.buy = vec![Order {
            price: isk("110.00"),
            units: 1_000,
        }];
        data.books = vec![tritanium];
        data.details = BTreeMap::from([(34, detail(Some(70)))]);
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let card = RateCard {
            per_m3: Some(isk("2.00")),
            ..RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let built = build(
            &data,
            &Inputs {
                names: &names,
                hub_name: "Amamake",
                region_name: "Heimatar",
                source_name: "Heimatar",
                fees: &fees,
                cargo: Volume::parse_decimal("10").expect("a volume"),
                budget: None,
                freight: &freight,
                character_id: None,
                left_out: 0,
            },
            base_config(),
            Separators::CommaDot,
        );
        assert!(built.rows.is_empty());
        assert_eq!(built.failed, 0);
        let plain = build(
            &data,
            &Inputs {
                names: &names,
                hub_name: "Amamake",
                region_name: "Heimatar",
                source_name: "Heimatar",
                fees: &fees,
                cargo: Volume::parse_decimal("10").expect("a volume"),
                budget: None,
                freight: &Freight::NotCounted,
                character_id: None,
                left_out: 0,
            },
            base_config(),
            Separators::CommaDot,
        );
        assert_eq!(plain.rows.len(), 1);
        assert_eq!(plain.shown[0].profit, isk("17.50"));
    }

    #[test]
    fn explore_could_not_be_priced_counts_a_contract_too_small() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = saved_state(&dir);
        // The stock row's Tritanium is 0.01 m³ a unit; a 0.0001 m³ contract limit refuses it.
        state.freight = Freight::Card {
            name: "Own rates".to_owned(),
            card: RateCard {
                max_m3: Some(Volume::from_ten_thousandths(1)),
                ..RateCard::default()
            },
            jumps: 0,
        };
        let harness = harness(state);
        assert!(
            harness
                .query_by_label("1 items could not be priced")
                .is_some()
        );
        assert!(harness.query_by_label("Tritanium").is_none());
    }

    #[test]
    fn an_item_too_big_for_one_contract_could_not_be_priced() {
        let mut data = PageData::default();
        let mut hobgoblin = book(587);
        hobgoblin.unit_volume = Volume::parse_decimal("5").expect("a volume");
        data.books = vec![hobgoblin];
        data.details = BTreeMap::from([(587, detail(Some(70)))]);
        let names = BTreeMap::from([(587, "Hobgoblin II".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let card = RateCard {
            max_m3: Some(Volume::parse_decimal("1").expect("a volume")),
            ..RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Heimatar",
            fees: &fees,
            cargo: Volume::parse_decimal("50").expect("a volume"),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        let built = build(&data, &inputs, base_config(), Separators::CommaDot);
        assert!(built.rows.is_empty());
        assert_eq!(built.failed, 1);
        assert_eq!(built.shown.len(), 0);
    }

    const STRUCTURE: i64 = 1_000_000_000_001;

    #[test]
    fn buy_order_rows_take_source_sales_a_day_times_fill_days() {
        // 1,000 units sold a day at the source: one day offers 1,000 units, 7 days 7,000.
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let freight = Freight::NotCounted;
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Jita",
            fees: &fees,
            cargo: Volume::parse_decimal("100000").expect("a volume"),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        for (fill_days, expected) in [(None, 1_000u64), (Some(1), 1_000), (Some(7), 7_000)] {
            let mut data = PageData::default();
            let mut buy_book = book(34);
            buy_book.unit_volume = Volume::parse_decimal("1").expect("a volume");
            buy_book.sell = Vec::new();
            buy_book.best_bid = Some(isk("100.00"));
            buy_book.source_sold_a_day = Some(1_000);
            buy_book.buy = vec![Order {
                price: isk("200.00"),
                units: 10_000,
            }];
            buy_book.best_ask = Some(isk("300.00"));
            data.books = vec![buy_book];
            data.details = BTreeMap::from([(34, detail(Some(100_000)))]);
            data.hub = Some(Hub {
                buy_style: BuyStyle::BuyOrder,
                fill_days,
                ..Hub::default()
            });
            let built = build(
                &data,
                &inputs,
                Config {
                    buy_style: BuyStyle::BuyOrder,
                    ..base_config()
                },
                Separators::CommaDot,
            );
            assert_eq!(built.failed, 0);
            let row = built.shown.first().expect("one row");
            assert_eq!(row.units, expected, "fill_days {fill_days:?}");
        }
    }

    #[test]
    fn explore_listing_uses_the_structure_fee_and_scc() {
        // Listing one unit at 10,000,000 ISK in a 5% + 0.5% structure pays 550,000, not
        // 300,000: gross 10,000,000 - tax 750,000 - fee 550,000 - cost 8,000,000 = 700,000.
        let mut data = PageData::default();
        let mut tritanium = book(34);
        tritanium.unit_volume = Volume::parse_decimal("1").expect("a volume");
        tritanium.sell = vec![Order {
            price: isk("8,000,000.00"),
            units: 10,
        }];
        tritanium.buy = Vec::new();
        tritanium.best_ask = Some(isk("10,000,001.00"));
        data.books = vec![tritanium];
        data.details = BTreeMap::from([(34, detail(Some(70)))]);
        data.hub = Some(Hub {
            to_station: STRUCTURE,
            sell_structure_fee: Some(Rate::parse_percent("5").expect("a rate")),
            ..Hub::default()
        });
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let freight = Freight::NotCounted;
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Jita",
            fees: &fees,
            cargo: Volume::parse_decimal("1").expect("a volume"),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        let built = build(
            &data,
            &inputs,
            Config { ..base_config() },
            Separators::CommaDot,
        );
        assert_eq!(built.failed, 0);
        let row = built.shown.first().expect("one row");
        assert_eq!(row.units, 1);
        assert_eq!(row.profit, isk("700,000.00"));
        let receipt = built.items[0].profit_receipt.as_ref().expect("a receipt");
        assert!(
            receipt
                .lines
                .iter()
                .any(|line| line.label == "Broker fee 5.5%" && line.value == "−550,000.00"),
            "lines: {:?}",
            receipt.lines
        );
    }

    #[test]
    fn explore_profit_source_names_the_seller_and_best_skilled() {
        let mut data = PageData::default();
        data.books = vec![book(34)];
        data.details = BTreeMap::from([(34, detail(Some(100_000)))]);
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let settings = FeeSettings {
            accounting: 5,
            broker_relations: 5,
            faction_standing: mop_core::fees::Standing::from_hundredths(200).expect("a standing"),
            ..FeeSettings::default()
        };
        let sell = books::StationFees {
            settings,
            source: mop_store::FeeSource::Character {
                id: 90_000_011,
                name: "Kessa Dorn".to_owned(),
            },
            named: false,
            structure: false,
            corporation: Some("Emperor Family".to_owned()),
            faction: Some("Amarr Empire".to_owned()),
        };
        let fees = FeeProfile {
            buy: sell.clone(),
            sell,
        };
        let freight = Freight::NotCounted;
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Jita",
            fees: &fees,
            cargo: Volume::from_ten_thousandths(1_000_000),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        let built = build(&data, &inputs, base_config(), Separators::CommaDot);
        assert_eq!(built.failed, 0);
        assert_eq!(
            built.items[0].profit_source,
            "Kessa Dorn: Accounting V, Broker Relations V, Amarr Empire 2.00, Emperor Family 0.00\nBest skilled\nJita sell, ESI"
        );
    }

    #[test]
    fn explore_source_buy_order_uses_the_structure_fee_and_scc() {
        // Placing a 10,000,000 ISK bid at a 5% + 0.5% structure pays 550,000 broker and SCC.
        let mut data = PageData::default();
        let mut tritanium = book(34);
        tritanium.unit_volume = Volume::parse_decimal("1").expect("a volume");
        tritanium.sell = Vec::new();
        tritanium.best_bid = Some(isk("9,999,000.00"));
        tritanium.source_sold_a_day = Some(1_000);
        tritanium.buy = vec![Order {
            price: isk("15,000,000.00"),
            units: 10,
        }];
        tritanium.best_ask = Some(isk("16,000,000.00"));
        data.books = vec![tritanium];
        data.details = BTreeMap::from([(34, detail(Some(70)))]);
        data.hub = Some(Hub {
            from_station: STRUCTURE,
            buy_structure_fee: Some(Rate::parse_percent("5").expect("a rate")),
            ..Hub::default()
        });
        let names = BTreeMap::from([(34, "Tritanium".to_owned())]);
        let fees = FeeProfile::from_settings(explore_fees());
        let freight = Freight::NotCounted;
        let inputs = Inputs {
            names: &names,
            hub_name: "Amamake",
            region_name: "Heimatar",
            source_name: "Jita",
            fees: &fees,
            cargo: Volume::parse_decimal("1").expect("a volume"),
            budget: None,
            freight: &freight,
            character_id: None,
            left_out: 0,
        };
        let built = build(
            &data,
            &inputs,
            Config {
                buy_style: BuyStyle::BuyOrder,
                ..base_config()
            },
            Separators::CommaDot,
        );
        assert_eq!(built.failed, 0);
        let receipt = built.items[0].profit_receipt.as_ref().expect("a receipt");
        assert!(
            receipt
                .lines
                .iter()
                .any(|line| line.label == "Broker fee 5.5%" && line.value == "−550,000.00"),
            "lines: {:?}",
            receipt.lines
        );
    }
}
