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

/// The account's name in the Accounts card's Account column.
fn account_name_node<'a>(harness: &'a Harness<'_, App>, name: &'a str) -> egui_kittest::Node<'a> {
    harness
        .query_all_by_label(name)
        .filter(|node| node.accesskit_node().role() == Role::Label)
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap_or_else(|| panic!("no account row named {name:?}"))
}

fn account_row_y(harness: &Harness<'_, App>, name: &str) -> f32 {
    account_name_node(harness, name).rect().center().y
}

/// Whether the account row named `account` shows `text` in one of its cells.
fn account_on_account_row(harness: &Harness<'_, App>, account: &str, text: &str) -> bool {
    let y = account_row_y(harness, account);
    harness.query_all_by_label(text).any(|node| {
        node.accesskit_node().role() == Role::Label && (node.rect().center().y - y).abs() < 5.0
    })
}

fn press_button(harness: &mut Harness<'_, App>, label: &str) {
    harness
        .get_all_by_label(label)
        .find(|node| node.accesskit_node().role() == Role::Button)
        .unwrap_or_else(|| panic!("no button {label:?}"))
        .click();
    harness.run_steps(3);
}

fn open_add_account(harness: &mut Harness<'_, App>) {
    press_button(harness, "+ Account");
}

fn add_account(harness: &mut Harness<'_, App>, name: &str) {
    open_add_account(harness);
    type_into(harness, "Name", name);
    press_button(harness, "Add");
}

fn open_set_plex(harness: &mut Harness<'_, App>, account: &str) {
    let y = account_row_y(harness, account);
    harness
        .get_all_by_label("Set PLEX")
        .filter(|node| node.accesskit_node().role() == Role::Button)
        .find(|node| (node.rect().center().y - y).abs() < 12.0)
        .unwrap_or_else(|| panic!("no Set PLEX button on the {account} row"))
        .click();
    harness.run_steps(3);
}

/// The name field of the account being renamed in the Accounts row at `y`.
fn rename_field<'a>(harness: &'a Harness<'_, App>, y: f32) -> egui_kittest::Node<'a> {
    harness
        .query_all(by().role(Role::TextInput))
        .find(|node| (node.rect().center().y - y).abs() < 12.0)
        .unwrap_or_else(|| panic!("no account name field on the row at {y}"))
}

fn type_rename(harness: &mut Harness<'_, App>, y: f32, text: &str) {
    rename_field(harness, y).hover();
    harness.run_steps(2);
    rename_field(harness, y).click();
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    rename_field(harness, y).type_text(text);
    harness.run_steps(3);
}

#[test]
fn a_fresh_store_shows_no_account_and_a_new_account_empties_the_field() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    assert!(shown(&harness, "No accounts yet."));
    assert!(account_on_row(&harness, "Alt", "None"));
    assert!(account_on_row(&harness, "Main", "None"));
    add_account(&mut harness, " Main acct ");
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
    let accounts = accounts_in(&mut harness);
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].name, "Main acct");
    assert!(accounts[0].characters.is_empty());
    assert!(
        field_text(&harness, "Name").is_none(),
        "the popover closes after a good add"
    );
    assert!(account_on_row(&harness, "Alt", "None"));
    assert!(account_on_row(&harness, "Main", "None"));
    // A new popover starts with an empty field.
    open_add_account(&mut harness);
    assert_eq!(field_text(&harness, "Name").as_deref(), Some(""));
    harness.key_press(Key::Escape);
    frames(&mut harness);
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
    add_account(&mut harness, "Main acct");
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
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
    add_account(&mut harness, " Main acct ");
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
    open_add_account(&mut harness);
    type_into(&mut harness, "Name", "Main acct");
    press_button(&mut harness, "Add");
    assert_eq!(
        notices(&mut harness),
        vec!["An account called \"Main acct\" already exists.".to_owned()]
    );
    assert_eq!(
        field_text(&harness, "Name").as_deref(),
        Some("Main acct"),
        "the refused text stays in the popover"
    );
    clear_field(&mut harness, "Name");
    type_into(&mut harness, "Name", "  ");
    press_button(&mut harness, "Add");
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
fn enter_adds_an_account_and_the_name_field_has_the_focus() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    open_add_account(&mut harness);
    let focused = harness
        .query_all_by_label("Name")
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .expect("the Name field")
        .accesskit_node()
        .is_focused();
    assert!(focused, "the Name field starts with the focus");
    type_into(&mut harness, "Name", "Main acct");
    harness.key_press(Key::Enter);
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
    assert_eq!(accounts_in(&mut harness).len(), 1);
    assert_eq!(accounts_in(&mut harness)[0].name, "Main acct");
    assert!(field_text(&harness, "Name").is_none());
}

