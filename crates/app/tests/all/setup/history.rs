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

/// The `Total ... estimated` part of the footer line, without the database file size.
fn estimated_total(harness: &Harness<'_, App>) -> String {
    harness
        .query_all_by_label_contains("Total ")
        .filter_map(|node| node.value())
        .find_map(|line| {
            line.split_once(" · database file ")
                .map(|(total, _)| total.to_owned())
        })
        .unwrap_or_else(|| panic!("the total line shows"))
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

#[test]
fn net_worth_price_copies_show_apart_from_the_daily_history() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert!(shown(&harness, "Net worth prices: none yet"));
    let without_copies = estimated_total(&harness);
    drop(harness);

    save_net_worth_copies(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    assert!(shown(
        &harness,
        "Net worth prices: 2 copies, 3 rows, about 300 B"
    ));
    assert!(shown(
        &harness,
        "Kept for good: these prices cannot be fetched again, so no rule or limit above thins them."
    ));
    assert_eq!(
        estimated_total(&harness),
        without_copies,
        "the copies are not added to the daily history total"
    );
}

#[test]
fn the_forge_row_shows_its_seeded_history() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start(&folders);
    open_section(&mut harness, "Price history");

    assert!(shown(&harness, "The Forge"), "the market row shows");
    assert!(shown(&harness, "91 readings"), "the kept readings show");
    assert!(shown(&harness, "2024-10-04"), "the first day shows");
    assert!(shown(&harness, "90 days"), "the daily part shows");
    assert!(shown(&harness, "forever"), "the weekly part shows");
    assert!(shown(&harness, "27.3 kB"), "the reading size shows");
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
        shown(&harness, "Remove The Forge and all its readings?"),
        "the question shows"
    );

    click(&mut harness, "Keep");
    assert!(
        !shown(&harness, "Remove The Forge and all its readings?"),
        "the question is gone"
    );
    assert!(shown(&harness, "Remove market"), "the button is back");
    assert!(shown(&harness, "91 readings"), "the readings are kept");
    let forge = Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .history_markets()
        .expect("the markets")
        .into_iter()
        .find(|market| market.place == 10_000_002)
        .expect("the Forge is still listed");

    click(&mut harness, "Remove market");
    click(&mut harness, "Remove");
    assert!(shown(&harness, "Removed The Forge"), "the removal shows");
    assert!(!shown(&harness, "91 readings"), "the readings are gone");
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
            .all(|usage| usage.market != forge.id),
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
    assert!(shown(
        &harness,
        "Net worth prices: 2 copies, 3 rows, about 300 B"
    ));

    type_into(&mut harness, "Keep at most", "1");
    click(&mut harness, "Save limit");

    let dropped = dropped_days(&harness).expect("the limit drops days");
    assert!(dropped > 0, "the Forge history is thinned: {dropped} days");
    assert!(shown(
        &harness,
        "Net worth prices: 2 copies, 3 rows, about 300 B"
    ));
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
    assert!(shown(&harness, "Keep at most"));
    assert!(shown(
        &harness,
        "Kept for good: these prices cannot be fetched again, so no rule or limit above thins them."
    ));
}

#[test]
fn a_zero_daily_day_shows_its_error_under_the_daily_field() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    click_nth(&mut harness, "The Forge", 0);
    replace_into(&mut harness, "Daily for", "0");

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
    let daily = field_rect(&harness, "Daily for");
    let weekly = field_rect(&harness, "Then weekly for");
    assert!(
        error_rect.min.y >= daily.max.y,
        "the error is below the daily field: {error_rect:?} against {daily:?}"
    );
    assert!(
        error_rect.min.y < weekly.min.y,
        "the error is above the weekly field: {error_rect:?} against {weekly:?}"
    );
    assert!(disabled(&harness, "Save rule"), "Save rule is off");

    harness.run_steps(3);
    let retention = forge_retention(&folders);
    assert_eq!(
        retention.daily_days, 90,
        "the saved daily days are unchanged"
    );
    assert_eq!(retention.total_days, None, "nothing weekly was saved");
}

#[test]
fn a_weekly_part_shorter_than_the_daily_part_shows_under_the_weekly_field() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    click_nth(&mut harness, "The Forge", 0);
    replace_into(&mut harness, "Daily for", "30");
    replace_into(&mut harness, "Then weekly for", "20");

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
    let weekly = field_rect(&harness, "Then weekly for");
    let save = harness
        .query_all_by_label("Save rule")
        .next()
        .expect("the Save rule button shows")
        .rect();
    assert!(
        error_rect.min.y >= weekly.max.y,
        "the error is below the weekly field: {error_rect:?} against {weekly:?}"
    );
    assert!(
        error_rect.max.y <= save.min.y,
        "the error is above Save rule: {error_rect:?} against {save:?}"
    );
    assert!(disabled(&harness, "Save rule"), "Save rule is off");

    harness.run_steps(3);
    let retention = forge_retention(&folders);
    assert_eq!(
        retention.daily_days, 90,
        "the saved daily days are unchanged"
    );
    assert_eq!(retention.total_days, None, "nothing weekly was saved");
}

#[test]
fn a_bad_size_limit_shows_its_error_under_the_row() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    click_nth(&mut harness, "The Forge", 0);
    type_into(&mut harness, "Keep at most", "abc");

    let error = "Keep at most must be a whole number.";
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
    let save = harness
        .query_all_by_label("Save limit")
        .next()
        .expect("the Save limit button shows")
        .rect();
    assert!(
        error_rect.min.y >= save.max.y,
        "the error is below the row: {error_rect:?} against {save:?}"
    );
    assert!(
        error_rect.min.y - save.max.y <= 8.0,
        "the error is at most 8 px under the row: {error_rect:?} against {save:?}"
    );
    assert!(disabled(&harness, "Save limit"), "Save limit is off");
    drop(harness);
    assert_eq!(history_limit(&folders), None, "no limit was saved");
}

#[test]
fn a_good_size_limit_saves_and_drops_days() {
    let folders = Folders::new();
    seed_forge_history(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Price history");
    click_nth(&mut harness, "The Forge", 0);
    type_into(&mut harness, "Keep at most", "10");
    click(&mut harness, "Save limit");

    assert!(
        !shown(&harness, "Keep at most must be a whole number."),
        "the error is gone"
    );
    let dropped = dropped_days(&harness).expect("the limit drops days");
    assert!(dropped > 0, "the Forge history is thinned: {dropped} days");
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
        harness
            .query_all_by_label("Keep at most")
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .expect("the limit field shows")
            .value()
            .as_deref(),
        Some("10"),
        "the limit shows its saved number"
    );

    replace_into(&mut harness, "Keep at most", "");
    assert_eq!(
        harness
            .query_all_by_label("Keep at most")
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .expect("the limit field shows")
            .value()
            .as_deref(),
        Some(""),
        "the limit field is empty"
    );
    click(&mut harness, "Save limit");
    drop(harness);
    assert_eq!(history_limit(&folders), None, "the limit is cleared");
}
