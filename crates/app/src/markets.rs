//! The Markets page: the route being worked on, and the trade routes its books can make.
//!
//! The books are handed to the page; without any, the table says what will fill it.

use std::collections::BTreeSet;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, FontFamily, FontId, Id, Layout, RichText, Sense, Ui, UiBuilder, WidgetText, vec2,
};
use mop_core::money::Rate;
use mop_store::Density;
use mop_store::FeeSettings;
use mop_store::plans::SellMode;
use mop_store::trade_routes::TradeRouteSetup;

use crate::Shared;
use crate::kit::{self, Header, SheetHeader};
use crate::orders::rows::{age_label, grouped};
use crate::table::Table;
use crate::table::model::{Column as TableColumn, ColumnKind, Direction, Row};
use crate::theme::SEMIBOLD;

pub mod books;

use books::{Book, Resolved};

/// What the routes sheet says before any prices were handed to the page.
pub const EMPTY_ROUTES: &str = "Prices are not loaded yet. Update prices will fill the table.";

/// Draws the Markets page: its header, the setup strip and the full-width routes sheet.
pub fn show(ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let books = books::books(ui);
    let resolved = books::resolve(ui, cx);
    let tax = books::sales_rate(&resolved.fees);
    let (rows, icons) = books::rows(ui, cx, &books, tax);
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
    let oldest = books.iter().map(|book| book.fetched_at).min();
    let sub = oldest.map(|fetched| {
        let age = age_label((cx.clock)().checked_sub(fetched));
        if age.ends_with(" old") {
            format!("order books {age}")
        } else {
            format!("order books {age} old")
        }
    });
    let mut header_style = style;
    header_style.sizes.page_header = 26.0;
    kit::page_header(
        ui,
        &header_style,
        Header {
            title: "Markets",
            sub: sub.as_deref(),
        },
        |_ui| {},
    );
    setup_strip(ui, cx, &books, &resolved, rows.len(), &names);
    ui.add_space(style.sizes.sheet_gap - 8.0);
    routes(
        ui,
        &style,
        cx.density,
        !books.is_empty(),
        &rows,
        &icons,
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
    cx: &Shared,
    books: &[Book],
    resolved: &Resolved,
    count: usize,
    names: &Names<'_>,
) {
    let style = cx.style;
    kit::sheet_body(ui, &style, vec2(14.0, 10.0), |ui| {
        let jumps = books::route_jumps(ui, &resolved.setup, cx);
        route_title(ui, &style, jumps, names, books, count);
        ui.add_space(9.0);
        setting_chips(ui, &style, resolved, names);
    });
}

/// The route's name, its jumps and the count of profitable rows, on one line.
fn route_title(
    ui: &mut Ui,
    style: &crate::theme::Style,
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
fn setting_chips(ui: &mut Ui, style: &crate::theme::Style, resolved: &Resolved, names: &Names<'_>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let setup = &resolved.setup;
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
                "From",
                names.from,
                setup.from_station == defaults.from_station,
                Some(names.from_full),
            ),
            (
                "To",
                names.to,
                setup.to_station == defaults.to_station,
                Some(names.to_full),
            ),
            ("Cargo", cargo.as_str(), setup.cargo == defaults.cargo, None),
            (
                "Budget",
                budget.as_str(),
                setup.budget == defaults.budget,
                None,
            ),
            (
                "Sell",
                match setup.sell_mode {
                    SellMode::BuyOrders => "into buy orders",
                    SellMode::SellOrder => "list and wait",
                },
                setup.sell_mode == defaults.sell_mode,
                None,
            ),
            (
                "Margin",
                margin.as_str(),
                setup.min_margin == defaults.min_margin,
                None,
            ),
            (
                "Taxes",
                taxes.as_str(),
                resolved.fees == FeeSettings::default(),
                None,
            ),
            (
                "Freight",
                resolved.freight_name().unwrap_or("I fly it myself"),
                setup.service == defaults.service,
                None,
            ),
        ];
        for (label, value, assumed, hover) in chips {
            let response = kit::setting_chip(ui, style, label, value, assumed);
            if let Some(full) = hover
                && full != value
            {
                response.on_hover_text(full);
            }
        }
    });
}

/// The results table, or the one line that says what will fill it.
fn routes(
    ui: &mut Ui,
    style: &crate::theme::Style,
    density: Density,
    has_books: bool,
    rows: &[Row],
    icons: &[u32],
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
            Table::new(Id::new("markets routes"), &columns(names.from, names.to))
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
fn short_station(name: &str) -> String {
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
