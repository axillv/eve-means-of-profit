//! The Buy list card: what is left to buy, what it costs, and Copy multibuy.

use std::cell::Cell as Flag;
use std::collections::{BTreeMap, BTreeSet};

use egui::{
    Align, Color32, Id, Key, Label, Layout, Response, RichText, Sense, Ui, UiBuilder, pos2, vec2,
};
use mop_core::buylist::LinePrice;
use mop_core::industry::TypeId;
use mop_store::Density;

use super::actions::{Action, Change};
use super::buy_list;
use super::data::{BuyRow, Shown, count_text};
use super::page::{Look, shorten};
use super::parts::{NEED_MEANING, header_meanings};
use crate::kit::ButtonKind;
use crate::kit::cards::table_card;
use crate::kit::controls;
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, FooterButton, FooterClicks, Pair, ValueTone};
use crate::kit::notes::{self, DetailLine, DetailReceipt, ValueTone as NoteTone};
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Direction, Row as TableRow, SortKey};
use crate::theme::{Style, height, space, text};

/// The least width of the item column, in points.
const ITEM_WIDTH: f32 = 160.0;
/// The width of the need column, in points.
const NEED_WIDTH: f32 = 92.0;
/// The width of the own column, in points.
const OWN_WIDTH: f32 = 64.0;
/// The width of the buy column, in points.
const BUY_WIDTH: f32 = 92.0;
/// The width of the cost column, in points.
const COST_WIDTH: f32 = 78.0;
/// The height of the table card's footer: its line and its row.
const FOOTER_HEIGHT: f32 = height::CARD_FOOTER + 1.0;
/// The width of the price field of the right-click menu, in points.
const PRICE_FIELD_WIDTH: f32 = 140.0;

/// The price being typed for one line.
#[derive(Debug, Default)]
pub(crate) struct PriceEdit {
    pub(crate) item: Option<TypeId>,
    pub(crate) text: String,
}

/// The tone a cost cell is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CostTone {
    Plain,
    Mute,
    Stale,
    Accent,
}

/// One owned line of a hover receipt.
struct HoverLine {
    label: String,
    value: String,
    tone: NoteTone,
    indent: bool,
}

/// One owned detailed receipt.
struct Receipt {
    title: String,
    subtitle: &'static str,
    lines: Vec<HoverLine>,
    total_label: &'static str,
    total_value: String,
    total_tone: NoteTone,
    source: String,
}

impl Receipt {
    fn show(self, ui: &mut Ui, style: &Style) {
        let lines: Vec<DetailLine<'_>> = self
            .lines
            .iter()
            .map(|line| DetailLine {
                label: line.label.as_str(),
                value: line.value.as_str(),
                tone: line.tone,
                indent: line.indent,
            })
            .collect();
        let total = DetailLine {
            label: self.total_label,
            value: self.total_value.as_str(),
            tone: self.total_tone,
            indent: false,
        };
        notes::detailed_receipt(
            ui,
            style,
            &DetailReceipt {
                title: self.title.as_str(),
                subtitle: Some(self.subtitle),
                lines: &lines,
                total,
                source: self.source.as_str(),
            },
        );
    }
}

/// What the Buy list card draws with.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    look: Look,
    shown: &'a Shown,
}

/// Draws the Buy list card with `left` in its header: the title, or the tabs of a narrow page.
pub(crate) fn card(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    filter: &mut usize,
    price: &mut PriceEdit,
    left: impl FnOnce(&mut Ui),
    asked: &mut Vec<Action>,
) {
    let style = look.style;
    let initial = (*filter).min(1);
    let active = Flag::new(initial);
    let all = shown.buy.len();
    let to_buy = shown.buy.iter().filter(|row| row.buy > 0).count();
    ui.push_id(("build buys card", shown.id), |ui| {
        table_card(
            ui,
            &style,
            left,
            |ui| {
                let segments = [("All", all), ("To buy", to_buy)];
                if let Some(index) = controls::segments(ui, &style, &segments, active.get()) {
                    active.set(index);
                }
            },
            |ui| {
                table_and_footer(ui, look, shown, active.get(), price, asked);
            },
        );
    });
    *filter = active.get();
}

