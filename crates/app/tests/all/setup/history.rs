use super::*;
use mop_core::price_history::Retention;
use mop_store::price_history::PointPrices;

/// Two net worth price copies: PAU Sell and Buy at `NOW`, Tritanium Sell a day later.
fn save_net_worth_copies(folders: &Folders) {
    let mut store = Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let row = |min: i64| SummaryRow {
        min: Money::from_ten_thousandths(min),
        max: Money::ZERO,
        weighted_average: Money::ZERO,
        median: Money::ZERO,
        five_percent: Money::ZERO,
        volume: 1,
        orders: 1,
    };
    let pau = PointPrices {
        at: NOW,
        published_at: None,
        rows: BTreeMap::from([
            ((12_612, Side::Sell), row(500)),
            ((12_612, Side::Buy), row(400)),
        ]),
    };
    store.save_point_prices(&pau).expect("the PAU copy saves");
    let tritanium = PointPrices {
        at: NOW + 86_400,
        published_at: None,
        rows: BTreeMap::from([((34, Side::Sell), row(600))]),
    };
    store
        .save_point_prices(&tritanium)
        .expect("the Tritanium copy saves");
    assert_eq!(
        store.point_prices_size().expect("the size"),
        (2, 3),
        "two copies, three price rows"
    );
}

/// The count in the `Dropped <n> days` message, when it shows.
fn dropped_days(harness: &Harness<'_, App>) -> Option<u64> {
    harness
        .query_all_by_label_contains("Dropped ")
        .filter_map(|node| node.value())
        .find_map(|line| {
            line.strip_prefix("Dropped ")
                .and_then(|rest| rest.strip_suffix(" days"))
                .and_then(|days| days.parse().ok())
        })
}

/// The text of the field with this caption.
fn field_value(harness: &Harness<'_, App>, caption: &str) -> Option<String> {
    harness
        .query_all_by_label(caption)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .and_then(|node| node.value())
}

/// Leaves the focused field so its value is committed.
fn commit_field(harness: &mut Harness<'_, App>) {
    harness.key_press(Key::Enter);
    harness.run_steps(3);
}

/// The Forge's saved retention rule.
fn forge_retention(folders: &Folders) -> Retention {
    Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .history_markets()
        .expect("the markets")
        .into_iter()
        .find(|market| market.place == 10_000_002)
        .expect("the Forge is listed")
        .retention
}

/// The saved size limit.
fn history_limit(folders: &Folders) -> Option<u64> {
    Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .history_settings()
        .expect("the settings")
        .limit_bytes
}

/// Whether the Forge's saved market is recorded on or off.
fn forge_enabled(folders: &Folders) -> bool {
    Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .history_markets()
        .expect("the markets")
        .into_iter()
        .find(|market| market.place == 10_000_002)
        .expect("the Forge is listed")
        .enabled
}

#[test]
fn net_worth_price_copies_show_apart_from_the_daily_history() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert!(shown(&harness, "Net worth prices"));
    assert!(shown(&harness, "0 B"));
    assert!(shown(&harness, "Kept forever"));
    assert!(
        crate::ui::on_row(&harness, "Estimate", &["27.3 kB"]),
        "the daily history estimate shows"
    );
    drop(harness);

    save_net_worth_copies(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert!(shown(&harness, "300 B"), "the copies' size shows");
    assert!(shown(&harness, "Kept forever"));
    assert!(
        crate::ui::on_row(&harness, "Estimate", &["27.3 kB"]),
        "the copies are not added to the daily history total"
    );
    assert!(
        !crate::ui::on_row(&harness, "Estimate", &["27.6 kB"]),
        "the copies' bytes stay out of the estimate"
    );
}

#[test]
fn the_forge_row_shows_its_seeded_history() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start(&folders);
    open_section(&mut harness, "Price history");

    assert!(shown(&harness, "The Forge"), "the market row shows");
    assert!(shown(&harness, "91"), "the kept readings show");
    assert!(shown(&harness, "2024-10-04"), "the first day shows");
    assert!(shown(&harness, "90 days"), "the daily part shows");
    assert!(shown(&harness, "Forever"), "the weekly part shows");
    assert!(shown(&harness, "27.3 kB"), "the reading size shows");
    assert!(shown(&harness, "1 year: 39 kB"), "the forecast shows");
    assert!(
        crate::ui::on_row(
            &harness,
            "The Forge",
            &["91", "2024-10-04", "90 days", "Forever", "27.3 kB"],
        ),
        "the numbers share the market's row"
    );
}

