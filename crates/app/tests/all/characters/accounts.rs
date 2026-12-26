use super::*;

/// Types into the text field that has this caption: clicks it, selects what it holds and types
/// `text` over it.
fn type_into(harness: &mut Harness<'_, App>, caption: &str, text: &str) {
    reveal_field(harness, caption);
    {
        let field = harness
            .query_all_by_label(caption)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .unwrap_or_else(|| panic!("no text field captioned {caption}"));
        field.hover();
    }
    harness.run_steps(2);
    {
        let field = harness
            .query_all_by_label(caption)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .unwrap_or_else(|| panic!("no text field captioned {caption}"));
        field.click();
    }
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    {
        let field = harness
            .query_all_by_label(caption)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .unwrap_or_else(|| panic!("no text field captioned {caption}"));
        field.type_text(text);
    }
    harness.run_steps(3);
}

fn reveal_field(harness: &mut Harness<'_, App>, caption: &str) {
    {
        let field = harness
            .query_all_by_label(caption)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .unwrap_or_else(|| panic!("no text field captioned {caption}"));
        field.scroll_to_me();
    }
    harness.run_steps(2);
}

/// The text the field with this caption holds.
fn field_text(harness: &Harness<'_, App>, caption: &str) -> Option<String> {
    harness
        .query_all_by_label(caption)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .and_then(|node| node.value())
}

/// The accounts the app's own store holds.
fn accounts_in(harness: &mut Harness<'_, App>) -> Vec<Account> {
    harness
        .state_mut()
        .shared_mut()
        .store
        .accounts()
        .expect("the accounts read")
}

/// Seeds an account through the store, with the characters given.
fn seed_account(env: &Env, name: &str, characters: &[u64]) -> i64 {
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let account = store.add_account(name).expect("the account");
    for character in characters {
        store
            .set_account(*character, Some(account))
            .expect("a character in it");
    }
    account
}

/// Seeds a PLEX count through the store.
fn seed_plex(env: &Env, account: i64, count: u64, at: i64) {
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    store.set_plex(account, count, at).expect("the count");
}

/// The PLEX counts the app's own store holds for the account.
fn plex_counts_in(harness: &mut Harness<'_, App>, account: i64) -> Vec<(i64, u64)> {
    harness
        .state_mut()
        .shared_mut()
        .store
        .plex_counts(account)
        .expect("the counts read")
}

/// Empties the text field that has this caption: selects all of it and deletes it.
fn clear_field(harness: &mut Harness<'_, App>, caption: &str) {
    reveal_field(harness, caption);
    {
        let field = harness
            .query_all_by_label(caption)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .unwrap_or_else(|| panic!("no text field captioned {caption}"));
        field.hover();
    }
    harness.run_steps(2);
    {
        let field = harness
            .query_all_by_label(caption)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .unwrap_or_else(|| panic!("no text field captioned {caption}"));
        field.click();
    }
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.key_press(Key::Backspace);
    harness.run_steps(3);
}

/// The plain Account cell of the row whose character cell shows `anchor`.
fn account_cell_node<'a>(
    harness: &'a Harness<'_, App>,
    anchor: &str,
    text: &'a str,
) -> egui_kittest::Node<'a> {
    let y = row_y(harness, anchor);
    harness
        .query_all_by_label(text)
        .find(|node| {
            node.accesskit_node().role() == Role::Label && (node.rect().center().y - y).abs() < 5.0
        })
        .unwrap_or_else(|| panic!("no Account cell showing {text:?} on the {anchor} row"))
}

/// Whether the row whose character cell shows `anchor` has an Account cell showing `text`.
fn account_on_row(harness: &Harness<'_, App>, anchor: &str, text: &str) -> bool {
    let y = row_y(harness, anchor);
    harness.query_all_by_label(text).any(|node| {
        node.accesskit_node().role() == Role::Label && (node.rect().center().y - y).abs() < 5.0
    })
}

/// Clicks the Account cell of the row whose character cell shows `anchor`, then waits for its
/// menu.
fn click_account(harness: &mut Harness<'_, App>, anchor: &str, text: &str) {
    account_cell_node(harness, anchor, text).hover();
    harness.run_steps(2);
    account_cell_node(harness, anchor, text).click();
    harness.run_steps(3);
}

