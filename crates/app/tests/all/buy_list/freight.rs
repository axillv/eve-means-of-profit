use super::*;

use mop_core::freight::Packing;
use mop_store::RouteEnd;

#[test]
fn the_freight_popover_lists_every_service_with_its_charge() {
    let world = World::new();
    let mut harness = complete_list_sized(&world, &standard_services(), 1640.0);
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Alliance");
    assert_eq!(footer_value(&harness, "Freight"), "109,915");
    open_chip(&mut harness, "Freight");
    for option in ["Cheapest", "Alliance", "Haulers"] {
        assert!(shown(&harness, option), "{option:?} is listed");
    }
    let alliance = hover_option_lines(&mut harness, "Alliance").join("\n");
    assert!(alliance.contains("1: 121.10 m³"), "{alliance:?}");
    assert!(alliance.contains("109,914.68"), "{alliance:?}");
    let haulers = hover_option_lines(&mut harness, "Haulers").join("\n");
    assert!(haulers.contains("3,013,959.36"), "{haulers:?}");
}

#[test]
fn choosing_haulers_changes_the_freight_and_saves_the_service() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    pick(&mut harness, "Freight", "Haulers");
    harness.run_steps(4);
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Haulers");
    assert_eq!(footer_value(&harness, "Freight"), "3M");
    assert_eq!(
        footer_hover_lines(&mut harness, "Freight"),
        vec!["Collateral 1,395,936.00".to_owned()]
    );
    let id = harness.state().build_plan().expect("a plan on screen");
    let env = lock_folders(&world);
    let mut store = Store::open(&env[0].data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let route = store.routes().expect("the routes")[0].id;
    let haulers = store
        .services(route)
        .expect("the services")
        .into_iter()
        .find(|service| service.name == "Haulers")
        .expect("Haulers is saved")
        .id;
    let saved = store.plan(id).expect("the plan").expect("a saved plan");
    assert_eq!(saved.service, Some(haulers));
}

#[test]
fn no_freight_is_an_empty_quote() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    pick(&mut harness, "Freight", "Not counted");
    harness.run_steps(4);
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Not counted");
    // With no route the footer has no Freight pair, only the chip value names it.
    assert_eq!(beside(&harness, "Freight"), vec!["Not counted".to_owned()]);
    assert_eq!(footer_value(&harness, "Cost"), "1.4M");
    let lines = cost_lines(&mut harness);
    assert!(
        lines.iter().any(|line| line == "To buy 1,395,936.00"),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("Freight ")),
        "{lines:?}"
    );
    assert!(footer_hover_lines(&mut harness, "Volume").is_empty());
}

