//! The Plans chip: the saved plans with their stage and profit, and what can be done with one.

use std::collections::BTreeMap;

use egui::{
    Align, CornerRadius, CursorIcon, Key, Layout, Rect, RichText, Sense, TextWrapMode, Ui,
    UiBuilder, WidgetInfo, WidgetText, WidgetType, pos2, vec2,
};
use mop_core::money::Money;

use super::actions::Action;
use super::data::{Figure, PlanRow, Shown};
use super::page::{BuildPage, Look, shorten};
use super::popover::{self, Chip, Open, Which};
use crate::Shared;
use crate::kit::fmt::{self, Separators};
use crate::kit::{ButtonKind, add_small_button, controls::text_input};
use crate::theme::{Style, height, space, text};

/// The width of the Plans popover, in points.
const PLANS_WIDTH: f32 = 400.0;
/// The width of the profit column at the right of a plan row, in points.
const PROFIT_WIDTH: f32 = 64.0;
/// The width of the gold bar beside the plan on screen, in points.
const PICK_BAR: f32 = 3.0;

/// The rename or the delete question on screen, if any.
#[derive(Debug, Default)]
pub(crate) struct State {
    edit: Edit,
    drag: Option<i64>,
}

/// What one row of links turned into.
#[derive(Debug, Default, PartialEq, Eq)]
enum Edit {
    #[default]
    None,
    Rename {
        id: i64,
        name: String,
    },
    Delete {
        id: i64,
    },
}

/// The profit of every plan while the list is open; empty while it is closed.
pub(crate) fn profits(page: &mut BuildPage, cx: &mut Shared) -> BTreeMap<i64, Figure> {
    if !page.controls.open.is(Which::Plans) {
        return BTreeMap::new();
    }
    let ids: Vec<i64> = page.data.plans.iter().map(|plan| plan.id).collect();
    ids.into_iter()
        .map(|id| (id, page.data.profit(id, cx)))
        .collect()
}

/// Draws the Plans chip and, while open, its list.
#[expect(
    clippy::too_many_arguments,
    reason = "the page's look, the plans and their profit, what is open and typed, and what is asked for"
)]
pub(crate) fn chip(
    ui: &mut Ui,
    look: &Look,
    plans: &[PlanRow],
    shown: &Shown,
    profits: &BTreeMap<i64, Figure>,
    open: &mut Open,
    state: &mut State,
    asked: &mut Vec<Action>,
) {
    if !open.is(Which::Plans) {
        *state = State::default();
    }
    let count = u64::try_from(plans.len())
        .map_or_else(|_| plans.len().to_string(), super::data::count_text);
    let look_of = Chip {
        label: "Plans",
        value: &count,
        warn: false,
        small: false,
    };
    let outcome = popover::chip(
        ui,
        &look.style,
        open,
        Which::Plans,
        look_of,
        PLANS_WIDTH,
        |ui| list(ui, look, plans, shown, profits, state),
    );
    let action = outcome.1.flatten();
    if let Some(action) = action {
        if matches!(
            &action,
            Action::Select(_) | Action::NewPlan(_) | Action::Duplicate(_) | Action::Delete(_)
        ) {
            open.close();
        }
        asked.push(action);
    }
    if !open.is(Which::Plans) {
        *state = State::default();
    }
}

