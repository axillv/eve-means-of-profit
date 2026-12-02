use super::*;

#[test]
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
    open_section(&mut harness, "Price rule");
    let labels = [
        "Forge sell, 5% price",
        "Forge sell, cheapest",
        "Forge sell, weighted average",
        "Forge sell, middle",
        "Forge buy, highest",
        "Forge buy, 5% price",
        "Forge buy, weighted average",
        "Forge buy, middle",
    ];
    let helps = [
        "The price at the cheapest 5% of the sell volume in The Forge.",
        "The lowest sell price in The Forge.",
        "The average sell price, weighted by volume.",
        "The middle sell price.",
        "The highest buy order, for people who place buy orders.",
        "The price at the highest 5% of the buy volume in The Forge.",
        "The average buy price, weighted by volume.",
        "The middle buy price.",
    ];
    for label in labels {
        assert!(shown(&harness, label), "{label} is listed");
    }
    for help in helps {
        assert!(shown(&harness, help), "the help for {help:?} is listed");
    }
    let tops: Vec<f32> = labels.iter().map(|label| top_of(&harness, label)).collect();
    assert!(
        tops.windows(2).all(|pair| pair[0] < pair[1]),
        "the labels are listed in this order"
    );
    assert!(selected(&harness, labels[0]));

    click(&mut harness, "Forge buy, middle");
    assert!(selected(&harness, "Forge buy, middle"));
    drop(harness);

    let mut store = folders.store();
    assert_eq!(
        store.settings().unwrap().default_price_rule,
        PriceRule::BuyMedian
    );
    let old = store.plans().unwrap();
    let old_id = old.iter().find(|plan| plan.name == "Old plan").unwrap().id;
    assert_eq!(
        store.plan(old_id).unwrap().unwrap().price_rule,
        PriceRule::WalkSell
    );
}

/// The top edge of the first node labelled `label`, to check the order of the radio list.
fn top_of(harness: &Harness<'_, App>, label: &str) -> f32 {
    harness
        .query_all_by_label(label)
        .next()
        .unwrap_or_else(|| panic!("no node labelled {label}"))
        .rect()
        .min
        .y
}

fn selected(harness: &Harness<'_, App>, label: &str) -> bool {
    harness
        .query_all_by_label(label)
        .next()
        .unwrap_or_else(|| panic!("no node labelled {label}"))
        .accesskit_node()
        .toggled()
        == Some(egui::accesskit::Toggled::True)
}
