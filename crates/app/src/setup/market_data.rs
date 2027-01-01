//! The Market data section of the Settings page: the daily sales history's regions and keep
//! period, the ages at which the Markets header marks data stale, and the disk room it takes. The
//! store is read when the section opens, after its own changes, every ten seconds while it stays
//! open and when a sales history run ends. The stored rows are counted on the worker at the same
//! moments, because that count reads the whole history.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{Align, Id, Label, Layout, RichText, Ui};
use mop_sde::Sde;
use mop_store::{Store, StoreError};

use super::parts;
use crate::Shared;
use crate::kit::cards::{FormRows, dialog_form_card, dialog_form_card_with, question};
use crate::kit::controls::text_input;
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_button, add_enabled_button, add_small_button};
use crate::markets;
use crate::orders::rows::utc_text;
use crate::status::Notice;
use crate::theme::{Style, space, text};

/// The width the `Keep` dropdown takes, in points.
const KEEP_WIDTH: f32 = 120.0;
/// The most regions the region search offers.
const REGION_SEARCH_LIMIT: usize = 10;
/// The width of a typed period's number, in points: a row with a remove button still fits the
/// smallest window.
const TYPED_WIDTH: f32 = 72.0;
/// The width of the unit dropdown beside a typed period, in points.
const UNIT_WIDTH: f32 = 100.0;
/// The bytes one stored sales history row takes, measured on a day of two regions.
const DAY_ROW_BYTES: u64 = 42;
/// The periods a `Keep` dropdown offers, as days and their words.
const KEEP_CHOICES: [(i64, &str); 5] = [
    (7, "7 days"),
    (30, "30 days"),
    (90, "90 days"),
    (365, "1 year"),
    (730, "2 years"),
];
/// The fewest and the most days a region may keep.
const MIN_KEEP_DAYS: i64 = 7;
const MAX_KEEP_DAYS: i64 = 730;
/// The days a region keeps until the player picks another period.
const DEFAULT_KEEP_DAYS: i64 = 30;
/// The days an install from before each region had its own period kept without a saved choice.
const EARLIER_KEEP_DAYS: i64 = 365;
/// The key of the one period used with all regions on, where a region id is expected.
const EVERY_REGION: u32 = 0;
/// The most a saved price or order book age may be, in minutes.
const MAX_AGE_MINUTES: i64 = 1_440;
/// The most a saved sales history age may be, in days.
const MAX_HISTORY_DAYS: i64 = 30;
/// How long Delete stays off after the number in the question changed, in seconds.
const READ_SECS: f64 = 0.5;
/// The panel reads the store again after this many seconds, so new rows show up.
const RELOAD_SECS: i64 = 10;
/// What the page says when the worker cannot count the stored rows.
const NOT_COUNTED: &str = "The background worker has stopped. Restart the app.";

/// The period with all regions on. Before each region had its own, the period of them all.
const KEY_KEEP_DAYS: &str = "market_data.keep_days";
/// Each region's period, as `region=days` joined with commas.
const KEY_KEEP_REGIONS: &str = "market_data.keep_regions";
/// Each region's rows on its newest day, as `region=rows` joined with commas.
const KEY_ROWS_A_DAY: &str = "market_data.rows_by_region";
/// What an earlier install has saved once it downloaded any sales history.
const DOWNLOADED_KEYS: [&str; 3] = [
    "market_data.held",
    "market_data.have_from",
    "market_data.updated_at",
];
const KEY_ALL_REGIONS: &str = "market_data.all_regions";
const KEY_EXTRA_REGIONS: &str = "market_data.extra_regions";
const KEY_PRICE_LIMIT: &str = "market_data.price_limit_min";
const KEY_BOOK_LIMIT: &str = "market_data.book_limit_min";
const KEY_HISTORY_LIMIT: &str = "market_data.history_limit_days";
const KEY_UPDATED_AT: &str = "market_data.updated_at";

/// How long the sales history is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Periods {
    pub(crate) all_regions: bool,
    /// The days kept with all regions on, and of every region until `regions` is saved.
    every: i64,
    /// Each region's own days, once saved.
    regions: Option<BTreeMap<u32, i64>>,
    /// The days of a region that has none of its own once `regions` is saved.
    others: i64,
}

impl Periods {
    /// The days one region keeps while all regions is off.
    pub(crate) fn of(&self, region: u32) -> i64 {
        match &self.regions {
            Some(regions) => regions.get(&region).copied().unwrap_or(self.others),
            None => self.every,
        }
    }

    /// The days kept of each region with all regions on.
    pub(crate) fn every_region(&self) -> i64 {
        self.every
    }

    /// The period a row of the page shows: a region's own, or the one of them all.
    fn shown(&self, region: u32) -> i64 {
        if region == EVERY_REGION {
            self.every
        } else {
            self.of(region)
        }
    }

    /// The longest period saved, which a region no longer in use keeps.
    pub(crate) fn longest(&self) -> i64 {
        self.regions
            .iter()
            .flat_map(BTreeMap::values)
            .copied()
            .fold(self.every.max(self.others), i64::max)
    }
}

/// Reads how long the sales history is kept. A failed read is an error and never a default, because
/// a shorter period deletes days.
pub(crate) fn saved_periods(store: &mut Store) -> Result<Periods, String> {
    let read = |key: &str| {
        store
            .setting(key)
            .map_err(|error| format!("Could not read the sales history period: {error}"))
    };
    let days_text = read(KEY_KEEP_DAYS)?;
    let saved = days_text
        .as_deref()
        .and_then(|text| text.parse::<i64>().ok())
        .filter(|days| (MIN_KEEP_DAYS..=MAX_KEEP_DAYS).contains(days));
    let regions_text = read(KEY_KEEP_REGIONS)?;
    let regions = regions_text.as_deref().and_then(parse_periods);
    let lost = (days_text.is_some() && saved.is_none())
        || (regions_text.is_some() && regions.is_none())
        || (saved.is_none() && regions.is_some());
    let every = if lost {
        // A saved period cannot be read. The longest there is drops no day.
        MAX_KEEP_DAYS
    } else if let Some(days) = saved {
        days
    } else {
        let mut downloaded = false;
        for key in DOWNLOADED_KEYS {
            downloaded |= read(key)?.is_some();
        }
        // Hub updates save days too, so an install that never reached EVE Ref may hold old ones.
        let span = store
            .history_span()
            .map_err(|error| format!("Could not read the sales history period: {error}"))?;
        downloaded |= span > DEFAULT_KEEP_DAYS;
        if downloaded {
            EARLIER_KEEP_DAYS
        } else {
            DEFAULT_KEEP_DAYS
        }
    };
    let switch = read(KEY_ALL_REGIONS)?;
    if switch
        .as_deref()
        .is_some_and(|text| !matches!(text, "0" | "1"))
    {
        // Whether all regions was on cannot be read, so each region keeps the longer of the two.
        return Ok(Periods {
            all_regions: false,
            every,
            regions: regions.map(|regions| {
                regions
                    .into_iter()
                    .map(|(region, days)| (region, days.max(every)))
                    .collect()
            }),
            others: every.max(DEFAULT_KEEP_DAYS),
        });
    }
    Ok(Periods {
        all_regions: switch.as_deref() == Some("1"),
        every,
        regions,
        others: DEFAULT_KEEP_DAYS,
    })
}

