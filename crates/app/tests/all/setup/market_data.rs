use super::*;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use bzip2::Compression;
use bzip2::write::BzEncoder;
use egui::accesskit::{Role, Toggled};
use egui_kittest::kittest::{NodeT, Queryable};
use eve_means_of_profit::markets::history_import;
use eve_means_of_profit::status::Level;
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_market::history::HistoryDay;
use rusqlite::{Connection, params};

/// The settings keys the cards save under.
const KEY_KEEP_DAYS: &str = "market_data.keep_days";
const KEY_EXTRA_REGIONS: &str = "market_data.extra_regions";
const KEY_HAVE_FROM: &str = "market_data.have_from";
const KEY_HAVE_TO: &str = "market_data.have_to";
const KEY_HAVE_REGIONS: &str = "market_data.have_regions";
/// The one day files the tests script, as EVE Ref names them.
const DAY_8: &str = "1970-01-09";
const DAY_9: &str = "1970-01-10";
const DAY_10: &str = "1970-01-11";
const DAY_11: &str = "1970-01-12";
const KEY_ALL_REGIONS: &str = "market_data.all_regions";
const KEY_PRICE_LIMIT: &str = "market_data.price_limit_min";
const KEY_HELD: &str = "market_data.held";
const KEY_KEEP_REGIONS: &str = "market_data.keep_regions";
const KEY_ROWS_A_DAY: &str = "market_data.rows_by_region";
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

/// The regions held, or the first or last day they all share, from the held ranges.
fn held_part(folders: &Folders, key: &str) -> Option<String> {
    let text = saved(folders, KEY_HELD)?;
    let parts: Vec<Vec<&str>> = text
        .split(',')
        .map(|part| part.split(':').collect())
        .collect();
    let first = parts.first()?;
    assert!(
        parts.iter().all(|part| part[1..] == first[1..]),
        "the regions hold the same days: {text}"
    );
    Some(match key {
        KEY_HAVE_FROM => first[1].to_owned(),
        KEY_HAVE_TO => first[2].to_owned(),
        _ => parts
            .iter()
            .map(|part| part[0])
            .collect::<Vec<_>>()
            .join(","),
    })
}

/// The text of the field with this caption.
fn field_text(harness: &Harness<'_, App>, caption: &str) -> Option<String> {
    harness
        .query_all_by_label(caption)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .and_then(|node| node.value())
}

fn all_regions_checkbox<'h>(harness: &'h Harness<'_, App>) -> egui_kittest::Node<'h> {
    harness.get_by_role_and_label(Role::CheckBox, "All regions")
}

#[test]
fn the_market_data_section_matches_its_picture() {
    let folders = Folders::new();
    with_amarr(&folders);
    seed_sales_history(&folders);
    save(&folders, KEY_UPDATED_AT, &(NOW - 3_600).to_string());
    save(&folders, KEY_KEEP_REGIONS, "10000002=365,10000043=30");
    save(&folders, KEY_ROWS_A_DAY, "10000002=10126,10000043=4936");

    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    open_section(&mut harness, "Market data");
    crate::ui::wait_for_app(&mut harness);

    assert!(
        shown(&harness, "Keep The Forge 1 year") && shown(&harness, "Keep Domain 30 days"),
        "each region has its own period"
    );
    assert!(
        shown(&harness, "155.2 MB") && shown(&harness, "6.2 MB"),
        "each region shows the room it takes"
    );
    assert!(
        shown(&harness, "19.8 MB"),
        "the stored size shows in the Disk space card"
    );
    assert!(
        shown(&harness, "161.4 MB"),
        "the planned size shows in the Disk space card"
    );
    assert!(
        shown(&harness, "1970-01-12 12:46"),
        "the saved update time shows in UTC"
    );
    assert!(shown(&harness, "Update"), "the update button shows");
    assert_eq!(
        all_regions_checkbox(&harness).accesskit_node().toggled(),
        Some(Toggled::False),
        "the all regions tick starts off"
    );
    assert!(
        shown(&harness, "+ Region"),
        "all regions is off, so the route's regions show"
    );
    assert!(
        shown(&harness, "The Forge"),
        "the route's source region shows"
    );
    assert!(shown(&harness, "Jita 4-4"), "its station shows");
    assert!(
        shown(&harness, "Domain"),
        "the route's destination region shows"
    );
    assert!(shown(&harness, "Amarr VIII"), "its station shows");
    assert!(shown(&harness, "+ Region"), "the add region button shows");

    // The sales history rows are counted on the worker.
    crate::ui::wait_for_app(&mut harness);
    harness.remove_cursor();
    harness.run();
    crate::ui::picture(&mut harness, "settings-market-data");
}

#[test]
fn keep_and_all_regions_survive_a_fresh_context() {
    let folders = Folders::new();
    with_amarr(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Market data");

    crate::ui::pick(&mut harness, "Keep Domain", "90 days");
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=30,10000043=90"),
        "a new install starts at 30 days and only the picked region changes"
    );
    all_regions_checkbox(&harness).click();
    harness.run_steps(3);

    assert_eq!(
        saved(&folders, KEY_KEEP_DAYS).as_deref(),
        Some("90"),
        "every region takes the longest period"
    );
    assert_eq!(saved(&folders, KEY_ALL_REGIONS).as_deref(), Some("1"));
    assert!(shown(&harness, "Keep 90 days"), "one period for them all");
    assert!(
        !shown(&harness, "+ Region"),
        "no region button shows with all regions"
    );
    drop(harness);

    let mut fresh = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut fresh, "Market data");
    assert!(
        shown(&fresh, "Keep 90 days"),
        "the keep dropdown reads back"
    );
    assert_eq!(
        all_regions_checkbox(&fresh).accesskit_node().toggled(),
        Some(Toggled::True),
        "the tick reads back on"
    );
    all_regions_checkbox(&fresh).click();
    fresh.run_steps(3);
    assert!(
        shown(&fresh, "Keep The Forge 30 days") && shown(&fresh, "Keep Domain 90 days"),
        "each region has its own period back"
    );
}

/// Day 400, for tests that store many days: a stored day is never before 1970.
const LATE: i64 = 400 * 86_400;

/// The app on day 400 with the sales history download left off.
fn start_late(folders: &Folders) -> Harness<'static, App> {
    let mut harness = import_harness(folders, &Arc::new(AtomicI64::new(LATE)));
    click(&mut harness, Page::Setup.label());
    open_section(&mut harness, "Market data");
    harness
}