#[test]
fn remove_market_keeps_on_keep_and_deletes_on_remove() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start(&folders);
    open_section(&mut harness, "Price history");
    click_nth(&mut harness, "The Forge", 0);
    click(&mut harness, "Remove market");
    assert!(
        shown(&harness, "Delete 91 readings?"),
        "the question names how many readings go"
    );

    click(&mut harness, "Keep");
    assert!(
        !shown(&harness, "Delete 91 readings?"),
        "the question is gone"
    );
    assert!(shown(&harness, "Remove market"), "the button is back");
    assert!(shown(&harness, "91"), "the readings are kept");
    let _forge = Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .history_markets()
        .expect("the markets")
        .into_iter()
        .find(|market| market.place == 10_000_002)
        .expect("the Forge is still listed");

    click(&mut harness, "Remove market");
    click(&mut harness, "Delete");
    assert!(shown(&harness, "Removed The Forge"), "the removal shows");
    assert!(!shown(&harness, "91"), "the readings are gone");
    drop(harness);

    let store = Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    assert!(
        store
            .history_markets()
            .expect("the markets")
            .iter()
            .all(|market| market.place != 10_000_002),
        "the Forge is no longer listed"
    );
    assert!(
        store
            .history_usage()
            .expect("the usage")
            .iter()
            .all(|usage| usage.market != _forge.id),
        "the removed market keeps no usage"
    );
}

#[test]
fn a_size_limit_thins_the_history_but_keeps_the_net_worth_copies() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    save_net_worth_copies(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert!(shown(&harness, "300 B"));

    crate::ui::pick(&mut harness, "Unit", "kB");
    type_into(&mut harness, "Max size", "1");
    commit_field(&mut harness);
    assert!(
        shown(&harness, "Delete older readings?"),
        "the limit asks before deleting"
    );
    assert_eq!(history_limit(&folders), None, "nothing was saved yet");
    click(&mut harness, "Delete");

    let dropped = dropped_days(&harness).expect("the limit drops days");
    assert_eq!(dropped, 88, "one kB keeps three whole days of readings");
    assert!(shown(&harness, "300 B"));
    drop(harness);

    let store = Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    assert_eq!(store.point_prices_size().expect("the size"), (2, 3));
}

#[test]
fn the_price_history_panel_has_no_background_refresh_control() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert!(!shown(&harness, "Refresh prices in the background"));
    assert!(shown(&harness, "Max size"));
    assert!(shown(&harness, "Kept forever"));
    assert!(
        !shown(&harness, "Save limit"),
        "the old save button is gone"
    );
}

#[test]
fn a_zero_daily_day_shows_its_error_beside_the_daily_field() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    click_nth(&mut harness, "The Forge", 0);
    replace_into(&mut harness, "Daily", "0");

    let error = "Daily days must be 1 or more";
    assert_eq!(
        harness.query_all_by_label(error).count(),
        1,
        "one node reads the daily error"
    );
    let error_rect = harness
        .query_all_by_label(error)
        .next()
        .expect("the daily error shows")
        .rect();
    let daily = field_rect(&harness, "Daily");
    assert!(
        error_rect.min.x >= daily.max.x,
        "the error is beside the daily field: {error_rect:?} against {daily:?}"
    );
    assert!(
        (error_rect.center().y - daily.center().y).abs() < 3.0,
        "the error shares the daily field's row"
    );
    assert!(disabled(&harness, "Save"), "Save is off");

    harness.run_steps(3);
    let retention = forge_retention(&folders);
    assert_eq!(
        retention.daily_days, 90,
        "the saved daily days are unchanged"
    );
    assert_eq!(retention.total_days, None, "nothing weekly was saved");
}

#[test]
fn a_weekly_part_shorter_than_the_daily_part_shows_beside_the_weekly_field() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    click_nth(&mut harness, "The Forge", 0);
    replace_into(&mut harness, "Daily", "30");
    replace_into(&mut harness, "Weekly", "20");

    let error = "The weekly part cannot be shorter than the daily part";
    assert_eq!(
        harness.query_all_by_label(error).count(),
        1,
        "one node reads the weekly error"
    );
    let error_rect = harness
        .query_all_by_label(error)
        .next()
        .expect("the weekly error shows")
        .rect();
    let weekly = field_rect(&harness, "Weekly");
    assert!(
        error_rect.min.x >= weekly.max.x,
        "the error is beside the weekly field: {error_rect:?} against {weekly:?}"
    );
    assert!(
        (error_rect.center().y - weekly.center().y).abs() < 3.0,
        "the error shares the weekly field's row"
    );
    assert!(disabled(&harness, "Save"), "Save is off");

    harness.run_steps(3);
    let retention = forge_retention(&folders);
    assert_eq!(
        retention.daily_days, 90,
        "the saved daily days are unchanged"
    );
    assert_eq!(retention.total_days, None, "nothing weekly was saved");
}

