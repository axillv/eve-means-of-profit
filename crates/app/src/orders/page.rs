//! The Orders page: the fee bill over the Wallet journal and the open orders table with how each
//! order stands against its market.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, Context, Id, Label, Layout, Rect, RichText, Sense, TextStyle, Ui, UiBuilder,
    vec2,
};
use mop_core::fees::relist_fee as compute_relist_fee;
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_sde::RouteKind;
use mop_sde::Sde;
use mop_sde::map::StarMap;
use mop_store::FeeSettings;
use mop_store::hubs::Hub;

use crate::Shared;
use crate::build::state::type_name;
use crate::characters::{self, short_names};
use crate::empty;
use crate::kit::cards::{Setup, setup_card_with_hover, table_card};
use crate::kit::character_filter::{self, Entry as FilterEntry, Pick};
use crate::kit::controls;
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, Header, Pair, ValueTone};
use crate::kit::marks;
use crate::kit::notes;
use crate::kit::numbers;
use crate::kit::one_of::one_of;
use crate::markets::books::{broker_percent, buy_broker, sell_broker};
use crate::markets::{freight, short_station};
use crate::orders::books::{self, Loaded, Request, Wanted};
use crate::orders::compare::{self, Compared, Order as CmpOrder, Standing};
use crate::orders::fee_bill::{self, FeeBill};
use crate::orders::kept;
use crate::orders::rows::utc_text;
use crate::orders::view::{self, Filter, Line};
use crate::rail::Page;
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, Direction as SortDirection, Row};
use crate::theme::{Style, height, space, text};
use crate::wallet::data::{self, History, Listed};
use crate::wallet::model::Period;
use crate::wallet::page::cut_cell;

/// The table's name for its saved hidden columns and the Columns menu.
const TABLE: &str = "orders";
/// The setting holding the ticked characters of the Orders page.
const CHARACTERS_SETTING: &str = "orders.characters";
/// The setting holding the period of the fee bill.
const PERIOD_SETTING: &str = "orders.period";
/// The setting holding the segment filter of the table.
const FILTER_SETTING: &str = "orders.filter";
/// The setting holding each character's Advanced Broker Relations level.
const RELIST_SETTING: &str = "orders.relist_levels";
/// The salt of the character filter's popover.
const CHARACTERS_SALT: &str = "orders-characters";
/// The line shown when the wallet history read failed.
const HISTORY_LOAD_ERROR: &str = "Wallet history failed to load.";
/// The line shown when the order books read failed.
const BOOKS_LOAD_ERROR: &str = "Order books failed to load.";
/// Seconds in one day.
const ONE_DAY: i64 = 86_400;
/// The room the Corp tag and its gap take beside an item name, in points.
const CORP_ROOM: f32 = 48.0;
/// How many skipped items a notice names before counting the rest.
const NOTICE_ITEMS: usize = 3;

/// Where an update the player asked for stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum UpdateState {
    #[default]
    Idle,
    /// The characters are being refreshed; the book update waits for that to end.
    WaitingRefresh,
    /// The order books are being read on the worker.
    UpdatingBooks,
}

/// Which of the page's two reads failed last. Each has its own line with its own Retry.
#[derive(Debug, Default)]
struct Failed {
    history: bool,
    books: bool,
}

/// The characters, revisions and import count the held history was read for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadKey {
    listed: Vec<Listed>,
    revisions: Vec<(u64, u64)>,
    imports: u64,
}

/// What the order books held were loaded for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BooksKey {
    keys: BTreeSet<(u32, TypeId)>,
    revision: u64,
    generation: u64,
}

/// What the fee bill was worked out for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BillKey {
    characters: Vec<(u64, u64)>,
    history: u64,
    pick: Pick,
    period: Period,
    minute: i64,
}

/// What the names and jumps kept for the lines were read for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FactsKey {
    /// The store's changes: a structure name typed in Settings is one.
    hubs: u64,
    characters: Vec<(u64, u64)>,
    loaded: bool,
    sde: bool,
    star: u64,
}

/// What the lines were compared for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LinesKey {
    facts: FactsKey,
    history: u64,
    pick: Pick,
    books: u64,
    hubs: u64,
    relist: u64,
    minute: i64,
}

/// What the shown rows were built for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RowsKey {
    lines: u64,
    filter: Filter,
    hidden: u64,
    sep: Separators,
}

/// A place's system and full name.
type PlaceFacts = (Option<u32>, String);

/// The names and jumps the lines need, read once and kept, so that working the lines out again
/// each minute asks neither the game data nor the map.
#[derive(Debug, Default)]
struct Facts {
    items: BTreeMap<TypeId, String>,
    places: BTreeMap<i64, PlaceFacts>,
    /// Each system's name and region name.
    systems: BTreeMap<u32, Option<(String, String)>>,
    jumps: RefCell<BTreeMap<(u32, u32), Option<u32>>>,
}

impl Facts {
    fn item(&mut self, cx: &mut Shared, type_id: TypeId) -> String {
        if let Some(name) = self.items.get(&type_id) {
            return name.clone();
        }
        let name = type_name(type_id, cx.sde.as_ref(), &mut cx.notices);
        self.items.insert(type_id, name.clone());
        name
    }

    fn place(&mut self, cx: &Shared, id: i64) -> PlaceFacts {
        if let Some(place) = self.places.get(&id) {
            return place.clone();
        }
        let sde = cx.sde.as_ref();
        let place = (
            freight::place_system(id, sde, &cx.session),
            cx.session.place_label(id, sde),
        );
        self.places.insert(id, place.clone());
        place
    }

    fn system(&mut self, cx: &Shared, id: u32) -> Option<(String, String)> {
        if let Some(system) = self.systems.get(&id) {
            return system.clone();
        }
        let system = cx
            .sde
            .as_ref()
            .and_then(|sde| sde.system(id).ok().flatten())
            .map(|system| (system.name, system.region_name));
        self.systems.insert(id, system.clone());
        system
    }

    fn jumps(&self, star: Option<&StarMap>, from: u32, to: u32) -> Option<u32> {
        let star = star?;
        if let Some(held) = self.jumps.borrow().get(&(from, to)) {
            return *held;
        }
        let jumps = star.jumps(from, to, RouteKind::Shortest).ok().flatten();
        self.jumps.borrow_mut().insert((from, to), jumps);
        jumps
    }
}

