//! The first step of a plan: pick a product and a quantity, or build what a stockpile is short of.

use egui::{
    Align, Area, Id, Key, Layout, Order, Rect, RichText, Sense, TextWrapMode, Ui, WidgetInfo,
    WidgetType, pos2, vec2,
};
use mop_core::industry::TypeId;
use mop_core::plan::PlanProduct;

use super::actions::Action;
use super::data::{self, PageData};
use super::page::{Controls, Look};
use super::popover::{self, Chip, Open, Which};
use super::state::{push_error, type_name};
use crate::Shared;
use crate::kit::cards::form_card_with;
use crate::kit::controls::text_input;
use crate::kit::fmt::{self, Separators};
use crate::kit::{ButtonKind, add_enabled_button, add_small_button};
use crate::stockpiles::StockpilesPage;
use crate::stockpiles::build_short;
use crate::theme::{Style, height, space, text};

/// The width of the grey label column, in points.
const LABEL_WIDTH: f32 = 88.0;
/// The width of the product search field, in points.
const SEARCH_WIDTH: f32 = 360.0;
/// The width of the quantity field, in points.
const QUANTITY_WIDTH: f32 = 96.0;
/// The side padding of the search field's text, in points.
const FIELD_PAD: f32 = 8.0;
/// The side padding of a full-size button, in points.
const BUTTON_PAD: f32 = 12.0;
/// How many items the game data search asks for.
const SEARCH_LIMIT: usize = 30;
/// How many matching items the popup shows.
const MATCHES_SHOWN: usize = 10;

/// What is typed in the first step.
#[derive(Debug)]
pub(crate) struct State {
    search: String,
    product: Option<TypeId>,
    quantity: String,
    /// The text the kept matches were searched for.
    searched: Option<String>,
    matches: Vec<(TypeId, String)>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            search: String::new(),
            product: None,
            quantity: "10".to_owned(),
            searched: None,
            matches: Vec::new(),
        }
    }
}

/// Draws the New plan card.
pub(crate) fn show(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    controls: &mut Controls,
    stockpiles: &mut StockpilesPage,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    stockpiles.data.ensure(cx);
    ensure_selection(stockpiles, cx);
    let Controls {
        open,
        first_step: state,
        ..
    } = controls;
    let mut cancel = false;
    let mut build = false;
    form_card_with(
        ui,
        &look.style,
        "New plan",
        |ui| {
            if !data.plans.is_empty()
                && add_small_button(ui, &look.style, "Cancel", ButtonKind::Plain).clicked()
            {
                cancel = true;
            }
        },
        |ui| {
            rows(
                ui, look, data, open, state, stockpiles, cx, asked, &mut build,
            );
        },
    );
    if cancel {
        asked.push(Action::NewPlan(false));
    }
    if build && let Some(contents) = stockpiles.data.contents.as_ref() {
        let recipes = data.game.recipes.as_ref();
        build_short::clicked(
            &mut stockpiles.built,
            &mut stockpiles.open_plan,
            contents,
            Some(recipes),
            cx,
        );
    }
}

/// Picks the first stockpile when none is selected, so the card has one to show.
fn ensure_selection(stockpiles: &mut StockpilesPage, cx: &mut Shared) {
    let listed: Vec<i64> = stockpiles
        .data
        .groups
        .iter()
        .flat_map(|group| group.stockpiles.iter().map(|row| row.id))
        .collect();
    let Some(first) = listed.first().copied() else {
        return;
    };
    if cx
        .selection
        .stockpile
        .is_none_or(|id| !listed.contains(&id))
    {
        cx.selection.stockpile = Some(first);
        stockpiles.data.ensure(cx);
    }
}

/// The padded rows of the card.
#[expect(
    clippy::too_many_arguments,
    reason = "the card's look and data, what is open and typed, the stockpiles, and what is asked for"
)]
fn rows(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    open: &mut Open,
    state: &mut State,
    stockpiles: &mut StockpilesPage,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
    build: &mut bool,
) {
    let pad = space::L;
    ui.add_space(pad);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(pad);
        let inner = (ui.available_width() - pad).max(0.0);
        ui.vertical(|ui| {
            ui.set_width(inner);
            ui.spacing_mut().item_spacing.y = space::M;
            product_row(ui, look, data, state, cx, asked);
            stockpile_row(ui, look, data, open, stockpiles, cx, build);
        });
    });
    ui.add_space(pad);
}