#[test]
fn a_bad_size_limit_shows_its_error_beside_the_field() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    type_into(&mut harness, "Max size", "abc");

    let error = "Max size must be a whole number.";
    assert_eq!(
        harness.query_all_by_label(error).count(),
        1,
        "one node reads the limit error"
    );
    let error_rect = harness
        .query_all_by_label(error)
        .next()
        .expect("the limit error shows")
        .rect();
    let field = field_rect(&harness, "Max size");
    assert!(
        error_rect.min.x >= field.max.x,
        "the error is beside the field: {error_rect:?} against {field:?}"
    );
    assert!(
        (error_rect.center().y - field.center().y).abs() < 3.0,
        "the error shares the field's row"
    );
    assert!(!shown(&harness, "Save limit"), "there is no Save limit");
    assert_eq!(field_value(&harness, "Max size").as_deref(), Some("abc"));
    drop(harness);
    assert_eq!(history_limit(&folders), None, "no limit was saved");
}

#[test]
fn a_good_size_limit_saves_and_drops_days() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    crate::ui::pick(&mut harness, "Unit", "kB");
    type_into(&mut harness, "Max size", "10");
    commit_field(&mut harness);

    assert!(
        shown(&harness, "Delete older readings?"),
        "the limit asks before dropping readings"
    );
    assert_eq!(history_limit(&folders), None, "nothing saved before Delete");
    click(&mut harness, "Delete");

    assert!(
        !shown(&harness, "Max size must be a whole number."),
        "the error is gone"
    );
    let dropped = dropped_days(&harness).expect("the limit drops days");
    assert_eq!(dropped, 58, "ten kB keeps 33 whole days of readings");
    drop(harness);
    assert_eq!(history_limit(&folders), Some(10_000), "10 kB is saved");
}

#[test]
fn clearing_the_size_limit_saves_no_limit() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut store = folders.store();
    let mut settings = store.history_settings().expect("the settings");
    settings.limit_bytes = Some(10_000);
    store
        .save_history_settings(&settings)
        .expect("the limit saves");
    drop(store);

    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert_eq!(
        field_value(&harness, "Max size").as_deref(),
        Some("10"),
        "the limit shows its saved number"
    );

    replace_into(&mut harness, "Max size", "");
    assert_eq!(
        field_value(&harness, "Max size").as_deref(),
        Some(""),
        "the limit field is empty"
    );
    commit_field(&mut harness);
    drop(harness);
    assert_eq!(history_limit(&folders), None, "the limit is cleared");
}

#[test]
fn a_record_tick_toggles_the_market_at_once() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");

    let tick = harness.get_by_role_and_label(Role::CheckBox, "Record The Forge");
    assert_eq!(
        tick.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True),
        "the Forge starts recorded"
    );
    tick.click();
    harness.run_steps(3);
    assert!(!forge_enabled(&folders), "the tick turned recording off");
    let off = harness.get_by_role_and_label(Role::CheckBox, "Record The Forge");
    assert_eq!(
        off.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::False),
        "the tick reads off"
    );
    off.click();
    harness.run_steps(3);
    assert!(forge_enabled(&folders), "the tick turns recording back on");
}

#[test]
fn shortening_a_period_that_drops_readings_asks_before_saving() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    replace_into(&mut harness, "Daily", "30");
    click(&mut harness, "Save");

    assert!(
        shown(&harness, "Delete older readings?"),
        "the footer asks before dropping readings"
    );
    assert_eq!(
        forge_retention(&folders).daily_days,
        90,
        "nothing changed while it asks"
    );
    click(&mut harness, "Keep");
    assert!(
        !shown(&harness, "Delete older readings?"),
        "Keep closes the question"
    );
    assert_eq!(
        field_value(&harness, "Daily").as_deref(),
        Some("90"),
        "Keep puts the saved daily days back"
    );
    assert_eq!(forge_retention(&folders).daily_days, 90);

    replace_into(&mut harness, "Daily", "30");
    click(&mut harness, "Save");
    click(&mut harness, "Delete");
    assert_eq!(
        dropped_days(&harness),
        Some(51),
        "the save reports the dropped days"
    );
    let retention = forge_retention(&folders);
    assert_eq!(retention.daily_days, 30, "the new daily days are saved");
    assert_eq!(retention.total_days, None, "the weekly part stays forever");
    let days = Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .history_usage()
        .expect("the usage")
        .into_iter()
        .find(|usage| usage.days > 0)
        .expect("the Forge usage")
        .days;
    assert_eq!(days, 40, "51 of the 91 readings are gone");
}