/// Raises a counter of reads, builds or changes. It rises by one a time, far from the top of u64.
fn bump(count: &mut u64) {
    *count = count.saturating_add(1);
}

/// Everything the Orders page holds between frames.
pub struct OrdersPage {
    started: bool,
    pick: Pick,
    period: Period,
    filter: Filter,
    hidden: Vec<String>,
    hidden_seq: u64,
    relist_levels: BTreeMap<u64, u8>,
    relist_seq: u64,
    period_open: bool,
    period_rect: Option<Rect>,
    frame: Option<u64>,
    read_key: Option<ReadKey>,
    history_rx: Option<Receiver<Result<History, String>>>,
    history: Option<History>,
    history_seq: u64,
    failed: Failed,
    star: Option<StarMap>,
    star_rx: Option<Receiver<Result<StarMap, String>>>,
    star_tried: bool,
    star_seq: u64,
    hubs: Vec<Hub>,
    fees: FeeSettings,
    hub_revision: Option<u64>,
    hubs_seq: u64,
    books: Option<Loaded>,
    books_rx: Option<Receiver<Result<Loaded, String>>>,
    books_key: Option<BooksKey>,
    books_job_key: Option<BooksKey>,
    books_generation: u64,
    books_seq: u64,
    update: UpdateState,
    books_update_rx: Option<Receiver<Result<books::Outcome, String>>>,
    bill_key: Option<BillKey>,
    facts: Facts,
    lines_key: Option<LinesKey>,
    lines_seq: u64,
    rows_key: Option<RowsKey>,
    bill: Option<FeeBill>,
    lines: Vec<Line>,
    rows: Vec<Row>,
    counts: view::Counts,
    sums: view::Sums,
    /// How many times the lines were compared.
    pub builds: u64,
    /// How many times the fee bill was worked out.
    pub bill_builds: u64,
    /// How many history reads were started.
    pub history_reads: u64,
    /// How many order-book loads were started.
    pub books_reads: u64,
    /// How many star map loads were started.
    pub star_reads: u64,
    /// How many book updates were started.
    pub update_jobs: u64,
}

impl Default for OrdersPage {
    fn default() -> Self {
        Self {
            started: false,
            pick: Pick::All,
            period: Period::Month,
            filter: Filter::All,
            hidden: Vec::new(),
            hidden_seq: 0,
            relist_levels: BTreeMap::new(),
            relist_seq: 0,
            period_open: false,
            period_rect: None,
            frame: None,
            read_key: None,
            history_rx: None,
            history: None,
            history_seq: 0,
            failed: Failed::default(),
            star: None,
            star_rx: None,
            star_tried: false,
            star_seq: 0,
            hubs: Vec::new(),
            fees: FeeSettings::default(),
            hub_revision: None,
            hubs_seq: 0,
            books: None,
            books_rx: None,
            books_key: None,
            books_job_key: None,
            books_generation: 0,
            books_seq: 0,
            update: UpdateState::Idle,
            books_update_rx: None,
            bill_key: None,
            facts: Facts::default(),
            lines_key: None,
            lines_seq: 0,
            rows_key: None,
            bill: None,
            lines: Vec::new(),
            rows: Vec::new(),
            counts: view::Counts::default(),
            sums: view::Sums::default(),
            builds: 0,
            bill_builds: 0,
            history_reads: 0,
            books_reads: 0,
            star_reads: 0,
            update_jobs: 0,
        }
    }
}

impl OrdersPage {
    /// Whether a read or an update of this page is still running.
    pub fn reading(&self) -> bool {
        self.history_rx.is_some()
            || self.star_rx.is_some()
            || self.books_rx.is_some()
            || self.update != UpdateState::Idle
    }
}

/// Draws the Orders page: header, fee bill, error lines and the open orders card.
pub fn show(ui: &mut Ui, cx: &mut Shared, page: &mut OrdersPage) {
    let ctx = ui.ctx().clone();
    if !page.started {
        page.started = true;
        read_settings(cx, page);
    }
    let now = (cx.clock)();
    let frame = ctx.cumulative_frame_nr();
    if page
        .frame
        .is_some_and(|last| frame > last.saturating_add(1))
    {
        page.period_open = false;
        page.period_rect = None;
    }
    page.frame = Some(frame);
    drain_history(page, cx);
    drain_star(page, cx);
    drain_books(page, cx);
    let listed = data::listed(&cx.session);
    let imports = characters::wallet_imports(&ctx);
    let key = read_key(cx, &listed, imports);
    if page.history_rx.is_none() && page.read_key.as_ref() != Some(&key) {
        start_history_read(page, cx, &ctx, &listed, key, now);
    }
    refresh_hubs(cx, page);
    start_star(page, cx, &ctx);
    let sep = numbers::style(&ctx).separators;
    let keys = needed_books(cx, page, now);
    refresh_books(page, cx, &ctx, keys, now);
    refresh_bill(page, cx, now);
    refresh_lines(page, cx, now);
    refresh_rows(page, now, sep);
    draw(ui, cx, page, &listed, now, sep);
}

fn read_settings(cx: &mut Shared, page: &mut OrdersPage) {
    match cx.store.setting(CHARACTERS_SETTING) {
        Ok(Some(text)) => page.pick = Pick::from_text(&text),
        Ok(None) => {}
        Err(error) => notice_setting_read(cx, &error),
    }
    match cx.store.setting(PERIOD_SETTING) {
        Ok(Some(code)) => {
            if let Some(period) = Period::from_code(&code) {
                page.period = period;
            }
        }
        Ok(None) => {}
        Err(error) => notice_setting_read(cx, &error),
    }
    match cx.store.setting(FILTER_SETTING) {
        Ok(Some(code)) => {
            if let Some(filter) = Filter::from_code(&code) {
                page.filter = filter;
            }
        }
        Ok(None) => {}
        Err(error) => notice_setting_read(cx, &error),
    }
    match cx.store.setting(&format!("columns.{TABLE}")) {
        Ok(Some(text)) => page.hidden = crate::table::hidden_from_text(&text),
        Ok(None) => {}
        Err(error) => notice_setting_read(cx, &error),
    }
    match cx.store.setting(RELIST_SETTING) {
        Ok(Some(text)) => page.relist_levels = parse_levels(&text),
        Ok(None) => {}
        Err(error) => notice_setting_read(cx, &error),
    }
}

