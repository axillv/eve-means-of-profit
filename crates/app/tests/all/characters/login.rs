use egui::accesskit::Toggled;

use super::*;

/// The 10 scopes a first login asks for, in order.
const DEFAULT_SCOPES: [&str; 11] = [
    "esi-assets.read_assets.v1",
    "esi-universe.read_structures.v1",
    "esi-markets.read_character_orders.v1",
    "esi-markets.structure_markets.v1",
    "esi-search.search_structures.v1",
    "esi-industry.read_character_jobs.v1",
    "esi-wallet.read_character_wallet.v1",
    "esi-contracts.read_character_contracts.v1",
    "esi-skills.read_skills.v1",
    "esi-characters.read_standings.v1",
    "esi-ui.open_window.v1",
];

/// The 10 default scopes left once Market orders is unticked, in order.
const WITHOUT_MARKET_ORDERS: [&str; 10] = [
    "esi-assets.read_assets.v1",
    "esi-universe.read_structures.v1",
    "esi-markets.structure_markets.v1",
    "esi-search.search_structures.v1",
    "esi-industry.read_character_jobs.v1",
    "esi-wallet.read_character_wallet.v1",
    "esi-contracts.read_character_contracts.v1",
    "esi-skills.read_skills.v1",
    "esi-characters.read_standings.v1",
    "esi-ui.open_window.v1",
];

const SAVED_NOTICE: &str = "Permissions saved. They count from the next login.";
const LOAD_ERROR: &str = "Permissions failed to load.";

fn click_permissions(harness: &mut Harness<'_, App>) {
    harness
        .get_all_by_label("Permissions")
        .find(|node| node.accesskit_node().role() == Role::Button)
        .expect("the Permissions button")
        .click();
    frames(harness);
    assert!(shown(harness, "Reset"), "the Permissions window opens");
}

fn ticked(harness: &Harness<'_, App>, label: &str) -> Option<Toggled> {
    harness
        .get_all_by_label(label)
        .find(|node| node.accesskit_node().role() == Role::CheckBox)
        .unwrap_or_else(|| panic!("a tick named {label:?}"))
        .accesskit_node()
        .toggled()
}

fn click_tick(harness: &mut Harness<'_, App>, label: &str) {
    harness
        .get_all_by_label(label)
        .find(|node| node.accesskit_node().role() == Role::CheckBox)
        .unwrap_or_else(|| panic!("a tick named {label:?}"))
        .click();
    frames(harness);
}

fn saved_setting(harness: &mut Harness<'_, App>) -> Option<String> {
    harness
        .state_mut()
        .shared_mut()
        .store
        .setting("login.permissions")
        .expect("the saved permissions read")
}

/// Deletes the settings table from the app's database, so every setting read or write fails.
fn break_settings(env: &Env) {
    let connection = Connection::open(env.data.join("user.sqlite")).expect("the database");
    connection
        .execute_batch("DROP TABLE app_settings")
        .expect("the settings table drops");
}

#[test]
fn the_login_button_opens_the_browser_and_adds_the_character_that_logs_in() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    harness.get_by_label(LOGIN).click();
    until(&mut harness, "the waiting text", |h| {
        shown(h, "Waiting for the EVE login in the browser.")
    });
    until(&mut harness, "the browser to open", |_| {
        !eve.log(|log| log.opened.clone()).is_empty()
    });
    assert_eq!(
        eve.log(|log| log.opened.clone()),
        vec!["https://login.example/start".to_owned()]
    );
    assert!(disabled(&harness, LOGIN));
    harness.get_by_label(LOGIN).hover();
    frames(&mut harness);
    assert!(shown(&harness, "Busy: waiting for the EVE login"));
    eve.release.store(true, Ordering::Relaxed);
    until(&mut harness, "Gamma's row", |h| shown(h, "Gamma"));
    until(&mut harness, "Gamma's refresh", |h| !disabled(h, "Update"));
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![GAMMA]);
    assert_eq!(
        eve.log(|log| log.could_ask.last().copied()),
        Some(false),
        "the refresh after a login is the app's own"
    );
    assert!(!shown(
        &harness,
        "Waiting for the EVE login in the browser."
    ));
}

