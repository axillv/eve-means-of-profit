use super::*;

use super::loading::*;
use egui::Key;

/// Opens the Show popover by clicking the chip whose label is `label`.
fn open_show(harness: &mut Harness<'static, App>, label: &str) {
    click(harness, label);
}

/// Closes an open popover.
fn close_popover(harness: &mut Harness<'static, App>) {
    harness.key_press(Key::Escape);
    harness.run_steps(3);
}

/// Opens the page with Main's latest record and its price copy in the store.
fn start_with_points(data: &TempDir) -> Harness<'static, App> {
    let mut harness = start(data);
    {
        let store = &mut harness.state_mut().shared_mut().store;
        add_main_latest(store);
        store
            .save_point_prices(&load_copy(false))
            .expect("the copy is saved");
    }
    open_net_worth(&mut harness);
    settle(&mut harness, "the net worth card", |h| {
        shown(h, "Show All parts")
    });
    harness
}

#[test]
fn the_controls_start_at_the_defaults_and_a_pick_is_saved_at_once() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with_points(&dir);
    assert!(
        shown(&harness, "Range 30 days"),
        "the range starts at 30 days"
    );
    assert!(
        shown(&harness, "Prices Forge sell 5%"),
        "the price starts at the app-wide default"
    );
    assert!(shown(&harness, "Show All parts"));
    assert!(shown(&harness, "Characters All"));
    assert!(
        errors(&mut harness).is_empty(),
        "{:?}",
        errors(&mut harness)
    );

    click(&mut harness, "Range 30 days");
    click(&mut harness, "90 days");
    settle(&mut harness, "the 90 day range", |h| {
        shown(h, "Range 90 days")
    });
    assert!(!shown(&harness, "Range 7 days"));
    assert_eq!(
        store_of(&dir.path().join("data"))
            .setting("net_worth.range")
            .expect("the range setting"),
        Some("90d".to_owned())
    );

    click(&mut harness, "Prices Forge sell 5%");
    click(&mut harness, "Forge buy 5%");
    settle(&mut harness, "the buy price", |h| {
        shown(h, "Prices Forge buy 5%")
    });
    assert!(!shown(&harness, "Prices Forge sell 5%"));
    let store = store_of(&dir.path().join("data"));
    assert_eq!(
        store.value_price().expect("the saved price"),
        PriceRule::BuyFivePercent
    );
    assert!(
        errors(&mut harness).is_empty(),
        "{:?}",
        errors(&mut harness)
    );
    drop(store);
    assert_eq!(stored_records(&dir), 1, "the records are unchanged");
    assert_eq!(copies(&dir).len(), 1, "the price copies are unchanged");
    drop(harness);

    let mut restarted = start(&dir);
    open_net_worth(&mut restarted);
    settle(&mut restarted, "the restarted card", |h| {
        shown(h, "Range 90 days")
    });
    assert!(shown(&restarted, "Prices Forge buy 5%"));
    assert!(shown(&restarted, "Show All parts"));
}

#[test]
fn part_ticks_keep_the_basis_and_plex_is_saved_on_its_own() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    {
        let mut store = store_of(&dir.path().join("data"));
        add_main_latest(&mut store);
        store
            .save_point_prices(&load_copy(false))
            .expect("the copy is saved");
        store
            .save_net_worth_settings(&NetWorthSettings {
                basis: PriceBasis::LowestSell,
                shown: all_parts(),
            })
            .expect("the basis is saved");
    }
    open_net_worth(&mut harness);
    settle(&mut harness, "the net worth card", |h| {
        shown(h, "Show All parts")
    });
    open_show(&mut harness, "Show All parts");
    for part in [
        "Wallet",
        "Assets",
        "Sell orders",
        "PLEX vault",
        "Jobs",
        "Buy escrow",
    ] {
        assert!(ticked(&harness, part), "{part} is ticked");
    }

    click_checkbox(&mut harness, "Sell orders");
    close_popover(&mut harness);
    assert!(!ticked_or_gone(&harness, "Sell orders"));
    assert!(shown(&harness, "Show 5/6"));
    let mut store = store_of(&dir.path().join("data"));
    let settings = store.net_worth_settings().expect("the settings read");
    assert_eq!(settings.basis, PriceBasis::LowestSell, "the basis is kept");
    let mut seven = all_parts();
    seven.remove(&Part::SellOrders);
    assert_eq!(settings.shown, seven);
    drop(store);

    open_show(&mut harness, "Show 5/6");
    click_checkbox(&mut harness, "Sell orders");
    close_popover(&mut harness);
    assert_eq!(
        store_of(&dir.path().join("data"))
            .net_worth_settings()
            .expect("the settings read")
            .shown,
        all_parts()
    );
    assert!(shown(&harness, "Show All parts"));

    open_show(&mut harness, "Show All parts");
    click_checkbox(&mut harness, "PLEX vault");
    close_popover(&mut harness);
    assert_eq!(
        store_of(&dir.path().join("data"))
            .setting("net_worth.plex")
            .expect("the PLEX setting"),
        Some("0".to_owned())
    );
    assert!(shown(&harness, "Show 5/6"));

    open_show(&mut harness, "Show 5/6");
    click_checkbox(&mut harness, "PLEX vault");
    close_popover(&mut harness);
    assert_eq!(
        store_of(&dir.path().join("data"))
            .setting("net_worth.plex")
            .expect("the PLEX setting"),
        Some("1".to_owned())
    );
    assert!(shown(&harness, "Show All parts"));
}

