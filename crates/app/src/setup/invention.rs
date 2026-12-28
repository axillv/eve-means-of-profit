//! The Invention skills panel: the skill levels of the character who invents, and how many
//! attempts to buy. Every T2 plan reads both.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::BTreeMap;

use egui::{Align, Layout, Ui, vec2};
use mop_core::industry::TypeId;
use mop_core::invention::AttemptRule;
use mop_core::money::Rate;
use mop_esi::skills::CharacterSkills;
use mop_sde::invention::InventionSkill;

use super::parts::{after_field, from_right, level_choices, mute, value};
use crate::Shared;
use crate::build::SKILLS_FROM;
use crate::kit::cards::{FormRows, THIN_LABEL, dialog_form_card};
use crate::kit::controls;
use crate::status::Notice;
use crate::theme::{Style, space, text};

/// The words shown in place of the skill cards when the game data is not loaded.
const NO_DATA: &str = "No game data";
/// The words after the attempts choices, when the row has room for them.
const RULE_WORDS: &str = "chance of enough copies";
/// The hover on the attempts choices, in one sentence.
const RULE_HOVER: &str = "Average buys enough attempts for the copies on average, and 90% buys enough that 9 times in 10 you get every copy.";
/// The hover on the row that says every character uses the read invention skills.
const USED_FOR_HOVER: &str = "Skills per character come in a later version.";
/// The labels of the skill levels.
const LEVEL_LABELS: [&str; 6] = ["0", "1", "2", "3", "4", "5"];
/// The width of a dividing line between two level cells, in points.
const CHOICE_DIVIDER: f32 = 1.0;
/// The width of the choices box's two borders together, in points.
const CHOICE_BORDER: f32 = 2.0;
/// The width of a card's two borders together, in points.
const CARD_BORDER: f32 = 2.0;
/// The width under which the two skill cards stack one under the other, in points.
const STACK_WIDTH: f32 = 700.0;

/// The skill list read from the game data, once when the section opens.
#[derive(Debug, Clone)]
enum SkillList {
    /// The invention skills in the game data's order.
    Ready(Vec<InventionSkill>),
    /// The game data is not loaded.
    NoData,
    /// Reading the game data failed.
    Failed(String),
}

/// What the panel keeps between frames: the store was read once, and the choices it holds.
#[derive(Debug, Clone)]
pub(super) struct Panel {
    /// The panel has tried to read the store. A failed read is not tried again each frame.
    tried: bool,
    rule: AttemptRule,
    /// The skill levels that were saved, by T2 product id.
    skills: BTreeMap<TypeId, u8>,
    /// The invention skills from the game data, read once when the section opens.
    game: Option<SkillList>,
    /// The character the read dropdown shows.
    character: Option<u64>,
    /// The read in flight, if one is.
    reading: Option<super::Reading>,
}

impl Panel {
    /// Reads the store and the game data again the next time the section draws.
    pub(super) fn refresh(&mut self) {
        self.tried = false;
        self.game = None;
    }
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            tried: false,
            rule: AttemptRule::Expected,
            skills: BTreeMap::new(),
            game: None,
            character: None,
            reading: None,
        }
    }
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    if !panel.tried {
        load(panel, cx);
    }
    if let Some(answer) = super::take_read(&mut panel.reading, cx) {
        apply_read(panel, cx, answer);
    }
    draw(panel, ui, cx);
}

/// Saves the skills of a good read and says so. A failed save shows one notice and says nothing
/// of a successful read.
fn apply_read(panel: &mut Panel, cx: &mut Shared, answer: super::ReadAnswer) {
    let super::ReadAnswer {
        name,
        skills,
        standings: _,
    } = answer;
    if save_read(panel, cx, &skills) {
        remember_reader(cx, Some(&name));
        cx.notices
            .push(Notice::info(format!("Read invention skills from {name}.")));
    }
}

/// Saves every invention skill of a character read for another page, and says so.
pub(super) fn save_answer(cx: &mut Shared, answer: &super::ReadAnswer) {
    let mut panel = Panel {
        game: Some(skill_list(cx)),
        ..Panel::default()
    };
    if save_read(&mut panel, cx, &answer.skills) {
        remember_reader(cx, Some(&answer.name));
        cx.notices.push(Notice::info(format!(
            "Read invention skills from {}.",
            answer.name
        )));
    }
}

/// Keeps whose skills the saved levels are, or forgets it once a level was set by hand.
fn remember_reader(cx: &mut Shared, name: Option<&str>) {
    let saved = match name {
        Some(name) => cx.store.set_setting(SKILLS_FROM, name),
        None => cx.store.clear_setting(SKILLS_FROM),
    };
    if let Err(error) = saved {
        cx.notices.push(Notice::error(format!(
            "Could not save the invention skills: {error}"
        )));
    }
}

