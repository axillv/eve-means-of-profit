//! The Markets page: your trading setup on the left, trade routes on the right.
//!
//! The books are handed to the page; without any, the results card says what will fill it.

use std::collections::BTreeSet;
use std::f32::consts::FRAC_PI_2;

use egui::{
    Color32, CornerRadius, FontId, Id, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind,
    TextWrapMode, Ui, WidgetInfo, WidgetText, WidgetType, pos2, vec2,
};
use mop_core::fees::{npc_broker_rate, sales_tax_rate};
use mop_core::money::Rate;
use mop_store::FeeSettings;
use mop_store::plans::SellMode;
use mop_store::trade_routes::TradeRouteSetup;

use crate::Shared;
use crate::card_page::{self, Card, Column};
use crate::kit::Header;
use crate::table::Table;
use crate::table::model::{Column as TableColumn, ColumnKind, Direction};
use crate::theme::Style;

pub mod books;

/// What the results card says before any prices were handed to the page.
pub const EMPTY_ROUTES: &str = "Prices are not loaded yet. Update prices will fill the table.";
const ASSUMED: &str = "assumed, click to set";
const DEFAULT_SALES: Rate = Rate::from_ppm(75_000);
const DEFAULT_BROKER: Rate = Rate::from_ppm(30_000);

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
        format!("{} margin", percent(setup.min_margin))
    };
    let fees = resolved.fees;
    let sales = sales_tax_rate(fees.accounting).unwrap_or(DEFAULT_SALES);
    let broker = match fees.broker_override {
        Some(rate) => rate,
        None => npc_broker_rate(
            fees.broker_relations,
            fees.faction_standing,
            fees.corporation_standing,
        )
        .unwrap_or(DEFAULT_BROKER),
    };
    let taxes = format!("{} sales · {} broker", percent(sales), percent(broker));
    let freight = match resolved.freight_name() {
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
            chip(ui, &style, &text, default);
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
    let tax = sales_tax_rate(fees.accounting).unwrap_or(DEFAULT_SALES);
    let rows = books::rows(ui, cx, &books, tax);
    if rows.is_empty() {
        ui.label(EMPTY_ROUTES);
        return;
    }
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
            width: 96.0,
        },
        TableColumn {
            id: "buy",
            label: "Buy at".to_owned(),
            kind: ColumnKind::Money,
            width: 48.0,
        },
        TableColumn {
            id: "sell",
            label: "Sell at".to_owned(),
            kind: ColumnKind::Money,
            width: 48.0,
        },
        TableColumn {
            id: "net",
            label: "Net/unit".to_owned(),
            kind: ColumnKind::Money,
            width: 55.0,
        },
        TableColumn {
            id: "m3",
            label: "ISK/m³".to_owned(),
            kind: ColumnKind::Money,
            width: 55.0,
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
            width: 61.0,
        },
    ]
}

/// A small tag, with a dashed outline when the value is only assumed.
fn chip(ui: &mut Ui, style: &Style, text: &str, assumed: bool) {
    let color = if assumed { style.mute } else { style.text };
    let font = FontId::proportional(12.0);
    let galley = WidgetText::from(RichText::new(text).font(font.clone()).color(color)).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        font,
    );
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 14.0, 18.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), text));
    let outline = Stroke::new(1.0, style.tick);
    if assumed {
        for shape in Shape::dashed_line(&round_path(rect, 9.0), outline, 3.0, 2.0) {
            ui.painter().add(shape);
        }
    } else {
        ui.painter().rect(
            rect,
            CornerRadius::same(9),
            Color32::TRANSPARENT,
            outline,
            StrokeKind::Inside,
        );
    }
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
}

/// The corners of a tag's outline, close enough to a nine-point round for a dashed line.
fn round_path(rect: Rect, radius: f32) -> Vec<Pos2> {
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let corners = [
        (pos2(rect.max.x - radius, rect.min.y + radius), -FRAC_PI_2),
        (pos2(rect.max.x - radius, rect.max.y - radius), 0.0),
        (pos2(rect.min.x + radius, rect.max.y - radius), FRAC_PI_2),
        (
            pos2(rect.min.x + radius, rect.min.y + radius),
            FRAC_PI_2 * 2.0,
        ),
    ];
    let mut points = Vec::with_capacity(16);
    for (centre, start) in corners {
        for step in 0..=3_u8 {
            let angle = start + FRAC_PI_2 * (f32::from(step) / 3.0);
            points.push(pos2(
                centre.x + radius * angle.cos(),
                centre.y + radius * angle.sin(),
            ));
        }
    }
    if let Some(&first) = points.first() {
        points.push(first);
    }
    points
}

/// A rate as the Fees panel writes it: two to four decimals, then `%`.
fn percent(rate: Rate) -> String {
    let ppm = rate.ppm();
    let fraction = format!("{:04}", ppm % 10_000);
    let kept = fraction.trim_end_matches('0').len().max(2);
    let digits = fraction.get(..kept).unwrap_or(&fraction);
    format!("{}.{digits}%", ppm / 10_000)
}
