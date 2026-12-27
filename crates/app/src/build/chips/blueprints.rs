//! The Blueprints chip and its popover: the ME of every blueprint the plan builds at.

use std::collections::BTreeMap;

use egui::{
    Align, DragValue, Layout, Rect, RichText, Sense, TextWrapMode, Ui, UiBuilder, WidgetInfo,
    WidgetText, WidgetType, pos2, vec2,
};
use mop_core::industry::TypeId;

use crate::build::actions::{Action, Change};
use crate::build::data::Shown;
use crate::build::page::Look;
use crate::build::popover::{self, Chip, Open, Which};
use crate::theme::{height, space, text, width};

/// The width of the ME drag field at the right of a row, in points.
const DRAG_WIDTH: f32 = 88.0;

/// What is being dragged in the Blueprints popover.
#[derive(Debug, Default)]
pub(crate) struct State {
    drafts: BTreeMap<TypeId, u8>,
}

/// The chip's value and whether it warns. It is asked about the products alone: their blueprints are
/// the ones a player picks a plan by, and the parts' are in the list.
fn value(blueprints: &[(TypeId, String, u8)]) -> (String, bool) {
    let mut mes = blueprints.iter().map(|(_, _, me)| *me);
    match mes.next() {
        Some(first) if mes.all(|me| me == first) => (format!("ME {first}"), false),
        _ => ("Mixed".to_owned(), false),
    }
}

/// The Blueprints chip, shown only when the plan builds at least one part.
pub(super) fn chip(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    open: &mut Open,
    state: &mut State,
    asked: &mut Vec<Action>,
) {
    if shown.blueprints.is_empty() {
        if open.is(Which::Blueprints) {
            open.close();
        }
        state.drafts.clear();
        return;
    }
    let products: Vec<_> = shown
        .blueprints
        .iter()
        .filter(|(id, _, _)| shown.products.iter().any(|product| product.type_id == *id))
        .cloned()
        .collect();
    let (value, warn) = value(&products);
    let look_of = Chip {
        label: "Blueprints",
        value: &value,
        warn,
        small: false,
    };
    popover::chip(
        ui,
        &look.style,
        open,
        Which::Blueprints,
        look_of,
        width::POPOVER,
        |ui| body(ui, look, shown, state, asked),
    );
    if !open.is(Which::Blueprints) {
        state.drafts.clear();
    }
}

fn body(ui: &mut Ui, look: &Look, shown: &Shown, state: &mut State, asked: &mut Vec<Action>) {
    state
        .drafts
        .retain(|id, _| shown.blueprints.iter().any(|(type_id, _, _)| type_id == id));
    let style = &look.style;
    for (type_id, name, saved) in &shown.blueprints {
        let row_width = ui.available_width();
        let (_, rect) = ui.allocate_space(vec2(row_width, height::CONTROL));
        let right = Rect::from_min_max(pos2(rect.right() - DRAG_WIDTH, rect.top()), rect.max);
        let left = Rect::from_min_max(
            rect.min,
            pos2((right.left() - space::S).max(rect.left()), rect.bottom()),
        );
        let name_rect = left.shrink2(vec2(space::S, 0.0));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(name_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                let (name_box, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), height::CONTROL),
                    Sense::hover(),
                );
                let font = text::LABEL.font();
                let galley =
                    WidgetText::from(RichText::new(name).font(font.clone()).color(style.text))
                        .into_galley(ui, Some(TextWrapMode::Truncate), name_box.width(), font);
                let elided = galley.elided;
                let at = pos2(name_box.left(), name_box.center().y - galley.size().y / 2.0);
                ui.painter().galley(at, galley, style.text);
                let response = if elided {
                    response.on_hover_text(name.as_str())
                } else {
                    response
                };
                response.widget_info(|| {
                    WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), name.as_str())
                });
            },
        );
        let mut value = state.drafts.get(type_id).copied().unwrap_or(*saved);
        let mut drag_response = None;
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(right)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                let response = ui.add(
                    DragValue::new(&mut value)
                        .range(0..=10)
                        .prefix("ME ")
                        .update_while_editing(false),
                );
                ui.ctx()
                    .accesskit_node_builder(response.id, |builder| {
                        builder.set_label(format!("ME {name}"));
                    })
                    .unwrap_or_default();
                drag_response = Some(response);
            },
        );
        if let Some(response) = drag_response {
            let dragging = response.dragged();
            let stopped = response.drag_stopped();
            let changed = response.changed();
            if dragging || stopped {
                state.drafts.insert(*type_id, value);
            }
            if stopped || (changed && !dragging) {
                state.drafts.remove(type_id);
                if value != *saved {
                    asked.push(Action::Plan(Change::Me(*type_id, value)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blueprint(type_id: TypeId, me: u8) -> (TypeId, String, u8) {
        (type_id, format!("Item {type_id}"), me)
    }

    #[test]
    fn the_blueprints_chip_names_one_me_or_says_mixed() {
        assert_eq!(value(&[blueprint(587, 10)]), ("ME 10".to_owned(), false));
        assert_eq!(
            value(&[blueprint(587, 10), blueprint(588, 10)]),
            ("ME 10".to_owned(), false)
        );
        assert_eq!(
            value(&[blueprint(587, 10), blueprint(588, 4)]),
            ("Mixed".to_owned(), false)
        );
    }
}
