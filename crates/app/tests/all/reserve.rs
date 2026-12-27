#![cfg(test)]

//! Acceptance tests for plans taking their stock after the claims: a plan counts the hangar units
//! the plans served before it left, plus the running jobs assigned to it. The store, the login data
//! and the jobs are seeded before the app starts. The clock is fixed at 1,000,000.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use egui::accesskit::{Role, Toggled};
use egui::{Event, Modifiers, PointerButton, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use eve_means_of_profit::build::prices::Prices;
use eve_means_of_profit::session::{EveAccess, PendingLogin};
use eve_means_of_profit::{App, AppConfig};
use flate2::Compression;
use flate2::write::GzEncoder;
use mop_core::freight::Packing;
use mop_core::stock::{Asset, CharacterAssets, Places, StockScope};
use mop_esi::character_data::{
    CharacterData, Fetched, Job, JobStatus, Kind, OwnedAssets, Refreshed,
};
use mop_esi::characters::{Character, Login};
use mop_esi::error::EsiError;
use mop_esi::places::{NamingReport, StructureNames};
use mop_esi::saved;
use mop_market::book::PriceRule;
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_sde::{Fetch, FetchError, import};
use mop_store::reservations::PlanStock;
use mop_store::{PlanRecord, Store};
use tempfile::TempDir;

use crate::build_ui::{self, Card};
use crate::ui::{hover, shown, until};

#[rustfmt::skip]
mod claimed;
mod order;
mod release;
mod reorder;
mod running;

const NOW: i64 = 1_000_000;
const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
const MAIN: i64 = 2_112_000_001;
const ALT: i64 = 2_112_000_002;
const JITA_4_4: i64 = 60_003_760;
const HOME_FORT: i64 = 1_035_466_617_946;
const HOBGOBLIN_I: u32 = 2_454;
const HOBGOBLIN_II: u32 = 2_456;
const HOBGOBLIN_I_BLUEPRINT: u32 = 2_457;
const TRITANIUM: u32 = 34;
/// The dash a cell shows for a zero or missing number.
const MISSING: &str = eve_means_of_profit::kit::fmt::MISSING;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
}

/// The game data is installed by the test, so the app never asks the network for anything.
struct NoNetwork;

impl Fetch for NoNetwork {
    fn get_text(&self, _url: &str) -> Result<String, FetchError> {
        Err(FetchError::Http { status: 503 })
    }

    fn download(
        &self,
        _url: &str,
        _dest: &mut dyn Write,
        _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
    ) -> Result<u64, FetchError> {
        Err(FetchError::Http { status: 503 })
    }
}

/// A market file with no rows, so the Buy list never reaches the network in these tests.
struct EmptyForge;

impl BytesHttp for EmptyForge {
    fn get_bytes(
        &self,
        _url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        let header = "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n";
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(header.as_bytes())
            .map_err(|error| MarketError::Network(error.to_string()))?;
        let body = encoder
            .finish()
            .map_err(|error| MarketError::Network(error.to_string()))?;
        Ok(BytesResponse {
            status: 200,
            etag: Some("\"0\"".to_owned()),
            last_modified: Some("Mon, 12 Jan 1970 13:46:40 GMT".to_owned()),
            retry_after: None,
            body,
        })
    }
}

/// A data folder with the game data imported, the user's store, and Home Fort named.
struct Env {
    _dir: TempDir,
    data: PathBuf,
    cache: PathBuf,
}

