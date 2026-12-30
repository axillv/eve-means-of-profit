//! The Display and About sections, at the size their pictures are judged at and on a small window.
use super::*;

#[test]
fn the_display_picture_is_taken() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    open_section(&mut harness, "Display");
    crate::ui::snapshot(&mut harness, "settings-display");
}

#[test]
fn the_data_logs_picture_is_taken() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    crate::ui::set_shown_path(
        &harness,
        "~/Library/Application Support/eve-means-of-profit",
    );
    open_section(&mut harness, "Data and logs");
    crate::ui::snapshot(&mut harness, "settings-data-logs");
}

#[test]
fn the_change_folder_picture_is_taken() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    harness.state_mut().shared_mut().config_dir = folders.config.clone();
    crate::ui::set_shown_path(
        &harness,
        "~/Library/Application Support/eve-means-of-profit",
    );
    open_section(&mut harness, "Data and logs");
    click(&mut harness, "Change folder");
    harness.ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::NULL,
            eve_means_of_profit::settings_window::StubPickFolder(Some(PathBuf::from(
                r"D:\EVE-MOP\data",
            ))),
        );
    });
    click(&mut harness, "Choose folder…");
    harness.run_steps(2);
    assert!(shown(&harness, "Change data folder"));
    assert!(shown(&harness, "New folder"));
    crate::ui::snapshot(&mut harness, "settings-data-logs-change");
}

#[test]
fn the_about_picture_is_taken() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    open_section(&mut harness, "About");
    crate::ui::snapshot(&mut harness, "settings-about");
}

#[test]
fn a_small_window_keeps_every_display_button_inside_its_card() {
    let folders = Folders::new();
    let size = vec2(840.0, 509.0);
    let mut harness = start_at(&folders, size);
    open_section(&mut harness, "Display");
    for label in ["200%", "Check now"] {
        reveal_nth(&mut harness, label, 0);
        let rect = harness.get_by_label(label).rect();
        assert!(rect.right() <= size.x - 32.0, "{label} ends at {rect:?}");
    }
    crate::ui::snapshot(&mut harness, "settings-display-small");
}

#[test]
fn a_small_window_keeps_every_data_button_inside_its_card() {
    let folders = Folders::new();
    let size = vec2(840.0, 509.0);
    let mut harness = start_at(&folders, size);
    harness.state_mut().shared_mut().data_dir = PathBuf::from("/data/eve-means-of-profit");
    open_section(&mut harness, "Data and logs");
    for label in [
        "Change folder",
        "Open folder",
        "Copy path",
        "Open log folder",
        "Save log file",
    ] {
        reveal_nth(&mut harness, label, 0);
        let rect = harness.get_by_label(label).rect();
        assert!(rect.right() <= size.x - 32.0, "{label} ends at {rect:?}");
    }
    crate::ui::snapshot(&mut harness, "settings-data-logs-small");
}

#[test]
fn a_table_stays_inside_its_card_on_a_small_window() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(840.0, 509.0));
    open_section(&mut harness, "Price history");
    crate::ui::snapshot(&mut harness, "settings-price-history-small");
}

#[test]
fn a_number_style_picked_while_a_service_is_open_never_changes_its_rates() {
    let folders = Folders::new();
    let card = {
        let mut store = folders.store();
        let sde = folders.sde();
        let jita = sde.find_system("Jita").unwrap().expect("Jita");
        let perimeter = sde.find_system("Perimeter").unwrap().expect("Perimeter");
        let route = store.add_route(jita, perimeter).unwrap();
        let card = mop_core::freight::RateCard {
            per_jump: Some(Money::parse_isk("300,000").unwrap()),
            ..Default::default()
        };
        store
            .add_service(route, "PushX", &card, mop_sde::RouteKind::Shortest, None)
            .unwrap();
        card
    };
    let mut harness = start(&folders);
    open_section(&mut harness, "Freight services");
    click(&mut harness, "PushX");
    open_section(&mut harness, "Display");
    click(&mut harness, "1.234,56");
    open_section(&mut harness, "Freight services");
    click(&mut harness, "PushX");
    click(&mut harness, "Save");

    let mut store = folders.store();
    let route = store.routes().unwrap()[0].id;
    assert_eq!(store.services(route).unwrap()[0].card, card);
}

#[test]
fn a_new_npc_station_keeps_its_tax_with_a_decimal_comma() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Display");
    click(&mut harness, "1.234,56");
    open_section(&mut harness, "Facilities");
    click(&mut harness, "+ Facility");
    type_into(&mut harness, "Name", "Station");
    click(&mut harness, "Save");

    let mut store = folders.store();
    let id = store.facilities().unwrap()[0].id;
    assert_eq!(
        store.facility_costs(id).unwrap().tax,
        Some(mop_core::money::Rate::from_ppm(2_500))
    );
}

#[test]
fn a_value_typed_just_before_leaving_is_saved() {
    for page in [false, true] {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Market data");
        replace_into(&mut harness, "Prices", "60");
        // Straight from the field to another section, or to another page of the rail.
        let to = if page { "Stockpiles" } else { "Price rules" };
        let at = harness.get_by_label(to).rect().center();
        for pressed in [true, false] {
            harness.event(egui::Event::PointerMoved(at));
            harness.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            harness.run_steps(2);
        }
        harness.run_steps(4);
        assert!(!shown(&harness, "Stale after"), "{to} opened");
        assert_eq!(
            folders
                .store()
                .setting("market_data.price_limit_min")
                .unwrap()
                .as_deref(),
            Some("60"),
            "leaving for {to} keeps the typed value"
        );
    }
}