fn notice_setting_read(cx: &mut Shared, error: &impl std::fmt::Display) {
    cx.notices.push(Notice::error(format!(
        "Could not read the settings: {error}"
    )));
}

fn save_setting(cx: &mut Shared, page: &mut OrdersPage, key: &str, value: &str) {
    if let Err(error) = cx.store.set_setting(key, value) {
        cx.notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
    after_own_save(cx, page);
}

/// A save the page itself made does not need the hubs or the books read again.
fn after_own_save(cx: &Shared, page: &mut OrdersPage) {
    let revision = cx.store.revision();
    if let Some(key) = page.books_key.as_mut() {
        key.revision = revision;
    }
    if let Some(key) = page.books_job_key.as_mut() {
        key.revision = revision;
    }
    page.hub_revision = Some(revision);
}

fn parse_levels(text: &str) -> BTreeMap<u64, u8> {
    let mut levels = BTreeMap::new();
    for part in text.split(',') {
        let Some((id, level)) = part.split_once(':') else {
            continue;
        };
        let (Ok(id), Ok(level)) = (id.parse::<u64>(), level.parse::<u8>()) else {
            continue;
        };
        levels.insert(id, level);
    }
    levels
}

fn levels_text(levels: &BTreeMap<u64, u8>) -> String {
    levels
        .iter()
        .map(|(id, level)| format!("{id}:{level}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn read_key(cx: &Shared, listed: &[Listed], imports: u64) -> ReadKey {
    ReadKey {
        listed: listed.to_vec(),
        revisions: listed
            .iter()
            .map(|character| (character.id, cx.session.revision(character.id)))
            .collect(),
        imports,
    }
}

fn start_history_read(
    page: &mut OrdersPage,
    cx: &mut Shared,
    ctx: &Context,
    listed: &[Listed],
    key: ReadKey,
    now: i64,
) {
    let user_db = cx.data_dir.join(crate::USER_DB);
    let characters = listed.to_vec();
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let job = Box::new(move || {
        let result = data::read_history(&user_db, now, &characters);
        drop(tx.send(result));
        repaint.request_repaint();
    });
    page.read_key = Some(key);
    bump(&mut page.history_reads);
    if cx.worker.run(job) {
        page.history_rx = Some(rx);
    } else {
        page.failed.history = true;
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn drain_history(page: &mut OrdersPage, cx: &mut Shared) {
    let received = match page.history_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(String::new()),
        },
        None => return,
    };
    page.history_rx = None;
    match received {
        Ok(history) => {
            page.history = Some(history);
            bump(&mut page.history_seq);
            page.failed.history = false;
        }
        Err(error) => {
            page.failed.history = true;
            if error.is_empty() {
                cx.notices.push(Notice::error(
                    "The background worker has stopped. Restart the app.",
                ));
            }
        }
    }
}

fn refresh_hubs(cx: &mut Shared, page: &mut OrdersPage) {
    let revision = cx.store.revision();
    if page.hub_revision == Some(revision) {
        return;
    }
    page.hub_revision = Some(revision);
    let hubs = match cx.store.hubs() {
        Ok(hubs) => hubs,
        Err(error) => {
            cx.notices
                .push(Notice::error(format!("Could not read the hubs: {error}")));
            return;
        }
    };
    let fees = match cx.store.fee_settings() {
        Ok(fees) => fees,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the fee settings: {error}"
            )));
            return;
        }
    };
    page.hubs = hubs;
    page.fees = fees;
    bump(&mut page.hubs_seq);
}

fn start_star(page: &mut OrdersPage, cx: &mut Shared, ctx: &Context) {
    if page.star_tried || page.star_rx.is_some() || cx.sde.is_none() {
        return;
    }
    page.star_tried = true;
    let data_dir = cx.data_dir.clone();
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let job = Box::new(move || {
        let result = Sde::open(&data_dir.join(crate::SDE_DB))
            .and_then(|sde| sde.star_map())
            .map_err(|error| format!("Could not load the star map: {error}"));
        drop(tx.send(result));
        repaint.request_repaint();
    });
    bump(&mut page.star_reads);
    if cx.worker.run(job) {
        page.star_rx = Some(rx);
    } else {
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn drain_star(page: &mut OrdersPage, cx: &mut Shared) {
    let received = match page.star_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The star map load stopped.".to_owned()),
        },
        None => return,
    };
    page.star_rx = None;
    match received {
        Ok(map) => {
            page.star = Some(map);
            bump(&mut page.star_seq);
        }
        Err(error) => cx.notices.push(Notice::error(error)),
    }
}

fn needed_books(cx: &Shared, page: &OrdersPage, now: i64) -> BTreeSet<(u32, TypeId)> {
    let mut keys = BTreeSet::new();
    for character in cx.session.characters() {
        if !page.pick.holds(character.id) {
            continue;
        }
        let Some(fetched) = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.orders.as_ref())
        else {
            continue;
        };
        for order in &fetched.data {
            if order.expires > now {
                keys.insert((order.region_id, order.type_id));
            }
        }
    }
    keys
}

fn refresh_books(
    page: &mut OrdersPage,
    cx: &mut Shared,
    ctx: &Context,
    keys: BTreeSet<(u32, TypeId)>,
    now: i64,
) {
    if page.books_rx.is_some() {
        return;
    }
    let desired = BooksKey {
        keys,
        revision: cx.store.revision(),
        generation: page.books_generation,
    };
    if page.books_key.as_ref() == Some(&desired) {
        return;
    }
    if desired.keys.is_empty() {
        page.books = Some(Loaded::default());
        page.books_key = Some(desired);
        page.failed.books = false;
        bump(&mut page.books_seq);
        return;
    }
    let keys = desired.keys.clone();
    let books_file = cx.data_dir.join(kept::FILE);
    let user_db = cx.data_dir.join(crate::USER_DB);
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let job = Box::new(move || {
        let result = books::load(&user_db, &books_file, now, &keys);
        drop(tx.send(result));
        repaint.request_repaint();
    });
    page.books_job_key = Some(desired.clone());
    bump(&mut page.books_reads);
    if cx.worker.run(job) {
        page.books_rx = Some(rx);
    } else {
        page.books_job_key = None;
        page.books_key = Some(desired);
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn drain_books(page: &mut OrdersPage, cx: &mut Shared) {
    let received = match page.books_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(String::new()),
        },
        None => return,
    };
    page.books_rx = None;
    let job_key = page.books_job_key.take();
    match received {
        Ok(books) => {
            page.books = Some(books);
            page.books_key = job_key;
            bump(&mut page.books_seq);
            page.failed.books = false;
        }
        Err(error) => {
            page.books_key = job_key;
            page.failed.books = true;
            if error.is_empty() {
                cx.notices.push(Notice::error(
                    "The background worker has stopped. Restart the app.",
                ));
            }
        }
    }
}