/// Whether each region's own period has been saved.
pub(crate) fn periods_are_settled(store: &Store) -> Result<bool, String> {
    Ok(store
        .setting(KEY_KEEP_REGIONS)
        .map_err(|error| period_error(&error))?
        .is_some_and(|text| parse_periods(&text).is_some()))
}

/// Gives each region in `regions`, and each with a stored day, the period all of them shared so far,
/// so nothing kept is dropped and a region added later starts at the default.
pub(crate) fn settle_periods(store: &mut Store, regions: &BTreeSet<u32>) -> Result<(), String> {
    let periods = saved_periods(store)?;
    if periods.regions.is_some() {
        return Ok(());
    }
    store
        .set_setting(KEY_KEEP_DAYS, &periods.every.to_string())
        .map_err(|error| period_error(&error))?;
    let stored = store
        .regions_with_history()
        .map_err(|error| period_error(&error))?;
    let own = regions
        .iter()
        .chain(&stored)
        .map(|region| (*region, periods.every))
        .collect();
    save_periods(store, &own)
}

fn save_periods(store: &mut Store, periods: &BTreeMap<u32, i64>) -> Result<(), String> {
    store
        .set_setting(KEY_KEEP_REGIONS, &joined_pairs(periods))
        .map_err(|error| period_error(&error))
}

fn period_error(error: &StoreError) -> String {
    format!("Could not save the sales history period: {error}")
}

/// The rows of each region's newest complete day, once known.
pub(crate) fn rows_a_day(store: &Store) -> Result<BTreeMap<u32, u64>, String> {
    Ok(store
        .setting(KEY_ROWS_A_DAY)
        .map_err(|error| format!("Could not read the sales history: {error}"))?
        .and_then(|text| parse_pairs(&text))
        .unwrap_or_default())
}

/// Saves the rows of each region's newest day, beside the other regions' rows.
pub(crate) fn save_rows_a_day(store: &mut Store, rows: &BTreeMap<u32, u64>) -> Result<(), String> {
    let fail = |error: StoreError| format!("Could not save the sales history: {error}");
    let mut saved = store
        .setting(KEY_ROWS_A_DAY)
        .map_err(fail)?
        .and_then(|text| parse_pairs::<u64>(&text))
        .unwrap_or_default();
    saved.extend(rows);
    store
        .set_setting(KEY_ROWS_A_DAY, &joined_pairs(&saved))
        .map_err(fail)
}

fn joined_pairs<T: std::fmt::Display>(pairs: &BTreeMap<u32, T>) -> String {
    pairs
        .iter()
        .map(|(region, value)| format!("{region}={value}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Pairs saved as `region=value`. `None` when any part does not parse.
fn parse_pairs<T: std::str::FromStr>(text: &str) -> Option<BTreeMap<u32, T>> {
    text.split(',')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (region, value) = part.split_once('=')?;
            Some((region.parse().ok()?, value.parse().ok()?))
        })
        .collect()
}

/// The saved periods, when every one is in range.
fn parse_periods(text: &str) -> Option<BTreeMap<u32, i64>> {
    parse_pairs::<i64>(text).filter(|periods| {
        periods
            .values()
            .all(|days| (MIN_KEEP_DAYS..=MAX_KEEP_DAYS).contains(days))
    })
}

/// The saved Market data choices. `updated_at` and `rows_a_day` are written by the daily download
/// and only read here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MarketData {
    pub(crate) periods: Periods,
    pub(crate) price_limit_min: i64,
    pub(crate) book_limit_min: i64,
    pub(crate) history_limit_days: i64,
    pub(crate) extra_regions: Vec<u32>,
    pub(crate) updated_at: Option<i64>,
    pub(crate) rows_a_day: BTreeMap<u32, u64>,
}

impl Default for MarketData {
    fn default() -> Self {
        Self {
            periods: Periods {
                all_regions: false,
                every: DEFAULT_KEEP_DAYS,
                regions: None,
                others: DEFAULT_KEEP_DAYS,
            },
            price_limit_min: 30,
            book_limit_min: 15,
            history_limit_days: 2,
            extra_regions: Vec::new(),
            updated_at: None,
            rows_a_day: BTreeMap::new(),
        }
    }
}

/// One hub region's chip: its name and the short names of its hub places, each once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HubRegion {
    region_id: u32,
    name: String,
    stations: Vec<String>,
}

/// What the panel keeps between frames.
#[derive(Debug, Default)]
pub(crate) struct Panel {
    snapshot: Option<Snapshot>,
    filled: bool,
    prices: String,
    books: String,
    history: String,
    prices_error: Option<String>,
    books_error: Option<String>,
    history_error: Option<String>,
    region_search: parts::Search,
    /// The periods being typed, by region.
    typed: BTreeMap<u32, Typed>,
    /// The deletion the player is asked about.
    ask: Option<Ask>,
    was_running: bool,
    rows: RowCount,
}

/// The stored sales history rows, as the worker last counted them. The number stays on the page
/// while the next count runs.
#[derive(Debug, Default)]
struct RowCount {
    /// `None` until the first count is back.
    known: Option<Result<u64, String>>,
    /// A count on the worker.
    pending: Option<Receiver<Result<u64, String>>>,
    /// The store was read again since the last count was asked for.
    wanted: bool,
}

impl RowCount {
    /// Takes a finished count and starts the wanted one. One that was already running when the
    /// store changed may have missed the change, so it is followed by another.
    fn update(&mut self, cx: &Shared) {
        if let Some(pending) = &self.pending {
            let count = match pending.try_recv() {
                Ok(count) => Some(count),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(NOT_COUNTED.to_owned())),
            };
            if let Some(count) = count {
                self.known = Some(count);
                self.pending = None;
            }
        }
        if !self.wanted || self.pending.is_some() {
            return;
        }
        self.wanted = false;
        let (done, pending) = mpsc::channel();
        let path = cx.data_dir.join(crate::USER_DB);
        let now = (cx.clock)();
        let queued = cx.worker.run(Box::new(move || {
            let count = Store::open(&path, now)
                .and_then(|opened| opened.store.day_history_rows())
                .map_err(|error| format!("Could not count the sales history: {error}"));
            // The section may be gone by now; then nothing waits for the number.
            drop(done.send(count));
        }));
        if queued {
            self.pending = Some(pending);
        } else {
            self.known = Some(Err(NOT_COUNTED.to_owned()));
        }
    }
}

/// The unit a period is typed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Days,
    Months,
    Years,
}

impl Unit {
    const ALL: [(Unit, &'static str); 3] = [
        (Unit::Days, "days"),
        (Unit::Months, "months"),
        (Unit::Years, "years"),
    ];

    /// The days of one unit. Two years are the most a region keeps.
    fn days(self) -> i64 {
        match self {
            Unit::Days => 1,
            Unit::Months => 30,
            Unit::Years => 365,
        }
    }
}

/// A period being typed: its number and unit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Typed {
    text: String,
    unit: Unit,
}

impl Typed {
    /// A saved period in its largest whole unit.
    fn of(days: i64) -> Self {
        let unit = [Unit::Years, Unit::Months]
            .into_iter()
            .find(|unit| days.checked_rem(unit.days()) == Some(0))
            .unwrap_or(Unit::Days);
        Self {
            text: days.div_euclid(unit.days()).to_string(),
            unit,
        }
    }

