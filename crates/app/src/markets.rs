//! The Markets page: your trading setup on the left, trade routes on the right.
//!
//! The books are handed to the page; without any, the results card says what will fill it.

use std::collections::BTreeSet;

use egui::{Id, RichText, Ui, vec2};
use mop_core::money::Rate;
use mop_store::FeeSettings;
use mop_store::plans::SellMode;
use mop_store::trade_routes::TradeRouteSetup;

use crate::Shared;
use crate::card_page::{self, Card, Column};
use crate::kit::{self, Header, Tone};
use crate::table::Table;
use crate::table::model::{Column as TableColumn, ColumnKind, Direction};

pub mod books;

/// What the results card says before any prices were handed to the page.
pub const EMPTY_ROUTES: &str = "Prices are not loaded yet. Update prices will fill the table.";
const ASSUMED: &str = "assumed, click to set";

const CARDS: [Card<'static>; 2] = [
    Card {
        title: "Your setup",
        column: Column::Left,
    },
    Card {
        title: "Trade routes",
        column: Column::Right,
    },
];

/// Draws the Markets page and its two cards.
pub fn show(ui: &mut Ui, cx: &mut Shared) {
    card_page::show(
        ui,
        cx,
        "markets",
        Header {
            title: "Markets",
            sub: None,
        },
        |_ui, _cx| {},
        &CARDS,
        |ui, cx, card| {
            if card.column == Column::Left {
                chips(ui, cx);
            } else {
                routes(ui, cx);
            }
        },
    );
}

/// The eight setup chips. A chip holding a default is dashed, so it reads as an assumption.
fn chips(ui: &mut Ui, cx: &mut Shared) {
    let resolved = books::resolve(ui, cx);
    let setup = resolved.setup;
    let defaults = TradeRouteSetup::default();
    let sde = cx.sde.as_ref();
    let from = cx.session.place_label(setup.from_station, sde);
    let to = cx.session.place_label(setup.to_station, sde);
    let cargo = format!("{} m³", setup.cargo.format_m3());
    let budget = match setup.budget {
        Some(amount) => format!("{} budget", amount.format_isk()),
        None => "no budget limit".to_owned(),
    };
    let sell_style = match setup.sell_mode {
        SellMode::BuyOrders => "into buy orders",
        SellMode::SellOrder => "list and wait",
    }
    .to_owned();
    let margin = if setup.min_margin == Rate::from_ppm(0) {
        "any profit".to_owned()
    } else {
        format!("{}% margin", setup.min_margin.to_percent_string())
    };
    let fees = resolved.fees;
    let taxes = format!(
        "{}% sales · {}% broker",
        books::sales_rate(&fees).to_percent_string(),
        books::broker_rate(&fees).to_percent_string()
    );
    let freight = match resolved.freight_name() {
        Some(name) if resolved.freight_has_no_jumps() => {
            format!("{name} freight · jumps unknown")
        }
        Some(name) => format!("{name} freight"),
        None => "I fly it myself".to_owned(),
    };
    let items = [
        (from, setup.from_station == defaults.from_station),
        (to, setup.to_station == defaults.to_station),
        (cargo, setup.cargo == defaults.cargo),
        (budget, setup.budget == defaults.budget),
        (sell_style, setup.sell_mode == defaults.sell_mode),
        (margin, setup.min_margin == defaults.min_margin),
        (taxes, fees == FeeSettings::default()),
        (freight, setup.service == defaults.service),
    ];
    let assumed = items.iter().any(|(_, default)| *default);
    let style = cx.style;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (text, default) in items {
            if default {
                kit::dashed_tag(ui, &style, &text, Tone::Plain);
            } else {
                kit::tag(ui, &style, &text, Tone::Stage);
            }
        }
    });
    if assumed {
        ui.label(RichText::new(ASSUMED).color(style.mute));
    }
}

/// The results table, or the one line that says what will fill it.
fn routes(ui: &mut Ui, cx: &mut Shared) {
    let books = books::books(ui);
    if books.is_empty() {
        ui.label(EMPTY_ROUTES);
        return;
    }
    let fees = books::resolve(ui, cx).fees;
    let tax = books::sales_rate(&fees);
    let rows = books::rows(ui, cx, &books, tax);
    let columns = columns();
    let style = cx.style;
    let density = cx.density;
    Table::new(Id::new("markets routes"), &columns)
        .start(BTreeSet::new(), Some((4, Direction::Descending)))
        .show(ui, &style, density, &rows, None);
}

fn columns() -> [TableColumn; 7] {
    [
        TableColumn {
            id: "item",
            label: "Item".to_owned(),
            kind: ColumnKind::Text,
            width: 80.0,
        },
        TableColumn {
            id: "buy",
            label: "Buy at".to_owned(),
            kind: ColumnKind::Money,
            width: 42.0,
        },
        TableColumn {
            id: "sell",
            label: "Sell at".to_owned(),
            kind: ColumnKind::Money,
            width: 42.0,
        },
        TableColumn {
            id: "net",
            label: "Net/unit".to_owned(),
            kind: ColumnKind::Money,
            width: 43.0,
        },
        TableColumn {
            id: "m3",
            label: "ISK/m³".to_owned(),
            kind: ColumnKind::Money,
            width: 43.0,
        },
        TableColumn {
            id: "run",
            label: "Run".to_owned(),
            kind: ColumnKind::Number,
            width: 138.0,
        },
        TableColumn {
            id: "risk",
            label: "Risk".to_owned(),
            kind: ColumnKind::Text,
            width: 132.0,
        },
    ]
}