fn start_update(page: &mut OrdersPage, cx: &mut Shared, ctx: &Context) {
    if page.update != UpdateState::Idle || characters::refreshing(ctx) {
        return;
    }
    page.update = UpdateState::WaitingRefresh;
    characters::refresh_all(cx, ctx, true);
}

/// Carries a running update on, also while another page is on screen. Called once a frame.
pub fn tick(cx: &mut Shared, ctx: &Context, page: &mut OrdersPage) {
    if page.update != UpdateState::Idle || page.books_update_rx.is_some() {
        let now = (cx.clock)();
        advance_update(page, cx, ctx, now);
    }
}

fn advance_update(page: &mut OrdersPage, cx: &mut Shared, ctx: &Context, now: i64) {
    let received = match page.books_update_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(String::new())),
        },
        None => None,
    };
    if let Some(result) = received {
        page.books_update_rx = None;
        page.update = UpdateState::Idle;
        match result {
            Ok(outcome) => finish_update(page, cx, outcome),
            Err(error) => {
                let message = if error.is_empty() {
                    "The background worker has stopped. Restart the app.".to_owned()
                } else {
                    error
                };
                cx.notices.push(Notice::error(message));
            }
        }
        return;
    }
    if page.update == UpdateState::WaitingRefresh && !characters::refreshing(ctx) {
        start_books_update(page, cx, ctx, now);
    }
}

fn start_books_update(page: &mut OrdersPage, cx: &mut Shared, ctx: &Context, now: i64) {
    let mut wanted = Vec::new();
    let mut characters = Vec::new();
    for character in cx.session.characters() {
        characters.push(character.id);
        let Some(fetched) = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.orders.as_ref())
        else {
            continue;
        };
        for order in &fetched.data {
            if order.expires > now {
                wanted.push(Wanted {
                    type_id: order.type_id,
                    region: order.region_id,
                    location_id: order.location_id,
                    character_id: character.id,
                });
            }
        }
    }
    let request = Request {
        wanted,
        characters,
        now,
        own: placed_orders(cx)
            .iter()
            .filter_map(|(_, _, order)| u64::try_from(order.order_id).ok())
            .collect(),
        books_file: cx.data_dir.join(kept::FILE),
        data_dir: cx.data_dir.clone(),
    };
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let http = std::sync::Arc::clone(&cx.plex_http);
    let eve = cx.session.eve();
    let job = Box::new(move || {
        let result = books::update(&request, http.as_ref(), eve.as_ref());
        drop(tx.send(result));
        repaint.request_repaint();
    });
    bump(&mut page.update_jobs);
    if cx.worker.run(job) {
        page.update = UpdateState::UpdatingBooks;
        page.books_update_rx = Some(rx);
    } else {
        page.update = UpdateState::Idle;
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn finish_update(page: &mut OrdersPage, cx: &mut Shared, outcome: books::Outcome) {
    if !outcome.relist_levels.is_empty() {
        let before = page.relist_levels.clone();
        for (id, level) in outcome.relist_levels {
            page.relist_levels.insert(id, level);
        }
        if page.relist_levels != before {
            bump(&mut page.relist_seq);
        }
        let text = levels_text(&page.relist_levels);
        let saved = if text.is_empty() {
            cx.store.clear_setting(RELIST_SETTING)
        } else {
            cx.store.set_setting(RELIST_SETTING, &text)
        };
        if let Err(error) = saved {
            cx.notices.push(Notice::error(format!(
                "Could not save the settings: {error}"
            )));
        }
        // Not marked as the page's own save: this can run off screen, where the player may have
        // changed a hub or a name since the page last looked.
    }
    for id in outcome.refused {
        let name = cx.session.place_label(id, cx.sde.as_ref());
        cx.notices.push(Notice::info(format!(
            "None of your characters can read the market at {name}."
        )));
    }
    if let Some(message) = outcome.stopped {
        cx.notices.push(Notice::error(message));
    } else if let Some(text) = skipped_notice(cx, &outcome.skipped) {
        cx.notices.push(Notice::info(text));
    }
    // The update wrote books through its own store, so the held books are read again.
    bump(&mut page.books_generation);
    page.books_key = None;
}

fn skipped_notice(cx: &Shared, skipped: &BTreeSet<TypeId>) -> Option<String> {
    if skipped.is_empty() {
        return None;
    }
    let names: Vec<String> = skipped
        .iter()
        .map(|&type_id| item_name(cx, type_id))
        .collect();
    let count = names.len();
    if count == 1 {
        let name = names.first()?;
        return Some(format!("1 item not updated: {name}."));
    }
    if count > NOTICE_ITEMS {
        let rest = count.checked_sub(NOTICE_ITEMS)?;
        let shown = names.get(..NOTICE_ITEMS)?.join(", ");
        return Some(format!(
            "{count} items not updated: {shown} and {rest} more."
        ));
    }
    Some(format!("{count} items not updated: {}.", names.join(", ")))
}

fn item_name(cx: &Shared, type_id: TypeId) -> String {
    cx.sde
        .as_ref()
        .and_then(|sde| sde.item(type_id).ok().flatten())
        .map_or_else(|| format!("type {type_id}"), |item| item.name)
}

fn character_revisions(cx: &Shared) -> Vec<(u64, u64)> {
    cx.session
        .characters()
        .iter()
        .map(|character| (character.id, cx.session.revision(character.id)))
        .collect()
}

fn refresh_bill(page: &mut OrdersPage, cx: &mut Shared, now: i64) {
    let key = BillKey {
        characters: character_revisions(cx),
        history: page.history_seq,
        pick: page.pick.clone(),
        period: page.period,
        minute: now.div_euclid(60),
    };
    if page.bill_key.as_ref() == Some(&key) {
        return;
    }
    page.bill_key = Some(key);
    bump(&mut page.bill_builds);
    let bill = match page.history.as_ref() {
        Some(history) => {
            let balances: BTreeMap<u64, Money> = cx
                .session
                .characters()
                .iter()
                .filter_map(|character| {
                    let wallet = cx.session.character_data(character.id)?.wallet.as_ref()?;
                    Some((character.id, wallet.data))
                })
                .collect();
            match fee_bill::build(history, &page.pick, page.period, now, &balances) {
                Ok(bill) => Some(bill),
                Err(_error) => {
                    cx.notices.push(Notice::error(
                        "Could not work out the fee bill: an amount is out of range.",
                    ));
                    None
                }
            }
        }
        None => None,
    };
    page.bill = bill;
}

fn refresh_lines(page: &mut OrdersPage, cx: &mut Shared, now: i64) {
    let key = LinesKey {
        facts: FactsKey {
            hubs: page.hubs_seq,
            characters: character_revisions(cx),
            loaded: cx.session.loaded(),
            sde: cx.sde.is_some(),
            star: page.star_seq,
        },
        history: page.history_seq,
        pick: page.pick.clone(),
        books: page.books_seq,
        hubs: page.hubs_seq,
        relist: page.relist_seq,
        minute: now.div_euclid(60),
    };
    if page.lines_key.as_ref() == Some(&key) {
        return;
    }
    let held = page.lines_key.as_ref().map(|held| &held.facts);
    if held != Some(&key.facts) {
        // Only another map changes how far two systems are apart, and that is the slow part.
        let same_map = held.is_some_and(|held| held.star == key.facts.star);
        let jumps = same_map.then(|| std::mem::take(&mut page.facts.jumps));
        page.facts = Facts {
            jumps: jumps.unwrap_or_default(),
            ..Facts::default()
        };
    }
    page.lines_key = Some(key);
    bump(&mut page.builds);
    let mut lines = build_lines(page, cx, now);
    view::sort_lines(&mut lines);
    page.counts = view::counts(&lines);
    page.lines = lines;
    bump(&mut page.lines_seq);
}

fn refresh_rows(page: &mut OrdersPage, now: i64, sep: Separators) {
    let key = RowsKey {
        lines: page.lines_seq,
        filter: page.filter,
        hidden: page.hidden_seq,
        sep,
    };
    if page.rows_key.as_ref() == Some(&key) {
        return;
    }
    page.rows_key = Some(key);
    let visible: Vec<Column> = view::columns(0.0)
        .into_iter()
        .filter(|column| !page.hidden.iter().any(|id| id == column.id))
        .collect();
    let shown = view::shown(&page.lines, page.filter);
    let sums = view::sums(&shown);
    let rows = shown
        .into_iter()
        .map(|line| Row {
            key: line.order_id.cast_unsigned(),
            depth: 0,
            cells: view::cells_for(line, now, sep, &visible),
        })
        .collect();
    page.sums = sums;
    page.rows = rows;
}

/// An order with the character that placed it.
type Placed = (u64, String, mop_esi::character_data::Order);

/// Every order of every login character. The player's own orders are never rivals, also those of
/// a character that is not ticked.
fn placed_orders(cx: &Shared) -> Vec<Placed> {
    let mut placed = Vec::new();
    for character in cx.session.characters() {
        let Some(fetched) = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.orders.as_ref())
        else {
            continue;
        };
        for order in &fetched.data {
            placed.push((character.id, character.name.clone(), order.clone()));
        }
    }
    placed
}

