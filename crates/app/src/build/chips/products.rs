//! The Products chip and its popover: the plan's products, their quantities, and the item search.

use std::collections::BTreeMap;

use egui::{
    Align, Key, Layout, Response, RichText, Sense, TextWrapMode, Ui, UiBuilder, WidgetInfo,
    WidgetText, WidgetType, pos2, vec2,
};
use mop_core::industry::TypeId;

use crate::Shared;
use crate::build::actions::{Action, Change};
use crate::build::data::{PageData, Product, Shown, count_text};
use crate::build::page::Look;
use crate::build::popover::{self, Chip, Open, Which};
use crate::build::state::{self, parse_quantity};
use crate::kit::controls;
use crate::kit::fmt::{self, Separators};
use crate::kit::{self, ButtonKind};
use crate::theme::{Style, height, space, text, width};

/// The width of a quantity field, in points.
const QUANTITY_WIDTH: f32 = 84.0;
/// The most matches the search reads before dropping items without a recipe.
const SEARCH_LIMIT: usize = 20;
/// The most matches the search shows.
const SHOWN_RESULTS: usize = 8;
/// The error under a quantity field that is not a whole number of 1 or more.
const INVALID_QUANTITY: &str = "Whole number, 1 or more";
/// The placeholder of the product search.
const ADD_PLACEHOLDER: &str = "Add product";

/// What is half typed in the Products popover.
#[derive(Debug, Default)]
pub(crate) struct State {
    open: bool,
    fields: BTreeMap<TypeId, Field>,
    typed: String,
    asked: String,
    found: Vec<(TypeId, String)>,
}

/// The text and error of one product's quantity field.
#[derive(Debug, Default)]
struct Field {
    text: String,
    invalid: bool,
}

/// The chip's value and whether it warns: how many products, or the one product's quantity.
fn value(products: &[Product]) -> (String, bool) {
    let words = match products {
        [one] => format!("× {}", count_text(one.quantity)),
        many => many.len().to_string(),
    };
    (words, false)
}

/// A quantity typed with the player's separators: a whole number of 1 or more, or `None`.
fn quantity_value(text: &str, sep: Separators) -> Option<u64> {
    let whole = fmt::whole(text, sep)?;
    parse_quantity(&whole.to_string())
}

/// The chip and, while open, its product list and item search.
#[expect(
    clippy::too_many_arguments,
    reason = "the page's look, its data, what is open and typed, and what is asked for"
)]
pub(super) fn chip(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    shown: &Shown,
    open: &mut Open,
    state: &mut State,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    let (value, warn) = value(&shown.products);
    let look_of = Chip {
        label: "Products",
        value: &value,
        warn,
        small: false,
    };
    popover::chip(
        ui,
        &look.style,
        open,
        Which::Products,
        look_of,
        width::POPOVER,
        |ui| body(ui, look, data, shown, state, cx, asked),
    );
    if !open.is(Which::Products) {
        *state = State::default();
    }
}

fn body(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    shown: &Shown,
    state: &mut State,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    if !state.open {
        state.open = true;
        state.fields.clear();
        state.typed.clear();
        state.asked.clear();
        state.found.clear();
    }
    state
        .fields
        .retain(|type_id, _| shown.products.iter().any(|p| p.type_id == *type_id));
    for product in &shown.products {
        state
            .fields
            .entry(product.type_id)
            .or_insert_with(|| Field {
                text: fmt::field(&product.quantity.to_string(), look.sep),
                invalid: false,
            });
    }
    let many = shown.products.len() > 1;
    for product in &shown.products {
        let Some(field) = state.fields.get_mut(&product.type_id) else {
            continue;
        };
        row(ui, look, product, field, many, asked);
    }
    popover::separator(ui, &look.style);
    search(ui, look, data, state, cx, asked);
}

/// One product row: its name, its quantity field and, with two or more products, Remove.
fn row(
    ui: &mut Ui,
    look: &Look,
    product: &Product,
    field: &mut Field,
    many: bool,
    asked: &mut Vec<Action>,
) {
    let style = &look.style;
    let row_width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(row_width, height::CONTROL), Sense::hover());
    let inner = rect.shrink2(vec2(space::S, 0.0));
    let mut remove = false;
    let mut field_response: Option<Response> = None;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            if many && kit::add_small_button(ui, style, "Remove", ButtonKind::Plain).clicked() {
                remove = true;
            }
            let label = format!("Quantity {}", product.name);
            let response = controls::text_input(
                ui,
                style,
                &mut field.text,
                &label,
                QUANTITY_WIDTH,
                Align::Max,
            );
            field_response = Some(response);
            let room = ui.available_width().max(0.0);
            let (name_rect, response) =
                ui.allocate_exact_size(vec2(room, height::CONTROL), Sense::hover());
            let font = text::LABEL.font();
            let galley = WidgetText::from(
                RichText::new(&product.name)
                    .font(font.clone())
                    .color(style.text),
            )
            .into_galley(
                ui,
                Some(TextWrapMode::Truncate),
                (room - space::S).max(0.0),
                font,
            );
            let elided = galley.elided;
            let at = pos2(
                name_rect.left(),
                name_rect.center().y - galley.size().y / 2.0,
            );
            ui.painter().galley(at, galley, style.text);
            let response = if elided {
                response.on_hover_text(product.name.as_str())
            } else {
                response
            };
            response.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), product.name.as_str())
            });
        },
    );
    if let Some(response) = field_response {
        let enter = ui.input(|input| input.key_pressed(Key::Enter));
        let commit = response.lost_focus() || (enter && response.has_focus());
        if commit {
            if let Some(quantity) = quantity_value(&field.text, look.sep) {
                field.invalid = false;
                field.text = fmt::field(&quantity.to_string(), look.sep);
                if quantity != product.quantity {
                    asked.push(Action::Plan(Change::Quantity(product.type_id, quantity)));
                }
            } else {
                field.invalid = true;
            }
        }
    }
    if remove {
        asked.push(Action::Plan(Change::RemoveProduct(product.type_id)));
    }
    if field.invalid {
        ui.label(
            RichText::new(INVALID_QUANTITY)
                .font(text::SMALL.font())
                .color(style.neg),
        );
    }
    if product.made > 0 {
        ui.label(
            RichText::new(format!("{} made by jobs", count_text(product.made)))
                .font(text::SMALL.font())
                .color(style.mute),
        );
    }
}