/// The list of plans, the line, and the row of links or the question that replaced it.
#[expect(
    clippy::too_many_lines,
    reason = "one popover body: its rows, their drag and menu, the line and the links row"
)]
fn list(
    ui: &mut Ui,
    look: &Look,
    plans: &[PlanRow],
    shown: &Shown,
    profits: &BTreeMap<i64, Figure>,
    state: &mut State,
) -> Option<Action> {
    let style = &look.style;
    let ids: Vec<i64> = plans.iter().map(|plan| plan.id).collect();
    let mut action = None;
    let mut rows: Vec<(i64, Rect)> = Vec::with_capacity(plans.len());
    for (index, plan) in plans.iter().enumerate() {
        let (rect, response) = ui.allocate_exact_size(
            vec2(ui.available_width(), height::CONTROL),
            Sense::click_and_drag(),
        );
        let picked = plan.id == shown.id;
        if picked {
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, style.sel);
            ui.painter().rect_filled(
                Rect::from_min_size(rect.min, vec2(PICK_BAR, rect.height())),
                CornerRadius::ZERO,
                style.accent,
            );
        } else if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, style.row);
        }
        let (missing_hover, _) = draw_text(ui, style, rect, plan, profits.get(&plan.id), look.sep);
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::SelectableLabel,
                ui.is_enabled(),
                picked,
                plan.name.as_str(),
            )
        });
        let mut tips = Vec::new();
        if plan.reserves {
            tips.push("Reserves stock".to_owned());
        }
        if let Some(hover) = missing_hover {
            tips.push(hover);
        }
        let response = if tips.is_empty() {
            response
        } else {
            response.on_hover_text(tips.join("\n"))
        };
        if response.clicked() {
            action = Some(Action::Select(plan.id));
        }
        let up = index.checked_sub(1).and_then(|at| ids.get(at).copied());
        let down = index.checked_add(1).and_then(|at| ids.get(at).copied());
        response.context_menu(|ui| {
            if menu_item(ui, style, "Move up", up.is_some()) {
                if let Some(target) = up {
                    action = Some(Action::Order(reorder(&ids, plan.id, target)));
                }
                ui.close();
            }
            if menu_item(ui, style, "Move down", down.is_some()) {
                if let Some(target) = down {
                    action = Some(Action::Order(reorder(&ids, plan.id, target)));
                }
                ui.close();
            }
        });
        if response.drag_started() {
            state.drag = Some(plan.id);
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        rows.push((plan.id, rect));
    }
    if let Some(dragged) = state.drag
        && ui.input(|input| input.pointer.any_released())
    {
        let target = ui
            .input(|input| input.pointer.latest_pos())
            .and_then(|pos| {
                rows.iter()
                    .find(|(_, rect)| rect.contains(pos))
                    .map(|(id, _)| *id)
            });
        if let Some(target) = target
            && target != dragged
        {
            action = Some(Action::Order(reorder(&ids, dragged, target)));
        }
        state.drag = None;
    }
    popover::separator(ui, style);
    let edit = std::mem::take(&mut state.edit);
    let edit_action = match edit {
        Edit::None => links_row(ui, style, shown, state),
        Edit::Rename { id, mut name } => {
            let mut result = None;
            let mut keep = true;
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
            let inner = Rect::from_min_max(
                pos2(rect.left() + space::S, rect.top()),
                pos2(rect.right() - space::S, rect.bottom()),
            );
            let mut row = ui.new_child(
                UiBuilder::new()
                    .max_rect(inner)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            row.spacing_mut().item_spacing.x = space::S;
            if add_small_button(&mut row, style, "Cancel", ButtonKind::Plain).clicked() {
                keep = false;
            }
            let save = add_small_button(&mut row, style, "Save", ButtonKind::Plain).clicked();
            let width = row.available_width().max(0.0);
            let field = text_input(&mut row, style, &mut name, "Plan name", width, Align::Min);
            let enter = (field.has_focus() || field.lost_focus())
                && row.input(|input| input.key_pressed(Key::Enter));
            if save || enter {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    keep = true;
                } else {
                    result = Some(Action::Rename(id, trimmed.to_owned()));
                    keep = false;
                }
            }
            if keep {
                state.edit = Edit::Rename { id, name };
            }
            result
        }
        Edit::Delete { id } => {
            let mut result = None;
            let mut keep = true;
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
            let inner = Rect::from_min_max(
                pos2(rect.left() + space::S, rect.top()),
                pos2(rect.right() - space::S, rect.bottom()),
            );
            let mut row = ui.new_child(
                UiBuilder::new()
                    .max_rect(inner)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            row.spacing_mut().item_spacing.x = space::S;
            if add_small_button(&mut row, style, "Cancel", ButtonKind::Plain).clicked() {
                keep = false;
            }
            if add_small_button(&mut row, style, "Delete", ButtonKind::Plain).clicked() {
                result = Some(Action::Delete(id));
                keep = false;
            }
            let width = row.available_width().max(0.0);
            let words = format!("Delete {}?", shown.name);
            row.allocate_ui_with_layout(
                vec2(width, height::CONTROL),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(words)
                                .font(text::LABEL.font())
                                .color(style.text),
                        )
                        .truncate()
                        .selectable(false),
                    );
                },
            );
            if keep {
                state.edit = Edit::Delete { id };
            }
            result
        }
    };
    action.or(edit_action)
}