/// Sets every invention skill the panel lists to the character's level, 0 when it was not sent,
/// and saves it. One save error stops the rest. Returns whether every skill was saved.
fn save_read(panel: &mut Panel, cx: &mut Shared, read: &CharacterSkills) -> bool {
    let listed: Vec<TypeId> = match &panel.game {
        Some(SkillList::Ready(list)) => list.iter().map(|skill| skill.type_id).collect(),
        Some(SkillList::Failed(error)) => {
            cx.notices.push(Notice::error(format!(
                "Could not save the invention skills: {error}"
            )));
            return false;
        }
        Some(SkillList::NoData) | None => return false,
    };
    for type_id in listed {
        let level = read.levels.get(&type_id).copied().unwrap_or(0);
        if let Err(error) = cx.store.set_invention_skill(type_id, level) {
            cx.notices.push(Notice::error(format!(
                "Could not save the invention skills: {error}"
            )));
            return false;
        }
        panel.skills.insert(type_id, level);
    }
    true
}

/// Reads the store and the skill list from the game data once. A failed read shows a notice
/// once; the panel keeps the defaults.
fn load(panel: &mut Panel, cx: &mut Shared) {
    panel.tried = true;
    match cx.store.invention_skills() {
        Ok(skills) => panel.skills = skills,
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not load the invention skills: {error}"
        ))),
    }
    match cx.store.attempt_rule() {
        Ok(rule) => panel.rule = rule,
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not load the invention skills: {error}"
        ))),
    }
    panel.game = Some(skill_list(cx));
}

/// The invention skills of the game data.
fn skill_list(cx: &Shared) -> SkillList {
    match cx.sde.as_ref() {
        None => SkillList::NoData,
        Some(sde) => match sde.invention_skills() {
            Ok(skills) => SkillList::Ready(skills),
            Err(error) => SkillList::Failed(error.to_string()),
        },
    }
}

fn draw(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let Panel {
        rule,
        skills,
        game,
        character,
        reading,
        ..
    } = panel;
    let Some(game) = game.as_ref() else {
        return;
    };
    let list = match game {
        SkillList::Ready(list) => list,
        SkillList::NoData => {
            no_data_card(ui, &style, NO_DATA, false);
            return;
        }
        SkillList::Failed(error) => {
            no_data_card(ui, &style, error, true);
            return;
        }
    };

    let mut picked_rule: Option<AttemptRule> = None;
    let mut picked_skill: Option<(TypeId, u8)> = None;
    let current_rule = *rule;
    dialog_form_card(ui, &style, "Invention skills", |rows| {
        super::read_row(rows, character, reading, cx, super::Needs::Skills);
        used_for_row(rows, &style);
        rows.narrow("Attempts", |ui| {
            picked_rule = attempts_choices(ui, &style, current_rule);
        });
    });
    ui.add_space(space::M);

    let (science, encryption) = groups(list);
    let levels: &BTreeMap<TypeId, u8> = skills;
    let available = ui.available_width();
    let science_min = needed_card_width(ui, &style, &science).ceil();
    let encryption_min = needed_card_width(ui, &style, &encryption).ceil();
    let gap = space::M;
    let half = ((available - gap) / 2.0).floor();
    let fits = available >= STACK_WIDTH && science_min + encryption_min + gap <= available;
    if !fits {
        skill_card(ui, &style, "Science", &science, levels, &mut picked_skill);
        ui.add_space(space::M);
        skill_card(
            ui,
            &style,
            "Encryption",
            &encryption,
            levels,
            &mut picked_skill,
        );
    } else {
        let (science_width, encryption_width) = if half >= science_min.max(encryption_min) {
            (half, half)
        } else {
            (science_min, available - gap - science_min)
        };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (title, group, card_width) in [
                ("Science", &science, science_width),
                ("Encryption", &encryption, encryption_width),
            ] {
                ui.allocate_ui_with_layout(
                    vec2(card_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_min_width(card_width);
                        ui.set_max_width(card_width);
                        skill_card(ui, &style, title, group, levels, &mut picked_skill);
                    },
                );
            }
        });
    }

    if let Some(new_rule) = picked_rule
        && new_rule != *rule
    {
        match cx.store.set_attempt_rule(new_rule) {
            Ok(()) => *rule = new_rule,
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the invention skills: {error}"
            ))),
        }
    }
    if let Some((type_id, level)) = picked_skill {
        match cx.store.set_invention_skill(type_id, level) {
            Ok(()) => {
                skills.insert(type_id, level);
                remember_reader(cx, None);
            }
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the invention skills: {error}"
            ))),
        }
    }
}