/// The menu entry button labelled `label` of the open Account menu.
fn menu_entry<'a>(harness: &'a Harness<'_, App>, label: &'a str) -> egui_kittest::Node<'a> {
    harness
        .get_all_by_label(label)
        .find(|node| node.accesskit_node().role() == Role::Button)
        .unwrap_or_else(|| panic!("no Account menu entry {label:?}"))
}

/// Clicks the menu entry labelled `label` of the open Account menu.
fn click_menu_entry(harness: &mut Harness<'_, App>, label: &str) {
    menu_entry(harness, label).click();
    harness.run_steps(3);
}

/// Whether a button labelled `label` is drawn as an Account menu entry.
fn has_menu_entry(harness: &Harness<'_, App>, label: &str) -> bool {
    harness
        .get_all_by_label(label)
        .any(|node| node.accesskit_node().role() == Role::Button)
}

#[test]
fn a_fresh_store_shows_no_account_and_a_new_account_empties_the_field() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    assert!(account_on_row(&harness, "Alt", "None"));
    assert!(account_on_row(&harness, "Main", "None"));
    type_into(&mut harness, "New account", " Main acct ");
    press(&mut harness, "Add account", 0);
    let accounts = accounts_in(&mut harness);
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].name, "Main acct");
    assert!(accounts[0].characters.is_empty());
    assert_eq!(field_text(&harness, "New account").as_deref(), Some(""));
    assert!(account_on_row(&harness, "Alt", "None"));
    assert!(account_on_row(&harness, "Main", "None"));
    click_account(&mut harness, "Alt", "None");
    assert!(has_menu_entry(&harness, "None"));
    assert!(has_menu_entry(&harness, "Main acct"));
}

#[test]
fn picking_an_account_for_a_character_stores_it_and_a_new_app_shows_the_same() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    type_into(&mut harness, "New account", "Main acct");
    press(&mut harness, "Add account", 0);
    // Rows sort by name, so Alt's Account cell is the first one saying None.
    click_account(&mut harness, "Alt", "None");
    click_menu_entry(&mut harness, "Main acct");
    until(&mut harness, "Alt's account", |h| {
        account_on_row(h, "Alt", "Main acct")
    });
    assert!(account_on_row(&harness, "Main", "None"));
    let accounts = accounts_in(&mut harness);
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].name, "Main acct");
    assert_eq!(accounts[0].characters, vec![ALT]);

    // A new app on the same data folder shows the same.
    let mut again = open(&env, &eve);
    until(&mut again, "the accounts", |h| {
        account_on_row(h, "Alt", "Main acct")
    });
    assert!(account_on_row(&again, "Main", "None"));

    // Picking None for Alt empties the account.
    click_account(&mut harness, "Alt", "Main acct");
    click_menu_entry(&mut harness, "None");
    until(&mut harness, "the account to go", |h| {
        account_on_row(h, "Alt", "None")
    });
    assert!(accounts_in(&mut harness)[0].characters.is_empty());
}

#[test]
fn a_taken_or_blank_account_name_is_an_error_and_stores_nothing() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    type_into(&mut harness, "New account", " Main acct ");
    press(&mut harness, "Add account", 0);
    type_into(&mut harness, "New account", "Main acct");
    press(&mut harness, "Add account", 0);
    type_into(&mut harness, "New account", "  ");
    press(&mut harness, "Add account", 0);
    assert_eq!(
        notices(&mut harness),
        vec![
            "An account called \"Main acct\" already exists.".to_owned(),
            "Type a name for the account.".to_owned(),
        ]
    );
    let accounts = accounts_in(&mut harness);
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].name, "Main acct");
    assert!(accounts[0].characters.is_empty());
}

#[test]
fn an_account_with_three_other_characters_is_listed_but_disabled() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    let full = {
        let store = &mut harness.state_mut().shared_mut().store;
        let full = store.add_account("Full").expect("the account");
        for character in [901, 902, 903] {
            store
                .set_account(character, Some(full))
                .expect("a character in it");
        }
        full
    };
    frames(&mut harness);
    // Rows sort by name, so Main's Account cell is the second one saying None.
    click_account(&mut harness, "Main", "None");
    assert!(disabled(&harness, "Full"));
    menu_entry(&harness, "Full").hover();
    frames(&mut harness);
    assert!(shown(&harness, "This account already has 3 characters."));

    // A character already in the account is allowed to stay in it: one of the three moves out
    // first, or a fourth would be refused.
    {
        let store = &mut harness.state_mut().shared_mut().store;
        store.set_account(903, None).expect("903 out");
        store.set_account(ALT, Some(full)).expect("Alt in Full");
    }
    until(&mut harness, "Alt's account", |h| {
        account_on_row(h, "Alt", "Full")
    });
    // Alt's Account cell opens Full, and its Full entry is enabled.
    click_account(&mut harness, "Alt", "Full");
    assert!(!disabled(&harness, "Full"));
}

