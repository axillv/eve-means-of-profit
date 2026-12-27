use super::*;

#[test]
fn a_typed_price_freezes_the_line_until_it_is_cleared() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    type_price(&mut harness, "Robotics", "1,000,000,000.00");
    assert_eq!(
        build_ui::row(&harness, Card::Buy, "Robotics"),
        [
            "Robotics".to_owned(),
            "10".to_owned(),
            "–".to_owned(),
            "10".to_owned(),
            "10B".to_owned(),
        ]
    );
    // The typed price is in the accent colour; the line on the live price is not.
    let typed = text_rect(&harness, "10B");
    let live = text_rect(&harness, "275,000");
    assert!(coloured(&mut harness, typed));
    assert!(!coloured(&mut harness, live));
    let hover = build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    for expected in [
        "Price",
        "1,000,000,000.00",
        "Market",
        "39,990.00",
        "Difference",
        "+2,500,525%",
        "30 m³",
        "10,000,000,000.00",
        "Typed just now",
    ] {
        assert!(
            hover.iter().any(|line| line == expected),
            "{expected:?} in {hover:?}"
        );
    }
    assert!(shown(&harness, "1,000,000,000.00"));
    world.at(NOW + 600);
    lock(&world.forge).publish(
        {
            let mut lines = standard_lines();
            lines
                .iter_mut()
                .find(|line| line.type_id == 9848)
                .expect("Robotics")
                .five = "41000.00";
            lines
        },
        NOW + 600,
    );
    world.at(NOW + 900);
    click(&mut harness, "Update");
    settle(&mut harness, "Updated 5 min ago");
    assert_row(&harness, "Robotics", &["10B"]);
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "1,000,000,000.00"));
    assert!(shown(&harness, "41,000.00"));
    assert!(shown(&harness, "Typed 15 min ago"));
    type_price(&mut harness, "Robotics", "");
    assert_row(&harness, "Robotics", &["410,000"]);
    let hover = build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    for expected in [
        "Price",
        "41,000.00",
        "30 m³",
        "410,000.00",
        "Forge sell 5%, 5 min ago",
    ] {
        assert!(
            hover.iter().any(|line| line == expected),
            "{expected:?} in {hover:?}"
        );
    }
    assert!(!hover.iter().any(|line| line == "Market"), "{hover:?}");
    assert!(!hover.iter().any(|line| line == "Difference"), "{hover:?}");
}

#[test]
fn a_price_that_is_not_a_number_keeps_the_old_one() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    type_price(&mut harness, "Robotics", "abc");
    assert!(shown(&harness, "Not a price"));
    assert_row(&harness, "Robotics", &["399,900"]);
    assert!(!shown(&harness, "Typed just now"));
}

#[test]
fn a_negative_price_is_not_a_price() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    type_price(&mut harness, "Robotics", "-1");
    assert!(shown(&harness, "Not a price"));
    assert_row(&harness, "Robotics", &["399,900"]);
}

#[test]
fn a_typed_price_for_a_missing_side_prices_the_line() {
    let world = World::new();
    lock(&world.forge).lines.retain(|line| line.type_id != 9848);
    let env = make_env(&standard_services());
    let mut harness = start(&env, &world);
    harness.run();
    buy_list_for(&mut harness);
    settle(&mut harness, "Updated 4 min ago");
    lock_folders(&world).push(env);
    type_price(&mut harness, "Robotics", "39,990.00");
    assert_eq!(
        build_ui::row(&harness, Card::Buy, "Robotics"),
        [
            "Robotics".to_owned(),
            "10".to_owned(),
            "–".to_owned(),
            "10".to_owned(),
            "399,900".to_owned(),
        ]
    );
    let dashes = harness.query_all_by_label("–").count();
    let hover = build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    for expected in [
        "Price",
        "39,990.00",
        "Market",
        "Difference",
        "Volume",
        "30 m³",
        "Cost",
        "399,900.00",
        "Typed just now",
    ] {
        assert!(
            hover.iter().any(|line| line == expected),
            "{expected:?} in {hover:?}"
        );
    }
    // With no market row there is no live price: Market and Difference are both dashes.
    assert_eq!(harness.query_all_by_label("–").count(), dashes + 2);
    assert!(footer_hover_lines(&mut harness, "Volume").is_empty());
}

