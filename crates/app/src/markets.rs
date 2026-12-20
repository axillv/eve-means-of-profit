//! The Markets page: the route being worked on, and the trade routes its books can make.
//!
//! The books are handed to the page; without any, the table says what will fill it.

use std::collections::BTreeSet;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, Context, CornerRadius, FontFamily, FontId, Id, Label, Layout, Rect, RichText,
    Sense, Stroke, StrokeKind, TextStyle, Ui, UiBuilder, WidgetInfo, WidgetText, WidgetType, pos2,
    vec2,
};
use egui_phosphor::regular::{COPY, EYE_SLASH, PUSH_PIN};
use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::trade_route::{HoldFill, RouteError, RouteInput, Stop, fill_hold};
use mop_store::Density;
use mop_store::FeeSettings;
use mop_store::plans::SellMode;
use mop_store::trade_routes::TradeRouteSetup;

use crate::Shared;
use crate::build::state::type_name;
use crate::characters;
use crate::kit::{self, ButtonKind, Header, SheetHeader};
use crate::orders::rows::grouped;
use crate::setup::market_data;
use crate::status::Notice;
use crate::table::model::{Cell, Column as TableColumn, ColumnKind, Direction, Row};
use crate::table::{self, Table};
use crate::theme::{SEMIBOLD, Style};

pub mod books;
pub mod buy_style;
pub mod data;
pub mod explore_view;
pub mod flags;
pub mod footer;
pub mod history_import;
pub mod hover;
pub mod hub_card;
pub mod hub_job;
pub mod hub_settings;
pub mod hub_update;
pub mod inputs;
pub mod menu;
pub mod page;
pub mod picks;
pub mod place;
pub mod receipt;
pub mod restock_view;
pub mod settings_store;
pub mod update;

use books::{Book, DrawnRow, Resolved};
use buy_style::Style as BuyStyle;
use picks::{Pick, Picks};

/// The seconds an age limit saved in minutes means. The page keeps minutes from 1 to 1,440, so this
/// cannot overflow.
fn limit_seconds(minutes: i64) -> i64 {
    minutes.checked_mul(60).unwrap_or(i64::MAX)
}

/// The words for an age and whether it is past its limit.
pub fn header_age(age: i64, limit: i64) -> (String, bool) {
    let seconds = age.max(0);
    let text = if seconds < 60 {
        "just now".to_owned()
    } else if seconds < 3_600 {
        format!("{} min old", seconds / 60)
    } else {
        format!("{} h old", seconds / 3_600)
    };
    (text, seconds > limit)
}

/// The age line beside the title. Before the first update only the prices' absence is said.
fn header_sub(
    ctx: &Context,
    books: &[Book],
    style: Style,
    now: i64,
    price_limit: i64,
    book_limit: i64,
) -> WidgetText {
    let Some(at) = update::prices_at(ctx) else {
        return RichText::new("Prices not loaded yet")
            .color(style.mute)
            .into();
    };
    // Saturating is meant: a publish time after `now` (clock skew) floors to "just now" below,
    // and a clock before 1970 is not a case the app runs in.
    let (prices, stale_prices) = header_age(now.saturating_sub(at), price_limit);
    let mut job = LayoutJob::default();
    let format = |stale: bool| TextFormat {
        font_id: FontId::proportional(14.0),
        color: if stale { style.stale } else { style.mute },
        ..TextFormat::default()
    };
    job.append("Prices ", 0.0, format(false));
    job.append(&prices, 0.0, format(stale_prices));
    if let Some(fetched) = books.iter().map(|book| book.fetched_at).min() {
        // Saturating is meant, as for the prices above.
        let (order_books, stale_books) = header_age(now.saturating_sub(fetched), book_limit);
        job.append(" · order books ", 0.0, format(false));
        job.append(&order_books, 0.0, format(stale_books));
    }
    WidgetText::from(job)
}

/// What the routes sheet says before any prices were handed to the page.
pub const EMPTY_ROUTES: &str = "Prices are not loaded yet. Update prices will fill the table.";

/// The routes table's id; its kept order also drives the hold fill and the multibuy copy.
fn routes_id() -> Id {
    Id::new("markets routes")
}

/// One point of rule, 8 points above and below the 28 point button.
const FOOTER_HEIGHT: f32 = 45.0;

