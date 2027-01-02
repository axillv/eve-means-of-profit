//! A page keeps what it read from the databases, so these check that a change another store of
//! the same file saves, as a background job does, is on screen in the next frames.

use super::*;

fn other_store(env: &Env) -> Store {
    Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens again")
        .store
}

/// A plan for `quantity` of the drone, saved by `store`.
fn add_plan(store: &mut Store, name: &str, quantity: u64) -> i64 {
    let record = PlanRecord {
        id: 0,
        name: name.to_owned(),
        product: DRONE,
        quantity,
        build: BTreeSet::from([DRONE]),
        me: BTreeMap::new(),
        manufacturing: None,
        reactions: None,
        price_rule: PriceRule::WalkSell,
        route: None,
        service: None,
        packing: Packing::default(),
        pasted_stock: String::new(),
        created_at: NOW,
        updated_at: NOW,
    };
    store.create_plan(&record, NOW).expect("a plan")
}

fn app(env: &Env, page: Page) -> Harness<'static, App> {
    let mut harness = start(env, FakeEve::new(Vec::new(), None), NOW);
    loaded(&mut harness);
    harness.state_mut().show_page(page);
    harness.run_steps(4);
    harness
}

#[test]
fn a_plan_saved_elsewhere_shows_on_today_at_once() {
    const NONE_YET: &str = "No plans yet. Each plan shows its next step here.";
    let env = env();
    let mut harness = app(&env, Page::Today);
    assert!(shown(&harness, NONE_YET));

    add_plan(&mut other_store(&env), "Drones", 10);
    harness.run_steps(2);

    assert!(!shown(&harness, NONE_YET));
}

#[test]
fn a_plan_renamed_elsewhere_shows_on_build_at_once() {
    let env = env();
    let id = add_plan(&mut other_store(&env), "Drones", 10);
    let mut harness = app(&env, Page::Build);
    assert!(shown(&harness, "Drones"));

    other_store(&env)
        .rename_plan(id, "More drones")
        .expect("the plan is renamed");
    harness.run_steps(2);

    assert!(shown(&harness, "More drones"));
    assert!(!shown(&harness, "Drones"));
}

#[test]
fn a_stockpile_made_elsewhere_shows_on_stockpiles_at_once() {
    let env = env();
    let mut harness = app(&env, Page::Stockpiles);
    assert!(!shown(&harness, "Fuel"));

    other_store(&env)
        .create_stockpile("Fuel", None)
        .expect("a stockpile");
    harness.run_steps(2);

    assert!(shown(&harness, "Fuel"));
}

#[test]
fn a_plan_saved_elsewhere_shows_in_the_item_window_at_once() {
    const NONE_YET: &str = "No saved plan uses it.";
    let env = env();
    let mut harness = app(&env, Page::Assets);
    harness.state_mut().shared_mut().selection.item = Some(DRONE);
    harness.run_steps(3);
    assert!(shown(&harness, NONE_YET));

    let mut store = other_store(&env);
    let id = add_plan(&mut store, "Drones", 10);
    harness.run_steps(2);
    assert!(shown(&harness, "Drones · product × 10"));

    store.delete_plan(id).expect("the plan is deleted");
    harness.run_steps(2);
    assert!(shown(&harness, NONE_YET));
}