/// The card that takes the place of the skill rows when the game data cannot supply them.
fn no_data_card(ui: &mut Ui, style: &Style, words: &str, error: bool) {
    dialog_form_card(ui, style, "Invention skills", |rows| {
        rows.narrow("", |ui| {
            if error {
                after_field(ui, style, "", Some(words));
            } else {
                mute(ui, style, words);
            }
        });
    });
}

/// The row that says the invention skills read here are used for every character, with a note on
/// hover over the whole row.
fn used_for_row(rows: &mut FormRows<'_>, style: &Style) {
    rows.narrow("Used for", |ui| {
        value(ui, style, "Every character").on_hover_text(USED_FOR_HOVER);
        let row = ui.max_rect();
        let _row = ui
            .interact(row, ui.id().with("used for"), egui::Sense::hover())
            .on_hover_text(USED_FOR_HOVER);
    });
}

/// The attempts choices, with the grey words after them when the row has room. Returns the rule
/// the player picked this frame.
fn attempts_choices(ui: &mut Ui, style: &Style, rule: AttemptRule) -> Option<AttemptRule> {
    let choices = rule_choices();
    let selected = choices
        .iter()
        .position(|choice| *choice == rule)
        .unwrap_or(0);
    let labels: Vec<String> = choices.iter().map(|&choice| rule_label(choice)).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let mut picked = None;
    let response = ui
        .scope(|ui| {
            if let Some(index) = controls::choices(ui, style, &labels, selected) {
                picked = choices.get(index).copied();
            }
            let needed = space::M
                + ui.painter()
                    .layout_no_wrap(RULE_WORDS.to_owned(), text::BODY.font(), style.mute)
                    .size()
                    .x;
            if ui.available_width() >= needed {
                ui.add_space(space::M);
                mute(ui, style, RULE_WORDS);
            }
        })
        .response;
    let _hover = response.on_hover_text(RULE_HOVER);
    picked
}