/// 90 held days of The Forge and Domain, the newest yesterday, with one row a day each.
fn hold_ninety_days(folders: &Folders) {
    let today = LATE / 86_400;
    let mut store = folders.store();
    let rows: Vec<_> = (today - 90..today)
        .map(|day| (34, history_day(day)))
        .collect();
    for region in [10_000_002, 10_000_043] {
        store.add_day_history(region, &rows).expect("the days save");
    }
    drop(store);
    let held = format!("{}:{}", today - 90, today - 1);
    save(
        folders,
        KEY_HELD,
        &format!("10000002:{held},10000043:{held}"),
    );
    save(folders, KEY_KEEP_REGIONS, "10000002=90,10000043=90");
    save(folders, KEY_ROWS_A_DAY, "10000002=10126,10000043=4936");
}

#[test]
fn a_shorter_period_asks_before_it_deletes() {
    let folders = Folders::new();
    with_amarr(&folders);
    hold_ninety_days(&folders);
    let mut harness = start_late(&folders);

    crate::ui::pick(&mut harness, "Keep Domain", "30 days");
    assert!(shown(&harness, "Delete 60 days of sales history?"));
    assert!(shown(&harness, "18.6 MB to 6.2 MB"));
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=90,10000043=90"),
        "nothing changes before the answer"
    );
    harness.state_mut().shared_mut().notices.clear();
    // The sales history rows are counted on the worker.
    crate::ui::wait_for_app(&mut harness);
    harness.remove_cursor();
    harness.run();
    crate::ui::picture(&mut harness, "settings-market-data-delete");

    click(&mut harness, "Cancel");
    assert!(!shown(&harness, "Delete 60 days of sales history?"));
    assert!(shown(&harness, "Keep Domain 90 days"));
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=90,10000043=90")
    );
    assert_eq!(
        folders
            .store()
            .day_history(34, 10_000_043)
            .expect("days")
            .len(),
        90
    );

    crate::ui::pick(&mut harness, "Keep Domain", "30 days");
    click(&mut harness, "Delete");
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=90,10000043=30")
    );
    assert!(shown(&harness, "Keep Domain 30 days"));

    crate::ui::pick(&mut harness, "Keep Domain", "1 year");
    assert!(
        !shown(&harness, "Cancel"),
        "a longer period deletes nothing and asks nothing"
    );
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=90,10000043=365")
    );
}

/// Stores `days` days up to yesterday of one item in a region, on day 400.
fn store_days(folders: &Folders, region: u32, days: i64) {
    let today = LATE / 86_400;
    let rows: Vec<_> = (today - days..today)
        .map(|day| (34, history_day(day)))
        .collect();
    folders
        .store()
        .add_day_history(region, &rows)
        .expect("the days save");
}

fn stored_days(folders: &Folders, region: u32) -> usize {
    folders.store().day_history(34, region).expect("days").len()
}

/// Starts the download on day 400 with every day missing at EVE Ref, and lets it plan and prune.
fn let_it_prune(harness: &mut Harness<'_, App>, clock: &Arc<AtomicI64>) {
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(Everef::new()));
    settle_steps(harness, clock, 8);
    wait_for_prune(harness, clock);
}

/// Steps until no day past its period is left. The worker drops them.
fn wait_for_prune(harness: &mut Harness<'_, App>, clock: &Arc<AtomicI64>) {
    settle_until(harness, clock, "the old days", |h| {
        !history_import::pruning(&h.ctx)
    });
}

#[test]
fn all_regions_on_keeps_the_days_of_a_region_not_in_use() {
    let folders = Folders::new();
    with_amarr(&folders);
    // All regions was on at a year once; both regions in use were shortened since.
    store_days(&folders, 10_000_032, 365);
    save(&folders, KEY_KEEP_DAYS, "365");
    save(&folders, KEY_KEEP_REGIONS, "10000002=30,10000043=30");
    let clock = Arc::new(AtomicI64::new(LATE));
    let mut harness = import_harness(&folders, &clock);
    click(&mut harness, Page::Setup.label());
    open_section(&mut harness, "Market data");

    all_regions_checkbox(&harness).click();
    harness.run_steps(3);
    assert!(shown(&harness, "Keep 1 year"), "30 days would drop 335");
    let_it_prune(&mut harness, &clock);
    assert_eq!(stored_days(&folders, 10_000_032), 365);
}

#[test]
fn a_region_added_after_all_regions_keeps_its_days() {
    let folders = Folders::new();
    with_amarr(&folders);
    with_sinq(&folders);
    store_days(&folders, 10_000_032, 365);
    save(&folders, KEY_KEEP_DAYS, "365");
    save(&folders, KEY_KEEP_REGIONS, "10000002=30,10000043=30");
    save(&folders, KEY_ALL_REGIONS, "1");
    save(&folders, KEY_HELD, "0:35:399");
    let clock = Arc::new(AtomicI64::new(LATE));
    let mut harness = import_harness(&folders, &clock);
    click(&mut harness, Page::Setup.label());
    open_section(&mut harness, "Market data");

    all_regions_checkbox(&harness).click();
    harness.run_steps(3);
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=30,10000032=365,10000043=30")
    );
    click(&mut harness, "+ Region");
    type_into(&mut harness, "Search Region", "sinq");
    click_nth(&mut harness, "Sinq Laison", 0);
    assert!(shown(&harness, "Keep Sinq Laison 1 year"));
    let_it_prune(&mut harness, &clock);
    assert_eq!(stored_days(&folders, 10_000_032), 365);
}

#[test]
fn the_question_counts_the_stored_days_when_the_held_text_is_unreadable() {
    let folders = Folders::new();
    with_amarr(&folders);
    hold_ninety_days(&folders);
    save(&folders, KEY_HELD, "nonsense");
    let mut harness = start_late(&folders);
    crate::ui::pick(&mut harness, "Keep Domain", "30 days");
    assert!(shown(&harness, "Delete 60 days of sales history?"));
}

#[test]
fn a_count_that_fails_changes_nothing() {
    let folders = Folders::new();
    with_amarr(&folders);
    hold_ninety_days(&folders);
    let mut harness = start_late(&folders);
    Connection::open(folders.data.join("user.sqlite"))
        .expect("the store opens")
        .execute_batch("ALTER TABLE market_history RENAME TO market_history_gone")
        .expect("the table is hidden");

    crate::ui::pick(&mut harness, "Keep Domain", "30 days");
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=90,10000043=90")
    );
    let notices = harness.state_mut().shared_mut().notices.clone();
    assert!(
        notices
            .iter()
            .any(|notice| notice.text.contains("Could not count the saved days")),
        "{notices:?}"
    );
}

