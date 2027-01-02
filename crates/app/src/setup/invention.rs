//! The Invention skills panel: the skill levels of the character who invents, the default inventor
//! and how many attempts to buy. Every T2 plan reads all three.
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
use mop_sde::invention::InventionSkill;
use mop_store::DefaultInventor;

use super::parts::{self, after_field, from_right, level_choices, mute};
use crate::Shared;
use crate::kit::cards::{THIN_LABEL, dialog_form_card};
use crate::kit::controls;
use crate::status::Notice;
use crate::theme::{Style, space, text};

/// The words shown in place of the skill cards when the game data is not loaded.
const NO_DATA: &str = "No game data";
/// The words after the attempts choices, when the row has room for them.
const RULE_WORDS: &str = "chance of enough copies";
/// The hover on the attempts choices, in one sentence.
const RULE_HOVER: &str = "Average buys enough attempts for the copies on average, and 90% buys enough that 9 times in 10 you get every copy.";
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
    /// The first load has picked the default character.
    started: bool,
    rule: AttemptRule,
    /// The old `invention.skill.*` settings: the Typed fallback and what Typed edits.
    typed_skills: BTreeMap<TypeId, u8>,
    /// The chosen character's own stored skill rows, when it has any.
    own_skills: Option<BTreeMap<TypeId, u8>>,
    /// The app-wide default inventor.
    default_inventor: DefaultInventor,
    /// The last known read names, for a default inventor who is not logged in.
    stored_names: BTreeMap<u64, String>,
    /// The invention skills from the game data, read once when the section opens.
    game: Option<SkillList>,
    /// The chosen character; `None` shows and edits the Typed fallback.
    character: Option<u64>,
    /// The store revision the panel was last loaded at.
    store_revision: u64,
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
            started: false,
            rule: AttemptRule::Expected,
            typed_skills: BTreeMap::new(),
            own_skills: None,
            default_inventor: DefaultInventor::BestSkilled,
            stored_names: BTreeMap::new(),
            game: None,
            character: None,
            store_revision: 0,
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
    if panel.tried && panel.reading.is_none() && panel.store_revision != cx.store.revision() {
        reload_character(panel, cx);
    }
    let before = panel.character;
    draw(panel, ui, cx);
    if panel.character != before {
        reload_character(panel, cx);
    }
}

/// Saves the skills of a good read under the character read and says so. A failed save shows one
/// notice and says nothing of a successful read.
fn apply_read(panel: &mut Panel, cx: &mut Shared, answer: super::ReadAnswer) {
    let super::ReadAnswer {
        character,
        name,
        skills,
        standings: _,
    } = answer;
    match save_read_skills(cx, character, &name, &skills.levels) {
        Ok(()) => {
            if panel.character == Some(character) {
                reload_character(panel, cx);
            }
            cx.notices
                .push(Notice::info(format!("Read invention skills from {name}.")));
        }
        Err(error) => cx.notices.push(Notice::error(error)),
    }
}

/// Saves invention skills read for a character. Until the character's standings have been read,
/// missing standings keep the Typed fallback values, so its fees do not drop to zero at any station.
fn save_read_skills(
    cx: &mut Shared,
    character: u64,
    name: &str,
    levels: &BTreeMap<TypeId, u8>,
) -> Result<(), String> {
    let read = cx
        .store
        .character_read(character)
        .map_err(|error| format!("Could not save the invention skills: {error}"))?;
    if read.and_then(|read| read.standings_at).is_none() {
        let mut standings = cx
            .store
            .character_standings(character)
            .map_err(|error| format!("Could not save the invention skills: {error}"))?;
        let typed = super::typed_standings(cx)
            .map_err(|error| format!("Could not save the invention skills: {error}"))?;
        let before = standings.len();
        for entry in typed {
            if !standings
                .iter()
                .any(|held| held.from == entry.from && held.from_id == entry.from_id)
            {
                standings.push(entry);
            }
        }
        if standings.len() != before {
            cx.store
                .save_character_typed(character, name, None, Some(&standings))
                .map_err(|error| format!("Could not save the invention skills: {error}"))?;
        }
    }
    let now = (cx.clock)();
    cx.store
        .save_character_skills(character, name, levels, now)
        .map_err(|error| format!("Could not save the invention skills: {error}"))
}