#[test]
fn a_minimum_charge_packs_two_contracts_at_twenty_million_either_way() {
    let world = World::new();
    let bulk = (
        "Bulk",
        RateCard {
            per_m3: Some(per_m3(1_000)),
            minimum: Some(per_m3(10_000_000)),
            max_m3: Some(Volume::from_ten_thousandths(100 * 10_000)),
            ..RateCard::default()
        },
        RouteKind::Shortest,
        None,
    );
    let mut harness = complete_list(&world, std::slice::from_ref(&bulk));
    assert_eq!(footer_value(&harness, "Freight"), "20M");
    open_chip(&mut harness, "Freight");
    let contracts = hover_option_lines(&mut harness, "Bulk");
    assert_eq!(
        contracts
            .iter()
            .filter(|line| line.starts_with("1:") || line.starts_with("2:"))
            .count(),
        2,
        "{contracts:?}"
    );
    click(&mut harness, "Top up the last contract");
    harness.run_steps(4);
    assert_eq!(footer_value(&harness, "Freight"), "20M");
    let contracts = hover_option_lines(&mut harness, "Bulk");
    assert_eq!(
        contracts
            .iter()
            .filter(|line| line.starts_with("1:") || line.starts_with("2:"))
            .count(),
        2,
        "{contracts:?}"
    );
    let id = harness.state().build_plan().expect("a plan on screen");
    let env = lock_folders(&world);
    let mut store = Store::open(&env[0].data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let saved = store.plan(id).expect("the plan").expect("a saved plan");
    assert_eq!(saved.packing, Packing::FillOnly);
}

#[test]
fn top_up_moves_units_into_the_last_contract_and_turning_it_off_packs_them_in_order() {
    let world = World::new();
    // Each contract pays at least 60,000 ISK. With top-up on, the last contract is filled to 62 m³
    // and the first, at 58.5 m³, pays its minimum: 122,000.00. Off, 100 m³ and 20.5 m³ pay 160,000.00.
    let minimum = (
        "Minimum",
        RateCard {
            per_m3: Some(per_m3(1_000)),
            minimum: Some(per_m3(60_000)),
            max_m3: Some(Volume::from_ten_thousandths(100 * 10_000)),
            ..RateCard::default()
        },
        RouteKind::Shortest,
        None,
    );
    let mut harness = complete_list(&world, std::slice::from_ref(&minimum));
    // Top-up is on by default.
    assert_eq!(footer_value(&harness, "Freight"), "122,000");
    open_chip(&mut harness, "Freight");
    let on = hover_option_lines(&mut harness, "Minimum");
    assert_eq!(
        on.iter()
            .filter(|line| line.starts_with("1:") || line.starts_with("2:"))
            .count(),
        2,
        "{on:?}"
    );
    click(&mut harness, "Top up the last contract");
    harness.run_steps(4);
    assert_eq!(footer_value(&harness, "Freight"), "160,000");
    let off = hover_option_lines(&mut harness, "Minimum");
    assert_eq!(
        off.iter()
            .filter(|line| line.starts_with("1:") || line.starts_with("2:"))
            .count(),
        2,
        "{off:?}"
    );
}

#[test]
fn a_service_that_cannot_carry_an_item_is_not_chosen() {
    let world = World::new();
    // A contract holds 1 m³; one Hobgoblin I is 5 m³.
    let tiny = (
        "Tiny",
        RateCard {
            per_m3: Some(per_m3(850)),
            max_m3: Some(Volume::from_ten_thousandths(10_000)),
            ..RateCard::default()
        },
        RouteKind::Shortest,
        None,
    );
    let mut services = standard_services();
    services.push(tiny);
    let mut harness = complete_list_sized(&world, &services, 1640.0);
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Alliance");
    assert_eq!(footer_value(&harness, "Freight"), "109,915");
    open_chip(&mut harness, "Freight");
    assert!(shown(&harness, "Tiny"), "Tiny is listed");
    assert!(
        shown(&harness, "cannot carry Hobgoblin I"),
        "Tiny says why it is not chosen"
    );
}

#[test]
fn the_earlier_service_wins_a_tie_for_the_cheapest() {
    let world = World::new();
    let mut services = standard_services();
    // The same rate card and route as Alliance, saved after it.
    services.push((
        "Twin",
        RateCard {
            per_m3: Some(per_m3(850)),
            collateral: Some(Rate::from_ppm(5_000)),
            ..RateCard::default()
        },
        RouteKind::Shortest,
        None,
    ));
    let mut harness = complete_list(&world, &services);
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Alliance");
    assert_eq!(footer_value(&harness, "Freight"), "109,915");
    open_chip(&mut harness, "Freight");
    assert!(shown(&harness, "Twin"), "Twin is listed");
}

#[test]
fn haulers_is_saved_and_falls_back_to_the_cheapest_once_deleted() {
    let world = World::new();
    let env = make_env(&standard_services());
    let mut harness = start(&env, &world);
    harness.run();
    buy_list_for(&mut harness);
    settle(&mut harness, "Updated 4 min ago");
    pick(&mut harness, "Freight", "Haulers");
    harness.run_steps(4);
    assert_eq!(footer_value(&harness, "Freight"), "3M");

    let id = harness.state().build_plan().expect("a plan on screen");
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let route = store.routes().expect("the routes")[0].id;
    let haulers = store
        .services(route)
        .expect("the services")
        .into_iter()
        .find(|service| service.name == "Haulers")
        .expect("Haulers is saved")
        .id;
    let saved = store.plan(id).expect("the plan").expect("a saved plan");
    assert_eq!(saved.service, Some(haulers));

    store.delete_service(haulers).expect("Haulers is deleted");
    drop(harness);
    // A new app opens the plan from the store and downloads the prices again.
    let mut harness = start(&env, &world);
    harness.run();
    settle(&mut harness, "Updated 4 min ago");
    wait_for_row(&mut harness, Card::Buy, "Robotics");
    assert_eq!(footer_value(&harness, "Freight"), "109,915");
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Alliance");
}

#[test]
fn a_cheaper_second_service_is_the_cheapest() {
    let world = World::new();
    let cheap = (
        "Cheap",
        RateCard {
            per_m3: Some(per_m3(100)),
            ..RateCard::default()
        },
        RouteKind::Shortest,
        None,
    );
    let mut services = standard_services();
    services.push(cheap);
    let harness = complete_list(&world, &services);
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Cheap");
    assert_eq!(footer_value(&harness, "Freight"), "12,110");
}

#[test]
fn a_region_route_is_listed_by_its_name_and_a_jump_price_asks_for_jumps() {
    let world = World::new();
    let env = make_env(&standard_services());
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let forge = RouteEnd::Region(10_000_002);
        let route = store
            .add_route_between(forge, forge)
            .expect("the route is saved");
        let flat = RateCard {
            per_contract: Some(Money::from_ten_thousandths(50_000_000_000)),
            ..RateCard::default()
        };
        store
            .add_service(route, "Forge Local", &flat, RouteKind::Shortest, None)
            .expect("the flat service is saved");
        let jumps = RateCard {
            per_jump: Some(Money::from_ten_thousandths(2_500_000_000)),
            ..RateCard::default()
        };
        store
            .add_service(route, "Jump courier", &jumps, RouteKind::Shortest, None)
            .expect("the jump service is saved");
    }
    let mut harness = start_sized(&env, &world, 1280.0);
    harness.run();
    crate::ui::wait_for_app(&mut harness);
    buy_list_for(&mut harness);
    settle(&mut harness, "Updated 4 min ago");
    lock_folders(&world).push(env);

    pick(&mut harness, "Freight", "The Forge");
    harness.run_steps(4);
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Forge Local");
    assert_eq!(footer_value(&harness, "Freight"), "5M");
    open_chip(&mut harness, "Freight");
    assert!(
        shown(&harness, "Set Jumps for this service."),
        "a jump price on a region route names what is missing"
    );
    crate::ui::picture(&mut harness, "build-freight-region");
}
