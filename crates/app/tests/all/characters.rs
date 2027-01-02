#![cfg(test)]

//! Acceptance tests for the Characters page: the table of login characters, refresh, login,
//! remove, the keychain warning and the jEve panel. The login is a fake that records its calls;
//! jEve's profile is a made-up file in a temp folder. The clock is fixed at 1,000,000.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use crate::ui::hover;
use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use eve_means_of_profit::characters::accounts::{date_text, parse_date, plex_text};
use eve_means_of_profit::characters::list::{kind_view, login_view, portrait_size};
use eve_means_of_profit::characters::{
    forget_state, refreshing, set_account_read_hook, set_client_id_present, set_opener,
};
use eve_means_of_profit::images::{self, Picture};
use eve_means_of_profit::rail::Page;
use eve_means_of_profit::session::eve::start_notice_text;
use eve_means_of_profit::session::{EveAccess, PendingLogin, lock_eve};
use eve_means_of_profit::status::Level;
use eve_means_of_profit::theme::Style;
use eve_means_of_profit::{App, AppConfig};
use mop_core::money::Money;
use mop_core::stock::{Asset, CharacterAssets};
use mop_esi::auth::{Auth, UnsavedLogin};
use mop_esi::character_data::{
    CharacterData, Fetched, Job, JobStatus, Kind, Order, OwnedAssets, Refreshed,
};
use mop_esi::characters::{Character, ListProblem, Login};
use mop_esi::error::EsiError;
use mop_esi::http::{Http, HttpRequest, HttpResponse};
use mop_esi::places::{NamingReport, StructureEntry, StructureNames};
use mop_esi::saved;
use mop_esi::secrets::{FileStore, Secrets};
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_sde::{Fetch, FetchError, import};
use mop_store::net_worth::Account;
use mop_store::{Density, Store};
use rusqlite::Connection;
use tempfile::TempDir;

use fakes::*;

const NOW: i64 = 1_000_000;
const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
const MAIN: u64 = 2_112_000_001;
const ALT: u64 = 2_112_000_002;
const GAMMA: u64 = 2_112_000_004;
const HOME_FORT: i64 = 1_035_466_617_946;

/// The login control's label while no login picture is on disk.
const LOGIN: &str = "Log in with EVE Online";

const RAM: u32 = 11_481;
const KEYCHAIN: &str = "No system keychain found (no backend). Tokens are kept in a file.";
/// The steps any wait in this file may run before it gives up. The app's jobs arrive in
/// frames, and a machine that also runs other work draws those frames slowly; a generous
/// budget keeps a slow machine from failing a test whose work still happens, while work
/// that never happens still ends in the wait's own panic.
const WAIT_STEPS: usize = 1_000;

fn held<T>(data: T, at: i64, expires: Option<i64>) -> Fetched<T> {
    Fetched {
        data,
        fetched_at: at,
        last_modified: None,
        expires,
    }
}

fn owned(character_id: u64, assets: Vec<Asset>) -> OwnedAssets {
    OwnedAssets {
        assets: CharacterAssets {
            character_id: i64::try_from(character_id).expect("an id that fits"),
            updated: Some(NOW),
            assets,
        },
        names: std::collections::BTreeMap::new(),
    }
}

/// Main: assets fetched 4,000 s ago (EVE allowed a refresh 400 s ago), orders 300 s ago
/// (allowed in 900 s), jobs never, wallet 30 s ago (allowed in 90 s).
fn main_data() -> CharacterData {
    CharacterData {
        character_id: MAIN,
        assets: Some(held(owned(MAIN, Vec::new()), NOW - 4_000, Some(NOW - 400))),
        orders: Some(held(Vec::new(), NOW - 300, Some(NOW + 900))),
        jobs: None,
        wallet: Some(held(Money::ZERO, NOW - 30, Some(NOW + 90))),
        contracts: None,
    }
}

/// Assets and jobs fetched (one asset in a structure), orders and wallet not yet due.
fn partial(data: &mut CharacterData) -> Results {
    let asset = Asset {
        item_id: 7,
        type_id: RAM,
        location_id: HOME_FORT,
        flag: Some("Hangar".to_owned()),
        quantity: 3,
        singleton: false,
    };
    data.assets = Some(held(owned(data.character_id, vec![asset]), NOW, None));
    data.jobs = Some(held(Vec::new(), NOW, None));
    vec![
        (Kind::Assets, Ok(Refreshed::Fetched)),
        (Kind::Orders, Ok(Refreshed::NotYet { until: NOW + 900 })),
        (Kind::Jobs, Ok(Refreshed::Fetched)),
        (Kind::Wallet, Ok(Refreshed::NotYet { until: NOW + 90 })),
    ]
}