#[test]
fn days_that_arrive_behind_the_question_change_its_number() {
    let folders = Folders::new();
    with_amarr(&folders);
    hold_ninety_days(&folders);
    save(&folders, KEY_KEEP_REGIONS, "10000002=90,10000043=365");
    let mut harness = start_late(&folders);
    crate::ui::pick(&mut harness, "Keep Domain", "30 days");
    assert!(shown(&harness, "Delete 60 days of sales history?"));

    store_days(&folders, 10_000_043, 100);
    harness.run_steps(1);
    assert!(shown(&harness, "Delete 70 days of sales history?"));
    // This click was meant for 60 days.
    harness.get_by_label("Delete").click();
    harness.run_steps(1);
    assert!(shown(&harness, "Delete 70 days of sales history?"));
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=90,10000043=365")
    );
    harness.run_steps(20);
    click(&mut harness, "Delete");
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=90,10000043=30")
    );
}

#[test]
fn the_download_waits_while_the_question_is_open() {
    let folders = Folders::new();
    with_amarr(&folders);
    hold_ninety_days(&folders);
    save(&folders, KEY_KEEP_REGIONS, "10000002=365,10000043=90");
    let clock = Arc::new(AtomicI64::new(LATE));
    let mut harness = import_harness(&folders, &clock);
    let fake = Everef::new();
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake));
    click(&mut harness, Page::Setup.label());
    open_section(&mut harness, "Market data");
    settle_steps(&mut harness, &clock, 5);
    assert!(history_import::running(&harness.ctx));

    crate::ui::pick(&mut harness, "Keep Domain", "30 days");
    settle_steps(&mut harness, &clock, 3);
    // The 2 s steps above last as long as the hold, so a request can leave in them and
    // still be on its way: count it too.
    crate::ui::wait_for_app(&mut harness);
    let asked = requests.calls().len();
    for _ in 0..10 {
        clock.fetch_add(1, Ordering::SeqCst);
        harness.run_steps(1);
    }
    assert_eq!(
        requests.calls().len(),
        asked,
        "no request behind the question"
    );
    click(&mut harness, "Cancel");
    settle_steps(&mut harness, &clock, 5);
    // The clock stands still from here: only the worker may need more time.
    for _ in 0..500 {
        if requests.calls().len() > asked {
            break;
        }
        harness.run_steps(1);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(requests.calls().len() > asked, "the run goes on");
    assert_eq!(stored_days(&folders, 10_000_043), 90);
}

#[test]
fn a_saved_period_that_cannot_be_read_drops_no_day() {
    for (key, value) in [(KEY_KEEP_REGIONS, "10000002=x"), (KEY_KEEP_DAYS, "abc")] {
        let folders = Folders::new();
        with_amarr(&folders);
        store_days(&folders, 10_000_002, 300);
        save(&folders, KEY_KEEP_DAYS, "30");
        save(&folders, KEY_KEEP_REGIONS, "10000002=365,10000043=30");
        save(
            &folders,
            KEY_ALL_REGIONS,
            if key == KEY_KEEP_DAYS { "1" } else { "0" },
        );
        save(&folders, key, value);
        let clock = Arc::new(AtomicI64::new(LATE));
        let mut harness = import_harness(&folders, &clock);
        let_it_prune(&mut harness, &clock);
        assert_eq!(stored_days(&folders, 10_000_002), 300, "{key}, page closed");
        click(&mut harness, Page::Setup.label());
        open_section(&mut harness, "Market data");
        settle_steps(&mut harness, &clock, 8);
        wait_for_prune(&mut harness, &clock);
        assert_eq!(stored_days(&folders, 10_000_002), 300, "{key}, page open");
    }
}

#[test]
fn an_all_regions_switch_that_cannot_be_read_drops_no_day() {
    for open in [false, true] {
        let folders = Folders::new();
        with_amarr(&folders);
        store_days(&folders, 10_000_002, 300);
        save(&folders, KEY_KEEP_DAYS, "365");
        save(&folders, KEY_KEEP_REGIONS, "10000002=30,10000043=30");
        save(&folders, KEY_ALL_REGIONS, "yes");
        let clock = Arc::new(AtomicI64::new(LATE));
        let mut harness = import_harness(&folders, &clock);
        if open {
            click(&mut harness, Page::Setup.label());
            open_section(&mut harness, "Market data");
            assert!(shown(&harness, "Keep The Forge 1 year"));
        }
        let_it_prune(&mut harness, &clock);
        assert_eq!(stored_days(&folders, 10_000_002), 300, "page open: {open}");
    }
}

#[test]
fn days_of_a_deleted_hubs_region_keep_the_default_period() {
    let folders = Folders::new();
    with_amarr(&folders);
    store_days(&folders, 10_000_032, 30);
    save(&folders, KEY_KEEP_DAYS, "7");
    save(&folders, KEY_KEEP_REGIONS, "10000002=7,10000043=7");
    let clock = Arc::new(AtomicI64::new(LATE));
    let mut harness = import_harness(&folders, &clock);
    let_it_prune(&mut harness, &clock);
    assert_eq!(stored_days(&folders, 10_000_032), 30);
}

#[test]
fn an_older_database_with_days_and_no_saved_choice_keeps_a_year() {
    let folders = Folders::new();
    with_amarr(&folders);
    store_days(&folders, 10_000_002, 200);
    let clock = Arc::new(AtomicI64::new(LATE));
    let mut harness = import_harness(&folders, &clock);
    let_it_prune(&mut harness, &clock);
    assert_eq!(stored_days(&folders, 10_000_002), 200);
    assert_eq!(saved(&folders, KEY_KEEP_DAYS).as_deref(), Some("365"));
}

#[test]
fn a_longer_period_never_asks() {
    let folders = Folders::new();
    with_amarr(&folders);
    // A rare item's days from a hub update reach back further than the 90 days picked.
    store_days(&folders, 10_000_043, 120);
    save(&folders, KEY_KEEP_DAYS, "30");
    save(&folders, KEY_KEEP_REGIONS, "10000002=30,10000043=30");
    let mut harness = start_late(&folders);
    crate::ui::pick(&mut harness, "Keep Domain", "90 days");
    assert!(!shown(&harness, "Cancel"));
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=30,10000043=90")
    );
}

#[test]
fn a_typed_period_saves_in_its_unit_and_refuses_what_is_out_of_range() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_ROWS_A_DAY, "10000002=10126,10000043=4936");
    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    open_section(&mut harness, "Market data");

    crate::ui::pick(&mut harness, "Keep Domain", "Other");
    replace_into(&mut harness, "Keep Domain number", "6");
    harness.key_press(Key::Enter);
    harness.run_steps(3);
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=30,10000043=180"),
        "30 days show as 1 month, so the 6 is months"
    );
    // The sales history rows are counted on the worker.
    crate::ui::wait_for_app(&mut harness);
    harness.remove_cursor();
    harness.run();
    crate::ui::picture(&mut harness, "settings-market-data-typed");

    for bad in ["0", "25", "x"] {
        replace_into(&mut harness, "Keep Domain number", bad);
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert!(shown(&harness, "7 days to 2 years"), "{bad}");
    }
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=30,10000043=180")
    );
    drop(harness);

    let mut fresh = start_at(&folders, vec2(1280.0, 720.0));
    open_section(&mut fresh, "Market data");
    assert!(shown(&fresh, "Keep Domain Other"));
    assert_eq!(
        field_text(&fresh, "Keep Domain number").as_deref(),
        Some("6")
    );
}

