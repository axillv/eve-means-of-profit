use super::*;

use mop_core::stockpile::{Place, Stockpile, Target};
use mop_store::PlanRecord;
use rusqlite::Connection;

/// Saves a plan named `name` for ten Hobgoblin II in the env's store.
fn seed_plan(env: &Env, name: &str) {
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    store
        .create_plan(
            &PlanRecord {
                id: 0,
                name: name.to_owned(),
                product: 2456,
                quantity: 10,
                build: std::collections::BTreeSet::new(),
                me: std::collections::BTreeMap::new(),
                manufacturing: None,
                reactions: None,
                price_rule: PriceRule::SellFivePercent,
                route: None,
                service: None,
                packing: mop_core::freight::Packing::default(),
                pasted_stock: String::new(),
                created_at: NOW,
                updated_at: NOW,
            },
            NOW,
        )
        .expect("the plan is saved");
}

/// The number of plans in the running app's store.
fn plan_count(harness: &mut Harness<'_, App>) -> usize {
    harness
        .state_mut()
        .shared_mut()
        .store
        .plans()
        .expect("the plans")
        .len()
}

/// The names of the plans in the running app's store, in list order.
fn stored_names(harness: &mut Harness<'_, App>) -> Vec<String> {
    harness
        .state_mut()
        .shared_mut()
        .store
        .plans()
        .expect("the plans")
        .into_iter()
        .map(|plan| plan.name)
        .collect()
}

/// The top edge of the plan row named `name` in the open Plans popover.
fn plan_row_top(harness: &Harness<'_, App>, name: &str) -> f32 {
    harness
        .query_all(by().role(Role::Button).label(name))
        .next()
        .unwrap_or_else(|| panic!("no plan row {name:?}"))
        .rect()
        .min
        .y
}

#[test]
fn plans_are_made_copied_renamed_and_deleted() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();

    create_plan(&mut harness, "hobgoblin", "Hobgoblin II", "10");
    assert!(shown(&harness, "Hobgoblin II × 10"));
    create_plan(&mut harness, "hobgoblin", "Hobgoblin II", "10");
    assert!(shown(&harness, "Hobgoblin II × 10 2"));
    assert_eq!(plan_count(&mut harness), 2);

    open_plan(&mut harness, "Hobgoblin II × 10");
    open_chip(&mut harness, "Plans");
    click(&mut harness, "Duplicate");
    assert!(
        shown(&harness, "Hobgoblin II × 10 (copy)"),
        "names: {:?} selected: {:?}",
        stored_names(&mut harness),
        harness.state().build_plan()
    );
    assert_eq!(plan_count(&mut harness), 3);

    // The list is in the user's order, not by name: the copy is last and a renamed plan keeps
    // its place between its neighbours.
    open_plan(&mut harness, "Hobgoblin II × 10 2");
    open_chip(&mut harness, "Plans");
    click(&mut harness, "Delete");
    assert!(shown(&harness, "Delete Hobgoblin II × 10 2?"));
    click(&mut harness, "Cancel");
    assert_eq!(plan_count(&mut harness), 3);
    assert_eq!(
        stored_names(&mut harness),
        [
            "Hobgoblin II × 10",
            "Hobgoblin II × 10 2",
            "Hobgoblin II × 10 (copy)"
        ]
    );
    let (first, second, copy) = (
        plan_row_top(&harness, "Hobgoblin II × 10"),
        plan_row_top(&harness, "Hobgoblin II × 10 2"),
        plan_row_top(&harness, "Hobgoblin II × 10 (copy)"),
    );
    assert!(first < second && second < copy);

    click(&mut harness, "Rename");
    set_field(&mut harness, "Plan name", "Hobgoblin 10");
    click(&mut harness, "Save");
    assert!(shown(&harness, "Hobgoblin 10"));
    assert_eq!(
        stored_names(&mut harness),
        [
            "Hobgoblin II × 10",
            "Hobgoblin 10",
            "Hobgoblin II × 10 (copy)"
        ]
    );
    let renamed = plan_row_top(&harness, "Hobgoblin 10");
    assert!(
        first < renamed && renamed < copy,
        "{first} {renamed} {copy}"
    );
    close(&mut harness);
}

#[test]
fn product_search_lists_only_types_with_a_recipe() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    type_in(&mut harness, "Search items", "hobgoblin");
    assert!(shown(&harness, "Hobgoblin I"));
    assert!(shown(&harness, "Hobgoblin II"));
    assert!(!shown(&harness, "Hobgoblin II Blueprint"));
}

#[test]
fn leaving_an_edited_plan_saves_it_without_asking() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    hobgoblin_ii_plan(&mut harness);

    open_chip(&mut harness, "Products");
    enter(&mut harness, "Quantity Hobgoblin II", "11");
    assert_eq!(chip_value(&harness, "Products"), "× 11");
    assert!(!shown(&harness, "(unsaved)"));
    assert!(!shown(&harness, "Save"));
    let id = harness.state().build_plan().expect("a plan on screen");
    assert_eq!(
        harness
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

    // Opening the first step leaves no question behind; Cancel comes back to the saved plan.
    close(&mut harness);
    open_chip(&mut harness, "Plans");
    click(&mut harness, "+ Plan");
    assert!(has_field(&harness, "Search items"));
    assert!(!shown(&harness, "Save changes to Hobgoblin II × 10?"));
    click(&mut harness, "Cancel");
    assert!(!has_field(&harness, "Search items"));
    assert_eq!(chip_value(&harness, "Products"), "× 11");
}