#[test]
fn a_new_login_clears_a_failed_skills_try_and_reads_skills_again() {
    let env = env();
    let mut eve = FakeEve::new(&env, all_not_yet);
    eve.skills_fail.store(true, Ordering::Relaxed);
    eve.finish_character = Some(character(MAIN, "Main", Login::Ok));
    let mut harness = open(&env, &eve);
    // The start-up refresh failed skills for Main and Alt and recorded its try.
    eve.skills_fail.store(false, Ordering::Relaxed);

    harness.get_by_label(LOGIN).click();
    until(&mut harness, "the waiting text", |h| {
        shown(h, "Waiting for the EVE login in the browser.")
    });
    eve.release.store(true, Ordering::Relaxed);
    until(&mut harness, "the skills read after logging in", |_| {
        !eve.log(|log| log.skills_reads.is_empty())
    });
    assert_eq!(eve.log(|log| log.skills_reads.clone()), vec![MAIN]);
}

#[test]
fn a_first_login_asks_for_exactly_the_default_scopes_in_order() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    harness.get_by_label(LOGIN).click();
    until(&mut harness, "the waiting text", |h| {
        shown(h, "Waiting for the EVE login in the browser.")
    });
    let expected = vec![DEFAULT_SCOPES.map(str::to_owned).to_vec()];
    assert_eq!(eve.log(|log| log.scopes.clone()), expected);
    harness.get_by_label("Cancel").click();
    until(&mut harness, "the end of the wait", |h| {
        !shown(h, "Waiting for the EVE login in the browser.")
    });
}

#[test]
fn cancel_while_waiting_is_a_notice_and_not_an_error() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    harness.get_by_label(LOGIN).click();
    until(&mut harness, "the waiting text", |h| shown(h, "Cancel"));
    harness.get_by_label("Cancel").click();
    until_notice(&mut harness);
    let held = &harness.state_mut().shared_mut().notices;
    assert_eq!(held.len(), 1);
    assert_eq!(
        held.first().map(|n| n.text.as_str()),
        Some("Login cancelled.")
    );
    assert_eq!(held.first().map(|n| n.level), Some(Level::Notice));
    assert!(eve.log(|log| log.refreshed.is_empty()));
}

#[test]
fn a_login_that_cannot_start_is_an_error() {
    let env = env();
    let mut eve = FakeEve::new(&env, partial);
    eve.begin = Err("This build has no EVE login yet.".to_owned());
    let mut harness = open(&env, &eve);
    harness.get_by_label(LOGIN).click();
    until_notice(&mut harness);
    let held = &harness.state_mut().shared_mut().notices;
    assert_eq!(
        held.first().map(|n| n.text.as_str()),
        Some("Could not log in: This build has no EVE login yet.")
    );
    assert_eq!(held.first().map(|n| n.level), Some(Level::Error));
}

#[test]
fn a_wrong_pc_clock_at_login_says_what_to_set_right() {
    let env = env();
    let mut eve = FakeEve::new(&env, partial);
    eve.clock_ahead = Some(3_600);
    let mut harness = open(&env, &eve);
    harness.get_by_label(LOGIN).click();
    eve.release.store(true, Ordering::Relaxed);
    until_notice(&mut harness);
    let held = &harness.state_mut().shared_mut().notices;
    assert_eq!(
        held.first().map(|n| n.text.as_str()),
        Some("Your PC clock is 1 hour ahead. Set it right, then log in again.")
    );
    assert_eq!(held.first().map(|n| n.level), Some(Level::Error));
    // The picture needs the page at rest: the jEve file looked for and no changed cell marked.
    until(&mut harness, "the jEve card", |h| {
        shown(h, "No jEve data file.")
    });
    eve_means_of_profit::table::resort_all(&harness.ctx);
    frames(&mut harness);
    crate::ui::snapshot(&mut harness, "characters-wrong-clock");
}