#[test]
fn an_earlier_install_keeps_the_period_it_had() {
    for (key, value, words) in [
        // A period picked before, and a year downloaded without ever picking one.
        (KEY_KEEP_DAYS, "730", "2 years"),
        (KEY_HAVE_FROM, "-354", "1 year"),
    ] {
        let folders = Folders::new();
        with_amarr(&folders);
        save(&folders, key, value);
        let mut harness = start_at(&folders, vec2(1280.0, 720.0));
        open_section(&mut harness, "Market data");
        for region in ["The Forge", "Domain"] {
            assert!(
                shown(&harness, &format!("Keep {region} {words}")),
                "{key}: {region} keeps {words}"
            );
        }
    }
}

#[test]
fn removing_a_region_with_days_asks_and_deletes_them() {
    let folders = Folders::new();
    with_amarr(&folders);
    with_sinq(&folders);
    let today = LATE / 86_400;
    let rows: Vec<_> = (today - 30..today)
        .map(|day| (34, history_day(day)))
        .collect();
    folders
        .store()
        .add_day_history(10_000_032, &rows)
        .expect("the days save");
    save(
        &folders,
        KEY_HELD,
        &format!("10000032:{}:{}", today - 30, today - 1),
    );
    save(&folders, KEY_KEEP_REGIONS, "10000032=30");
    save(&folders, KEY_EXTRA_REGIONS, "10000032");
    let mut harness = start_late(&folders);

    click(&mut harness, "Remove Sinq Laison");
    assert!(shown(&harness, "Delete 30 days of sales history?"));
    assert_eq!(
        saved(&folders, KEY_EXTRA_REGIONS).as_deref(),
        Some("10000032")
    );
    click(&mut harness, "Delete");

    assert_eq!(saved(&folders, KEY_EXTRA_REGIONS), None);
    assert_eq!(saved(&folders, KEY_HELD).as_deref(), Some(""));
    assert!(
        folders
            .store()
            .day_history(34, 10_000_032)
            .expect("days")
            .is_empty()
    );
}

#[test]
fn an_extra_region_shows_with_a_remove_mark_and_saves() {
    let folders = Folders::new();
    with_amarr(&folders);
    with_sinq(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Market data");

    click(&mut harness, "+ Region");
    type_into(&mut harness, "Search Region", "sinq");
    click_nth(&mut harness, "Sinq Laison", 0);

    assert_eq!(
        saved(&folders, KEY_EXTRA_REGIONS).as_deref(),
        Some("10000032"),
        "the added region is saved as its id"
    );
    assert!(shown(&harness, "Sinq Laison"), "the added region has a row");
    assert!(
        shown(&harness, "Remove Sinq Laison"),
        "the row has a remove button"
    );
    drop(harness);

    let mut fresh = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut fresh, "Market data");
    assert!(
        shown(&fresh, "Sinq Laison"),
        "the added region reads back from the store"
    );
    click(&mut fresh, "Remove Sinq Laison");
    assert_eq!(
        saved(&folders, KEY_EXTRA_REGIONS),
        None,
        "removing the last region clears the setting"
    );
    assert!(
        !shown(&fresh, "Remove Sinq Laison"),
        "the removed region's row is gone"
    );
}

#[test]
fn a_bad_saved_extra_region_skips_what_does_not_parse_and_merges_hub_regions() {
    let folders = Folders::new();
    with_amarr(&folders);
    with_sinq(&folders);
    save(&folders, KEY_EXTRA_REGIONS, "abc,10000032,!,10000043");
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Market data");

    assert!(shown(&harness, "Remove Sinq Laison"), "a good id shows");
    assert!(
        shown(&harness, "Domain") && shown(&harness, "Amarr VIII"),
        "a region with a hub keeps its stations"
    );
    assert!(
        !shown(&harness, "Remove Domain"),
        "a region that also has a hub has no remove mark"
    );
}

#[test]
fn a_regions_row_stays_inside_a_narrow_card() {
    let folders = Folders::new();
    with_amarr(&folders);
    with_sinq(&folders);
    save(&folders, KEY_EXTRA_REGIONS, "10000032");
    save(&folders, KEY_KEEP_REGIONS, "10000032=180,10000043=180");
    let mut harness = start_at(&folders, vec2(840.0, 720.0));
    open_section(&mut harness, "Market data");

    let edge = harness.get_by_label("+ Region").rect().right();
    let remove = harness.get_by_label("Remove Sinq Laison").rect();
    let unit = harness.get_by_label("Keep Sinq Laison unit months").rect();
    assert!(
        unit.right() <= remove.left() && remove.right() <= edge,
        "nothing overlaps or leaves the card: {unit:?}, {remove:?}, {edge}"
    );
    let forge = harness.get_by_label("Keep The Forge 30 days").rect();
    assert!(forge.bottom() < remove.top(), "each region has its own row");
}

#[test]
fn the_window_never_counts_the_stored_rows_itself() {
    let folders = Folders::new();
    with_amarr(&folders);
    seed_sales_history(&folders);
    // 30 days of these rows come to less than is stored.
    save(&folders, KEY_ROWS_A_DAY, "10000002=10126,10000043=4936");
    let mut harness = start_before_setup(&folders, vec2(1280.0, 1400.0));
    // The worker is kept busy, so a count shown now could only be the window's own.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let queued = harness
        .state_mut()
        .shared_mut()
        .worker
        .run(Box::new(move || {
            held.recv().expect("the test releases the worker");
        }));
    assert!(queued, "the worker runs");
    // Setup opens on Market data.
    click(&mut harness, Page::Setup.label());
    harness.run_steps(3);

    assert!(shown(&harness, "Disk space"));
    assert!(!shown(&harness, "19.8 MB"), "no frame counts the rows");
    assert!(
        !shown(&harness, "18.9 MB"),
        "At most waits for the stored size"
    );

    release.send(()).expect("the worker waits");
    crate::ui::wait_for_app(&mut harness);
    assert!(shown(&harness, "19.8 MB"), "the worker's count shows");
}