    /// The days typed, when a region may keep that many.
    fn days(&self, sep: Separators) -> Option<i64> {
        parse_whole_i64(&self.text, sep)?
            .checked_mul(self.unit.days())
            .filter(|days| (MIN_KEEP_DAYS..=MAX_KEEP_DAYS).contains(days))
    }
}

/// What the player asked of one region: a period, or `None` to remove it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Request {
    region: u32,
    name: String,
    keep: Option<i64>,
}

/// The store's own revision and the one other connections raise.
type Counted = (u64, u64);

fn counted_now(cx: &Shared) -> Counted {
    (cx.store.revision(), cx.store.data_version())
}

/// A choice that deletes days, held until the player confirms it.
#[derive(Debug, Clone, PartialEq)]
struct Ask {
    request: Request,
    /// The days that go.
    dropped: u64,
    /// The disk space before and after, when a day's rows are known.
    sizes: Option<(u64, u64)>,
    /// What the store held when the days were counted.
    counted_at: Counted,
    /// When the number last changed on screen, in the window's own seconds.
    changed_at: Option<f64>,
}

/// What the section read from the store and the game data.
#[derive(Debug, Clone)]
struct Snapshot {
    data: MarketData,
    hubs: Vec<HubRegion>,
    extras: Vec<(u32, String)>,
    at: i64,
}

impl Panel {
    /// Reads the store again the next time the section draws. The text being typed stays.
    pub(crate) fn refresh(&mut self) {
        self.snapshot = None;
    }
}

/// What one number field changes.
struct Field {
    label: &'static str,
    key: &'static str,
    unit: &'static str,
    /// The unit as the red line names it, in full.
    unit_words: &'static str,
    low: i64,
    high: i64,
    saved: i64,
}

/// Saves the panel asks the store for this frame.
#[derive(Default)]
struct Saves {
    keep: Option<(u32, i64)>,
    all_regions: Option<bool>,
    added: Option<u32>,
    removed: Option<u32>,
    /// A shorter or longer period, or a removal, to weigh against the stored days.
    wish: Option<Request>,
    ages: Vec<(&'static str, i64)>,
}

impl Saves {
    fn accept(&mut self, request: &Request) {
        match request.keep {
            Some(days) => self.keep = Some((request.region, days)),
            None => self.removed = Some(request.region),
        }
    }
}

/// What the Updated row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Updated {
    text: String,
    tone: UpdatedTone,
    hover: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdatedTone {
    Text,
    Mute,
    Stale,
}

/// Reads the saved choices. A value that cannot be used gives one error naming its key, is cleared
/// so the notice cannot repeat, and leaves the default in its place.
pub(crate) fn load(store: &mut Store, notices: &mut Vec<Notice>) -> MarketData {
    let default = MarketData::default();
    MarketData {
        periods: read_periods(store, notices).unwrap_or(default.periods),
        price_limit_min: read_whole(
            store,
            notices,
            KEY_PRICE_LIMIT,
            default.price_limit_min,
            1,
            MAX_AGE_MINUTES,
        ),
        book_limit_min: read_whole(
            store,
            notices,
            KEY_BOOK_LIMIT,
            default.book_limit_min,
            1,
            MAX_AGE_MINUTES,
        ),
        history_limit_days: read_whole(
            store,
            notices,
            KEY_HISTORY_LIMIT,
            default.history_limit_days,
            1,
            MAX_HISTORY_DAYS,
        ),
        extra_regions: read_extra_regions(store, notices),
        updated_at: read_optional(store, notices, KEY_UPDATED_AT),
        rows_a_day: stored(store, notices, KEY_ROWS_A_DAY)
            .and_then(|text| parse_pairs(&text))
            .unwrap_or_default(),
    }
}

/// The region ids the player added to the daily sales history, skipping any that do not parse.
pub(crate) fn extra_regions(store: &mut Store) -> Result<Vec<u32>, StoreError> {
    Ok(store
        .setting(KEY_EXTRA_REGIONS)?
        .map_or_else(Vec::new, |text| parse_extra_regions(&text)))
}

/// The ids a saved `market_data.extra_regions` value names, in order, without repeats. Parts that
/// do not parse are skipped.
fn parse_extra_regions(text: &str) -> Vec<u32> {
    let mut regions: Vec<u32> = Vec::new();
    for part in text.split(',') {
        if let Ok(region) = part.trim().parse::<u32>()
            && !regions.contains(&region)
        {
            regions.push(region);
        }
    }
    regions
}

/// Reads the extra regions, showing a notice when the store cannot be read.
fn read_extra_regions(store: &mut Store, notices: &mut Vec<Notice>) -> Vec<u32> {
    stored(store, notices, KEY_EXTRA_REGIONS)
        .map_or_else(Vec::new, |text| parse_extra_regions(&text))
}

/// Draws the three cards of the Market data section.
pub(crate) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let now = (cx.clock)();
    let running = markets::history_import::running(ui.ctx());
    let ended = panel.was_running && !running;
    panel.was_running = running;
    let stale = ended
        || panel.snapshot.as_ref().is_none_or(|snapshot| {
            now.checked_sub(snapshot.at)
                .is_none_or(|age| age >= RELOAD_SECS)
        });
    if stale {
        load_snapshot(panel, cx, now);
        panel.rows.wanted = true;
    }
    panel.rows.update(cx);
    let Some(snapshot) = panel.snapshot.clone() else {
        return;
    };
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    if !panel.filled {
        panel.filled = true;
        panel.prices = fmt::field(&snapshot.data.price_limit_min.to_string(), sep);
        panel.books = fmt::field(&snapshot.data.book_limit_min.to_string(), sep);
        panel.history = fmt::field(&snapshot.data.history_limit_days.to_string(), sep);
    }
    let mut saves = Saves::default();
    let mut update_clicked = false;
    sales_card(
        ui,
        &style,
        cx,
        panel,
        &snapshot,
        running,
        &mut saves,
        &mut update_clicked,
    );
    ui.add_space(space::M);
    age_card(ui, &style, panel, &snapshot, sep, &mut saves);
    ui.add_space(space::M);
    disk_card(ui, &style, &snapshot, panel.rows.known.as_ref());
    if update_clicked {
        markets::history_import::request(ui.ctx());
    }
    if let Some(request) = saves.wish.take() {
        weigh(panel, cx, &snapshot, &request, &mut saves);
    }
    confirm(panel, ui.ctx(), cx, &snapshot, sep, &mut saves);
    if apply_saves(&mut saves, ui.ctx(), &snapshot, cx) {
        panel.snapshot = None;
        ui.ctx().request_repaint();
    }
}

/// Reads the snapshot: the saved choices, the hub regions and extra regions, and the stored rows.
fn load_snapshot(panel: &mut Panel, cx: &mut Shared, now: i64) {
    let data = load(&mut cx.store, &mut cx.notices);
    let hubs = hub_regions(cx);
    let extra_ids: Vec<u32> = data
        .extra_regions
        .iter()
        .copied()
        .filter(|region| !hubs.iter().any(|hub| hub.region_id == *region))
        .collect();
    let names = region_names(cx.sde.as_ref(), &extra_ids);
    let extras: Vec<(u32, String)> = extra_ids
        .iter()
        .filter_map(|id| names.get(id).map(|name| (*id, name.clone())))
        .collect();
    panel.snapshot = Some(Snapshot {
        data,
        hubs,
        extras,
        at: now,
    });
}