#[test]
fn a_fresh_build_shows_the_new_plan_card() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();

    assert!(shown(&harness, "New plan"));
    assert!(shown(&harness, "Product"));
    assert!(shown(&harness, "Quantity"));
    assert!(shown(&harness, "Plan"));
    assert_eq!(field_text(&harness, "Quantity"), "10");
    assert!(!shown(&harness, "No plans yet."));
    assert!(!shown(&harness, "No plan on screen."));
    assert!(!shown(&harness, "Plans"));
    assert!(!shown(&harness, "Parts"));
    assert!(!shown(&harness, "Buy list"));
    for text in ["Columns", "Only these:", "Save", "Pasted stock…"] {
        assert!(!shown(&harness, text), "{text:?} is not drawn");
    }
}

#[test]
fn creating_a_plan_from_the_first_step_saves_and_shows_it() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();

    type_in(&mut harness, "Search items", "hobgoblin");
    click(&mut harness, "Hobgoblin II");
    type_in(&mut harness, "Quantity", "10");
    click(&mut harness, "Plan");

    assert!(!has_field(&harness, "Search items"));
    assert_eq!(plan_count(&mut harness), 1);
    assert_eq!(stored_names(&mut harness), ["Hobgoblin II × 10"]);
    let id = harness.state().build_plan().expect("the plan is open");
    let record = harness
        .state_mut()
        .shared_mut()
        .store
        .plan(id)
        .expect("the plan reads")
        .expect("the plan exists");
    assert_eq!((record.product, record.quantity), (2456, 10));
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
    assert!(shown(&harness, "Hobgoblin II × 10"));
    assert_eq!(chip_value(&harness, "Plans"), "1");
    assert_eq!(chip_value(&harness, "Products"), "× 10");
    assert!(has_row(&harness, Card::Parts, "Hobgoblin II"));
}

#[test]
fn the_first_step_cancel_shows_the_plans_again() {
    let env = make_env(&standard_facilities());
    seed_plan(&env, "Old plan");
    let mut harness = start(&env);
    harness.run();
    assert!(shown(&harness, "Old plan"));
    assert!(!has_field(&harness, "Search items"));

    open_chip(&mut harness, "Plans");
    click(&mut harness, "+ Plan");
    assert!(has_field(&harness, "Search items"));
    assert!(shown(&harness, "Cancel"));
    click(&mut harness, "Cancel");
    assert!(!has_field(&harness, "Search items"));
    assert!(shown(&harness, "Old plan"));
    assert_eq!(chip_value(&harness, "Plans"), "1");
    assert_eq!(plan_count(&mut harness), 1);
}

#[test]
fn build_what_is_short_makes_the_stockpiles_plan_and_opens_it() {
    let env = make_env(&standard_facilities());
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let id = store
            .create_stockpile("Kit", None)
            .expect("the stockpile is made");
        store
            .save_stockpile(&Stockpile {
                id,
                name: "Kit".to_owned(),
                group: None,
                multiplier: 1,
                targets: vec![Target {
                    type_id: 587,
                    units: 10,
                    ignore_multiplier: false,
                    follows: None,
                    build: false,
                }],
                includes: Vec::new(),
                filters: Vec::new(),
                warn_under: 50,
                freight: None,
                materials_at: Place::Everywhere,
            })
            .expect("the stockpile is saved");
    }
    let mut harness = start(&env);
    harness.run();

    assert!(shown(&harness, "Kit"));
    assert!(shown(&harness, "1 item short"));
    click(&mut harness, "Build what is short");
    harness.run_steps(8);
    assert!(!has_field(&harness, "Search items"));
    assert_eq!(plan_count(&mut harness), 1);
    assert_eq!(stored_names(&mut harness), ["Kit (short)"]);
    assert!(shown(&harness, "Kit (short)"));
    let id = harness.state().build_plan().expect("the plan is open");
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .plan_products(id)
            .expect("the products"),
        [mop_core::plan::PlanProduct {
            type_id: 587,
            quantity: 10,
        }]
    );
    assert!(has_row(&harness, Card::Parts, "Rifter"));
}

#[test]
fn a_still_page_is_not_worked_out_again_and_an_edit_works_it_out() {
    let env = make_env(&standard_facilities());
    let mut harness = start(&env);
    harness.run();
    hobgoblin_ii_plan(&mut harness);

    let loads = harness.state().build_loads();
    harness.run_steps(2);
    assert_eq!(harness.state().build_loads(), loads);

    open_chip(&mut harness, "Products");
    enter(&mut harness, "Quantity Hobgoblin II", "11");
    close(&mut harness);
    assert!(harness.state().build_loads() > loads);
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
            quantity: 11,
        }]
    );
}

#[test]
fn a_saved_plan_opens_on_start() {
    let env = make_env(&standard_facilities());
    seed_plan(&env, "Old plan");
    let mut harness = start(&env);
    harness.run();

    assert!(shown(&harness, "Old plan"));
    assert_eq!(chip_value(&harness, "Plans"), "1");
    assert!(!has_field(&harness, "Search items"));
    assert!(has_row(&harness, Card::Parts, "Hobgoblin II"));
    assert!(shown(&harness, "Buy list"));
}

#[test]
fn a_store_error_says_the_plans_failed_to_load() {
    let env = make_env(&[]);
    let mut harness = start(&env);
    harness.run();
    Connection::open(env.data.join("user.sqlite"))
        .expect("the database opens")
        .execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE plans;")
        .expect("the plans table drops");
    harness.run();

    assert!(shown(&harness, "Plans failed to load."));
    assert!(!shown(&harness, "New plan"));
    assert!(
        harness
            .state_mut()
            .shared_mut()
            .notices
            .iter()
            .any(|notice| notice.text.contains("Could not read the plans")),
        "the notice says what failed"
    );
}