/// Draws the Markets page: its header, the setup strip and the full-width routes sheet.
pub fn show(ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let resolved = books::resolve(ui, cx);
    books::load_saved(ui, cx, &resolved.setup);
    let books = books::books(ui);
    let tax = books::sales_rate(&resolved.fees);
    let picks = picks::load(cx, ui.ctx());
    let show_hidden = picks::show_hidden(ui.ctx());
    let prepared = books::prepared_orders(&books, &resolved.buy);
    let (rows, drawn, inputs) =
        books::rows(cx, &books, &prepared, &resolved, tax, &picks, show_hidden);
    let profitable = inputs.iter().filter(|input| input.is_some()).count();
    let setup = &resolved.setup;
    let from_full = cx.session.place_label(setup.from_station, cx.sde.as_ref());
    let to_full = cx.session.place_label(setup.to_station, cx.sde.as_ref());
    let from = short_station(&from_full);
    let to = short_station(&to_full);
    let to_region = region_name(cx, setup.to_station);
    let names = Names {
        from: &from,
        to: &to,
        from_full: &from_full,
        to_full: &to_full,
        to_region: &to_region,
    };
    // The app's central panel already lays the page out and pads it.
    let ctx = ui.ctx().clone();
    let saved = market_data::load(&mut cx.store, &mut cx.notices);
    let price_limit = limit_seconds(saved.price_limit_min);
    let book_limit = limit_seconds(saved.book_limit_min);
    let sub = header_sub(&ctx, &books, style, (cx.clock)(), price_limit, book_limit);
    let mut header_style = style;
    header_style.sizes.page_header = 28.0;
    header_style.sizes.page_header_gap = 8.0;
    let running = update::running(&ctx);
    kit::page_header(
        ui,
        &header_style,
        Header {
            title: "Markets",
            sub: Some(sub),
        },
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if kit::add_enabled_button(
                ui,
                &style,
                !running,
                "Refresh everything",
                ButtonKind::Plain,
            )
            .clicked()
            {
                update::start(cx, &ctx, &resolved);
                characters::refresh_all(cx, &ctx, true);
            }
            if kit::add_enabled_button(ui, &style, !running, "Update prices", ButtonKind::Act)
                .clicked()
            {
                update::start(cx, &ctx, &resolved);
            }
        },
    );
    let chips = setup_strip(ui, cx, &books, &resolved, profitable, &names);
    let route_inputs: Vec<RouteInput<'_>> = inputs.iter().copied().flatten().collect();
    menu::show(ui, cx, &books, &route_inputs, &chips);
    ui.add_space(style.sizes.sheet_gap - 8.0);
    routes(
        ui,
        &style,
        cx.density,
        cx,
        !books.is_empty(),
        &books,
        &rows,
        &drawn,
        &inputs,
        &picks,
        show_hidden,
        &resolved,
        &names,
    );
}

/// The two station names, short for the chips and long for their hover text.
struct Names<'a> {
    from: &'a str,
    to: &'a str,
    from_full: &'a str,
    to_full: &'a str,
    to_region: &'a str,
}

/// The region the destination station sits in, when the game data holds it.
fn region_name(cx: &Shared, station_id: i64) -> String {
    let Some(sde) = cx.sde.as_ref() else {
        return String::new();
    };
    sde.station(station_id)
        .ok()
        .flatten()
        .and_then(|station| sde.system(station.system_id).ok().flatten())
        .map_or_else(String::new, |system| system.region_name)
}

/// The route, its result and the nine settings in one full-width strip.
fn setup_strip(
    ui: &mut Ui,
    cx: &mut Shared,
    books: &[Book],
    resolved: &Resolved,
    count: usize,
    names: &Names<'_>,
) -> Vec<(menu::Chip, Rect)> {
    let style = cx.style;
    kit::sheet_body(ui, &style, vec2(14.0, 10.0), |ui| {
        let jumps = books::route_jumps(ui, &resolved.setup, cx);
        route_title(ui, &style, jumps, names, books, count);
        ui.add_space(9.0);
        setting_chips(ui, &style, cx, resolved, names)
    })
}

/// The route's name, its jumps and the count of profitable rows, on one line.
fn route_title(
    ui: &mut Ui,
    style: &Style,
    jumps: Option<u32>,
    names: &Names<'_>,
    books: &[Book],
    count: usize,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 10.0;
    let mut title = LayoutJob::default();
    let semibold = FontId::new(17.0, FontFamily::Name(SEMIBOLD.into()));
    let text_format = |font_id: FontId| TextFormat {
        font_id,
        color: style.text,
        ..TextFormat::default()
    };
    title.append(names.from, 0.0, text_format(semibold.clone()));
    // The bundled Open Sans has no arrow; the monospace fallback does.
    title.append(
        " → ",
        0.0,
        text_format(FontId::new(17.0, FontFamily::Monospace)),
    );
    title.append(names.to, 0.0, text_format(semibold));
    row.label(WidgetText::from(title));
    if let Some(jumps) = jumps {
        row.label(RichText::new(format!("{jumps} jumps")).color(style.mute));
    }
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if !books.is_empty() {
            ui.label(RichText::new(format!("{count} items make a profit")).color(style.mute));
        }
    });
}

/// The nine settings, wrapped with six point gaps. A chip still holding its default says `assumed`.
/// The returned rects place the one popup under the chip that opened it.
#[expect(
    clippy::too_many_lines,
    reason = "one chip per setting, each with its value, default and hover text"
)]
fn setting_chips(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    resolved: &Resolved,
    names: &Names<'_>,
) -> Vec<(menu::Chip, Rect)> {
    use menu::Chip;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let setup = &resolved.setup;
        let open = menu::open(ui.ctx());
        let defaults = TradeRouteSetup::default();
        // A saved cargo outside the range we can draw gets a dash, never a plausible zero.
        let m3 = setup
            .cargo
            .ten_thousandths()
            .checked_div(10_000)
            .and_then(|whole| u64::try_from(whole).ok());
        let budget = setup
            .budget
            .map_or_else(|| "no limit".to_owned(), |amount| amount.format_isk());
        let taxes = format!(
            "{}% sales · {}% broker",
            books::sales_rate(&resolved.fees).to_percent_string(),
            books::broker_rate(&resolved.fees).to_percent_string()
        );
        let cargo = m3.map_or_else(|| "—".to_owned(), |m3| format!("{} m³", grouped(m3)));
        let margin = if setup.min_margin == Rate::from_ppm(0) {
            "any profit".to_owned()
        } else {
            format!("{}%", setup.min_margin.to_percent_string())
        };
        let buy = buy_chip_value(&resolved.buy);
        let chips = [
            (
                Chip::From,
                names.from,
                setup.from_station == defaults.from_station,
                Some(names.from_full),
            ),
            (
                Chip::To,
                names.to,
                setup.to_station == defaults.to_station,
                Some(names.to_full),
            ),
            (
                Chip::Cargo,
                cargo.as_str(),
                setup.cargo == defaults.cargo,
                None,
            ),
            (
                Chip::Budget,
                budget.as_str(),
                setup.budget == defaults.budget,
                None,
            ),
            (
                Chip::Buy,
                buy.as_str(),
                resolved.buy.style == BuyStyle::SellOrders,
                None,
            ),
            (
                Chip::Sell,
                match setup.sell_mode {
                    SellMode::BuyOrders => "into buy orders",
                    SellMode::SellOrder => "list and wait",
                },
                setup.sell_mode == defaults.sell_mode,
                None,
            ),
            (
                Chip::Margin,
                margin.as_str(),
                setup.min_margin == defaults.min_margin,
                None,
            ),
            (
                Chip::Taxes,
                taxes.as_str(),
                resolved.fees == FeeSettings::default(),
                None,
            ),
            (
                Chip::Freight,
                resolved.freight_name().unwrap_or("I fly it myself"),
                setup.service == defaults.service,
                None,
            ),
        ];
        let mut rects = Vec::with_capacity(chips.len());
        for (chip, value, assumed, hover) in chips {
            let response =
                kit::setting_chip(ui, style, chip.label(), value, assumed, open == Some(chip));
            let rect = response.rect;
            if response.clicked() {
                menu::toggle(ui.ctx(), cx, chip);
            }
            if let Some(full) = hover
                && full != value
            {
                response.on_hover_text(full);
            }
            rects.push((chip, rect));
        }
        rects
    })
    .inner
}

