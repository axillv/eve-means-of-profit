use super::*;

/// The labels the screen draws, split at their line breaks.
fn screen_lines(harness: &Harness<'_, App>) -> Vec<String> {
    harness
        .query_all(by().predicate(|node| node.bounding_box().is_some()))
        .filter_map(|node| {
            let inner = node.accesskit_node();
            inner.label().or_else(|| inner.value())
        })
        .flat_map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

/// Hovers a plan row of the open Plans list and returns whether its hover names `words`.
fn plan_hover_names(harness: &mut Harness<'_, App>, name: &str, words: &str) -> bool {
    let rect = harness
        .query_all(by().role(Role::Button).label(name))
        .last()
        .or_else(|| harness.query_all_by_label(name).last())
        .unwrap_or_else(|| panic!("no plan row {name:?}"))
        .rect();
    harness.hover_at(rect.center());
    for _ in 0..120 {
        harness.step();
        if screen_lines(harness).iter().any(|line| line == words) {
            return true;
        }
    }
    false
}

#[test]
fn only_reserving_plans_show_the_reserves_label() {
    let env = stock_environment();
    reserving_pair(&env);
    make_plan(&env, "Hobgoblin C", 2, &[HOBGOBLIN_I], "Hobgoblin I\t1");

    let mut harness = start(&env, login());
    build_ui::open_chip(&mut harness, "Plans");
    for name in ["Hobgoblin A", "Hobgoblin B"] {
        assert!(
            plan_hover_names(&mut harness, name, "Reserves stock"),
            "{name} has no Reserves stock hover"
        );
    }
    assert!(
        !plan_hover_names(&mut harness, "Hobgoblin C", "Reserves stock"),
        "Hobgoblin C shows Reserves stock"
    );
}

#[test]
fn deleting_a_reserving_plan_releases_its_claims() {
    let env = stock_environment();
    let (_, b) = reserving_pair(&env);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin A");
    build_ui::open_chip(&mut harness, "Plans");
    build_ui::click(&mut harness, "Delete");
    assert!(shown(&harness, "Delete Hobgoblin A?"));
    build_ui::click(&mut harness, "Delete");
    assert_eq!(plan_order(&env), vec![b]);

    build_ui::open_plan(&mut harness, "Hobgoblin B");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");
}