#[test]
fn plex_counts_are_grouped_and_dates_read_both_ways() {
    assert_eq!(plex_text(0), "0");
    assert_eq!(plex_text(999), "999");
    assert_eq!(plex_text(1_250), "1,250");
    assert_eq!(plex_text(1_234_567), "1,234,567");
    assert_eq!(parse_date("1970-01-10"), Some(9));
    assert_eq!(parse_date("1970-02-30"), None);
    assert_eq!(parse_date("10 Jan"), None);
    assert_eq!(date_text(11), "1970-01-12");
}

#[test]
fn an_account_block_lists_its_characters_and_the_date_starts_today() {
    let env = env();
    seed_account(&env, "Main acct", &[MAIN, ALT]);
    seed_account(&env, "Spare", &[]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account block", |h| {
        shown(h, "no PLEX count yet")
    });
    assert!(shown(&harness, "Main acct"));
    assert!(shown(&harness, "Alt, Main"));
    assert!(shown(&harness, "Rename Main acct"));
    assert!(shown(&harness, "PLEX in Main acct"));
    assert!(shown(&harness, "no characters"));
    assert_eq!(
        field_text(&harness, "Date (UTC)").as_deref(),
        Some("1970-01-12")
    );
}

#[test]
fn setting_plex_stores_the_count_and_clears_the_field() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account block", |h| {
        shown(h, "no PLEX count yet")
    });
    type_into(&mut harness, "PLEX in Main acct", "1,250");
    press(&mut harness, "Set PLEX", 0);
    until(&mut harness, "the count line", |h| {
        shown(h, "1,250 PLEX, set 0s ago")
    });
    assert_eq!(plex_counts_in(&mut harness, main), vec![(NOW, 1_250)]);
    assert_eq!(
        field_text(&harness, "PLEX in Main acct").as_deref(),
        Some("")
    );
    assert_eq!(
        field_text(&harness, "Date (UTC)").as_deref(),
        Some("1970-01-12")
    );
}

#[test]
fn a_seeded_count_shows_its_age_and_a_new_count_is_added() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    seed_plex(&env, main, 650, 740_800);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the seeded count", |h| {
        shown(h, "650 PLEX, set 3d ago")
    });
    type_into(&mut harness, "PLEX in Main acct", "1,250");
    press(&mut harness, "Set PLEX", 0);
    until(&mut harness, "the new count", |h| {
        shown(h, "1,250 PLEX, set 0s ago")
    });
    assert_eq!(
        plex_counts_in(&mut harness, main),
        vec![(740_800, 650), (NOW, 1_250)]
    );
}