/// The Buy chip's value: the sell orders, or the wait and the structure fee of a buy order.
fn buy_chip_value(buy: &buy_style::Buy) -> String {
    if buy.style == BuyStyle::SellOrders {
        return "from sell orders".to_owned();
    }
    let wait = match buy.fill_days {
        Some(1) => "within 1 day".to_owned(),
        Some(days) => format!("within {days} days"),
        None => "no limit".to_owned(),
    };
    let mut text = format!("buy order · {wait}");
    if let Some(rate) = buy.structure_fee {
        text.push_str(&format!(" · structure {}%", buy_style::percent_two(rate)));
    }
    text
}

/// The results table above a footer that fills one hold, or the one line that says what will fill it.
#[expect(
    clippy::too_many_arguments,
    reason = "the page hands the sheet its style, density, state, books, rows, picks and names"
)]
fn routes(
    ui: &mut Ui,
    style: &Style,
    density: Density,
    cx: &mut Shared,
    has_books: bool,
    books: &[Book],
    rows: &[Row],
    drawn: &[DrawnRow],
    inputs: &[Option<RouteInput<'_>>],
    picks: &Picks,
    show_hidden: bool,
    resolved: &Resolved,
    names: &Names<'_>,
) {
    let now = (cx.clock)();
    let count = sheet_count(has_books, update::cap(ui.ctx()), picks);
    let link = if picks.hidden.is_empty() && !show_hidden {
        None
    } else if show_hidden {
        Some("Hide hidden")
    } else {
        Some("Show hidden")
    };
    let ((), link_clicked) = kit::sheet_with_link(
        ui,
        style,
        SheetHeader {
            title: "Trade routes",
            count: Some(count.as_str()),
        },
        link,
        |_ui| {},
        |ui| {
            if !has_books {
                ui.label(EMPTY_ROUTES);
                return;
            }
            // The table takes the sheet above the footer; both are placed exactly, with no gap.
            let spacing = ui.spacing().item_spacing.y;
            ui.spacing_mut().item_spacing.y = 0.0;
            let height = (ui.available_height() - FOOTER_HEIGHT).max(0.0);
            let (table_rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(table_rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
                        draw_cell(
                            ui,
                            style,
                            cx,
                            books,
                            rows,
                            drawn,
                            inputs,
                            resolved,
                            now,
                            table_rect.max.x,
                            key,
                            column,
                            names,
                        )
                    };
                    Table::new(
                        routes_id(),
                        &columns(
                            names.from,
                            names.to,
                            resolved.buy.style == BuyStyle::BuyOrder,
                        ),
                    )
                    .no_arrows()
                    .icons("item", &|key| {
                        // The key is this table's own row index, so it fits a usize.
                        usize::try_from(key)
                            .ok()
                            .and_then(|index| drawn.get(index))
                            .map(|drawn| drawn.type_id)
                    })
                    .start(BTreeSet::new(), Some((4, Direction::Descending)))
                    .show_with(ui, style, density, rows, None, &mut draw);
                },
            );
            let (footer_rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), FOOTER_HEIGHT), Sense::hover());
            ui.spacing_mut().item_spacing.y = spacing;

            // The table has drawn, so its last order is this frame's. The row key is the row index.
            let ordered: Vec<RouteInput<'_>> = match table::shown_order(ui.ctx(), routes_id()) {
                Some(order) => order
                    .iter()
                    .filter_map(|&key| {
                        usize::try_from(key)
                            .ok()
                            .and_then(|index| inputs.get(index))
                            .copied()
                            .flatten()
                    })
                    .collect(),
                None => inputs.iter().copied().flatten().collect(),
            };
            let freight = resolved.freight.as_ref();
            let fill = fill_hold(
                &ordered,
                resolved.setup.cargo,
                resolved.setup.budget,
                freight.map_or(0, |freight| freight.jumps),
                freight.map(|freight| &freight.card),
            );
            let chargeable = freight.is_some_and(|freight| has_charge(&freight.card));
            routes_footer(ui, footer_rect, style, cx, fill, chargeable);
        },
    );
    if link_clicked {
        picks::toggle_show_hidden(ui.ctx());
    }
}

