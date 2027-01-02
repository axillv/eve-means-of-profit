use std::collections::BTreeMap;

use super::*;

fn wallet_fails(data: &mut CharacterData) -> Results {
    let mut results = partial(data);
    if let Some(last) = results.last_mut() {
        *last = (Kind::Wallet, Err(EsiError::Network("timed out".to_owned())));
    }
    results
}

/// EVE limits the assets only; the orders are fetched and the rest is not yet due.
fn limited(data: &mut CharacterData) -> Results {
    data.orders = Some(held(Vec::new(), NOW, None));
    vec![
        (
            Kind::Assets,
            Err(EsiError::ErrorLimited { reset_seconds: 42 }),
        ),
        (Kind::Orders, Ok(Refreshed::Fetched)),
        (Kind::Jobs, Ok(Refreshed::NotYet { until: NOW + 90 })),
        (Kind::Wallet, Ok(Refreshed::NotYet { until: NOW + 90 })),
    ]
}

fn login_of(harness: &mut Harness<'_, App>, id: u64) -> Option<Login> {
    harness
        .state_mut()
        .shared_mut()
        .session
        .characters()
        .iter()
        .find(|character| character.id == id)
        .map(|character| character.login)
}

/// Like [`open`], but saves no character file: the session holds only what the fake's login
/// lists.
fn open_without_saved(env: &Env, eve: &FakeEve) -> Harness<'static, App> {
    let mut harness = open_app(env, eve, true);
    drop(settle_start(&mut harness));
    clear_log(&mut harness, eve);
    harness
}

/// Runs frames until `wanted` price answers have arrived, and returns their marks.
fn settled_price_requests(harness: &mut Harness<'_, App>, wanted: usize) -> Vec<bool> {
    let mut all = Vec::new();
    for _ in 0..WAIT_STEPS {
        harness.step();
        all.extend(price_requests(harness));
        if all.len() >= wanted {
            return all;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("only {} price answers arrived, wanted {wanted}", all.len());
}

#[test]
fn the_session_load_refreshes_every_character_and_the_prices_once() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open_raw(&env, &eve);
    assert_eq!(settle_start(&mut harness), vec![false]);
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![ALT, MAIN]);
    for _ in 0..20 {
        frames(&mut harness);
    }
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![ALT, MAIN]);
    assert!(price_requests(&mut harness).is_empty());
}

#[test]
fn only_a_pressed_refresh_lets_the_keychain_ask_again() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open_raw(&env, &eve);
    drop(settle_start(&mut harness));
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![ALT, MAIN]);
    assert_eq!(
        eve.log(|log| log.could_ask.clone()),
        vec![false, false],
        "the refresh at the start"
    );

    press(&mut harness, "Refresh all", 0);
    press_update(&mut harness);
    assert_eq!(
        eve.log(|log| log.could_ask.clone()),
        vec![false, false, true, true, true, true],
        "the status line's button and the page's"
    );
    press_row(&mut harness, "Main", "Update");
    assert_eq!(eve.log(|log| log.could_ask.last().copied()), Some(true));
    assert_eq!(eve.log(|log| log.asked_again), 3);
    // The page hears of the end a moment before the job itself is over.
    until(&mut harness, "quiet again after the job", |_| {
        !eve.log(|log| log.may_ask)
    });
}

#[test]
fn the_status_line_and_the_page_each_refresh_all() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    assert!(
        shown(&harness, "Refresh all"),
        "the status line has its button"
    );
    assert_eq!(count(&harness, "Update"), 1, "the page header has its own");

    // The status line's button refreshes the characters and the prices, explicitly.
    press(&mut harness, "Refresh all", 0);
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![ALT, MAIN]);
    assert_eq!(settled_price_requests(&mut harness, 1), vec![true]);

    // The page's own button stays character-only.
    press_update(&mut harness);
    assert_eq!(
        eve.log(|log| log.refreshed.clone()),
        vec![ALT, MAIN, ALT, MAIN]
    );
    assert!(price_requests(&mut harness).is_empty());
}

