#![cfg(test)]

//! Reads and drives the Build page in tests: the rows of its two tables, their hovers and menus, and
//! the chips with their popovers.

use egui::accesskit::Role;
use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use eve_means_of_profit::App;
use eve_means_of_profit::rail::Page;

/// Which of the two cards a row is looked up in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Card {
    Parts,
    Buy,
}

/// Shows the Build page with the saved plan named `name` on screen.
pub(crate) fn open_plan(harness: &mut Harness<'_, App>, name: &str) {
    harness.state_mut().show_page(Page::Build);
    harness.run_steps(4);
    open_chip(harness, "Plans");
    let row = harness
        .query_all(by().role(Role::Button).label(name))
        .next()
        .or_else(|| harness.query_all_by_label(name).next())
        .unwrap_or_else(|| panic!("no plan named {name:?} in the list"))
        .rect();
    press(harness, row.center(), PointerButton::Primary);
    harness.run_steps(4);
}

/// The left edge of the Buy list card's title: the parts are left of it.
fn split(harness: &Harness<'_, App>) -> f32 {
    harness.get_by_label("Buy list").rect().min.x
}

/// Every text on screen with its place, in drawing order.
fn texts(harness: &Harness<'_, App>) -> Vec<(Rect, String)> {
    harness
        .query_all(by().predicate(|node| node.bounding_box().is_some()))
        .filter_map(|node| {
            let inner = node.accesskit_node();
            let text = inner.label().or_else(|| inner.value())?;
            (!text.is_empty()).then(|| (node.rect(), text))
        })
        .collect()
}

/// Whether a place lies in `card`, under its column header.
fn within(harness: &Harness<'_, App>, card: Card, rect: Rect) -> bool {
    let split = split(harness);
    let header = harness.get_by_label("Buy list").rect().max.y;
    let side = match card {
        Card::Parts => rect.min.x < split - 20.0,
        Card::Buy => rect.min.x >= split - 20.0,
    };
    // The side bar's names can sit level with a row.
    let rail = harness
        .query_all_by_label("Markets")
        .map(|node| node.rect().max.x)
        .reduce(f32::min)
        .unwrap_or(0.0);
    side && rect.min.x > rail && rect.min.y > header
}

/// The texts of the row named `row` in `card`, left to right: the name, then its cells.
pub(crate) fn row(harness: &Harness<'_, App>, card: Card, row: &str) -> Vec<String> {
    cells(harness, card, row)
        .into_iter()
        .map(|(_, text)| text)
        .collect()
}

fn cells(harness: &Harness<'_, App>, card: Card, row: &str) -> Vec<(Rect, String)> {
    let texts = texts(harness);
    let Some(y) = texts
        .iter()
        .find(|(rect, text)| text == row && within(harness, card, *rect))
        .map(|(rect, _)| rect.center().y)
    else {
        return Vec::new();
    };
    let mut found: Vec<(Rect, String)> = Vec::new();
    for (rect, text) in texts {
        // A label can be read from the cell and from its text: one is enough.
        let seen = found
            .iter()
            .any(|(other, had)| *had == text && other.intersects(rect));
        if (rect.center().y - y).abs() < 4.0 && within(harness, card, rect) && !seen {
            found.push((rect, text));
        }
    }
    found.sort_by(|a, b| a.0.min.x.total_cmp(&b.0.min.x));
    found
}

/// Whether `card` shows a row named `name`.
pub(crate) fn has_row(harness: &Harness<'_, App>, card: Card, name: &str) -> bool {
    !cells(harness, card, name).is_empty()
}

/// The place of the row's cell in the column headed `header`.
fn cell_at(harness: &Harness<'_, App>, card: Card, name: &str, header: &str) -> Pos2 {
    let split = split(harness);
    let row = cells(harness, card, name);
    let y = row
        .first()
        .unwrap_or_else(|| panic!("no row {name:?} in {card:?}"))
        .0
        .center()
        .y;
    let x = harness
        .query_all_by_label(header)
        .map(|node| node.rect())
        .find(|rect| (rect.min.x < split - 20.0) == (card == Card::Parts) && rect.max.y < y)
        .unwrap_or_else(|| panic!("no column {header:?} in {card:?}"))
        .center()
        .x;
    egui::pos2(x, y)
}

