use super::*;

use super::loading::*;

/// Every label and value in the tree, in tree order.
fn labels(harness: &Harness<'static, App>) -> Vec<String> {
    harness
        .root()
        .children_recursive()
        .filter_map(|node| {
            let node = node.accesskit_node();
            node.label().or_else(|| node.value())
        })
        .collect()
}

/// Adds the two-point record set and its copy: Main at `FIRST_AT` with 160 PAU and at `NOW`
/// with the whole scenario.
fn add_two_points(store: &mut Store) {
    store
        .add_record(&load_record(
            MAIN,
            FIRST_AT,
            Snapshot::Seen(Holdings {
                wallet: Some(isk("1,000,000.00")),
                assets: Some(BTreeMap::from([(LOAD_PAU, 160)])),
                sell_orders: Some(Money::ZERO),
                buy_escrow: Some(Money::ZERO),
                jobs_output: Some(BTreeMap::new()),
                contracts: Some(mop_core::net_worth::ContractHoldings::default()),
            }),
        ))
        .expect("the first record is written");
    add_main_latest(store);
    seed_history(store);
    store
        .save_point_prices(&load_copy(false))
        .expect("the copy is saved");
}

/// Opens the page and waits for its card to be drawn.
fn open_ready(harness: &mut Harness<'static, App>) {
    open_net_worth(harness);
    settle(harness, "the net worth card", |h| {
        shown(h, "Show All parts")
    });
}

#[test]
fn the_headline_shows_the_last_point_and_the_changes_over_the_range() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_two_points(&mut harness.state_mut().shared_mut().store);

    open_ready(&mut harness);
    assert!(shown(&harness, "18.3M"));
    assert!(shown(&harness, "ISK"));
    assert!(shown(&harness, "7 days"));
    assert!(shown(&harness, "+7.7M (+72.7%)"));
    assert!(shown(&harness, "Price moves"));
    assert!(shown(&harness, "+192,000"));
    assert!(shown(&harness, "Other"));
    assert!(shown(&harness, "+7.5M"));

    click(&mut harness, "Prices Forge sell 5%");
    click(&mut harness, "Forge buy 5%");
    settle(&mut harness, "the buy priced card", |h| shown(h, "17.3M"));
    assert!(shown(&harness, "Prices Forge buy 5%"));
    assert!(shown(&harness, "+7.6M (+79.0%)"));
    assert!(shown(&harness, "+161,600"));
}

#[test]
fn the_change_is_since_yesterday_when_the_earlier_point_is_the_day_before() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    {
        let store = &mut harness.state_mut().shared_mut().store;
        let before = NOW - 85_600;
        store
            .add_record(&load_record(
                MAIN,
                before,
                load_seen(Some("1,000,000.00"), &[(LOAD_PAU, 160)], None, None, &[]),
            ))
            .expect("the earlier record is written");
        store
            .save_point_prices(&PointPrices {
                at: before,
                published_at: None,
                rows: BTreeMap::from([((LOAD_PAU, Side::Sell), load_row("60,000.00"))]),
            })
            .expect("the earlier copy is saved");
        store
            .add_record(&load_record(
                MAIN,
                NOW,
                load_seen(Some("1,000,000.00"), &[(LOAD_PAU, 170)], None, None, &[]),
            ))
            .expect("the latest record is written");
        store
            .save_point_prices(&load_copy(false))
            .expect("the latest copy is saved");
    }

    open_ready(&mut harness);
    assert!(shown(&harness, "11.4M"));
    assert!(shown(&harness, "1 day"));
    assert!(shown(&harness, "+804,000 (+7.6%)"));
    assert!(shown(&harness, "Price moves"));
    assert!(shown(&harness, "+192,000"));
    assert!(shown(&harness, "Other"));
    assert!(shown(&harness, "+612,000"));
    assert!(
        !shown(&harness, "7 days"),
        "two points have no range comparison"
    );
}

#[test]
fn an_empty_range_says_so_and_a_later_record_shows_after_leaving_and_returning() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    open_net_worth(&mut harness);
    settle(&mut harness, "the empty history card", |h| {
        shown(h, "No net worth history yet.")
    });
    assert!(shown(&harness, "Update"));

    harness
        .state_mut()
        .shared_mut()
        .store
        .add_record(&load_record(
            MAIN,
            NOW,
            load_seen(Some("1,234,567.89"), &[], None, None, &[]),
        ))
        .expect("the record is written");

    harness
        .state_mut()
        .show_page(eve_means_of_profit::rail::Page::Today);
    harness.run();
    open_net_worth(&mut harness);
    settle(&mut harness, "the one point card", |h| shown(h, "1.2M"));

    assert!(shown(&harness, "ISK"));
    let drawn = labels(&harness);
    assert!(
        !drawn
            .iter()
            .any(|text| text.starts_with("Forge sell, 5% price ·")),
        "no publication time is named for a source without one"
    );
    assert!(!drawn.iter().any(|text| text.starts_with("Price moves")));
    assert!(!shown(&harness, "1 day"));
}

#[test]
fn an_unpriced_type_is_named_with_its_units_on_hover() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    harness
        .state_mut()
        .shared_mut()
        .store
        .add_record(&load_record(
            MAIN,
            NOW,
            Snapshot::Seen(Holdings {
                wallet: Some(isk("1,000,000.00")),
                assets: Some(BTreeMap::from([(587, 3)])),
                sell_orders: None,
                buy_escrow: None,
                jobs_output: Some(BTreeMap::new()),
                contracts: Some(ContractHoldings::default()),
            }),
        ))
        .expect("the record is written");

    open_ready(&mut harness);
    assert!(shown(&harness, "1M"));
    assert!(shown(&harness, "1 unpriced"));
    assert_eq!(
        hover(&mut harness, "1 unpriced"),
        vec!["Rifter × 3".to_owned()]
    );
}

#[test]
fn a_failed_read_shows_the_error_line_and_keeps_the_last_points() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_two_points(&mut harness.state_mut().shared_mut().store);
    open_ready(&mut harness);
    assert!(shown(&harness, "18.3M"));

    let db = dir.path().join("data").join("user.sqlite");
    rusqlite::Connection::open(&db)
        .expect("the database opens")
        .execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE point_prices;")
        .expect("the copy table drops");
    harness
        .state_mut()
        .shared_mut()
        .store
        .set_setting("test.net_worth_revision", "1")
        .expect("the revision moves");

    settle(&mut harness, "the failed read line", |h| {
        shown(h, "Net worth failed to load.")
    });
    assert!(shown(&harness, "Retry"));
    assert!(shown(&harness, "18.3M"), "the last points stay");
    let shown_errors = errors(&mut harness);
    assert!(
        !shown_errors.iter().any(|text| {
            text.contains("point_prices") || text.contains("Could not read the prices")
        }),
        "a raw error is never shown as a notice: {shown_errors:?}"
    );
}