#[test]
fn escape_puts_an_account_name_back() {
    let env = env();
    seed_account(&env, "Main acct", &[MAIN, ALT]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
    let y = account_row_y(&harness, "Main acct");
    account_name_node(&harness, "Main acct").hover();
    frames(&mut harness);
    account_name_node(&harness, "Main acct").click();
    frames(&mut harness);
    type_rename(&mut harness, y, "Other");
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert_eq!(accounts_in(&mut harness)[0].name, "Main acct");
    assert!(shown(&harness, "Main acct"));
    assert!(!shown(&harness, "Other"));
    assert!(
        harness
            .query_all(by().role(Role::TextInput))
            .all(|node| (node.rect().center().y - y).abs() >= 12.0),
        "the field closes"
    );
}

#[test]
fn a_refused_name_keeps_the_popover_and_its_text() {
    let env = env();
    seed_account(&env, "Main acct", &[]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
    open_add_account(&mut harness);
    type_into(&mut harness, "Name", "Main acct");
    press_button(&mut harness, "Add");
    assert_eq!(
        notices(&mut harness),
        vec!["An account called \"Main acct\" already exists.".to_owned()]
    );
    assert_eq!(
        field_text(&harness, "Name").as_deref(),
        Some("Main acct"),
        "the popover stays open with the refused name"
    );
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert!(field_text(&harness, "Name").is_none());
}

#[test]
fn an_account_with_three_other_characters_is_listed_but_disabled() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    add_account(&mut harness, "Main acct");
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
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
    use eve_means_of_profit::kit::fmt::Separators;
    assert_eq!(plex_text(0, Separators::CommaDot), "0");
    assert_eq!(plex_text(999, Separators::CommaDot), "999");
    assert_eq!(plex_text(1_250, Separators::CommaDot), "1,250");
    assert_eq!(plex_text(1_234_567, Separators::CommaDot), "1,234,567");
    assert_eq!(plex_text(1_250, Separators::DotComma), "1.250");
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
    until(&mut harness, "the account rows", |h| shown(h, "Alt, Main"));
    assert!(shown(&harness, "Main acct"));
    assert!(shown(&harness, "Spare"));
    assert!(shown(&harness, "Alt, Main"));
    assert!(shown(&harness, "None"));
    assert_eq!(count(&harness, "Not set"), 2);
    assert_eq!(count(&harness, "Set PLEX"), 2);
    open_set_plex(&mut harness, "Main acct");
    assert_eq!(field_text(&harness, "PLEX").as_deref(), Some(""));
    assert_eq!(field_text(&harness, "Date").as_deref(), Some("1970-01-12"));
    harness.key_press(Key::Escape);
    frames(&mut harness);
}

#[test]
fn setting_plex_stores_the_count_and_clears_the_field() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
    open_set_plex(&mut harness, "Main acct");
    type_into(&mut harness, "PLEX", "1,250");
    press_button(&mut harness, "Save");
    until(&mut harness, "the count", |h| shown(h, "1,250"));
    assert!(shown(&harness, "1970-01-12"));
    assert_eq!(plex_counts_in(&mut harness, main), vec![(NOW, 1_250)]);
    assert!(
        field_text(&harness, "PLEX").is_none(),
        "the popover closes after a good save"
    );
    open_set_plex(&mut harness, "Main acct");
    assert_eq!(field_text(&harness, "PLEX").as_deref(), Some(""));
    assert_eq!(field_text(&harness, "Date").as_deref(), Some("1970-01-12"));
    harness.key_press(Key::Escape);
    frames(&mut harness);
}

#[test]
fn a_seeded_count_shows_and_a_new_count_is_added() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    seed_plex(&env, main, 650, 740_800);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the seeded count", |h| shown(h, "650"));
    assert!(shown(&harness, "1970-01-09"));
    open_set_plex(&mut harness, "Main acct");
    type_into(&mut harness, "PLEX", "1,250");
    press_button(&mut harness, "Save");
    until(&mut harness, "the new count", |h| shown(h, "1,250"));
    assert!(shown(&harness, "1970-01-12"));
    assert_eq!(
        plex_counts_in(&mut harness, main),
        vec![(740_800, 650), (NOW, 1_250)]
    );
}

#[test]
fn a_counted_plex_shows_its_grouping_and_utc_date() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    // 2026-12-20 00:00 UTC.
    seed_plex(&env, main, 1_250, 1_797_724_800);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the counted PLEX", |h| shown(h, "1,250"));
    assert!(account_on_account_row(&harness, "Main acct", "1,250"));
    assert!(account_on_account_row(&harness, "Main acct", "2026-12-20"));
}

