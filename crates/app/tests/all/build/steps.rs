use super::*;

/// Checks that every text of `expected` is a line of `lines`.
fn has_all(lines: &[String], expected: &[&str]) {
    for wanted in expected {
        assert!(
            lines.iter().any(|line| line == wanted),
            "{wanted:?} is not in {lines:?}"
        );
    }
}

#[test]
fn hobgoblin_ii_shows_its_six_parts_in_recipe_order() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    hobgoblin_ii_plan(&mut harness);
    assert!(shown(&harness, "Hobgoblin II × 10"));
    assert_eq!(chip_value(&harness, "Products"), "× 10");
    let parts = [
        "Morphite",
        "Particle Accelerator Unit",
        "Guidance Systems",
        "Hobgoblin I",
        "Robotics",
        "R.A.M.- Robotics",
    ];
    let tops: Vec<f32> = parts
        .iter()
        .map(|part| row_top(&harness, Card::Parts, part))
        .collect();
    assert!(tops.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(
        row(&harness, Card::Parts, "Hobgoblin II"),
        ["Hobgoblin II", "Build", "Product", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Morphite"),
        ["Morphite", "Buy", "Mineral", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Particle Accelerator Unit"),
        ["Particle Accelerator Unit", "Build", "…", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Guidance Systems"),
        ["Guidance Systems", "Buy", "Planetary", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Hobgoblin I"),
        ["Hobgoblin I", "Buy", "…", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Robotics"),
        ["Robotics", "Buy", "Planetary", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "R.A.M.- Robotics"),
        ["R.A.M.- Robotics", "Buy", "…", "10"]
    );
}

#[rustfmt::skip]
#[test]
fn p3_steps_and_stock_numbers() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    p3_plan(&mut harness);
    unfold(&mut harness, "Particle Accelerator Unit", "Crystalline Carbonide");

    assert_eq!(
        row(&harness, Card::Parts, "Hobgoblin II"),
        ["Hobgoblin II", "Build", "Product", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Hobgoblin I"),
        ["Hobgoblin I", "Build", "…", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Particle Accelerator Unit"),
        ["Particle Accelerator Unit", "Build", "…", "10"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Tritanium"),
        ["Tritanium", "Buy", "Mineral", "4,307"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Pyerite"),
        ["Pyerite", "Buy", "Mineral", "60"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Isogen"),
        ["Isogen", "Buy", "Mineral", "34"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Nocxium"),
        ["Nocxium", "Buy", "Mineral", "17"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Crystalline Carbonide"),
        ["Crystalline Carbonide", "Buy", "…", "166"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Fullerides"),
        ["Fullerides", "Buy", "Composite", "59"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Hypersynaptic Fibers"),
        ["Hypersynaptic Fibers", "Buy", "Composite", "6"]
    );

    has_all(
        &hover(&mut harness, Card::Parts, "Hobgoblin II", "Need"),
        &["Need", "10", "Blueprint", "ME 2", "Runs", "Jobs", "1 × 10 runs", "To build", "Build, Product"],
    );
    has_all(
        &hover(&mut harness, Card::Parts, "Hobgoblin I", "Need"),
        &["Need", "10", "Blueprint", "ME 10", "Runs", "Jobs", "1 × 10 runs", "To build", "Build, …"],
    );
    has_all(
        &hover(&mut harness, Card::Parts, "Particle Accelerator Unit", "Need"),
        &["Need", "10", "Own", "4", "6", "Blueprint", "ME 10", "Jobs", "1 × 6 runs", "To build", "Build, …"],
    );
    has_all(
        &hover(&mut harness, Card::Parts, "Tritanium", "Need"),
        &["Need", "4,307", "Own", "1,000", "3,307", "To buy", "Buy, Mineral"],
    );
    for (name, need) in [
        ("Pyerite", "60"),
        ("Isogen", "34"),
        ("Nocxium", "17"),
        ("Crystalline Carbonide", "166"),
        ("Fullerides", "59"),
        ("Hypersynaptic Fibers", "6"),
    ] {
        has_all(
            &hover(&mut harness, Card::Parts, name, "Need"),
            &["Need", need, "To buy"],
        );
    }

    // The materials of Hobgoblin I sit between it and the next part; those of the unit sit
    // between the unit and the part after it.
    assert!(row_top(&harness, Card::Parts, "Hobgoblin I") < row_top(&harness, Card::Parts, "Tritanium"));
    assert!(row_top(&harness, Card::Parts, "Nocxium") < row_top(&harness, Card::Parts, "Robotics"));
    assert!(
        row_top(&harness, Card::Parts, "Particle Accelerator Unit")
            < row_top(&harness, Card::Parts, "Crystalline Carbonide")
    );
    assert!(
        row_top(&harness, Card::Parts, "Hypersynaptic Fibers")
            < row_top(&harness, Card::Parts, "Guidance Systems")
    );
    open_chip(&mut harness, "Stock");
    assert!(!shown(&harness, "Not read"));
    assert!(!shown(&harness, "Not used"));
    close(&mut harness);
}

#[test]
fn paste_problems_are_counted_and_listed() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    p3_plan_with(
        &mut harness,
        "Particle Accelerator Unit\t4\nTritanium\t1,000\nNo Such Thing\t4\nRifter\t2",
    );
    open_chip(&mut harness, "Stock");
    assert!(shown(&harness, "Not read"));
    assert!(shown(&harness, "Line 3: No Such Thing\t4 (unknown item)"));
    assert!(shown(&harness, "Not used"));
    assert!(shown(&harness, "Rifter 2"));
    close(&mut harness);
}

#[test]
fn quantity_errors_keep_the_last_good_plan() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    hobgoblin_ii_plan(&mut harness);
    let last_good = row(&harness, Card::Parts, "Hobgoblin II");
    open_chip(&mut harness, "Products");
    for bad in ["0", "abc"] {
        enter(&mut harness, "Quantity Hobgoblin II", bad);
        assert!(shown(&harness, "Whole number, 1 or more"));
        assert!(shown(&harness, "Hobgoblin II × 10"));
        assert_eq!(chip_value(&harness, "Products"), "× 10");
        assert_eq!(row(&harness, Card::Parts, "Hobgoblin II"), last_good);
        let id = harness.state().build_plan().expect("the plan is open");
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan_products(id)
                .expect("the products"),
            [mop_core::plan::PlanProduct {
                type_id: 2456,
                quantity: 10,
            }]
        );
    }
}

#[test]
fn a_facility_with_the_wrong_rig_shows_the_plan_error() {
    let env = make_env(&[("Raitaru bad", facility(35825, &[37157]))]);
    let mut harness = start(&env);
    harness.run();
    hobgoblin_ii_plan(&mut harness);
    set_build_at(&mut harness, "Raitaru bad");
    drop(harness);

    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let row = store.facilities().expect("facilities").remove(0);
    store
        .update_facility(row.id, &row.name, &facility(35825, &[46487]))
        .expect("facility saved");
    drop(store);

    let mut restarted = start(&env);
    restarted.run();
    assert!(shown(
        &restarted,
        "Could not work out the plan: rig 46487 does not fit structure 35825"
    ));
}

#[test]
fn reactions_tick_waits_for_a_reactions_facility() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    p3_plan(&mut harness);
    unfold(
        &mut harness,
        "Particle Accelerator Unit",
        "Crystalline Carbonide",
    );
    assert_eq!(
        row(&harness, Card::Parts, "Crystalline Carbonide"),
        ["Crystalline Carbonide", "Buy", "…", "166"]
    );

    // Without a reactions facility the row cannot be built: its menu has no Build instead.
    menu(&mut harness, Card::Parts, "Crystalline Carbonide", &[]);
    assert!(!shown(&harness, "Build instead"));
    close(&mut harness);
    set_build_at(&mut harness, "Athanor null");
    menu(
        &mut harness,
        Card::Parts,
        "Crystalline Carbonide",
        &["Build instead"],
    );
    assert_eq!(
        row(&harness, Card::Parts, "Crystalline Carbonide"),
        ["Crystalline Carbonide", "Build", "…", "166"]
    );
    let lines = hover(&mut harness, Card::Parts, "Crystalline Carbonide", "Need");
    has_all(&lines, &["Need", "166", "To build"]);
    harness.remove_cursor();
    harness.run_steps(3);

    unfold(&mut harness, "Crystalline Carbonide", "Helium Fuel Block");
    assert_eq!(
        row(&harness, Card::Parts, "Helium Fuel Block"),
        ["Helium Fuel Block", "Buy", "…", "5"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Crystallite Alloy"),
        ["Crystallite Alloy", "Buy", "…", "98"]
    );
    assert_eq!(
        row(&harness, Card::Parts, "Carbon Polymers"),
        ["Carbon Polymers", "Buy", "…", "98"]
    );
}

#[test]
fn saved_plan_comes_back_the_same_after_a_restart() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    p3_plan(&mut harness);
    open_chip(&mut harness, "Plans");
    click(&mut harness, "Rename");
    set_field(&mut harness, "Plan name", "Hobgoblin 10");
    click(&mut harness, "Save");
    assert!(shown(&harness, "Hobgoblin 10"));
    assert!(!shown(&harness, "(unsaved)"));
    close(&mut harness);
    drop(harness);

    let mut restarted = start(&env);
    restarted.run();
    assert!(shown(&restarted, "Hobgoblin 10"));
    assert_eq!(chip_value(&restarted, "Build at"), "Raitaru null");
    assert_eq!(chip_value(&restarted, "Prices"), "Forge sell 5%");
    assert_eq!(
        stored_rule(&env, "Hobgoblin 10"),
        PriceRule::SellFivePercent
    );
    assert_eq!(
        row(&restarted, Card::Parts, "Hobgoblin I"),
        ["Hobgoblin I", "Build", "…", "10"]
    );
    assert_eq!(
        row(&restarted, Card::Parts, "Particle Accelerator Unit"),
        ["Particle Accelerator Unit", "Build", "…", "10"]
    );
    unfold(&mut restarted, "Hobgoblin I", "Tritanium");
    unfold(
        &mut restarted,
        "Particle Accelerator Unit",
        "Crystalline Carbonide",
    );
    has_all(
        &hover(&mut restarted, Card::Parts, "Hobgoblin I", "Need"),
        &[
            "Need",
            "10",
            "Blueprint",
            "ME 10",
            "Runs",
            "Jobs",
            "1 × 10 runs",
            "To build",
        ],
    );
    has_all(
        &hover(
            &mut restarted,
            Card::Parts,
            "Particle Accelerator Unit",
            "Need",
        ),
        &[
            "Need",
            "10",
            "Own",
            "4",
            "Blueprint",
            "ME 10",
            "Jobs",
            "1 × 6 runs",
            "To build",
        ],
    );
    has_all(
        &hover(&mut restarted, Card::Parts, "Tritanium", "Need"),
        &["Need", "4,307", "Own", "1,000", "3,307", "To buy"],
    );
    open_chip(&mut restarted, "Stock");
    assert_eq!(
        field_text(&restarted, "Paste what you own"),
        "Particle Accelerator Unit\t4\nTritanium\t1,000"
    );
    close(&mut restarted);
    an_edit_is_saved_at_once(&mut restarted);
}

/// Changes the quantity of the plan on screen to 11, then leaves the plan and comes back to it.
fn an_edit_is_saved_at_once(restarted: &mut Harness<'_, App>) {
    open_chip(restarted, "Products");
    enter(restarted, "Quantity Hobgoblin II", "11");
    close(restarted);
    assert_eq!(chip_value(restarted, "Products"), "× 11");
    assert!(!shown(restarted, "(unsaved)"));
    assert!(!shown(restarted, "Save"));
    let id = restarted.state().build_plan().expect("the plan is open");
    assert_eq!(
        restarted
            .state_mut()
            .shared_mut()
            .store
            .plan_products(id)
            .expect("the products"),
        [mop_core::plan::PlanProduct {
            type_id: 2456,
            quantity: 11,
        }]
    );
    open_chip(restarted, "Plans");
    click(restarted, "+ Plan");
    assert!(!shown(restarted, "Save changes to Hobgoblin 10?"));
    click(restarted, "Cancel");
    assert_eq!(chip_value(restarted, "Products"), "× 11");
    assert!(shown(restarted, "Hobgoblin 10"));
}

const NEED: &str = "How many items the plan takes in total, including any already owned.";
const PART_NEED: &str = "How many items the part above takes, including any already owned. On a top row, the plan's total.";
const MAKE: &str = "Whether to build this part or buy it. Click to switch, if it can be built. Right-click for the menu.";
const REASON: &str =
    "The cheaper one wins, job fees and spare units included, unless it was set by hand.";
const PRODUCT: &str =
    "Build cost against the market price of this plan's product. The product always builds.";
const STAGE: &str = "How far along the plan is, from Planned to Sold. Updates by itself and never goes back. Click to set it by hand.";

#[test]
fn need_make_and_reason_say_what_they_mean_before_their_numbers() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    p3_plan(&mut harness);

    let need = hover(&mut harness, Card::Parts, "Tritanium", "Need");
    has_all(
        &need,
        &[PART_NEED, "4,307", "Own", "1,000", "To buy", "3,307"],
    );
    // The meaning sits directly above the receipt's first number.
    let meaning = harness
        .query_all_by_label(PART_NEED)
        .map(|node| node.rect())
        .next()
        .unwrap_or_else(|| panic!("the meaning shows in {need:?}"));
    assert!(
        harness
            .query_all_by_label("4,307")
            .map(|node| node.rect())
            .any(|rect| rect.min.y >= meaning.max.y - 0.5 && rect.min.y - meaning.max.y < 24.0),
        "{need:?}"
    );

    // A mineral has nothing to compare, so only the meaning shows. A product compares its build
    // cost with its market price, so its lines carry the product meaning.
    assert_eq!(
        hover(&mut harness, Card::Parts, "Tritanium", "Make"),
        [MAKE]
    );
    assert_eq!(
        hover(&mut harness, Card::Parts, "Tritanium", "Reason"),
        [REASON]
    );
    assert_eq!(
        hover(&mut harness, Card::Parts, "Hobgoblin II", "Make"),
        [PRODUCT]
    );
    assert_eq!(
        hover(&mut harness, Card::Parts, "Hobgoblin II", "Reason"),
        [PRODUCT]
    );
    assert_eq!(hover(&mut harness, Card::Buy, "Tritanium", "Need"), [NEED]);
}

#[test]
fn every_stage_choice_says_what_it_means() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    p3_plan(&mut harness);
    let chip = format!("Stage {}", chip_value(&harness, "Stage"));
    harness.get_by_label(&chip).click();
    harness.run_steps(3);
    let choices = [
        (
            "Automatic",
            "Stock, running jobs and sell orders decide. It never goes back.",
        ),
        ("Planned", "No materials in stock and no job linked yet."),
        (
            "Buying",
            "Some materials are in stock. No job is linked yet.",
        ),
        ("Building", "A running job is linked to this plan."),
        ("Done", "Stock holds the full amount of every product."),
        (
            "Sold",
            "A product has a live sell order, after the plan reached Done.",
        ),
    ];
    for (label, meaning) in choices {
        harness.remove_cursor();
        harness.run_steps(3);
        // The popover is drawn last.
        let row = harness
            .query_all_by_label(label)
            .last()
            .unwrap_or_else(|| panic!("no choice {label:?}"))
            .rect()
            .center();
        assert_eq!(crate::ui::hover_at(&mut harness, row), [meaning], "{label}");
    }
}

#[test]
fn the_column_headers_say_what_they_mean() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    p3_plan(&mut harness);
    for (label, count, meaning) in [("Need", 2, NEED), ("Make", 1, MAKE), ("Reason", 1, REASON)] {
        harness.remove_cursor();
        harness.run_steps(3);
        let headers: Vec<egui::Pos2> = harness
            .query_all_by_label(label)
            .map(|node| node.rect().center())
            .collect();
        assert_eq!(headers.len(), count, "{label}");
        // The Parts card, left of the Buy list, counts what one part takes.
        let split = harness.get_by_label("Buy list").rect().min.x;
        for at in headers {
            let meaning = if label == "Need" && at.x < split {
                PART_NEED
            } else {
                meaning
            };
            harness.remove_cursor();
            harness.run_steps(3);
            assert_eq!(crate::ui::hover_at(&mut harness, at), [meaning], "{label}");
        }
    }
}

/// What the Stage chip shows while the pointer rests on it.
fn stage_hover(harness: &mut Harness<'_, App>) -> Vec<String> {
    let chip = format!("Stage {}", chip_value(harness, "Stage"));
    crate::build_ui::hover_text(harness, &chip)
}

#[test]
fn the_stage_chip_says_what_it_means_and_who_set_it() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    p3_plan(&mut harness);
    assert_eq!(
        stage_hover(&mut harness),
        [STAGE, "Follows your stock, jobs and orders."]
    );
    open_chip(&mut harness, "Stage");
    assert!(
        stage_hover(&mut harness).is_empty(),
        "the tooltip stays hidden while the picker is open"
    );
    click(&mut harness, "Done");
    assert_eq!(
        stage_hover(&mut harness),
        [STAGE, "Set by you. Automatic follows the game again."]
    );
}

/// A Rifter and R.A.M.- Robotics both take Tritanium, at material efficiency 0: each lists what it takes, and the two add up
/// to the buy list's need.
#[test]
fn a_material_two_parts_take_shows_under_each_with_its_own_amount() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    hobgoblin_ii_plan(&mut harness);
    let (rifter, robotics) = {
        let shared = harness.state_mut().shared_mut();
        let sde = shared.sde.as_ref().expect("the game data is loaded");
        let id = |name| {
            sde.find_exact(name)
                .expect("the name searches")
                .expect("in the fixture")
        };
        (id("Rifter"), id("R.A.M.- Robotics"))
    };
    {
        let shared = harness.state_mut().shared_mut();
        let plan = shared.store.plans().expect("the plans")[0].id;
        let mut record = shared
            .store
            .plan(plan)
            .expect("the plan reads")
            .expect("the plan is there");
        record.name = "Rifter and R.A.M.".to_owned();
        shared
            .store
            .save_plan(&record, NOW)
            .expect("the name is saved");
        shared
            .store
            .set_plan_products(
                plan,
                &[
                    mop_core::plan::PlanProduct {
                        type_id: rifter,
                        quantity: 2,
                    },
                    mop_core::plan::PlanProduct {
                        type_id: robotics,
                        quantity: 150,
                    },
                ],
                NOW,
            )
            .expect("the products are saved");
    }
    crate::ui::wait_for_app(&mut harness);
    harness.run_steps(4);

    // The Parts card is left of the Buy list.
    let split = harness.get_by_label("Buy list").rect().min.x;
    let rows_of = |text: &str| -> Vec<f32> {
        harness
            .query_all_by_label(text)
            .map(|node| node.rect())
            .filter(|rect| rect.min.x < split - 20.0)
            .map(|rect| rect.center().y)
            .collect()
    };
    let tritanium = rows_of("Tritanium");
    assert_eq!(tritanium.len(), 2, "one row under each part: {tritanium:?}");
    for (row_y, need) in tritanium.iter().zip(["64,000", "1,112"]) {
        assert!(
            rows_of(need).iter().any(|y| (y - row_y).abs() < 4.0),
            "{need} on the row at {row_y}"
        );
    }
    let total = row(&harness, Card::Buy, "Tritanium");
    assert!(total.contains(&"65,112".to_owned()), "{total:?}");
    crate::ui::snapshot(&mut harness, "build-parts-shared");
    let lines = hover(&mut harness, Card::Parts, "Tritanium", "Need");
    has_all(
        &lines,
        &["65,112", "Rifter", "64,000", "R.A.M.- Robotics", "1,112"],
    );
}
