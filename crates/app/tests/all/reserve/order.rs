use super::*;

#[test]
fn claims_are_taken_in_the_plan_order_a_then_b() {
    let env = stock_environment();
    let a = make_plan(&env, "Hobgoblin A", 10, &[HOBGOBLIN_I], "");
    use_stock(&env, a, &[MAIN, ALT], only(&[JITA_4_4]));
    reserve(&env, a);
    let b = make_plan(&env, "Hobgoblin B", 2, &[HOBGOBLIN_I], "");
    use_stock(&env, b, &[MAIN], Places::All);
    reserve(&env, b);
    assign(&env, 501, b);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin A");
    assert_part(&mut harness, "Hobgoblin I", "Build", "10", Some("7"), "3");
    assert_buy(&harness, "Tritanium", "1,527", "1,500", "27");

    build_ui::open_plan(&mut harness, "Hobgoblin B");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("1"), "1");
    assert_buy(&harness, "Tritanium", "509", "509", MISSING);
}

#[test]
fn the_plan_served_first_takes_the_shared_units() {
    let env = stock_environment();
    let a = make_plan(&env, "Hobgoblin A", 10, &[HOBGOBLIN_I], "");
    use_stock(&env, a, &[MAIN, ALT], only(&[JITA_4_4]));
    reserve(&env, a);
    let b = make_plan(&env, "Hobgoblin B", 2, &[HOBGOBLIN_I], "");
    use_stock(&env, b, &[MAIN], Places::All);
    reserve(&env, b);
    assign(&env, 501, b);
    set_order(&env, &[b, a]);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin B");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");
    assert_buy(&harness, "Tritanium", "0", MISSING, MISSING);

    build_ui::open_plan(&mut harness, "Hobgoblin A");
    assert_part(&mut harness, "Hobgoblin I", "Build", "10", Some("6"), "4");
    assert_buy(&harness, "Tritanium", "2,036", "1,500", "536");
}

#[test]
fn a_plan_that_does_not_reserve_sees_every_claim() {
    let env = stock_environment();
    let a = make_plan(&env, "Hobgoblin A", 10, &[HOBGOBLIN_I], "");
    use_stock(&env, a, &[MAIN, ALT], only(&[JITA_4_4]));
    let b = make_plan(&env, "Hobgoblin B", 2, &[HOBGOBLIN_I], "");
    use_stock(&env, b, &[MAIN], Places::All);
    reserve(&env, b);
    assign(&env, 501, b);
    set_order(&env, &[b, a]);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin A");
    assert_part(&mut harness, "Hobgoblin I", "Build", "10", Some("6"), "4");
    assert_buy(&harness, "Tritanium", "2,036", "1,500", "536");
}

#[test]
fn a_saved_edit_changes_what_the_next_plan_gets() {
    let env = stock_environment();
    let a = make_plan(&env, "Hobgoblin A", 10, &[HOBGOBLIN_I], "");
    use_stock(&env, a, &[MAIN, ALT], only(&[JITA_4_4]));
    reserve(&env, a);
    let b = make_plan(&env, "Hobgoblin B", 2, &[HOBGOBLIN_I], "");
    use_stock(&env, b, &[MAIN], Places::All);
    reserve(&env, b);
    assign(&env, 501, b);

    let mut harness = start(&env, login());
    build_ui::open_plan(&mut harness, "Hobgoblin A");
    build_ui::open_chip(&mut harness, "Products");
    build_ui::enter(&mut harness, "Quantity Hobgoblin II", "3");
    build_ui::close(&mut harness);
    assert_eq!(
        store(&env).plan_products(a).expect("the products"),
        [mop_core::plan::PlanProduct {
            type_id: HOBGOBLIN_II,
            quantity: 3,
        }],
        "the quantity is saved at once"
    );

    build_ui::open_plan(&mut harness, "Hobgoblin B");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");
    assert_buy(&harness, "Tritanium", "0", MISSING, MISSING);
}