#[test]
fn refresh_all_without_characters_still_asks_for_prices() {
    let env = env();
    let mut eve = FakeEve::new(&env, partial);
    eve.characters.clear();
    // No character file is saved either, so nothing outside the fake's login can add one.
    let mut harness = open_without_saved(&env, &eve);
    // The login itself is empty, not just the fake's whitelist.
    assert!(
        harness
            .state_mut()
            .shared_mut()
            .session
            .characters()
            .is_empty()
    );
    assert!(eve.log(|log| log.refreshed.is_empty()));
    drop(price_requests(&mut harness));

    press(&mut harness, "Refresh all", 0);
    assert!(eve.log(|log| log.refreshed.is_empty()));
    assert_eq!(settled_price_requests(&mut harness, 1), vec![true]);
}

#[test]
fn a_press_while_a_character_refresh_runs_starts_no_second_job() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    eve.hold.store(true, Ordering::Relaxed);

    harness.get_by_label("Refresh all").click();
    until(&mut harness, "the first character", |_| {
        eve.log(|log| log.refreshed.len()) == 1
    });

    harness.get_by_label("Refresh all").click();
    for _ in 0..10 {
        harness.step();
    }
    assert_eq!(eve.log(|log| log.refreshed.len()), 1);

    eve.hold.store(false, Ordering::Relaxed);
    until(&mut harness, "the refresh", |h| !disabled(h, "Update"));
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![ALT, MAIN]);
}

#[test]
fn refresh_fetches_one_character_names_its_structures_and_saves() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    let (main_before, alt_before) = {
        let session = &harness.state_mut().shared_mut().session;
        (session.revision(MAIN), session.revision(ALT))
    };
    press_row(&mut harness, "Main", "Update");
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![MAIN]);
    assert_eq!(
        eve.log(|log| log.named.clone()),
        vec![(vec![HOME_FORT], vec![MAIN, ALT])]
    );
    let saved_main = saved::load_character(&esi_dir(&env), MAIN)
        .expect("the file reads")
        .expect("Main's file");
    assert!(saved_main.jobs.is_some());
    let session = &harness.state_mut().shared_mut().session;
    assert_eq!(session.revision(MAIN), main_before + 1);
    assert_eq!(session.revision(ALT), alt_before);
    let named = session
        .structures()
        .get(&HOME_FORT)
        .and_then(|entry| entry.name.clone());
    assert_eq!(named.as_deref(), Some("Home Fort"));
    assert!(notices(&mut harness).is_empty());
}

#[test]
fn a_background_skills_read_tells_the_pages_the_store_changed() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    let old = NOW - 86_400;
    {
        let store = &mut harness.state_mut().shared_mut().store;
        store
            .save_character_skills(MAIN, "Main", &BTreeMap::from([(16_622, 4)]), old)
            .unwrap();
        store
            .save_character_standings(MAIN, "Main", &[], old)
            .unwrap();
        store
            .note_character_skills_attempt(MAIN, "Main", old)
            .unwrap();
    }
    harness.run_steps(2);
    let before = harness.state_mut().shared_mut().store.revision();
    press_row(&mut harness, "Main", "Update");
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![MAIN]);
    let after = harness.state_mut().shared_mut().store.revision();
    assert_eq!(
        after,
        before + 1,
        "the pages must see the store change after a background skills read"
    );
}

#[test]
fn a_pressed_refresh_retries_a_skills_read_after_a_failure() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    eve.skills_fail.store(true, Ordering::Relaxed);
    let mut harness = open(&env, &eve);
    eve.skills_fail.store(false, Ordering::Relaxed);
    press_update(&mut harness);
    assert_eq!(eve.log(|log| log.skills_reads.clone()), vec![ALT, MAIN]);
}

#[test]
fn a_press_during_the_automatic_refresh_retries_a_failed_skills_read() {
    let env = env();
    let mut eve = FakeEve::new(&env, all_not_yet);
    eve.characters = vec![
        character(MAIN, "Main", Login::Ok),
        character(ALT, "Alt", Login::Ok),
    ];
    {
        // Both characters' skills reads failed earlier today.
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        for (id, name) in [(ALT, "Alt"), (MAIN, "Main")] {
            store
                .note_character_skills_attempt(id, name, NOW)
                .expect("the attempt is kept");
        }
    }
    eve.hold.store(true, Ordering::Relaxed);
    let mut harness = open_raw(&env, &eve);
    until(&mut harness, "the automatic refresh", |_| {
        eve.log(|log| log.refreshed.len()) == 1
    });

    let ctx = harness.ctx.clone();
    eve_means_of_profit::characters::refresh_all(harness.state_mut().shared_mut(), &ctx, true);
    eve.hold.store(false, Ordering::Relaxed);
    until(&mut harness, "the skills to be asked again", |_| {
        eve.log(|log| log.skills_reads.len()) == 2
    });
    assert_eq!(eve.log(|log| log.skills_reads.clone()), vec![ALT, MAIN]);
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![ALT, MAIN]);
}

