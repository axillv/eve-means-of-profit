use super::*;

use egui::accesskit::Toggled;
use egui_kittest::kittest::Queryable;
use eve_means_of_profit::status::Level;
use rusqlite::{Connection, params};

/// The settings keys the cards save under.
const KEY_KEEP_DAYS: &str = "market_data.keep_days";
const KEY_ALL_REGIONS: &str = "market_data.all_regions";
const KEY_PRICE_LIMIT: &str = "market_data.price_limit_min";
const KEY_ROWS_PER_DAY: &str = "market_data.rows_per_day";
const KEY_UPDATED_AT: &str = "market_data.updated_at";

/// Adds Domain, Amarr and Amarr VIII to the imported game data, as the Markets tests do, so the
/// saved route's destination can be named.
fn with_amarr(folders: &Folders) {
    let db = Connection::open(folders.data.join("sde.sqlite")).expect("the game data opens");
    db.execute(
        "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
        params![10_000_043_i64, "Domain"],
    )
    .expect("the region is named");
    db.execute(
        "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            30_002_187_i64,
            "Amarr",
            "amarr",
            10_000_043_i64,
            1_000_000_i32
        ],
    )
    .expect("the system is named");
    db.execute(
        "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
        params![
            60_008_494_i64,
            "Amarr VIII (FromOris) - Emperor Family Academy",
            30_002_187_i64
        ],
    )
    .expect("the station is named");
}

/// Stores a sales history many days long, so the cards have a size to show.
fn seed_sales_history(folders: &Folders) {
    let db = Connection::open(folders.data.join("user.sqlite")).expect("the store opens");
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 472973)
         INSERT INTO market_history
             (type_id, region, day, average, highest, lowest, volume, orders)
         SELECT 34, 10000043, i, 10000, 10000, 10000, 1, 1 FROM n;",
    )
    .expect("the sales history is seeded");
}

fn save(folders: &Folders, key: &str, value: &str) {
    folders
        .store()
        .set_setting(key, value)
        .expect("the setting saves");
}

fn saved(folders: &Folders, key: &str) -> Option<String> {
    folders.store().setting(key).expect("the setting reads")
}

/// Whether some node shows `text` as a label or as a value.
fn has(harness: &Harness<'_, App>, text: &str) -> bool {
    harness.query_all_by_label(text).next().is_some()
        || harness.query_all_by_value(text).next().is_some()
}

/// The text of the field with this caption.
fn field_text(harness: &Harness<'_, App>, caption: &str) -> Option<String> {
    harness
        .query_all_by_label(caption)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .and_then(|node| node.value())
}

#[test]
fn the_market_data_section_matches_its_picture() {
    let folders = Folders::new();
    with_amarr(&folders);
    seed_sales_history(&folders);
    save(&folders, KEY_UPDATED_AT, &(NOW - 3_600).to_string());
    save(&folders, KEY_ROWS_PER_DAY, "1555");

    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    open_section(&mut harness, "Market data");

    assert!(has(&harness, "1 year"), "the keep combo starts at 1 year");
    assert!(shown(&harness, "17.5 MB now"), "the stored size shows");
    assert!(
        shown(&harness, "up to 21 MB with these settings"),
        "the planned size shows"
    );
    assert!(
        shown(&harness, "Last update today at 12:46"),
        "the saved update time shows"
    );
    assert!(
        shown(&harness, "All regions, all items"),
        "the switch shows"
    );
    assert!(
        !shown(&harness, "All regions"),
        "the switch starts off, so the route's regions show"
    );
    assert_eq!(
        harness
            .get_by_label("All regions, all items")
            .accesskit_node()
            .toggled(),
        Some(Toggled::False),
        "the switch starts off"
    );
    assert!(
        shown(&harness, "The Forge · Jita 4-4"),
        "the route's source region shows"
    );
    assert!(
        shown(&harness, "Domain · Amarr VIII"),
        "the route's destination region shows"
    );

    crate::ui::picture(&mut harness, "settings-market-data");
}

#[test]
fn keep_and_all_regions_survive_a_fresh_context() {
    let folders = Folders::new();
    with_amarr(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Market data");

    click_combo(&mut harness, "1 year", 0);
    click(&mut harness, "90 days");
    harness.get_by_label("All regions, all items").click();
    harness.run_steps(3);

    assert_eq!(saved(&folders, KEY_KEEP_DAYS).as_deref(), Some("90"));
    assert_eq!(saved(&folders, KEY_ALL_REGIONS).as_deref(), Some("1"));
    assert!(shown(&harness, "All regions"), "the chip says all regions");
    drop(harness);

    let mut fresh = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut fresh, "Market data");
    assert!(has(&fresh, "90 days"), "the keep combo reads back");
    assert_eq!(
        fresh
            .get_by_label("All regions, all items")
            .accesskit_node()
            .toggled(),
        Some(Toggled::True),
        "the switch reads back on"
    );
    assert!(shown(&fresh, "All regions"), "the chip says all regions");
}

#[test]
fn a_price_age_limit_saves_and_reads_back() {
    let folders = Folders::new();
    with_amarr(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Market data");

    replace_into(&mut harness, "Prices", "45");
    harness.key_press(Key::Enter);
    harness.run_steps(3);

    assert_eq!(saved(&folders, KEY_PRICE_LIMIT).as_deref(), Some("45"));
    drop(harness);

    let mut fresh = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut fresh, "Market data");
    assert_eq!(
        field_text(&fresh, "Prices").as_deref(),
        Some("45"),
        "a fresh context shows the saved limit"
    );
}

#[test]
fn an_out_of_range_age_limit_shows_the_red_line_and_saves_nothing() {
    let folders = Folders::new();
    with_amarr(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Market data");

    let message = "Prices: enter whole minutes from 1 to 1440.";
    for value in ["0", "1.5"] {
        replace_into(&mut harness, "Prices", value);
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert_eq!(
            harness.query_all_by_label(message).count(),
            1,
            "{value:?} shows one red line"
        );
        let area = harness
            .query_all_by_label(message)
            .next()
            .expect("the red line shows")
            .rect();
        assert!(
            crate::ui::coloured(&mut harness, area),
            "the line is drawn in red"
        );
        assert_eq!(
            saved(&folders, KEY_PRICE_LIMIT),
            None,
            "{value:?} saved nothing"
        );
    }
}

#[test]
fn a_bad_saved_market_data_value_shows_one_notice() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_PRICE_LIMIT, "abc");

    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Market data");

    let notices = harness.state_mut().shared_mut().notices.clone();
    let matching: Vec<_> = notices
        .iter()
        .filter(|notice| notice.text.contains(KEY_PRICE_LIMIT))
        .collect();
    assert_eq!(matching.len(), 1, "one notice names the key: {notices:?}");
    assert_eq!(matching[0].level, Level::Error, "it is an error notice");
    assert_eq!(
        saved(&folders, KEY_PRICE_LIMIT),
        None,
        "the bad value is cleared so the notice cannot repeat"
    );
    assert_eq!(
        field_text(&harness, "Prices").as_deref(),
        Some("30"),
        "the default price age shows"
    );
}
