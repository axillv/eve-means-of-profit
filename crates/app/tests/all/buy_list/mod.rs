#![cfg(test)]

//! Acceptance tests for the Buy list card of the Build page: its rows and numbers, the freight
//! services, thin and missing prices, the typed prices, the update button and the multibuy copy.
//! The game data is the build 3607705 fixture. Prices come from a fake of Fuzzwork's summary file
//! of The Forge, and the clock is a value the tests move.

mod copy;
mod freight;
mod pictures;
mod plans;
mod prices;
mod refresh;
mod rows;
mod typed_price;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, OutputCommand, PointerButton, Pos2, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use eve_means_of_profit::rail::Page;
use eve_means_of_profit::session::NoEve;
use eve_means_of_profit::{App, AppConfig};
use flate2::Compression;
use flate2::write::GzEncoder;
use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::volume::Volume;
use mop_esi::character_data::Fetched;
use mop_esi::industry::{CostIndices, IndustryData, MarketPrice, save_industry};
use mop_market::book::PriceRule;
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_sde::{Fetch, FetchError, RouteKind, import};
use mop_store::{InventionChoice, Store};
use tempfile::TempDir;

use crate::build_ui::{self, Card, click, close, open_chip, paste_into, pick, press};
use crate::ui::coloured;

const NOW: i64 = 2_000_000;
const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
const JITA_SYSTEM: u32 = 30_000_142;
const KIAINTI_SYSTEM: u32 = 30_000_189;
const HEADER: &str =
    "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet";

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

/// Locks the fake file's state. A lock poisoned by a failed frame is still read.
fn lock(state: &Mutex<Forge>) -> MutexGuard<'_, Forge> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One row of the summary file: an item's summary on one side of The Forge.
#[derive(Clone)]
struct Line {
    type_id: u64,
    buy: bool,
    min: &'static str,
    max: &'static str,
    weighted: &'static str,
    median: &'static str,
    five: &'static str,
    volume: u64,
    orders: u32,
}

impl Line {
    /// A sell side with a million units on 30 orders, as the test plans expect.
    fn sell(
        type_id: u64,
        min: &'static str,
        weighted: &'static str,
        median: &'static str,
        five: &'static str,
    ) -> Self {
        Self {
            type_id,
            buy: false,
            min,
            max: weighted,
            weighted,
            median,
            five,
            volume: 1_000_000,
            orders: 30,
        }
    }
}

/// The rows the tests start with: the six items of the plan, and Robotics' buy side for R.A.M.
fn standard_lines() -> Vec<Line> {
    vec![
        Line::sell(2454, "27000.00", "28100.00", "27900.00", "27500.00"),
        Line::sell(9834, "10300.00", "10600.00", "10500.00", "10450.00"),
        Line::sell(9848, "39500.00", "40500.00", "40100.00", "39990.00"),
        Line::sell(11399, "2100.00", "2200.00", "2180.00", "2150.00"),
        Line::sell(11481, "470.00", "480.00", "479.00", "478.60"),
        Line::sell(11688, "30500.00", "31500.00", "31000.00", "30900.00"),
        Line::sell(20418, "50000.00", "50000.00", "50000.00", "50000.00"),
        Line::sell(20419, "43750.00", "43750.00", "43750.00", "43750.00"),
        Line::sell(
            34202,
            "1200000.00",
            "1200000.00",
            "1200000.00",
            "1200000.00",
        ),
        Line {
            type_id: 11481,
            buy: true,
            min: "400.00",
            max: "431.60",
            weighted: "425.00",
            median: "428.00",
            five: "430.00",
            volume: 353_968,
            orders: 20,
        },
    ]
}

/// The file the fake serves. `published` is when Fuzzwork made it; `version` changes with each
/// new file, and the answer to a request with the current version is "not modified".
struct Forge {
    lines: Vec<Line>,
    published: i64,
    version: u64,
    /// The `If-None-Match` of each request, in order.
    calls: Vec<Option<String>>,
    /// What the next requests answer instead of the file.
    fault: Fault,
    /// Requests block until this is false.
    hold: bool,
}