/// The names of the regions with these ids. A region the game data does not name is left out.
pub(super) fn region_names(sde: Option<&Sde>, ids: &[u32]) -> BTreeMap<u32, String> {
    ids.iter()
        .filter_map(|id| Some((*id, sde?.region_name(*id).ok().flatten()?)))
        .collect()
}

/// One region's row: its id, name, hub places and whether the player added it.
struct RegionRow<'a> {
    region: u32,
    label: &'a str,
    places: String,
    removable: bool,
}

/// The first card: a row for each region of the daily sales history, and its last update.
#[expect(
    clippy::too_many_arguments,
    reason = "the card's data, panel, shared state and the saves it collects"
)]
fn sales_card(
    ui: &mut Ui,
    style: &Style,
    cx: &Shared,
    panel: &mut Panel,
    snapshot: &Snapshot,
    running: bool,
    saves: &mut Saves,
    update_clicked: &mut bool,
) {
    let data = &snapshot.data;
    let sep = numbers::style(ui.ctx()).separators;
    let mut picked = None;
    let search = &mut panel.region_search;
    let button = |ui: &mut Ui| {
        if !data.periods.all_regions {
            picked = add_region(ui, style, cx.sde.as_ref(), search);
        }
    };
    let typed = &mut panel.typed;
    dialog_form_card_with(ui, style, "Sales history", button, |rows| {
        let mut keep_row = |rows: &mut FormRows<'_>, row: &RegionRow<'_>| {
            let days = if row.region == EVERY_REGION {
                data.periods.every_region()
            } else {
                data.periods.of(row.region)
            };
            let wish = region_row(rows, style, row, days, &data.rows_a_day, typed, sep);
            let keep = match wish {
                Wish::Nothing => return,
                Wish::Keep(keep) => Some(keep),
                Wish::Remove => None,
            };
            let every = row.region == EVERY_REGION;
            saves.wish = Some(Request {
                region: row.region,
                name: if every { "All" } else { row.label }.to_owned(),
                keep,
            });
        };
        if data.periods.all_regions {
            let row = RegionRow {
                region: EVERY_REGION,
                label: "Keep",
                places: String::new(),
                removable: false,
            };
            keep_row(rows, &row);
        } else {
            for hub in &snapshot.hubs {
                let row = RegionRow {
                    region: hub.region_id,
                    label: &hub.name,
                    places: hub.stations.join(", "),
                    removable: false,
                };
                keep_row(rows, &row);
            }
            for (id, name) in &snapshot.extras {
                let row = RegionRow {
                    region: *id,
                    label: name,
                    places: String::new(),
                    removable: true,
                };
                keep_row(rows, &row);
            }
        }
        rows.narrow("All regions", |ui| {
            if parts::check(ui, style, "All regions", "On", data.periods.all_regions) {
                saves.all_regions = Some(!data.periods.all_regions);
            }
            ui.add_space(space::M);
            parts::mute(ui, style, "every item, more disk space");
        });
        rows.narrow("Updated", |ui| {
            let updated = updated_view(
                data.updated_at,
                markets::history_import::progress(ui.ctx()),
                markets::history_import::failure(ui.ctx()).as_deref(),
            );
            let color = match updated.tone {
                UpdatedTone::Text => style.text,
                UpdatedTone::Mute => style.mute,
                UpdatedTone::Stale => style.stale,
            };
            let response = ui.label(
                RichText::new(updated.text)
                    .font(text::BODY.font())
                    .color(color),
            );
            if let Some(reason) = updated.hover {
                response.on_hover_text(reason);
            }
            parts::from_right(ui, |ui| {
                let clicked = ui
                    .add_enabled_ui(!running, |ui| parts::small(ui, style, "Update"))
                    .inner;
                if clicked && !running {
                    *update_clicked = true;
                }
            });
        });
    });
    if let Some(id) = picked {
        if !data.extra_regions.contains(&id) {
            saves.added = Some(id);
        }
        panel.region_search = parts::Search::default();
    }
}

/// The button that searches for another region. Returns the id picked.
fn add_region(
    ui: &mut Ui,
    style: &Style,
    sde: Option<&Sde>,
    search: &mut parts::Search,
) -> Option<u32> {
    let button = add_small_button(ui, style, "+ Region", ButtonKind::Plain);
    let mut find = |query: &str| match sde {
        Some(sde) => sde
            .search_regions(query, REGION_SEARCH_LIMIT)
            .map_err(|error| format!("Could not search the regions: {error}")),
        None => Ok(Vec::new()),
    };
    parts::search_popup(
        style,
        &button,
        "Region",
        crate::theme::width::POPOVER,
        search,
        &mut find,
    )
    .map(|(id, _name)| id)
}

/// What the player asked of a region's row this frame.
enum Wish {
    Nothing,
    Keep(i64),
    Remove,
}

/// One region's row: its period, its hub places, a button to remove an added region, and at the
/// right the room it takes. A period outside the list is typed as a number and a unit.
fn region_row(
    rows: &mut FormRows<'_>,
    style: &Style,
    row: &RegionRow<'_>,
    days: i64,
    rows_a_day: &BTreeMap<u32, u64>,
    typed: &mut BTreeMap<u32, Typed>,
    sep: Separators,
) -> Wish {
    let region = row.region;
    let listed = KEEP_CHOICES.iter().any(|(choice, _)| *choice == days);
    if !listed {
        typed.entry(region).or_insert_with(|| Typed::of(days));
    }
    let mut wish = Wish::Nothing;
    let name = if region == EVERY_REGION {
        "Keep".to_owned()
    } else {
        format!("Keep {}", row.label)
    };
    rows.narrow(row.label, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let size = rows_of(rows_a_day, region)
                .and_then(|rows| planned_bytes(rows, days))
                .map_or_else(
                    || fmt::MISSING.to_owned(),
                    |bytes| parts::sized(&size_text(bytes), sep),
                );
            parts::mute(ui, style, &size);
            ui.add_space(space::M);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = space::M;
                let mut options: Vec<(Option<i64>, String)> = KEEP_CHOICES
                    .iter()
                    .map(|(days, words)| (Some(*days), (*words).to_owned()))
                    .collect();
                options.push((None, "Other".to_owned()));
                let current = (!typed.contains_key(&region)).then_some(days);
                match parts::dropdown(ui, style, &name, KEEP_WIDTH, Some(current), "", &options) {
                    Some(Some(picked)) => {
                        typed.remove(&region);
                        if picked != days {
                            wish = Wish::Keep(picked);
                        }
                    }
                    Some(None) => {
                        typed.insert(region, Typed::of(days));
                    }
                    None => {}
                }
                let mut error = false;
                if let Some(entry) = typed.get_mut(&region) {
                    let mut done = parts::committed(Some(&text_input(
                        ui,
                        style,
                        &mut entry.text,
                        &format!("{name} number"),
                        TYPED_WIDTH,
                        Align::Max,
                    )));
                    let units = Unit::ALL.map(|(unit, words)| (unit, words.to_owned()));
                    let label = format!("{name} unit");
                    if let Some(unit) =
                        parts::dropdown(ui, style, &label, UNIT_WIDTH, Some(entry.unit), "", &units)
                    {
                        entry.unit = unit;
                        done = true;
                    }
                    let wanted = entry.days(sep);
                    error = wanted.is_none();
                    if done
                        && let Some(wanted) = wanted
                        && wanted != days
                    {
                        wish = Wish::Keep(wanted);
                    }
                }
                if error {
                    parts::after_field(ui, style, "", Some("7 days to 2 years"));
                } else if !row.places.is_empty() {
                    ui.add(
                        Label::new(
                            RichText::new(row.places.as_str())
                                .font(text::BODY.font())
                                .color(style.mute),
                        )
                        .truncate(),
                    );
                }
                if row.removable {
                    let remove = add_small_button(ui, style, "Remove", ButtonKind::Plain);
                    let label = format!("Remove {}", row.label);
                    remove.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.as_str())
                    });
                    if remove.clicked() {
                        wish = Wish::Remove;
                    }
                }
            });
        });
    });
    wish
}