/// Presses Update while the automatic refresh loads its first character, and runs until the
/// worker has done all that follows. Main and Alt are both logged in. With `failed_before`, both
/// skills reads failed earlier today.
fn press_during_the_automatic_refresh(
    env: &Env,
    script: Script,
    failed_before: bool,
    skills_fail: bool,
) -> (Harness<'static, App>, FakeEve) {
    let mut eve = FakeEve::new(env, script);
    eve.characters = vec![
        character(MAIN, "Main", Login::Ok),
        character(ALT, "Alt", Login::Ok),
    ];
    eve.skills_fail.store(skills_fail, Ordering::Relaxed);
    if failed_before {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        for (id, name) in [(ALT, "Alt"), (MAIN, "Main")] {
            store
                .note_character_skills_attempt(id, name, NOW)
                .expect("the attempt is kept");
        }
    }
    eve.hold.store(true, Ordering::Relaxed);
    let mut harness = open_raw(env, &eve);
    until(&mut harness, "the automatic refresh", |_| {
        eve.log(|log| log.refreshed.len()) == 1
    });
    let ctx = harness.ctx.clone();
    eve_means_of_profit::characters::refresh_all(harness.state_mut().shared_mut(), &ctx, true);
    let (sent, done) = std::sync::mpsc::channel();
    let worker = &harness.state_mut().shared_mut().worker;
    assert!(worker.run(Box::new(move || sent.send(()).expect("the test waits"))));
    eve.hold.store(false, Ordering::Relaxed);
    until(&mut harness, "the worker", |_| done.try_recv().is_ok());
    frames(&mut harness);
    (harness, eve)
}

#[test]
fn a_press_asks_no_second_time_for_skills_this_refresh_has_tried() {
    let env = env();
    let (_harness, eve) = press_during_the_automatic_refresh(&env, all_not_yet, false, true);
    assert_eq!(eve.log(|log| log.skills_reads.clone()), vec![ALT, MAIN]);
}

#[test]
fn a_press_is_not_lost_when_eve_asks_one_read_to_wait() {
    fn assets_wait(_data: &mut CharacterData) -> Results {
        vec![(
            Kind::Assets,
            Err(EsiError::RateLimited {
                retry_after_seconds: 13,
            }),
        )]
    }
    let env = env();
    let (mut harness, eve) = press_during_the_automatic_refresh(&env, assets_wait, true, false);
    assert_eq!(eve.log(|log| log.skills_reads.clone()), vec![ALT, MAIN]);
    let waits = notices(&mut harness)
        .into_iter()
        .filter(|text| text.contains("EVE asks to wait"))
        .count();
    assert_eq!(waits, 1);
}

#[test]
fn a_press_asks_for_no_skills_of_a_login_found_expired() {
    fn expired(_data: &mut CharacterData) -> Results {
        vec![(Kind::Assets, Err(EsiError::LoginExpired))]
    }
    let env = env();
    let (_harness, eve) = press_during_the_automatic_refresh(&env, expired, true, false);
    assert!(eve.log(|log| log.skills_reads.is_empty()));
}

#[test]
fn refresh_all_with_nothing_due_replaces_nothing_and_says_when() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    clear_notices(&mut harness);
    press_update(&mut harness);
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![ALT, MAIN]);
    assert!(price_requests(&mut harness).is_empty());
    let session = &harness.state_mut().shared_mut().session;
    assert_eq!(session.revision(MAIN), 0);
    assert_eq!(session.revision(ALT), 0);
    assert_eq!(
        notices(&mut harness),
        vec!["Nothing to refresh yet: EVE allows it again in 1m.".to_owned()]
    );
}