/// A failure the fake file gives in place of its answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// 429 with `retry-after: 30`.
    RateLimit,
    /// 503.
    Unavailable,
    /// The download crashes, as a panic would.
    Crash,
}

fn crash() -> ! {
    panic!("the download crashed")
}

impl Forge {
    fn published(published: i64) -> Self {
        Self {
            lines: standard_lines(),
            published,
            version: 1,
            calls: Vec::new(),
            fault: Fault::None,
            hold: false,
        }
    }

    /// Replaces the file with a new one, made at `published`.
    fn publish(&mut self, lines: Vec<Line>, published: i64) {
        self.lines = lines;
        self.published = published;
        self.version += 1;
    }

    fn line_mut(&mut self, type_id: u64, buy: bool) -> &mut Line {
        self.lines
            .iter_mut()
            .find(|line| line.type_id == type_id && line.buy == buy)
            .expect("the line is in the file")
    }
}

/// The fake file, read through the market's own download and copy.
struct FakeForge {
    state: Arc<Mutex<Forge>>,
}

impl BytesHttp for FakeForge {
    fn get_bytes(
        &self,
        _url: &str,
        if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        loop {
            let state = lock(&self.state);
            if !state.hold {
                break;
            }
            drop(state);
            thread::sleep(Duration::from_millis(5));
        }
        let mut state = lock(&self.state);
        state.calls.push(if_none_match.map(str::to_owned));
        match state.fault {
            Fault::None => {}
            Fault::RateLimit => return Ok(answer(429, None, Some(30))),
            Fault::Unavailable => return Ok(answer(503, None, None)),
            Fault::Crash => {
                drop(state);
                crash();
            }
        }
        let etag = format!("\"{}\"", state.version);
        if if_none_match == Some(etag.as_str()) {
            return Ok(answer(304, Some(etag), None));
        }
        Ok(BytesResponse {
            status: 200,
            etag: Some(etag),
            last_modified: Some(http_date(state.published)),
            retry_after: None,
            body: gzip(csv(&state.lines).as_bytes()),
        })
    }
}

fn answer(status: u16, etag: Option<String>, retry_after: Option<u64>) -> BytesResponse {
    BytesResponse {
        status,
        etag,
        last_modified: None,
        retry_after,
        body: Vec::new(),
    }
}

/// The file as text: the header, then one row per item and side.
fn csv(lines: &[Line]) -> String {
    let mut text = format!("{HEADER}\n");
    for line in lines {
        text.push_str(&format!(
            "10000002|{}|{},{},{},{},0.0,{},{},{},{},175414\n",
            line.type_id,
            line.buy,
            line.weighted,
            line.max,
            line.min,
            line.median,
            line.volume,
            line.orders,
            line.five,
        ));
    }
    text
}

fn gzip(text: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(text).expect("the text is written");
    encoder.finish().expect("the file is compressed")
}

/// An HTTP date (`Sun, 06 Nov 1994 08:49:37 GMT`) for Unix seconds.
fn http_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let within = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]
        [usize::try_from(days.rem_euclid(7)).unwrap_or(0)];
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{weekday}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        months[usize::try_from(month - 1).unwrap_or(0)],
        within / 3_600,
        within % 3_600 / 60,
        within % 60
    )
}

/// The fake file and the clock every test in this file runs with.
#[derive(Clone)]
struct World {
    forge: Arc<Mutex<Forge>>,
    now: Arc<AtomicI64>,
    /// The data folders of the lists that `complete_list` made. The app writes to them while
    /// the test runs, so they stay until the test ends.
    folders: Arc<Mutex<Vec<Env>>>,
}