#[test]
fn bad_plex_counts_and_dates_are_errors_and_a_past_day_is_kept() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account block", |h| {
        shown(h, "no PLEX count yet")
    });

    type_into(&mut harness, "PLEX in Main acct", "0");
    clear_field(&mut harness, "PLEX in Main acct");
    press(&mut harness, "Set PLEX", 0);
    assert_eq!(
        notices(&mut harness),
        vec!["Type the number of PLEX.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "PLEX in Main acct", "12x");
    press(&mut harness, "Set PLEX", 0);
    assert_eq!(
        notices(&mut harness),
        vec!["Type a whole number of PLEX.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "PLEX in Main acct", "900");
    type_into(&mut harness, "Date (UTC)", "1970-01-13");
    press(&mut harness, "Set PLEX", 0);
    assert_eq!(
        notices(&mut harness),
        vec!["The date cannot be in the future.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "Date (UTC)", "1970-02-30");
    press(&mut harness, "Set PLEX", 0);
    assert_eq!(
        notices(&mut harness),
        vec!["Type the date as year-month-day, like 2026-10-18.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "Date (UTC)", "10 Jan");
    press(&mut harness, "Set PLEX", 0);
    assert_eq!(
        notices(&mut harness),
        vec!["Type the date as year-month-day, like 2026-10-18.".to_owned()]
    );
    clear_notices(&mut harness);

    // A good count on a past day is kept at that day's 00:00 UTC.
    type_into(&mut harness, "PLEX in Main acct", "900");
    type_into(&mut harness, "Date (UTC)", "1970-01-10");
    press(&mut harness, "Set PLEX", 0);
    until(&mut harness, "the past count", |h| {
        shown(h, "900 PLEX, set 2d ago")
    });
    assert_eq!(plex_counts_in(&mut harness, main), vec![(777_600, 900)]);
    clear_notices(&mut harness);

    // The same date replaces its count instead of adding another.
    type_into(&mut harness, "PLEX in Main acct", "950");
    type_into(&mut harness, "Date (UTC)", "1970-01-10");
    press(&mut harness, "Set PLEX", 0);
    until(&mut harness, "the replaced count", |h| {
        shown(h, "950 PLEX, set 2d ago")
    });
    assert_eq!(plex_counts_in(&mut harness, main), vec![(777_600, 950)]);
    clear_notices(&mut harness);

    // 0 is a valid count, and an empty date means today.
    type_into(&mut harness, "PLEX in Main acct", "0");
    clear_field(&mut harness, "Date (UTC)");
    press(&mut harness, "Set PLEX", 0);
    until(&mut harness, "the zero count", |h| {
        shown(h, "0 PLEX, set 0s ago")
    });
    assert_eq!(
        plex_counts_in(&mut harness, main),
        vec![(777_600, 950), (NOW, 0)]
    );
}

#[test]
fn an_account_is_renamed_and_a_taken_or_blank_name_is_an_error() {
    let env = env();
    seed_account(&env, "Main acct", &[MAIN, ALT]);
    seed_account(&env, "Spare", &[]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account block", |h| {
        shown(h, "no PLEX count yet")
    });

    type_into(&mut harness, "Rename Main acct", " Pilots ");
    press(&mut harness, "Rename", 0);
    until(&mut harness, "the new name", |h| shown(h, "Rename Pilots"));
    assert!(accounts_in(&mut harness).iter().any(|a| a.name == "Pilots"));
    assert_eq!(
        field_text(&harness, "Rename Pilots").as_deref(),
        Some("Pilots")
    );

    type_into(&mut harness, "Rename Pilots", "Spare");
    press(&mut harness, "Rename", 0);
    assert_eq!(
        notices(&mut harness),
        vec!["An account called \"Spare\" already exists.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "Rename Pilots", "   ");
    press(&mut harness, "Rename", 0);
    assert_eq!(
        notices(&mut harness),
        vec!["Type a name for the account.".to_owned()]
    );
    assert!(accounts_in(&mut harness).iter().any(|a| a.name == "Pilots"));
}

#[test]
fn accounts_are_read_once_until_the_store_changes() {
    use std::sync::atomic::AtomicUsize;

    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    let reads = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&reads);
    set_account_read_hook(
        &harness.ctx,
        Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        }),
    );
    forget_state(&harness.ctx);
    until(&mut harness, "the first read", |_| {
        reads.load(Ordering::Relaxed) >= 1
    });
    let first = reads.load(Ordering::Relaxed);
    for _ in 0..20 {
        harness.step();
    }
    assert_eq!(
        reads.load(Ordering::Relaxed),
        first,
        "the accounts are not read while the store is unchanged"
    );
    harness
        .state_mut()
        .shared_mut()
        .store
        .add_account("Main acct")
        .expect("the account adds");
    frames(&mut harness);
    assert_eq!(
        reads.load(Ordering::Relaxed),
        first + 1,
        "a store change reads the accounts once more"
    );
}

#[test]
fn accounts_that_cannot_be_read_show_the_error_line_and_retry_reads_again() {
    use std::sync::atomic::AtomicUsize;

    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    let reads = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&reads);
    set_account_read_hook(
        &harness.ctx,
        Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        }),
    );
    let connection = Connection::open(env.data.join("user.sqlite")).expect("the database");
    connection
        .execute_batch("DROP TABLE account_characters; DROP TABLE accounts;")
        .expect("the accounts tables drop");
    drop(connection);
    forget_state(&harness.ctx);
    until(&mut harness, "the accounts error line", |h| {
        shown(h, "Accounts failed to load.")
    });
    assert!(shown(&harness, "Retry"));
    assert!(!shown(&harness, "New account"));
    let before = reads.load(Ordering::Relaxed);
    harness.get_by_label("Retry").click();
    frames(&mut harness);
    assert_eq!(
        reads.load(Ordering::Relaxed),
        before + 1,
        "Retry reads the accounts once more"
    );
    assert!(shown(&harness, "Accounts failed to load."));
}