/// The lines the hover of a cell shows, each a label or a value.
pub(crate) fn hover(
    harness: &mut Harness<'_, App>,
    card: Card,
    name: &str,
    header: &str,
) -> Vec<String> {
    harness.remove_cursor();
    harness.run_steps(3);
    let at = cell_at(harness, card, name, header);
    crate::ui::hover_at(harness, at)
}

/// Left-clicks the cell under `header` of the row named `name` in `card`.
pub(crate) fn click_cell(harness: &mut Harness<'_, App>, card: Card, name: &str, header: &str) {
    harness.remove_cursor();
    harness.run_steps(3);
    let at = cell_at(harness, card, name, header);
    press(harness, at, PointerButton::Primary);
    harness.run_steps(6);
}

/// The lines the hover of the node showing `text` shows.
pub(crate) fn hover_text(harness: &mut Harness<'_, App>, text: &str) -> Vec<String> {
    harness.remove_cursor();
    harness.run_steps(3);
    let at = harness
        .query_all_by_label(text)
        .next()
        .unwrap_or_else(|| panic!("no node labelled {text:?}"))
        .rect()
        .center();
    crate::ui::hover_at(harness, at)
}

/// The top edge of the row named `name` in `card`.
pub(crate) fn row_top(harness: &Harness<'_, App>, card: Card, name: &str) -> f32 {
    cells(harness, card, name)
        .first()
        .unwrap_or_else(|| panic!("no row {name:?} in {card:?}"))
        .0
        .min
        .y
}

/// Clicks the last node labelled `label`.
pub(crate) fn click(harness: &mut Harness<'_, App>, label: &str) {
    let node = harness
        .query_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no node labelled {label:?}"));
    press(harness, node.rect().center(), PointerButton::Primary);
    harness.run_steps(6);
}

/// Opens the chip labelled `chip` and picks the option `option` in its popover.
pub(crate) fn pick(harness: &mut Harness<'_, App>, chip: &str, option: &str) {
    open_chip(harness, chip);
    click(harness, option);
}

/// Types `text` into the field named `name`, replacing what is there.
pub(crate) fn set_field(harness: &mut Harness<'_, App>, name: &str, text: &str) {
    type_in(harness, name, text);
}

/// Replaces the multiline field named `name` with the pasted `text`.
pub(crate) fn paste_into(harness: &mut Harness<'_, App>, name: &str, text: &str) {
    let at = harness
        .query_all(by().predicate(|node| {
            matches!(node.role(), Role::TextInput | Role::MultilineTextInput)
                && node.label().as_deref() == Some(name)
        }))
        .last()
        .unwrap_or_else(|| panic!("no field {name:?}"))
        .rect()
        .center();
    press(harness, at, PointerButton::Primary);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.event(Event::Paste(text.to_owned()));
    harness.run_steps(3);
}

/// The text of the single-line field named `name`.
pub(crate) fn field_text(harness: &Harness<'_, App>, name: &str) -> String {
    harness
        .query_all(by().predicate(|node| {
            matches!(node.role(), Role::TextInput | Role::MultilineTextInput)
                && node.label().as_deref() == Some(name)
        }))
        .last()
        .unwrap_or_else(|| panic!("no field {name:?}"))
        .value()
        .unwrap_or_default()
}

/// Opens the right-click menu of a row and clicks `items` one after the other, as through submenus.
pub(crate) fn menu(harness: &mut Harness<'_, App>, card: Card, name: &str, items: &[&str]) {
    let header = match card {
        Card::Parts => "Need",
        Card::Buy => "Buy",
    };
    let at = cell_at(harness, card, name, header);
    press(harness, at, PointerButton::Secondary);
    for item in items {
        let prefix = format!("{item} ");
        let rect = harness
            .query_all(by().predicate(|node| {
                node.label()
                    .is_some_and(|label| label == *item || label.starts_with(&prefix))
            }))
            .last()
            .unwrap_or_else(|| panic!("no menu item {item:?}"))
            .rect();
        press(harness, rect.center(), PointerButton::Primary);
    }
    harness.run_steps(4);
}

