use super::*;

/// Main's PAU in `holders` places, with the job of [`main_data`] when `job` is set.
fn save_holders(env: &Env, holders: i64, job: bool) {
    let mut data = main_data(990_000, NOW);
    if let Some(assets) = data.assets.as_mut() {
        assets.data.assets.assets = (0..holders)
            .map(|index| asset(index + 1, PAU, HOME_FORT + index, 10, false))
            .collect();
    }
    if !job {
        data.jobs = None;
    }
    saved::save_character(&esi_dir(env), &data).expect("Main's data saved");
}

/// The app at `size` with the Item window open on PAU and settled.
fn open_at(env: &Env, size: egui::Vec2) -> Harness<'static, App> {
    let eve = FakeEve {
        characters: vec![character(MAIN, "Main")],
        jeve: None,
    };
    let (mut harness, _) = start(env, eve, fresh_market(NOW - 240));
    loaded(&mut harness);
    harness.set_size(size);
    harness.run();
    fetch_market(&mut harness);
    select(&mut harness, PAU);
    for _ in 0..40 {
        harness.step();
    }
    harness
}

fn window(harness: &Harness<'_, App>) -> egui::Rect {
    harness
        .get_by_role_and_label(egui::accesskit::Role::Window, "Item")
        .rect()
}

/// Whether the price line and the plans are drawn inside the window and the screen.
fn price_and_plans_visible(harness: &Harness<'_, App>, size: egui::Vec2) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let window = window(harness);
    assert!(screen.contains_rect(window), "{window:?} in {screen:?}");
    for text in ["Plans that use it", "Hobgoblin 10 · need 10"] {
        let rect = harness.get_by_label(text).rect();
        assert!(window.contains_rect(rect), "{text} at {rect:?}, {window:?}");
    }
    let rect = harness.get_by_label_contains("Forge sell").rect();
    assert!(window.contains_rect(rect), "price at {rect:?}, {window:?}");
}

#[test]
fn the_window_is_only_as_tall_as_it_needs_and_price_and_plans_stay_visible() {
    for size in [vec2(1280.0, 720.0), vec2(840.0, 509.0)] {
        let mut heights = Vec::new();
        for (holders, job) in [(0, false), (1, false), (3, false), (30, false), (30, true)] {
            let env = env();
            save_holders(&env, holders, job);
            save_plans(&env);
            name_home_fort(&env);
            let harness = open_at(&env, size);
            price_and_plans_visible(&harness, size);
            heights.push(window(&harness).height());
        }
        let [none, one, three, many, _] = heights[..] else {
            panic!("five windows");
        };
        // One row costs the table's header, footer and buttons over an item nobody owns.
        assert!(one - none < 130.0, "{size:?}: {heights:?}");
        assert!(three - one < 60.0, "{size:?}: {heights:?}");
        assert!(many - one <= 7.0 * 28.0 + 1.0, "{size:?}: {heights:?}");
    }
}

#[test]
fn the_places_and_numbers_fit_the_default_width() {
    let env = env();
    save_holders(&env, 1, true);
    name_home_fort(&env);
    let harness = open_at(&env, vec2(1280.0, 720.0));
    let window = window(&harness);
    for header in ["Place", "Units", "Counted", "Ends"] {
        for node in harness.query_all_by_label(header) {
            let rect = node.rect();
            assert!(
                window.contains_rect(rect),
                "{header} at {rect:?}, {window:?}"
            );
        }
    }
}

#[test]
fn a_long_place_name_stays_in_its_column() {
    let env = env();
    with_main(&env);
    let harness = open_at(&env, vec2(1280.0, 720.0));
    let units = harness
        .query_all_by_label("Units")
        .next()
        .expect("the Units header")
        .rect();
    let place = harness
        .query_all_by_label(JITA_NAME)
        .find(|node| window(&harness).contains(node.rect().min))
        .expect("the place in the window")
        .rect();
    assert!(place.right() <= units.right(), "{place:?} past {units:?}");
    assert!(
        place.right() < units.left() + 1.0,
        "{place:?} into {units:?}"
    );
}

#[test]
fn a_pull_on_the_bottom_edge_changes_the_rows_shown() {
    let env = env();
    save_holders(&env, 30, false);
    name_home_fort(&env);
    let mut harness = open_at(&env, vec2(1280.0, 900.0));
    let before = window(&harness);
    for (by, taller) in [(112.0, true), (-224.0, false)] {
        let from = window(&harness);
        let edge = egui::pos2(from.center().x, from.bottom());
        harness.drag_at(edge);
        harness.step();
        harness.hover_at(edge + vec2(0.0, by));
        harness.step();
        harness.drop_at(edge + vec2(0.0, by));
        for _ in 0..10 {
            harness.step();
        }
        let after = window(&harness);
        assert_eq!(
            after.height() > from.height(),
            taller,
            "{from:?} to {after:?}"
        );
    }
    assert!(window(&harness).height() < before.height());
}