#[test]
fn a_failed_kind_is_named_and_the_others_are_kept() {
    let env = env();
    let eve = FakeEve::new(&env, wallet_fails);
    let mut harness = open(&env, &eve);
    clear_notices(&mut harness);
    let before = harness.state_mut().shared_mut().session.revision(MAIN);
    press_row(&mut harness, "Main", "Update");
    assert_eq!(
        notices(&mut harness),
        vec![format!(
            "Could not refresh Main wallet: {}",
            EsiError::Network("timed out".to_owned())
        )]
    );
    let session = &harness.state_mut().shared_mut().session;
    assert_eq!(session.revision(MAIN), before + 1);
    assert!(
        session
            .character_data(MAIN)
            .is_some_and(|data| data.jobs.is_some())
    );
}

#[test]
fn an_error_limit_gives_one_notice_for_the_character() {
    let env = env();
    let eve = FakeEve::new(&env, limited);
    let mut harness = open(&env, &eve);
    clear_notices(&mut harness);
    press_row(&mut harness, "Main", "Update");
    assert_eq!(
        notices(&mut harness),
        vec!["Could not refresh Main: EVE asks to wait 42 s.".to_owned()]
    );
}

#[test]
fn an_expired_login_found_on_refresh_is_marked() {
    let env = env();
    let eve = FakeEve::new(&env, expired);
    let mut harness = open(&env, &eve);
    clear_notices(&mut harness);
    press_row(&mut harness, "Main", "Update");
    assert_eq!(
        notices(&mut harness),
        vec!["Could not refresh Main: login expired, log in again.".to_owned()]
    );
    until(&mut harness, "Main's login", |h| count(h, "Expired") == 2);
}

#[test]
fn an_expired_login_stays_expired_when_nothing_was_due() {
    fn not_yet(_data: &mut CharacterData) -> Results {
        vec![(Kind::Assets, Ok(Refreshed::NotYet { until: i64::MAX }))]
    }
    let env = env();
    let eve = FakeEve::new(&env, not_yet);
    let mut harness = open(&env, &eve);
    assert_eq!(login_of(&mut harness, ALT), Some(Login::Expired));
    press_update(&mut harness);
    assert_eq!(login_of(&mut harness, ALT), Some(Login::Expired));
}

#[test]
fn an_expired_login_clears_after_a_good_refresh_without_a_restart() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    assert_eq!(login_of(&mut harness, ALT), Some(Login::Expired));
    clear_notices(&mut harness);
    eve.renew_login_on_refresh.store(true, Ordering::Relaxed);
    press_update(&mut harness);
    assert_eq!(login_of(&mut harness, ALT), Some(Login::Ok));
}

#[test]
fn a_still_expired_login_stays_expired_after_a_refresh() {
    let env = env();
    let eve = FakeEve::new(&env, expired);
    let mut harness = open(&env, &eve);
    assert_eq!(login_of(&mut harness, ALT), Some(Login::Expired));
    clear_notices(&mut harness);
    press_update(&mut harness);
    assert_eq!(login_of(&mut harness, ALT), Some(Login::Expired));
}

#[test]
fn failing_to_name_structures_keeps_the_refresh() {
    let env = env();
    let mut eve = FakeEve::new(&env, partial);
    eve.failed_names = 1;
    let mut harness = open(&env, &eve);
    clear_notices(&mut harness);
    let before = harness.state_mut().shared_mut().session.revision(MAIN);
    press_row(&mut harness, "Main", "Update");
    assert_eq!(
        notices(&mut harness),
        vec!["Could not get 1 structure names from EVE. The last names are kept.".to_owned()]
    );
    let session = &harness.state_mut().shared_mut().session;
    assert_eq!(session.revision(MAIN), before + 1);
}

/// Main logged in again without Wallet: the kind is refused inside the app, nothing else is due.
fn wallet_not_permitted(_data: &mut CharacterData) -> Results {
    let later = NOW + 900;
    vec![
        (Kind::Assets, Ok(Refreshed::NotYet { until: later })),
        (Kind::Orders, Ok(Refreshed::NotYet { until: later })),
        (Kind::Jobs, Ok(Refreshed::NotYet { until: later })),
        (
            Kind::Wallet,
            Err(EsiError::NoPermission {
                permission: "Wallet",
            }),
        ),
    ]
}

