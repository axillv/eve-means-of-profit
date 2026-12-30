use super::*;
use crate::ui;
use eve_means_of_profit::freight_presets::PRESETS;
use mop_core::freight::RateCard;
use mop_core::money::Rate;
use mop_core::volume::Volume;
use mop_sde::RouteKind;
use mop_store::RouteEnd;
use mop_store::hubs::Hauling;

/// The rect of the button whose accessible name is `name`, or starts with `name` and a space.
fn button_rect(harness: &Harness<'_, App>, name: &str) -> egui::Rect {
    harness
        .query_all_by(|node| {
            node.role() == Role::Button
                && node
                    .label()
                    .is_some_and(|label| label == name || label.starts_with(&format!("{name} ")))
        })
        .next()
        .unwrap_or_else(|| panic!("no button named {name}"))
        .rect()
}

/// Clicks the first button whose accessible name is `name`, or starts with `name` and a space.
fn click_button(harness: &mut Harness<'_, App>, name: &str) {
    let at = button_rect(harness, name).center();
    harness.hover_at(at);
    harness.run_steps(1);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(1);
    }
    harness.run_steps(3);
}

/// Opens a search dropdown by its label, searches for `query` and clicks the result named `name`.
fn choose_system(
    harness: &mut Harness<'_, App>,
    field: &str,
    search_label: &str,
    query: &str,
    name: &str,
) {
    click_button(harness, field);
    type_into(harness, search_label, query);
    ui::click(harness, name);
}

fn open_new_service(harness: &mut Harness<'_, App>) {
    ui::click(harness, "+ Service");
}

/// Opens the new-service form and fills its name and both ends from the map.
fn start_service(harness: &mut Harness<'_, App>, name: &str, from_label: &str, to_label: &str) {
    open_new_service(harness);
    type_into(harness, "Name", name);
    choose_system(harness, "From", "Search From", from_label, "Jita");
    choose_system(harness, "To", "Search To", to_label, to_label_cap(to_label));
}

fn to_label_cap(name: &str) -> &str {
    match name {
        "kiainti" => "Kiainti",
        "obe" => "Obe",
        other => other,
    }
}

/// The text in the text field with this caption; empty when it has none.
fn field_text(harness: &Harness<'_, App>, caption: &str) -> String {
    harness
        .query_all_by_label(caption)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .unwrap_or_else(|| panic!("no text field captioned {caption}"))
        .accesskit_node()
        .value()
        .as_deref()
        .unwrap_or_default()
        .to_owned()
}

fn route(folders: &Folders, from: u32, to: u32) -> i64 {
    let mut store = folders.store();
    if let Some(route) = store
        .routes()
        .unwrap()
        .into_iter()
        .find(|route| route.from == RouteEnd::System(from) && route.to == RouteEnd::System(to))
    {
        return route.id;
    }
    store.add_route(from, to).expect("a route")
}

/// The route from The Forge to The Forge, added when it is missing.
fn forge_route(folders: &Folders) -> i64 {
    let forge = RouteEnd::Region(10_000_002);
    let mut store = folders.store();
    if let Some(route) = store
        .routes()
        .unwrap()
        .into_iter()
        .find(|route| route.from == forge && route.to == forge)
    {
        return route.id;
    }
    store.add_route_between(forge, forge).expect("a route")
}

fn service(folders: &Folders, route: i64, name: &str, card: &RateCard) -> i64 {
    folders
        .store()
        .add_service(route, name, card, RouteKind::Shortest, None)
        .expect("a service")
}

fn hub_using(folders: &Folders, name: &str, service_id: i64) {
    let mut store = folders.store();
    let id = store.add_hub(name).expect("a hub");
    let mut hub = store.hub(id).expect("the hub");
    hub.hauling = Hauling::Service;
    hub.service = Some(service_id);
    store.save_hub(&hub).expect("the hub saves");
}

