#![cfg(test)]

//! Acceptance tests for the orange line above a page when a login character lacks a permission
//! the page uses. The game data is the build 3607705 fixture; the login is a fake and the market
//! never reaches the network.

use std::fs;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use eve_means_of_profit::build::prices::Prices;
use eve_means_of_profit::rail::Page;
use eve_means_of_profit::session::{EveAccess, PendingLogin};
use eve_means_of_profit::status::Level;
use eve_means_of_profit::{App, AppConfig};
use flate2::Compression;
use flate2::write::GzEncoder;
use mop_esi::character_data::{CharacterData, Kind, Refreshed};
use mop_esi::characters::{Character, Login};
use mop_esi::error::EsiError;
use mop_esi::permissions as scopes;
use mop_esi::places::{NamingReport, StructureNames};
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_sde::{Fetch, FetchError, import};
use mop_store::Store;
use mop_store::blueprints::BlueprintDefault;
use tempfile::TempDir;

const NOW: i64 = 1_000_000;
const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";

const ELEVEN: [&str; 11] = [
    scopes::ASSETS,
    scopes::STRUCTURE_NAMES,
    scopes::MARKET_ORDERS,
    scopes::STRUCTURE_MARKETS,
    scopes::STRUCTURE_SEARCH,
    scopes::JOBS,
    scopes::WALLET,
    scopes::CONTRACTS,
    scopes::SKILLS,
    scopes::STANDINGS,
    scopes::ITEM_WINDOWS,
];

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

/// A market file with no rows, so a price request succeeds and adds no rows.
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

/// A data folder with the game data imported and the user's store.
struct Env {
    _dir: TempDir,
    data: PathBuf,
    cache: PathBuf,
}

fn env() -> Env {
    let dir = TempDir::new().expect("a temp folder");
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    fs::create_dir_all(data.join("esi")).expect("the data folder");
    import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
    let mut store = Store::open(&data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(NOW);
    store.save_settings(&settings).expect("settings saved");
    store
        .set_blueprint_default(BlueprintDefault::Own)
        .expect("the blueprint answer is saved");
    Env {
        _dir: dir,
        data,
        cache,
    }
}

/// A login with the characters given, and a count of the start-up refreshes.
struct FakeEve {
    characters: Vec<Character>,
    refreshes: Arc<Mutex<usize>>,
}

impl FakeEve {
    fn new(characters: Vec<Character>) -> Self {
        Self {
            characters,
            refreshes: Arc::new(Mutex::new(0)),
        }
    }

    fn refreshes(&self) -> Arc<Mutex<usize>> {
        Arc::clone(&self.refreshes)
    }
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
        *self
            .refreshes
            .lock()
            .unwrap_or_else(PoisonError::into_inner) += 1;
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

fn character(id: u64, name: &str, scopes: &[&str]) -> Character {
    Character {
        id,
        name: name.to_owned(),
        scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        added_at: NOW,
        login: Login::Ok,
    }
}

fn all_but(missing: &str) -> Vec<&'static str> {
    ELEVEN
        .into_iter()
        .filter(|scope| *scope != missing)
        .collect()
}

fn start(env: &Env, eve: FakeEve) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| NOW),
        eve: Box::new(eve),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 800.0))
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| {
            let mut app = crate::ui::start_on_today(&cc.egui_ctx, config);
            crate::ui::wait_for_worker(app.shared_mut());
            app
        });
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness
}

fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
    harness.query_all_by_label(text).next().is_some()
}