/// The width a skill card needs to show its longest name and a full row of level choices.
fn needed_card_width(ui: &Ui, style: &Style, group: &[&InventionSkill]) -> f32 {
    let choices = choices_width(ui, style, &LEVEL_LABELS);
    let font = text::BODY.font();
    let max_label = group
        .iter()
        .map(|skill| {
            ui.painter()
                .layout_no_wrap(display_name(skill).to_owned(), font.clone(), style.text)
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    let label_column = max_label.max(THIN_LABEL);
    space::L * 2.0 + CARD_BORDER + label_column + space::M + choices
}

/// The width `controls::choices` draws `labels` in: it pads every cell and rules a line between
/// them.
fn choices_width(ui: &Ui, style: &Style, labels: &[&str]) -> f32 {
    let font = text::LABEL.font();
    let mut width = CHOICE_BORDER;
    for (index, label) in labels.iter().enumerate() {
        if index > 0 {
            width += CHOICE_DIVIDER;
        }
        let text = ui
            .painter()
            .layout_no_wrap((*label).to_owned(), font.clone(), style.text);
        width += text.size().x + 2.0 * space::M;
    }
    width
}

/// One skill card: each skill of `group` with its name and its levels at the right end.
fn skill_card(
    ui: &mut Ui,
    style: &Style,
    title: &str,
    group: &[&InventionSkill],
    levels: &BTreeMap<TypeId, u8>,
    picked: &mut Option<(TypeId, u8)>,
) {
    dialog_form_card(ui, style, title, |rows| {
        for skill in group {
            let label = display_name(skill);
            let level = levels.get(&skill.type_id).copied().unwrap_or(0);
            let type_id = skill.type_id;
            rows.thin(label, |ui| {
                from_right(ui, |ui| {
                    if let Some(chosen) = level_choices(ui, style, label, level) {
                        *picked = Some((type_id, chosen));
                    }
                });
            });
        }
    });
}

/// The skill's name as the row shows it: encryption skills drop the words Encryption Methods.
fn display_name(skill: &InventionSkill) -> &str {
    if skill.encryption {
        skill
            .name
            .strip_suffix(" Encryption Methods")
            .unwrap_or(&skill.name)
    } else {
        &skill.name
    }
}

/// The attempts rule as its choice shows it.
fn rule_label(rule: AttemptRule) -> String {
    match rule {
        AttemptRule::Expected => "Average".to_owned(),
        AttemptRule::Confidence(rate) => format!("{}%", rate.ppm().div_euclid(10_000)),
    }
}

/// The attempts choices, in their order: average, then the four confidences.
fn rule_choices() -> [AttemptRule; 5] {
    let confidence = |ppm| AttemptRule::Confidence(Rate::from_ppm(ppm));
    [
        AttemptRule::Expected,
        confidence(800_000),
        confidence(900_000),
        confidence(950_000),
        confidence(990_000),
    ]
}

/// The skills split into the science skills and the encryption methods, each in the SDE's order.
fn groups(skills: &[InventionSkill]) -> (Vec<&InventionSkill>, Vec<&InventionSkill>) {
    skills.iter().partition(|skill| !skill.encryption)
}

#[cfg(test)]
mod tests {
    use mop_core::invention::AttemptRule;
    use mop_core::money::Rate;
    use mop_sde::invention::InventionSkill;

    use super::super::SetupPanel;
    use super::{display_name, groups, rule_choices, rule_label};

    fn confidence(ppm: u32) -> AttemptRule {
        AttemptRule::Confidence(Rate::from_ppm(ppm))
    }

    fn skill(type_id: u32, name: &str, encryption: bool) -> InventionSkill {
        InventionSkill {
            type_id,
            name: name.to_owned(),
            encryption,
        }
    }

    #[test]
    fn rules_are_labelled_for_the_choices() {
        assert_eq!(rule_label(AttemptRule::Expected), "Average");
        assert_eq!(rule_label(confidence(800_000)), "80%");
        assert_eq!(rule_label(confidence(900_000)), "90%");
        assert_eq!(rule_label(confidence(950_000)), "95%");
        assert_eq!(rule_label(confidence(990_000)), "99%");
    }

    #[test]
    fn rule_choices_are_average_then_the_four_confidences() {
        assert_eq!(
            rule_choices(),
            [
                AttemptRule::Expected,
                confidence(800_000),
                confidence(900_000),
                confidence(950_000),
                confidence(990_000),
            ]
        );
        assert_eq!(
            rule_choices().map(rule_label),
            [
                "Average".to_owned(),
                "80%".to_owned(),
                "90%".to_owned(),
                "95%".to_owned(),
                "99%".to_owned(),
            ]
        );
    }

    #[test]
    fn encryption_skills_drop_the_methods_suffix() {
        let amarr = skill(1, "Amarr Encryption Methods", true);
        let science = skill(2, "Electronic Engineering", false);
        let caldari = skill(3, "Caldari Encryption Methods", true);
        assert_eq!(display_name(&amarr), "Amarr");
        assert_eq!(display_name(&caldari), "Caldari");
        assert_eq!(display_name(&science), "Electronic Engineering");
        let other = skill(4, "Odd Encryption", true);
        assert_eq!(display_name(&other), "Odd Encryption");
    }

    #[test]
    fn rule_choices_name_each_rule_uniquely() {
        for (index, rule) in rule_choices().into_iter().enumerate() {
            assert_eq!(
                rule_choices().iter().position(|choice| *choice == rule),
                Some(index),
                "{rule:?}"
            );
        }
    }

    #[test]
    fn groups_keep_the_sde_order_in_two_lists() {
        let skills = [
            skill(1, "Electronic Engineering", false),
            skill(2, "Amarr Encryption Methods", true),
            skill(3, "Graviton Physics", false),
            skill(4, "Gallente Encryption Methods", true),
            skill(5, "Mechanical Engineering", false),
            skill(6, "Minmatar Encryption Methods", true),
            skill(7, "Minmatar Starship Engineering", false),
        ];
        let (science, encryption) = groups(&skills);
        let names = |group: Vec<&InventionSkill>| -> Vec<String> {
            group.into_iter().map(|skill| skill.name.clone()).collect()
        };
        assert_eq!(
            names(science),
            [
                "Electronic Engineering",
                "Graviton Physics",
                "Mechanical Engineering",
                "Minmatar Starship Engineering",
            ]
        );
        assert_eq!(
            names(encryption),
            [
                "Amarr Encryption Methods",
                "Gallente Encryption Methods",
                "Minmatar Encryption Methods",
            ]
        );
    }

    #[test]
    fn invention_title_is_new_and_the_others_stay() {
        assert_eq!(SetupPanel::Invention.title(), "Invention skills");
        assert_eq!(SetupPanel::Facilities.title(), "Facilities");
        assert_eq!(SetupPanel::FreightServices.title(), "Freight services");
        assert_eq!(SetupPanel::PriceHistory.title(), "Price history");
        assert_eq!(SetupPanel::PriceRules.title(), "Price rules");
        assert_eq!(SetupPanel::Structures.title(), "Structures");
        assert_eq!(SetupPanel::Fees.title(), "Fees and skills");
        assert_eq!(SetupPanel::Display.title(), "Display");
    }
}