#[test]
fn a_route_lists_its_jumps_and_a_second_service_reuses_it() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    assert!(ui::shown(&harness, "No services"));

    open_new_service(&mut harness);
    type_into(&mut harness, "Name", "Alliance");
    choose_system(&mut harness, "From", "Search From", "jita", "Jita");
    choose_system(&mut harness, "To", "Search To", "kiai", "Kiainti");
    assert!(
        ui::shown(&harness, "from map: 11"),
        "the jumps come from the star map"
    );
    ui::click(&mut harness, "Save");
    assert!(ui::on_row(&harness, "Alliance", &["Jita → Kiainti"]));

    open_new_service(&mut harness);
    type_into(&mut harness, "Name", "PushX");
    choose_system(&mut harness, "From", "Search From", "jita", "Jita");
    choose_system(&mut harness, "To", "Search To", "kiai", "Kiainti");
    ui::click(&mut harness, "Save");

    let mut store = folders.store();
    assert_eq!(store.routes().unwrap().len(), 1, "both use one route");
    let route = store.routes().unwrap()[0].id;
    let services = store.services(route).unwrap();
    assert_eq!(services.len(), 2);
    assert_eq!(
        services.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        vec!["Alliance", "PushX"],
        "services are ordered by name"
    );
}

#[test]
fn a_route_to_obe_has_no_high_sec_route() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    open_new_service(&mut harness);
    type_into(&mut harness, "Name", "PushX");
    choose_system(&mut harness, "From", "Search From", "jita", "Jita");
    choose_system(&mut harness, "To", "Search To", "obe", "Obe");
    assert!(ui::shown(&harness, "from map: 16"));
    ui::click(&mut harness, "High-sec only");
    assert!(ui::shown(&harness, "no route"));
    ui::click(&mut harness, "Shortest");
    assert!(ui::shown(&harness, "from map: 16"));
}

#[test]
fn alliance_stores_its_rate_card_and_shows_the_map_jumps_until_overridden() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    start_service(&mut harness, "Alliance", "jita", "kiainti");
    assert!(ui::shown(&harness, "from map: 11"));
    type_into(&mut harness, "Rate", "850");
    type_into(&mut harness, "Collateral", "0.5");
    type_into(&mut harness, "Minimum", "5,000,000");
    type_into(&mut harness, "Max contract", "360,000");
    type_into(&mut harness, "Max collateral", "10,000,000,000");
    ui::click(&mut harness, "Save");

    let mut store = folders.store();
    let route = store.routes().unwrap()[0].id;
    let services = store.services(route).unwrap();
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
    assert!(ui::shown(&harness, "from map: 11"));
    assert!(ui::on_row(
        &harness,
        "Alliance",
        &["Jita → Kiainti", "850.00", "0.5%", "360,000"]
    ));

    type_into(&mut harness, "Jumps", "9");
    ui::click(&mut harness, "Save");
    assert_eq!(
        folders.store().services(route).unwrap()[0].jumps_override,
        Some(9)
    );
    assert_eq!(field_text(&harness, "Jumps"), "9");
}

#[test]
fn a_contract_charge_is_saved_with_the_service_and_shown() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    start_service(&mut harness, "Alliance", "jita", "kiainti");
    type_into(&mut harness, "Rate", "850");
    type_into(&mut harness, "Contract rate", "5,000,000");
    ui::click(&mut harness, "Save");

    let mut store = folders.store();
    let route = store.routes().unwrap()[0].id;
    let services = store.services(route).unwrap();
    assert_eq!(services.len(), 1);
    assert_eq!(
        services[0].card.per_m3,
        Some(Money::from_ten_thousandths(8_500_000))
    );
    assert_eq!(
        services[0].card.per_contract,
        Some(Money::from_ten_thousandths(50_000_000_000))
    );
    assert!(ui::on_row(
        &harness,
        "Alliance",
        &["Jita → Kiainti", "850.00", "5,000,000"]
    ));

    replace_into(&mut harness, "Contract rate", "");
    ui::click(&mut harness, "Save");
    assert_eq!(
        folders.store().services(route).unwrap()[0]
            .card
            .per_contract,
        None
    );
    assert!(!ui::on_row(&harness, "Alliance", &["5,000,000"]));
    assert!(ui::on_row(&harness, "Alliance", &["850.00"]));
}