#[test]
fn without_a_client_id_the_login_is_disabled_and_permissions_stays_on() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    assert!(shown(&harness, "+ Account"));
    set_client_id_present(&harness.ctx, false);
    frames(&mut harness);
    frames(&mut harness);
    assert!(shown(&harness, "This build has no EVE login yet."));
    assert!(!shown(&harness, "+ Account"));
    assert!(!shown(&harness, "Add"));
    assert!(disabled(&harness, LOGIN));
    assert!(!disabled(&harness, "Permissions"));
    assert!(!disabled(&harness, "Update"));
    harness.get_by_label(LOGIN).hover();
    frames(&mut harness);
    assert!(shown(&harness, "This build has no EVE login yet."));
}

#[test]
fn unticking_a_permission_changes_the_next_login_and_sticks_in_a_new_app() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    click_permissions(&mut harness);
    assert_eq!(ticked(&harness, "Market orders"), Some(Toggled::True));
    click_tick(&mut harness, "Market orders");
    assert_eq!(ticked(&harness, "Market orders"), Some(Toggled::False));
    harness.get_by_label("Save").click();
    until(&mut harness, "the saved notice", |h| shown(h, SAVED_NOTICE));
    let saved = harness.state_mut().shared_mut().notices.clone();
    let last = saved.last().expect("the saved notice");
    assert_eq!(last.text, SAVED_NOTICE);
    assert_eq!(last.level, Level::Notice);
    until(&mut harness, "the window to close", |h| !shown(h, "Reset"));

    harness.get_by_label(LOGIN).click();
    until(&mut harness, "the waiting text", |h| {
        shown(h, "Waiting for the EVE login in the browser.")
    });
    let expected = vec![WITHOUT_MARKET_ORDERS.map(str::to_owned).to_vec()];
    assert_eq!(eve.log(|log| log.scopes.clone()), expected);
    harness.get_by_label("Cancel").click();
    until(&mut harness, "the end of the wait", |h| {
        !shown(h, "Waiting for the EVE login in the browser.")
    });
    drop(harness);

    let mut again = open(&env, &eve);
    click_permissions(&mut again);
    assert_eq!(ticked(&again, "Market orders"), Some(Toggled::False));
    assert_eq!(ticked(&again, "Assets"), Some(Toggled::True));
    assert_eq!(
        saved_setting(&mut again),
        Some(WITHOUT_MARKET_ORDERS.join("\n"))
    );
}

#[test]
fn reset_then_cancel_or_close_keeps_the_saved_ticks_and_reset_then_save_restores_defaults() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    click_permissions(&mut harness);
    click_tick(&mut harness, "Market orders");
    harness.get_by_label("Save").click();
    until(&mut harness, "the saved notice", |h| shown(h, SAVED_NOTICE));
    until(&mut harness, "the window to close", |h| !shown(h, "Reset"));
    let saved = WITHOUT_MARKET_ORDERS.join("\n");
    assert_eq!(saved_setting(&mut harness), Some(saved.clone()));

    // Reset then Cancel keeps the saved ticks.
    click_permissions(&mut harness);
    harness.get_by_label("Reset").click();
    frames(&mut harness);
    assert_eq!(ticked(&harness, "Market orders"), Some(Toggled::True));
    harness.get_by_label("Cancel").click();
    until(&mut harness, "the window to close", |h| !shown(h, "Reset"));
    assert_eq!(saved_setting(&mut harness), Some(saved.clone()));

    click_permissions(&mut harness);
    assert_eq!(ticked(&harness, "Market orders"), Some(Toggled::False));

    // Reset then Escape saves nothing.
    harness.get_by_label("Reset").click();
    frames(&mut harness);
    harness.key_press(Key::Escape);
    frames(&mut harness);
    until(&mut harness, "the window to close", |h| !shown(h, "Reset"));
    assert_eq!(saved_setting(&mut harness), Some(saved.clone()));

    click_permissions(&mut harness);
    assert_eq!(ticked(&harness, "Market orders"), Some(Toggled::False));

    // Reset then the X saves nothing.
    harness.get_by_label("Reset").click();
    frames(&mut harness);
    harness.get_by_label("Close").click();
    until(&mut harness, "the window to close", |h| !shown(h, "Reset"));
    assert_eq!(saved_setting(&mut harness), Some(saved));

    click_permissions(&mut harness);
    assert_eq!(ticked(&harness, "Market orders"), Some(Toggled::False));

    // Reset then Save brings the 10 defaults back.
    harness.get_by_label("Reset").click();
    frames(&mut harness);
    assert_eq!(ticked(&harness, "Market orders"), Some(Toggled::True));
    harness.get_by_label("Save").click();
    until(&mut harness, "the window to close", |h| !shown(h, "Reset"));
    assert_eq!(saved_setting(&mut harness), Some(DEFAULT_SCOPES.join("\n")));
    harness.get_by_label(LOGIN).click();
    until(&mut harness, "the waiting text", |h| {
        shown(h, "Waiting for the EVE login in the browser.")
    });
    let expected = vec![DEFAULT_SCOPES.map(str::to_owned).to_vec()];
    assert_eq!(eve.log(|log| log.scopes.clone()), expected);
    harness.get_by_label("Cancel").click();
    until(&mut harness, "the end of the wait", |h| {
        !shown(h, "Waiting for the EVE login in the browser.")
    });
}