/// The id of the card's table for one plan.
pub(super) fn table_id(plan: i64) -> Id {
    Id::new(("build buys", plan))
}

/// Draws the Buy list table and its footer.
fn table_and_footer(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    filter: usize,
    price: &mut PriceEdit,
    asked: &mut Vec<Action>,
) {
    let style = look.style;
    let sep = look.sep;
    let columns = columns();
    let mut table_rows: Vec<TableRow> = Vec::new();
    let mut by_key: BTreeMap<u64, &BuyRow> = BTreeMap::new();
    for row in shown.buy.iter().filter(|row| filter == 0 || row.buy > 0) {
        let key = u64::from(row.type_id);
        by_key.insert(key, row);
        table_rows.push(TableRow {
            key,
            depth: 0,
            cells: cells(row, sep),
        });
    }
    let table_id = table_id(shown.id);
    // Whether the footer took two rows in the last frame; it is only known once drawn.
    let two_rows_id = Id::new("build buys footer two rows");
    let two_rows = ui
        .data(|data| data.get_temp::<bool>(two_rows_id))
        .unwrap_or(false);
    let footer_height = FOOTER_HEIGHT + if two_rows { height::CARD_FOOTER } else { 0.0 };
    let table_height = (ui.available_height() - footer_height).max(0.0);
    let (table_rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
    let table_rect = table_rect.shrink2(vec2(space::S, 0.0));
    let ctx = Ctx { look: *look, shown };
    let mut clicked: Option<TypeId> = None;
    let mut table_clicked: Option<u64> = None;
    {
        let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            let Some(row) = by_key.get(&key).copied() else {
                return false;
            };
            draw_cell(ui, &ctx, row, column, price, &mut clicked, asked)
        };
        let table = Table::new(table_id, &columns)
            .no_arrows()
            .fill()
            .start(BTreeSet::new(), Some((0, Direction::Ascending)));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(table_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                let response =
                    table.show_with(ui, &style, Density::Sparse, &table_rows, None, &mut draw);
                table_clicked = response.clicked;
            },
        );
    }
    let meanings = [("need", NEED_MEANING)];
    header_meanings(ui, &style, table_id, &columns, &meanings);
    if clicked.is_none()
        && let Some(key) = table_clicked
        && let Some(row) = by_key.get(&key)
    {
        clicked = Some(row.type_id);
    }
    if let Some(type_id) = clicked {
        asked.push(Action::Item(type_id));
    }
    let clicks = footer(ui, look, shown, asked);
    if clicks.two_rows != two_rows {
        ui.data_mut(|data| data.insert_temp(two_rows_id, clicks.two_rows));
        ui.ctx().request_repaint();
    }
}

