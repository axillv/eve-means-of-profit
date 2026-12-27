use super::*;

const SCOPE_HOVER: &str =
    "Plans that reserve take stock in list order. Later plans see what is left.";

/// Clicks the tick labelled `label`, near its left edge: a long label can run under a panel
/// that takes a click at its middle.
fn click_box(harness: &mut Harness<'_, App>, label: &str) {
    let rect = harness
        .get_all_by_role(Role::CheckBox)
        .find(|node| node.accesskit_node().label().as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no {label:?} tick"))
        .rect();
    let pos = pos2(rect.min.x + 6.0, rect.center().y);
    harness.event(Event::PointerMoved(pos));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.step();
    }
    harness.run_steps(2);
}

/// Whether the tick labelled `label` is on.
fn ticked(harness: &Harness<'_, App>, label: &str) -> bool {
    harness
        .get_all_by_role(Role::CheckBox)
        .find(|node| node.accesskit_node().label().as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no {label:?} tick"))
        .accesskit_node()
        .toggled()
        == Some(Toggled::True)
}

/// Whether a tick labelled `label` is drawn at all.
fn has_tick(harness: &Harness<'_, App>, label: &str) -> bool {
    harness
        .query_all(by().role(Role::CheckBox))
        .any(|node| node.accesskit_node().label().as_deref() == Some(label))
}

/// The lines the Stock popover lists under "Held by other plans".
fn claimed(harness: &Harness<'_, App>) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for node in harness.query_all(by().predicate(|node| node.bounding_box().is_some())) {
        let inner = node.accesskit_node();
        let Some(text) = inner.label().or_else(|| inner.value()) else {
            continue;
        };
        if text.contains(" (Hobgoblin ")
            && text.ends_with(')')
            && !lines.iter().any(|line| line.as_str() == text)
        {
            lines.push(text);
        }
    }
    lines
}

/// Clicks the button labelled `label` inside the open popover.
fn click_option(harness: &mut Harness<'_, App>, label: &str) {
    let node = harness
        .query_all(by().role(Role::Button).label(label))
        .last()
        .unwrap_or_else(|| panic!("no option {label:?}"));
    build_ui::press(harness, node.rect().center(), PointerButton::Primary);
    harness.run_steps(4);
}

#[test]
fn the_claimed_line_names_the_plans_before_this_one() {
    let env = stock_environment();
    reserving_pair(&env);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin B");
    build_ui::open_chip(&mut harness, "Stock");
    assert_eq!(
        claimed(&harness),
        vec![
            "Hobgoblin I 4 (Hobgoblin A)".to_owned(),
            "Tritanium 1,500 (Hobgoblin A)".to_owned(),
        ]
    );
    assert!(ticked(&harness, "Reserve"));
    let tip = hover(&mut harness, "Reserve");
    assert!(
        tip.iter().any(|line| line == SCOPE_HOVER),
        "the Reserve hover: {tip:?}"
    );
    build_ui::close(&mut harness);

    build_ui::open_plan(&mut harness, "Hobgoblin A");
    build_ui::open_chip(&mut harness, "Stock");
    assert!(claimed(&harness).is_empty(), "{:?}", claimed(&harness));
    assert!(ticked(&harness, "Reserve"));
    let tip = hover(&mut harness, "Reserve");
    assert!(
        tip.iter().any(|line| line == SCOPE_HOVER),
        "the Reserve hover: {tip:?}"
    );
}

#[test]
fn an_unticked_reserve_leaves_the_plan_out_of_the_order() {
    let env = stock_environment();
    let (a, b) = reserving_pair(&env);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin A");
    build_ui::open_chip(&mut harness, "Stock");
    click_box(&mut harness, "Reserve");
    assert!(!ticked(&harness, "Reserve"));
    assert_eq!(store(&env).reserving_plans().expect("reserving"), vec![b]);
    // Out of the order, A is served after B and so sees what B claimed.
    assert!(!claimed(&harness).is_empty(), "A: {:?}", claimed(&harness));
    build_ui::close(&mut harness);

    build_ui::open_plan(&mut harness, "Hobgoblin B");
    build_ui::open_chip(&mut harness, "Stock");
    assert!(claimed(&harness).is_empty(), "{:?}", claimed(&harness));
    build_ui::close(&mut harness);
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");

    build_ui::open_plan(&mut harness, "Hobgoblin A");
    build_ui::open_chip(&mut harness, "Stock");
    click_box(&mut harness, "Reserve");
    assert!(ticked(&harness, "Reserve"));
    assert_eq!(
        store(&env).reserving_plans().expect("reserving"),
        vec![a, b]
    );
    // Back at the head of the order, A has nothing claimed from it.
    assert!(claimed(&harness).is_empty(), "A: {:?}", claimed(&harness));
    build_ui::close(&mut harness);

    build_ui::open_plan(&mut harness, "Hobgoblin B");
    build_ui::open_chip(&mut harness, "Stock");
    assert_eq!(
        claimed(&harness),
        vec![
            "Hobgoblin I 4 (Hobgoblin A)".to_owned(),
            "Tritanium 1,500 (Hobgoblin A)".to_owned(),
        ]
    );
    build_ui::close(&mut harness);
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("1"), "1");
}

#[test]
fn pasted_stock_cannot_reserve() {
    let env = stock_environment();
    let (_, b) = reserving_pair(&env);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin A");
    build_ui::open_chip(&mut harness, "Stock");
    assert!(ticked(&harness, "Reserve"));
    click_option(&mut harness, "Pasted");

    assert!(!has_tick(&harness, "Reserve"));
    assert!(!ticked_now(&harness));
    assert_eq!(store(&env).reserving_plans().expect("reserving"), vec![b]);
    build_ui::close(&mut harness);

    // A no longer reserves, so B sees the whole shared stock again.
    build_ui::open_plan(&mut harness, "Hobgoblin B");
    build_ui::open_chip(&mut harness, "Stock");
    assert!(claimed(&harness).is_empty(), "{:?}", claimed(&harness));
    build_ui::close(&mut harness);
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");
}

/// Whether any Reserve tick is on; pasted stock shows none.
fn ticked_now(harness: &Harness<'_, App>) -> bool {
    harness.query_all(by().role(Role::CheckBox)).any(|node| {
        node.accesskit_node().label().as_deref() == Some("Reserve")
            && node.accesskit_node().toggled() == Some(Toggled::True)
    })
}
