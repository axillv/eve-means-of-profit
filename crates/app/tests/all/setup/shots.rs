use super::*;

use mop_core::price_history::Retention;
use mop_store::price_history::MarketKind;
use rusqlite::Connection;

#[test]
fn the_price_history_field_errors_picture_for_the_owner_is_taken() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 800.0));
    open_section(&mut harness, "Price history");
    replace_into(&mut harness, "Daily", "0");
    type_into(&mut harness, "Max size", "abc");
    harness.run_steps(3);

    assert_eq!(
        harness
            .query_all_by_label("Daily")
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .and_then(|node| node.value())
            .as_deref(),
        Some("0"),
        "the daily text is typed"
    );
    assert_eq!(
        harness
            .query_all_by_label("Daily days must be 1 or more")
            .count(),
        1,
        "the daily error shows"
    );
    assert_eq!(
        harness
            .query_all_by_label("Max size must be a whole number.")
            .count(),
        1,
        "the limit error shows"
    );
    crate::ui::picture(&mut harness, "history-field-errors");
}

/// Adds Domain and Sinq Laison with their stations to the game data and stores three markets with
/// their seeded history, the last one turned off.
fn seed_picture_markets(folders: &Folders) {
    let db = Connection::open(folders.data.join("sde.sqlite")).expect("the game data opens");
    db.execute_batch(
        "INSERT INTO regions (region_id, name) VALUES (10000043, 'Domain');
         INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
             VALUES (30002187, 'Amarr', 'amarr', 10000043, 1000000);
         INSERT INTO stations (id, name, system_id)
             VALUES (60008494, 'Amarr VIII (FromOris) - Emperor Family Academy', 30002187);
         INSERT INTO regions (region_id, name) VALUES (10000032, 'Sinq Laison');
         INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
             VALUES (30002659, 'Dodixie', 'dodixie', 10000032, 1000000);
         INSERT INTO stations (id, name, system_id)
             VALUES (60001216, 'Dodixie IX - Moon 20 - Federation Navy Assembly Plant', 30002659);",
    )
    .expect("the game data is seeded");
    drop(db);
    let mut store = Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let row = |min: i64| SummaryRow {
        min: Money::from_ten_thousandths(min),
        max: Money::from_ten_thousandths(min),
        weighted_average: Money::from_ten_thousandths(min),
        median: Money::from_ten_thousandths(min),
        five_percent: Money::from_ten_thousandths(min),
        volume: 1,
        orders: 1,
    };
    let forge = store
        .history_markets()
        .expect("the markets")
        .into_iter()
        .find(|market| market.place == 10_000_002)
        .expect("the Forge is listed")
        .id;
    for day in 20_000..20_092 {
        store
            .record(
                forge,
                day,
                &[
                    (34, Side::Sell, row(500)),
                    (34, Side::Buy, row(400)),
                    (11_481, Side::Sell, row(600)),
                ],
            )
            .expect("the Forge reading saves");
    }
    for (region, count, rows) in [(10_000_043_u64, 38, 3_usize), (10_000_032_u64, 21, 2_usize)] {
        let market = store
            .add_history_market(MarketKind::Region, region, Retention::DEFAULT)
            .expect("the market saves");
        for day in 20_054..20_054 + count {
            let readings: Vec<_> = (0..rows)
                .map(|index| (34 + u32::try_from(index).unwrap(), Side::Sell, row(500)))
                .collect();
            store
                .record(market, day, &readings)
                .expect("the reading saves");
        }
        if region == 10_000_032 {
            store
                .set_history_enabled(market, false)
                .expect("the market turns off");
        }
    }
}

#[test]
fn the_price_history_picture_for_the_owner_is_taken() {
    let folders = Folders::new();
    seed_picture_markets(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    open_section(&mut harness, "Price history");
    crate::ui::hide_database_size(&harness);
    harness.remove_cursor();
    harness.run();
    assert!(shown(&harness, "The Forge"));
    assert!(shown(&harness, "Domain"));
    assert!(shown(&harness, "Sinq Laison"));
    assert!(
        shown(&harness, "1 year: 39 kB"),
        "the selected market's forecast shows"
    );
    assert!(
        !crate::ui::on_row(&harness, "Estimate", &["File"]),
        "the footer leaves the database file size out"
    );
    crate::ui::picture(&mut harness, "settings-price-history");
}

#[test]
fn the_forms_fit_a_small_window() {
    let folders = Folders::new();
    let size = vec2(840.0, 509.0);
    let mut harness = start_at(&folders, size);
    let rig = folders.sde().item(RIGS[2]).unwrap().unwrap().name;
    open_section(&mut harness, "Facilities");
    click(&mut harness, "+ Facility");
    type_into(&mut harness, "Name", "Raitaru null");
    crate::ui::pick(&mut harness, "Structure", "Raitaru");
    crate::ui::pick(&mut harness, "Rig 1", &rig);
    crate::ui::pick(&mut harness, "Rig 2", &rig);
    reveal_nth(&mut harness, "Save", 0);
    assert!(harness.get_by_label("Save").rect().right() <= size.x - 32.0);
    crate::ui::snapshot(&mut harness, "settings-rig-error-small");

    open_section(&mut harness, "Freight services");
    click(&mut harness, "+ Service");
    type_into(&mut harness, "Name", "Alliance");
    for label in ["Rate", "Max collateral", "Jumps"] {
        let rect = field_rect(&harness, label);
        assert!(rect.right() <= size.x - 32.0, "{label} ends at {rect:?}");
    }
    crate::ui::snapshot(&mut harness, "settings-freight-small");
}

#[test]
fn the_settings_sections_picture_for_the_owner_is_taken() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    crate::ui::hide_database_size(&harness);
    open_section(&mut harness, "Freight services");
    harness.run_steps(2);
    harness.remove_cursor();
    harness.run();
    crate::ui::picture(&mut harness, "settings-sections");
}