/// The sheet's grey count line: the sort, the cap, the pins and hides.
fn sheet_count(has_books: bool, cap: usize, picks: &Picks) -> String {
    let mut text = "sorted by profit per m³".to_owned();
    if !has_books {
        return text;
    }
    text.push_str(&format!(" · the {cap} best items"));
    if picks.pinned.is_empty() {
        text.push_str(" checked against live order books");
    } else {
        text.push_str(&format!(
            " and {} pinned, checked against live order books",
            picks.pinned.len()
        ));
    }
    if !picks.hidden.is_empty() {
        text.push_str(&format!(" · {} hidden", picks.hidden.len()));
    }
    text
}

/// Draws one cell of the routes table through the table's custom-draw hook. Returns true for the
/// cells this page drew itself.
#[expect(
    clippy::too_many_arguments,
    reason = "the hook hands the style, the page's state, both parallel row lists and the names"
)]
fn draw_cell(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    books: &[Book],
    rows: &[Row],
    drawn: &[DrawnRow],
    inputs: &[Option<RouteInput<'_>>],
    resolved: &Resolved,
    now: i64,
    table_right: f32,
    key: u64,
    column: &'static str,
    names: &Names<'_>,
) -> bool {
    let Some(position) = usize::try_from(key).ok() else {
        return false;
    };
    let (Some(extra), Some(row)) = (drawn.get(position), rows.get(position)) else {
        return false;
    };
    let hovered = row_hovered(ui);
    let cell = row.cells.get(column_position(column));
    match column {
        "item" => {
            let item = row.cells.first();
            let name = item.map_or("", |cell| cell.text.as_str());
            let note = item.and_then(|cell| cell.note.as_deref());
            item_cell(ui, style, cx, extra, name, note, hovered);
            true
        }
        "sell" => {
            cell.is_some_and(|cell| sell_cell(ui, style, cx, extra, cell, hovered, names.to_full))
        }
        "buy" => {
            if !extra.hidden {
                let input = inputs.get(position).copied().flatten();
                let book = books.iter().find(|book| book.type_id == extra.type_id);
                if let (Some(input), Some(book)) = (input, book) {
                    receipt_cell(
                        ui,
                        style,
                        &input,
                        book,
                        resolved,
                        now,
                        table_right,
                        key,
                        row,
                        names,
                        &extra.warnings,
                    );
                }
            }
            if extra.bid_copy.is_some() {
                return cell
                    .is_some_and(|cell| bid_cell(ui, style, cx, extra, cell, hovered, names.from));
            }
            if extra.hidden {
                if let Some(cell) = cell {
                    mute_cell(ui, cell, style);
                }
                return true;
            }
            false
        }
        _ if extra.hidden => {
            if let Some(cell) = cell {
                mute_cell(ui, cell, style);
            }
            true
        }
        _ => false,
    }
}

/// Where a row's receipt timer keeps its last resting point.
fn receipt_rest_id(key: u64) -> Id {
    Id::new(("markets receipt rest", key))
}

/// How long the pointer must rest on a row's numbers before the receipt shows.
#[derive(Clone, Copy, Default)]
struct Resting {
    at: f64,
    pos: egui::Pos2,
}

/// Draws the receipt when the pointer rests on the row's number cells. The band starts at the Buy
/// cell and runs to the table's right edge, so the Item cell never shows it.
#[expect(
    clippy::too_many_arguments,
    reason = "the cell knows its row, book, fees and place, and the receipt needs them all"
)]
fn receipt_cell(
    ui: &mut Ui,
    style: &Style,
    input: &RouteInput<'_>,
    book: &Book,
    resolved: &Resolved,
    now: i64,
    table_right: f32,
    key: u64,
    row: &Row,
    names: &Names<'_>,
    warnings: &[mop_core::route_warnings::Warning],
) {
    let full = ui.max_rect();
    let band = Rect::from_min_max(pos2(full.min.x, full.min.y), pos2(table_right, full.max.y));
    let Some(pointer) = ui.ctx().pointer_hover_pos() else {
        ui.data_mut(|data| data.remove_temp::<Resting>(receipt_rest_id(key)));
        return;
    };
    if !band.contains(pointer) || !ui.clip_rect().contains(pointer) {
        ui.data_mut(|data| data.remove_temp::<Resting>(receipt_rest_id(key)));
        return;
    }
    let clock = ui.input(|input| input.time);
    let delay = f64::from(ui.style().interaction.tooltip_delay);
    let started = ui.data_mut(
        |data| match data.get_temp::<Resting>(receipt_rest_id(key)) {
            Some(rest) if (rest.pos - pointer).length() < 0.5 => rest.at,
            _ => {
                data.insert_temp(
                    receipt_rest_id(key),
                    Resting {
                        at: clock,
                        pos: pointer,
                    },
                );
                clock
            }
        },
    );
    let waited = clock - started;
    if waited < delay {
        // Egui's own tooltips ask for a frame once the delay has passed; do the same.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(delay - waited));
        return;
    }
    let Ok(mut receipt) = mop_core::trade_route::receipt(input) else {
        return;
    };
    if reached_fill_limit(input, book, resolved, &receipt) {
        receipt.stop = Stop::FillLimit;
    }
    let name = row.cells.first().map_or("", |cell| cell.text.as_str());
    receipt::show(
        ui,
        style,
        &receipt,
        input,
        book,
        name,
        &resolved.fees,
        resolved.freight_name(),
        now,
        names.from,
        names.to,
        names.to_region,
        warnings,
        pos2(table_right - 10.0, full.max.y + 2.0),
    );
}