/// The question a request needs, or `None` when it deletes nothing.
fn ask_for(cx: &mut Shared, snapshot: &Snapshot, request: &Request) -> Result<Option<Ask>, String> {
    let region = (request.region != EVERY_REGION).then_some(request.region);
    let saved = snapshot.data.periods.shown(request.region);
    let (dropped, stored) =
        markets::history_import::days_dropped(cx, region, Some(saved), request.keep)?;
    if dropped == 0 {
        return Ok(None);
    }
    let size = |days: u64| {
        let days = i64::try_from(days).ok()?;
        planned_bytes(rows_of(&snapshot.data.rows_a_day, request.region)?, days)
    };
    Ok(Some(Ask {
        request: request.clone(),
        dropped,
        sizes: size(stored).zip(stored.checked_sub(dropped).and_then(size)),
        counted_at: counted_now(cx),
        changed_at: None,
    }))
}

/// Passes a request on when it deletes nothing, else asks first. When the days cannot be counted
/// nothing changes.
fn weigh(
    panel: &mut Panel,
    cx: &mut Shared,
    snapshot: &Snapshot,
    request: &Request,
    saves: &mut Saves,
) {
    let now = snapshot.data.periods.shown(request.region);
    // A longer period drops nothing: days already past the one in use leave on their own.
    if request.keep.is_some_and(|keep| keep >= now) {
        saves.accept(request);
        return;
    }
    match ask_for(cx, snapshot, request) {
        Ok(None) => saves.accept(request),
        Ok(ask) => panel.ask = ask,
        Err(error) => {
            panel.typed.remove(&request.region);
            cx.notices
                .push(Notice::error(format!("Market data: {error}")));
        }
    }
}

/// Asks before days are deleted, and passes the choice on once the player confirms it. The download
/// waits meanwhile. A day that was still on its way is counted as soon as it is in, and Delete is
/// off for a moment after the number changed, so a click meant for the earlier one does nothing.
fn confirm(
    panel: &mut Panel,
    ctx: &egui::Context,
    cx: &mut Shared,
    snapshot: &Snapshot,
    sep: Separators,
    saves: &mut Saves,
) {
    let Some(mut ask) = panel.ask.clone() else {
        return;
    };
    markets::history_import::hold(ctx, (cx.clock)());
    let busy = markets::history_import::busy(ctx);
    let time = ctx.input(|input| input.time);
    if !busy && counted_now(cx) != ask.counted_at {
        match ask_for(cx, snapshot, &ask.request) {
            Ok(Some(now)) => {
                let changed_at = if now.dropped == ask.dropped {
                    ask.changed_at
                } else {
                    Some(time)
                };
                ask = Ask { changed_at, ..now };
            }
            // Nothing is left to delete.
            Ok(None) => ask.dropped = 0,
            Err(error) => {
                cx.notices
                    .push(Notice::error(format!("Market data: {error}")));
                panel.typed.remove(&ask.request.region);
                panel.ask = None;
                markets::history_import::release(ctx);
                return;
            }
        }
        if ask.dropped == 0 {
            saves.accept(&ask.request);
            panel.typed.remove(&ask.request.region);
            panel.ask = None;
            markets::history_import::release(ctx);
            return;
        }
        panel.ask = Some(ask.clone());
    }
    let unread = ask.changed_at.is_some_and(|at| time - at < READ_SECS);
    if unread {
        ctx.request_repaint();
    }
    let style = &cx.style.clone();
    let mut cancel = false;
    let mut delete = false;
    let days = fmt::field(&ask.dropped.to_string(), sep);
    let unit = if ask.dropped == 1 { "day" } else { "days" };
    let closed = question(
        ctx,
        style,
        Id::new("delete sales history"),
        &format!("Delete {days} {unit} of sales history?"),
        |ui| {
            crate::kit::cards::form_rows(ui, style, |rows| {
                rows.narrow("Region", |ui| {
                    parts::value(ui, style, &ask.request.name);
                });
                if let Some(keep) = ask.request.keep {
                    rows.narrow("Keep", |ui| {
                        parts::value(ui, style, &period_words(keep));
                    });
                }
                if let Some((before, after)) = ask.sizes {
                    let words = format!("{} to {}", size_text(before), size_text(after));
                    rows.narrow("Disk space", |ui| {
                        parts::value(ui, style, &parts::sized(&words, sep));
                    });
                }
            });
        },
        |ui| {
            // A day still on its way would be deleted without being counted.
            let still = !busy && !unread;
            delete = add_enabled_button(ui, style, still, "Delete", ButtonKind::Primary).clicked();
            cancel = add_button(ui, style, "Cancel", ButtonKind::Plain).clicked();
        },
    );
    if delete {
        saves.accept(&ask.request);
    }
    if delete || cancel || closed {
        // The row shows what is saved again: the new period, or the old one after Cancel.
        panel.typed.remove(&ask.request.region);
        panel.ask = None;
        markets::history_import::release(ctx);
    }
}

/// A period as the player reads it, such as `6 months`.
fn period_words(days: i64) -> String {
    if let Some((_, words)) = KEEP_CHOICES.iter().find(|(choice, _)| *choice == days) {
        return (*words).to_owned();
    }
    let typed = Typed::of(days);
    let words = Unit::ALL
        .iter()
        .find(|(unit, _)| *unit == typed.unit)
        .map_or("", |(_, words)| words);
    let words = if typed.text == "1" {
        words.trim_end_matches('s')
    } else {
        words
    };
    format!("{} {words}", typed.text)
}

/// A day's rows of one region, or of them all with every region.
fn rows_of(rows_a_day: &BTreeMap<u32, u64>, region: u32) -> Option<u64> {
    if region != EVERY_REGION {
        return rows_a_day.get(&region).copied();
    }
    if rows_a_day.is_empty() {
        return None;
    }
    rows_a_day
        .values()
        .try_fold(0_u64, |sum, rows| sum.checked_add(*rows))
}