/// Every order the characters are known to have placed. A saved book can still hold one that has
/// sold out or was cancelled since, and that one is no rival either.
fn placed_before(history: Option<&History>) -> impl Iterator<Item = i64> {
    history
        .into_iter()
        .flat_map(|history| &history.characters)
        .flat_map(|character| &character.placements)
        .map(|placement| placement.order_id)
}

/// The hub that lists at the station, else buys there: only these set the broker fee.
fn broker_hub(hubs: &[Hub], sell: bool, station: i64) -> Option<&Hub> {
    hubs.iter().find(|hub| {
        if sell {
            hub.to_station == station && hub.sell_structure_fee.is_some()
        } else {
            hub.from_station == station && hub.buy_structure_fee.is_some()
        }
    })
}

/// The fee profile of an order's character at its station. An NPC station uses the station's
/// owner corporation and faction; a structure keeps the structure's broker fee and the typed
/// broker fields, with only Accounting taken from the character.
fn resolved_fees(
    cx: &mut Shared,
    cache: &mut BTreeMap<(u64, i64), FeeSettings>,
    typed: &FeeSettings,
    character_id: u64,
    location_id: i64,
) -> FeeSettings {
    if let Some(settings) = cache.get(&(character_id, location_id)) {
        return *settings;
    }
    let structure = location_id >= FIRST_STRUCTURE_ID;
    let (owner, faction) = if structure {
        (0, None)
    } else {
        cx.sde
            .as_ref()
            .and_then(|sde| sde.station(location_id).ok().flatten())
            .map_or((0, None), |station| (station.owner_id, station.faction_id))
    };
    let settings = match cx.store.fees_for_character(character_id, owner, faction) {
        Ok(resolved) if structure => FeeSettings {
            accounting: resolved.settings.accounting,
            broker_relations: typed.broker_relations,
            faction_standing: typed.faction_standing,
            corporation_standing: typed.corporation_standing,
            broker_override: typed.broker_override,
        },
        Ok(resolved) => resolved.settings,
        Err(error) => {
            cx.notices
                .push(Notice::error(format!("Could not read the fees: {error}")));
            *typed
        }
    };
    cache.insert((character_id, location_id), settings);
    settings
}