/// The Buy list table columns.
fn columns() -> Vec<Column> {
    vec![
        column("item", "Item", ColumnKind::Text, ITEM_WIDTH),
        column("need", "Need", ColumnKind::Number, NEED_WIDTH),
        column("own", "Own", ColumnKind::Number, OWN_WIDTH),
        column("buy", "Buy", ColumnKind::Number, BUY_WIDTH),
        column("cost", "Cost", ColumnKind::Money, COST_WIDTH),
    ]
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

/// The cost cell text and its tone.
fn cost_text(row: &BuyRow, sep: Separators) -> (String, CostTone) {
    if row.buy == 0 {
        return (fmt::MISSING.to_owned(), CostTone::Mute);
    }
    match &row.price {
        LinePrice::Thin { .. } | LinePrice::Missing => (fmt::MISSING.to_owned(), CostTone::Stale),
        LinePrice::Priced { .. } => match row.cost {
            Some(cost) => {
                let tone = if row.typed.is_some() {
                    CostTone::Accent
                } else {
                    CostTone::Plain
                };
                (fmt::short(cost, sep), tone)
            }
            None => (fmt::MISSING.to_owned(), CostTone::Stale),
        },
    }
}

fn cost_color(style: &Style, tone: CostTone) -> Color32 {
    match tone {
        CostTone::Plain => style.text,
        CostTone::Mute => style.mute,
        CostTone::Stale => style.stale,
        CostTone::Accent => style.accent,
    }
}

fn cells(row: &BuyRow, sep: Separators) -> Vec<Cell> {
    let count_cell = |value: u64| {
        if value == 0 {
            Cell::int(0, fmt::MISSING)
        } else {
            Cell::int(i128::from(value), count_text(value))
        }
    };
    let (text, _) = cost_text(row, sep);
    let cost_cell = match row.cost {
        Some(cost) if row.buy > 0 => Cell {
            text,
            lead: None,
            note: None,
            plain: cost.to_plain(),
            key: SortKey::Int(i128::from(cost.ten_thousandths())),
        },
        _ => Cell {
            text,
            lead: None,
            note: None,
            plain: String::new(),
            key: SortKey::Missing,
        },
    };
    vec![
        Cell::text(row.name.as_str()),
        Cell::int(i128::from(row.need), count_text(row.need)),
        count_cell(row.own),
        count_cell(row.buy),
        cost_cell,
    ]
}

/// Draws one cell of a row. Returns whether it drew the cell.
fn draw_cell(
    ui: &mut Ui,
    ctx: &Ctx<'_>,
    row: &BuyRow,
    column: &'static str,
    price: &mut PriceEdit,
    clicked: &mut Option<TypeId>,
    asked: &mut Vec<Action>,
) -> bool {
    let look = ctx.look;
    let style = look.style;
    let cell_id = Id::new(("build buys cell", row.type_id, column));
    match column {
        "item" => {
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                *clicked = Some(row.type_id);
            }
            attach_price_menu(&response, look, row, price, asked);
            super::parts::item_name(ui, &style, row.type_id, &row.name);
            true
        }
        "need" => {
            draw_text(ui, &count_text(row.need), style.text);
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                *clicked = Some(row.type_id);
            }
            let response =
                response.on_hover_ui(|ui| notes::explanation(ui, &style, NEED_MEANING, None));
            attach_price_menu(&response, look, row, price, asked);
            true
        }
        "own" => {
            let (text, color) = if row.own == 0 {
                (fmt::MISSING.to_owned(), style.mute)
            } else {
                (count_text(row.own), style.text)
            };
            draw_text(ui, &text, color);
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                *clicked = Some(row.type_id);
            }
            attach_price_menu(&response, look, row, price, asked);
            true
        }
        "buy" => {
            let (text, color) = if row.buy == 0 {
                (fmt::MISSING.to_owned(), style.mute)
            } else {
                (count_text(row.buy), style.text)
            };
            draw_text(ui, &text, color);
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                *clicked = Some(row.type_id);
            }
            let response =
                response.on_hover_ui(|ui| cost_receipt(row, ctx.shown, look).show(ui, &style));
            attach_price_menu(&response, look, row, price, asked);
            true
        }
        "cost" => {
            let (text, tone) = cost_text(row, look.sep);
            draw_text(ui, &text, cost_color(&style, tone));
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                *clicked = Some(row.type_id);
            }
            let response =
                response.on_hover_ui(|ui| cost_receipt(row, ctx.shown, look).show(ui, &style));
            attach_price_menu(&response, look, row, price, asked);
            true
        }
        _ => false,
    }
}

fn draw_text(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(Label::new(RichText::new(text).font(text::BODY.font()).color(color)).selectable(false));
}

/// Attaches the price menu to a cell response.
fn attach_price_menu(
    response: &Response,
    look: Look,
    row: &BuyRow,
    price: &mut PriceEdit,
    asked: &mut Vec<Action>,
) {
    // A click in the field must not close the menu, as it does by default.
    egui::Popup::context_menu(response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| price_menu(ui, look, row, price, asked));
    if response.secondary_clicked() {
        // Each opening starts from the saved price.
        price.item = None;
    }
}

