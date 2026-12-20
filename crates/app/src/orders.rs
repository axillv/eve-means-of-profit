//! The Orders page: every market order of the login characters, with how each stands against The
//! Forge's best price. The rows are in `rows.rs`; this file draws the table and its chips.

pub(crate) mod rows;

use std::collections::BTreeMap;

use egui::{Color32, Id, Label, RichText, TextStyle, Ui};

use crate::Shared;
use crate::build::prices::OLD_HOVER;
use crate::build::state::report;
use crate::characters::short_names;
use crate::empty::{self, Fill};
use crate::rail::Page;
use crate::table::model::{Cell, Column, ColumnKind, Row};
use crate::table::{Table, hidden_from_text};
use rows::{Entry, OLD_SECS, STALE_SECS, age_label, expires_text, grouped, utc_text};

/// The table's name for its saved hidden columns: `columns.orders`.
const TABLE: &str = "orders";
/// The setting that keeps the chips: the sides shown, as `sell,buy`.
const CHIPS: &str = "orders.chips";
/// The most characters of a location name the Location column shows; the full name is on hover.
const LOCATION_CHARS: usize = 24;

/// Why the page has no rows and what fills it: no characters, no fetched orders, or fetched orders
/// that hold none.
fn blank(cx: &Shared) -> (&'static str, &'static str, Option<Fill>) {
    let characters = cx.session.characters();
    if characters.is_empty() {
        return (
            "No characters yet.",
            "Orders are fetched from EVE for each character you add.",
            Some(Fill {
                label: "Add character",
                page: Some(Page::Characters),
            }),
        );
    }
    let fetched = characters.iter().any(|character| {
        cx.session
            .character_data(character.id)
            .and_then(|data| data.orders.as_ref())
            .is_some()
    });
    if !fetched {
        return (
            "No orders yet.",
            "Refresh a character on the Characters page to fetch them.",
            Some(Fill {
                label: "Refresh a character",
                page: Some(Page::Characters),
            }),
        );
    }
    (
        "No market orders.",
        "You have none listed right now. Refresh after you place one in EVE.",
        None,
    )
}

#[derive(Debug, Default)]
pub struct OrdersPage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrdersPanel {
    Orders,
}

impl OrdersPanel {
    pub fn title(self) -> &'static str {
        match self {
            Self::Orders => "Orders",
        }
    }
}

/// Which sides the table shows. Both are on until the player turns one off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Chips {
    sell: bool,
    buy: bool,
}

impl Chips {
    fn parse(text: &str) -> Self {
        Self {
            sell: text.split(',').any(|part| part == "sell"),
            buy: text.split(',').any(|part| part == "buy"),
        }
    }

    fn text(self) -> String {
        match (self.sell, self.buy) {
            (true, true) => "sell,buy".to_owned(),
            (true, false) => "sell".to_owned(),
            (false, true) => "buy".to_owned(),
            (false, false) => String::new(),
        }
    }
}