fn build_lines(page: &mut OrdersPage, cx: &mut Shared, now: i64) -> Vec<Line> {
    let facts = &mut page.facts;
    let (hubs, fees, relist_levels) = (&page.hubs, &page.fees, &page.relist_levels);
    let (books, star) = (page.books.as_ref(), page.star.as_ref());
    let mut fee_cache = BTreeMap::new();
    let placed = placed_orders(cx);
    let own: BTreeSet<u64> = placed
        .iter()
        .map(|(_, _, order)| order.order_id)
        .chain(placed_before(page.history.as_ref()))
        .filter_map(|id| u64::try_from(id).ok())
        .chain(
            books
                .into_iter()
                .flat_map(|loaded| loaded.own.iter().copied()),
        )
        .collect();
    let mut lines = Vec::new();
    for (character_id, character, order) in placed {
        if !page.pick.holds(character_id) {
            continue;
        }
        let sell = !order.is_buy;
        let (system, full) = facts.place(cx, order.location_id);
        // A hub is named after the station it sells at; the one it buys from keeps its own name.
        let place = hubs
            .iter()
            .find(|hub| hub.to_station == order.location_id)
            .map_or_else(|| short_station(&full), |hub| hub.name.clone());
        let item = facts.item(cx, order.type_id);
        let asked = CmpOrder {
            order_id: order.order_id,
            type_id: order.type_id,
            sell,
            price: order.price,
            left: order.volume_remain,
            location_id: order.location_id,
            region: order.region_id,
            system,
            expires: order.expires,
        };
        let book = books
            .and_then(|loaded| loaded.books.get(&(order.region_id, order.type_id)))
            .and_then(|held| compare::book_for(held, order.location_id));
        let reach = compare::reach_of(sell, order.location_id, hubs);
        let jumps = |from: u32, to: u32| facts.jumps(star, from, to);
        let compared = match compare::compare(&asked, book, reach, &own, &jumps, now) {
            Ok(compared) => compared,
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Could not compare the order of {item}: {error}"
                )));
                unread_comparison()
            }
        };
        let hub = broker_hub(hubs, sell, order.location_id);
        let order_fees = resolved_fees(cx, &mut fee_cache, fees, character_id, order.location_id);
        let broker = if sell {
            sell_broker(hub, order.location_id, &order_fees)
        } else {
            buy_broker(hub, order.location_id, &order_fees)
        };
        let broker_rate = broker_percent(broker);
        // A fee out of range shows as a dash.
        let relist_fee = compared
            .first_place
            .zip(relist_levels.get(&character_id).copied())
            .and_then(|(first, level)| {
                let old = order.price.checked_mul_qty(order.volume_remain)?;
                let new = first.checked_mul_qty(order.volume_remain)?;
                compute_relist_fee(old, new, broker, level).ok()
            });
        let near_system = compared
            .near
            .and_then(|near| facts.system(cx, near.system))
            .map(|(name, _region)| name);
        let region_name = system
            .and_then(|system| facts.system(cx, system))
            .map(|(_name, region)| region);
        lines.push(Line {
            order_id: order.order_id,
            type_id: order.type_id,
            sell,
            corporation: order.is_corporation,
            item,
            character_id,
            character,
            place,
            place_full: full,
            price: order.price,
            left: order.volume_remain,
            total: order.volume_total,
            issued: order.issued,
            expires: order.expires,
            escrow: order.escrow,
            compared,
            broker_rate: Some(broker_rate),
            relist_fee,
            near_system,
            region_name,
        });
    }
    lines
}

fn unread_comparison() -> Compared {
    Compared {
        standing: Standing::Unread,
        best: None,
        market_best: None,
        gap: None,
        position: None,
        units_ahead: None,
        first_place: None,
        near: None,
        read_at: None,
    }
}

fn age_text(cx: &Shared, page: &OrdersPage, now: i64) -> (String, bool) {
    let mut oldest: Option<i64> = None;
    for character in cx.session.characters() {
        if !page.pick.holds(character.id) {
            continue;
        }
        let at = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.orders.as_ref())
            .map(|fetched| fetched.fetched_at);
        if let Some(at) = at {
            oldest = Some(oldest.map_or(at, |held| held.min(at)));
        }
    }
    let Some(at) = oldest else {
        return ("Not updated yet".to_owned(), false);
    };
    let age = now.saturating_sub(at).max(0);
    let stale = age > ONE_DAY;
    let ago = if age < 60 {
        "just now".to_owned()
    } else if age < 3_600 {
        format!("{} min ago", age.div_euclid(60))
    } else if age < ONE_DAY {
        format!("{} h ago", age.div_euclid(3_600))
    } else {
        let days = age.div_euclid(ONE_DAY);
        if days == 1 {
            "1 day ago".to_owned()
        } else {
            format!("{days} days ago")
        }
    };
    (format!("Updated {ago}"), stale)
}

fn orders_fetched(cx: &Shared) -> bool {
    cx.session.characters().iter().any(|character| {
        cx.session
            .character_data(character.id)
            .and_then(|data| data.orders.as_ref())
            .is_some()
    })
}

fn title(ui: &mut Ui, style: &Style, words: &str) {
    ui.label(
        RichText::new(words)
            .font(text::TITLE.font())
            .color(style.text),
    );
}

fn draw(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &mut OrdersPage,
    listed: &[Listed],
    now: i64,
    sep: Separators,
) {
    let style = cx.style;
    let ctx = ui.ctx().clone();
    let (age_words, stale) = age_text(cx, page, now);
    let refreshing = characters::refreshing(&ctx);
    let updating = page.update != UpdateState::Idle;
    let action_label = if updating || refreshing {
        "Updating…"
    } else {
        "Update"
    };
    let clicked = frame::page_header(
        ui,
        &style,
        Header {
            title: "Orders",
            age: Some(&age_words),
            age_stale: stale,
            age_hover: None,
            action: Some(action_label),
        },
        |_| {},
    );
    let mut update = clicked && !updating && !refreshing;
    if listed.is_empty() {
        let mut add_character = false;
        table_card(
            ui,
            &style,
            |ui| title(ui, &style, "Open orders"),
            |_| {},
            |ui| {
                add_character =
                    notes::empty(ui, &style, "No characters yet.", Some("Add character"));
            },
        );
        if add_character {
            empty::request(&ctx, Page::Characters);
        }
        if update {
            start_update(page, cx, &ctx);
        }
        return;
    }
    draw_setup(ui, cx, page, listed, now, sep);
    if page.failed.history && notes::error_line(ui, &style, HISTORY_LOAD_ERROR) {
        page.failed.history = false;
        page.read_key = None;
    }
    if page.failed.books && notes::error_line(ui, &style, BOOKS_LOAD_ERROR) {
        page.failed.books = false;
        page.books_key = None;
    }
    ui.add_space(space::M);
    if draw_table(ui, cx, page, now, sep) {
        update = true;
    }
    if update {
        start_update(page, cx, &ctx);
    }
}

/// One row of the setup card: each number in the short form, or a dash while unknown.
fn bill_value(value: Option<Money>, sep: Separators) -> String {
    value.map_or_else(|| fmt::MISSING.to_owned(), |amount| fmt::short(amount, sep))
}