#[test]
fn the_disk_space_card_shows_zero_when_nothing_is_stored() {
    let folders = Folders::new();
    with_amarr(&folders);
    let mut harness = start_at(&folders, vec2(1280.0, 1400.0));
    open_section(&mut harness, "Market data");
    crate::ui::wait_for_app(&mut harness);

    assert!(shown(&harness, "Disk space"));
    assert!(shown(&harness, "0 B"), "nothing stored is zero bytes");
    assert!(
        shown(&harness, "–"),
        "the planned size is missing while rows per day are unknown"
    );
    assert!(!shown(&harness, "Nothing stored yet"));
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

    let message = "Prices: enter whole minutes from 1 to 1,440.";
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

/// The first line of an EVE Ref day file.
fn everef_header() -> &'static str {
    "average,date,highest,lowest,order_count,volume,http_last_modified,region_id,type_id"
}

fn stored_history_rows(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM market_history", [], |row| row.get(0))
        .expect("count rows")
}

/// A day's date as `YYYY-MM-DD`, for the Unix days these tests script.
fn day_date(day: i64) -> String {
    let shifted = day + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// A day's file with one row an item in each of `regions`, bzip2-compressed as EVE Ref sends it.
fn day_reply(date: &str, regions: &[u32]) -> BytesResponse {
    let mut text = everef_header().to_owned();
    for region in regions {
        text.push_str(&format!("\r\n1.0,{date},1.0,1.0,1,10,stamp,{region},34"));
    }
    text.push_str("\r\n");
    let mut encoder = BzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(text.as_bytes())
        .expect("the day compresses");
    BytesResponse {
        status: 200,
        etag: None,
        last_modified: None,
        retry_after: None,
        body: encoder.finish().expect("the day compresses"),
    }
}

/// The answer for a day EVE Ref does not have.
fn missing_reply() -> BytesResponse {
    BytesResponse {
        status: 404,
        etag: None,
        last_modified: None,
        retry_after: None,
        body: Vec::new(),
    }
}

/// The answer for a day EVE Ref cannot serve.
fn failed_reply() -> BytesResponse {
    BytesResponse {
        status: 500,
        etag: None,
        last_modified: None,
        retry_after: None,
        body: Vec::new(),
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answers each day with its scripted file, or a 404, and records the days asked for.
#[derive(Clone, Default)]
struct Everef {
    replies: Arc<Mutex<BTreeMap<String, BytesResponse>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl Everef {
    fn new() -> Self {
        Self::default()
    }

    fn put(&self, date: &str, reply: BytesResponse) {
        locked(&self.replies).insert(date.to_owned(), reply);
    }

    fn calls(&self) -> Vec<String> {
        locked(&self.calls).clone()
    }
}

impl BytesHttp for Everef {
    fn get_bytes(
        &self,
        url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        let date = url
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_prefix("market-history-"))
            .and_then(|name| name.strip_suffix(".csv.bz2"))
            .unwrap_or_default()
            .to_owned();
        locked(&self.calls).push(date.clone());
        Ok(locked(&self.replies)
            .get(&date)
            .cloned()
            .unwrap_or_else(missing_reply))
    }
}

/// Names Sinq Laison, Dodixie and its Federation Navy station, as the Markets tests do, so the
/// route's destination can move there.
fn with_sinq(folders: &Folders) {
    let db = Connection::open(folders.data.join("sde.sqlite")).expect("the game data opens");
    db.execute(
        "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
        params![10_000_032_i64, "Sinq Laison"],
    )
    .expect("the region is named");
    db.execute(
        "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            30_002_659_i64,
            "Dodixie",
            "dodixie",
            10_000_032_i64,
            1_000_000_i32
        ],
    )
    .expect("the system is named");
    db.execute(
        "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
        params![
            60_001_216_i64,
            "Dodixie IX - Moon 20 - Federation Navy Assembly Plant",
            30_002_659_i64
        ],
    )
    .expect("the station is named");
}

/// The app in a window, with its clock moved by the test.
fn import_harness(folders: &Folders, clock: &Arc<AtomicI64>) -> Harness<'static, App> {
    let at = Arc::clone(clock);
    let config = AppConfig {
        data_dir: folders.data.clone(),
        cache_dir: folders.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(move || at.load(Ordering::SeqCst)),
        eve: Box::new(NoEve),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = crate::ui::start_app(vec2(1280.0, 720.0), config);
    crate::ui::wait_for_app(&mut harness);
    harness.run_steps(2);
    harness
}

/// Steps frames with the clock moving, until `done`. The worker needs a second's gap between two
/// requests, so every frame moves the clock by two seconds.
fn settle_until(
    harness: &mut Harness<'_, App>,
    clock: &Arc<AtomicI64>,
    what: &str,
    done: impl Fn(&Harness<'_, App>) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last_progress = history_import::progress(&harness.ctx);
    let mut changed_at = 0_usize;
    let mut round = 0_usize;
    while Instant::now() < deadline {
        let progress = history_import::progress(&harness.ctx);
        if progress != last_progress {
            last_progress = progress;
            changed_at = round;
        }
        if round - changed_at < 5 || round.is_multiple_of(50) {
            clock.fetch_add(2, Ordering::SeqCst);
        }
        harness.run_steps(1);
        if done(harness) {
            return;
        }
        round = round.saturating_add(1);
        thread::sleep(Duration::from_millis(2));
    }
    panic!("{what} did not finish");
}

/// Steps a fixed number of frames with the clock moving.
fn settle_steps(harness: &mut Harness<'_, App>, clock: &Arc<AtomicI64>, steps: usize) {
    for _ in 0..steps {
        clock.fetch_add(2, Ordering::SeqCst);
        harness.run_steps(1);
        thread::sleep(Duration::from_millis(2));
    }
}

/// Whether any notice names a failed sales history fetch.
fn sales_failure_notice(harness: &mut Harness<'_, App>) -> bool {
    harness
        .state_mut()
        .shared_mut()
        .notices
        .iter()
        .any(|notice| notice.text.to_lowercase().contains("fail"))
}

fn history_day(day: i64) -> HistoryDay {
    HistoryDay {
        day,
        average: Money::from_ten_thousandths(10_000),
        highest: Money::from_ten_thousandths(10_000),
        lowest: Money::from_ten_thousandths(10_000),
        volume: 1,
        orders: 1,
    }
}

/// The three data days of the first run: 10 newest, then 9 and 8.
fn script_three_days(fake: &Everef, regions: &[u32]) {
    fake.put(DAY_10, day_reply(DAY_10, regions));
    fake.put(DAY_9, day_reply(DAY_9, regions));
    fake.put(DAY_8, day_reply(DAY_8, regions));
}

#[test]
fn the_first_run_saves_the_days_newest_first_for_the_route_regions() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_KEEP_DAYS, "90");
    let fake = Everef::new();
    script_three_days(&fake, &[10_000_002, 10_000_043, 10_000_032]);
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake));

    settle_until(&mut harness, &clock, "the first run", |h| {
        requests.calls().len() >= 90 && !history_import::running(&h.ctx)
    });

    let calls = requests.calls();
    assert_eq!(calls.len(), 90, "the whole 90 day window is asked for");
    assert_eq!(&calls[..3], &[DAY_10, DAY_9, DAY_8], "newest first");
    assert!(
        calls[3..].windows(2).all(|pair| pair[0] > pair[1]),
        "the rest is one descending run: {:?}",
        &calls[3..6]
    );
    assert_eq!(held_part(&folders, KEY_HAVE_FROM).as_deref(), Some("-79"));
    assert_eq!(held_part(&folders, KEY_HAVE_TO).as_deref(), Some("10"));
    assert_eq!(
        held_part(&folders, KEY_HAVE_REGIONS).as_deref(),
        Some("10000002,10000043")
    );
    assert_eq!(
        saved(&folders, KEY_ROWS_A_DAY).as_deref(),
        Some("10000002=1,10000043=1")
    );
    assert!(saved(&folders, KEY_UPDATED_AT).is_some());

    let store = folders.store();
    assert_eq!(store.day_history(34, 10_000_002).expect("rows").len(), 3);
    assert_eq!(store.day_history(34, 10_000_043).expect("rows").len(), 3);
    assert!(
        store.day_history(34, 10_000_032).expect("rows").is_empty(),
        "a region the route does not use is dropped"
    );

    click(&mut harness, Page::Setup.label());
    open_section(&mut harness, "Market data");
    assert!(shown(&harness, "Updated"), "the section names the update");
    assert!(
        !shown(&harness, "Not yet"),
        "the section shows the saved time"
    );
}