#[test]
fn each_bad_field_shows_its_error_and_disables_save() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    start_service(&mut harness, "Alliance", "jita", "kiainti");

    type_into(&mut harness, "Rate", "8.50001");
    assert!(ui::shown(
        &harness,
        "Rate: The number has more decimals than are supported."
    ));
    assert!(disabled(&harness, "Save"));
    replace_into(&mut harness, "Rate", "");

    type_into(&mut harness, "Collateral", "101");
    assert!(ui::shown(
        &harness,
        "Collateral: The number is outside the supported range."
    ));
    assert!(disabled(&harness, "Save"));
    replace_into(&mut harness, "Collateral", "");

    type_into(&mut harness, "Max contract", "1,00");
    assert!(ui::shown(
        &harness,
        "Max contract: The text is not a valid number."
    ));
    assert!(disabled(&harness, "Save"));
    replace_into(&mut harness, "Max contract", "");

    for jumps in ["-1", "1001"] {
        type_into(&mut harness, "Jumps", jumps);
        assert!(ui::shown(
            &harness,
            "Jumps: must be a whole number from 0 to 1,000"
        ));
        assert!(disabled(&harness, "Save"));
        replace_into(&mut harness, "Jumps", "");
    }
}

#[test]
fn a_new_service_needs_a_name_and_both_ends_before_save() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    open_new_service(&mut harness);
    assert!(ui::shown(&harness, "New service"));
    assert!(disabled(&harness, "Save"));
    type_into(&mut harness, "Name", "Alliance");
    assert!(disabled(&harness, "Save"));
    choose_system(&mut harness, "From", "Search From", "jita", "Jita");
    assert!(disabled(&harness, "Save"));
    choose_system(&mut harness, "To", "Search To", "kiai", "Kiainti");
    assert!(!disabled(&harness, "Save"));
}

#[test]
fn clicking_a_row_opens_its_editor_with_the_saved_values_and_used_by() {
    let folders = Folders::new();
    let route = route(&folders, 30_000_142, 30_000_189);
    let card = RateCard {
        per_m3: Some(Money::from_ten_thousandths(8_500_000)),
        collateral: Some(Rate::from_ppm(5_000)),
        max_m3: Some(Volume::from_ten_thousandths(3_600_000_000)),
        ..RateCard::default()
    };
    let id = service(&folders, route, "Alliance", &card);
    hub_using(&folders, "Amamake", id);
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "Alliance");

    assert!(ui::shown(&harness, "Used by Amamake"));
    assert_eq!(field_text(&harness, "Name"), "Alliance");
    assert_eq!(field_text(&harness, "Rate"), "850.00");
    assert_eq!(field_text(&harness, "Collateral"), "0.5");
    assert_eq!(field_text(&harness, "Max contract"), "360,000");
    assert!(ui::on_row(
        &harness,
        "Alliance",
        &["Jita → Kiainti", "850.00", "0.5%", "360,000"]
    ));
}

#[test]
fn cancel_puts_the_saved_values_back_and_selecting_another_row_drops_changes() {
    let folders = Folders::new();
    let route = route(&folders, 30_000_142, 30_000_189);
    let card = RateCard {
        per_m3: Some(Money::from_ten_thousandths(8_500_000)),
        ..RateCard::default()
    };
    service(&folders, route, "Alliance", &card);
    service(&folders, route, "PushX", &card);
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "Alliance");
    replace_into(&mut harness, "Name", "Changed");
    ui::click(&mut harness, "Cancel");
    assert_eq!(field_text(&harness, "Name"), "Alliance");

    replace_into(&mut harness, "Name", "Changed");
    ui::click(&mut harness, "PushX");
    assert_eq!(field_text(&harness, "Name"), "PushX");
    let services = folders.store().services(route).unwrap();
    assert_eq!(
        services.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        vec!["Alliance", "PushX"]
    );
}