/// The Product row: the search field, then Quantity and Plan, or those two on a second line.
fn product_row(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    state: &mut State,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    let style = &look.style;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        label_cell(ui, style, "Product");
        let controls_width = ui.available_width();
        let body = text::BODY.font();
        let quantity_word =
            ui.painter()
                .layout_no_wrap("Quantity".to_owned(), body.clone(), style.mute);
        let plan_word = egui::WidgetText::from(RichText::new("Plan").font(body.clone()).strong())
            .into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, body);
        let group_width = space::M
            + quantity_word.size().x
            + space::S
            + QUANTITY_WIDTH
            + space::M
            + plan_word.size().x
            + 2.0 * BUTTON_PAD;
        let one_line = controls_width >= SEARCH_WIDTH + group_width;
        let search_width = if one_line {
            SEARCH_WIDTH
        } else {
            SEARCH_WIDTH.min(controls_width.max(0.0))
        };
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = space::S;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let field = text_input(
                    ui,
                    style,
                    &mut state.search,
                    "Search items",
                    search_width,
                    Align::Min,
                );
                if field.changed() {
                    state.product = None;
                }
                if state.search.is_empty() {
                    paint_hint(ui, style, field.rect, "Search items");
                }
                sync_matches(state, data, cx);
                let enter = (field.has_focus() || field.lost_focus())
                    && ui.input(|input| input.key_pressed(Key::Enter));
                if enter && let Some((id, name)) = state.matches.first().cloned() {
                    pick(state, id, name);
                }
                if !state.search.is_empty()
                    && state.product.is_none()
                    && let Some((id, name)) = matches_popup(ui, look, field.rect, state)
                {
                    pick(state, id, name);
                }
                if one_line {
                    ui.add_space(space::M);
                    quantity_controls(ui, look, state, asked);
                }
            });
            if !one_line {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    quantity_controls(ui, look, state, asked);
                });
            }
        });
    });
}

/// A grey label in the fixed label column.
fn label_cell(ui: &mut Ui, style: &Style, words: &str) {
    ui.allocate_ui_with_layout(
        vec2(LABEL_WIDTH, height::CONTROL),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(LABEL_WIDTH);
            ui.label(
                RichText::new(words)
                    .font(text::BODY.font())
                    .color(style.mute),
            );
        },
    );
}

/// The field's muted placeholder while it is empty.
fn paint_hint(ui: &Ui, style: &Style, rect: Rect, hint: &str) {
    let font = text::BODY.font();
    let galley = ui
        .painter()
        .layout_no_wrap(hint.to_owned(), font, style.mute);
    let at = pos2(
        rect.left() + FIELD_PAD,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(at, galley, style.mute);
}

/// Searches the items only when the text changed, keeping the matches that have a recipe.
fn sync_matches(state: &mut State, data: &PageData, cx: &mut Shared) {
    if state.searched.as_deref() == Some(state.search.as_str()) {
        return;
    }
    state.searched = Some(state.search.clone());
    state.matches.clear();
    if state.search.trim().is_empty() {
        return;
    }
    let found = match cx.sde.as_ref() {
        Some(sde) => sde.search(&state.search, SEARCH_LIMIT),
        None => return,
    };
    let ids = match found {
        Ok(ids) => ids,
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not search the items: {error}"),
            );
            return;
        }
    };
    for id in ids {
        if data.game.recipes.get(id).is_none() {
            continue;
        }
        let name = type_name(id, cx.sde.as_ref(), &mut cx.notices);
        state.matches.push((id, name));
        if state.matches.len() >= MATCHES_SHOWN {
            break;
        }
    }
}

/// Picks a product: the field shows its full name and its matches close.
fn pick(state: &mut State, id: TypeId, name: String) {
    state.product = Some(id);
    state.search = name.clone();
    state.searched = Some(name);
    state.matches.clear();
}

/// The matches under the search field, or the grey row when none has a recipe.
fn matches_popup(ui: &mut Ui, look: &Look, field: Rect, state: &State) -> Option<(TypeId, String)> {
    let style = &look.style;
    let width = field.width();
    let mut picked = None;
    Area::new(Id::new("build product matches"))
        .order(Order::Foreground)
        .constrain(false)
        .fixed_pos(pos2(field.left(), field.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            crate::kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 0.0;
                if state.matches.is_empty() {
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), height::CONTROL),
                        Sense::hover(),
                    );
                    let font = text::LABEL.font();
                    let galley =
                        ui.painter()
                            .layout_no_wrap("No product".to_owned(), font, style.mute);
                    let at = pos2(
                        rect.left() + space::S,
                        rect.center().y - galley.size().y / 2.0,
                    );
                    ui.painter().galley(at, galley, style.mute);
                    response.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), "No product")
                    });
                } else {
                    for (id, name) in &state.matches {
                        if popover::option_row(ui, style, name, "", false).clicked() {
                            picked = Some((*id, name.clone()));
                        }
                    }
                }
            });
        });
    picked
}