#[test]
fn extra_regions_are_downloaded_and_bad_ids_are_skipped() {
    let folders = Folders::new();
    with_amarr(&folders);
    with_sinq(&folders);
    save(&folders, KEY_KEEP_DAYS, "90");
    save(&folders, KEY_EXTRA_REGIONS, "abc,10000032,!");
    let fake = Everef::new();
    script_three_days(&fake, &[10_000_002, 10_000_043, 10_000_032]);
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake));

    settle_until(&mut harness, &clock, "the first run", |h| {
        requests.calls().len() >= 90 && !history_import::running(&h.ctx)
    });

    assert_eq!(
        held_part(&folders, KEY_HAVE_REGIONS).as_deref(),
        Some("10000002,10000032,10000043"),
        "the added region is fetched like the hubs' regions"
    );
    let store = folders.store();
    assert_eq!(
        store.day_history(34, 10_000_032).expect("rows").len(),
        3,
        "the added region's rows are kept"
    );
    assert!(
        harness.state_mut().shared_mut().notices.is_empty(),
        "a bad saved id is skipped quietly: {:?}",
        harness.state_mut().shared_mut().notices
    );
}

#[test]
fn a_second_start_asks_for_nothing_and_a_later_start_only_for_the_new_day() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_KEEP_DAYS, "90");
    let fake = Everef::new();
    script_three_days(&fake, &[10_000_002, 10_000_043]);
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake.clone()));

    settle_until(&mut harness, &clock, "the first run", |h| {
        requests.calls().len() >= 90 && !history_import::running(&h.ctx)
    });
    let first = requests.calls().len();
    let ended = clock.load(Ordering::SeqCst);

    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake.clone()));
    settle_steps(&mut harness, &clock, 5);
    assert_eq!(requests.calls().len(), first, "nothing is missing yet");

    fake.put(DAY_11, day_reply(DAY_11, &[10_000_002, 10_000_043]));
    clock.store(ended + 86_400 + 3_600, Ordering::SeqCst);
    settle_until(&mut harness, &clock, "the new day", |h| {
        requests.calls().len() > first && !history_import::running(&h.ctx)
    });

    let calls = requests.calls();
    assert_eq!(calls.len(), first + 1, "only the new day is asked for");
    assert_eq!(calls.last().map(String::as_str), Some(DAY_11));
    assert_eq!(held_part(&folders, KEY_HAVE_FROM).as_deref(), Some("-78"));
    assert_eq!(held_part(&folders, KEY_HAVE_TO).as_deref(), Some("11"));
}

#[test]
fn a_changed_destination_region_fetches_only_the_new_region() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_KEEP_DAYS, "90");
    let fake = Everef::new();
    script_three_days(&fake, &[10_000_002, 10_000_043]);
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake));

    settle_until(&mut harness, &clock, "the first run", |h| {
        requests.calls().len() >= 90 && !history_import::running(&h.ctx)
    });
    assert_eq!(
        held_part(&folders, KEY_HAVE_REGIONS).as_deref(),
        Some("10000002,10000043")
    );

    with_sinq(&folders);
    {
        let mut store = folders.store();
        let mut setup = store.trade_route_setup("Main run").expect("the route");
        setup.to_station = 60_001_216;
        store
            .save_trade_route_setup("Main run", &setup)
            .expect("the route saves");
    }

    settle_until(&mut harness, &clock, "the changed route", |h| {
        requests.calls().len() >= 120 && !history_import::running(&h.ctx)
    });

    let calls = requests.calls();
    assert_eq!(calls.len(), 120, "a new region starts at 30 days");
    assert_eq!(&calls[90..93], &[DAY_10, DAY_9, DAY_8], "newest first");
    assert_eq!(
        saved(&folders, KEY_HELD).as_deref(),
        Some("10000002:-79:10,10000032:-19:10"),
        "the region still in use keeps its 90 days and the old one is not held"
    );
    assert_eq!(
        saved(&folders, KEY_KEEP_REGIONS).as_deref(),
        Some("10000002=90,10000043=90")
    );
}