#[test]
fn nothing_ticked_turns_save_off() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    click_permissions(&mut harness);
    for label in [
        "Assets",
        "Structure names",
        "Market orders",
        "Structure markets",
        "Structure search",
        "Jobs",
        "Wallet",
        "Contracts",
        "Skills",
        "Standings",
        "Item windows",
    ] {
        click_tick(&mut harness, label);
    }
    assert!(disabled(&harness, "Save"));
    let tip = hover(&mut harness, "Save");
    assert!(
        tip.iter().any(|line| line == "Tick at least one."),
        "{tip:?}"
    );
    harness.get_by_label("Reset").click();
    frames(&mut harness);
    assert!(!disabled(&harness, "Save"));
}

#[test]
fn a_store_that_cannot_be_read_shows_a_notice_and_starts_nothing() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    clear_notices(&mut harness);
    break_settings(&env);
    harness.get_by_label(LOGIN).click();
    frames(&mut harness);
    let held = &harness.state_mut().shared_mut().notices;
    let found = held.iter().find(|notice| notice.text == LOAD_ERROR);
    assert!(found.is_some(), "{held:?}");
    assert_eq!(found.map(|notice| notice.level), Some(Level::Error));
    assert!(eve.log(|log| log.opened.is_empty()));
    assert_eq!(eve.log(|log| log.begun), 0);
    assert!(eve.log(|log| log.scopes.is_empty()));
    assert!(!shown(
        &harness,
        "Waiting for the EVE login in the browser."
    ));
    assert!(!disabled(&harness, LOGIN));
}

#[test]
fn a_save_the_store_refuses_keeps_the_window_open_with_an_error() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    click_permissions(&mut harness);
    click_tick(&mut harness, "Market orders");
    break_settings(&env);
    harness.get_by_label("Save").click();
    frames(&mut harness);
    assert!(shown(&harness, "Reset"), "the window stays open");
    let held = &harness.state_mut().shared_mut().notices;
    let found = held
        .iter()
        .find(|notice| notice.text == "Permissions failed to save.");
    assert!(found.is_some(), "{held:?}");
    assert_eq!(found.map(|notice| notice.level), Some(Level::Error));
}