impl World {
    /// The file as Fuzzwork made it 240 s before the first refresh of a test.
    fn new() -> Self {
        Self {
            forge: Arc::new(Mutex::new(Forge::published(NOW - 240))),
            now: Arc::new(AtomicI64::new(NOW)),
            folders: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn at(&self, now: i64) {
        self.now.store(now, Ordering::SeqCst);
    }

    /// How many requests the fake has had.
    fn requests(&self) -> usize {
        lock(&self.forge).calls.len()
    }
}

/// A data folder with the game data installed, the route Jita → Kiainti and the given services.
struct Env {
    _dir: TempDir,
    data: PathBuf,
    cache: PathBuf,
}

fn per_m3(isk: i64) -> Money {
    Money::from_ten_thousandths(isk * 10_000)
}

/// Alliance (per m³, 0.5 %) and Haulers (per jump, 1 %, high sec only), as the plans expect.
fn standard_services() -> Vec<(&'static str, RateCard, RouteKind, Option<u32>)> {
    vec![
        (
            "Alliance",
            RateCard {
                per_m3: Some(per_m3(850)),
                collateral: Some(Rate::from_ppm(5_000)),
                ..RateCard::default()
            },
            RouteKind::Shortest,
            None,
        ),
        (
            "Haulers",
            RateCard {
                per_jump: Some(per_m3(250_000)),
                collateral: Some(Rate::from_ppm(10_000)),
                ..RateCard::default()
            },
            RouteKind::HighSecOnly,
            None,
        ),
    ]
}

/// Industry data fetched at the test clock and good for an hour: Jita's indices and no adjusted
/// prices. The Buy list needs it for the invention's attempts; the fee is left out.
fn industry() -> IndustryData {
    let mut systems = BTreeMap::new();
    systems.insert(
        JITA_SYSTEM,
        CostIndices {
            manufacturing: Some(Rate::from_ppm(50_000)),
            reaction: Some(Rate::from_ppm(1_400)),
            ..CostIndices::default()
        },
    );
    IndustryData {
        systems: Some(Fetched {
            data: systems,
            fetched_at: NOW,
            last_modified: None,
            expires: Some(NOW + 3_600),
        }),
        prices: Some(Fetched {
            data: BTreeMap::<u32, MarketPrice>::new(),
            fetched_at: NOW,
            last_modified: None,
            expires: Some(NOW + 3_600),
        }),
    }
}

fn make_env(services: &[(&'static str, RateCard, RouteKind, Option<u32>)]) -> Env {
    let dir = TempDir::new().expect("a temp folder");
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    fs::create_dir_all(&data).expect("the data folder");
    import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
    save_industry(&data.join("esi"), &industry()).expect("industry data saved");
    let mut store = Store::open(&data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(NOW);
    store.save_settings(&settings).expect("settings saved");
    let route = store
        .add_route(JITA_SYSTEM, KIAINTI_SYSTEM)
        .expect("the route is saved");
    for (name, card, kind, jumps) in services {
        store
            .add_service(route, name, card, *kind, *jumps)
            .expect("the service is saved");
    }
    Env {
        _dir: dir,
        data,
        cache,
    }
}

/// Starts the app with the fake file in place of the real market, on the world's clock.
fn start(env: &Env, world: &World) -> Harness<'static, App> {
    start_sized(env, world, 1280.0)
}

/// `start` in a window `width` points wide.
fn start_sized(env: &Env, world: &World, width: f32) -> Harness<'static, App> {
    start_window(env, world, vec2(width, 800.0))
}

/// `start` in a window of `size`: the Buy list needs the room at 14 px text.
fn start_window(env: &Env, world: &World, size: egui::Vec2) -> Harness<'static, App> {
    let clock = Arc::clone(&world.now);
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(move || clock.load(Ordering::SeqCst)),
        eve: Box::new(NoEve),
        market: Box::new(FakeForge {
            state: Arc::clone(&world.forge),
        }),
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| crate::ui::start_on_today(&cc.egui_ctx, config));
    crate::ui::no_images(&mut harness);
    harness.state_mut().show_page(Page::Build);
    harness
}

fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
    harness.query_all_by_label(text).next().is_some()
}