#[test]
fn a_missing_yesterday_is_skipped_quietly_and_asked_again() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_KEEP_DAYS, "90");
    let fake = Everef::new();
    fake.put(DAY_10, missing_reply());
    fake.put(DAY_9, day_reply(DAY_9, &[10_000_002, 10_000_043]));
    fake.put(DAY_8, day_reply(DAY_8, &[10_000_002, 10_000_043]));
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake));

    settle_until(&mut harness, &clock, "the missing day", |h| {
        requests.calls().len() >= 90 && !history_import::running(&h.ctx)
    });

    let calls = requests.calls();
    assert_eq!(calls.len(), 90, "the run goes on past the missing day");
    assert_eq!(&calls[..3], &[DAY_10, DAY_9, DAY_8], "newest first");
    assert_eq!(
        held_part(&folders, KEY_HAVE_FROM).as_deref(),
        Some("-79"),
        "the older days are saved"
    );
    assert_eq!(
        held_part(&folders, KEY_HAVE_TO).as_deref(),
        Some("9"),
        "the held range ends on the day before yesterday"
    );
    let store = folders.store();
    assert_eq!(
        store.day_history(34, 10_000_002).expect("rows").len(),
        2,
        "the two published days are kept"
    );
    assert_eq!(history_import::failure(&harness.ctx), None);
    assert!(
        !sales_failure_notice(&mut harness),
        "a missing day is not a failure"
    );

    let ended = clock.load(Ordering::SeqCst);
    clock.store(ended + 3_601, Ordering::SeqCst);
    settle_until(&mut harness, &clock, "the next ask", |h| {
        requests.calls().len() >= 91 && !history_import::running(&h.ctx)
    });

    let calls = requests.calls();
    assert_eq!(calls.len(), 91, "only yesterday is asked again");
    assert_eq!(calls.last().map(String::as_str), Some(DAY_10));
    assert_eq!(history_import::failure(&harness.ctx), None);
    assert_eq!(
        held_part(&folders, KEY_HAVE_TO).as_deref(),
        Some("9"),
        "the held range still ends on the day before yesterday"
    );
}

#[test]
fn a_missing_day_before_yesterday_drops_the_newer_days_with_it() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_KEEP_DAYS, "90");
    save(&folders, KEY_HAVE_FROM, "-79");
    save(&folders, KEY_HAVE_TO, "8");
    save(&folders, KEY_HAVE_REGIONS, "10000002,10000043");
    let fake = Everef::new();
    fake.put(DAY_9, missing_reply());
    fake.put(DAY_10, day_reply(DAY_10, &[10_000_002, 10_000_043]));
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake.clone()));

    settle_until(&mut harness, &clock, "the missing day", |h| {
        !requests.calls().is_empty() && !history_import::running(&h.ctx)
    });

    let calls = requests.calls();
    assert_eq!(
        calls,
        vec![DAY_9.to_owned()],
        "the newer day is dropped with the missing one"
    );
    assert_eq!(
        held_part(&folders, KEY_HAVE_TO).as_deref(),
        Some("8"),
        "the held range does not move"
    );
    assert!(
        folders
            .store()
            .day_history(34, 10_000_002)
            .expect("the rows")
            .is_empty(),
        "the newer day is not saved"
    );
    assert_eq!(history_import::failure(&harness.ctx), None);
    assert!(
        !sales_failure_notice(&mut harness),
        "a missing day is not a failure"
    );

    let ended = clock.load(Ordering::SeqCst);
    fake.put(DAY_9, day_reply(DAY_9, &[10_000_002, 10_000_043]));
    clock.store(ended + 3_601, Ordering::SeqCst);
    settle_until(&mut harness, &clock, "the next ask", |h| {
        requests.calls().len() >= 3 && !history_import::running(&h.ctx)
    });

    let calls = requests.calls();
    assert_eq!(
        &calls[1..],
        &[DAY_9, DAY_10],
        "both days are asked again an hour later"
    );
    assert_eq!(
        held_part(&folders, KEY_HAVE_TO).as_deref(),
        Some("10"),
        "the range moves only once both days are saved"
    );
}

#[test]
fn a_failed_fetch_shows_in_the_section_and_the_next_try_clears_it() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_KEEP_DAYS, "90");
    let fake = Everef::new();
    fake.put(DAY_10, failed_reply());
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake.clone()));

    settle_until(&mut harness, &clock, "the failed day", |h| {
        !requests.calls().is_empty() && !history_import::running(&h.ctx)
    });

    assert_eq!(
        history_import::failure(&harness.ctx).as_deref(),
        Some("ESI answered with status 500")
    );
    assert!(!sales_failure_notice(&mut harness), "no global notice");

    click(&mut harness, Page::Setup.label());
    open_section(&mut harness, "Market data");
    assert!(shown(&harness, "Failed"), "the section names the failure");
    let rect = harness
        .query_all_by_label("Failed")
        .next()
        .expect("the failed text shows")
        .rect();
    assert!(
        crate::ui::coloured(&mut harness, rect),
        "Failed is drawn in the stale colour"
    );
    assert!(
        crate::ui::hover(&mut harness, "Failed")
            .iter()
            .any(|tip| tip == "ESI answered with status 500"),
        "the reason shows on hover"
    );

    let ended = clock.load(Ordering::SeqCst);
    clock.store(ended + 3_601, Ordering::SeqCst);
    script_three_days(&fake, &[10_000_002, 10_000_043]);
    settle_until(&mut harness, &clock, "the next try", |h| {
        requests.calls().len() >= 91 && !history_import::running(&h.ctx)
    });

    assert_eq!(history_import::failure(&harness.ctx), None);
    assert!(
        !shown(&harness, "Failed"),
        "a successful try clears the failure"
    );
    assert!(
        harness
            .query_all_by_label_contains("1970-01-")
            .next()
            .is_some(),
        "the successful try shows the saved time"
    );
}

#[test]
fn a_shorter_keep_prunes_old_days_and_moves_the_held_range() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_KEEP_DAYS, "90");
    save(&folders, KEY_HAVE_FROM, "0");
    save(&folders, KEY_HAVE_TO, "399");
    save(&folders, KEY_HAVE_REGIONS, "10000002,10000043");
    {
        let mut store = folders.store();
        store
            .add_day_history(
                10_000_002,
                &[
                    (34, history_day(0)),
                    (34, history_day(100)),
                    (34, history_day(399)),
                ],
            )
            .expect("the old days save");
    }
    let fake = Everef::new();
    // Day 400 is today, so keeping 90 days starts at day 310.
    let clock = Arc::new(AtomicI64::new(400 * 86_400));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake));

    settle_steps(&mut harness, &clock, 20);
    wait_for_prune(&mut harness, &clock);

    assert!(requests.calls().is_empty(), "nothing is downloaded");
    assert_eq!(held_part(&folders, KEY_HAVE_FROM).as_deref(), Some("310"));
    assert_eq!(held_part(&folders, KEY_HAVE_TO).as_deref(), Some("399"));
    let kept = folders
        .store()
        .day_history(34, 10_000_002)
        .expect("the rows");
    assert_eq!(kept.len(), 1, "only the day inside the window stays");
    assert_eq!(kept.first().map(|day| day.day), Some(399));
}