/// Folds or unfolds the row of `type_id` in the parts of the plan on screen.
pub(crate) fn fold(harness: &mut Harness<'_, App>, type_id: u32) {
    let plan = harness.state().build_plan().expect("a plan on screen");
    let table = Id::new(("build parts", plan));
    eve_means_of_profit::table::toggle_row(&harness.ctx, table, u64::from(type_id));
    harness.run_steps(2);
}

/// Folds or unfolds the row named `name` in the parts of the plan on screen.
pub(crate) fn fold_name(harness: &mut Harness<'_, App>, name: &str) {
    let type_id = {
        let shared = harness.state_mut().shared_mut();
        let sde = shared.sde.as_ref().expect("the game data is loaded");
        let ids = sde.search(name, 30).expect("the item search");
        ids.into_iter()
            .find(|id| {
                sde.item(*id)
                    .ok()
                    .flatten()
                    .is_some_and(|item| item.name == name)
            })
            .unwrap_or_else(|| panic!("no item named {name:?}"))
    };
    fold(harness, type_id);
}

/// Unfolds the row named `parent` when `child` is not visible, and checks that it shows.
pub(crate) fn unfold(harness: &mut Harness<'_, App>, parent: &str, child: &str) {
    if !has_row(harness, Card::Parts, child) {
        fold_name(harness, parent);
    }
    assert!(
        has_row(harness, Card::Parts, child),
        "{child:?} shows under {parent:?}"
    );
}

/// Clicks the chip whose label is `label`, whatever its value.
pub(crate) fn open_chip(harness: &mut Harness<'_, App>, label: &str) {
    let at = chip(harness, label).0.center();
    press(harness, at, PointerButton::Primary);
    harness.run_steps(5);
}

/// The value the chip labelled `label` shows.
pub(crate) fn chip_value(harness: &Harness<'_, App>, label: &str) -> String {
    chip(harness, label).1
}

fn chip(harness: &Harness<'_, App>, label: &str) -> (Rect, String) {
    let start = format!("{label} ");
    harness
        .query_all_by_role(Role::Button)
        .find_map(|node| {
            let name = node.accesskit_node().label()?;
            let value = name.strip_prefix(&start)?.to_owned();
            Some((node.rect(), value))
        })
        .unwrap_or_else(|| panic!("no chip {label:?}"))
}

/// Closes the open popover.
pub(crate) fn close(harness: &mut Harness<'_, App>) {
    harness.key_press(Key::Escape);
    harness.run_steps(3);
}

/// Types `text` over what the field named `name` holds, and leaves the field with Enter.
pub(crate) fn enter(harness: &mut Harness<'_, App>, name: &str, text: &str) {
    type_in(harness, name, text);
    harness.key_press(Key::Enter);
    harness.run_steps(4);
}

/// Types `text` over what the field named `name` holds.
pub(crate) fn type_in(harness: &mut Harness<'_, App>, name: &str, text: &str) {
    let at = harness
        .query_all(by().predicate(|node| {
            matches!(node.role(), Role::TextInput | Role::MultilineTextInput)
                && node.label().as_deref() == Some(name)
        }))
        .last()
        .unwrap_or_else(|| panic!("no field {name:?}"))
        .rect()
        .center();
    press(harness, at, PointerButton::Primary);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.event(Event::Text(text.to_owned()));
    harness.run_steps(3);
}

/// The value shown beside a label of the setup card or a footer, such as `Cost`.
pub(crate) fn beside(harness: &Harness<'_, App>, label: &str) -> Vec<String> {
    let texts = texts(harness);
    texts
        .iter()
        .filter(|(_, text)| text == label)
        .filter_map(|(at, _)| {
            texts
                .iter()
                .filter(|(rect, _)| {
                    (rect.center().y - at.center().y).abs() < 4.0 && rect.min.x >= at.max.x
                })
                .min_by(|a, b| a.0.min.x.total_cmp(&b.0.min.x))
                .filter(|(rect, _)| rect.min.x - at.max.x < 16.0)
                .map(|(_, text)| text.clone())
        })
        .collect()
}

/// Presses and releases `button` at a place.
pub(crate) fn press(harness: &mut Harness<'_, App>, pos: Pos2, button: PointerButton) {
    harness.hover_at(pos);
    harness.run_steps(1);
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(1);
    }
    harness.run_steps(2);
}