/// The Updated row's value: the day a run is fetching, a failed run, the saved time or not yet.
fn updated_view(
    updated_at: Option<i64>,
    progress: Option<(usize, usize)>,
    failure: Option<&str>,
) -> Updated {
    if let Some((day, total)) = progress {
        return Updated {
            text: format!("Day {day} of {total}"),
            tone: UpdatedTone::Text,
            hover: None,
        };
    }
    if let Some(reason) = failure {
        return Updated {
            text: "Failed".to_owned(),
            tone: UpdatedTone::Stale,
            hover: Some(reason.to_owned()),
        };
    }
    match updated_at {
        Some(at) => Updated {
            text: utc_text(at),
            tone: UpdatedTone::Text,
            hover: None,
        },
        None => Updated {
            text: "Not yet".to_owned(),
            tone: UpdatedTone::Mute,
            hover: None,
        },
    }
}

/// The second card: how old a price, an order book or a sales history day may be before it is
/// marked stale.
fn age_card(
    ui: &mut Ui,
    style: &Style,
    panel: &mut Panel,
    snapshot: &Snapshot,
    sep: Separators,
    saves: &mut Saves,
) {
    let data = &snapshot.data;
    dialog_form_card(ui, style, "Stale after", |rows| {
        let prices = Field {
            label: "Prices",
            key: KEY_PRICE_LIMIT,
            unit: "min",
            unit_words: "minutes",
            low: 1,
            high: MAX_AGE_MINUTES,
            saved: data.price_limit_min,
        };
        age_row(
            rows,
            style,
            &prices,
            &mut panel.prices,
            &mut panel.prices_error,
            sep,
            saves,
        );
        let books = Field {
            label: "Order books",
            key: KEY_BOOK_LIMIT,
            unit: "min",
            unit_words: "minutes",
            low: 1,
            high: MAX_AGE_MINUTES,
            saved: data.book_limit_min,
        };
        age_row(
            rows,
            style,
            &books,
            &mut panel.books,
            &mut panel.books_error,
            sep,
            saves,
        );
        let history = Field {
            label: "Sales history",
            key: KEY_HISTORY_LIMIT,
            unit: "days",
            unit_words: "days",
            low: 1,
            high: MAX_HISTORY_DAYS,
            saved: data.history_limit_days,
        };
        age_row(
            rows,
            style,
            &history,
            &mut panel.history,
            &mut panel.history_error,
            sep,
            saves,
        );
    });
}

/// One age field: shows its error beside it, and asks to save when the field is left.
fn age_row(
    rows: &mut FormRows<'_>,
    style: &Style,
    field: &Field,
    text: &mut String,
    error: &mut Option<String>,
    sep: Separators,
    saves: &mut Saves,
) {
    let parsed =
        parse_whole_i64(text, sep).filter(|value| (field.low..=field.high).contains(value));
    *error = match parsed {
        Some(_) => None,
        None => Some(format!(
            "{}: enter whole {} from {} to {}.",
            field.label,
            field.unit_words,
            field.low,
            fmt::field(&field.high.to_string(), sep)
        )),
    };
    let response = parts::number_row(rows, style, field.label, text, field.unit, error.as_deref());
    if parts::committed(response.as_ref())
        && let Some(value) = parsed
        && value != field.saved
    {
        saves.ages.push((field.key, value));
    }
}

/// The third card: the room the sales history takes now and the most these settings allow.
fn disk_card(
    ui: &mut Ui,
    style: &Style,
    snapshot: &Snapshot,
    rows_held: Option<&Result<u64, String>>,
) {
    let sep = numbers::style(ui.ctx()).separators;
    dialog_form_card(ui, style, "Disk space", |rows| {
        rows.narrow("Now", |ui| match rows_held {
            None => {
                parts::mute(ui, style, fmt::MISSING);
            }
            Some(Ok(rows)) => match rows.checked_mul(DAY_ROW_BYTES) {
                Some(bytes) => {
                    parts::value(ui, style, &parts::sized(&size_text(bytes), sep));
                }
                None => {
                    parts::mute(ui, style, fmt::MISSING);
                }
            },
            Some(Err(error)) => {
                ui.label(
                    RichText::new(error.as_str())
                        .font(text::BODY.font())
                        .color(style.neg),
                );
            }
        });
        rows.narrow("At most", |ui| {
            let now = rows_held
                .and_then(|rows| rows.as_ref().ok())
                .and_then(|rows| rows.checked_mul(DAY_ROW_BYTES));
            // Until the rows are counted, the stored size could be the larger one.
            let planned = rows_held.and_then(|_| planned_total(snapshot));
            match planned.map(|future| now.map_or(future, |bytes| future.max(bytes))) {
                Some(bytes) => {
                    parts::value(ui, style, &parts::sized(&size_text(bytes), sep));
                }
                None => {
                    parts::mute(ui, style, fmt::MISSING);
                }
            }
        });
    });
}

/// The most the kept periods of the regions shown take, when a day's rows of any are known.
fn planned_total(snapshot: &Snapshot) -> Option<u64> {
    let data = &snapshot.data;
    if data.periods.all_regions {
        return planned_bytes(
            rows_of(&data.rows_a_day, EVERY_REGION)?,
            data.periods.every_region(),
        );
    }
    let mut total = None;
    for region in shown_regions(snapshot) {
        if let Some(rows) = data.rows_a_day.get(&region) {
            let bytes = planned_bytes(*rows, data.periods.of(region))?;
            total = Some(total.unwrap_or(0_u64).checked_add(bytes)?);
        }
    }
    total
}

/// The regions that have a row while all regions is off.
fn shown_regions(snapshot: &Snapshot) -> BTreeSet<u32> {
    snapshot
        .hubs
        .iter()
        .map(|hub| hub.region_id)
        .chain(snapshot.extras.iter().map(|(id, _)| *id))
        .collect()
}

/// Saves one region's period, or the one of them all.
fn save_period(
    store: &mut Store,
    shown: &BTreeSet<u32>,
    region: u32,
    days: i64,
) -> Result<(), String> {
    settle_periods(store, shown)?;
    if region == EVERY_REGION {
        return store
            .set_setting(KEY_KEEP_DAYS, &days.to_string())
            .map_err(|error| period_error(&error));
    }
    let mut regions = saved_periods(store)?.regions.unwrap_or_default();
    regions.insert(region, days);
    save_periods(store, &regions)
}

/// Turns all regions on or off without dropping a day. On, they take the longest period of the
/// regions, or the longest one ever saved when that would drop a stored day. Off, a region that
/// would drop days keeps the period all of them had, and so does every other region with days.
fn save_all_regions(
    cx: &mut Shared,
    ctx: &egui::Context,
    shown: &BTreeSet<u32>,
    on: bool,
) -> Result<(), String> {
    use markets::history_import::{days_dropped, split_every};
    settle_periods(&mut cx.store, shown)?;
    let periods = saved_periods(&mut cx.store)?;
    let mut regions = periods.regions.clone().unwrap_or_default();
    if on {
        let own = shown.iter().map(|region| periods.of(*region)).max();
        let own = own.unwrap_or(periods.every);
        let (dropped, _) = days_dropped(cx, None, None, Some(own))?;
        let days = if dropped == 0 { own } else { periods.longest() };
        save_period(&mut cx.store, shown, EVERY_REGION, days)?;
    } else {
        let stored = cx
            .store
            .regions_with_history()
            .map_err(|error| period_error(&error))?;
        // Counting reads the whole history, so only the few regions in use are counted. The others
        // just never get a shorter period.
        for region in stored {
            if !shown.contains(&region) {
                regions.insert(region, periods.of(region).max(periods.every));
            }
        }
        for region in shown {
            let own = periods.of(*region);
            let (dropped, _) = days_dropped(cx, Some(*region), Some(periods.every), Some(own))?;
            let longer = own.max(periods.every);
            regions.insert(*region, if dropped > 0 { longer } else { own });
        }
        save_periods(&mut cx.store, &regions)?;
        split_every(cx, ctx, shown)?;
    }
    cx.store
        .set_setting(KEY_ALL_REGIONS, if on { "1" } else { "0" })
        .map_err(|error| period_error(&error))
}

