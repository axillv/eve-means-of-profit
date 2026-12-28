use super::*;

use egui::vec2;
use mop_core::stockpile::{
    Characters, DEFAULT_WARN_UNDER, Filter, Place, Source, Stockpile, Target,
};

const HOBGOBLIN_II: u32 = 2_456;
const RIFTER: u32 = 587;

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
    assert!(!lines.is_empty(), "the hover shows");
    crate::ui::picture(&mut harness, "build-hover");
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