#[test]
fn two_plex_counts_show_the_newer() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    // 2026-12-19 and 2026-12-20 00:00 UTC.
    seed_plex(&env, main, 650, 1_797_638_400);
    seed_plex(&env, main, 1_250, 1_797_724_800);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the newer count", |h| shown(h, "1,250"));
    assert!(account_on_account_row(&harness, "Main acct", "1,250"));
    assert!(account_on_account_row(&harness, "Main acct", "2026-12-20"));
    assert!(!shown(&harness, "650"));
    assert!(!shown(&harness, "2026-12-19"));
}

#[test]
fn bad_plex_counts_and_dates_are_errors_and_a_past_day_is_kept() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
    open_set_plex(&mut harness, "Main acct");

    press_button(&mut harness, "Save");
    assert_eq!(
        notices(&mut harness),
        vec!["Type the number of PLEX.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "PLEX", "12x");
    press_button(&mut harness, "Save");
    assert_eq!(
        notices(&mut harness),
        vec!["Type a whole number of PLEX.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "PLEX", "900");
    type_into(&mut harness, "Date", "1970-01-13");
    press_button(&mut harness, "Save");
    assert_eq!(
        notices(&mut harness),
        vec!["The date cannot be in the future.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "Date", "1970-02-30");
    press_button(&mut harness, "Save");
    assert_eq!(
        notices(&mut harness),
        vec!["Type the date as year-month-day, like 2026-10-18.".to_owned()]
    );
    clear_notices(&mut harness);

    type_into(&mut harness, "Date", "10 Jan");
    press_button(&mut harness, "Save");
    assert_eq!(
        notices(&mut harness),
        vec!["Type the date as year-month-day, like 2026-10-18.".to_owned()]
    );
    clear_notices(&mut harness);

    // A good count on a past day is kept at that day's 00:00 UTC.
    type_into(&mut harness, "PLEX", "900");
    type_into(&mut harness, "Date", "1970-01-10");
    press_button(&mut harness, "Save");
    until(&mut harness, "the past count", |h| {
        account_on_account_row(h, "Main acct", "900")
            && account_on_account_row(h, "Main acct", "1970-01-10")
    });
    assert_eq!(plex_counts_in(&mut harness, main), vec![(777_600, 900)]);
    clear_notices(&mut harness);

    // The same date replaces its count instead of adding another.
    open_set_plex(&mut harness, "Main acct");
    type_into(&mut harness, "PLEX", "950");
    type_into(&mut harness, "Date", "1970-01-10");
    press_button(&mut harness, "Save");
    until(&mut harness, "the replaced count", |h| {
        account_on_account_row(h, "Main acct", "950")
            && account_on_account_row(h, "Main acct", "1970-01-10")
    });
    assert_eq!(plex_counts_in(&mut harness, main), vec![(777_600, 950)]);
    clear_notices(&mut harness);

    // 0 is a valid count, and an empty date means today.
    open_set_plex(&mut harness, "Main acct");
    type_into(&mut harness, "PLEX", "0");
    clear_field(&mut harness, "Date");
    press_button(&mut harness, "Save");
    until(&mut harness, "the zero count", |h| {
        account_on_account_row(h, "Main acct", "0")
            && account_on_account_row(h, "Main acct", "1970-01-12")
    });
    assert_eq!(
        plex_counts_in(&mut harness, main),
        vec![(777_600, 950), (NOW, 0)]
    );
}

#[test]
fn a_popover_closed_with_escape_saves_nothing() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN, ALT]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));

    open_add_account(&mut harness);
    type_into(&mut harness, "Name", "Other");
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert_eq!(accounts_in(&mut harness).len(), 1);
    assert!(!shown(&harness, "Other"));
    assert!(field_text(&harness, "Name").is_none());

    open_set_plex(&mut harness, "Main acct");
    type_into(&mut harness, "PLEX", "1250");
    type_into(&mut harness, "Date", "1970-01-10");
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert!(plex_counts_in(&mut harness, main).is_empty());
    assert!(field_text(&harness, "PLEX").is_none());
    assert!(account_on_account_row(&harness, "Main acct", "Not set"));
}

#[test]
fn an_account_is_renamed_and_a_taken_or_blank_name_is_an_error() {
    let env = env();
    seed_account(&env, "Main acct", &[MAIN, ALT]);
    seed_account(&env, "Spare", &[]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account rows", |h| shown(h, "Main acct"));

    let y = account_row_y(&harness, "Main acct");
    account_name_node(&harness, "Main acct").hover();
    frames(&mut harness);
    account_name_node(&harness, "Main acct").click();
    frames(&mut harness);
    type_rename(&mut harness, y, " Pilots ");
    harness.key_press(Key::Enter);
    until(&mut harness, "the new name", |h| shown(h, "Pilots"));
    assert!(accounts_in(&mut harness).iter().any(|a| a.name == "Pilots"));

    let y = account_row_y(&harness, "Pilots");
    account_name_node(&harness, "Pilots").hover();
    frames(&mut harness);
    account_name_node(&harness, "Pilots").click();
    frames(&mut harness);
    type_rename(&mut harness, y, "Spare");
    harness.key_press(Key::Enter);
    frames(&mut harness);
    assert_eq!(
        notices(&mut harness),
        vec!["An account called \"Spare\" already exists.".to_owned()]
    );
    assert_eq!(
        rename_field(&harness, y).value().as_deref(),
        Some("Spare"),
        "the refused name stays in the field"
    );
    clear_notices(&mut harness);

    type_rename(&mut harness, y, "   ");
    harness.key_press(Key::Enter);
    frames(&mut harness);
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
    // The record of the start's refresh is saved by the worker, which changes the store.
    crate::ui::wait_for_app(&mut harness);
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
    // The record of the start's refresh is saved by the worker, which changes the store.
    crate::ui::wait_for_app(&mut harness);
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
    assert!(!shown(&harness, "+ Account"));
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

fn click_account_name(harness: &mut Harness<'_, App>, name: &str) {
    account_name_node(harness, name).hover();
    frames(harness);
    account_name_node(harness, name).click();
    frames(harness);
}

fn open_account_rename(harness: &mut Harness<'_, App>, name: &str) -> f32 {
    let y = account_row_y(harness, name);
    click_account_name(harness, name);
    y
}

#[test]
fn clicking_another_account_name_saves_the_open_one_both_ways() {
    // Lower row open, then click the upper row's name.
    let lower_env = env();
    seed_account(&lower_env, "Main acct", &[MAIN, ALT]);
    seed_account(&lower_env, "Spare", &[]);
    let eve = FakeEve::new(&lower_env, partial);
    let mut harness = open(&lower_env, &eve);
    until(&mut harness, "the account rows", |h| shown(h, "Main acct"));
    clear_notices(&mut harness);
    let y_spare = open_account_rename(&mut harness, "Spare");
    type_rename(&mut harness, y_spare, "Pilots");
    let y_main = account_row_y(&harness, "Main acct");
    click_account_name(&mut harness, "Main acct");
    let accounts = accounts_in(&mut harness);
    assert!(accounts.iter().any(|account| account.name == "Pilots"));
    assert!(!accounts.iter().any(|account| account.name == "Spare"));
    assert_eq!(
        rename_field(&harness, y_main).value().as_deref(),
        Some("Main acct")
    );
    assert!(
        harness
            .query_all(by().role(Role::TextInput))
            .all(|node| (node.rect().center().y - y_spare).abs() >= 12.0),
        "only the upper field is open"
    );
    harness.key_press(Key::Escape);
    frames(&mut harness);

    // Upper row open, then click the lower row's name.
    let upper_env = env();
    seed_account(&upper_env, "Main acct", &[MAIN, ALT]);
    seed_account(&upper_env, "Spare", &[]);
    let eve = FakeEve::new(&upper_env, partial);
    let mut harness = open(&upper_env, &eve);
    until(&mut harness, "the account rows", |h| shown(h, "Main acct"));
    clear_notices(&mut harness);
    let y_main = open_account_rename(&mut harness, "Main acct");
    type_rename(&mut harness, y_main, "Holdings");
    let y_spare = account_row_y(&harness, "Spare");
    click_account_name(&mut harness, "Spare");
    let accounts = accounts_in(&mut harness);
    assert!(accounts.iter().any(|account| account.name == "Holdings"));
    assert!(!accounts.iter().any(|account| account.name == "Main acct"));
    assert_eq!(
        rename_field(&harness, y_spare).value().as_deref(),
        Some("Spare")
    );
}

#[test]
fn a_taken_account_name_reports_once_and_escape_restores_the_saved_name() {
    let env = env();
    seed_account(&env, "Main acct", &[MAIN, ALT]);
    seed_account(&env, "Spare", &[]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account rows", |h| shown(h, "Main acct"));
    clear_notices(&mut harness);
    let y = open_account_rename(&mut harness, "Main acct");
    type_rename(&mut harness, y, "Spare");
    harness.key_press(Key::Enter);
    for _ in 0..10 {
        harness.step();
    }
    assert_eq!(
        notices(&mut harness),
        vec!["An account called \"Spare\" already exists.".to_owned()],
        "one attempt gives one notice"
    );
    assert_eq!(
        rename_field(&harness, y).value().as_deref(),
        Some("Spare"),
        "the field stays open with the typed text"
    );
    let names: Vec<String> = accounts_in(&mut harness)
        .into_iter()
        .map(|account| account.name)
        .collect();
    assert_eq!(names, vec!["Main acct".to_owned(), "Spare".to_owned()]);
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert!(shown(&harness, "Main acct"));
    assert!(
        harness
            .query_all(by().role(Role::TextInput))
            .all(|node| (node.rect().center().y - y).abs() >= 12.0),
        "the field closes"
    );
    let names: Vec<String> = accounts_in(&mut harness)
        .into_iter()
        .map(|account| account.name)
        .collect();
    assert_eq!(names, vec!["Main acct".to_owned(), "Spare".to_owned()]);
}

#[test]
fn a_refused_account_click_on_another_name_keeps_the_first_field() {
    let env = env();
    seed_account(&env, "Main acct", &[MAIN, ALT]);
    seed_account(&env, "Spare", &[]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account rows", |h| shown(h, "Main acct"));
    clear_notices(&mut harness);
    let y_main = open_account_rename(&mut harness, "Main acct");
    type_rename(&mut harness, y_main, "Spare");
    let y_spare = account_row_y(&harness, "Spare");
    click_account_name(&mut harness, "Spare");
    assert_eq!(
        notices(&mut harness),
        vec!["An account called \"Spare\" already exists.".to_owned()]
    );
    assert_eq!(
        rename_field(&harness, y_main).value().as_deref(),
        Some("Spare")
    );
    assert!(
        harness
            .query_all(by().role(Role::TextInput))
            .all(|node| (node.rect().center().y - y_spare).abs() >= 12.0),
        "the clicked lower name does not open"
    );
    let names: Vec<String> = accounts_in(&mut harness)
        .into_iter()
        .map(|account| account.name)
        .collect();
    assert_eq!(names, vec!["Main acct".to_owned(), "Spare".to_owned()]);
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert!(shown(&harness, "Main acct"));
}

/// Clicks an empty part of the page, away from every popover.
fn click_elsewhere(harness: &mut Harness<'_, App>) {
    harness
        .get_all_by_label("jEve data")
        .next()
        .expect("the jEve card's title")
        .click();
    harness.run_steps(3);
}

#[test]
fn a_click_elsewhere_keeps_what_was_typed_and_closes_an_empty_popover() {
    let env = env();
    let main = seed_account(&env, "Main acct", &[MAIN]);
    seed_account(&env, "Other", &[]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));

    open_set_plex(&mut harness, "Main acct");
    click_elsewhere(&mut harness);
    assert_eq!(field_text(&harness, "PLEX"), None, "an empty one closes");

    open_set_plex(&mut harness, "Main acct");
    type_into(&mut harness, "PLEX", "1,250");
    click_elsewhere(&mut harness);
    open_set_plex(&mut harness, "Other");
    press_button(&mut harness, "+ Account");
    assert_eq!(field_text(&harness, "PLEX").as_deref(), Some("1,250"));
    assert_eq!(field_text(&harness, "Name"), None);
    // Enter saves it, on the account it was typed for.
    type_into(&mut harness, "PLEX", "1,250");
    harness.key_press(Key::Enter);
    harness.run_steps(3);
    assert_eq!(plex_counts_in(&mut harness, main), vec![(NOW, 1_250)]);
    assert_eq!(field_text(&harness, "PLEX"), None);

    open_add_account(&mut harness);
    type_into(&mut harness, "Name", "Third");
    click_elsewhere(&mut harness);
    assert_eq!(field_text(&harness, "Name").as_deref(), Some("Third"));
    harness.key_press(Key::Escape);
    harness.run_steps(3);
    assert_eq!(field_text(&harness, "Name"), None);
    assert_eq!(accounts_in(&mut harness).len(), 2, "Escape adds nothing");
}

#[test]
fn a_changed_date_survives_a_click_elsewhere() {
    let env = env();
    seed_account(&env, "Main acct", &[MAIN]);
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the account row", |h| shown(h, "Main acct"));
    open_set_plex(&mut harness, "Main acct");
    type_into(&mut harness, "Date", "1970-01-10");
    click_elsewhere(&mut harness);
    assert_eq!(field_text(&harness, "Date").as_deref(), Some("1970-01-10"));
    harness.key_press(Key::Escape);
    harness.run_steps(3);
    assert_eq!(field_text(&harness, "Date"), None);
}