#[test]
fn changing_a_route_keeps_the_service_id_and_removes_an_empty_route() {
    let folders = Folders::new();
    let route = route(&folders, 30_000_142, 30_000_189);
    let card = RateCard {
        per_m3: Some(Money::from_ten_thousandths(8_500_000)),
        collateral: Some(Rate::from_ppm(5_000)),
        ..RateCard::default()
    };
    let id = service(&folders, route, "Alliance", &card);
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "Alliance");
    choose_system(&mut harness, "To", "Search To", "obe", "Obe");
    ui::click(&mut harness, "Save");

    let mut store = folders.store();
    let routes = store.routes().unwrap();
    assert_eq!(routes.len(), 1, "the old empty route is deleted");
    let moved_route = routes[0].id;
    assert_eq!(routes[0].to, RouteEnd::System(30_000_205));
    let services = store.services(moved_route).unwrap();
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].id, id, "the service keeps its id");
    assert_eq!(services[0].card, card);
    assert!(ui::on_row(&harness, "Alliance", &["Jita → Obe"]));
}

#[test]
fn another_destination_for_a_hubs_service_is_saved_as_a_new_one() {
    let folders = Folders::new();
    let kiainti = route(&folders, 30_000_142, 30_000_189);
    let card = RateCard {
        per_m3: Some(Money::from_ten_thousandths(3_000_000)),
        collateral: Some(Rate::from_ppm(10_000)),
        ..RateCard::default()
    };
    let id = folders
        .store()
        .add_service(kiainti, "Alliance", &card, RouteKind::Shortest, Some(15))
        .expect("a service");
    hub_using(&folders, "Amamake", id);
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "Alliance");
    assert!(ui::shown(&harness, "Used by Amamake"));
    assert!(!ui::shown(&harness, "Save as new"));
    choose_system(&mut harness, "To", "Search To", "obe", "Obe");
    assert!(ui::shown(&harness, "Amamake keeps Jita → Kiainti"));
    assert_eq!(
        field_text(&harness, "Jumps"),
        "",
        "the map counts the jumps"
    );
    harness.set_size(vec2(1280.0, 720.0));
    ui::snapshot(&mut harness, "settings-freight-new-route");
    ui::click(&mut harness, "Save as new");

    let mut store = folders.store();
    let kept = store.services(kiainti).unwrap();
    assert_eq!(kept.len(), 1, "the hub's service is still there");
    assert_eq!((kept[0].id, &kept[0].card), (id, &card));
    assert_eq!(kept[0].jumps_override, Some(15));
    let hub = store.hubs().unwrap().into_iter().next().unwrap();
    assert_eq!(hub.service, Some(id), "the hub keeps its freight");
    let obe = store
        .routes()
        .unwrap()
        .into_iter()
        .find(|route| route.to == RouteEnd::System(30_000_205))
        .expect("the new route");
    let added = store.services(obe.id).unwrap();
    assert_eq!(added.len(), 1);
    assert_ne!(added[0].id, id);
    assert_eq!(
        (added[0].name.as_str(), &added[0].card),
        ("Alliance", &card)
    );
    assert_eq!(added[0].jumps_override, None);
}

