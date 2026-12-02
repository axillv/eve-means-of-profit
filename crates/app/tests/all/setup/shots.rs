use super::*;

#[test]
fn the_price_history_field_errors_picture_for_the_owner_is_taken() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    click_nth(&mut harness, "The Forge", 0);
    replace_into(&mut harness, "Daily for", "0");
    type_into(&mut harness, "Keep at most", "abc");

    // The fields are typed at the taller size, where they are on screen; shrink for the picture.
    harness.set_size(vec2(1280.0, 800.0));
    harness.run_steps(3);
    reveal_field(&mut harness, "Daily for");
    harness.run_steps(2);
    // Scroll down a little so the limit row below the rule also shows.
    {
        let field = harness
            .query_all_by_label("Daily for")
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .expect("the daily field shows");
        field.scroll_down();
    }
    harness.run_steps(2);
    // Nudge the content back down a few pixels so the daily row clears the panel's top edge.
    {
        let field = harness
            .query_all_by_label("Then weekly for")
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .expect("the weekly field shows");
        field.hover();
    }
    harness.run_steps(1);
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 14.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::default(),
    });
    harness.run_steps(2);
    let daily_text = harness
        .query_all_by_label("Daily for")
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .expect("the daily field shows")
        .value();
    assert_eq!(daily_text.as_deref(), Some("0"), "the daily text is typed");
    assert_eq!(
        harness
            .query_all_by_label("Daily days must be 1 or more")
            .count(),
        1,
        "the daily error shows"
    );
    crate::ui::picture(&mut harness, "history-field-errors");
}

#[test]
fn the_price_history_picture_for_the_owner_is_taken() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 800.0));
    open_section(&mut harness, "Price history");
    crate::ui::hide_database_size(&harness);
    harness.run_steps(2);
    click_nth(&mut harness, "The Forge", 0);
    harness.run_steps(3);
    assert!(shown(
        &harness,
        "Forecast for The Forge: about 39.0 kB after 1 year"
    ));
    assert!(
        !shown(&harness, "database file"),
        "the picture leaves the database file size out"
    );
    crate::ui::picture(&mut harness, "history-panel");
}

#[test]
fn the_setup_pictures_for_the_owner_are_taken() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1280.0, 800.0));
    crate::ui::hide_database_size(&harness);
    open_section(&mut harness, "Facilities");
    new_facility(&mut harness, "Raitaru null");
    click_combo(&mut harness, "NPC station", 0);
    click_nth(&mut harness, "Raitaru", 0);
    click_combo(&mut harness, "High", 0);
    click_nth(&mut harness, "Null", 0);
    click_combo(&mut harness, "(none)", 0);
    click_nth(
        &mut harness,
        &folders.sde().item(RIGS[2]).unwrap().unwrap().name,
        0,
    );
    click_combo(&mut harness, "(none)", 0);
    click_nth(
        &mut harness,
        &folders.sde().item(RIGS[3]).unwrap().unwrap().name,
        0,
    );
    harness.run_steps(2);
    crate::ui::picture(&mut harness, "setup-rig-error");
    crate::ui::picture(&mut harness, "setup-facilities");
    // The facility form is left unsaved for the picture: close it before the services.
    click_nth(&mut harness, "Cancel", 0);

    open_section(&mut harness, "Freight services");
    add_route(&mut harness, "jita", "kiainti");
    add_route(&mut harness, "jita", "obe");
    click(&mut harness, "Jita → Kiainti · 11 jumps · 12 high sec");
    click_nth(&mut harness, "New", 0);
    type_into(&mut harness, "Name", "Alliance");
    type_into(&mut harness, "ISK/m³", "850");
    type_into(&mut harness, "Collateral %", "0.5");
    type_into(&mut harness, "Minimum", "5,000,000");
    type_into(&mut harness, "Max m³", "360,000");
    type_into(&mut harness, "Max collateral", "10,000,000,000");
    click_nth(&mut harness, "Save", 0);
    click(&mut harness, "Alliance");
    harness.run_steps(2);
    crate::ui::picture(&mut harness, "setup-freight");

    open_section(&mut harness, "Price rule");
    click(&mut harness, "Forge buy, highest");
    harness.run_steps(2);
    crate::ui::picture(&mut harness, "setup-price-rule");
}

#[test]
fn the_settings_sections_picture_for_the_owner_is_taken() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    crate::ui::hide_database_size(&harness);
    open_section(&mut harness, "Freight services");
    harness.run_steps(2);
    harness.remove_cursor();
    harness.run();
    crate::ui::picture(&mut harness, "settings-sections");
}