/// Runs frames until `label` shows, since prices arrive from the worker thread.
fn settle(harness: &mut Harness<'_, App>, label: &str) {
    for _ in 0..500 {
        harness.run();
        if shown(harness, label) {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("{label:?} never shown");
}

/// Runs frames until the row named `name` shows in `card`.
fn wait_for_row(harness: &mut Harness<'_, App>, card: Card, name: &str) {
    for _ in 0..500 {
        harness.run();
        if build_ui::has_row(harness, card, name) {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("the row {name:?} in {card:?} never shown");
}

/// Types the product and quantity in the first step of a new plan and presses Plan.
fn create_plan(harness: &mut Harness<'_, App>, quantity: u32) {
    build_ui::type_in(harness, "Search items", "hobgoblin");
    click(harness, "Hobgoblin II");
    build_ui::type_in(harness, "Quantity", &quantity.to_string());
    click(harness, "Plan");
    harness.run_steps(6);
}

/// Makes a plan for Hobgoblin II, quantity 10, bought on every part and with freight on
/// Jita → Kiainti.
fn buy_list_for(harness: &mut Harness<'_, App>) {
    buy_list_for_quantity(harness, 10);
}

/// Makes a plan for Hobgoblin II, quantity `quantity`, bought on every part and with freight on
/// Jita → Kiainti. The first step builds the construction components at an NPC station; buying
/// Particle Accelerator Unit leaves the six components and the datacores in the buy list.
fn buy_list_for_quantity(harness: &mut Harness<'_, App>, quantity: u32) {
    create_plan(harness, quantity);
    wait_for_row(harness, Card::Parts, "Particle Accelerator Unit");
    build_ui::menu(
        harness,
        Card::Parts,
        "Particle Accelerator Unit",
        &["Buy instead"],
    );
    harness.run_steps(6);
    pick(harness, "Freight", "Jita to Kiainti");
    harness.run_steps(4);
}

/// The Buy list of the complete plan, once the prices are in.
fn complete_list(
    world: &World,
    services: &[(&'static str, RateCard, RouteKind, Option<u32>)],
) -> Harness<'static, App> {
    complete_list_sized(world, services, 1280.0)
}

/// `complete_list` in a window `width` points wide.
fn complete_list_sized(
    world: &World,
    services: &[(&'static str, RateCard, RouteKind, Option<u32>)],
    width: f32,
) -> Harness<'static, App> {
    let env = make_env(services);
    let mut harness = start_sized(&env, world, width);
    harness.run();
    buy_list_for(&mut harness);
    settle(&mut harness, "Updated 4 min ago");
    lock_folders(world).push(env);
    harness
}

fn lock_folders(world: &World) -> MutexGuard<'_, Vec<Env>> {
    world.folders.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A Hobgoblin II × 8 plan saved with the invention skills at 4 and `choice` stored for 2456,
/// then opened again by a new app with the prices already in. The window is taller than the
/// other tests' so the decryptor row, below the two datacores, is in view.
fn invention_list(world: &World, choice: InventionChoice) -> Harness<'static, App> {
    let size = vec2(1280.0, 1000.0);
    let env = make_env(&standard_services());
    let mut harness = start_window(&env, world, size);
    harness.run();
    buy_list_for_quantity(&mut harness, 8);
    settle(&mut harness, "Updated 4 min ago");
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let plan = store.plans().expect("the plans")[0].id;
        for skill in [11453, 11446, 23121] {
            store
                .set_invention_skill(skill, 4)
                .expect("the skill is saved");
        }
        store
            .set_plan_invention(plan, 2456, choice)
            .expect("the choice is saved");
    }
    drop(harness);
    let mut harness = start_window(&env, world, size);
    harness.run();
    settle(&mut harness, "Updated 4 min ago");
    lock_folders(world).push(env);
    harness
}

fn isk(text: &str) -> Money {
    Money::parse_isk(text).expect("a price")
}

/// The Buy list once the prices are in, from a file made `seconds` before the clock's time. The
/// frame it returns waits for the header age `age`.
fn aged_list(world: &World, seconds: i64, age: &str) -> Harness<'static, App> {
    lock(&world.forge).published = NOW - seconds;
    let env = make_env(&standard_services());
    let mut harness = start(&env, world);
    harness.run();
    buy_list_for(&mut harness);
    settle(&mut harness, age);
    lock_folders(world).push(env);
    harness
}

/// The texts on screen with their places.
fn texts(harness: &Harness<'_, App>) -> Vec<(Rect, String)> {
    harness
        .query_all(by().predicate(|node| node.bounding_box().is_some()))
        .filter_map(|node| {
            let inner = node.accesskit_node();
            let text = inner.label().or_else(|| inner.value())?;
            (!text.is_empty()).then(|| (node.rect(), text.clone()))
        })
        .collect()
}

/// The nearest text to the right of `at` on the same row, as a footer or the setup card lays a
/// value out after its label.
fn right_text(harness: &Harness<'_, App>, at: Rect) -> Option<(Rect, String)> {
    texts(harness)
        .into_iter()
        .filter(|(rect, _)| {
            (rect.center().y - at.center().y).abs() < 4.0 && rect.min.x >= at.max.x - 0.5
        })
        .min_by(|a, b| a.0.min.x.total_cmp(&b.0.min.x))
        .filter(|(rect, _)| rect.min.x - at.max.x < 16.0)
}

/// The value rect of the setup card pair labelled `label`.
fn setup_value_rect(harness: &Harness<'_, App>, label: &str) -> Rect {
    let title = harness.get_by_label("Buy list").rect();
    let at = harness
        .query_all_by_label(label)
        .map(|node| node.rect())
        .filter(|rect| rect.max.y < title.min.y)
        .min_by(|a, b| a.center().y.total_cmp(&b.center().y))
        .unwrap_or_else(|| panic!("no setup card label {label:?}"));
    right_text(harness, at)
        .unwrap_or_else(|| panic!("no setup card value beside {label:?}"))
        .0
}

/// The value rect of the footer pair labelled `label`.
fn footer_value_rect(harness: &Harness<'_, App>, label: &str) -> Rect {
    let title = harness.get_by_label("Buy list").rect();
    let at = harness
        .query_all_by_label(label)
        .map(|node| node.rect())
        .filter(|rect| rect.min.y > title.max.y)
        .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .unwrap_or_else(|| panic!("no footer label {label:?}"));
    right_text(harness, at)
        .unwrap_or_else(|| panic!("no footer value beside {label:?}"))
        .0
}

/// The distinct values drawn to the right of `label` in the setup card and the footer.
fn beside(harness: &Harness<'_, App>, label: &str) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for value in build_ui::beside(harness, label) {
        if values.last() != Some(&value) {
            values.push(value);
        }
    }
    values
}

/// The footer value beside `label`.
fn footer_value(harness: &Harness<'_, App>, label: &str) -> String {
    beside(harness, label)
        .last()
        .cloned()
        .unwrap_or_else(|| panic!("no value beside {label:?}"))
}

/// The lines a tooltip at `rect` shows, each line of a multiline tooltip apart.
fn hover_lines(harness: &mut Harness<'_, App>, rect: Rect) -> Vec<String> {
    crate::ui::hover_at(harness, rect.center())
        .into_iter()
        .flat_map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

/// The lines the footer value beside `label` shows on hover.
fn footer_hover_lines(harness: &mut Harness<'_, App>, label: &str) -> Vec<String> {
    let rect = footer_value_rect(harness, label);
    hover_lines(harness, rect)
}

/// The lines the setup card Value beside `label` shows on hover.
fn setup_hover_lines(harness: &mut Harness<'_, App>, label: &str) -> Vec<String> {
    let rect = setup_value_rect(harness, label);
    hover_lines(harness, rect)
}

/// The setup card's Cost hover: its parts and what it leaves out.
fn cost_lines(harness: &mut Harness<'_, App>) -> Vec<String> {
    setup_hover_lines(harness, "Cost")
}

/// The exact cost of the buy list, from the setup card's Cost hover: its To buy part.
fn buy_cost(harness: &mut Harness<'_, App>) -> Money {
    let lines = cost_lines(harness);
    let text = lines
        .iter()
        .find_map(|line| line.strip_prefix("To buy "))
        .unwrap_or_else(|| panic!("no To buy in {lines:?}"));
    Money::parse_isk(text).expect("an ISK amount")
}

/// The rect of the first node labelled `text`.
fn text_rect(harness: &Harness<'_, App>, text: &str) -> Rect {
    harness
        .query_all_by_label(text)
        .next()
        .unwrap_or_else(|| panic!("no node labelled {text:?}"))
        .rect()
}

/// The header cell of the Buy list headed `label`.
fn buy_header(harness: &Harness<'_, App>, label: &str) -> Rect {
    let title = harness.get_by_label("Buy list").rect();
    harness
        .query_all_by_label(label)
        .map(|node| node.rect())
        .filter(|rect| {
            rect.min.x >= title.min.x - 20.0
                && rect.min.y > title.min.y
                && rect.max.y < title.min.y + 100.0
        })
        .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .unwrap_or_else(|| panic!("no Buy list header {label:?}"))
}

/// The lines the last node labelled `label` shows on hover, such as a freight service's
/// contracts in the Freight popover.
fn hover_option_lines(harness: &mut Harness<'_, App>, label: &str) -> Vec<String> {
    let at = harness
        .get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no node labelled {label:?}"))
        .rect()
        .center();
    crate::ui::hover_at(harness, at)
        .into_iter()
        .flat_map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

/// Opens the right-click menu of the Buy list row labelled `row` at its Buy cell.
fn open_row_menu(harness: &mut Harness<'_, App>, row: &str) {
    let title = harness.get_by_label("Buy list").rect();
    let header = buy_header(harness, "Buy");
    let at = harness
        .get_all_by_label(row)
        .map(|node| node.rect())
        .filter(|rect| rect.min.x >= title.min.x - 20.0)
        .min_by(|a, b| a.min.x.total_cmp(&b.min.x))
        .unwrap_or_else(|| panic!("no row {row:?} in the Buy list"));
    press(
        harness,
        Pos2::new(header.center().x, at.center().y),
        PointerButton::Secondary,
    );
}

/// Types `text` into the price menu of the Buy list row labelled `row` and presses Enter. An
/// empty text clears the typed price.
fn type_price(harness: &mut Harness<'_, App>, row: &str, text: &str) {
    open_row_menu(harness, row);
    let at = harness
        .query_all(by().predicate(|node| {
            matches!(node.role(), Role::TextInput | Role::MultilineTextInput)
                && node.label().as_deref() == Some("Price")
        }))
        .last()
        .unwrap_or_else(|| panic!("no price field in the menu of {row:?}"))
        .rect()
        .center();
    press(harness, at, PointerButton::Primary);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    if text.is_empty() {
        harness.key_press(Key::Delete);
    } else {
        harness.event(Event::Text(text.to_owned()));
    }
    harness.run_steps(2);
    harness.key_press(Key::Enter);
    harness.run_steps(6);
}

/// Pastes `text` into the Stock popover's pasted stock field and closes the popover, which saves
/// it.
fn paste(harness: &mut Harness<'_, App>, text: &str) {
    open_chip(harness, "Stock");
    paste_into(harness, "Paste what you own", text);
    close(harness);
    harness.run_steps(6);
}

/// Checks that the Buy list row labelled `row` shows each of the `expected` cell texts.
fn assert_row(harness: &Harness<'_, App>, row: &str, expected: &[&str]) {
    let got = build_ui::row(harness, Card::Buy, row);
    for text in expected {
        assert!(
            got.iter().any(|cell| cell == text),
            "{row}: no cell {text:?} in {got:?}"
        );
    }
}