fn all_not_yet(_data: &mut CharacterData) -> Results {
    Kind::ALL
        .into_iter()
        .map(|kind| (kind, Ok(Refreshed::NotYet { until: NOW + 90 })))
        .collect()
}

fn expired(_data: &mut CharacterData) -> Results {
    vec![(Kind::Assets, Err(EsiError::LoginExpired))]
}

fn fill_jeve(folder: &Path) {
    let connection = Connection::open(folder.join("#Default.db")).expect("database");
    connection
        .execute_batch(
            "CREATE TABLE owners (accountid TEXT, ownerid INTEGER, name TEXT, corp TEXT, show NUMERIC, \
             invalid NUMERIC, assetslastupdate INTEGER, assetsnextupdate INTEGER, scopes TEXT, \
             UNIQUE(accountid));
             CREATE TABLE assets (accountid TEXT, count INTEGER, flagid INTEGER, flagstring TEXT, \
             itemid INTEGER, typeid INTEGER, locationid INTEGER, singleton NUMERIC, rawquantity INTEGER, \
             UNIQUE(accountid, itemid));
             CREATE TABLE blueprints (accountid TEXT, itemid INTEGER, locationid INTEGER, typeid INTEGER, \
             flagid INTEGER, flagstring TEXT, quantity INTEGER, timeefficiency INTEGER, \
             materialefficiency INTEGER, runs NUMERIC, UNIQUE(accountid, itemid));
             INSERT INTO owners (accountid, ownerid, name, show, invalid, assetslastupdate, scopes) VALUES
              ('j2', 2112000002, 'Alt', 1, 0, 700000000, 'esi-assets.read_assets.v1'),
              ('j3', 2112000003, 'Hauler', 1, 0, NULL, 'esi-assets.read_assets.v1');
             INSERT INTO assets (accountid, itemid, typeid, locationid, flagid, flagstring, count, singleton, rawquantity) VALUES
              ('j2', 5001, 11481, 60003760, 4, 'Hangar', 60, 0, NULL),
              ('j3', 6001, 11481, 60003760, 4, 'Hangar', 5, 0, NULL);",
        )
        .expect("fixture builds");
    drop(connection);
}

/// Opens the app on the Characters page. Main's data is saved first, so the app loads it. The
/// start-up refresh is left to settle and the fake's log is cleared, so a test sees only what
/// it caused.
fn open(env: &Env, eve: &FakeEve) -> Harness<'static, App> {
    let mut harness = open_raw(env, eve);
    drop(settle_start(&mut harness));
    clear_log(&mut harness, eve);
    harness
}

/// Like [`open`], without waiting for the start-up refresh or clearing its log.
fn open_raw(env: &Env, eve: &FakeEve) -> Harness<'static, App> {
    open_with(env, eve, true)
}

/// Runs frames until the start-up character refresh and its price request are both over.
/// Returns the `explicit` mark of every price answer that arrived.
fn settle_start(harness: &mut Harness<'_, App>) -> Vec<bool> {
    let mut prices = Vec::new();
    let mut loaded = false;
    let mut busy = true;
    let mut running = true;
    for _ in 0..WAIT_STEPS {
        harness.step();
        prices.extend(price_requests(harness));
        loaded = harness.state_mut().shared_mut().session.loaded();
        busy = disabled(harness, "Update");
        running = harness.state_mut().shared_mut().market.running();
        if loaded && !prices.is_empty() && !busy && !running {
            return prices;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!(
        "the start-up refresh did not finish: loaded {loaded}, prices {prices:?}, busy {busy}, running {running}"
    );
}

/// Clears what the fake and the market have recorded, so a test sees only its own work.
fn clear_log(harness: &mut Harness<'_, App>, eve: &FakeEve) {
    eve.write(|log| {
        log.refreshed.clear();
        log.named.clear();
        log.removed.clear();
        log.opened.clear();
        log.begun = 0;
        log.skills_reads.clear();
        log.scopes.clear();
    });
    drop(harness.state_mut().shared_mut().market.take_outcomes());
}

/// The `explicit` marks of the price requests that have finished since the last call.
fn price_requests(harness: &mut Harness<'_, App>) -> Vec<bool> {
    harness
        .state_mut()
        .shared_mut()
        .market
        .take_outcomes()
        .into_iter()
        .map(|outcome| outcome.explicit)
        .collect()
}

/// Like [`open`]; with `hooks` false the page uses its own client id check and browser opener.
fn open_with(env: &Env, eve: &FakeEve, hooks: bool) -> Harness<'static, App> {
    saved::save_character(&esi_dir(env), &main_data()).expect("Main's data saved");
    open_app(env, eve, hooks)
}

/// Opens the app with whatever the fake's login and the saved files already hold.
fn open_app(env: &Env, eve: &FakeEve, hooks: bool) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| NOW),
        eve: Box::new(eve.clone()),
        market: Box::new(NoForge),
    };
    let mut harness = crate::ui::start_app(vec2(1280.0, 800.0), config);
    // The page would fetch portraits from the real image server.
    crate::ui::no_images(&mut harness);
    // The net worth copy job asks PLEX's market: keep these tests off the real network.
    harness.state_mut().shared_mut().plex_http = Arc::new(NoPlex);
    if hooks {
        set_client_id_present(&harness.ctx, true);
        let log = Arc::clone(&eve.log);
        set_opener(
            &harness.ctx,
            Arc::new(move |url| {
                log.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .opened
                    .push(url.to_owned());
                Ok(())
            }),
        );
    }
    until(&mut harness, "the saved data", |h| {
        h.query_all_by_label("Loading character data…")
            .next()
            .is_none()
    });
    rail(&mut harness, "Characters");
    harness
}