/// Adds a region at the default period, or at the one it still has from an earlier hub.
fn save_added(cx: &mut Shared, shown: &BTreeSet<u32>, region: u32) -> Result<(), String> {
    settle_periods(&mut cx.store, shown)?;
    let days = saved_periods(&mut cx.store)?.of(region);
    save_period(&mut cx.store, shown, region, days)?;
    let mut ids = extra_regions(&mut cx.store).map_err(|error| period_error(&error))?;
    if !ids.contains(&region) {
        ids.push(region);
    }
    save_extra_regions(&mut cx.store, &ids).map_err(|error| period_error(&error))
}

/// Removes an added region, its days and its period.
fn save_removed(
    cx: &mut Shared,
    ctx: &egui::Context,
    shown: &BTreeSet<u32>,
    region: u32,
) -> Result<(), String> {
    settle_periods(&mut cx.store, shown)?;
    let mut ids = extra_regions(&mut cx.store).map_err(|error| period_error(&error))?;
    ids.retain(|id| *id != region);
    save_extra_regions(&mut cx.store, &ids).map_err(|error| period_error(&error))?;
    let mut regions = saved_periods(&mut cx.store)?.regions.unwrap_or_default();
    regions.remove(&region);
    save_periods(&mut cx.store, &regions)?;
    markets::history_import::forget_region(cx, ctx, region)
}

/// Saves the values the cards collected, returning whether any was saved.
fn apply_saves(
    saves: &mut Saves,
    ctx: &egui::Context,
    snapshot: &Snapshot,
    cx: &mut Shared,
) -> bool {
    let shown = shown_regions(snapshot);
    let mut done = Vec::new();
    if let Some((region, days)) = saves.keep {
        done.push(save_period(&mut cx.store, &shown, region, days));
    }
    if let Some(on) = saves.all_regions {
        done.push(save_all_regions(cx, ctx, &shown, on));
    }
    if let Some(region) = saves.added {
        done.push(save_added(cx, &shown, region));
    }
    if let Some(region) = saves.removed {
        done.push(save_removed(cx, ctx, &shown, region));
    }
    let mut changed = !done.is_empty();
    for error in done.into_iter().filter_map(Result::err) {
        cx.notices
            .push(Notice::error(format!("Market data: {error}")));
    }
    for (key, value) in saves.ages.drain(..) {
        if save_text(&mut cx.store, &mut cx.notices, key, &value.to_string()) {
            changed = true;
        }
    }
    changed
}

/// Saves the extra region ids joined with commas; an empty list clears the setting.
fn save_extra_regions(store: &mut Store, ids: &[u32]) -> Result<(), StoreError> {
    if ids.is_empty() {
        return store.clear_setting(KEY_EXTRA_REGIONS);
    }
    let text = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    store.set_setting(KEY_EXTRA_REGIONS, &text)
}

/// The saved hubs' From and To, or the old Main run route's two stations when no hub is saved.
fn saved_hub_stations(store: &mut Store) -> Result<Vec<i64>, StoreError> {
    let hubs = store.hubs()?;
    if hubs.is_empty() {
        let setup = store.trade_route_setup("Main run")?;
        return Ok(vec![setup.from_station, setup.to_station]);
    }
    let mut stations = Vec::new();
    for hub in hubs {
        stations.push(hub.from_station);
        stations.push(hub.to_station);
    }
    Ok(stations)
}

/// Every saved hub's places grouped by region, each region once in the order first seen, with its
/// places' short names each once. A structure uses its known system's region. Without hubs, the
/// old Main run route. A place the game data does not name is left out.
fn hub_regions(cx: &mut Shared) -> Vec<HubRegion> {
    let firsts =
        match markets::history_import::route_places(&mut cx.store, cx.sde.as_ref(), &cx.session) {
            Ok(places) => places,
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Market data: could not read the saved hubs: {error}"
                )));
                return Vec::new();
            }
        };
    let mut regions: Vec<HubRegion> = Vec::new();
    for place in &firsts {
        let label = cx.session.place_label(place.place, cx.sde.as_ref());
        regions.push(HubRegion {
            region_id: place.region_id,
            name: place.region_name.clone(),
            stations: vec![markets::short_station(&label)],
        });
    }
    let stations = match saved_hub_stations(&mut cx.store) {
        Ok(stations) => stations,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Market data: could not read the saved hubs: {error}"
            )));
            return Vec::new();
        }
    };
    let Some(sde) = cx.sde.as_ref() else {
        return Vec::new();
    };
    for place in stations {
        let Some(system_id) = markets::freight::place_system(place, Some(sde), &cx.session) else {
            continue;
        };
        let Ok(Some(system)) = sde.system(system_id) else {
            continue;
        };
        let label = cx.session.place_label(place, Some(sde));
        let station = markets::short_station(&label);
        if let Some(region) = regions
            .iter_mut()
            .find(|region| region.region_id == system.region_id)
        {
            if !region.stations.contains(&station) {
                region.stations.push(station);
            }
        } else {
            regions.push(HubRegion {
                region_id: system.region_id,
                name: system.region_name,
                stations: vec![station],
            });
        }
    }
    regions
}

/// The rows a day times the days kept, times a row's bytes, when none of it overflows.
fn planned_bytes(rows_per_day: u64, keep_days: i64) -> Option<u64> {
    let keep = u64::try_from(keep_days).ok()?;
    rows_per_day.checked_mul(keep)?.checked_mul(DAY_ROW_BYTES)
}

/// A size in decimal units, one decimal dropped when it is zero.
pub(super) fn size_text(bytes: u64) -> String {
    const KB: u64 = 1_000;
    const MB: u64 = 1_000_000;
    const GB: u64 = 1_000_000_000;
    if bytes < KB {
        return format!("{bytes} B");
    }
    let (unit, label) = if bytes >= GB {
        (GB, "GB")
    } else if bytes >= MB {
        (MB, "MB")
    } else {
        (KB, "kB")
    };
    // Ten times any u64 fits u128.
    let tenths = u128::from(bytes)
        .saturating_mul(10)
        .div_euclid(u128::from(unit));
    let whole = tenths.div_euclid(10);
    let part = tenths.rem_euclid(10);
    if part == 0 {
        format!("{whole} {label}")
    } else {
        format!("{whole}.{part} {label}")
    }
}

/// A whole number typed with the player's separators, without a decimal part.
fn parse_whole_i64(text: &str, sep: Separators) -> Option<i64> {
    fmt::whole(text, sep).and_then(|value| i64::try_from(value).ok())
}