#[test]
fn a_service_a_plan_uses_on_its_route_shows_the_in_use_error() {
    let folders = Folders::new();
    let route_id = route(&folders, 30_000_142, 30_000_189);
    let card = RateCard {
        per_m3: Some(Money::from_ten_thousandths(8_500_000)),
        ..RateCard::default()
    };
    let id = service(&folders, route_id, "Alliance", &card);
    let product = folders.sde().find_exact("Hobgoblin II").unwrap().unwrap();
    folders
        .store()
        .create_plan(
            &PlanRecord {
                id: 0,
                name: "Hobgoblin 10".to_owned(),
                product,
                quantity: 10,
                build: BTreeSet::new(),
                me: BTreeMap::new(),
                manufacturing: None,
                reactions: None,
                price_rule: PriceRule::WalkSell,
                route: Some(route_id),
                service: Some(id),
                packing: Packing::TopUp,
                pasted_stock: String::new(),
                created_at: NOW,
                updated_at: NOW,
            },
            NOW,
        )
        .unwrap();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "Alliance");
    choose_system(&mut harness, "To", "Search To", "obe", "Obe");
    ui::click(&mut harness, "Save");

    assert!(ui::shown(&harness, "In use by: Hobgoblin 10"));
    let mut store = folders.store();
    let unchanged = &store.services(route_id).unwrap()[0];
    assert_eq!(unchanged.id, id);
    assert_eq!(unchanged.card, card);
    let routes = store.routes().unwrap();
    assert_eq!(store.services(routes[0].id).unwrap().len(), 1);
}

#[test]
fn deleting_a_service_removes_its_route_when_no_service_is_left() {
    let folders = Folders::new();
    let route = route(&folders, 30_000_142, 30_000_189);
    service(
        &folders,
        route,
        "Alliance",
        &RateCard {
            per_m3: Some(Money::from_ten_thousandths(8_500_000)),
            ..RateCard::default()
        },
    );
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "Alliance");
    ui::click(&mut harness, "Delete");
    assert!(ui::shown(&harness, "No services"));
    let mut store = folders.store();
    assert!(store.routes().unwrap().is_empty());
}

#[test]
fn the_freight_services_picture_for_the_owner_is_taken() {
    let folders = Folders::new();
    let jita = 30_000_142;
    let kiainti = 30_000_189;
    let amamake = route(&folders, jita, kiainti);
    let first = service(
        &folders,
        amamake,
        "Alliance courier",
        &RateCard {
            per_m3: Some(Money::from_ten_thousandths(3_000_000)),
            collateral: Some(Rate::from_ppm(10_000)),
            max_m3: Some(Volume::from_ten_thousandths(3_600_000_000)),
            ..RateCard::default()
        },
    );
    hub_using(&folders, "Amamake", first);
    let forge = forge_route(&folders);
    service(
        &folders,
        forge,
        "Forge Local",
        &RateCard {
            per_contract: Some(Money::from_ten_thousandths(50_000_000_000)),
            ..RateCard::default()
        },
    );
    folders
        .store()
        .add_service(
            forge,
            "PushX",
            &PRESETS[0].card,
            PRESETS[0].route_kind,
            None,
        )
        .expect("a service");
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    ui::hide_database_size(&harness);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "Alliance courier");
    assert!(ui::shown(&harness, "Used by Amamake"));
    ui::click(&mut harness, "PushX");
    harness.run_steps(3);
    ui::picture(&mut harness, "settings-freight");
}

#[test]
fn the_pushx_preset_opens_a_new_service_and_saves_its_rates() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "PushX");
    // Fails when the cards keep asking for repaints.
    harness.run();
    assert_eq!(field_text(&harness, "Name"), "PushX");
    choose_system(&mut harness, "From", "Search From", "jita", "Jita");
    choose_system(&mut harness, "To", "Search To", "kiainti", "Kiainti");
    ui::click(&mut harness, "Save");
    harness.run_steps(3);
    let mut store = folders.store();
    let routes = store.routes().unwrap();
    let services = store.services(routes[0].id).unwrap();
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].name, "PushX");
    assert_eq!(services[0].card, PRESETS[0].card);
    assert_eq!(services[0].route_kind, RouteKind::HighSecOnly);
}