/// Draws the body of the panel of this page.
pub fn show(_page: &mut OrdersPage, panel: OrdersPanel, ui: &mut Ui, cx: &mut Shared) {
    let now = (cx.clock)();
    let all = rows::entries(cx, now);
    if all.is_empty() {
        let (why, what, fill) = blank(cx);
        empty::show(ui, &cx.style, why, what, fill);
        return;
    }
    let chips = chip_row(ui, cx);
    let shown: Vec<&Entry> = all
        .iter()
        .filter(|entry| if entry.sell { chips.sell } else { chips.buy })
        .collect();
    ui.label(RichText::new(rows::footer(&shown)).color(cx.style.mute));

    let mut hidden = hidden_columns(ui, cx);
    let all_columns = columns();
    if column_menu(ui, &all_columns, &mut hidden) {
        ui.data_mut(|data| data.insert_temp(hidden_key(), hidden.clone()));
        cx.save_hidden_columns(TABLE, &hidden);
    }
    let columns: Vec<Column> = all_columns
        .into_iter()
        .filter(|column| !hidden.iter().any(|id| id == column.id))
        .collect();
    let by_key: BTreeMap<u64, &Entry> = shown
        .iter()
        .map(|entry| (order_key(entry.order_id), *entry))
        .collect();
    let table_rows = table_rows(&shown, &columns);
    // The Character cell's short name takes `&mut Shared`, so the closure owns what it draws with.
    let style = cx.style;
    let density = cx.density;
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let Some(entry) = by_key.get(&key).copied() else {
            return false;
        };
        match (column, entry.beaten_by, entry.forge_best) {
            ("character", _, _) => short_names::label(ui, cx, entry.character.as_str()),
            ("location", _, _) => {
                ui.label(rows::short(&entry.location, LOCATION_CHARS))
                    .on_hover_text(&entry.location);
                true
            }
            ("forge", Some(gap), Some(best)) => {
                let text = format!("{} · beaten by {}", best.format_isk(), gap.format_isk());
                beaten_label(ui, style.stale, &text);
                true
            }
            ("age", _, _) => match entry.age {
                Some(age) if age > OLD_SECS => {
                    ui.colored_label(cx.style.stale, age_label(Some(age)))
                        .on_hover_text(OLD_HOVER);
                    true
                }
                Some(age) if age > STALE_SECS => {
                    ui.colored_label(cx.style.stale, age_label(Some(age)));
                    true
                }
                _ => false,
            },
            _ => false,
        }
    };
    let response = Table::new(Id::new(panel.title()), &columns)
        .icons("item", &|key| by_key.get(&key).map(|entry| entry.type_id))
        .show_with(ui, &style, density, &table_rows, None, &mut draw);
    if let Some(key) = response.clicked
        && let Some(entry) = by_key.get(&key).copied()
    {
        cx.selection.item = Some(entry.type_id);
    }
}

/// The table row key of an order: its id as unsigned bits. Positive ids stay below 2^63 and
/// negative ids take the top half, so an id that does not fit `u64` still gets a key that cannot
/// collide with another order's.
fn order_key(order_id: i64) -> u64 {
    order_id.cast_unsigned()
}

/// The table rows of the shown orders, keyed by order id and with cells in `columns` order.
fn table_rows(shown: &[&Entry], columns: &[Column]) -> Vec<Row> {
    shown
        .iter()
        .map(|entry| Row {
            key: order_key(entry.order_id),
            depth: 0,
            cells: cells(entry, columns),
        })
        .collect()
}

/// The Sell and Buy chips: which sides are shown. A change is saved to the settings.
fn chip_row(ui: &mut Ui, cx: &mut Shared) -> Chips {
    let chips = chips(ui, cx);
    let mut sell = chips.sell;
    let mut buy = chips.buy;
    ui.horizontal(|ui| {
        let mut changed = ui.toggle_value(&mut sell, "Sell").changed();
        changed |= ui.toggle_value(&mut buy, "Buy").changed();
        if changed {
            let next = Chips { sell, buy };
            ui.data_mut(|data| data.insert_temp(chips_key(), next));
            if let Err(error) = cx.store.set_setting(CHIPS, &next.text()) {
                report(cx, format!("Could not save the settings: {error}"));
            }
        }
    });
    Chips { sell, buy }
}

/// The columns the table can have. Every one of them can be hidden from the Columns menu.
fn columns() -> Vec<Column> {
    vec![
        column("side", "Side", ColumnKind::Text, 70.0),
        column("item", "Item", ColumnKind::Text, 190.0),
        column("character", "Character", ColumnKind::Text, 110.0),
        column("location", "Location", ColumnKind::Text, 170.0),
        column("price", "Price", ColumnKind::Money, 110.0),
        column("left", "Left", ColumnKind::Number, 80.0),
        column("issued", "Issued", ColumnKind::Text, 120.0),
        column("expires", "Expires", ColumnKind::Number, 90.0),
        column("forge", "Forge best", ColumnKind::Money, 100.0),
        column("age", "Age", ColumnKind::Number, 60.0),
    ]
}

