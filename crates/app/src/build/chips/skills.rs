//! The Skills chip and its popover: where the invention levels come from and which are set.

use egui::{RichText, Ui};

use crate::build::actions::Action;
use crate::build::data::{Shown, SkillsChoice};
use crate::build::page::Look;
use crate::build::popover::{self, Chip, Open, Which};
use crate::setup::SetupPanel;
use crate::theme::{text, width};

/// The chip's value and whether it warns.
fn value(skills: &SkillsChoice) -> (String, bool) {
    if let Some(name) = &skills.read_from {
        return (name.clone(), false);
    }
    if skills.needed.iter().all(|(_, level)| level.is_some()) {
        ("Typed".to_owned(), false)
    } else {
        ("Not set".to_owned(), true)
    }
}

enum Picked {
    ReadFrom(u64),
    Invention,
}

/// The Skills chip, shown only when some part needs invention levels.
pub(super) fn chip(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    open: &mut Open,
    asked: &mut Vec<Action>,
) {
    if shown.skills.needed.is_empty() {
        if open.is(Which::Skills) {
            open.close();
        }
        return;
    }
    let (value, warn) = value(&shown.skills);
    let look_of = Chip {
        label: "Skills",
        value: &value,
        warn,
        small: false,
    };
    let (_, picked) = popover::chip(
        ui,
        &look.style,
        open,
        Which::Skills,
        look_of,
        width::POPOVER,
        |ui| {
            let mut picked = None;
            popover::heading(ui, &look.style, "Read from");
            if shown.skills.characters.is_empty() {
                ui.label(
                    RichText::new("No characters")
                        .font(text::LABEL.font())
                        .color(look.style.mute),
                );
            } else {
                for (id, name) in &shown.skills.characters {
                    let marked = shown.skills.read_from.as_deref() == Some(name.as_str());
                    if popover::option_row(ui, &look.style, name, "", marked).clicked() {
                        picked = Some(Picked::ReadFrom(*id));
                    }
                }
            }
            popover::heading(ui, &look.style, "Levels");
            for (name, level) in &shown.skills.needed {
                let detail = level.map_or_else(|| "Not set".to_owned(), |level| level.to_string());
                popover::option_row(ui, &look.style, name, &detail, false);
            }
            if popover::link(ui, &look.style, "Invention skills").clicked() {
                picked = Some(Picked::Invention);
            }
            picked
        },
    );
    if let Some(picked) = picked.flatten() {
        open.close();
        match picked {
            Picked::ReadFrom(id) => asked.push(Action::ReadSkills(id)),
            Picked::Invention => asked.push(Action::OpenSettings(SetupPanel::Invention)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skills(read_from: Option<&str>, levels: &[Option<u8>]) -> SkillsChoice {
        SkillsChoice {
            needed: levels
                .iter()
                .enumerate()
                .map(|(index, level)| (format!("Skill {index}"), *level))
                .collect(),
            read_from: read_from.map(str::to_owned),
            characters: vec![(1, "Main".to_owned())],
        }
    }

    #[test]
    fn the_skills_chip_names_the_read_character_or_says_typed_or_not_set() {
        assert_eq!(
            value(&skills(Some("Main"), &[Some(4), None])),
            ("Main".to_owned(), false)
        );
        assert_eq!(
            value(&skills(None, &[Some(4), Some(5)])),
            ("Typed".to_owned(), false)
        );
        assert_eq!(
            value(&skills(None, &[Some(4), None])),
            ("Not set".to_owned(), true)
        );
        assert_eq!(
            value(&skills(None, &[None, None])),
            ("Not set".to_owned(), true)
        );
    }
}