#[test]
fn changing_the_limit_unit_saves_the_amount_in_that_unit() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut store = folders.store();
    let mut settings = store.history_settings().expect("the settings");
    settings.limit_bytes = Some(10_000);
    store
        .save_history_settings(&settings)
        .expect("the limit saves");
    drop(store);

    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert_eq!(
        field_value(&harness, "Max size").as_deref(),
        Some("10"),
        "the saved limit shows in kB"
    );
    crate::ui::pick(&mut harness, "Unit", "MB");
    assert_eq!(
        history_limit(&folders),
        Some(10_000_000),
        "changing the unit saves the amount in the new unit"
    );
}

#[test]
fn weekly_periods_show_years_and_days() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let market = {
        let mut store = folders.store();
        let market = store
            .history_markets()
            .expect("the markets")
            .into_iter()
            .find(|market| market.place == 10_000_002)
            .expect("the Forge is listed")
            .id;
        store
            .set_retention(
                market,
                Retention::new(90, Some(365)).expect("a one-year rule"),
            )
            .expect("the rule saves");
        market
    };
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert!(shown(&harness, "1 year"), "365 weekly days read as 1 year");
    assert!(
        crate::ui::on_row(&harness, "The Forge", &["1 year"]),
        "the yearly rule is on the market's row"
    );
    drop(harness);

    {
        let mut store = folders.store();
        store
            .set_retention(
                market,
                Retention::new(90, Some(400)).expect("a 400-day rule"),
            )
            .expect("the rule saves");
    }
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert!(
        crate::ui::on_row(&harness, "The Forge", &["400 days"]),
        "another weekly limit reads in days"
    );
}

#[test]
fn a_history_with_gaps_still_asks_before_dropping_readings() {
    let folders = Folders::new();
    let mut store = folders.store();
    let market = store
        .history_markets()
        .expect("the markets")
        .iter()
        .find(|market| market.place == 10_000_002)
        .expect("the Forge is listed")
        .id;
    let row = SummaryRow {
        min: Money::from_ten_thousandths(500),
        max: Money::ZERO,
        weighted_average: Money::ZERO,
        median: Money::ZERO,
        five_percent: Money::ZERO,
        volume: 1,
        orders: 1,
    };
    // Every second day for 80 days: 40 readings, half of the days missing.
    for day in (20_000..20_080).step_by(2) {
        store
            .record(market, day, &[(34, Side::Sell, row.clone())])
            .expect("the reading is recorded");
    }
    let shorter = Retention::new(30, None).expect("a rule");
    let drops = store
        .retention_drops(market, shorter)
        .expect("the drops are counted");
    assert!(drops > 0, "the shorter rule drops readings");
    drop(store);

    let mut harness = start(&folders);
    open_section(&mut harness, "Price history");
    replace_into(&mut harness, "Daily", "30");
    click(&mut harness, "Save");
    assert!(
        shown(&harness, "Delete older readings?"),
        "the footer asks before dropping readings"
    );
    assert_eq!(forge_retention(&folders).daily_days, 90, "nothing is saved");
    click(&mut harness, "Delete");
    assert_eq!(dropped_days(&harness), Some(drops));
    assert_eq!(forge_retention(&folders).daily_days, 30);
}

#[test]
fn a_limit_typed_before_its_unit_is_saved_once_in_the_picked_unit() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let days = |folders: &Folders| folders.store().history_usage().expect("the usage")[0].days;
    let before = days(&folders);
    let mut harness = start(&folders);
    open_section(&mut harness, "Price history");
    crate::ui::pick(&mut harness, "Unit", "kB");
    type_into(&mut harness, "Max size", "1");
    crate::ui::pick(&mut harness, "Unit", "GB");

    assert!(
        !shown(&harness, "Delete older readings?"),
        "1 GB holds every reading, so nothing is asked"
    );
    assert_eq!(history_limit(&folders), Some(1_000_000_000));
    assert_eq!(days(&folders), before, "no reading is lost");
}
