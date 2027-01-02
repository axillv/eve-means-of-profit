use super::*;

use egui::vec2;
use mop_core::stockpile::{
    Characters, DEFAULT_WARN_UNDER, Filter, Place, Source, Stockpile, Target,
};

const HOBGOBLIN_II: u32 = 2_456;
const RIFTER: u32 = 587;

const NEED: &str = "How many items the plan takes in total, including any already owned.";
const PART_NEED: &str = "How many items the part above takes, including any already owned. On a top row, the plan's total.";
const MAKE: &str = "Whether to build this part or buy it. Click to switch, if it can be built. Right-click for the menu.";
const REASON: &str =
    "The cheaper one wins, job fees and spare units included, unless it was set by hand.";
const STAGE: &str = "How far along the plan is, from Planned to Sold. Updates by itself and never goes back. Click to set it by hand.";

/// Checks the hover shows each of `wanted` as a line.
fn has_all(lines: &[String], wanted: &[&str]) {
    for text in wanted {
        assert!(
            lines.iter().any(|line| line == text),
            "{text:?} is not in {lines:?}"
        );
    }
}

/// A stockpile that is short of two items the game data can build.
fn kit(env: &Env) {
    let mut store = Store::open(&env.data.join("user.sqlite"), 0)
        .expect("the store opens")
        .store;
    let id = store
        .create_stockpile("Amamake builds", None)
        .expect("the stockpile is made");
    let target = |type_id, units| Target {
        type_id,
        units,
        ignore_multiplier: false,
        follows: None,
        build: true,
    };
    store
        .save_stockpile(&Stockpile {
            id,
            name: "Amamake builds".to_owned(),
            group: None,
            multiplier: 1,
            targets: vec![target(HOBGOBLIN_II, 9), target(RIFTER, 2)],
            includes: Vec::new(),
            filters: vec![Filter {
                characters: Characters::All,
                place: Place::Everywhere,
                sources: [Source::Assets].into(),
            }],
            warn_under: DEFAULT_WARN_UNDER,
            freight: None,
            materials_at: Place::Everywhere,
        })
        .expect("the stockpile is saved");
}

#[test]
fn the_pictures_of_the_build_page_are_taken() {
    let world = World::new();
    let env = make_env(&standard_services());
    kit(&env);
    let mut harness = start_window(&env, &world, vec2(1280.0, 720.0));
    settle(&mut harness, "2 items short");
    settle(&mut harness, "Updated 4 min ago");
    crate::ui::snapshot(&mut harness, "build-first-step");

    create_plan(&mut harness, 10);
    wait_for_row(&mut harness, Card::Buy, "Morphite");
    // A second plan, from the stockpile, so the list has two.
    open_chip(&mut harness, "Plans");
    click(&mut harness, "+ Plan");
    click(&mut harness, "Build what is short");
    wait_for_row(&mut harness, Card::Parts, "Rifter");
    crate::ui::snapshot(&mut harness, "build-plan");

    let lines = build_ui::hover(
        &mut harness,
        Card::Parts,
        "Particle Accelerator Unit",
        "Reason",
    );
    has_all(&lines, &[REASON, "Make", "Buy/unit"]);
    crate::ui::picture(&mut harness, "build-hover");
    harness.remove_cursor();
    harness.run();

    let need = build_ui::hover(
        &mut harness,
        Card::Parts,
        "Particle Accelerator Unit",
        "Need",
    );
    has_all(&need, &[PART_NEED, "Blueprint", "To build"]);
    crate::ui::picture(&mut harness, "build-hover-need");
    harness.remove_cursor();
    harness.run();

    let make = build_ui::hover(
        &mut harness,
        Card::Parts,
        "Particle Accelerator Unit",
        "Make",
    );
    has_all(&make, &[MAKE, "Make", "Buy/unit"]);
    crate::ui::picture(&mut harness, "build-hover-make");
    harness.remove_cursor();
    harness.run();

    let chip = format!("Stage {}", build_ui::chip_value(&harness, "Stage"));
    let stage = build_ui::hover_text(&mut harness, &chip);
    assert_eq!(stage, [STAGE, "Follows your stock, jobs and orders."]);
    crate::ui::picture(&mut harness, "build-hover-stage");
    harness.remove_cursor();
    harness.run();

    harness.get_by_label(&chip).click();
    harness.run_steps(3);
    // The popover is drawn last.
    let row = harness
        .query_all_by_label("Building")
        .last()
        .expect("the Building choice")
        .rect()
        .center();
    assert_eq!(
        crate::ui::hover_at(&mut harness, row),
        ["A running job is linked to this plan."]
    );
    crate::ui::picture(&mut harness, "build-hover-stage-choice");
    close(&mut harness);
    harness.remove_cursor();
    harness.run();

    let split = harness.get_by_label("Buy list").rect().min.x;
    let at = harness
        .query_all_by_label("Need")
        .map(|node| node.rect())
        .find(|rect| rect.center().x > split)
        .expect("the Buy list Need header")
        .center();
    let header = crate::ui::hover_at(&mut harness, at);
    assert_eq!(header, [NEED]);
    crate::ui::picture(&mut harness, "build-hover-need-header");
    harness.remove_cursor();
    harness.run();

    open_chip(&mut harness, "Plans");
    crate::ui::snapshot(&mut harness, "build-plans-open");
    close(&mut harness);

    // A small window at a large interface size: one card at a time, and the page scrolls.
    harness.set_size(vec2(840.0, 509.0));
    harness.run_steps(4);
    crate::ui::snapshot(&mut harness, "build-small");
}