/// Three frames: a job's repaint request may arrive at any time, so `run` could give up.
fn frames(harness: &mut Harness<'_, App>) {
    for _ in 0..3 {
        harness.step();
    }
}

fn until(harness: &mut Harness<'_, App>, what: &str, done: impl Fn(&Harness<'_, App>) -> bool) {
    for _ in 0..WAIT_STEPS {
        harness.step();
        if done(harness) {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let notices: Vec<String> = harness
        .state_mut()
        .shared_mut()
        .notices
        .iter()
        .map(|notice| notice.text.clone())
        .collect();
    panic!("{what} did not happen; the app says {notices:?}");
}

fn rail(harness: &mut Harness<'_, App>, label: &str) {
    let hidden = match label {
        "Today" => Some(Page::Today),
        "What to build" => Some(Page::WhatToBuild),
        _ => None,
    };
    if let Some(page) = hidden {
        harness.state_mut().show_page(page);
        frames(harness);
        return;
    }
    harness
        .get_all_by_label(label)
        .next()
        .expect("a rail entry")
        .click();
    frames(harness);
}

fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
    harness.query_all_by_label(text).next().is_some()
}

fn count(harness: &Harness<'_, App>, text: &str) -> usize {
    harness.query_all_by_label(text).count()
}

fn notices(harness: &mut Harness<'_, App>) -> Vec<String> {
    harness
        .state_mut()
        .shared_mut()
        .notices
        .iter()
        .map(|notice| notice.text.clone())
        .collect()
}

/// Runs frames until the app holds a notice.
fn until_notice(harness: &mut Harness<'_, App>) {
    for _ in 0..WAIT_STEPS {
        harness.step();
        if !notices(harness).is_empty() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("no notice came");
}

/// Whether the button labelled `label` is disabled. Buttons drawn later with the same label
/// (the row's own buttons) come after the header's.
fn disabled(harness: &Harness<'_, App>, label: &str) -> bool {
    harness
        .get_all_by_label(label)
        .find(|node| node.accesskit_node().role() == Role::Button)
        .expect("a button")
        .accesskit_node()
        .is_disabled()
}

/// Moves the pointer onto the row whose character cell shows `anchor`, so its buttons show. The
/// pointer sits in the row's left padding, not over a label with a tooltip of its own.
fn hover_row(harness: &mut Harness<'_, App>, anchor: &str) {
    let rect = harness
        .get_all_by_label(anchor)
        .next()
        .expect("a row anchor")
        .rect();
    harness.hover_at(egui::pos2(rect.left() - 30.0, rect.center().y));
    frames(harness);
}

/// Clicks a button on the row of `anchor`: the row is hovered first so the button shows.
fn click_row_button(harness: &mut Harness<'_, App>, anchor: &str, label: &str) {
    hover_row(harness, anchor);
    let y = row_y(harness, anchor);
    let target = harness
        .get_all_by_label(label)
        .filter(|node| node.accesskit_node().role() == Role::Button)
        .find(|node| (node.rect().center().y - y).abs() < 12.0)
        .unwrap_or_else(|| panic!("no {label:?} button on the {anchor} row"));
    target.click();
    frames(harness);
}

/// Presses the row button labelled `label` on the row of `anchor` and waits for its job.
fn press_row(harness: &mut Harness<'_, App>, anchor: &str, label: &str) {
    click_row_button(harness, anchor, label);
    until(harness, "the job", |h| !disabled(h, "Update"));
}

/// Clicks the `nth` button labelled `label` and waits until the job it started is over.
fn press(harness: &mut Harness<'_, App>, label: &str, nth: usize) {
    harness
        .get_all_by_label(label)
        .filter(|node| node.accesskit_node().role() == Role::Button)
        .nth(nth)
        .expect("a button")
        .click();
    frames(harness);
    until(harness, "the job", |h| !disabled(h, "Update"));
}

/// Clicks the header's own `Update` button and waits for the job it started.
fn press_update(harness: &mut Harness<'_, App>) {
    harness
        .get_all_by_label("Update")
        .find(|node| node.accesskit_node().role() == Role::Button)
        .expect("the header's Update button")
        .click();
    frames(harness);
    until(harness, "the job", |h| !disabled(h, "Update"));
}

fn row_y(harness: &Harness<'_, App>, label: &str) -> f32 {
    harness
        .get_all_by_label(label)
        .next()
        .expect("a label")
        .rect()
        .center()
        .y
}

fn clear_notices(harness: &mut Harness<'_, App>) {
    harness.state_mut().shared_mut().notices.clear();
}

/// The background price refresh stays off here: the test asks for each download itself.
fn history_off(db: &Path) {
    let mut store = Store::open(db, NOW).expect("the store opens").store;
    let mut settings = store.history_settings().expect("history settings");
    settings.auto_refresh = false;
    store
        .save_history_settings(&settings)
        .expect("history settings saved");
}

struct NoHttp;

impl Http for NoHttp {
    fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
        Err(EsiError::Network("offline".to_owned()))
    }
}

#[test]
fn start_notice_text_names_each_list_problem_exactly() {
    assert_eq!(
        start_notice_text(&ListProblem::SetAside {
            to: PathBuf::from("/data/esi/characters.damaged.json"),
        }),
        "The list of your logged-in characters was damaged, so the app started without it. Add your characters again on the Characters page. The damaged file was kept: /data/esi/characters.damaged.json"
    );
    assert_eq!(
        start_notice_text(&ListProblem::Newer {
            path: PathBuf::from("/data/esi/characters.json"),
        }),
        "The list of your logged-in characters was made by a newer version of the app. Update the app to see them. Nothing was changed: /data/esi/characters.json"
    );
    assert_eq!(
        start_notice_text(&ListProblem::Unreadable {
            path: PathBuf::from("/data/esi/characters.json"),
            reason: "Is a directory (os error 21)".to_owned(),
        }),
        "The list of your logged-in characters could not be read (Is a directory (os error 21)), so the app started without it. Check that you can open this file, then restart the app. Nothing was changed: /data/esi/characters.json"
    );
    assert_eq!(
        start_notice_text(&ListProblem::Stuck {
            path: PathBuf::from("/data/esi/characters.json"),
            reason: "Permission denied (os error 13)".to_owned(),
        }),
        "The list of your logged-in characters is damaged and could not be set aside (Permission denied (os error 13)), so the app started without it. Check that the app may change files in this folder, then restart the app. Nothing was changed: /data/esi/characters.json"
    );
}

#[test]
fn auth_open_reports_the_problem_and_its_text_uses_the_kept_path() {
    let dir = TempDir::new().expect("temp dir");
    let file = dir.path().join("characters.json");
    fs::write(&file, b"not json").expect("damaged list");
    let secrets = Secrets {
        store: Box::new(FileStore::new(dir.path())),
        fallback: None,
    };
    let auth = Auth::open(dir.path(), Box::new(NoHttp), secrets, "client").expect("opens");
    assert!(auth.characters().is_empty());
    let problem = auth.list_problem().expect("a list problem");
    let kept = dir.path().join("characters.damaged.json");
    assert!(matches!(problem, ListProblem::SetAside { to } if to == &kept));
    assert_eq!(
        start_notice_text(problem),
        format!(
            "The list of your logged-in characters was damaged, so the app started without it. Add your characters again on the Characters page. The damaged file was kept: {}",
            kept.display()
        )
    );
    assert_eq!(fs::read(&kept).expect("kept file"), b"not json");

    let newer = TempDir::new().expect("temp dir");
    let path = newer.path().join("characters.json");
    fs::write(&path, br#"{"version":2,"characters":[]}"#).expect("newer list");
    let secrets = Secrets {
        store: Box::new(FileStore::new(newer.path())),
        fallback: None,
    };
    let auth = Auth::open(newer.path(), Box::new(NoHttp), secrets, "client").expect("opens");
    let problem = auth.list_problem().expect("a list problem");
    assert!(matches!(problem, ListProblem::Newer { path: held } if held == &path));
    assert_eq!(
        start_notice_text(problem),
        format!(
            "The list of your logged-in characters was made by a newer version of the app. Update the app to see them. Nothing was changed: {}",
            path.display()
        )
    );
}

mod accounts;
mod fakes;
mod jeve;
mod login;
mod portraits;
mod refresh;
mod rows;
mod short_names;