#[test]
fn a_wallet_no_longer_permitted_is_forgotten_and_net_worth_records_it_as_unknown() {
    let env = env();
    let mut eve = FakeEve::new(&env, wallet_not_permitted);
    eve.characters = vec![character(MAIN, "Main", Login::Ok)];
    let mut data = main_data();
    // 1.2B ISK, read 40 days ago: the only old kind Main holds.
    let old = NOW - 40 * 86_400;
    data.wallet = Some(held(
        Money::from_ten_thousandths(12_000_000_000_000),
        old,
        None,
    ));
    saved::save_character(&esi_dir(&env), &data).expect("the saved data");
    let mut harness = open_app(&env, &eve, true);
    drop(settle_start(&mut harness));
    for _ in 0..WAIT_STEPS {
        harness.step();
        let saved = harness
            .state_mut()
            .shared_mut()
            .store
            .records(0, NOW + 1)
            .is_ok_and(|records| !records.is_empty());
        if saved {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    let shared = harness.state_mut().shared_mut();
    let kept = shared.session.character_data(MAIN).expect("Main's data");
    assert!(kept.wallet.is_none(), "the old amount is gone");
    assert!(kept.assets.is_some() && kept.orders.is_some());
    assert_eq!(
        shared.session.oldest_fetch(),
        Some(NOW - 4_000),
        "the age no longer counts the wallet"
    );
    let records = shared.store.records(0, NOW + 1).expect("the records");
    let last = records.last().expect("a net worth point");
    let mop_core::net_worth::Snapshot::Seen(holdings) = &last.snapshot else {
        panic!("a point with holdings");
    };
    assert_eq!(last.at, NOW);
    assert_eq!(holdings.wallet, None, "unknown, not 1.2B and not 0");
    assert_eq!(holdings.sell_orders, Some(Money::ZERO));

    let file = saved::load_character(&esi_dir(&env), MAIN)
        .expect("the file reads")
        .expect("Main has a file");
    assert!(file.wallet.is_none(), "a restart does not bring it back");
}

fn all_limited(data: &mut CharacterData) -> Results {
    // The orders answer once before EVE asks to wait.
    data.orders = Some(held(Vec::new(), NOW, None));
    vec![
        (Kind::Orders, Ok(Refreshed::Fetched)),
        (
            Kind::Assets,
            Err(EsiError::ErrorLimited { reset_seconds: 42 }),
        ),
        (
            Kind::Wallet,
            Err(EsiError::RateLimited {
                retry_after_seconds: 13,
            }),
        ),
    ]
}

fn automatic_refresh(harness: &mut Harness<'_, App>) {
    let ctx = harness.ctx.clone();
    eve_means_of_profit::characters::refresh_all(harness.state_mut().shared_mut(), &ctx, false);
    harness.step();
    until(harness, "the automatic refresh", |h| !disabled(h, "Update"));
}

#[test]
fn a_wait_is_one_message_and_automatic_refreshes_say_it_once() {
    let env = env();
    let eve = FakeEve::new(&env, all_limited);
    let mut harness = open_raw(&env, &eve);
    drop(settle_start(&mut harness));
    let said = "Could not refresh 2 characters: EVE asks to wait 42 s.".to_owned();
    assert_eq!(notices(&mut harness), vec![said.clone()]);

    clear_notices(&mut harness);
    automatic_refresh(&mut harness);
    assert!(notices(&mut harness).is_empty());

    // A refresh the player clicked always answers.
    press_update(&mut harness);
    assert_eq!(notices(&mut harness), vec![said]);
}

#[test]
fn structure_names_that_failed_are_said_once_until_the_count_changes() {
    let env = env();
    let mut eve = FakeEve::new(&env, partial);
    eve.failed_names = 1;
    let mut harness = open(&env, &eve);
    let said = "Could not get 1 structure names from EVE. The last names are kept.".to_owned();
    clear_notices(&mut harness);
    automatic_refresh(&mut harness);
    assert!(notices(&mut harness).is_empty(), "said at the start");
    press_update(&mut harness);
    assert_eq!(notices(&mut harness), vec![said]);
}
