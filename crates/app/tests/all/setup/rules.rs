use super::*;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one player story from a fresh store to a new plan"
)]
fn a_fresh_store_lists_the_eight_rules_and_saves_a_pick_for_new_plans_only() {
    let folders = Folders::new();
    let product = folders.sde().find_exact("Hobgoblin II").unwrap().unwrap();
    folders
        .store()
        .create_plan(
            &PlanRecord {
                id: 0,
                name: "Old plan".to_owned(),
                product,
                quantity: 1,
                build: BTreeSet::new(),
                me: BTreeMap::new(),
                manufacturing: None,
                reactions: None,
                price_rule: PriceRule::WalkSell,
                route: None,
                service: None,
                packing: Packing::TopUp,
                pasted_stock: String::new(),
                created_at: NOW,
                updated_at: NOW,
            },
            NOW,
        )
        .unwrap();
    assert_eq!(
        folders.store().settings().unwrap().default_price_rule,
        PriceRule::SellFivePercent
    );
    let mut harness = start(&folders);
    open_section(&mut harness, "Price rules");
    assert!(shown(&harness, "Price rules"), "the Price rules card shows");
    assert!(
        harness
            .query_all_by_label("Build Forge sell 5%")
            .next()
            .is_some(),
        "the Build rule starts at the default"
    );
    assert!(
        harness
            .query_all_by_label("Assets, net worth Forge sell 5%")
            .next()
            .is_some(),
        "the value rule starts at the default"
    );
    assert_eq!(
        harness
            .query_all_by_label("cheapest 5% of sell volume")
            .count(),
        2,
        "both rows say what the default price is"
    );

    click(&mut harness, "Build Forge sell 5%");
    let labels = [
        "Forge sell 5%",
        "Forge sell min",
        "Forge sell average",
        "Forge sell median",
        "Forge buy max",
        "Forge buy 5%",
        "Forge buy average",
        "Forge buy median",
    ];
    for label in labels {
        assert!(shown(&harness, label), "{label} is listed");
    }
    let tops: Vec<f32> = labels.iter().map(|label| top_of(&harness, label)).collect();
    assert!(
        tops.windows(2).all(|pair| pair[0] < pair[1]),
        "the names are listed in this order"
    );
    assert!(shown(&harness, "cheapest 5% of sell volume"));

    click(&mut harness, "Forge buy max");
    assert!(
        harness
            .query_all_by_label("Build Forge buy max")
            .next()
            .is_some(),
        "the Build rule shows the picked name"
    );
    assert!(
        shown(&harness, "highest buy order"),
        "the picked rule says what the price is"
    );
    let tip = crate::ui::hover(&mut harness, "Assets, net worth Forge sell 5%");
    assert!(
        tip.iter()
            .any(|line| line == "Changing this re-prices the whole net worth chart."),
        "the value rule keeps its hover, got {tip:?}"
    );
    drop(harness);

    let mut store = folders.store();
    assert_eq!(
        store.settings().unwrap().default_price_rule,
        PriceRule::HighestBuy
    );
    assert_eq!(
        store.value_price().unwrap(),
        PriceRule::SellFivePercent,
        "the value rule is unchanged"
    );
    let old = store.plans().unwrap();
    let old_id = old.iter().find(|plan| plan.name == "Old plan").unwrap().id;
    assert_eq!(
        store.plan(old_id).unwrap().unwrap().price_rule,
        PriceRule::WalkSell
    );
}

/// The top edge of the first node labelled `label`, to check the order of the dropdown list.
fn top_of(harness: &Harness<'_, App>, label: &str) -> f32 {
    harness
        .query_all_by_label(label)
        .next()
        .unwrap_or_else(|| panic!("no node labelled {label}"))
        .rect()
        .min
        .y
}