fn make_env() -> Env {
    let dir = TempDir::new().expect("a temp folder");
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    fs::create_dir_all(&data).expect("the data folder");
    import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
    let mut store = Store::open(&data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(NOW);
    store.save_settings(&settings).expect("settings saved");
    // The background price refresh stays off: the test asks for each download itself.
    let mut history = store.history_settings().expect("history settings");
    history.auto_refresh = false;
    store
        .save_history_settings(&history)
        .expect("history settings saved");
    store
        .set_structure_name(HOME_FORT, "Home Fort", NOW)
        .expect("the name is saved");
    Env {
        _dir: dir,
        data,
        cache,
    }
}

fn esi_dir(env: &Env) -> PathBuf {
    env.data.join("esi")
}

/// The login with the characters given. Nothing here refreshes or logs in.
#[derive(Clone)]
struct FakeEve {
    characters: Vec<Character>,
}

impl EveAccess for FakeEve {
    fn characters(&self) -> Vec<Character> {
        self.characters.clone()
    }

    fn begin_login(&mut self) -> Result<PendingLogin, String> {
        Err("Logins are not started in these tests.".to_owned())
    }

    fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
        Err(EsiError::Cancelled)
    }

    fn refresh_all(
        &mut self,
        _data: &mut CharacterData,
        _now: i64,
    ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
        Vec::new()
    }

    fn name_structures(
        &mut self,
        _names: &mut StructureNames,
        _ids: &[i64],
        _now: i64,
    ) -> Result<NamingReport, EsiError> {
        Ok(NamingReport {
            asked: 0,
            failed: Vec::new(),
        })
    }

    fn save_character(&mut self, _data: &CharacterData) -> Result<(), EsiError> {
        Ok(())
    }

    fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
        Err(EsiError::UnknownCharacter(character_id))
    }

    fn keychain_warning(&self) -> Option<String> {
        None
    }

    fn jeve_folder(&self) -> Option<PathBuf> {
        None
    }
}

fn character(id: i64, name: &str) -> Character {
    Character {
        id: u64::try_from(id).expect("an id that fits"),
        name: name.to_owned(),
        scopes: std::collections::BTreeSet::new(),
        added_at: NOW,
        login: Login::Ok,
    }
}

fn login() -> FakeEve {
    FakeEve {
        characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
    }
}

fn asset(item_id: i64, type_id: u32, location_id: i64, quantity: u64, flag: &str) -> Asset {
    Asset {
        item_id,
        type_id,
        location_id,
        flag: Some(flag.to_owned()),
        quantity,
        singleton: false,
    }
}

fn fetched<T>(data: T) -> Fetched<T> {
    Fetched {
        data,
        fetched_at: 990_000,
        last_modified: None,
        expires: None,
    }
}

/// A running manufacturing job of Hobgoblin I: `runs` of them, delivered to `at`.
fn job(job_id: i64, runs: u32, at: i64) -> Job {
    Job {
        job_id,
        activity_id: 1,
        blueprint_type_id: HOBGOBLIN_I_BLUEPRINT,
        product_type_id: Some(HOBGOBLIN_I),
        runs,
        status: JobStatus::Active,
        start: 0,
        end: NOW + 3_600,
        completed: None,
        facility_id: 0,
        station_id: 0,
        output_location_id: at,
        installer_id: MAIN,
        cost: None,
        licensed_runs: None,
    }
}

fn save_character(env: &Env, data: &CharacterData) {
    saved::save_character(&esi_dir(env), data).expect("the character's data is saved");
}

/// Main's assets: Hobgoblin I × 4 in Jita (and × 9 fitted, which never counts), Tritanium
/// × 1,500 in Jita and × 2,000 in Home Fort. Its jobs: 501 (1 run, output Home Fort) and 503
/// (5 runs, output Jita).
fn save_main(env: &Env) {
    let assets = CharacterAssets {
        character_id: MAIN,
        updated: Some(990_000),
        assets: vec![
            asset(1, HOBGOBLIN_I, JITA_4_4, 4, "Hangar"),
            asset(3, TRITANIUM, JITA_4_4, 1_500, "Hangar"),
            asset(4, TRITANIUM, HOME_FORT, 2_000, "Hangar"),
            asset(5, HOBGOBLIN_I, JITA_4_4, 9, "HiSlot0"),
        ],
    };
    let data = CharacterData {
        character_id: u64::try_from(MAIN).expect("an id that fits"),
        assets: Some(fetched(OwnedAssets {
            assets,
            names: BTreeMap::new(),
        })),
        orders: None,
        jobs: Some(fetched(vec![job(501, 1, HOME_FORT), job(503, 5, JITA_4_4)])),
        wallet: None,
    };
    save_character(env, &data);
}