/// The right-click menu: type a price for one unit, set it, or go back to the market price.
fn price_menu(
    ui: &mut Ui,
    look: Look,
    row: &BuyRow,
    price: &mut PriceEdit,
    asked: &mut Vec<Action>,
) {
    let style = look.style;
    let type_id = row.type_id;
    let opened = price.item != Some(type_id);
    if opened {
        price.item = Some(type_id);
        price.text = row.typed.map_or_else(String::new, |manual| {
            fmt::field(&manual.per_unit.to_plain(), look.sep)
        });
    }
    let field = controls::text_input(
        ui,
        &style,
        &mut price.text,
        "Price",
        PRICE_FIELD_WIDTH,
        Align::Min,
    );
    if opened {
        field.request_focus();
    }
    if price.text.is_empty() {
        paint_hint(ui, &style, field.rect, "Price");
    }
    let parsed = buy_list::typed_price(&fmt::typed(&price.text, look.sep));
    if parsed.is_err() {
        ui.label(RichText::new("Not a price").color(style.neg));
    }
    let enter = (field.has_focus() || field.lost_focus())
        && ui.input(|input| input.key_pressed(Key::Enter));
    let mut set = enter;
    let mut market = false;
    ui.horizontal(|ui| {
        if ui.button("Set price").clicked() {
            set = true;
        }
        if row.typed.is_some() && ui.button("Market price").clicked() {
            market = true;
        }
    });
    if market {
        asked.push(Action::Plan(Change::Price(type_id, None)));
        price.item = None;
        price.text.clear();
        ui.close();
        return;
    }
    if set && let Ok(per_unit) = parsed {
        asked.push(Action::Plan(Change::Price(type_id, per_unit)));
        price.item = None;
        price.text.clear();
        ui.close();
    }
}