/// Whether `label` is not ticked: a closed popover hides it, so look it up or treat it as gone.
fn ticked_or_gone(harness: &Harness<'static, App>, label: &str) -> bool {
    harness.query_all_by_label(label).any(|node| {
        node.accesskit_node().role() == Role::CheckBox
            && node.accesskit_node().toggled() == Some(Toggled::True)
    })
}

#[test]
fn a_failed_save_says_so_and_keeps_the_old_choice() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with_points(&dir);
    assert!(shown(&harness, "Range 30 days"));
    // Let any background load of the page finish before its settings table is dropped.
    wait_for_app(&mut harness);

    let db = dir.path().join("data").join("user.sqlite");
    rusqlite::Connection::open(&db)
        .expect("the database opens")
        .execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE app_settings;")
        .expect("the settings table drops");

    click(&mut harness, "Range 30 days");
    click(&mut harness, "7 days");
    settle(&mut harness, "the save error", |h| !errors(h).is_empty());
    assert!(
        shown(&harness, "Range 30 days"),
        "the old range is still shown"
    );
    assert!(!shown(&harness, "Range 7 days"));
    assert!(shown(&harness, "Prices Forge sell 5%"));
    assert!(shown(&harness, "Show All parts"));
    assert!(
        errors(&mut harness).iter().any(|text| {
            text.starts_with("Could not save the net worth settings: ")
                && text.contains("no such table: app_settings")
        }),
        "{:?}",
        errors(&mut harness)
    );
}

#[test]
fn a_failed_read_says_so_once_and_uses_the_defaults() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    {
        let store = &mut harness.state_mut().shared_mut().store;
        add_main_latest(store);
        store
            .save_point_prices(&load_copy(false))
            .expect("the copy is saved");
    }
    let db = dir.path().join("data").join("user.sqlite");
    rusqlite::Connection::open(&db)
        .expect("the database opens")
        .execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE net_worth_settings;")
        .expect("the settings table drops");

    open_net_worth(&mut harness);
    settle(&mut harness, "the default card", |h| {
        shown(h, "Show All parts")
    });
    // Something else saves meanwhile: the page reads its settings again and says nothing new.
    harness
        .state_mut()
        .shared_mut()
        .store
        .set_setting("another.page", "1")
        .expect("the other setting is saved");
    harness.run_steps(3);
    let read_errors: Vec<String> = errors(&mut harness)
        .into_iter()
        .filter(|text| text.starts_with("Could not read the net worth settings: "))
        .collect();
    assert_eq!(read_errors.len(), 1, "{read_errors:?}");
    assert!(
        read_errors[0].contains("no such table: net_worth_settings"),
        "{read_errors:?}"
    );
    assert!(shown(&harness, "Range 30 days"));
    assert!(shown(&harness, "Prices Forge sell 5%"));
    assert!(shown(&harness, "Characters All"));
    open_show(&mut harness, "Show All parts");
    for part in [
        "Wallet",
        "Assets",
        "Sell orders",
        "PLEX vault",
        "Jobs",
        "Buy escrow",
    ] {
        assert!(ticked(&harness, part), "{part} keeps its default");
    }
}
