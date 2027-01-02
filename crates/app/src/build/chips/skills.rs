//! The Skills chip and its popover: each T2 item's inventor, its chance, and the receipt behind
//! the chance.

use egui::{
    Align, Layout, Margin, Popup, RichText, Sense, Ui, UiBuilder, WidgetInfo, WidgetType, vec2,
};
use mop_core::industry::TypeId;
use mop_store::PlanInventor;

use crate::build::actions::{Action, Change};
use crate::build::data::{Shown, SkillsChoice, T2ItemChoice, count_text};
use crate::build::invention::InventorSource;
use crate::build::page::Look;
use crate::build::popover::{self, Chip, Open, Which};
use crate::kit::controls::dropdown_field;
use crate::theme::{Style, height, space, text};

/// The width of the Skills popover, in points.
const SKILLS_WIDTH: f32 = 440.0;
/// The width of an item's inventor field, in points.
const INVENTOR_WIDTH: f32 = 148.0;
/// The width of the inventor menu under its field, in points.
const MENU_WIDTH: f32 = 200.0;
/// The width of the chance column, in points.
const CHANCE_WIDTH: f32 = 64.0;
/// The height of one T2 item row, in points.
const ROW_HEIGHT: f32 = 36.0;
/// The least width of the receipt, in points.
const RECEIPT_WIDTH: f32 = 260.0;

/// One choice of an item's inventor picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerChoice {
    /// No row: follow the app default.
    Default,
    /// The Best skilled rule.
    BestSkilled,
    /// A named character.
    Character(u64),
}

/// The chip's value: one name, Best skilled, Typed, or Mixed.
fn value(skills: &SkillsChoice) -> String {
    let Some((first, rest)) = skills.items.split_first() else {
        return "Typed".to_owned();
    };
    let same_character = first.character_id.is_some()
        && rest
            .iter()
            .all(|item| item.character_id == first.character_id);
    if same_character {
        return first.inventor.clone();
    }
    let items = &skills.items;
    if items
        .iter()
        .all(|item| item.source == InventorSource::Typed)
    {
        return "Typed".to_owned();
    }
    if items
        .iter()
        .all(|item| item.source == InventorSource::BestSkilled)
    {
        return "Best skilled".to_owned();
    }
    "Mixed".to_owned()
}

/// The picker's current choice for one item.
fn picker_choice(picked: Option<PlanInventor>) -> PickerChoice {
    match picked {
        None => PickerChoice::Default,
        Some(PlanInventor::BestSkilled) => PickerChoice::BestSkilled,
        Some(PlanInventor::Character(id)) => PickerChoice::Character(id),
    }
}

/// The plan inventor row a picker choice saves, `None` for following the app default.
fn saved_choice(choice: PickerChoice) -> Option<PlanInventor> {
    match choice {
        PickerChoice::Default => None,
        PickerChoice::BestSkilled => Some(PlanInventor::BestSkilled),
        PickerChoice::Character(id) => Some(PlanInventor::Character(id)),
    }
}

/// The options of the inventor picker: Best skilled, Default inventor with the current default,
/// then every named character.
fn picker_options(skills: &SkillsChoice) -> Vec<(PickerChoice, String, String)> {
    let mut options = vec![
        (
            PickerChoice::BestSkilled,
            "Best skilled".to_owned(),
            String::new(),
        ),
        (
            PickerChoice::Default,
            "Default inventor".to_owned(),
            skills.default_detail.clone(),
        ),
    ];
    for (id, name) in &skills.characters {
        options.push((PickerChoice::Character(*id), name.clone(), String::new()));
    }
    options
}

/// The Skills chip, shown only when the plan has T2 parts.
pub(super) fn chip(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    open: &mut Open,
    asked: &mut Vec<Action>,
) {
    if shown.skills.items.is_empty() {
        if open.is(Which::Skills) {
            open.close();
        }
        return;
    }
    let value = value(&shown.skills);
    let look_of = Chip {
        label: "Skills",
        value: &value,
        warn: false,
        small: false,
    };
    let (_, picked) = popover::chip(
        ui,
        &look.style,
        open,
        Which::Skills,
        look_of,
        SKILLS_WIDTH,
        |ui| body(ui, look, &shown.skills),
    );
    if let Some((type_id, inventor)) = picked.flatten() {
        asked.push(Action::Plan(Change::Inventor(type_id, inventor)));
    }
}

fn body(ui: &mut Ui, look: &Look, skills: &SkillsChoice) -> Option<(TypeId, Option<PlanInventor>)> {
    let style = &look.style;
    let total = ui.available_width();
    let gap = space::S;
    let left_width = (total - INVENTOR_WIDTH - CHANCE_WIDTH - 2.0 * gap).max(120.0);
    header(ui, style, left_width, gap);
    let mut picked = None;
    for item in &skills.items {
        if let Some(choice) = row(ui, look, skills, item, left_width, gap) {
            picked = Some((item.type_id, choice));
        }
    }
    picked
}