/// The Quantity label, its field and the Plan button.
fn quantity_controls(ui: &mut Ui, look: &Look, state: &mut State, asked: &mut Vec<Action>) {
    let style = &look.style;
    ui.spacing_mut().item_spacing.x = 0.0;
    ui.label(
        RichText::new("Quantity")
            .font(text::BODY.font())
            .color(style.mute),
    );
    ui.add_space(space::S);
    let field = text_input(
        ui,
        style,
        &mut state.quantity,
        "Quantity",
        QUANTITY_WIDTH,
        Align::Max,
    );
    ui.add_space(space::M);
    let quantity = quantity_value(&state.quantity, look.sep);
    let enabled = state.product.is_some() && quantity.is_some();
    let clicked = add_enabled_button(ui, style, enabled, "Plan", ButtonKind::Primary).clicked();
    let enter = (field.has_focus() || field.lost_focus())
        && ui.input(|input| input.key_pressed(Key::Enter));
    if enabled
        && (clicked || enter)
        && let (Some(type_id), Some(quantity)) = (state.product, quantity)
    {
        asked.push(Action::Create(PlanProduct { type_id, quantity }));
    }
}

/// The Stockpile row: the stockpile chip, how many items are short and the build button.
fn stockpile_row(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    open: &mut Open,
    stockpiles: &mut StockpilesPage,
    cx: &mut Shared,
    build: &mut bool,
) {
    let style = &look.style;
    let listed: Vec<(i64, String)> = stockpiles
        .data
        .groups
        .iter()
        .flat_map(|group| {
            group
                .stockpiles
                .iter()
                .map(|row| (row.id, row.name.clone()))
        })
        .collect();
    if listed.is_empty() {
        return;
    }
    popover::separator(ui, style);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        label_cell(ui, style, "Stockpile");
        let selected = cx.selection.stockpile;
        let name = listed
            .iter()
            .find(|(id, _)| Some(*id) == selected)
            .map_or("", |(_, name)| name.as_str());
        let look_of = Chip {
            label: "",
            value: name,
            warn: false,
            small: false,
        };
        let chosen = popover::chip(
            ui,
            style,
            open,
            Which::Stockpile,
            look_of,
            crate::theme::width::POPOVER,
            |ui| {
                let mut chosen = None;
                for (id, name) in &listed {
                    if popover::option_row(ui, style, name, "", Some(*id) == selected).clicked() {
                        chosen = Some(*id);
                    }
                }
                chosen
            },
        )
        .1
        .flatten();
        if let Some(id) = chosen {
            cx.selection.stockpile = Some(id);
            stockpiles.data.ensure(cx);
        }
        ui.add_space(space::M);
        // Contents that could not be read are not the same as nothing short.
        let short = stockpiles.data.contents.as_ref().map_or_else(
            || fmt::MISSING.to_owned(),
            |contents| short_words(contents.rows.iter().filter(|row| row.short > 0).count()),
        );
        ui.label(
            RichText::new(short)
                .font(text::BODY.font())
                .color(style.mute),
        );
        ui.add_space(space::M);
        let can_build = stockpiles.data.contents.as_ref().is_some_and(|contents| {
            !build_short::split(&contents.rows, &data.game.recipes)
                .products
                .is_empty()
        });
        if add_enabled_button(
            ui,
            style,
            can_build,
            "Build what is short",
            ButtonKind::Plain,
        )
        .clicked()
        {
            *build = true;
        }
    });
}

/// The quantity a field holds: a whole number of one or more.
fn quantity_value(text: &str, sep: Separators) -> Option<u64> {
    fmt::whole(text, sep).filter(|quantity| *quantity >= 1)
}

/// How many items are short, in words.
fn short_words(count: usize) -> String {
    match count {
        0 => "Nothing short".to_owned(),
        1 => "1 item short".to_owned(),
        n => {
            let text = u64::try_from(n).map_or_else(|_| n.to_string(), data::count_text);
            format!("{text} items short")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{quantity_value, short_words};
    use crate::kit::fmt::Separators::{CommaDot, DotComma, SpaceComma};

    #[test]
    fn a_quantity_is_a_whole_number_of_one_or_more() {
        assert_eq!(quantity_value("10", CommaDot), Some(10));
        assert_eq!(quantity_value("1", CommaDot), Some(1));
        assert_eq!(quantity_value("1,000", CommaDot), Some(1_000));
        assert_eq!(quantity_value("1.000", DotComma), Some(1_000));
        assert_eq!(quantity_value(" 42 ", SpaceComma), Some(42));
        assert_eq!(quantity_value("0", CommaDot), None);
        assert_eq!(quantity_value("", CommaDot), None);
        assert_eq!(quantity_value("1.5", CommaDot), None);
        assert_eq!(quantity_value("-3", CommaDot), None);
        assert_eq!(quantity_value("abc", CommaDot), None);
    }

    #[test]
    fn the_short_count_is_in_words() {
        assert_eq!(short_words(0), "Nothing short");
        assert_eq!(short_words(1), "1 item short");
        assert_eq!(short_words(2), "2 items short");
        assert_eq!(short_words(1_204), "1,204 items short");
    }
}
