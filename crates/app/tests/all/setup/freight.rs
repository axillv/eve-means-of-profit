use super::*;
use mop_core::freight::RateCard;
use mop_core::money::Rate;
use mop_core::volume::Volume;
use mop_sde::RouteKind;

#[test]
fn a_route_lists_its_jumps_and_a_second_add_says_it_exists() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    click_nth(&mut harness, "New route", 0);
    type_into(&mut harness, "From", "jita");
    type_into(&mut harness, "To", "kiai");
    click(&mut harness, "Kiainti");
    click_nth(&mut harness, "Add route", 0);
    assert!(shown(&harness, "Jita → Kiainti · 11 jumps · 12 high sec"));

    click_nth(&mut harness, "New route", 0);
    type_into(&mut harness, "From", "jita");
    type_into(&mut harness, "To", "kiainti");
    click_nth(&mut harness, "Add route", 0);
    assert!(shown(&harness, "This route already exists."));
}

#[test]
fn a_route_to_obe_has_no_high_sec_route() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    click_nth(&mut harness, "New route", 0);
    type_into(&mut harness, "From", "jita");
    type_into(&mut harness, "To", "obe");
    click_nth(&mut harness, "Add route", 0);
    assert!(shown(&harness, "Jita → Obe · 16 jumps · no high-sec route"));
}

#[test]
fn alliance_stores_its_rate_card_and_shows_the_map_jumps_until_overridden() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    add_route(&mut harness, "jita", "kiainti");
    click(&mut harness, "Jita → Kiainti · 11 jumps · 12 high sec");
    // The Freight services section's New adds a service to the chosen route.
    click_nth(&mut harness, "New", 0);
    type_into(&mut harness, "Name", "Alliance");
    type_into(&mut harness, "ISK/m³", "850");
    type_into(&mut harness, "Collateral %", "0.5");
    type_into(&mut harness, "Minimum", "5,000,000");
    type_into(&mut harness, "Max m³", "360,000");
    type_into(&mut harness, "Max collateral", "10,000,000,000");
    click_nth(&mut harness, "Save", 0);

    let route = folders.store().routes().unwrap()[0].id;
    let services = folders.store().services(route).unwrap();
    assert_eq!(services.len(), 1);
    let service = &services[0];
    assert_eq!(service.name, "Alliance");
    assert_eq!(
        service.card,
        RateCard {
            per_m3: Some(Money::from_ten_thousandths(8_500_000)),
            per_jump: None,
            per_contract: None,
            collateral: Some(Rate::from_ppm(5_000)),
            minimum: Some(Money::from_ten_thousandths(50_000_000_000)),
            max_m3: Some(Volume::from_ten_thousandths(3_600_000_000)),
            max_collateral: Some(Money::from_ten_thousandths(100_000_000_000_000)),
        }
    );
    assert_eq!(service.route_kind, RouteKind::Shortest);
    assert_eq!(service.jumps_override, None);
    assert!(shown(&harness, "11 (map)"));

    click_nth(&mut harness, "Edit", 0);
    type_into(&mut harness, "Jumps", "9");
    click_nth(&mut harness, "Save", 0);
    assert!(shown(&harness, "9"));
    assert_eq!(
        folders.store().services(route).unwrap()[0].jumps_override,
        Some(9)
    );
}

#[test]
fn a_contract_charge_is_saved_with_the_service_and_shown() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    add_route(&mut harness, "jita", "kiainti");
    click(&mut harness, "Jita → Kiainti · 11 jumps · 12 high sec");
    click_nth(&mut harness, "New", 0);
    type_into(&mut harness, "Name", "Alliance");
    type_into(&mut harness, "ISK/m³", "850");
    type_into(&mut harness, "ISK/contract", "5,000,000");
    click_nth(&mut harness, "Save", 0);

    let route = folders.store().routes().unwrap()[0].id;
    let services = folders.store().services(route).unwrap();
    assert_eq!(services.len(), 1);
    assert_eq!(
        services[0].card.per_m3,
        Some(Money::from_ten_thousandths(8_500_000))
    );
    assert_eq!(
        services[0].card.per_contract,
        Some(Money::from_ten_thousandths(50_000_000_000))
    );
    assert!(shown(&harness, "5,000,000.00"));

    click_nth(&mut harness, "Edit", 0);
    replace_into(&mut harness, "ISK/contract", "");
    click_nth(&mut harness, "Save", 0);
    assert_eq!(
        folders.store().services(route).unwrap()[0]
            .card
            .per_contract,
        None
    );
}

#[test]
fn each_bad_field_shows_its_error_and_disables_save() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    add_route(&mut harness, "jita", "kiainti");
    click(&mut harness, "Jita → Kiainti · 11 jumps · 12 high sec");
    click_nth(&mut harness, "New", 0);
    type_into(&mut harness, "Name", "Alliance");

    type_into(&mut harness, "ISK/m³", "8.50001");
    assert!(shown(
        &harness,
        "ISK/m³: The number has more decimals than are supported."
    ));
    assert!(disabled(&harness, "Save"));
    type_into(&mut harness, "ISK/m³", "");

    type_into(&mut harness, "Collateral %", "101");
    assert!(shown(
        &harness,
        "Collateral %: The number is outside the supported range."
    ));
    assert!(disabled(&harness, "Save"));
    type_into(&mut harness, "Collateral %", "");

    type_into(&mut harness, "Max m³", "1,00");
    assert!(shown(&harness, "Max m³: The text is not a valid number."));
    assert!(disabled(&harness, "Save"));
    type_into(&mut harness, "Max m³", "");

    for jumps in ["-1", "1001"] {
        type_into(&mut harness, "Jumps", jumps);
        assert!(shown(
            &harness,
            "Jumps: must be a whole number from 0 to 1,000"
        ));
        assert!(disabled(&harness, "Save"));
        type_into(&mut harness, "Jumps", "");
    }
}