/// Draws the name, stage and profit of one plan row. Returns the hover for what the profit leaves
/// out and the profit text.
fn draw_text(
    ui: &Ui,
    style: &Style,
    rect: Rect,
    plan: &PlanRow,
    profit: Option<&Figure>,
    sep: Separators,
) -> (Option<String>, String) {
    let font = text::LABEL.font();
    let stage =
        ui.painter()
            .layout_no_wrap(plan.stage.label().to_owned(), font.clone(), style.mute);
    let right = rect.right() - space::S;
    let profit_left = right - PROFIT_WIDTH;
    let stage_right = profit_left - space::S;
    let stage_pos = pos2(
        stage_right - stage.size().x,
        rect.center().y - stage.size().y / 2.0,
    );
    ui.painter()
        .galley(stage_pos, std::sync::Arc::clone(&stage), style.mute);
    let (text, color, hover) = profit_view(profit, sep, style);
    let profit_galley = ui
        .painter()
        .layout_no_wrap(text.clone(), font.clone(), color);
    let profit_pos = pos2(
        right - profit_galley.size().x,
        rect.center().y - profit_galley.size().y / 2.0,
    );
    ui.painter().galley(profit_pos, profit_galley, color);
    let left = rect.left() + space::S;
    let limit = (stage_right - stage.size().x - space::S - left).max(0.0);
    let name = WidgetText::from(
        RichText::new(plan.name.as_str())
            .font(font.clone())
            .color(style.text),
    )
    .into_galley(ui, Some(TextWrapMode::Truncate), limit, font);
    let name_pos = pos2(left, rect.center().y - name.size().y / 2.0);
    ui.painter().galley(name_pos, name, style.text);
    (hover, text)
}

/// A profit as the list shows it: its words, its colour and the hover for what it leaves out.
fn profit_view(
    profit: Option<&Figure>,
    sep: Separators,
    style: &Style,
) -> (String, egui::Color32, Option<String>) {
    let Some(figure) = profit else {
        return (fmt::MISSING.to_owned(), style.mute, None);
    };
    let hover = (!figure.missing.is_empty()).then(|| shorten(&figure.missing).join("\n"));
    let color = if !figure.missing.is_empty() {
        style.stale
    } else {
        match figure.value {
            Some(value) if value > Money::ZERO => style.pos,
            Some(value) if value < Money::ZERO => style.neg,
            Some(_) => style.text,
            None => style.mute,
        }
    };
    let text = figure
        .value
        .map_or_else(|| fmt::MISSING.to_owned(), |value| fmt::short(value, sep));
    (text, color, hover)
}

/// The row of links under the list: a new plan at the left, and what can be done with the plan on
/// screen at the right.
fn links_row(ui: &mut Ui, style: &Style, shown: &Shown, state: &mut State) -> Option<Action> {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::S, rect.top()),
        pos2(rect.right() - space::S, rect.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;
    let mut action = None;
    if popover::link(&mut row, style, "+ Plan").clicked() {
        action = Some(Action::NewPlan(true));
    }
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = space::M;
        if popover::link(ui, style, "Delete").clicked() {
            state.edit = Edit::Delete { id: shown.id };
        }
        if popover::link(ui, style, "Duplicate").clicked() {
            action = Some(Action::Duplicate(shown.id));
        }
        if popover::link(ui, style, "Rename").clicked() {
            state.edit = Edit::Rename {
                id: shown.id,
                name: shown.name.clone(),
            };
        }
    });
    action
}

/// One item of a row's right-click menu.
fn menu_item(ui: &mut Ui, style: &Style, words: &str, enabled: bool) -> bool {
    ui.scope(|ui| {
        if !enabled {
            ui.disable();
        }
        add_small_button(ui, style, words, ButtonKind::Plain).clicked()
    })
    .inner
}

/// The ids after moving `dragged` onto `target`: the dragged plan takes the target's place.
pub(crate) fn reorder(ids: &[i64], dragged: i64, target: i64) -> Vec<i64> {
    if dragged == target || !ids.contains(&dragged) {
        return ids.to_vec();
    }
    let Some(to) = ids.iter().position(|id| *id == target) else {
        return ids.to_vec();
    };
    let mut order: Vec<i64> = ids.iter().copied().filter(|id| *id != dragged).collect();
    let at = to.min(order.len());
    order.insert(at, dragged);
    order
}

#[cfg(test)]
mod tests {
    use super::reorder;

    #[test]
    fn a_dragged_plan_takes_the_targets_place() {
        let ids = [1, 2, 3];
        assert_eq!(reorder(&ids, 1, 3), vec![2, 3, 1]);
        assert_eq!(reorder(&ids, 3, 1), vec![3, 1, 2]);
        assert_eq!(reorder(&ids, 1, 2), vec![2, 1, 3]);
        assert_eq!(reorder(&ids, 2, 3), vec![1, 3, 2]);
    }

    #[test]
    fn reordering_onto_itself_or_a_missing_plan_keeps_the_order() {
        let ids = [1, 2, 3];
        assert_eq!(reorder(&ids, 2, 2), vec![1, 2, 3]);
        assert_eq!(reorder(&ids, 9, 2), vec![1, 2, 3]);
        assert_eq!(reorder(&ids, 2, 9), vec![1, 2, 3]);
        assert_eq!(reorder(&[], 1, 2), Vec::<i64>::new());
    }
}