fn until(harness: &mut Harness<'_, App>, what: &str, done: impl Fn(&Harness<'_, App>) -> bool) {
    for _ in 0..500 {
        harness.run();
        if done(harness) {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("{what} did not show");
}

fn loaded(harness: &mut Harness<'_, App>) {
    until(harness, "the saved data", |h| {
        !shown(h, "Loading character data…")
    });
}

fn settle_start(harness: &mut Harness<'_, App>, refreshes: &Arc<Mutex<usize>>) {
    for _ in 0..500 {
        harness.step();
        let done = *refreshes.lock().unwrap_or_else(PoisonError::into_inner) >= 1
            && !harness.state_mut().shared_mut().market.running();
        if done {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the start-up refresh did not finish");
}

/// The orange permission lines the drawn frame holds.
fn permission_lines(harness: &Harness<'_, App>) -> Vec<String> {
    let mut lines: Vec<String> = harness
        .root()
        .children_recursive()
        .filter_map(|node| {
            let node = node.accesskit_node();
            node.label().or_else(|| node.value())
        })
        .filter(|text| text.starts_with("Not permitted:"))
        .collect();
    lines.sort();
    lines.dedup();
    lines
}

/// Whether the drawn frame holds the orange permission line.
fn has_permission_line(harness: &Harness<'_, App>) -> bool {
    !permission_lines(harness).is_empty()
}

/// The error notices the app holds.
fn error_notices(harness: &mut Harness<'_, App>) -> Vec<String> {
    harness
        .state_mut()
        .shared_mut()
        .notices
        .iter()
        .filter(|notice| notice.level == Level::Error)
        .map(|notice| notice.text.clone())
        .collect()
}

/// One page, the scope Kessa lacks, the line it reads, and a label the page draws.
struct Case {
    page: Page,
    missing: &'static str,
    line: &'static str,
    marker: &'static str,
}

const CASES: [Case; 14] = [
    Case {
        page: Page::Orders,
        missing: scopes::MARKET_ORDERS,
        line: "Not permitted: Market orders (Kessa Dorn)",
        marker: "No orders yet.",
    },
    Case {
        page: Page::Assets,
        missing: scopes::ASSETS,
        line: "Not permitted: Assets (Kessa Dorn)",
        marker: "No assets yet.",
    },
    Case {
        page: Page::Jobs,
        missing: scopes::JOBS,
        line: "Not permitted: Jobs (Kessa Dorn)",
        marker: "No industry jobs.",
    },
    Case {
        page: Page::NetWorth,
        missing: scopes::WALLET,
        line: "Not permitted: Wallet (Kessa Dorn)",
        marker: "No net worth history yet.",
    },
    Case {
        page: Page::Stockpiles,
        missing: scopes::ASSETS,
        line: "Not permitted: Assets (Kessa Dorn)",
        marker: "No stockpiles yet.",
    },
    Case {
        page: Page::Build,
        missing: scopes::JOBS,
        line: "Not permitted: Jobs (Kessa Dorn)",
        marker: "New plan",
    },
    Case {
        page: Page::Markets,
        missing: scopes::STRUCTURE_MARKETS,
        line: "Not permitted: Structure markets (Kessa Dorn)",
        marker: "Any pair",
    },
    Case {
        page: Page::Markets,
        missing: scopes::STRUCTURE_SEARCH,
        line: "Not permitted: Structure search (Kessa Dorn)",
        marker: "Any pair",
    },
    Case {
        page: Page::Markets,
        missing: scopes::WALLET,
        line: "Not permitted: Wallet (Kessa Dorn)",
        marker: "Any pair",
    },
    Case {
        page: Page::Setup,
        missing: scopes::SKILLS,
        line: "Not permitted: Skills (Kessa Dorn)",
        marker: "Settings",
    },
    Case {
        page: Page::Setup,
        missing: scopes::STANDINGS,
        line: "Not permitted: Standings (Kessa Dorn)",
        marker: "Settings",
    },
    Case {
        page: Page::Orders,
        missing: scopes::STRUCTURE_NAMES,
        line: "Not permitted: Structure names (Kessa Dorn)",
        marker: "No orders yet.",
    },
    Case {
        page: Page::Contracts,
        missing: scopes::CONTRACTS,
        line: "Not permitted: Contracts (Kessa Dorn)",
        marker: "No contracts yet.",
    },
    Case {
        page: Page::Wallet,
        missing: scopes::WALLET,
        line: "Not permitted: Wallet (Kessa Dorn)",
        marker: "No wallet history yet.",
    },
];

#[test]
fn each_page_names_the_permission_its_character_lacks() {
    for case in &CASES {
        let env = env();
        let scopes = all_but(case.missing);
        let eve = FakeEve::new(vec![character(2_112_000_001, "Kessa Dorn", &scopes)]);
        let refreshes = eve.refreshes();
        let mut harness = start(&env, eve);
        loaded(&mut harness);
        settle_start(&mut harness, &refreshes);
        harness.state_mut().show_page(case.page);
        // Wallet reads its history on the worker before it draws its message.
        for _ in 0..500 {
            harness.step();
            if shown(&harness, case.marker) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert!(
            shown(&harness, case.line),
            "{:?}: the line says {:?}",
            case.page,
            case.line
        );
        assert!(
            shown(&harness, case.marker),
            "{:?}: the page draws {:?}",
            case.page,
            case.marker
        );
        assert_eq!(
            error_notices(&mut harness),
            Vec::<String>::new(),
            "{:?}: no error notice",
            case.page
        );
    }
}

#[test]
fn no_line_is_drawn_when_every_permission_is_held_or_none_are_known() {
    let with_all: Vec<&str> = ELEVEN.to_vec();
    for scopes in [with_all, Vec::new()] {
        let env = env();
        let eve = FakeEve::new(vec![character(2_112_000_001, "Kessa Dorn", &scopes)]);
        let refreshes = eve.refreshes();
        let mut harness = start(&env, eve);
        loaded(&mut harness);
        settle_start(&mut harness, &refreshes);
        for page in Page::ALL {
            harness.state_mut().show_page(page);
            harness.run();
            assert!(
                !has_permission_line(&harness),
                "{page:?}: no permission line with scopes {scopes:?}"
            );
        }
    }
}

#[test]
fn with_two_characters_only_the_one_lacking_is_named() {
    let env = env();
    let eve = FakeEve::new(vec![
        character(2_112_000_001, "Kessa Dorn", &all_but(scopes::MARKET_ORDERS)),
        character(2_112_000_002, "Tamo Rhul", &ELEVEN),
    ]);
    let refreshes = eve.refreshes();
    let mut harness = start(&env, eve);
    loaded(&mut harness);
    settle_start(&mut harness, &refreshes);
    harness.state_mut().show_page(Page::Orders);
    harness.run();

    assert_eq!(
        permission_lines(&harness),
        vec!["Not permitted: Market orders (Kessa Dorn)".to_owned()],
        "only the character lacking the permission is named"
    );
}

#[test]
fn the_permissions_button_opens_characters_with_the_window() {
    let env = env();
    let eve = FakeEve::new(vec![character(
        2_112_000_001,
        "Kessa Dorn",
        &all_but(scopes::MARKET_ORDERS),
    )]);
    let refreshes = eve.refreshes();
    let mut harness = start(&env, eve);
    loaded(&mut harness);
    settle_start(&mut harness, &refreshes);
    harness.state_mut().show_page(Page::Orders);
    harness.run();
    assert!(shown(&harness, "Not permitted: Market orders (Kessa Dorn)"));

    harness.get_by_label("Permissions").click();
    harness.run_steps(3);

    assert!(shown(&harness, "jEve data"), "the Characters page is shown");
    assert!(shown(&harness, "Save"), "the Permissions window is open");
    assert!(shown(&harness, "Reset"), "the Permissions window is open");
    assert!(
        !has_permission_line(&harness),
        "Characters needs no permission"
    );
}

/// The line is the first thing right of the rail and pushes the page down; the rail and the
/// bottom line keep their places. In a narrow window the line is cut before the button.
#[test]
fn the_line_sits_above_the_page_and_is_cut_before_the_button() {
    fn at(harness: &Harness<'_, App>, label: &str) -> egui::Rect {
        harness
            .get_all_by_label(label)
            .next()
            .expect("a drawn label")
            .rect()
    }
    fn orders(scopes: &[&str]) -> (Env, Harness<'static, App>) {
        let env = env();
        let eve = FakeEve::new(vec![character(1, "Kessa Dorn", scopes)]);
        let mut harness = start(&env, eve);
        loaded(&mut harness);
        harness.state_mut().show_page(Page::Orders);
        harness.run_steps(3);
        (env, harness)
    }
    let (_all_env, all) = orders(&ELEVEN);
    let (_env, mut harness) = orders(&all_but(scopes::MARKET_ORDERS));
    let line = at(&harness, "Not permitted: Market orders (Kessa Dorn)");
    let empty = at(&harness, "No orders yet.");
    assert!(line.bottom() < empty.top(), "{line:?} above {empty:?}");
    assert!(empty.top() > at(&all, "No orders yet.").top());
    for label in ["Markets", "Settings", "Refresh all"] {
        assert_eq!(at(&harness, label), at(&all, label), "{label} moved");
    }

    harness.set_size(vec2(420.0, 509.0));
    harness.run_steps(3);
    let line = at(&harness, "Not permitted: Market orders (Kessa Dorn)");
    let button = at(&harness, "Permissions");
    assert!(line.right() <= button.left(), "{line:?} before {button:?}");
    assert!(button.right() <= 420.0, "{button:?} inside the window");
}