fn share_text(tenths: i64) -> String {
    let value = i128::from(tenths);
    let sign = if value < 0 { "−" } else { "" };
    let magnitude = value.unsigned_abs();
    format!(
        "{sign}{}.{}%",
        magnitude.div_euclid(10),
        magnitude.rem_euclid(10)
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "one setup card: the numbers, the filter entries and both chips"
)]
fn draw_setup(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &mut OrdersPage,
    listed: &[Listed],
    now: i64,
    sep: Separators,
) {
    let style = cx.style;
    let (sales, broker, tax, total, share) = match page.bill.as_ref() {
        Some(bill) => (
            fmt::short(bill.sales, sep),
            fmt::short(bill.broker, sep),
            fmt::short(bill.tax, sep),
            fmt::short(bill.total, sep),
            bill.share_tenths
                .map_or_else(|| fmt::MISSING.to_owned(), share_text),
        ),
        None => (
            bill_value(None, sep),
            bill_value(None, sep),
            bill_value(None, sep),
            bill_value(None, sep),
            fmt::MISSING.to_owned(),
        ),
    };
    let pairs = [
        Pair {
            label: "Sales",
            value: &sales,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Broker and relist",
            value: &broker,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Sales tax",
            value: &tax,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Total",
            value: &total,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Of sales",
            value: &share,
            tone: ValueTone::Plain,
        },
    ];
    let names: Vec<(u64, String)> = match page.history.as_ref() {
        Some(history) => history
            .characters
            .iter()
            .map(|character| (character.id, character.name.clone()))
            .collect(),
        None => listed
            .iter()
            .map(|character| (character.id, character.name.clone()))
            .collect(),
    };
    let entries: Vec<FilterEntry<'_>> = names
        .iter()
        .map(|(id, name)| FilterEntry {
            id: *id,
            name: name.as_str(),
            value: None,
        })
        .collect();
    let period_options: Vec<(Period, &str)> = Period::ALL
        .into_iter()
        .map(|period| (period, period.label()))
        .collect();
    let pick = page.pick.clone();
    let period = page.period;
    let mut open_period = page.period_open;
    let mut period_rect = page.period_rect;
    let mut new_pick = None;
    let mut new_period = None;
    {
        let bill = page.bill.as_ref();
        let hover = bill
            .map(|bill| move |ui: &mut Ui| view::fee_receipt(ui, &style, bill, period, now, sep));
        let hover_ref: Option<&dyn Fn(&mut Ui)> =
            hover.as_ref().map(|hover| -> &dyn Fn(&mut Ui) { hover });
        setup_card_with_hover(
            ui,
            &style,
            Setup {
                name: "Fee bill",
                from: None,
                numbers: &pairs,
                button: None,
            },
            hover_ref,
            |ui| {
                if let Some(picked) = character_filter::character_filter(
                    ui,
                    &style,
                    CHARACTERS_SALT,
                    &pick,
                    &entries,
                    None,
                ) {
                    new_pick = Some(picked);
                }
                if let Some(picked) = one_of(
                    ui,
                    &style,
                    "orders one of",
                    "Period",
                    period.label(),
                    &period_options,
                    &mut open_period,
                    &mut period_rect,
                    false,
                    None,
                ) {
                    new_period = Some(picked);
                }
            },
        );
    }
    page.period_open = open_period;
    page.period_rect = period_rect;
    if let Some(picked) = new_pick {
        page.pick = picked;
        let text = page.pick.to_text();
        save_setting(cx, page, CHARACTERS_SETTING, &text);
    }
    if let Some(picked) = new_period {
        page.period = picked;
        save_setting(cx, page, PERIOD_SETTING, picked.code());
    }
}

/// The Left cell as one text: what is left in the text colour, and the total after it in grey.
fn left_text(words: &str, style: &Style) -> LayoutJob {
    let split = words.find(" / ").unwrap_or(words.len());
    let (left, total) = words.split_at(split);
    let mut job = LayoutJob::default();
    for (part, color) in [(left, style.text), (total, style.mute)] {
        job.append(part, 0.0, TextFormat::simple(text::BODY.font(), color));
    }
    job
}

fn filter_index(filter: Filter) -> usize {
    match filter {
        Filter::All => 0,
        Filter::Sell => 1,
        Filter::Buy => 2,
        Filter::Behind => 3,
    }
}

fn filter_from_index(index: usize) -> Option<Filter> {
    [Filter::All, Filter::Sell, Filter::Buy, Filter::Behind]
        .get(index)
        .copied()
}

/// Draws the open orders card and returns whether its empty-card Update button was clicked.
fn draw_table(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &mut OrdersPage,
    now: i64,
    sep: Separators,
) -> bool {
    let style = cx.style;
    let density = cx.density;
    let fetched = orders_fetched(cx);
    let all_columns = view::columns(0.0);
    let counts = page.counts;
    let filter = page.filter;
    let mut hidden_next = page.hidden.clone();
    let mut new_filter = None;
    let mut update_clicked = false;
    {
        let left = |ui: &mut Ui| title(ui, &style, "Open orders");
        let right = |ui: &mut Ui| {
            if page.lines.is_empty() {
                return;
            }
            let items = [
                ("All", counts.all),
                ("Sell", counts.sell),
                ("Buy", counts.buy),
                ("Behind", counts.behind),
            ];
            if let Some(index) = controls::segments(ui, &style, &items, filter_index(filter)) {
                new_filter = filter_from_index(index);
            }
            ui.menu_button(
                RichText::new("Columns")
                    .font(text::SMALL.font())
                    .color(style.mute),
                |ui| {
                    for column in &all_columns {
                        let mut shown = !hidden_next.iter().any(|id| id.as_str() == column.id);
                        if ui.checkbox(&mut shown, column.label.as_str()).changed() {
                            if shown {
                                hidden_next.retain(|id| id.as_str() != column.id);
                            } else {
                                hidden_next.push(column.id.to_owned());
                            }
                        }
                    }
                },
            );
        };
        table_card(ui, &style, left, right, |ui| {
            if !fetched {
                if notes::empty(ui, &style, "No orders yet.", Some("Update")) {
                    update_clicked = true;
                }
                return;
            }
            if page.lines.is_empty() {
                notes::empty(ui, &style, "No open orders.", None);
                return;
            }
            show_rows(ui, cx, page, &all_columns, density, now, sep);
        });
    }
    if hidden_next != page.hidden {
        page.hidden = hidden_next;
        bump(&mut page.hidden_seq);
        cx.save_hidden_columns(TABLE, &page.hidden);
        after_own_save(cx, page);
    }
    if let Some(picked) = new_filter {
        page.filter = picked;
        save_setting(cx, page, FILTER_SETTING, picked.code());
    }
    update_clicked
}

