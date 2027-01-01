//! Once nothing changes, no page asks for frame after frame: the player's PC must be able to rest.
//! Each page is looked at alone, with the Item window, with an error card, and with the pointer
//! resting at points all over it, which opens every tooltip.

use std::collections::BTreeSet;

use eve_means_of_profit::rail::Page;
use eve_means_of_profit::status::Notice;

use super::*;

/// Who asks for a frame at once, looked at over a few frames after the picture has settled. A
/// frame asked for a second or more ahead, such as for an age on screen, is rest.
fn askers(harness: &mut Harness<'_, App>) -> BTreeSet<String> {
    for _ in 0..12 {
        harness.step();
    }
    let mut askers = BTreeSet::new();
    let mut frames = 0;
    for _ in 0..6 {
        harness.step();
        let busy = harness
            .output()
            .viewport_output
            .values()
            .any(|viewport| viewport.repaint_delay < Duration::from_secs(1));
        if busy {
            frames += 1;
            askers.extend(
                harness
                    .ctx
                    .repaint_causes()
                    .into_iter()
                    .map(|cause| cause.to_string()),
            );
        }
    }
    if frames < 5 {
        askers.clear();
    }
    askers
}

/// Rests the pointer at points all over the screen and returns who keeps drawing, with the first
/// point each one was seen at.
fn sweep(harness: &mut Harness<'_, App>, size: egui::Vec2) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    let mut y = 14.0;
    while y < size.y {
        let mut x = 20.0;
        while x < size.x {
            harness.hover_at(egui::pos2(x, y));
            for asker in askers(harness) {
                if seen.insert(asker.clone()) {
                    found.push(format!("pointer at {x},{y}: {asker}"));
                }
            }
            x += 60.0;
        }
        y += 20.0;
    }
    harness.event(egui::Event::PointerGone);
    found
}

fn app(env: &Env, size: egui::Vec2) -> Harness<'static, App> {
    let eve = FakeEve {
        characters: vec![character(MAIN, "Main")],
        jeve: None,
    };
    let (mut harness, _) = start(env, eve, fresh_market(NOW - 240));
    loaded(&mut harness);
    harness.set_size(size);
    harness.run();
    fetch_market(&mut harness);
    harness
}

fn pages_are_quiet(item: Option<u32>, error: bool, pointer: bool, size: egui::Vec2) {
    let env = env();
    with_main(&env);
    save_plans(&env);
    name_home_fort(&env);
    let mut harness = app(&env, size);
    let mut loud = Vec::new();
    for page in Page::ALL {
        harness.state_mut().show_page(page);
        harness.run_steps(4);
        if page == Page::Build {
            crate::build_ui::open_plan(&mut harness, "Hobgoblin 10");
        }
        harness.state_mut().shared_mut().selection.item = item;
        if error {
            let notices = &mut harness.state_mut().shared_mut().notices;
            notices.clear();
            notices.push(Notice::error("An error on the card"));
        }
        crate::ui::wait_for_app(&mut harness);
        for asker in askers(&mut harness) {
            loud.push(format!("{page:?}: {asker}"));
        }
        if pointer {
            for asker in sweep(&mut harness, size) {
                loud.push(format!("{page:?}: {asker}"));
            }
        }
    }
    assert!(loud.is_empty(), "{size:?}:\n{}", loud.join("\n"));
}

#[test]
fn every_page_comes_to_rest() {
    for size in [vec2(1280.0, 840.0), vec2(840.0, 509.0)] {
        pages_are_quiet(None, false, false, size);
    }
}

#[test]
fn every_page_rests_with_the_item_window_and_an_error_card() {
    for size in [vec2(1280.0, 840.0), vec2(840.0, 509.0)] {
        pages_are_quiet(Some(PAU), true, false, size);
    }
}

#[test]
fn every_page_rests_with_the_pointer_on_it() {
    pages_are_quiet(Some(PAU), false, true, vec2(1280.0, 840.0));
}

/// Opens each popover of the Build page in turn and rests the pointer at points all over it.
#[test]
fn every_build_popover_rests_with_the_pointer_on_it() {
    popovers_rest(true);
}

/// With no character, the Stock popover's greyed Characters choice says why.
#[test]
fn the_stock_popover_rests_without_a_character() {
    popovers_rest(false);
}

fn popovers_rest(characters: bool) {
    let env = env();
    if characters {
        with_main(&env);
    }
    save_plans(&env);
    let size = vec2(1280.0, 840.0);
    let eve = FakeEve {
        characters: if characters {
            vec![character(MAIN, "Main")]
        } else {
            Vec::new()
        },
        jeve: None,
    };
    let (mut harness, _) = start(&env, eve, fresh_market(NOW - 240));
    loaded(&mut harness);
    harness.set_size(size);
    harness.run();
    crate::build_ui::open_plan(&mut harness, "Hobgoblin 10");
    let mut loud = Vec::new();
    let every = [
        "Plans",
        "Stage",
        "Products",
        "Prices",
        "Build at",
        "Stock",
        "Skills",
        "Blueprints",
        "Freight",
    ];
    for chip in if characters {
        &every[..]
    } else {
        &["Stock"][..]
    } {
        let chip = *chip;
        crate::build_ui::open_chip(&mut harness, chip);
        if chip == "Stock" && characters {
            // The Reserve row, which has a tooltip of its own, shows for characters' stock.
            // The popover's choice is drawn after the menu entry of the same name.
            harness
                .query_all_by_label("Characters")
                .find(|node| node.rect().center().y < 300.0)
                .expect("the popover's choice")
                .click();
            harness.run_steps(4);
        }
        for asker in askers(&mut harness) {
            loud.push(format!("{chip}: {asker}"));
        }
        for asker in sweep(&mut harness, size) {
            loud.push(format!("{chip}: {asker}"));
        }
        harness.key_press(egui::Key::Escape);
        crate::ui::wait_for_app(&mut harness);
        harness.run_steps(4);
    }
    assert!(loud.is_empty(), "{}", loud.join("\n"));
}