/// Whether a buy order of the player's own stopped because its fill limit's days of source sales
/// ran out, rather than because the source had nothing left.
fn reached_fill_limit(
    input: &RouteInput<'_>,
    book: &Book,
    resolved: &Resolved,
    receipt: &mop_core::trade_route::Receipt,
) -> bool {
    input.buy_fee.is_some()
        && resolved.buy.fill_days.is_some()
        && receipt.stop == Stop::SourceEmpty
        && book
            .source_sold_a_day
            .zip(resolved.buy.fill_days)
            .and_then(|(sold, days)| sold.checked_mul(u64::from(days)))
            .is_some_and(|cap| receipt.row.units == cap)
}

/// A column's place in the row cells.
fn column_position(column: &str) -> usize {
    match column {
        "item" => 0,
        "buy" => 1,
        "sell" => 2,
        "net" => 3,
        "m3" => 4,
        "run" => 5,
        _ => 6,
    }
}

/// Whether the pointer is on this row's band inside the table's viewport.
fn row_hovered(ui: &Ui) -> bool {
    let band = ui.max_rect();
    ui.ctx().pointer_hover_pos().is_some_and(|pointer| {
        pointer.y >= band.min.y && pointer.y < band.max.y && ui.clip_rect().contains(pointer)
    })
}

/// The Item cell: the icon, the name cut with "…", its muted note after the name, the gold pin of a
/// pinned row, the warnings' tags after them, and, on a hovered row, the pin and hide buttons at
/// its right end.
fn item_cell(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    extra: &DrawnRow,
    name: &str,
    note: Option<&str>,
    hovered: bool,
) {
    let full = ui.max_rect();
    let color = if extra.hidden { style.mute } else { style.text };
    let icon = (full.height() - 4.0).max(8.0);
    let buttons = if hovered { 50.0 } else { 0.0 };
    let gap = if hovered { 8.0 } else { 0.0 };
    let right = full.max.x - buttons - gap;
    let pin_room = if extra.pinned { 8.0 + 13.0 } else { 0.0 };
    let name_left = full.min.x + icon + 4.0;
    let tags = warning_tags(extra);
    let tag_gap = 8.0;
    let tags_width = tags.iter().fold(0.0, |sum, (text, padding)| {
        sum + tag_width(ui, text, *padding)
    });
    let tags_room = if tags.is_empty() {
        0.0
    } else {
        tags_width + tag_gap
    };
    let name_right = (right - pin_room - tags_room).max(name_left);

    let icon_rect = Rect::from_min_size(
        pos2(full.min.x, full.center().y - icon / 2.0),
        vec2(icon, icon),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(icon_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            crate::images::show(ui, crate::images::Picture::Type(extra.type_id), icon);
        },
    );

    let name_box = Rect::from_min_max(pos2(name_left, full.min.y), pos2(name_right, full.max.y));
    let name_end = name_label(ui, name, note, color, style.mute, name_box);
    let mut cursor = name_end;

    if extra.pinned {
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    pos2(cursor + 8.0, full.min.y),
                    pos2(cursor + 8.0 + 13.0, full.max.y),
                ))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| pin_mark(ui, style),
        );
        cursor = cursor + 8.0 + 13.0;
    }

    for (text, padding) in tags {
        let left = cursor + tag_gap;
        let width = tag_pill(ui, style, left, full.center().y, text, padding);
        cursor = left + width;
    }

    if hovered {
        row_buttons(ui, style, cx, extra);
    }
}

/// The pin and hide buttons at the right end of a hovered row's Item cell.
fn row_buttons(ui: &mut Ui, style: &Style, cx: &mut Shared, extra: &DrawnRow) {
    let full = ui.max_rect();
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(full.max.x - 50.0, full.min.y),
                full.max,
            ))
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let pin_color = if extra.pinned {
                style.accent
            } else {
                style.mute
            };
            let pin_hover = if extra.pinned {
                "Unpin this item"
            } else {
                "Pin: always check this item"
            };
            if icon_button(
                ui,
                style,
                ui.id().with(("pin", extra.type_id)),
                PUSH_PIN,
                pin_color,
                pin_hover,
            )
            .clicked()
            {
                picks::change(cx, ui.ctx(), Pick::Pin, extra.type_id, !extra.pinned);
            }
            let hide_color = if extra.hidden {
                style.accent
            } else {
                style.mute
            };
            let hide_hover = if extra.hidden {
                "Show this item again"
            } else {
                "Hide this item"
            };
            if icon_button(
                ui,
                style,
                ui.id().with(("hide", extra.type_id)),
                EYE_SLASH,
                hide_color,
                hide_hover,
            )
            .clicked()
            {
                picks::change(cx, ui.ctx(), Pick::Hide, extra.type_id, !extra.hidden);
            }
        },
    );
}

/// The pills the Item cell shows: the first warning's tag, then the count of the others.
fn warning_tags(extra: &DrawnRow) -> Vec<(String, f32)> {
    let Some(first) = extra.warnings.first() else {
        return Vec::new();
    };
    let mut tags = vec![(first.tag(), 7.0)];
    let others = extra.warnings.len().saturating_sub(1);
    if others > 0 {
        tags.push((format!("+{others}"), 5.0));
    }
    tags
}

/// The width of a tag's pill: its text, 12 points, plus its side padding.
fn tag_width(ui: &Ui, text: &str, padding: f32) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::proportional(12.0),
        Color32::PLACEHOLDER,
    );
    galley.size().x + padding * 2.0
}