/// The space a table cell keeps free beside its text, both sides together.
const CELL_SIDES: f32 = 16.0;

/// The shown columns for a table `panel` wide. The Character column fits the longest name of the
/// lines, and the Item column takes what is left.
fn fitted_columns(ui: &Ui, page: &OrdersPage, all_columns: &[Column], panel: f32) -> Vec<Column> {
    let names: BTreeSet<&str> = page
        .lines
        .iter()
        .map(|line| line.character.as_str())
        .collect();
    let font = TextStyle::Body.resolve(ui.style());
    let longest = names
        .into_iter()
        .map(|name| {
            ui.painter()
                .layout_no_wrap(name.to_owned(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
        })
        .fold(0.0, f32::max);
    let fit = |mut column: Column| {
        if column.id == "character" {
            column.width = column.width.max((longest + CELL_SIDES).ceil());
        }
        column
    };
    let shown = |column: &Column| !page.hidden.iter().any(|id| id.as_str() == column.id);
    let fixed: f32 = all_columns
        .iter()
        .filter(|column| column.id != "item" && shown(column))
        .map(|column| fit(column.clone()).width)
        .sum();
    view::columns(panel - fixed)
        .into_iter()
        .filter(shown)
        .map(fit)
        .collect()
}

#[expect(
    clippy::too_many_lines,
    reason = "one table: its columns, cells and footer"
)]
fn show_rows(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &OrdersPage,
    all_columns: &[Column],
    density: mop_store::Density,
    now: i64,
    sep: Separators,
) {
    let style = cx.style;
    let columns = fitted_columns(ui, page, all_columns, ui.available_width());
    let cells_by_key: BTreeMap<u64, &[Cell]> = page
        .rows
        .iter()
        .map(|row| (row.key, row.cells.as_slice()))
        .collect();
    let lines_by_key: BTreeMap<u64, &Line> = page
        .lines
        .iter()
        .map(|line| (line.order_id.cast_unsigned(), line))
        .collect();
    let table_height = (ui.available_height() - (height::CARD_FOOTER + 1.0)).max(0.0);
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
    let start_sort = columns
        .iter()
        .position(|column| column.id == "state")
        .map(|position| (position, SortDirection::Ascending));
    let icon = |key: u64| lines_by_key.get(&key).map(|line| line.type_id);
    let clicked = {
        let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            let Some(line) = lines_by_key.get(&key).copied() else {
                return false;
            };
            let text = cells_by_key
                .get(&key)
                .and_then(|cells| {
                    columns
                        .iter()
                        .position(|shown| shown.id == column)
                        .and_then(|at| cells.get(at))
                })
                .map_or("", |cell| cell.text.as_str());
            match column {
                "item" => {
                    let height = ui.max_rect().height();
                    crate::table::cell_icon(ui, height, line.type_id);
                    let room = ui.available_width();
                    let name_room = if line.corporation {
                        (room - CORP_ROOM).max(0.0)
                    } else {
                        room
                    };
                    ui.scope(|ui| {
                        ui.set_max_width(name_room);
                        let (response, _cut) = cut_cell(ui, &line.item, style.text);
                        response.on_hover_ui(|ui| {
                            view::order_receipt(ui, &style, line, now, sep);
                        });
                    });
                    if line.corporation {
                        marks::tag(ui, &style, "Corp", marks::Tone::Plain);
                    }
                }
                "best" => {
                    let best = line
                        .compared
                        .best
                        .map_or_else(|| fmt::MISSING.to_owned(), |amount| fmt::isk(amount, sep));
                    let response = ui.add(
                        Label::new(RichText::new(best).color(view::best_tone(&style, line)))
                            .selectable(false),
                    );
                    response.on_hover_ui(|ui| {
                        view::order_receipt(ui, &style, line, now, sep);
                    });
                }
                "state" => {
                    let response = ui.add(
                        Label::new(
                            RichText::new(view::state_word(line))
                                .color(view::state_tone(&style, line)),
                        )
                        .selectable(false),
                    );
                    response.on_hover_ui(|ui| {
                        view::order_receipt(ui, &style, line, now, sep);
                    });
                }
                "expires" => {
                    let response =
                        ui.add(Label::new(RichText::new(text).color(style.text)).selectable(false));
                    response.on_hover_text(format!("Issued {}", utc_text(line.issued)));
                }
                "location" => {
                    let (response, _cut) = cut_cell(ui, text, style.text);
                    response.on_hover_text(&line.place_full);
                }
                "character" => {
                    short_names::label(ui, cx, line.character.as_str());
                }
                "left" => {
                    ui.add(Label::new(left_text(text, &style)).selectable(false));
                }
                "side" | "price" => {
                    ui.add(Label::new(RichText::new(text).color(style.text)).selectable(false));
                }
                _ => return false,
            }
            true
        };
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                Table::new(Id::new("Orders"), &columns)
                    .icons("item", &icon)
                    .no_arrows()
                    .start(BTreeSet::new(), start_sort)
                    .show_with(ui, &style, density, &page.rows, None, &mut draw)
                    .clicked
            },
        )
        .inner
    };
    if let Some(key) = clicked
        && let Some(line) = lines_by_key.get(&key)
    {
        cx.selection.item = Some(line.type_id);
    }
    let orders = page.sums.orders.to_string();
    let sell = bill_value(page.sums.sell, sep);
    let escrow = bill_value(page.sums.escrow, sep);
    let missing = page.sums.escrow_missing;
    let tone = if missing > 0 {
        ValueTone::Stale
    } else {
        ValueTone::Plain
    };
    let pairs = [
        Pair {
            label: "Orders",
            value: &orders,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Sell",
            value: &sell,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Escrow",
            value: &escrow,
            tone,
        },
    ];
    let hover = if missing == 0 {
        None
    } else if missing == 1 {
        Some("1 buy order without escrow".to_owned())
    } else {
        Some(format!("{missing} buy orders without escrow"))
    };
    frame::footer_with_hover(
        ui,
        &style,
        &pairs,
        None,
        hover.as_deref().map(|text| (2, text)),
    );
}