#[test]
fn editing_a_saved_preset_service_leaves_the_preset_unchanged() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "PushX");
    choose_system(&mut harness, "From", "Search From", "jita", "Jita");
    choose_system(&mut harness, "To", "Search To", "kiainti", "Kiainti");
    ui::click(&mut harness, "Save");
    harness.run_steps(3);

    replace_into(&mut harness, "Name", "My PushX");
    replace_into(&mut harness, "Jump rate", "2,000,000");
    ui::click(&mut harness, "Save");
    harness.run_steps(3);

    let mut store = folders.store();
    let routes = store.routes().unwrap();
    let services = store.services(routes[0].id).unwrap();
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].name, "My PushX");
    assert_eq!(
        services[0].card.per_jump,
        Some(Money::parse_isk("2,000,000.00").expect("a rate"))
    );
    assert_eq!(PRESETS[0].name, "PushX");
    assert_eq!(
        PRESETS[0].card.per_jump,
        Some(Money::parse_isk("1,500,000.00").expect("a rate"))
    );
    assert_eq!(
        PRESETS[0].card.per_contract,
        Some(Money::parse_isk("1,500,000.00").expect("a rate"))
    );
}

#[test]
fn a_region_route_is_labelled_and_removed_with_its_service() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    open_new_service(&mut harness);
    type_into(&mut harness, "Name", "Forge Local");
    choose_system(
        &mut harness,
        "From",
        "Search From",
        "forge",
        "The Forge (region)",
    );
    choose_system(
        &mut harness,
        "To",
        "Search To",
        "forge",
        "The Forge (region)",
    );
    assert!(ui::shown(&harness, "varies by system"));
    type_into(&mut harness, "Contract rate", "5,000,000");
    ui::click(&mut harness, "Save");
    harness.run_steps(3);
    let mut store = folders.store();
    let routes = store.routes().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].from, RouteEnd::Region(10_000_002));
    assert_eq!(routes[0].to, RouteEnd::Region(10_000_002));
    assert!(ui::shown(&harness, "The Forge"));
    ui::click(&mut harness, "Forge Local");
    ui::click(&mut harness, "Delete");
    assert!(ui::shown(&harness, "No services"));
    assert!(folders.store().routes().unwrap().is_empty());
}

#[test]
fn a_system_service_moved_to_a_region_route_shows_the_region_names() {
    let folders = Folders::new();
    let jita_kiainti = route(&folders, 30_000_142, 30_000_189);
    service(
        &folders,
        jita_kiainti,
        "Alliance",
        &RateCard {
            per_m3: Some(Money::from_ten_thousandths(8_500_000)),
            ..RateCard::default()
        },
    );
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    ui::click(&mut harness, "Alliance");
    choose_system(
        &mut harness,
        "From",
        "Search From",
        "forge",
        "The Forge (region)",
    );
    choose_system(
        &mut harness,
        "To",
        "Search To",
        "forge",
        "The Forge (region)",
    );
    ui::click(&mut harness, "Save");
    harness.run_steps(3);
    let routes = folders.store().routes().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].from, RouteEnd::Region(10_000_002));
    ui::click(&mut harness, "Alliance");
    assert!(ui::shown(&harness, "From The Forge (region)"));
    assert!(ui::shown(&harness, "To The Forge (region)"));
}

#[test]
fn a_search_that_finds_many_systems_still_lists_regions() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    open_new_service(&mut harness);
    click_button(&mut harness, "From");
    type_into(&mut harness, "Search From", "e");
    harness.run_steps(3);
    let regions = harness
        .query_all_by(|node| {
            node.label()
                .is_some_and(|label| label.ends_with(" (region)"))
        })
        .count();
    assert!(regions > 0, "a region is offered beside the systems");
    assert!(regions <= 3, "at most three regions are listed");
}