/// Makes every commit wait about 100 ms, as on a slow disk: a reader holds the database for that
/// long, again and again, and SQLite keeps new readers out while a commit waits for it. The thread
/// returns how many times it found the database changed.
fn slow_commits(folders: &Folders) -> (Arc<AtomicBool>, thread::JoinHandle<usize>) {
    let reader = Connection::open(folders.data.join("user.sqlite")).expect("a reader");
    reader
        .busy_timeout(Duration::from_secs(60))
        .expect("the reader waits");
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let thread = thread::spawn(move || {
        let mut versions = BTreeSet::new();
        while !stopped.load(Ordering::SeqCst) {
            reader
                .execute_batch("BEGIN; SELECT COUNT(*) FROM app_settings;")
                .expect("the reader reads");
            let version: i64 = reader
                .query_row("PRAGMA data_version", [], |row| row.get(0))
                .expect("the version");
            versions.insert(version);
            thread::sleep(Duration::from_millis(100));
            reader.execute_batch("COMMIT").expect("the reader ends");
            thread::sleep(Duration::from_millis(1));
        }
        versions.len()
    });
    (stop, thread)
}

#[test]
fn slow_commits_do_not_slow_the_frames_and_the_old_days_still_leave() {
    let folders = Folders::new();
    with_amarr(&folders);
    save(&folders, KEY_KEEP_DAYS, "7");
    save(&folders, KEY_KEEP_REGIONS, "10000002=7,10000043=7");
    save(&folders, KEY_HELD, "10000002:380:399,10000043:380:399");
    let rows: Vec<_> = (380..400)
        .flat_map(|day| (34..2_034).map(move |id| (id, history_day(day))))
        .collect();
    folders
        .store()
        .add_day_history(10_000_002, &rows)
        .expect("the days save");
    let clock = Arc::new(AtomicI64::new(LATE));
    let mut harness = import_harness(&folders, &clock);
    // Build looks at the store's data version in every frame.
    click(&mut harness, Page::Build.label());
    harness.run_steps(5);
    let (stop, reader) = slow_commits(&folders);
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(Everef::new()));
    harness.run_steps(1);
    assert!(
        history_import::pruning(&harness.ctx),
        "old days are leaving"
    );

    let began = Instant::now();
    let mut frames = Vec::new();
    while history_import::pruning(&harness.ctx) && began.elapsed() < Duration::from_secs(100) {
        let started = Instant::now();
        harness.run_steps(1);
        frames.push(started.elapsed());
        thread::sleep(Duration::from_millis(5));
    }
    stop.store(true, Ordering::SeqCst);
    let changes = reader.join().expect("the reader stops");
    // 2,000 items in steps of 5 would be 400 commits.
    assert!(
        (3..100).contains(&changes),
        "a slow commit makes no smaller steps: {changes} changes"
    );
    frames.sort_unstable();
    let median = frames.get(frames.len() / 2).copied().expect("frames");
    let worst = frames.last().copied().expect("frames");
    assert!(
        median < Duration::from_millis(50),
        "frames wait for commits: {median:?} in the middle"
    );
    assert!(worst < Duration::from_secs(2), "a frame took {worst:?}");
    assert!(
        !history_import::pruning(&harness.ctx),
        "the old days never left"
    );
    assert_eq!(folders.store().day_history_rows().expect("rows"), 14_000);
}

#[test]
fn without_the_start_call_no_request_is_made() {
    let folders = Folders::new();
    with_amarr(&folders);
    let requests = Everef::new();
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);

    settle_steps(&mut harness, &clock, 30);

    assert!(requests.calls().is_empty());
    assert!(!history_import::running(&harness.ctx));
    assert_eq!(saved(&folders, KEY_HELD), None);
}

#[test]
fn a_frame_while_a_day_is_saved_stays_quick_and_shows_the_progress() {
    let folders = Folders::new();
    with_amarr(&folders);
    let regions = [10_000_002, 10_000_043];
    save(&folders, KEY_KEEP_DAYS, "30");
    save(&folders, KEY_KEEP_REGIONS, "10000002=7,10000043=7");
    let fake = Everef::new();
    for day in 4..=10 {
        let date = day_date(day);
        fake.put(&date, day_reply(&date, &regions));
    }
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = import_harness(&folders, &clock);
    let requests = fake.clone();
    let version_before = harness.state_mut().shared_mut().store.data_version();
    let reader = Connection::open(folders.data.join("user.sqlite")).expect("read connection");
    reader
        .busy_timeout(Duration::from_secs(1))
        .expect("read timeout");

    // A slow disk: another connection holds the write lock while the worker tries to save.
    let blocker = Connection::open(folders.data.join("user.sqlite")).expect("second connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE")
        .expect("the write lock is held");
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake));
    settle_until(&mut harness, &clock, "the first request", |_| {
        !requests.calls().is_empty()
    });
    thread::sleep(Duration::from_millis(30));

    for _ in 0..5 {
        clock.fetch_add(2, Ordering::SeqCst);
        let started = Instant::now();
        harness.run_steps(1);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a frame took {:?}",
            started.elapsed()
        );
    }
    let stored = stored_history_rows(&reader);
    assert_eq!(stored, 0, "the day is not recorded while its save waits");
    assert!(shown(&harness, "Market history: 1 of 7 days"));

    blocker
        .execute_batch("ROLLBACK")
        .expect("the lock is released");
    drop(blocker);
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut saved_rows = 0_i64;
    while saved_rows == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
        saved_rows = stored_history_rows(&reader);
    }
    assert!(saved_rows > 0, "the worker committed the first day's rows");
    assert_eq!(
        harness.state_mut().shared_mut().store.data_version(),
        version_before,
        "a worker commit during a save does not change the data version"
    );
    settle_until(&mut harness, &clock, "the first run", |h| {
        requests.calls().len() >= 7 && !history_import::running(&h.ctx)
    });
    assert_ne!(
        harness.state_mut().shared_mut().store.data_version(),
        version_before,
        "once the save is over the data version follows SQLite's again"
    );

    let expected: Vec<HistoryDay> = (4..=10)
        .map(|day| HistoryDay {
            day,
            average: Money::from_ten_thousandths(10_000),
            highest: Money::from_ten_thousandths(10_000),
            lowest: Money::from_ten_thousandths(10_000),
            volume: 10,
            orders: 1,
        })
        .collect();
    let store = folders.store();
    for region in regions {
        assert_eq!(
            store.day_history(34, region).expect("rows"),
            expected,
            "region {region}"
        );
    }
    assert_eq!(
        saved(&folders, KEY_HELD).as_deref(),
        Some("10000002:4:10,10000043:4:10")
    );
    assert!(
        harness
            .query_all_by_label_contains("Market history: ")
            .next()
            .is_none(),
        "the progress is gone when the run ends"
    );
}