/// The popover's column headings: T2 items, Inventor and Chance.
fn header(ui: &mut Ui, style: &Style, left_width: f32, gap: f32) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, height::COMPACT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let heading = |ui: &mut Ui, words: &str, hover: &str| {
                ui.label(
                    RichText::new(words)
                        .font(text::SMALL.font())
                        .color(style.mute),
                )
                .on_hover_text(hover);
            };
            ui.allocate_ui_with_layout(
                vec2(left_width, height::COMPACT),
                Layout::left_to_right(Align::Center),
                |ui| heading(ui, "T2 items", "The invented items in this plan."),
            );
            ui.allocate_ui_with_layout(
                vec2(INVENTOR_WIDTH, height::COMPACT),
                Layout::left_to_right(Align::Center),
                |ui| heading(ui, "Inventor", "Who makes each item, from their skill levels."),
            );
            ui.allocate_ui_with_layout(
                vec2(CHANCE_WIDTH, height::COMPACT),
                Layout::right_to_left(Align::Center),
                |ui| {
                    heading(
                        ui,
                        "Chance",
                        "Odds one attempt gives a blueprint copy, from the inventor's skill levels.",
                    );
                },
            );
        },
    );
}

/// One T2 item row: its icon and name ×count, inventor picker field and chance. Returns the
/// inventor choice picked this frame.
fn row(
    ui: &mut Ui,
    look: &Look,
    skills: &SkillsChoice,
    item: &T2ItemChoice,
    left_width: f32,
    gap: f32,
) -> Option<Option<PlanInventor>> {
    let style = &look.style;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
    let left = egui::Rect::from_min_size(rect.min, vec2(left_width, ROW_HEIGHT));
    let inventor_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.left() + left_width + gap,
            rect.center().y - height::CONTROL / 2.0,
        ),
        vec2(INVENTOR_WIDTH, height::CONTROL),
    );
    let chance_rect = egui::Rect::from_min_size(
        egui::pos2(rect.right() - CHANCE_WIDTH, rect.top()),
        vec2(CHANCE_WIDTH, ROW_HEIGHT),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(left)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            crate::table::cell_icon(ui, height::ROW_ROOMY, item.type_id);
            let label = format!("{} ×{}", item.name, count_text(item.quantity));
            let response = ui.add(
                egui::Label::new(
                    RichText::new(&label)
                        .font(text::LABEL.font())
                        .color(style.text),
                )
                .selectable(false),
            );
            response.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), label.clone())
            });
        },
    );
    let mut picked: Option<Option<PlanInventor>> = None;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inventor_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.push_id(("build inventor", item.type_id), |ui| {
                let open = Popup::is_id_open(ui.ctx(), ui.next_auto_id().with("popup"));
                let accessible = format!("Inventor {} {}", item.name, item.inventor);
                let field =
                    dropdown_field(ui, style, &accessible, &item.inventor, INVENTOR_WIDTH, open)
                        .on_hover_text("Whose skills set this item's chance.");
                let current = picker_choice(item.picked);
                Popup::menu(&field)
                    .width(MENU_WIDTH)
                    .gap(space::XS)
                    .show(|ui| {
                        ui.set_min_width(MENU_WIDTH);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (choice, name, detail) in picker_options(skills) {
                            if popover::option_row(ui, style, &name, &detail, choice == current)
                                .clicked()
                                && choice != current
                            {
                                picked = Some(saved_choice(choice));
                            }
                        }
                    });
            });
        },
    );
    let chance_text = item.chance.as_deref().unwrap_or("—");
    let chance_response = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(chance_rect)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                let response = ui.add(
                    egui::Label::new(
                        RichText::new(chance_text)
                            .font(text::LABEL.font())
                            .color(style.text),
                    )
                    .selectable(false)
                    .sense(Sense::hover()),
                );
                response.widget_info(|| {
                    WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), chance_text)
                });
                response
            },
        )
        .inner;
    chance_response.on_hover_ui(|ui| receipt(ui, style, item));
    picked
}

/// The receipt behind a chance: the item and chance, what the chance means, its inventor, source
/// and the three skill levels used.
fn receipt(ui: &mut Ui, style: &Style, item: &T2ItemChoice) {
    egui::Frame::NONE
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(RECEIPT_WIDTH);
            ui.spacing_mut().item_spacing.y = 0.0;
            let title = text::Text {
                semibold: true,
                ..text::BODY
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S;
                ui.label(
                    RichText::new(format!("{} ×{}", item.name, count_text(item.quantity)))
                        .font(title.font())
                        .color(style.text),
                );
                if let Some(chance) = &item.chance {
                    ui.label(
                        RichText::new(chance)
                            .font(text::BODY.font())
                            .color(style.mute),
                    );
                }
            });
            ui.label(
                RichText::new("Chance per attempt")
                    .font(text::BODY.font())
                    .color(style.text),
            );
            ui.add_space(space::S);
            receipt_row(ui, style, "Inventor", &item.inventor);
            receipt_row(ui, style, "Source", item.source.label());
            for (skill, level) in &item.levels {
                receipt_row(ui, style, skill, &level.to_string());
            }
        });
}

