use super::*;

#[test]
fn a_click_on_a_steps_row_or_a_buy_list_row_picks_that_item() {
    let env = env();
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        store
            .create_plan(
                &PlanRecord {
                    id: 0,
                    name: "Drone 10".to_owned(),
                    product: DRONE,
                    quantity: 10,
                    build: BTreeSet::from([DRONE]),
                    me: BTreeMap::new(),
                    manufacturing: None,
                    reactions: None,
                    price_rule: PriceRule::HighestBuy,
                    route: None,
                    service: None,
                    packing: Packing::TopUp,
                    pasted_stock: String::new(),
                    created_at: NOW,
                    updated_at: NOW,
                },
                NOW,
            )
            .expect("the plan is saved");
    }
    let mut harness = start(&env, FakeEve::new(Vec::new(), None), NOW);
    loaded(&mut harness);
    crate::build_ui::open_plan(&mut harness, "Drone 10");
    // The Parts card comes before the Buy list, so the first PAU row is the Parts one.
    harness
        .get_all_by_label("Particle Accelerator Unit")
        .next()
        .expect("the step row")
        .click();
    harness.run();
    assert_eq!(harness.state_mut().shared_mut().selection.item, Some(PAU));
    // The Buy list is drawn after Parts, so its Morphite row is the last one.
    harness
        .get_all_by_label("Morphite")
        .last()
        .expect("the buy row")
        .click();
    harness.run();
    assert_eq!(
        harness.state_mut().shared_mut().selection.item,
        Some(MORPHITE)
    );
}