/// The field's muted placeholder while it is empty.
fn paint_hint(ui: &Ui, style: &Style, rect: egui::Rect, hint: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(hint.to_owned(), text::BODY.font(), style.mute);
    let at = pos2(
        rect.left() + space::S,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(at, galley, style.mute);
}

fn push_line(lines: &mut Vec<HoverLine>, label: impl Into<String>, value: impl Into<String>) {
    lines.push(HoverLine {
        label: label.into(),
        value: value.into(),
        tone: NoteTone::Plain,
        indent: false,
    });
}

fn push_toned(
    lines: &mut Vec<HoverLine>,
    label: impl Into<String>,
    value: impl Into<String>,
    tone: NoteTone,
    indent: bool,
) {
    lines.push(HoverLine {
        label: label.into(),
        value: value.into(),
        tone,
        indent,
    });
}

/// The Cost hover of a row: its unit price, volume and what it leaves out.
fn cost_receipt(row: &BuyRow, shown: &Shown, look: Look) -> Receipt {
    let sep = look.sep;
    let mut lines = Vec::new();
    let unit_price = row.typed.map(|manual| manual.per_unit).or(row.live);
    push_line(
        &mut lines,
        "Price",
        unit_price.map_or_else(|| fmt::MISSING.to_owned(), |price| fmt::isk(price, sep)),
    );
    if row.typed.is_some() {
        push_line(
            &mut lines,
            "Market",
            row.live
                .map_or_else(|| fmt::MISSING.to_owned(), |price| fmt::isk(price, sep)),
        );
        let diff = buy_list::diff_text(row.typed, row.live);
        let diff = if diff.is_empty() {
            fmt::MISSING.to_owned()
        } else {
            diff
        };
        push_line(&mut lines, "Difference", diff);
    }
    push_line(
        &mut lines,
        "Volume",
        row.volume.map_or_else(
            || fmt::MISSING.to_owned(),
            |volume| format!("{} m³", fmt::volume(volume, sep)),
        ),
    );
    if let LinePrice::Thin { available, .. } = &row.price {
        push_toned(
            &mut lines,
            "On market",
            count_text(*available),
            NoteTone::Stale,
            false,
        );
    }
    if let Some(missing) = row.missing {
        push_toned(&mut lines, missing, String::new(), NoteTone::Stale, false);
    }
    let total = row
        .cost
        .map_or_else(|| fmt::MISSING.to_owned(), |cost| fmt::isk(cost, sep));
    let source = match row.typed {
        Some(manual) => format!("Typed {}", crate::stockpiles::ago(look.now, manual.set_at)),
        None => match row.live_at {
            Some(at) => format!(
                "{}, {}",
                super::rule_name(shown.price_rule),
                crate::stockpiles::ago(look.now, at)
            ),
            None => super::rule_name(shown.price_rule).to_owned(),
        },
    };
    Receipt {
        title: row.name.clone(),
        subtitle: "Cost",
        lines,
        total_label: "Cost",
        total_value: total,
        total_tone: NoteTone::Plain,
        source,
    }
}

/// Draws the footer pairs and Copy multibuy button.
fn footer(ui: &mut Ui, look: &Look, shown: &Shown, asked: &mut Vec<Action>) -> FooterClicks {
    let style = &look.style;
    let sep = look.sep;
    let totals = &shown.buy_totals;
    let missing = !totals.missing.is_empty();
    let tone = if missing {
        ValueTone::Stale
    } else {
        ValueTone::Plain
    };
    let missing_hover = missing.then(|| shorten(&totals.missing).join("\n"));
    let volume_text = format!("{} m³", fmt::volume(totals.volume, sep));
    let cost_text = fmt::short(totals.cost, sep);
    let freight_shown = shown.freight.route.is_some();
    let freight_text = fmt::short(totals.freight, sep);
    let freight_hover = freight_shown.then(|| {
        let collateral = format!("Collateral {}", fmt::isk(totals.collateral, sep));
        match &missing_hover {
            Some(lines) => format!("{lines}\n{collateral}"),
            None => collateral,
        }
    });
    let mut pairs = vec![
        Pair {
            label: "Volume",
            value: &volume_text,
            tone,
        },
        Pair {
            label: "Cost",
            value: &cost_text,
            tone,
        },
    ];
    let mut hovers: Vec<Option<&str>> = vec![missing_hover.as_deref(), missing_hover.as_deref()];
    if freight_shown {
        pairs.push(Pair {
            label: "Freight",
            value: &freight_text,
            tone,
        });
        hovers.push(freight_hover.as_deref());
    }
    let lines = totals.lines;
    let primary = FooterButton {
        label: "Copy multibuy",
        kind: ButtonKind::Primary,
        enabled: lines > 0,
        hover: Some("One line per item: name, tab, quantity. Paste into EVE's multibuy window."),
    };
    let clicks = frame::footer_actions(ui, style, &pairs, &hovers, None, Some(primary));
    if clicks.primary && lines > 0 {
        asked.push(Action::Copy(totals.multibuy.clone(), lines));
    }
    clicks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::prices::Manual;
    use crate::kit::fmt::Separators;
    use mop_core::money::Money;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn row(buy: u64, price: LinePrice, cost: Option<Money>, typed: Option<Manual>) -> BuyRow {
        BuyRow {
            type_id: 34,
            name: "Tritanium".to_owned(),
            need: 10,
            own: 0,
            buy,
            price,
            cost,
            volume: None,
            live: None,
            live_at: None,
            typed,
            missing: None,
        }
    }

    #[test]
    fn cost_text_and_tone_follow_the_price_state() {
        let sep = Separators::CommaDot;
        let nothing = row(0, LinePrice::Missing, None, None);
        assert_eq!(
            cost_text(&nothing, sep),
            (fmt::MISSING.to_owned(), CostTone::Mute)
        );

        let thin = row(
            5,
            LinePrice::Thin {
                available: 4,
                total_for_available: isk("10.00"),
                priced_at: 0,
            },
            None,
            None,
        );
        assert_eq!(
            cost_text(&thin, sep),
            (fmt::MISSING.to_owned(), CostTone::Stale)
        );

        let absent = row(5, LinePrice::Missing, None, None);
        assert_eq!(
            cost_text(&absent, sep),
            (fmt::MISSING.to_owned(), CostTone::Stale)
        );

        let cost = isk("12,500,000.00");
        let priced = row(
            10,
            LinePrice::Priced {
                total: cost,
                per_unit: isk("1,250,000.00"),
                priced_at: 0,
            },
            Some(cost),
            None,
        );
        assert_eq!(
            cost_text(&priced, sep),
            (fmt::short(cost, sep), CostTone::Plain)
        );

        let typed = row(
            10,
            LinePrice::Priced {
                total: isk("1,250,000.00"),
                per_unit: isk("125,000.00"),
                priced_at: 0,
            },
            Some(isk("1,250,000.00")),
            Some(Manual {
                per_unit: isk("125,000.00"),
                set_at: 0,
            }),
        );
        assert_eq!(
            cost_text(&typed, sep),
            (fmt::short(isk("1,250,000.00"), sep), CostTone::Accent)
        );
    }
}
