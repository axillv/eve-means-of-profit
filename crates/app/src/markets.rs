//! The Markets page: the route being worked on, and the trade routes its books can make.
//!
//! The books are handed to the page; without any, the table says what will fill it.

use std::collections::BTreeSet;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Context, FontFamily, FontId, Id, Label, Layout, Rect, RichText, Sense, Stroke, Ui,
    UiBuilder, WidgetText, vec2,
};
use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::trade_route::{HoldFill, RouteError, RouteInput, fill_hold};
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
use crate::table::model::{Column as TableColumn, ColumnKind, Direction, Row};
use crate::table::{self, Table};
use crate::theme::{SEMIBOLD, Style};

pub mod books;
pub mod menu;
pub mod update;

use books::{Book, Resolved};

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
    let (rows, icons, inputs) = books::rows(cx, &books, &resolved, tax);
    let setup = &resolved.setup;
    let from_full = cx.session.place_label(setup.from_station, cx.sde.as_ref());
    let to_full = cx.session.place_label(setup.to_station, cx.sde.as_ref());
    let from = short_station(&from_full);
    let to = short_station(&to_full);
    let names = Names {
        from: &from,
        to: &to,
        from_full: &from_full,
        to_full: &to_full,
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
    let chips = setup_strip(ui, cx, &books, &resolved, rows.len(), &names);
    menu::show(ui, cx, &books, &inputs, &chips);
    ui.add_space(style.sizes.sheet_gap - 8.0);
    routes(
        ui,
        &style,
        cx.density,
        cx,
        !books.is_empty(),
        &rows,
        &icons,
        &inputs,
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
}

/// The route, its result and the eight settings in one full-width strip.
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

/// The eight settings, wrapped with six point gaps. A chip still holding its default says `assumed`.
/// The returned rects place the one popup under the chip that opened it.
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

/// The results table above a footer that fills one hold, or the one line that says what will fill it.
#[expect(
    clippy::too_many_arguments,
    reason = "the page hands the sheet its style, density, state, books, routes and names"
)]
fn routes(
    ui: &mut Ui,
    style: &Style,
    density: Density,
    cx: &mut Shared,
    has_books: bool,
    rows: &[Row],
    icons: &[u32],
    inputs: &[RouteInput<'_>],
    resolved: &Resolved,
    names: &Names<'_>,
) {
    kit::sheet(
        ui,
        style,
        SheetHeader {
            title: "Trade routes",
            count: Some("sorted by profit per m³"),
        },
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
                    Table::new(routes_id(), &columns(names.from, names.to))
                        .no_arrows()
                        .icons("item", &|key| {
                            // The key is this table's own row index, so it fits a usize.
                            usize::try_from(key)
                                .ok()
                                .and_then(|index| icons.get(index))
                                .copied()
                        })
                        .start(BTreeSet::new(), Some((4, Direction::Descending)))
                        .show(ui, style, density, rows, None);
                },
            );
            let (footer_rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), FOOTER_HEIGHT), Sense::hover());
            ui.spacing_mut().item_spacing.y = spacing;

            // The table has drawn, so its last order is this frame's. The row key is the row index.
            let ordered = match table::shown_order(ui.ctx(), routes_id()) {
                Some(order) => order
                    .iter()
                    .filter_map(|&key| {
                        usize::try_from(key)
                            .ok()
                            .and_then(|index| inputs.get(index))
                            .copied()
                    })
                    .collect(),
                None => inputs.to_vec(),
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

fn columns(from: &str, to: &str) -> [TableColumn; 7] {
    [
        TableColumn {
            id: "item",
            label: "Item".to_owned(),
            kind: ColumnKind::Text,
            width: 315.0,
        },
        TableColumn {
            id: "buy",
            label: format!("Buy at {from}"),
            kind: ColumnKind::Money,
            width: 134.0,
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
