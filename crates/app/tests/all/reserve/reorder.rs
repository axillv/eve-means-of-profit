use super::*;

/// The rect of a plan row in the open Plans list.
fn plan_rect(harness: &Harness<'_, App>, label: &str) -> egui::Rect {
    harness
        .query_all(by().role(Role::Button).label(label))
        .last()
        .unwrap_or_else(|| panic!("no plan row {label:?}"))
        .rect()
}

/// The top edge of a plan row in the open Plans list.
fn plan_top(harness: &Harness<'_, App>, label: &str) -> f32 {
    plan_rect(harness, label).min.y
}

/// Right-clicks the row labelled `label`, opening its menu.
fn right_click(harness: &mut Harness<'_, App>, label: &str) {
    let at = plan_rect(harness, label).center();
    build_ui::press(harness, at, PointerButton::Secondary);
    harness.run_steps(3);
}

/// Whether the menu entry labelled `label` is disabled.
fn menu_disabled(harness: &Harness<'_, App>, label: &str) -> bool {
    harness.get_by_label(label).accesskit_node().is_disabled()
}

/// Drags the row labelled `from` onto the row labelled `to`, moving in steps so egui sees the
/// pointer travel.
fn drag(harness: &mut Harness<'_, App>, from: &str, to: &str) {
    let source = plan_rect(harness, from).center();
    let target = plan_rect(harness, to).center();
    harness.hover_at(source);
    harness.run_steps(2);
    harness.drag_at(source);
    harness.run_steps(2);
    let middle = pos2(source.x, source.y + (target.y - source.y) / 2.0);
    harness.hover_at(middle);
    harness.run_steps(2);
    harness.hover_at(target);
    harness.run_steps(2);
    harness.drop_at(target);
    harness.run_steps(4);
}

#[test]
fn the_menu_moves_a_plan_down_and_the_claims_follow_it() {
    let env = stock_environment();
    let (a, b) = reserving_pair(&env);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin A");
    build_ui::open_chip(&mut harness, "Plans");
    right_click(&mut harness, "Hobgoblin A");
    assert!(!menu_disabled(&harness, "Move down"));
    build_ui::click(&mut harness, "Move down");

    assert_eq!(plan_order(&env), vec![b, a]);
    assert!(plan_top(&harness, "Hobgoblin B") < plan_top(&harness, "Hobgoblin A"));
    build_ui::close(&mut harness);

    build_ui::open_plan(&mut harness, "Hobgoblin B");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");
    build_ui::open_plan(&mut harness, "Hobgoblin A");
    assert_part(&mut harness, "Hobgoblin I", "Build", "10", Some("6"), "4");
    assert_buy(&harness, "Tritanium", "2,036", "1,500", "536");
    drop(harness);

    let mut harness = start(&env, login());
    build_ui::open_chip(&mut harness, "Plans");
    assert!(plan_top(&harness, "Hobgoblin B") < plan_top(&harness, "Hobgoblin A"));
}

#[test]
fn the_fresh_list_ends_cannot_move_further() {
    let env = stock_environment();
    reserving_pair(&env);

    let mut harness = start(&env, login());
    build_ui::open_chip(&mut harness, "Plans");
    right_click(&mut harness, "Hobgoblin A");
    assert!(menu_disabled(&harness, "Move up"));
    assert!(!menu_disabled(&harness, "Move down"));
    drop(harness);

    let mut harness = start(&env, login());
    build_ui::open_chip(&mut harness, "Plans");
    right_click(&mut harness, "Hobgoblin B");
    assert!(menu_disabled(&harness, "Move down"));
    assert!(!menu_disabled(&harness, "Move up"));
}

#[test]
fn dragging_a_plan_onto_another_reorders_the_list() {
    let env = stock_environment();
    let (a, b) = reserving_pair(&env);
    let c = make_plan(&env, "Hobgoblin C", 2, &[HOBGOBLIN_I], "Hobgoblin I\t1");

    let mut harness = start(&env, login());
    build_ui::open_chip(&mut harness, "Plans");
    drag(&mut harness, "Hobgoblin C", "Hobgoblin A");
    assert_eq!(plan_order(&env), vec![c, a, b]);
    assert!(plan_top(&harness, "Hobgoblin C") < plan_top(&harness, "Hobgoblin A"));
    assert!(plan_top(&harness, "Hobgoblin A") < plan_top(&harness, "Hobgoblin B"));

    drag(&mut harness, "Hobgoblin A", "Hobgoblin B");
    assert_eq!(plan_order(&env), vec![c, b, a]);
    assert!(plan_top(&harness, "Hobgoblin C") < plan_top(&harness, "Hobgoblin B"));
    assert!(plan_top(&harness, "Hobgoblin B") < plan_top(&harness, "Hobgoblin A"));
}