/// Alt's assets: Hobgoblin I × 3 in Jita, and no jobs.
fn save_alt(env: &Env) {
    let assets = CharacterAssets {
        character_id: ALT,
        updated: Some(990_000),
        assets: vec![asset(2, HOBGOBLIN_I, JITA_4_4, 3, "Hangar")],
    };
    let data = CharacterData {
        character_id: u64::try_from(ALT).expect("an id that fits"),
        assets: Some(fetched(OwnedAssets {
            assets,
            names: BTreeMap::new(),
        })),
        orders: None,
        jobs: None,
        wallet: None,
    };
    save_character(env, &data);
}

fn stock_environment() -> Env {
    let env = make_env();
    save_main(&env);
    save_alt(&env);
    env
}

fn store(env: &Env) -> Store {
    Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
}

/// A Hobgoblin II plan at the NPC station, with the default ME values.
fn make_plan(env: &Env, name: &str, quantity: u64, build: &[u32], pasted: &str) -> i64 {
    let record = PlanRecord {
        id: 0,
        name: name.to_owned(),
        product: HOBGOBLIN_II,
        quantity,
        build: build.iter().copied().collect(),
        me: BTreeMap::new(),
        manufacturing: None,
        reactions: None,
        price_rule: PriceRule::WalkSell,
        route: None,
        service: None,
        packing: Packing::default(),
        pasted_stock: pasted.to_owned(),
        created_at: NOW,
        updated_at: NOW,
    };
    store(env)
        .create_plan(&record, NOW)
        .expect("the plan is saved")
}

fn only(places: &[i64]) -> Places {
    Places::Only(places.iter().copied().collect())
}

fn use_stock(env: &Env, id: i64, characters: &[i64], places: Places) {
    let scope = StockScope {
        characters: characters.iter().copied().collect(),
        places,
    };
    store(env)
        .set_plan_stock(id, &PlanStock::Characters(scope))
        .expect("the plan's stock is saved");
}

fn reserve(env: &Env, id: i64) {
    store(env).set_reserve(id, true).expect("the plan reserves");
}

fn assign(env: &Env, job_id: i64, plan_id: i64) {
    store(env)
        .assign_job(job_id, plan_id, NOW)
        .expect("the job is assigned");
}

fn set_order(env: &Env, ids: &[i64]) {
    store(env).set_plan_order(ids).expect("the order is saved");
}

/// The plans as the store lists them.
fn plan_order(env: &Env) -> Vec<i64> {
    store(env)
        .plans()
        .expect("the plans")
        .iter()
        .map(|plan| plan.id)
        .collect()
}

fn start(env: &Env, eve: FakeEve) -> Harness<'static, App> {
    start_with_market(env, eve, Box::new(EmptyForge))
}

fn start_with_market(
    env: &Env,
    eve: FakeEve,
    market: Box<dyn BytesHttp + Send>,
) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| NOW),
        eve: Box::new(eve),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = Harness::builder()
        .with_size(vec2(1900.0, 800.0))
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| crate::ui::start_on_today(&cc.egui_ctx, config));
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(market));
    // The saved login and its data arrive on the worker thread.
    for _ in 0..500 {
        harness.run();
        if harness.state_mut().shared_mut().session.loaded() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        harness.state_mut().shared_mut().session.loaded(),
        "the start-up read never arrived"
    );
    harness
        .state_mut()
        .show_page(eve_means_of_profit::rail::Page::Build);
    harness.run();
    harness
}

/// The non-empty cell texts of the Parts row named `name`, left to right.
fn parts_row(harness: &Harness<'_, App>, name: &str) -> Vec<String> {
    build_ui::row(harness, Card::Parts, name)
}

/// The non-empty cell texts of the Buy list row named `name`, left to right.
fn buy_row(harness: &Harness<'_, App>, name: &str) -> Vec<String> {
    build_ui::row(harness, Card::Buy, name)
}