/// Draws one warning tag as an 18 point pill with a stale border and no fill. Returns its width.
fn tag_pill(
    ui: &mut Ui,
    style: &Style,
    left: f32,
    center_y: f32,
    text: String,
    padding: f32,
) -> f32 {
    let galley = ui
        .painter()
        .layout_no_wrap(text.clone(), FontId::proportional(12.0), style.stale);
    let width = galley.size().x + padding * 2.0;
    let rect = Rect::from_min_size(pos2(left, center_y - 9.0), vec2(width, 18.0));
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0, style.stale),
        StrokeKind::Inside,
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        |ui| {
            ui.add(
                Label::new(
                    RichText::new(text)
                        .font(FontId::proportional(12.0))
                        .color(style.stale),
                )
                .selectable(false),
            );
        },
    );
    width
}

/// The item name inside `box`, cut with "…", with its muted note after it, returning the right
/// edge of what was drawn.
fn name_label(
    ui: &mut Ui,
    name: &str,
    note: Option<&str>,
    color: Color32,
    note_color: Color32,
    name_box: Rect,
) -> f32 {
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(name_box)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            let Some(note) = note else {
                return ui
                    .add(Label::new(RichText::new(name).size(14.0).color(color)).truncate())
                    .rect
                    .max
                    .x;
            };
            let font = crate::theme::text::BODY.font();
            let mut job = LayoutJob::default();
            job.append(
                name,
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color,
                    ..TextFormat::default()
                },
            );
            job.append(
                " · ",
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color: note_color,
                    ..TextFormat::default()
                },
            );
            job.append(
                note,
                0.0,
                TextFormat {
                    font_id: font,
                    color: note_color,
                    ..TextFormat::default()
                },
            );
            ui.add(
                Label::new(WidgetText::from(job))
                    .truncate()
                    .selectable(false),
            )
            .rect
            .max
            .x
        },
    )
    .inner
}

/// The Sell cell: the table's own value, with the copy button 6 px to its left on a hovered row.
/// Returns true when this drew the cell, which only a shown hidden row's muted text needs.
fn sell_cell(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    extra: &DrawnRow,
    cell: &Cell,
    hovered: bool,
    station: &str,
) -> bool {
    let Some(copy) = extra.copy else {
        if extra.hidden {
            mute_cell(ui, cell, style);
            return true;
        }
        return false;
    };
    let full = ui.max_rect();
    let text = cell_widget(ui, cell, style);
    let width = text
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Body,
        )
        .size()
        .x;
    if extra.hidden {
        mute_cell(ui, cell, style);
    }
    if hovered {
        let left = (full.max.x - width - 6.0 - 24.0).max(full.min.x);
        let rect = Rect::from_min_size(pos2(left, full.center().y - 11.0), vec2(24.0, 22.0));
        let hover = format!(
            "Copy {}: one price step under the best sell order at {station} (prices keep 4 digits), ready to paste into the sell window.",
            copy.format_isk()
        );
        let response = icon_button_at(
            ui,
            style,
            ui.id().with(("copy", extra.type_id)),
            rect,
            COPY,
            style.mute,
            "Copy price",
            &hover,
        );
        if response.clicked() {
            ui.ctx().copy_text(copy.to_plain());
            cx.notices.push(Notice::info(format!(
                "Copied {} for the sell window.",
                copy.format_isk()
            )));
        }
    }
    extra.hidden
}

/// The Bid cell of a buy-order row: the table's own value, with the "Copy bid" button 6 px to its
/// left on a hovered row. The bid is copied as plain digits with two decimals.
fn bid_cell(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    extra: &DrawnRow,
    cell: &Cell,
    hovered: bool,
    station: &str,
) -> bool {
    let Some(copy) = extra.bid_copy else {
        return false;
    };
    let full = ui.max_rect();
    let text = cell_widget(ui, cell, style);
    let width = text
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Body,
        )
        .size()
        .x;
    if extra.hidden {
        mute_cell(ui, cell, style);
    }
    if hovered {
        let left = (full.max.x - width - 6.0 - 24.0).max(full.min.x);
        let rect = Rect::from_min_size(pos2(left, full.center().y - 11.0), vec2(24.0, 22.0));
        let hover = format!(
            "Copy {}: one price step over the best buy order at {station} (prices keep 4 digits), ready to paste into the buy window.",
            copy.format_isk()
        );
        let response = icon_button_at(
            ui,
            style,
            ui.id().with(("bid", extra.type_id)),
            rect,
            COPY,
            style.mute,
            "Copy bid",
            &hover,
        );
        if response.clicked() {
            ui.ctx().copy_text(copy.format_isk().replace(',', ""));
            cx.notices.push(Notice::info(format!(
                "Copied {} for the buy window.",
                copy.format_isk()
            )));
        }
    }
    extra.hidden
}

/// A 24 x 22 icon button in the cell's layout, reporting `label` to a screen reader.
fn icon_button(
    ui: &mut Ui,
    style: &Style,
    id: Id,
    icon: &str,
    color: Color32,
    label: &str,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(24.0, 22.0), Sense::hover());
    icon_button_at(ui, style, id, rect, icon, color, label, label)
}

/// The same button drawn at `rect`, with `label` for a screen reader and `hover` for the pointer.
#[expect(
    clippy::too_many_arguments,
    reason = "the button needs its place, colours, glyph, screen-reader label and hover text"
)]
fn icon_button_at(
    ui: &mut Ui,
    style: &Style,
    id: Id,
    rect: Rect,
    icon: &str,
    color: Color32,
    label: &str,
    hover: &str,
) -> egui::Response {
    let response = ui.interact(rect, id, Sense::click());
    ui.painter().rect(
        rect,
        CornerRadius::same(2),
        style.bg,
        Stroke::new(1.0, style.line),
        StrokeKind::Inside,
    );
    let galley = ui.painter().layout_no_wrap(
        icon.to_owned(),
        FontId::new(14.0, FontFamily::Proportional),
        color,
    );
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, color);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    response.on_hover_text(hover.to_owned())
}