/// Saves every skill of a character read for another page, and says so.
pub(super) fn save_answer(cx: &mut Shared, answer: &super::ReadAnswer) {
    match save_read_skills(cx, answer.character, &answer.name, &answer.skills.levels) {
        Ok(()) => cx.notices.push(Notice::info(format!(
            "Read invention skills from {}.",
            answer.name
        ))),
        Err(error) => cx.notices.push(Notice::error(error)),
    }
}

/// Reads the store and the skill list from the game data once. A failed read shows a notice
/// once; the panel keeps the defaults.
fn load(panel: &mut Panel, cx: &mut Shared) {
    panel.tried = true;
    match cx.store.invention_skills() {
        Ok(skills) => panel.typed_skills = skills,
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
    match cx.store.default_inventor() {
        Ok(inventor) => panel.default_inventor = inventor,
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not load the invention skills: {error}"
        ))),
    }
    match cx.store.character_reads() {
        Ok(reads) => {
            panel.stored_names = reads
                .into_iter()
                .map(|(id, read)| (id, read.name))
                .collect();
        }
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not load the invention skills: {error}"
        ))),
    }
    if !panel.started {
        panel.started = true;
        panel.character = cx
            .session
            .characters()
            .first()
            .map(|character| character.id);
    }
    panel.game = Some(skill_list(cx));
    reload_character(panel, cx);
}

/// Loads the chosen character's own skill rows. No own rows means the Typed fallback shows.
fn reload_character(panel: &mut Panel, cx: &mut Shared) {
    let has_values = match panel.character {
        Some(id) => match cx.store.character_has_values(id) {
            Ok(has) => has,
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Could not load the invention skills: {error}"
                )));
                false
            }
        },
        None => false,
    };
    panel.own_skills = match panel.character {
        Some(id) if has_values => match cx.store.character_skills(id) {
            Ok(skills) => Some(skills),
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Could not load the invention skills: {error}"
                )));
                None
            }
        },
        _ => None,
    };
    panel.store_revision = cx.store.revision();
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

fn character_name(cx: &Shared, id: u64, stored_names: &BTreeMap<u64, String>) -> String {
    if let Some(name) = stored_names.get(&id)
        && !name.trim().is_empty()
    {
        return name.clone();
    }
    cx.session
        .characters()
        .iter()
        .find(|character| character.id == id)
        .map_or_else(
            || format!("Character {id}"),
            |character| character.name.clone(),
        )
}

/// The Default Inventor choices: Best skilled and every logged-in character, plus a stored
/// character who is not logged in when that character is the current choice.
fn inventor_options(
    cx: &Shared,
    current: DefaultInventor,
    stored_names: &BTreeMap<u64, String>,
) -> Vec<(DefaultInventor, String)> {
    let mut options = vec![(DefaultInventor::BestSkilled, "Best skilled".to_owned())];
    let characters = cx.session.characters();
    for character in characters {
        options.push((
            DefaultInventor::Character(character.id),
            character.name.clone(),
        ));
    }
    if let DefaultInventor::Character(id) = current
        && !characters.iter().any(|character| character.id == id)
    {
        let name = stored_names
            .get(&id)
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Character {id}"));
        options.push((
            DefaultInventor::Character(id),
            format!("{name} (not logged in)"),
        ));
    }
    options
}