#[test]
fn remove_asks_first_and_forgets_only_that_character() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    click_row_button(&mut harness, "Alt", "Remove");
    let ask = "Remove Alt? Its saved data is deleted. Net worth history is kept.";
    assert!(shown(&harness, ask));
    harness.get_by_label("Keep").click();
    frames(&mut harness);
    assert!(!shown(&harness, ask));
    assert!(eve.log(|log| log.removed.is_empty()));
    assert!(shown(&harness, "Alt"));

    click_row_button(&mut harness, "Alt", "Remove");
    assert!(shown(&harness, ask));
    harness
        .get_all_by_label("Remove")
        .find(|node| node.accesskit_node().role() == Role::Button)
        .expect("the confirm Remove button")
        .click();
    until(&mut harness, "Alt's row to go", |h| !shown(h, "Alt"));
    assert_eq!(eve.log(|log| log.removed.clone()), vec![ALT]);
    let session = &harness.state_mut().shared_mut().session;
    assert!(session.character_data(MAIN).is_some());
    assert_eq!(session.characters().len(), 1);
}

#[test]
fn the_keychain_warning_is_a_notice_once_and_stays_above_the_table() {
    let env = env();
    let mut eve = FakeEve::new(&env, partial);
    eve.warning = Some(KEYCHAIN.to_owned());
    let mut harness = open(&env, &eve);
    until_notice(&mut harness);
    assert_eq!(notices(&mut harness), vec![KEYCHAIN.to_owned()]);
    // The notice can arrive one frame before the table draws its warning line.
    until(&mut harness, "the warning above the table", |h| {
        let Some(main) = h.get_all_by_label("Main").next() else {
            return false;
        };
        let main_y = main.rect().center().y;
        h.query_all_by_label(KEYCHAIN)
            .any(|node| node.rect().center().y < main_y)
    });
    let main_y = row_y(&harness, "Main");
    assert!(
        harness
            .query_all_by_label(KEYCHAIN)
            .any(|node| node.rect().center().y < main_y)
    );
    harness.state_mut().shared_mut().notices.clear();
    rail(&mut harness, "Build");
    rail(&mut harness, "Characters");
    for _ in 0..5 {
        frames(&mut harness);
    }
    assert!(notices(&mut harness).is_empty());
    assert!(shown(&harness, KEYCHAIN));
}

fn unsaved(name: &str, keychain: bool, reason: &str) -> UnsavedLogin {
    UnsavedLogin {
        name: name.to_owned(),
        reason: reason.to_owned(),
        keychain,
    }
}

#[test]
fn an_unsaved_login_is_told_once_on_whatever_page_is_open() {
    // A page may have notices of its own in this empty setup.
    fn told(harness: &mut Harness<'_, App>) -> Vec<String> {
        let mut all = notices(harness);
        all.retain(|notice| notice.contains("could not be saved"));
        all
    }
    for page in [Page::Characters, Page::Markets, Page::Orders] {
        let env = env();
        let eve = FakeEve::new(&env, partial);
        let mut harness = open(&env, &eve);
        clear_notices(&mut harness);
        harness.state_mut().show_page(page);
        frames(&mut harness);
        assert!(told(&mut harness).is_empty(), "{page:?}");

        eve.unsaved
            .lock()
            .expect("the unsaved logins")
            .push(unsaved("Gamma", true, "the system keychain failed: locked"));
        frames(&mut harness);
        assert_eq!(
            told(&mut harness),
            vec!["Gamma is logged in, but the login could not be saved. Unlock your keychain, or you may have to log in again after a restart.".to_owned()],
            "{page:?}"
        );
    }
}

#[test]
fn a_login_the_disk_refused_gives_the_real_reason() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    clear_notices(&mut harness);
    eve.unsaved
        .lock()
        .expect("the unsaved logins")
        .push(unsaved("Gamma", false, "the disk is full"));
    frames(&mut harness);
    assert_eq!(
        notices(&mut harness),
        vec!["Gamma is logged in, but the login could not be saved: the disk is full. You may have to log in again after a restart.".to_owned()]
    );
}

#[test]
fn no_characters_says_how_to_add_one() {
    let env = env();
    let mut eve = FakeEve::new(&env, partial);
    eve.characters.clear();
    let harness = open(&env, &eve);
    assert!(shown(&harness, "No characters yet."));
    assert!(!shown(&harness, "Add character"));
}