/// The gold pin 8 px after a pinned item's name.
fn pin_mark(ui: &mut Ui, style: &Style) {
    let response = ui.add(Label::new(
        RichText::new(PUSH_PIN).size(13.0).color(style.accent),
    ));
    response.widget_info(|| {
        WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), "Pinned: always checked")
    });
    response.on_hover_text("Pinned: always checked");
}

/// A shown hidden row's cell, every part in the mute colour.
fn mute_cell(ui: &mut Ui, cell: &Cell, style: &Style) {
    let font = TextStyle::Body.resolve(ui.style());
    let mut job = LayoutJob::default();
    let mut part = |text: &str| {
        if text.is_empty() {
            return;
        }
        if !job.is_empty() {
            job.append(
                " · ",
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color: style.mute,
                    ..TextFormat::default()
                },
            );
        }
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: style.mute,
                ..TextFormat::default()
            },
        );
    };
    if let Some(lead) = &cell.lead {
        part(lead);
    }
    part(&cell.text);
    if let Some(note) = &cell.note {
        part(note);
    }
    ui.add(Label::new(WidgetText::from(job)).selectable(false));
}

/// A cell's text as the table draws it, for measuring the copy button's place.
fn cell_widget(ui: &Ui, cell: &Cell, style: &Style) -> WidgetText {
    let font = TextStyle::Body.resolve(ui.style());
    let mut job = LayoutJob::default();
    let mut part = |text: &str, color: Color32| {
        if text.is_empty() {
            return;
        }
        if !job.is_empty() {
            job.append(
                " · ",
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color: style.mute,
                    ..TextFormat::default()
                },
            );
        }
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color,
                ..TextFormat::default()
            },
        );
    };
    if let Some(lead) = &cell.lead {
        part(lead, style.mute);
    }
    part(&cell.text, style.text);
    if let Some(note) = &cell.note {
        part(note, style.mute);
    }
    WidgetText::from(job)
}

/// Whether the service charges anything: a card that only caps contracts still has no price.
fn has_charge(card: &RateCard) -> bool {
    card.per_m3.is_some()
        || card.per_jump.is_some()
        || card.per_contract.is_some()
        || card.collateral.is_some()
        || card.minimum.is_some()
}

/// The pinned bar: one line above, the fill in one label and the copy button at its right.
fn routes_footer(
    ui: &mut Ui,
    rect: Rect,
    style: &Style,
    cx: &mut Shared,
    fill: Result<HoldFill, RouteError>,
    chargeable: bool,
) {
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.top() + 0.5,
        Stroke::new(1.0, style.line),
    );
    let inner = rect.shrink2(vec2(14.0, 8.0));
    let fill = fill.ok().filter(|fill| !fill.items.is_empty());
    let lines = fill.as_ref().map(|fill| {
        fill.items
            .iter()
            .map(|item| {
                format!(
                    "{}\t{}",
                    type_name(item.type_id, cx.sde.as_ref(), &mut cx.notices),
                    item.units
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let count = fill.as_ref().map_or(0, |fill| fill.items.len());
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            let job = match &fill {
                Some(fill) => fill_job(fill, style, chargeable),
                None => {
                    let mut job = LayoutJob::default();
                    job.append(
                        "Nothing fits the hold yet.",
                        0.0,
                        TextFormat {
                            font_id: FontId::new(13.0, FontFamily::Proportional),
                            color: style.mute,
                            ..TextFormat::default()
                        },
                    );
                    job
                }
            };
            ui.add(Label::new(WidgetText::from(job)).selectable(false));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if kit::add_enabled_button(
                    ui,
                    style,
                    count > 0,
                    "Copy multibuy",
                    ButtonKind::Primary,
                )
                .clicked()
                    && let Some(text) = &lines
                {
                    ui.ctx().copy_text(text.clone());
                    cx.notices
                        .push(Notice::info(format!("Copied {count} lines for multibuy.")));
                }
            });
        },
    );
}

/// One label with the plain words mute, the counts and money bold, and the profit in its colour.
fn fill_job(fill: &HoldFill, style: &Style, chargeable: bool) -> LayoutJob {
    let plain = FontId::new(13.0, FontFamily::Proportional);
    let bold = FontId::new(13.0, FontFamily::Name(SEMIBOLD.into()));
    let muted = |font: FontId| TextFormat {
        font_id: font,
        color: style.mute,
        ..TextFormat::default()
    };
    let strong = |font: FontId| TextFormat {
        font_id: font,
        color: style.text,
        ..TextFormat::default()
    };
    let whole_m3 = fill
        .volume
        .ten_thousandths()
        .checked_div(10_000)
        .and_then(|whole| u64::try_from(whole).ok())
        .map_or_else(|| "—".to_owned(), grouped);

    let mut job = LayoutJob::default();
    job.append("Fill the hold from the top: ", 0.0, muted(plain.clone()));
    job.append(
        &format!("{} items", fill.items.len()),
        0.0,
        strong(bold.clone()),
    );
    job.append(" · ", 0.0, muted(plain.clone()));
    job.append(&format!("{whole_m3} m³"), 0.0, muted(plain.clone()));
    job.append(" · cost ", 0.0, muted(plain.clone()));
    job.append(
        &format!("{} M", millions(fill.cost)),
        0.0,
        strong(bold.clone()),
    );
    if chargeable {
        job.append(
            &format!(" · freight {} M", millions(fill.freight)),
            0.0,
            muted(plain.clone()),
        );
    }
    job.append(" · profit ", 0.0, muted(plain));
    job.append(
        &format!("{} M", millions(fill.profit)),
        0.0,
        TextFormat {
            font_id: bold,
            color: if fill.profit < Money::ZERO {
                style.neg
            } else {
                style.pos
            },
            ..TextFormat::default()
        },
    );
    job
}

