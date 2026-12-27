use super::*;

use super::loading::*;
use eve_means_of_profit::kit::fmt::MISSING;

// The table tests below write their records and prices straight to the app's store. Main and Alt
// are both in the login, and Main is the latest point.

/// Alt's record: 90,000 seconds before `NOW`, so its data is a day old at the latest point.
const ALT_AT: i64 = NOW - 90_000;

/// Main at `NOW` with the whole scenario and Alt at `ALT_AT` with 1,000 Tritanium, priced at
/// PAU 61,200.00 and Tritanium 3.89.
fn add_tables_scenario(store: &mut Store) {
    store
        .add_record(&load_record(
            MAIN,
            NOW,
            load_seen(
                Some("1,234,567.89"),
                &[(LOAD_PAU, 160)],
                Some("6,120,000.00"),
                Some("550,100.00"),
                &[(LOAD_PAU, 10)],
            ),
        ))
        .expect("Main's record is written");
    store
        .add_record(&load_record(
            ALT,
            ALT_AT,
            load_seen(None, &[(TRITANIUM, 1_000)], None, None, &[]),
        ))
        .expect("Alt's record is written");
    store
        .save_point_prices(&PointPrices {
            at: NOW,
            published_at: Some(PUBLISHED),
            rows: BTreeMap::from([
                ((LOAD_PAU, Side::Sell), load_row("61,200.00")),
                ((TRITANIUM, Side::Sell), load_row("3.89")),
            ]),
        })
        .expect("the copy is saved");
}

/// Opens the page with Main and Alt in the login and the table scenario in the store.
fn start_tables(data: &TempDir) -> Harness<'static, App> {
    let mut harness = start_with_characters(
        data,
        Box::new(EmptyForge),
        vec![character(MAIN, "Main"), character(ALT, "Alt")],
    );
    add_tables_scenario(&mut harness.state_mut().shared_mut().store);
    open_net_worth(&mut harness);
    settle(&mut harness, "the net worth tables", |h| {
        shown(h, "Other parts")
    });
    harness
}

fn label_count(harness: &Harness<'static, App>, text: &str) -> usize {
    harness
        .query_all_by_value(text)
        .filter(|node| node.accesskit_node().role() == Role::Label)
        .count()
}

#[test]
fn the_character_table_lists_each_character_its_parts_and_its_stale_mark() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_tables(&dir);
    assert!(shown(&harness, "Characters"));
    assert!(shown(&harness, "Character"));
    assert!(shown(&harness, "Assets"));
    assert!(shown(&harness, "Wallet"));
    assert!(shown(&harness, "Sell orders"));
    assert!(shown(&harness, "Other parts"));
    assert!(shown(&harness, "Total"));
    assert_eq!(harness.query_all_by_label("Characters All").count(), 1);

    assert!(on_row(&harness, "Main", &["9.8M", "1.2M", "6.1M", "18.3M"]));
    assert!(on_row(&harness, "Alt", &["3,890", MISSING, "Stale"]));
    assert!(on_row(
        &harness,
        "Total",
        &["9.8M", "1.2M", "6.1M", "1.2M", "18.3M"]
    ));

    let stale = harness.get_by_label("Stale").rect();
    assert!(coloured(&mut harness, stale), "the stale mark is amber");
    assert_eq!(
        hover(&mut harness, "Stale"),
        vec!["Updated 1 day ago".to_owned()]
    );
}

#[test]
fn the_parts_table_shows_each_part_its_value_share_and_prices() {
    let dir = TempDir::new().expect("a temp folder");
    let harness = start_tables(&dir);

    assert!(shown(&harness, "Parts"));
    assert!(shown(&harness, "Part"));
    assert!(shown(&harness, "Value"));
    assert!(shown(&harness, "Share"));
    assert!(shown(&harness, "Prices"));
    assert_eq!(harness.query_all_by_label("Parts").count(), 1);

    assert!(on_row(
        &harness,
        "Assets",
        &["9,795,890.00", "53.5%", "Forge sell 5%"]
    ));
    assert!(on_row(
        &harness,
        "Wallet",
        &["1,234,567.89", "6.7%", MISSING]
    ));
    assert!(on_row(
        &harness,
        "Sell orders",
        &["6,120,000.00", "33.4%", "Own price"]
    ));
    assert!(on_row(
        &harness,
        "Jobs",
        &["612,000.00", "3.3%", "Forge sell 5%"]
    ));
    assert!(on_row(
        &harness,
        "Buy escrow",
        &["550,100.00", "3.0%", "Escrow"]
    ));
    assert_eq!(label_count(&harness, "Implants"), 0);
    assert_eq!(label_count(&harness, "PLEX vault"), 0);
}

#[test]
fn unticking_a_part_drops_its_column_and_row_and_adds_the_rest_up_again() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_tables(&dir);
    assert_eq!(label_count(&harness, "Sell orders"), 2);

    click(&mut harness, "Show All parts");
    click_checkbox(&mut harness, "Sell orders");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(4);

    assert_eq!(label_count(&harness, "Sell orders"), 0);
    assert!(!shown(&harness, "6,120,000.00"));
    assert!(on_row(&harness, "Main", &["12.2M"]));
    assert!(on_row(&harness, "Total", &["12.2M"]));
    assert!(on_row(&harness, "Wallet", &["1,234,567.89", "10.1%"]));
}

#[test]
fn without_points_the_two_tables_draw_nothing() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    open_net_worth(&mut harness);
    settle(&mut harness, "the empty history card", |h| {
        shown(h, "No net worth history yet.")
    });

    assert!(!shown(&harness, "Character"));
    assert!(!shown(&harness, "Other parts"));
    assert!(!shown(&harness, "Part"));
    assert!(!shown(&harness, "Share"));
    assert!(!shown(&harness, "100.0%"));
}