/// The lines the Need hover of a part shows, as label and value pairs on the same row.
fn need_hover(harness: &mut Harness<'_, App>, name: &str) -> Vec<(String, String)> {
    harness.hover_at(pos2(0.0, 0.0));
    harness.run_steps(3);
    let before = texts_with_rects(harness);
    build_ui::hover(harness, Card::Parts, name, "Need");
    let nodes = texts_with_rects(harness);
    // Keep only the tooltip's nodes: the rows drawn once the hover opened.
    let mut pairs: Vec<(egui::Rect, String)> = nodes
        .into_iter()
        .filter(|(rect, text)| !before.iter().any(|(old, same)| same == text && old == rect))
        .collect();
    pairs.sort_by(|a, b| {
        a.0.center()
            .y
            .total_cmp(&b.0.center().y)
            .then_with(|| a.0.min.x.total_cmp(&b.0.min.x))
    });
    let mut lines: Vec<(String, String)> = Vec::new();
    let mut index = 0;
    while index < pairs.len() {
        let y = pairs[index].0.center().y;
        let mut group: Vec<(egui::Rect, String)> = Vec::new();
        while index < pairs.len() && (pairs[index].0.center().y - y).abs() < 2.0 {
            group.push(pairs[index].clone());
            index += 1;
        }
        if group.len() >= 2 {
            group.sort_by(|a, b| a.0.min.x.total_cmp(&b.0.min.x));
            lines.push((group[0].1.clone(), group[group.len() - 1].1.clone()));
        }
    }
    lines
}

fn texts_with_rects(harness: &Harness<'_, App>) -> Vec<(egui::Rect, String)> {
    harness
        .query_all(by().predicate(|node| node.bounding_box().is_some()))
        .filter_map(|node| {
            let inner = node.accesskit_node();
            let text = inner.label().or_else(|| inner.value())?;
            (!text.is_empty()).then(|| (node.rect(), text.clone()))
        })
        .collect()
}

/// The value beside the receipt line labelled `label`.
fn receipt_value(lines: &[(String, String)], label: &str) -> Option<String> {
    lines
        .iter()
        .find(|(name, _)| name == label)
        .map(|(_, value)| value.clone())
}

/// Asserts the part row shows `make` and `need`, and its Need hover shows `own` and the units
/// left (`To build` or `To buy`).
fn assert_part(
    harness: &mut Harness<'_, App>,
    name: &str,
    make: &str,
    need: &str,
    own: Option<&str>,
    left: &str,
) {
    let cells = parts_row(harness, name);
    assert_eq!(cells.first().map(String::as_str), Some(name), "{cells:?}");
    assert_eq!(
        cells.get(1).map(String::as_str),
        Some(make),
        "{name} Make: {cells:?}"
    );
    assert_eq!(
        cells.get(3).map(String::as_str),
        Some(need),
        "{name} Need: {cells:?}"
    );
    let lines = need_hover(harness, name);
    assert_eq!(
        receipt_value(&lines, "Own"),
        own.map(str::to_owned),
        "{name} Own hover: {lines:?}"
    );
    let total = if make == "Build" {
        "To build"
    } else {
        "To buy"
    };
    assert_eq!(
        receipt_value(&lines, total),
        Some(left.to_owned()),
        "{name} {total} hover: {lines:?}"
    );
}

/// Asserts the Buy list row `name` shows these Need, Own and Buy cells.
fn assert_buy(harness: &Harness<'_, App>, name: &str, need: &str, own: &str, buy: &str) {
    let cells = buy_row(harness, name);
    assert_eq!(cells.first().map(String::as_str), Some(name), "{cells:?}");
    assert_eq!(
        cells.get(1).map(String::as_str),
        Some(need),
        "{name}: {cells:?}"
    );
    assert_eq!(
        cells.get(2).map(String::as_str),
        Some(own),
        "{name}: {cells:?}"
    );
    assert_eq!(
        cells.get(3).map(String::as_str),
        Some(buy),
        "{name}: {cells:?}"
    );
}

/// The seed of these tests: `Hobgoblin A` × 10 taking Main and Alt at Jita, `Hobgoblin B` × 2
/// taking Main everywhere, both reserving in that order, with job 501 assigned to B.
fn reserving_pair(env: &Env) -> (i64, i64) {
    let a = make_plan(env, "Hobgoblin A", 10, &[HOBGOBLIN_I], "");
    use_stock(env, a, &[MAIN, ALT], only(&[JITA_4_4]));
    reserve(env, a);
    let b = make_plan(env, "Hobgoblin B", 2, &[HOBGOBLIN_I], "");
    use_stock(env, b, &[MAIN], Places::All);
    reserve(env, b);
    assign(env, 501, b);
    (a, b)
}