/// Millions of ISK with two decimals, a minus for a loss and no plus for a gain.
pub(super) fn millions(amount: Money) -> String {
    const PER_MILLION: i128 = 10_000_000_000;
    let sign = if amount < Money::ZERO { "-" } else { "" };
    let magnitude = i128::from(amount.ten_thousandths())
        .checked_abs()
        .unwrap_or(i128::MAX);
    let rounded = magnitude.checked_mul(100).and_then(|hundredths| {
        let whole = hundredths.checked_div(PER_MILLION)?;
        let rest = hundredths.checked_rem(PER_MILLION)?;
        if rest.checked_mul(2)? >= PER_MILLION {
            whole.checked_add(1)
        } else {
            Some(whole)
        }
    });
    match rounded.and_then(|value| {
        let whole = value.checked_div(100)?;
        let cents = value.checked_rem(100)?;
        Some(format!("{sign}{whole}.{cents:02}"))
    }) {
        Some(text) => text,
        None => "—".to_owned(),
    }
}

fn columns(from: &str, to: &str, buy_order: bool) -> [TableColumn; 7] {
    [
        TableColumn {
            id: "item",
            label: "Item".to_owned(),
            kind: ColumnKind::Text,
            // A bid cell holds the bid, the units sold a day and the copy button, so it takes
            // 70 px from the item's name; the table keeps its width.
            width: if buy_order { 245.0 } else { 315.0 },
        },
        TableColumn {
            id: "buy",
            label: if buy_order {
                format!("Bid at {from}")
            } else {
                format!("Buy at {from}")
            },
            kind: ColumnKind::Money,
            width: if buy_order { 204.0 } else { 134.0 },
        },
        TableColumn {
            id: "sell",
            label: format!("Sell at {to}"),
            kind: ColumnKind::Money,
            width: 162.0,
        },
        TableColumn {
            id: "net",
            label: "Net/unit".to_owned(),
            kind: ColumnKind::Money,
            width: 92.0,
        },
        TableColumn {
            id: "m3",
            label: "ISK/m³".to_owned(),
            kind: ColumnKind::Money,
            width: 72.0,
        },
        TableColumn {
            id: "run",
            label: "Run: units · ISK".to_owned(),
            kind: ColumnKind::Number,
            width: 174.0,
        },
        TableColumn {
            id: "risk",
            label: "Risk".to_owned(),
            kind: ColumnKind::Number,
            width: 122.0,
        },
    ]
}

/// The short station name: the part before the first dash, bracketed parts dropped. A moon station
/// uses arabic numbers, as `Jita IV - Moon 4 - …` becomes `Jita 4-4`.
pub(super) fn short_station(name: &str) -> String {
    let unbracketed = without_brackets(name);
    let words: Vec<&str> = unbracketed.split_whitespace().collect();
    let plain = words.join(" ");
    let parts: Vec<&str> = plain.split(" - ").collect();
    let first = parts.first().copied().unwrap_or("");
    if let Some(moon) = parts.get(1).and_then(|part| part.strip_prefix("Moon "))
        && let Some((head, numeral)) = first.rsplit_once(' ')
        && let Some(planet) = roman(numeral)
    {
        return format!("{head} {planet}-{moon}");
    }
    first.to_owned()
}

/// Drops the bracketed parts of a station name, including the spaces around them.
fn without_brackets(name: &str) -> String {
    let mut depth = 0_u32;
    let mut kept = String::new();
    for character in name.chars() {
        match character {
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => kept.push(character),
            _ => {}
        }
    }
    kept
}

/// A roman numeral made of the usual letters, or `None` for anything else.
fn roman(word: &str) -> Option<u32> {
    let digit = |letter| match letter {
        'I' => 1_i32,
        'V' => 5,
        'X' => 10,
        'L' => 50,
        'C' => 100,
        'D' => 500,
        'M' => 1_000,
        _ => 0,
    };
    let mut total = 0_i32;
    let mut previous = 0_i32;
    for letter in word.chars().rev() {
        let value = digit(letter);
        if value == 0 {
            return None;
        }
        if value < previous {
            total -= value;
        } else {
            total += value;
            previous = value;
        }
    }
    u32::try_from(total).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_age_reads_in_whole_units_and_turns_amber_past_its_limit() {
        assert_eq!(header_age(0, 900), ("just now".to_owned(), false));
        assert_eq!(header_age(59, 900), ("just now".to_owned(), false));
        assert_eq!(header_age(120, 900), ("2 min old".to_owned(), false));
        assert_eq!(header_age(1_860, 1_800), ("31 min old".to_owned(), true));
        assert_eq!(header_age(7_200, 900), ("2 h old".to_owned(), true));
        assert_eq!(header_age(-5, 900), ("just now".to_owned(), false));
    }

    #[test]
    fn short_station_names() {
        assert_eq!(
            short_station("Jita IV - Moon 4 - Caldari Navy Assembly Plant"),
            "Jita 4-4"
        );
        assert_eq!(
            short_station("Amarr VIII (Oris) - Emperor Family Academy"),
            "Amarr VIII"
        );
        assert_eq!(
            short_station("Amarr VIII (FromOris) - Emperor Family Academy"),
            "Amarr VIII"
        );
        assert_eq!(
            short_station("Jita IV - Moon 4 - [something] Plant"),
            "Jita 4-4"
        );
    }
}
