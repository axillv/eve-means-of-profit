//! The Build at chip and its popover: where the plan's jobs run.

use egui::Ui;

use crate::build::actions::{Action, Change};
use crate::build::data::{FacilityOption, PageData, Shown};
use crate::build::page::Look;
use crate::build::popover::{self, Chip, Open, Which};
use crate::setup::SetupPanel;
use crate::theme::width;

/// The hover on the chip when no manufacturing facility is picked.
const NO_JOB_COST: &str = "Job cost not counted";

/// One facility a saved id names.
enum FacilityWord {
    None,
    Named(String),
    Missing,
}

/// The chip's value and whether it warns.
fn value(
    manufacturing: Option<i64>,
    reactions: Option<i64>,
    manufacturing_options: &[FacilityOption],
    reaction_options: &[FacilityOption],
) -> (String, bool) {
    let (made, made_missing) = match facility_word(manufacturing, manufacturing_options) {
        FacilityWord::None => ("NPC station".to_owned(), false),
        FacilityWord::Named(name) => (name, false),
        FacilityWord::Missing => ("Not saved".to_owned(), true),
    };
    let mut warn = manufacturing.is_none() || made_missing;
    let reaction = reactions.filter(|id| Some(*id) != manufacturing);
    let text = match reaction {
        None => made,
        Some(id) => match facility_word(Some(id), reaction_options) {
            FacilityWord::Missing => {
                warn = true;
                format!("{made}, Not saved")
            }
            FacilityWord::Named(name) => format!("{made}, {name}"),
            FacilityWord::None => made,
        },
    };
    (text, warn)
}

fn facility_word(id: Option<i64>, options: &[FacilityOption]) -> FacilityWord {
    let Some(id) = id else {
        return FacilityWord::None;
    };
    match options.iter().find(|option| option.id == id) {
        Some(option) => FacilityWord::Named(option.name.clone()),
        None => FacilityWord::Missing,
    }
}

/// The hover on the chip, when its value wants one.
fn hover(manufacturing: Option<i64>) -> Option<&'static str> {
    manufacturing.is_none().then_some(NO_JOB_COST)
}

enum Picked {
    Change(Change),
    Facilities,
}

/// The Build at chip and, while open, the facility pickers.
pub(super) fn chip(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    shown: &Shown,
    open: &mut Open,
    asked: &mut Vec<Action>,
) {
    let (value, warn) = value(
        shown.manufacturing,
        shown.reactions,
        &data.manufacturing_options,
        &data.reaction_options,
    );
    let look_of = Chip {
        label: "Build at",
        value: &value,
        warn,
        small: false,
    };
    let (response, picked) = popover::chip(
        ui,
        &look.style,
        open,
        Which::BuildAt,
        look_of,
        width::POPOVER,
        |ui| {
            let mut picked = None;
            popover::heading(ui, &look.style, "Manufacturing");
            if popover::option_row(
                ui,
                &look.style,
                "NPC station",
                "high sec",
                shown.manufacturing.is_none(),
            )
            .clicked()
            {
                picked = Some(Picked::Change(Change::Manufacturing(None)));
            }
            for option in &data.manufacturing_options {
                let marked = shown.manufacturing == Some(option.id);
                if popover::option_row(ui, &look.style, &option.name, &option.detail, marked)
                    .clicked()
                {
                    picked = Some(Picked::Change(Change::Manufacturing(Some(option.id))));
                }
            }
            popover::heading(ui, &look.style, "Reactions");
            if popover::option_row(ui, &look.style, "None", "", shown.reactions.is_none()).clicked()
            {
                picked = Some(Picked::Change(Change::Reactions(None)));
            }
            for option in &data.reaction_options {
                let marked = shown.reactions == Some(option.id);
                if popover::option_row(ui, &look.style, &option.name, &option.detail, marked)
                    .clicked()
                {
                    picked = Some(Picked::Change(Change::Reactions(Some(option.id))));
                }
            }
            popover::separator(ui, &look.style);
            if popover::link(ui, &look.style, "Facilities").clicked() {
                picked = Some(Picked::Facilities);
            }
            picked
        },
    );
    if let Some(picked) = picked.flatten() {
        open.close();
        match picked {
            Picked::Change(change) => asked.push(Action::Plan(change)),
            Picked::Facilities => asked.push(Action::OpenSettings(SetupPanel::Facilities)),
        }
    }
    if !open.is(Which::BuildAt)
        && let Some(text) = hover(shown.manufacturing)
    {
        response.on_hover_text(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(id: i64, name: &str) -> FacilityOption {
        FacilityOption {
            id,
            name: name.to_owned(),
            detail: format!("{name}, high sec"),
        }
    }

    fn options() -> (Vec<FacilityOption>, Vec<FacilityOption>) {
        (
            vec![option(1, "Jita plant"), option(2, "Amarr plant")],
            vec![option(1, "Jita plant"), option(3, "Tatara")],
        )
    }

    #[test]
    fn the_build_at_chip_names_the_facilities_or_warns() {
        let (manufacturing, reaction) = options();
        let cases = [
            (None, None, "NPC station", true),
            (Some(1), None, "Jita plant", false),
            (Some(2), Some(3), "Amarr plant, Tatara", false),
            (Some(1), Some(1), "Jita plant", false),
            (None, Some(3), "NPC station, Tatara", true),
            (Some(9), None, "Not saved", true),
            (Some(1), Some(9), "Jita plant, Not saved", true),
        ];
        for (manufacturing_id, reaction_id, words, warn) in cases {
            assert_eq!(
                value(manufacturing_id, reaction_id, &manufacturing, &reaction),
                (words.to_owned(), warn),
                "{manufacturing_id:?}, {reaction_id:?}"
            );
        }
    }

    #[test]
    fn no_manufacturing_facility_hovers_that_job_cost_is_not_counted() {
        assert_eq!(hover(None), Some("Job cost not counted"));
        assert_eq!(hover(Some(1)), None);
    }
}