/// The beaten Forge price in its cell. Text too long for the column is cut, and hovering the cut
/// cell shows the whole text; text that fits has no hover of its own.
fn beaten_label(ui: &mut Ui, colour: Color32, text: &str) {
    let font = TextStyle::Body.resolve(ui.style());
    let width = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, colour)
        .size()
        .x;
    let response = ui.add(Label::new(RichText::new(text).color(colour)).truncate());
    if width > ui.available_width() {
        response.on_hover_text(text);
    }
}

/// The cells of one order in `columns` order, looked up by column id. A column with no cell
/// shows a missing value.
fn cells(entry: &Entry, columns: &[Column]) -> Vec<Cell> {
    let side = match (entry.sell, entry.corporation) {
        (true, false) => "Sell",
        (true, true) => "Sell (corp)",
        (false, false) => "Buy",
        (false, true) => "Buy (corp)",
    };
    let left = format!("{} / {}", grouped(entry.left), grouped(entry.total));
    columns
        .iter()
        .map(|column| match column.id {
            "side" => Cell::text(side),
            "item" => Cell::text(entry.item.as_str()),
            "character" => Cell::text(entry.character.as_str()),
            "location" => Cell::text(entry.location.as_str()),
            "price" => Cell::money(entry.price),
            "left" => Cell::int(i128::from(entry.left), left.as_str()),
            "issued" => issued_cell(entry),
            "expires" => expires_cell(entry),
            "forge" => match entry.forge_best {
                Some(best) => Cell::money(best),
                None => Cell::missing(),
            },
            "age" => match entry.age {
                Some(age) => Cell::int(i128::from(age), age_label(Some(age))),
                None => Cell::missing(),
            },
            _ => Cell::missing(),
        })
        .collect()
}

fn issued_cell(entry: &Entry) -> Cell {
    Cell::int(i128::from(entry.issued), utc_text(entry.issued))
}

fn expires_cell(entry: &Entry) -> Cell {
    match entry.expires_in {
        Some(seconds) => Cell::int(i128::from(seconds), expires_text(Some(seconds))),
        None => Cell::missing(),
    }
}

/// The chips of this session: the saved setting on the first frame, then the frame memory.
fn chips(ui: &Ui, cx: &mut Shared) -> Chips {
    if let Some(chips) = ui.data(|data| data.get_temp::<Chips>(chips_key())) {
        return chips;
    }
    let chips = match cx.store.setting(CHIPS) {
        Ok(Some(text)) => Chips::parse(&text),
        Ok(None) => Chips {
            sell: true,
            buy: true,
        },
        Err(error) => {
            report(cx, format!("Could not read the settings: {error}"));
            Chips {
                sell: true,
                buy: true,
            }
        }
    };
    ui.data_mut(|data| data.insert_temp(chips_key(), chips));
    chips
}

fn chips_key() -> Id {
    Id::new("orders chips")
}

/// The hidden columns of this session: the saved setting on the first frame, then the frame memory.
fn hidden_columns(ui: &Ui, cx: &mut Shared) -> Vec<String> {
    if let Some(hidden) = ui.data(|data| data.get_temp::<Vec<String>>(hidden_key())) {
        return hidden;
    }
    let hidden = match cx.store.setting(&format!("columns.{TABLE}")) {
        Ok(Some(text)) => hidden_from_text(&text),
        Ok(None) => Vec::new(),
        Err(error) => {
            report(cx, format!("Could not read the settings: {error}"));
            Vec::new()
        }
    };
    ui.data_mut(|data| data.insert_temp(hidden_key(), hidden.clone()));
    hidden
}

fn hidden_key() -> Id {
    Id::new("orders hidden columns")
}