fn draw(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let Some(game) = panel.game.clone() else {
        return;
    };
    let list = match &game {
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
    let mut picked_inventor: Option<DefaultInventor> = None;
    let mut picked_skill: Option<(TypeId, u8)> = None;
    {
        let Panel {
            rule,
            typed_skills,
            own_skills,
            default_inventor,
            stored_names,
            character,
            reading,
            ..
        } = panel;
        let current_rule = *rule;
        dialog_form_card(ui, &style, "Invention skills", |rows| {
            super::read_row(rows, character, reading, cx, super::Needs::Skills);
            rows.narrow("Default Inventor", |ui| {
                let width = ui.available_width();
                let options = inventor_options(cx, *default_inventor, stored_names);
                picked_inventor = parts::dropdown_with_hover(
                    ui,
                    &style,
                    "Default Inventor",
                    width,
                    Some(*default_inventor),
                    "Best skilled",
                    &options,
                    "Who handles invention for a T2 item unless the item picks someone else.",
                );
            });
            rows.narrow("Attempts", |ui| {
                picked_rule = attempts_choices(ui, &style, current_rule);
            });
        });
        ui.add_space(space::M);
        let levels: &BTreeMap<TypeId, u8> = match own_skills.as_ref() {
            Some(own) => own,
            None => &*typed_skills,
        };
        draw_skill_cards(ui, &style, list, levels, &mut picked_skill);
    }
    apply_saves(panel, cx, list, picked_rule, picked_inventor, picked_skill);
}

/// Draws the Science and Encryption cards in a row when they fit, else stacked.
fn draw_skill_cards(
    ui: &mut Ui,
    style: &Style,
    list: &[InventionSkill],
    levels: &BTreeMap<TypeId, u8>,
    picked: &mut Option<(TypeId, u8)>,
) {
    let (science, encryption) = groups(list);
    let available = ui.available_width();
    let science_min = needed_card_width(ui, style, &science).ceil();
    let encryption_min = needed_card_width(ui, style, &encryption).ceil();
    let gap = space::M;
    let half = ((available - gap) / 2.0).floor();
    let fits = available >= STACK_WIDTH && science_min + encryption_min + gap <= available;
    if !fits {
        skill_card(ui, style, "Science", &science, levels, picked);
        ui.add_space(space::M);
        skill_card(ui, style, "Encryption", &encryption, levels, picked);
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
                        skill_card(ui, style, title, group, levels, picked);
                    },
                );
            }
        });
    }
}

/// Saves the rule, default inventor or skill level the player picked this frame.
fn apply_saves(
    panel: &mut Panel,
    cx: &mut Shared,
    list: &[InventionSkill],
    picked_rule: Option<AttemptRule>,
    picked_inventor: Option<DefaultInventor>,
    picked_skill: Option<(TypeId, u8)>,
) {
    if let Some(new_rule) = picked_rule
        && new_rule != panel.rule
    {
        match cx.store.set_attempt_rule(new_rule) {
            Ok(()) => panel.rule = new_rule,
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the invention skills: {error}"
            ))),
        }
    }
    if let Some(new_inventor) = picked_inventor
        && new_inventor != panel.default_inventor
    {
        match cx.store.set_default_inventor(new_inventor) {
            Ok(()) => panel.default_inventor = new_inventor,
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the invention skills: {error}"
            ))),
        }
    }
    let Some((type_id, level)) = picked_skill else {
        return;
    };
    if let Some(id) = panel.character {
        let name = character_name(cx, id, &panel.stored_names);
        let has_values = match cx.store.character_has_values(id) {
            Ok(has) => has,
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Could not save the invention skills: {error}"
                )));
                return;
            }
        };
        let (mut skills, standings) = if has_values {
            match cx.store.character_skills(id) {
                Ok(skills) => (skills, None),
                Err(error) => {
                    cx.notices.push(Notice::error(format!(
                        "Could not save the invention skills: {error}"
                    )));
                    return;
                }
            }
        } else {
            match super::initial_character_profile(cx) {
                Ok((skills, standings)) => (skills, Some(standings)),
                Err(error) => {
                    cx.notices.push(Notice::error(format!(
                        "Could not save the invention skills: {error}"
                    )));
                    return;
                }
            }
        };
        for skill in list {
            skills.entry(skill.type_id).or_insert(0);
        }
        skills.insert(type_id, level);
        match cx
            .store
            .save_character_typed(id, &name, Some(&skills), standings.as_deref())
        {
            Ok(()) => {
                panel.own_skills = Some(skills);
                panel.store_revision = cx.store.revision();
            }
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the invention skills: {error}"
            ))),
        }
    } else {
        match cx.store.set_invention_skill(type_id, level) {
            Ok(()) => {
                panel.typed_skills.insert(type_id, level);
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