/// The saved text under `key`, or `None` when none was saved. A read that fails shows a notice.
fn stored(store: &mut Store, notices: &mut Vec<Notice>, key: &str) -> Option<String> {
    match store.setting(key) {
        Ok(value) => value,
        Err(error) => {
            notices.push(Notice::error(format!(
                "Market data: could not read {key}: {error}"
            )));
            None
        }
    }
}

/// Clears a saved value that cannot be used and says which key it was.
fn bad_value(store: &mut Store, notices: &mut Vec<Notice>, key: &str) {
    if let Err(error) = store.clear_setting(key) {
        notices.push(Notice::error(format!(
            "Market data: could not clear {key}: {error}"
        )));
    }
    notices.push(Notice::error(format!(
        "Market data: {key} has a value this page cannot use; using the default."
    )));
}

/// A saved whole number from `low` to `high`, or the default when it is missing or bad.
fn read_whole(
    store: &mut Store,
    notices: &mut Vec<Notice>,
    key: &str,
    default: i64,
    low: i64,
    high: i64,
) -> i64 {
    let Some(text) = stored(store, notices, key) else {
        return default;
    };
    match text.parse::<i64>() {
        Ok(value) if (low..=high).contains(&value) => value,
        _ => {
            bad_value(store, notices, key);
            default
        }
    }
}

/// Saves every region's period as [`saved_periods`] reads it now, each region with a stored day too.
fn settle_longer(store: &mut Store) -> Result<(), String> {
    settle_periods(store, &BTreeSet::new())?;
    let periods = saved_periods(store)?;
    let stored = store
        .regions_with_history()
        .map_err(|error| period_error(&error))?;
    let mut regions = periods.regions.clone().unwrap_or_default();
    for region in stored {
        regions.insert(region, periods.of(region));
    }
    save_periods(store, &regions)
}

/// The saved periods. A period this page cannot use shows a notice and is cleared, after one that
/// holds every stored day is saved in its place.
fn read_periods(store: &mut Store, notices: &mut Vec<Notice>) -> Option<Periods> {
    let days_bad = stored(store, notices, KEY_KEEP_DAYS).is_some_and(|text| {
        !text
            .parse::<i64>()
            .is_ok_and(|days| (MIN_KEEP_DAYS..=MAX_KEEP_DAYS).contains(&days))
    });
    let regions_bad =
        stored(store, notices, KEY_KEEP_REGIONS).is_some_and(|text| parse_periods(&text).is_none());
    if days_bad || regions_bad {
        match saved_periods(store) {
            // The period read in its place is saved first, so clearing the text shortens nothing.
            Ok(periods) => {
                save_text(store, notices, KEY_KEEP_DAYS, &periods.every.to_string());
            }
            Err(error) => {
                notices.push(Notice::error(format!("Market data: {error}")));
                return None;
            }
        }
        if regions_bad {
            bad_value(store, notices, KEY_KEEP_REGIONS);
        } else {
            notices.push(Notice::error(format!(
                "Market data: {KEY_KEEP_DAYS} had a value this page cannot use."
            )));
        }
    }
    let switch_bad = stored(store, notices, KEY_ALL_REGIONS)
        .is_some_and(|text| !matches!(text.as_str(), "0" | "1"));
    if switch_bad {
        // The longer periods are written down before the text is cleared and reads as off.
        if let Err(error) = settle_longer(store) {
            notices.push(Notice::error(format!("Market data: {error}")));
            return None;
        }
        bad_value(store, notices, KEY_ALL_REGIONS);
    }
    match saved_periods(store) {
        Ok(periods) => Some(periods),
        Err(error) => {
            notices.push(Notice::error(format!("Market data: {error}")));
            None
        }
    }
}

/// A saved number the page only reads, or `None` when it is missing or bad.
fn read_optional<T: std::str::FromStr>(
    store: &mut Store,
    notices: &mut Vec<Notice>,
    key: &str,
) -> Option<T> {
    let text = stored(store, notices, key)?;
    match text.parse::<T>() {
        Ok(value) => Some(value),
        Err(_) => {
            bad_value(store, notices, key);
            None
        }
    }
}

/// Saves a value, showing a notice when it cannot be saved. Returns whether it was saved.
fn save_text(store: &mut Store, notices: &mut Vec<Notice>, key: &str, value: &str) -> bool {
    match store.set_setting(key, value) {
        Ok(()) => true,
        Err(error) => {
            notices.push(Notice::error(format!(
                "Market data: could not save {key}: {error}"
            )));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        KEY_EXTRA_REGIONS, UpdatedTone, parse_extra_regions, parse_whole_i64, planned_bytes,
        size_text, updated_view,
    };
    use crate::kit::fmt::Separators;

    const NOW: i64 = 1_000_000;

    #[test]
    fn the_updated_value_names_the_day_a_run_fetches_or_why_it_failed() {
        let not_yet = updated_view(None, None, None);
        assert_eq!(not_yet.text, "Not yet");
        assert_eq!(not_yet.tone, UpdatedTone::Mute);
        assert_eq!(not_yet.hover, None);

        let saved = updated_view(Some(NOW - 3_600), None, None);
        assert_eq!(saved.text, "1970-01-12 12:46");
        assert_eq!(saved.tone, UpdatedTone::Text);

        let running = updated_view(Some(NOW - 3_600), Some((3, 365)), None);
        assert_eq!(running.text, "Day 3 of 365");
        assert_eq!(running.tone, UpdatedTone::Text);

        let failed = updated_view(None, None, Some("ESI answered with status 500"));
        assert_eq!(failed.text, "Failed");
        assert_eq!(failed.tone, UpdatedTone::Stale);
        assert_eq!(
            failed.hover.as_deref(),
            Some("ESI answered with status 500")
        );
    }

    #[test]
    fn extra_regions_skip_parts_that_do_not_parse() {
        assert_eq!(KEY_EXTRA_REGIONS, "market_data.extra_regions");
        assert_eq!(parse_extra_regions(""), Vec::<u32>::new());
        assert_eq!(parse_extra_regions("10000043"), vec![10_000_043]);
        assert_eq!(
            parse_extra_regions("abc, 10000043, ,10000032,10000043,!"),
            vec![10_000_043, 10_000_032]
        );
    }

    #[test]
    fn sizes_and_limits_are_whole_decimal_numbers() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(999), "999 B");
        assert_eq!(size_text(17_500_001), "17.5 MB");
        assert_eq!(size_text(21_000_275), "21 MB");
        assert_eq!(planned_bytes(1_555, 365), Some(23_838_150));
        assert_eq!(planned_bytes(1, -1), None);
    }

    #[test]
    fn typed_whole_numbers_follow_the_players_separators() {
        assert_eq!(parse_whole_i64("45", Separators::CommaDot), Some(45));
        assert_eq!(parse_whole_i64(" 1,440 ", Separators::CommaDot), Some(1440));
        assert_eq!(parse_whole_i64("1.440", Separators::DotComma), Some(1440));
        assert_eq!(parse_whole_i64("1 440", Separators::SpaceComma), Some(1440));
        assert_eq!(parse_whole_i64("1.5", Separators::CommaDot), None);
        assert_eq!(parse_whole_i64("-30", Separators::CommaDot), None);
        assert_eq!(parse_whole_i64("abc", Separators::CommaDot), None);
    }
}