/// The Add product search: its field, its matches and Enter on the first match.
fn search(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    state: &mut State,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    let style = &look.style;
    let response = search_field(ui, style, &mut state.typed, ADD_PLACEHOLDER);
    let trimmed = state.typed.trim().to_owned();
    if trimmed != state.asked {
        state.asked = trimmed;
        state.found.clear();
        if !state.asked.is_empty() {
            let result = cx.sde.as_ref().map(|sde| {
                sde.search(&state.asked, SEARCH_LIMIT)
                    .map_err(|error| error.to_string())
            });
            match result {
                Some(Ok(ids)) => {
                    for id in ids {
                        if state.found.len() >= SHOWN_RESULTS {
                            break;
                        }
                        if data.game.recipes.get(id).is_none() {
                            continue;
                        }
                        let name = state::type_name(id, cx.sde.as_ref(), &mut cx.notices);
                        state.found.push((id, name));
                    }
                }
                Some(Err(error)) => {
                    state::push_error(&mut cx.notices, format!("Could not search items: {error}"));
                }
                None => {}
            }
        }
    }
    let enter = ui.input(|input| input.key_pressed(Key::Enter));
    let mut add = None;
    if enter
        && (response.has_focus() || response.lost_focus())
        && let Some((id, _)) = state.found.first()
    {
        add = Some(*id);
    }
    if add.is_none() {
        for (id, name) in &state.found {
            if popover::option_row(ui, style, name, "", false).clicked() {
                add = Some(*id);
                break;
            }
        }
    }
    if let Some(id) = add {
        asked.push(Action::Plan(Change::AddProduct(id)));
        state.typed.clear();
        state.asked.clear();
        state.found.clear();
    }
}

/// A themed search field with its placeholder when empty.
fn search_field(ui: &mut Ui, style: &Style, typed: &mut String, hint: &str) -> Response {
    let field_width = ui.available_width();
    let current = typed.clone();
    let response = ui.add_sized(
        vec2(field_width, height::CONTROL),
        egui::TextEdit::singleline(typed)
            .hint_text(hint)
            .font(text::BODY.font())
            .text_color(style.text)
            .horizontal_align(Align::Min)
            .vertical_align(Align::Center),
    );
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), hint);
        info.current_text_value = Some(current.clone());
        info
    });
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product(type_id: TypeId, quantity: u64) -> Product {
        Product {
            type_id,
            name: format!("Item {type_id}"),
            quantity,
            made: 0,
        }
    }

    #[test]
    fn the_products_chip_counts_or_shows_the_one_quantity() {
        assert_eq!(value(&[]), ("0".to_owned(), false));
        assert_eq!(value(&[product(34, 9)]), ("× 9".to_owned(), false));
        assert_eq!(value(&[product(34, 1_000)]), ("× 1,000".to_owned(), false));
        assert_eq!(
            value(&[product(34, 1_000), product(35, 25)]),
            ("2".to_owned(), false)
        );
    }

    #[test]
    fn a_quantity_text_is_a_whole_number_of_one_or_more_with_the_players_separators() {
        assert_eq!(quantity_value("9", Separators::CommaDot), Some(9));
        assert_eq!(quantity_value("1,000", Separators::CommaDot), Some(1_000));
        assert_eq!(quantity_value("1.000", Separators::DotComma), Some(1_000));
        assert_eq!(quantity_value("1 000", Separators::SpaceComma), Some(1_000));
        assert_eq!(quantity_value("0", Separators::CommaDot), None);
        assert_eq!(quantity_value("1.5", Separators::CommaDot), None);
        assert_eq!(quantity_value("1,00", Separators::CommaDot), None);
        assert_eq!(quantity_value("-3", Separators::CommaDot), None);
        assert_eq!(quantity_value("", Separators::CommaDot), None);
        assert_eq!(quantity_value("ten", Separators::CommaDot), None);
    }
}