/// One line of the chance receipt: its label on the left and its value at the right.
fn receipt_row(ui: &mut Ui, style: &Style, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.set_min_width(RECEIPT_WIDTH);
        ui.label(
            RichText::new(label)
                .font(text::SMALL.font())
                .color(style.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(value)
                    .font(text::SMALL.font())
                    .color(style.text),
            );
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use mop_store::DefaultInventor;

    fn item(
        type_id: TypeId,
        inventor: &str,
        character_id: Option<u64>,
        source: InventorSource,
        picked: Option<PlanInventor>,
    ) -> T2ItemChoice {
        T2ItemChoice {
            type_id,
            name: format!("Item {type_id}"),
            quantity: 10,
            inventor: inventor.to_owned(),
            character_id,
            source,
            picked,
            chance: Some("46.47%".to_owned()),
            levels: Vec::new(),
        }
    }

    fn skills(items: Vec<T2ItemChoice>) -> SkillsChoice {
        SkillsChoice {
            items,
            default_inventor: DefaultInventor::BestSkilled,
            default_detail: "Best skilled".to_owned(),
            characters: vec![(1, "Kessa Dorn".to_owned()), (2, "Tamo Rhul".to_owned())],
        }
    }

    #[test]
    fn the_skills_chip_names_one_character_best_skilled_typed_or_mixed() {
        assert_eq!(
            value(&skills(vec![
                item(1, "Tamo Rhul", Some(2), InventorSource::ItemChoice, None),
                item(2, "Tamo Rhul", Some(2), InventorSource::BestSkilled, None),
            ])),
            "Tamo Rhul"
        );
        assert_eq!(
            value(&skills(vec![
                item(1, "Tamo Rhul", Some(2), InventorSource::BestSkilled, None),
                item(2, "Kessa Dorn", Some(1), InventorSource::BestSkilled, None),
            ])),
            "Best skilled"
        );
        assert_eq!(
            value(&skills(vec![item(
                1,
                "Typed",
                None,
                InventorSource::Typed,
                None
            )])),
            "Typed"
        );
        assert_eq!(
            value(&skills(vec![
                item(1, "Tamo Rhul", Some(2), InventorSource::ItemChoice, None),
                item(2, "Kessa Dorn", Some(1), InventorSource::ItemChoice, None),
            ])),
            "Mixed"
        );
    }

    #[test]
    fn the_picker_offers_best_skilled_the_default_with_its_detail_and_names() {
        let skills = skills(vec![]);
        assert_eq!(
            picker_options(&skills),
            vec![
                (
                    PickerChoice::BestSkilled,
                    "Best skilled".to_owned(),
                    String::new()
                ),
                (
                    PickerChoice::Default,
                    "Default inventor".to_owned(),
                    "Best skilled".to_owned()
                ),
                (
                    PickerChoice::Character(1),
                    "Kessa Dorn".to_owned(),
                    String::new()
                ),
                (
                    PickerChoice::Character(2),
                    "Tamo Rhul".to_owned(),
                    String::new()
                ),
            ]
        );
    }

    #[test]
    fn picker_choices_map_to_the_saved_plan_rows() {
        assert_eq!(picker_choice(None), PickerChoice::Default);
        assert_eq!(
            picker_choice(Some(PlanInventor::BestSkilled)),
            PickerChoice::BestSkilled
        );
        assert_eq!(
            picker_choice(Some(PlanInventor::Character(7))),
            PickerChoice::Character(7)
        );
        assert_eq!(saved_choice(PickerChoice::Default), None);
        assert_eq!(
            saved_choice(PickerChoice::BestSkilled),
            Some(PlanInventor::BestSkilled)
        );
        assert_eq!(
            saved_choice(PickerChoice::Character(7)),
            Some(PlanInventor::Character(7))
        );
    }

    #[test]
    fn choosing_a_named_character_keeps_its_id_in_the_saved_row() {
        let skills = skills(vec![item(
            1,
            "Tamo Rhul",
            Some(2),
            InventorSource::ItemChoice,
            Some(PlanInventor::Character(2)),
        )]);
        assert_eq!(
            picker_choice(skills.items[0].picked),
            PickerChoice::Character(2)
        );
        assert_eq!(
            saved_choice(PickerChoice::Character(2)),
            Some(PlanInventor::Character(2))
        );
    }
}