#[test]
fn a_typed_price_on_a_saved_plan_is_kept_across_a_restart_until_it_is_cleared() {
    let world = World::new();
    let env = make_env(&standard_services());
    let mut harness = start(&env, &world);
    harness.run();
    buy_list_for(&mut harness);
    settle(&mut harness, "Updated 4 min ago");
    type_price(&mut harness, "Robotics", "1,000,000,000.00");
    assert_row(&harness, "Robotics", &["10B"]);
    drop(harness);

    let mut harness = start(&env, &world);
    harness.run();
    settle(&mut harness, "Updated 4 min ago");
    wait_for_row(&mut harness, Card::Buy, "Robotics");
    assert_row(&harness, "Robotics", &["10B"]);
    let typed = text_rect(&harness, "10B");
    let live = text_rect(&harness, "275,000");
    assert!(coloured(&mut harness, typed));
    assert!(!coloured(&mut harness, live));
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "1,000,000,000.00"));
    assert!(shown(&harness, "Typed just now"));
    type_price(&mut harness, "Robotics", "");
    drop(harness);

    let mut harness = start(&env, &world);
    harness.run();
    settle(&mut harness, "Updated 4 min ago");
    wait_for_row(&mut harness, Card::Buy, "Robotics");
    assert_row(&harness, "Robotics", &["399,900"]);
    let hover = build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(hover.iter().any(|line| line == "39,990.00"), "{hover:?}");
    assert!(
        hover.iter().any(|line| line == "Forge sell 5%, 4 min ago"),
        "{hover:?}"
    );
    assert!(
        !hover.iter().any(|line| line == "Typed just now"),
        "{hover:?}"
    );
}

#[test]
fn a_typed_price_that_cannot_be_saved_is_reported_and_keeps_the_old_price() {
    use std::os::unix::fs::PermissionsExt;

    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    let data = lock_folders(&world)[0].data.clone();
    // A data folder that cannot be written to makes the journal, and so the save, fail.
    let writable = fs::metadata(&data).expect("the data folder").permissions();
    let mut read_only = writable.clone();
    read_only.set_mode(0o555);
    fs::set_permissions(&data, read_only).expect("the data folder is read-only");

    type_price(&mut harness, "Robotics", "1,000,000,000.00");
    fs::set_permissions(&data, writable).expect("the data folder is writable again");

    assert!(
        harness
            .query_all(by().label_contains("Could not save the plan:"))
            .next()
            .is_some()
    );
    assert_row(&harness, "Robotics", &["399,900"]);
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "39,990.00"));
    assert!(!shown(&harness, "Market"));
}

#[test]
fn a_typed_price_is_kept_when_the_plan_is_left_and_opened_again() {
    let world = World::new();
    let env = make_env(&standard_services());
    let mut harness = start(&env, &world);
    harness.run();
    buy_list_for(&mut harness);
    settle(&mut harness, "Updated 4 min ago");
    type_price(&mut harness, "Robotics", "1,000,000,000.00");
    // Leave the plan for the first step of a new plan, then cancel back to the plan.
    open_chip(&mut harness, "Plans");
    click(&mut harness, "+ Plan");
    harness.run_steps(6);
    assert!(shown(&harness, "New plan"));
    click(&mut harness, "Cancel");
    harness.run_steps(6);
    wait_for_row(&mut harness, Card::Buy, "Robotics");
    assert_eq!(
        build_ui::row(&harness, Card::Buy, "Robotics"),
        [
            "Robotics".to_owned(),
            "10".to_owned(),
            "–".to_owned(),
            "10".to_owned(),
            "10B".to_owned(),
        ]
    );
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "1,000,000,000.00"));
    assert!(shown(&harness, "Typed just now"));
}