/// The Columns menu: a tick per column. Returns whether a tick changed.
fn column_menu(ui: &mut Ui, all: &[Column], hidden: &mut Vec<String>) -> bool {
    let mut changed = false;
    ui.menu_button("Columns", |ui| {
        for column in all {
            let mut shown = !hidden.iter().any(|id| id == column.id);
            if ui.checkbox(&mut shown, column.label.as_str()).changed() {
                changed = true;
                if shown {
                    hidden.retain(|id| id != column.id);
                } else {
                    hidden.push(column.id.to_owned());
                }
            }
        }
    });
    changed
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use mop_core::money::Money;

    use super::*;
    use crate::table::model::{cell_values, changed_cells};

    fn sample_order(order_id: i64, item: &str, price: Money) -> Entry {
        Entry {
            order_id,
            type_id: 11_688,
            sell: true,
            corporation: false,
            item: item.to_owned(),
            character: "Main".to_owned(),
            location: "Jita IV - Moon 4 - Caldari Navy Assembly Plant".to_owned(),
            price,
            left: 100,
            total: 200,
            issued: 900_000,
            expires_in: Some(260_000),
            escrow: None,
            forge_best: Some(Money::from_ten_thousandths(612_000_000)),
            beaten_by: Some(Money::from_ten_thousandths(3_000_000)),
            age: Some(120),
        }
    }

    #[test]
    fn hiding_columns_keeps_each_cell_under_its_own_header() {
        let entry = sample_order(11, "Tritanium", Money::from_ten_thousandths(615_000_000));
        let all = columns();
        let full = cells(&entry, &all);
        let check = |hidden_columns: &[Column]| {
            let shown = cells(&entry, hidden_columns);
            assert_eq!(shown.len(), hidden_columns.len());
            for (column, cell) in hidden_columns.iter().zip(&shown) {
                let full_at = all
                    .iter()
                    .position(|full_column| full_column.id == column.id)
                    .unwrap();
                assert_eq!(cell, &full[full_at], "the cell under {}", column.label);
            }
            shown
        };

        let without_side: Vec<Column> = all
            .iter()
            .filter(|column| column.id != "side")
            .cloned()
            .collect();
        let shown = check(&without_side);
        let item_at = without_side
            .iter()
            .position(|column| column.id == "item")
            .unwrap();
        assert_eq!(shown[item_at].text, entry.item);
        let price_at = without_side
            .iter()
            .position(|column| column.id == "price")
            .unwrap();
        assert_eq!(shown[price_at].text, entry.price.format_isk());

        let without_location_and_price: Vec<Column> = all
            .iter()
            .filter(|column| column.id != "location" && column.id != "price")
            .cloned()
            .collect();
        let shown = check(&without_location_and_price);
        let item_at = without_location_and_price
            .iter()
            .position(|column| column.id == "item")
            .unwrap();
        assert_eq!(shown[item_at].text, entry.item);
        let left_at = without_location_and_price
            .iter()
            .position(|column| column.id == "left")
            .unwrap();
        assert_eq!(shown[left_at].text, "100 / 200");

        let mut with_unknown = all;
        with_unknown.push(column("mystery", "Mystery", ColumnKind::Text, 40.0));
        let shown = cells(&entry, &with_unknown);
        assert_eq!(shown.last(), Some(&Cell::missing()));
    }

    #[test]
    fn a_changed_price_stays_marked_on_its_order_when_two_orders_swap_places() {
        let all = columns();
        let first = sample_order(11, "Tritanium", Money::from_ten_thousandths(1_000_000));
        let mut second = sample_order(22, "Tritanium", Money::from_ten_thousandths(2_000_000));
        let before = table_rows(&[&first, &second], &all);
        let seen = cell_values(&before);
        second.price = Money::from_ten_thousandths(2_500_000);
        let after = table_rows(&[&second, &first], &all);
        let changed = changed_cells(&after, &seen);
        let price_position = all.iter().position(|column| column.id == "price").unwrap();
        assert_eq!(
            changed,
            BTreeSet::from([(order_key(second.order_id), price_position)])
        );
        let changed_row = after
            .iter()
            .find(|row| row.key == order_key(second.order_id))
            .unwrap();
        assert_eq!(
            changed_row.cells[price_position].text,
            second.price.format_isk()
        );
        let unchanged_row = after
            .iter()
            .find(|row| row.key == order_key(first.order_id))
            .unwrap();
        assert_eq!(
            unchanged_row.cells[price_position].text,
            first.price.format_isk()
        );
    }
}
