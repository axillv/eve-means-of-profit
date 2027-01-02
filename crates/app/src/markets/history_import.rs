//! The daily sales history download: EVE Ref's one file a day for the route's regions, each region
//! kept for its own period from the Market data section.
//!
//! One file holds every region, so a run asks for each day once and saves it for the regions that
//! lack it. The worker fetches one day at a time and saves it through its own database connection,
//! writing rows in chunks; the UI thread takes the day's saved answer and asks for the next day. A
//! region added or a period changed during a run is taken in before the next day. Days past their
//! period are dropped on the worker too, a few items at a time. The state lives
//! in the egui context, as the Markets page's update does, and `App::new` leaves it off until
//! `App::import_sales_history_at_start` turns it on.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use egui::Context;
use mop_core::industry::TypeId;
use mop_market::error::MarketError;
use mop_market::everef::{EverefRow, fetch_day};
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_market::history::HistoryDay;
use mop_sde::Sde;
use mop_store::Store;

use super::hub_update;
use crate::Shared;
use crate::session::Session;
use crate::setup::market_data;

/// The seconds between two day requests' starts.
const REQUEST_GAP_SECS: i64 = 1;
/// The seconds between two planning passes while no run is going.
const PLAN_GAP_SECS: i64 = 1;
/// The seconds between two idle checks while no run is going: a changed Keep, changed hubs or a new
/// day is then seen within a minute without redrawing every frame.
const IDLE_GAP_SECS: i64 = 60;
/// The seconds after a run ends before another may start.
const RETRY_GAP_SECS: i64 = 3_600;
/// How long one job drops rows before the worker's other jobs get their turn.
const PRUNE_SLICE: Duration = Duration::from_secs(2);
/// The fewest and most item ids one step covers, and where each pass starts. Each step is one
/// transaction.
const PRUNE_ITEMS_MIN: TypeId = 5;
const PRUNE_ITEMS_MAX: TypeId = 1_000;
const PRUNE_ITEMS_START: TypeId = 40;
/// The seconds one [`hold`] lasts without another.
const HOLD_SECS: i64 = 2;
/// The seconds in a whole UTC day.
const DAY_SECS: i64 = 86_400;
/// The fewest and most rows one save transaction writes, and where each run starts.
const SAVE_ROWS_MIN: usize = 100;
const SAVE_ROWS_MAX: usize = 2_000;
const SAVE_ROWS_START: usize = 500;
/// The shortest and longest pause between two save chunks: SQLite waits by polling, so without the
/// pause a write from the window could wait very long.
const SAVE_PAUSE_MIN: Duration = Duration::from_millis(5);
const SAVE_PAUSE_MAX: Duration = Duration::from_millis(100);

const KEY_HAVE_FROM: &str = "market_data.have_from";
const KEY_HAVE_TO: &str = "market_data.have_to";
const KEY_HAVE_REGIONS: &str = "market_data.have_regions";
const KEY_UPDATED_AT: &str = "market_data.updated_at";
/// The first and last day held of each region, as `region:from:to` joined with commas. It replaces
/// the one range for all regions that `have_from`, `have_to` and `have_regions` held.
const KEY_HELD: &str = "market_data.held";
/// The region id that stands for every region. No region of the game has it.
const EVERY_REGION: u32 = 0;
/// The days an item on a hub keeps before its hub's last update, whatever its region's period: the
/// 30 its prices are compared with, and two for days not published yet.
const HUB_ITEM_DAYS: i64 = 32;

/// What a day's request could not do because its date cannot be written.
const OUT_OF_RANGE: &str = "The sales history day is out of range.";
/// The failure when the worker's day ends without sending an answer.
const WORKER_STOPPED: &str = "The background worker has stopped. Restart the app.";

/// The client the days are read through. A local wrapper lets an `Arc` implement the feed trait,
/// so the state and the worker can share one client.
#[derive(Clone)]
pub(super) struct Client(pub(super) Arc<dyn BytesHttp + Send + Sync>);

impl BytesHttp for Client {
    fn get_bytes(
        &self,
        url: &str,
        if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        self.0.get_bytes(url, if_none_match)
    }
}

/// What one day's request did.
enum Outcome {
    /// The day's rows and bookkeeping are saved.
    Saved,
    /// EVE Ref asked us to slow down; the same day is asked again after its seconds.
    RateLimited { seconds: u64 },
    /// Any other failure, already worded.
    Failed(String),
}

/// The worker's answer for one day.
struct Answer {
    day: i64,
    outcome: Outcome,
}

/// The first and last day held of each region, both included. [`EVERY_REGION`] covers them all.
type Held = BTreeMap<u32, (i64, i64)>;

/// One day a run asks for and the regions that lack it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Need {
    day: i64,
    regions: Vec<u32>,
}

/// The regions to hold and the days to keep of each; only [`EVERY_REGION`] with every region.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    keep: BTreeMap<u32, i64>,
    /// The days to keep of a region that is not in `keep`, such as a deleted hub's.
    others: i64,
}

/// Whether the worker is saving a day, and whether the pages have not been told about saved days.
#[derive(Default)]
struct Saves {
    /// Whether a day's save on the worker has taken or is taking the database write lock.
    saving: bool,
    /// Whether days were saved on the worker and the pages have not been told yet.
    untold: bool,
    /// The day count the last mid-run note was for, so one step tells the pages once.
    noted_step: Option<usize>,
}

/// The one run's state, kept between frames.
///
/// Held ranges change only inside a write transaction, on disk and in `Inner` together. The lock
/// order is database first, then `Inner`, and nobody waits for the database while holding `Inner`.
struct Inner {
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
    bytes: Option<Arc<dyn BytesHttp + Send + Sync>>,
    /// Whether `App::import_sales_history_at_start` has turned the import on.
    enabled: bool,
    /// Whether a day's request is on the worker.
    busy: bool,
    /// Whether a run is going, between its day requests too.
    running: bool,
    /// The worker's saves and what the pages have not been told about.
    saves: Saves,
    /// The rows the next save transaction writes, kept from one day to the next.
    rows_a_save: usize,
    /// When the last run ended, for the hour between runs.
    last_ended: Option<i64>,
    /// The last failure's words, shown in the Market data section.
    failure: Option<String>,
    /// What the last plan was for, compared before each request.
    wanted: Option<Wanted>,
    /// The days this run still asks for, in order, each with the regions that lack it.
    remaining: VecDeque<Need>,
    /// The day on the worker and the regions it is for.
    asked: Option<Need>,
    /// How many days this run asks for.
    total: usize,
    /// How many of them are done.
    done: usize,
    /// The earliest clock time the next request may start.
    next_at: i64,
    /// The first and last day held of each region, moved as days are saved.
    held: Held,
    /// Days saved this run that do not touch their region's held range yet.
    loose: BTreeMap<u32, BTreeSet<i64>>,
    /// The rows of each region's newest days saved this run, to see whether a file was still filling.
    recent: BTreeMap<(u32, i64), u64>,
    /// Yesterday of the run's start, for the quiet end of a missing newest day.
    yesterday: i64,
    /// The day and periods a planning pass pruned for, so it runs once for each.
    pruned: Option<(i64, Wanted)>,
    /// The rows on their way out.
    pruning: Option<Pruning>,
    /// The job that drops them, while it waits for the worker or is on it.
    prune_job: Option<PruneStage>,
    /// The item ids the next step covers, kept from one job to the next of the same pass.
    prune_items: TypeId,
    /// Why the last job that dropped rows stopped, until a later one drops them all.
    prune_failure: Option<String>,
    /// Until when nothing is fetched or dropped, while the player is asked about a deletion.
    hold_until: Option<i64>,
    /// The clock time of the last planning pass, so settings are read at most once a second.
    last_planned: Option<i64>,
}

/// The state's handle, kept in the egui context.
#[derive(Clone)]
struct Handle {
    inner: Arc<Mutex<Inner>>,
}

fn state_key() -> egui::Id {
    egui::Id::new("markets sales history import")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn handle(ctx: &Context) -> Handle {
    if let Some(held) = ctx.data(|data| data.get_temp::<Handle>(state_key())) {
        return held;
    }
    let (tx, rx) = mpsc::channel();
    let made = Handle {
        inner: Arc::new(Mutex::new(Inner {
            tx,
            rx,
            bytes: None,
            enabled: false,
            busy: false,
            running: false,
            saves: Saves::default(),
            rows_a_save: SAVE_ROWS_START,
            last_ended: None,
            failure: None,
            wanted: None,
            remaining: VecDeque::new(),
            asked: None,
            total: 0,
            done: 0,
            next_at: 0,
            held: Held::new(),
            loose: BTreeMap::new(),
            recent: BTreeMap::new(),
            yesterday: 0,
            pruned: None,
            pruning: None,
            prune_job: None,
            prune_items: PRUNE_ITEMS_START,
            prune_failure: None,
            hold_until: None,
            last_planned: None,
        })),
    };
    ctx.data_mut(|data| data.insert_temp(state_key(), made.clone()));
    made
}

/// Sets the client and turns the import on. `App::new` never calls it.
pub fn enable(_cx: &mut Shared, ctx: &Context, bytes: Arc<dyn BytesHttp + Send + Sync>) {
    let held = handle(ctx);
    let mut inner = lock(&held.inner);
    inner.bytes = Some(bytes);
    inner.enabled = true;
    drop(inner);
    ctx.request_repaint();
}

/// Swaps the client without changing whether the import is on, for tests.
pub fn set_client(ctx: &Context, bytes: Arc<dyn BytesHttp + Send + Sync>) {
    lock(&handle(ctx).inner).bytes = Some(bytes);
}

/// The day a run is fetching, one more than its done days, and the run's total. `None` when no
/// run is going.
pub fn progress(ctx: &Context) -> Option<(usize, usize)> {
    let held = handle(ctx);
    let inner = lock(&held.inner);
    if inner.running && inner.total > 0 {
        Some((
            inner.done.checked_add(1).unwrap_or(inner.total),
            inner.total,
        ))
    } else {
        None
    }
}

/// The last run's failure text, until a later day is saved. Without one and while no run is going,
/// why old days could not be dropped, until they are.
pub fn failure(ctx: &Context) -> Option<String> {
    let held = handle(ctx);
    let inner = lock(&held.inner);
    let prune = inner.prune_failure.as_ref().filter(|_| !inner.running);
    inner.failure.as_ref().or(prune).cloned()
}

/// Poses a run's progress for the status line's tests.
#[cfg(test)]
pub(crate) fn set_progress_for_test(ctx: &Context, done: usize, total: usize) {
    let held = handle(ctx);
    let mut inner = lock(&held.inner);
    inner.running = true;
    inner.done = done;
    inner.total = total;
}

/// Runs a test's action just after the worker opened its store, before writing rows.
#[cfg(test)]
type AfterOpen = (PathBuf, Box<dyn FnOnce() + Send>);
#[cfg(test)]
pub(crate) static AFTER_OPEN: Mutex<Option<AfterOpen>> = Mutex::new(None);

/// Whether a run is going.
pub fn running(ctx: &Context) -> bool {
    lock(&handle(ctx).inner).running
}

/// Whether rows past their period are still on their way out.
pub fn pruning(ctx: &Context) -> bool {
    let held = handle(ctx);
    let inner = lock(&held.inner);
    inner.pruning.is_some() || inner.prune_job.is_some()
}

/// Whether a day's request is out.
pub(crate) fn busy(ctx: &Context) -> bool {
    lock(&handle(ctx).inner).busy
}

/// Asks the import to plan and start at once by clearing the second between planning passes and
/// the hour after a run. A wait EVE Ref asked for after a rate limit stays.
pub fn request(ctx: &Context) {
    let held = handle(ctx);
    {
        let mut inner = lock(&held.inner);
        inner.last_planned = None;
        inner.last_ended = None;
    }
    ctx.request_repaint();
}

/// Holds the import still for a moment, so the days a question names stay the days there are. The
/// question asks again in each frame it shows.
pub(crate) fn hold(ctx: &Context, now: i64) {
    lock(&handle(ctx).inner).hold_until = now.checked_add(HOLD_SECS);
}

/// Lets the import go on at once after [`hold`], and plan with what was saved.
pub(crate) fn release(ctx: &Context) {
    {
        let held = handle(ctx);
        let mut inner = lock(&held.inner);
        inner.hold_until = None;
        inner.last_planned = None;
    }
    ctx.request_repaint();
}

/// Takes in the answers of finished days, then plans and starts or continues a run.
pub fn tick(cx: &mut Shared, ctx: &Context) {
    let held = handle(ctx);
    if !lock(&held.inner).enabled {
        cx.store.hold_data_version(false);
        return;
    }
    let answers: Vec<Answer> = lock(&held.inner).rx.try_iter().collect();
    for answer in answers {
        apply(cx, ctx, &held, answer);
    }
    let writing = {
        let inner = lock(&held.inner);
        inner.saves.saving || inner.prune_job == Some(PruneStage::Dropping)
    };
    cx.store.hold_data_version(writing);
    tick_step(cx, ctx, &held);
    // After the step, so a day's request goes before the rows that leave.
    queue_prune(cx, &held);
    note_saves(cx, &held);
}

/// One frame of the import after checking it is turned on and taking the answers in.
fn tick_step(cx: &mut Shared, ctx: &Context, held: &Handle) {
    let now = (cx.clock)();
    if lock(&held.inner)
        .hold_until
        .is_some_and(|until| now < until)
    {
        ctx.request_repaint_after(Duration::from_secs(1));
        return;
    }
    let (busy, running) = {
        let mut inner = lock(&held.inner);
        // A passed hold is taken away here, as the worker has no clock to compare it with.
        inner.hold_until = None;
        (inner.busy, inner.running)
    };
    if busy {
        wake_later(ctx, held, now);
        return;
    }
    if running {
        if !changed(cx, held, now) {
            pump(cx, ctx, held, now);
            wake_later(ctx, held, now);
            return;
        }
        // Every day saved so far is in the held ranges, so the new plan only asks for the rest.
        {
            let mut inner = lock(&held.inner);
            inner.running = false;
            inner.remaining.clear();
            inner.last_ended = None;
            inner.last_planned = None;
        }
        note_saves(cx, held);
    }
    // The saved hubs' structures and their systems are only known once the session has loaded.
    // Planning before then would read a structure hub as having no region and start the whole year
    // over, only to start it again when the session arrived.
    if !cx.session.loaded() {
        wake_later(ctx, held, now);
        return;
    }
    if !plan_due(held, now) {
        wake_later(ctx, held, now);
        return;
    }
    lock(&held.inner).last_planned = Some(now);
    let planned = plan(cx, held);
    let plan = match planned {
        Ok(plan) => plan,
        Err(text) => {
            end_run(held, now, Some(text));
            wake_later(ctx, held, now);
            return;
        }
    };
    let mut inner = lock(&held.inner);
    if inner.running || inner.busy || plan.needs.is_empty() || !due(inner.last_ended, now) {
        drop(inner);
        wake_later(ctx, held, now);
        return;
    }
    begin(&mut inner, plan, now);
    drop(inner);
    pump(cx, ctx, held, now);
    wake_later(ctx, held, now);
}

/// Tells the window's store once about days saved on the worker: when a run has done 7, 30 or 90
/// days, and when no run is going any more. Pages read the whole history again on a revision rise.
fn note_saves(cx: &mut Shared, held: &Handle) {
    let due = {
        let mut inner = lock(&held.inner);
        let step = matches!(inner.done, 7 | 30 | 90) && inner.saves.noted_step != Some(inner.done);
        if inner.saves.untold && (!inner.running || step) {
            inner.saves.untold = false;
            inner.saves.noted_step = inner.running.then_some(inner.done);
            true
        } else {
            false
        }
    };
    if due {
        cx.store.note_outside_saves();
    }
}

/// Whether the second since the last planning pass has passed, so settings are read at most once a
/// second.
fn plan_due(held: &Handle, now: i64) -> bool {
    match lock(&held.inner)
        .last_planned
        .and_then(|at| at.checked_add(PLAN_GAP_SECS))
    {
        Some(next) => now >= next,
        None => true,
    }
}

/// Asks egui for a frame when the import next has something to do. Without it an idle window would
/// stand still between requests and before the hourly and daily checks.
fn wake_later(ctx: &Context, held: &Handle, now: i64) {
    let wait = {
        let inner = lock(&held.inner);
        wake_after(inner.enabled, inner.running, inner.busy, inner.next_at, now)
    };
    if let Some(seconds) = wait {
        let seconds = u64::try_from(seconds).unwrap_or(0);
        ctx.request_repaint_after(Duration::from_secs(seconds));
    }
}

/// The seconds until the import next has something to do: the rest of the gap between requests or
/// of a rate-limit wait while a run is going, and an idle check once a minute while no run is going,
/// so a changed Keep or hub and a new day are seen soon after. A wait is never more than an hour,
/// so the daily fetch is not missed. `None` when the import is off.
fn wake_after(enabled: bool, running: bool, busy: bool, next_at: i64, now: i64) -> Option<i64> {
    if !enabled {
        return None;
    }
    if !running {
        return Some(IDLE_GAP_SECS);
    }
    let wait = if busy {
        // The worker asks for a frame when its answer is ready.
        RETRY_GAP_SECS
    } else {
        next_at.checked_sub(now).unwrap_or(RETRY_GAP_SECS)
    };
    Some(wait.clamp(0, RETRY_GAP_SECS))
}

/// Whether a region or a period changed since the run was planned, asked at most once a second. A
/// read that fails leaves the run as it is.
fn changed(cx: &mut Shared, held: &Handle, now: i64) -> bool {
    if !plan_due(held, now) {
        return false;
    }
    let planned = {
        let mut inner = lock(&held.inner);
        inner.last_planned = Some(now);
        inner.wanted.clone()
    };
    let Ok(ranges) = load_held(cx) else {
        return false;
    };
    match wanted_of(cx, &ranges) {
        Ok(wanted) => planned != wanted,
        Err(_) => false,
    }
}

/// What the wanted windows and the held ranges say the next run must fetch.
struct Plan {
    wanted_to: i64,
    held: Held,
    /// The rows each region had on its newest day.
    usual: BTreeMap<u32, u64>,
    needs: Vec<Need>,
}

/// Reads the wanted windows and the held ranges, prunes and narrows the ranges first, and lists the
/// days still missing.
fn plan(cx: &mut Shared, handle: &Handle) -> Result<Plan, String> {
    let now = (cx.clock)();
    let today = now.div_euclid(DAY_SECS);
    let wanted_to = today
        .checked_sub(1)
        .ok_or_else(|| OUT_OF_RANGE.to_owned())?;
    let mut stored = load_held(cx)?;
    if !market_data::periods_are_settled(&cx.store)? {
        let before = stored.clone();
        trim_filling(cx, &mut stored)?;
        if stored != before {
            save_held(cx, &stored)?;
        }
    }
    let Some(wanted) = wanted_of(cx, &stored)? else {
        // A route whose stations are not in the game data yet has no regions to fetch. The held
        // ranges and rows stay as they are.
        return Ok(Plan {
            wanted_to,
            held: stored,
            usual: BTreeMap::new(),
            needs: Vec::new(),
        });
    };
    settle_periods(cx, &wanted, &stored)?;
    let mut held = held_for(&wanted, &stored);
    for (region, range) in &mut held {
        // A region list held beside every region is cut as that one period cuts it.
        let keep = wanted
            .keep
            .get(region)
            .or_else(|| wanted.keep.get(&EVERY_REGION))
            .copied()
            .unwrap_or(wanted.others);
        let from = first_day(today, keep)?;
        *range = (range.0.max(from), range.1.min(wanted_to));
    }
    held.retain(|_, (from, to)| from <= to);
    // The ranges are saved before the rows go: a crash between the two leaves rows no range names,
    // which the next prune drops, and never a range over rows that are gone.
    if held != stored {
        save_held(cx, &held)?;
    }
    {
        // A region added or a period changed is fetched at once, without the hour after a run.
        let mut inner = lock(&handle.inner);
        if inner.wanted.as_ref() != Some(&wanted) {
            inner.last_ended = None;
        }
        inner.wanted = Some(wanted.clone());
    }
    start_prune(handle, &wanted, today);
    let needs = needs_of(&wanted, &held, today, wanted_to)?;
    Ok(Plan {
        wanted_to,
        held,
        usual: market_data::rows_a_day(&cx.store)?,
        needs,
    })
}

/// The first day a period of `keep` days holds.
fn first_day(today: i64, keep: i64) -> Result<i64, String> {
    today
        .checked_sub(keep)
        .ok_or_else(|| OUT_OF_RANGE.to_owned())
}

/// The regions to hold and their periods. `None` when no region is known yet.
fn wanted_of(cx: &mut Shared, held: &Held) -> Result<Option<Wanted>, String> {
    let choice = market_data::saved_periods(&mut cx.store)?;
    let others = choice.longest();
    if choice.all_regions {
        return Ok(Some(Wanted {
            keep: BTreeMap::from([(EVERY_REGION, choice.every_region())]),
            others,
        }));
    }
    let mut computed = regions_of(cx)?;
    if computed.incomplete {
        // A hub in a structure whose system is not known yet has no region to add, and may never
        // have one. Keep every held region, take the known ones, and add the missing region once
        // its structure is known.
        for region in held.keys().filter(|region| **region != EVERY_REGION) {
            if !computed.regions.contains(region) {
                computed.regions.push(*region);
            }
        }
    }
    if computed.regions.is_empty() {
        return Ok(None);
    }
    Ok(Some(Wanted {
        keep: computed
            .regions
            .iter()
            .map(|region| (*region, choice.of(*region)))
            .collect(),
        others,
    }))
}

/// Takes the newest days off ranges an earlier version saved over files that were still filling up.
fn trim_filling(cx: &Shared, held: &mut Held) -> Result<(), String> {
    let mut days: BTreeMap<i64, BTreeMap<u32, u64>> = BTreeMap::new();
    for (region, range) in held {
        for _ in 0..2 {
            let mut rows = Vec::new();
            for back in 0..3 {
                let Some(day) = range.1.checked_sub(back).filter(|day| *day >= range.0) else {
                    break;
                };
                if let std::collections::btree_map::Entry::Vacant(entry) = days.entry(day) {
                    entry.insert(
                        cx.store
                            .day_rows_by_region(day)
                            .map_err(|error| save_error(&error))?,
                    );
                }
                rows.push(days.get(&day).map_or(0, |found| rows_in(found, *region)));
            }
            let Some((newest, older)) = rows.split_first() else {
                break;
            };
            if !older.iter().any(|usual| is_thin(*newest, *usual)) {
                break;
            }
            let Some(before) = range.1.checked_sub(1) else {
                break;
            };
            range.1 = before;
        }
    }
    Ok(())
}

/// Writes down each region's period the first time a plan runs, so a region added later starts at
/// the default instead of taking the period all regions shared. The newest held day's rows give the
/// disk sizes their first numbers.
fn settle_periods(cx: &mut Shared, wanted: &Wanted, held: &Held) -> Result<(), String> {
    if market_data::periods_are_settled(&cx.store)? {
        return Ok(());
    }
    let mut regions: BTreeSet<u32> = wanted.keep.keys().chain(held.keys()).copied().collect();
    regions.remove(&EVERY_REGION);
    // Each region's rows on its own newest day: another region's may be a day still filling up.
    let newest: BTreeSet<i64> = held.values().map(|(_, to)| *to).collect();
    let mut usual = BTreeMap::new();
    for day in newest {
        let rows = cx
            .store
            .day_rows_by_region(day)
            .map_err(|error| save_error(&error))?;
        let every = held.get(&EVERY_REGION).is_some_and(|(_, to)| *to == day);
        usual.extend(
            rows.into_iter()
                .filter(|(region, _)| every || held.get(region).is_some_and(|(_, to)| *to == day)),
        );
    }
    if !usual.is_empty() {
        market_data::save_rows_a_day(&mut cx.store, &usual)?;
    }
    market_data::settle_periods(&mut cx.store, &regions)
}

/// The held ranges the wanted regions start from. A region no longer wanted loses its range, as its
/// newer days stop coming. When every region was held and only some are wanted now, each takes that
/// range.
fn held_for(wanted: &Wanted, stored: &Held) -> Held {
    if wanted.keep.contains_key(&EVERY_REGION) {
        return stored.clone();
    }
    let every = stored.get(&EVERY_REGION).copied();
    let mut held = Held::new();
    for region in wanted.keep.keys() {
        let own = stored.get(region).copied();
        if let Some(range) = own
            .zip(every)
            .map_or(own.or(every), |(own, every)| Some(joined(own, every)))
        {
            held.insert(*region, range);
        }
    }
    held
}

/// Two held ranges as one when they touch, else the longer one.
fn joined(one: (i64, i64), other: (i64, i64)) -> (i64, i64) {
    let (first, second) = if one.0 <= other.0 {
        (one, other)
    } else {
        (other, one)
    };
    if first.1.checked_add(1).is_none_or(|next| second.0 <= next) {
        return (first.0, first.1.max(second.1));
    }
    let length = |range: (i64, i64)| range.1.checked_sub(range.0);
    if length(first) > length(second) {
        first
    } else {
        second
    }
}

/// The first day each item a hub shows keeps in both ends' regions, whatever the period: the days
/// its prices are compared with, counted back from its own last update.
fn kept_longer(store: &mut Store, today: i64) -> Result<BTreeMap<(u32, TypeId), i64>, String> {
    let mut longer = BTreeMap::new();
    for shown in hub_update::shown_items(store).map_err(|error| save_error(&error))? {
        let updated = shown.fetched_at.div_euclid(DAY_SECS);
        // A pair nobody saved is only looked at for a while.
        if !shown.hub && first_day(today, HUB_ITEM_DAYS)? > updated {
            continue;
        }
        for (type_id, fetched_at) in &shown.items {
            let first = first_day(fetched_at.div_euclid(DAY_SECS).min(today), HUB_ITEM_DAYS)?;
            for region in [shown.from_region, shown.to_region] {
                longer
                    .entry((region, *type_id))
                    .and_modify(|held: &mut i64| *held = first.min(*held))
                    .or_insert(first);
            }
        }
    }
    Ok(longer)
}

/// Rows leaving in steps on the worker. The held ranges are cut before the first step and a new
/// start of the app prunes again, so stopping halfway loses nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pruning {
    wanted: Wanted,
    today: i64,
    /// The first item of the next step.
    next: TypeId,
}

/// Starts dropping the rows outside each region's period, once for each day and list of periods.
/// The items a hub shows keep the days their prices are compared with.
fn start_prune(handle: &Handle, wanted: &Wanted, today: i64) {
    {
        let inner = lock(&handle.inner);
        // A prune still going says what is leaving now; what an earlier one did no longer counts.
        let last = match &inner.pruning {
            Some(going) => Some((going.today, &going.wanted)),
            None => inner.pruned.as_ref().map(|(day, done)| (*day, done)),
        };
        if last.is_some_and(|(day, periods)| day == today && periods == wanted) {
            return;
        }
    }
    let mut inner = lock(&handle.inner);
    inner.pruned = None;
    // A light pass leaves a large step, which could hold the write lock long in a heavy one.
    inner.prune_items = PRUNE_ITEMS_START;
    inner.pruning = Some(Pruning {
        wanted: wanted.clone(),
        today,
        next: 0,
    });
}

/// Queues a job that drops rows while any are left, one at a time. The worker asks for a frame
/// after every job, and that frame queues the next one.
fn queue_prune(cx: &Shared, handle: &Handle) {
    {
        let mut inner = lock(&handle.inner);
        if inner.pruning.is_none() || inner.prune_job.is_some() || inner.hold_until.is_some() {
            return;
        }
        inner.prune_job = Some(PruneStage::Queued);
    }
    let job = PruneJob {
        handle: handle.clone(),
        data_dir: cx.data_dir.clone(),
        now: (cx.clock)(),
    };
    // A worker that has stopped drops the job, which clears its mark. The next download says so.
    cx.worker.run(Box::new(move || job.run()));
}

/// Where the job that drops rows is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PruneStage {
    /// It waits for the worker.
    Queued,
    /// It is on the worker and writes.
    Dropping,
}

/// One slice of dropping rows on the worker. The worker runs one job at a time, so no day is saved
/// meanwhile.
struct PruneJob {
    handle: Handle,
    data_dir: PathBuf,
    now: i64,
}

impl PruneJob {
    fn run(self) {
        lock(&self.handle.inner).prune_job = Some(PruneStage::Dropping);
        let result = Store::open(&self.data_dir.join(crate::USER_DB), self.now)
            .map_err(|error| save_error(&error))
            .and_then(|opened| {
                let mut store = opened.store;
                let mut pause = |duration: Duration| thread::sleep(duration);
                prune_slice(&mut store, &self.handle, PRUNE_SLICE, &mut pause)
            });
        if let Err(text) = result {
            // The next planning pass starts over.
            let mut inner = lock(&self.handle.inner);
            inner.pruning = None;
            inner.prune_failure = Some(text);
        }
    }
}

impl Drop for PruneJob {
    /// Clears the job's mark, also when it panicked or never ran.
    fn drop(&mut self) {
        lock(&self.handle.inner).prune_job = None;
    }
}

/// The items a hub shows, kept from step to step until another connection writes.
#[derive(Default)]
struct KeptLonger {
    /// The store's data version and the day the items were read at.
    read_at: Option<(u64, i64)>,
    items: BTreeMap<(u32, TypeId), i64>,
}

/// Drops rows step by step until none are left, `slice` has passed or the rows may not leave now.
/// It pauses after each step, so a write from the window does not wait long.
fn prune_slice(
    store: &mut Store,
    handle: &Handle,
    slice: Duration,
    pause: &mut dyn FnMut(Duration),
) -> Result<(), String> {
    let began = Instant::now();
    let mut longer = KeptLonger::default();
    loop {
        let started = Instant::now();
        let items = lock(&handle.inner).prune_items;
        if !prune_step(store, handle, &mut longer, items)? || began.elapsed() >= slice {
            return Ok(());
        }
        pause(started.elapsed().clamp(SAVE_PAUSE_MIN, SAVE_PAUSE_MAX));
    }
}

/// The item ids the next step covers, from how long this one's deletes took: slow ones halve them,
/// not under the fewest; quick ones add a quarter, not over the most. The commit does not count: on
/// a slow disk it takes as long for a few items, so smaller steps would only add commits.
fn next_items(items: TypeId, took: Duration) -> TypeId {
    if took > Duration::from_millis(50) {
        items
            .checked_div(2)
            .unwrap_or(PRUNE_ITEMS_MIN)
            .max(PRUNE_ITEMS_MIN)
    } else if took < Duration::from_millis(25) {
        items
            .checked_div(4)
            .and_then(|more| items.checked_add(more))
            .unwrap_or(PRUNE_ITEMS_MAX)
            .min(PRUNE_ITEMS_MAX)
    } else {
        items
    }
}

/// The rows to drop now: none while the player is asked about a deletion.
fn leaving(handle: &Handle) -> Option<Pruning> {
    let inner = lock(&handle.inner);
    if inner.hold_until.is_some() {
        return None;
    }
    inner.pruning.clone()
}

/// Reads what leaves and drops the rows of the next few items. `false` when none may leave any more.
fn prune_step(
    store: &mut Store,
    handle: &Handle,
    longer: &mut KeptLonger,
    items: TypeId,
) -> Result<bool, String> {
    let Some(going) = leaving(handle) else {
        return Ok(false);
    };
    let read_at = (store.data_version(), going.today);
    if longer.read_at != Some(read_at) {
        longer.items = kept_longer(store, going.today)?;
        longer.read_at = Some(read_at);
    }
    drop_items(store, handle, going, longer, items)
}

/// Drops the rows of the next few items of `going` in one transaction, when nothing it was read
/// from has changed. `false` when none are left.
fn drop_items(
    store: &mut Store,
    handle: &Handle,
    going: Pruning,
    longer: &KeptLonger,
    items: TypeId,
) -> Result<bool, String> {
    let mut deletes = Duration::ZERO;
    let dropped = store
        .in_one_save(|store| -> Result<Option<Option<TypeId>>, String> {
            // The window may have changed the periods, asked the player or saved new items of a hub
            // since. Nothing more changes once this transaction has begun, so look again here.
            let read_at = Some((store.data_version(), going.today));
            if longer.read_at != read_at || leaving(handle).as_ref() != Some(&going) {
                return Ok(None);
            }
            let first = store
                .next_history_type(going.next)
                .map_err(|error| save_error(&error))?;
            let Some(first) = first else {
                return Ok(Some(None));
            };
            let last = first.checked_add(items).unwrap_or(TypeId::MAX);
            let started = Instant::now();
            prune_rows(store, &going, &longer.items, first..=last)?;
            deletes = started.elapsed();
            Ok(Some(last.checked_add(1)))
        })
        .map_err(|error| save_error(&error))??;
    let Some(next) = dropped else {
        return Ok(true);
    };
    let mut inner = lock(&handle.inner);
    if inner.pruning.as_ref() != Some(&going) {
        // Other periods since: their own rows leave from the first item on.
        return Ok(true);
    }
    if let Some(next) = next {
        inner.prune_items = next_items(items, deletes);
        inner.pruning = Some(Pruning { next, ..going });
        Ok(true)
    } else {
        inner.pruning = None;
        inner.pruned = Some((going.today, going.wanted));
        // An earlier try that failed no longer matters.
        inner.prune_failure = None;
        Ok(false)
    }
}

/// One step of a prune: every region's rows of a few items.
fn prune_rows(
    store: &mut Store,
    going: &Pruning,
    longer: &BTreeMap<(u32, TypeId), i64>,
    types: RangeInclusive<TypeId>,
) -> Result<(), String> {
    let (wanted, today) = (&going.wanted, going.today);
    if let Some(keep) = wanted.keep.get(&EVERY_REGION) {
        store
            .prune_day_history(first_day(today, *keep)?, longer, types)
            .map_err(|error| save_error(&error))?;
        return Ok(());
    }
    for (region, keep) in &wanted.keep {
        store
            .prune_region_history(*region, first_day(today, *keep)?, longer, types.clone())
            .map_err(|error| save_error(&error))?;
    }
    let regions: Vec<u32> = wanted.keep.keys().copied().collect();
    store
        .prune_other_regions(&regions, first_day(today, wanted.others)?, longer, types)
        .map_err(|error| save_error(&error))?;
    Ok(())
}

/// Every day some region lacks, each once with the regions that lack it: first the days newer than
/// a held range, oldest first, then the older ones, newest first.
fn needs_of(wanted: &Wanted, held: &Held, today: i64, wanted_to: i64) -> Result<Vec<Need>, String> {
    let mut forward: BTreeMap<i64, Vec<u32>> = BTreeMap::new();
    let mut back: BTreeMap<i64, Vec<u32>> = BTreeMap::new();
    for (region, keep) in &wanted.keep {
        let from = first_day(today, *keep)?;
        let held_from = match held.get(region) {
            Some((held_from, held_to)) => {
                let next = held_to
                    .checked_add(1)
                    .ok_or_else(|| OUT_OF_RANGE.to_owned())?;
                for day in next..=wanted_to {
                    forward.entry(day).or_default().push(*region);
                }
                *held_from
            }
            None => today,
        };
        for day in from..held_from {
            back.entry(day).or_default().push(*region);
        }
    }
    let mut needs = Vec::new();
    for (day, mut regions) in forward {
        if let Some(more) = back.remove(&day) {
            regions.extend(more);
        }
        needs.push(Need { day, regions });
    }
    needs.extend(
        back.into_iter()
            .rev()
            .map(|(day, regions)| Need { day, regions }),
    );
    Ok(needs)
}

/// One place the daily sales history covers: the station or structure, its region's id and its
/// region's name.
pub(crate) struct RoutePlace {
    pub(crate) place: i64,
    pub(crate) region_id: u32,
    pub(crate) region_name: String,
}

/// The stations of every saved hub from and to, or the old Main run route's two stations when no hub
/// is saved.
fn saved_stations(store: &mut Store) -> Result<Vec<i64>, mop_store::StoreError> {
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

/// Each saved hub's From and To, with the region each sits in, each region once in the order first
/// seen. A structure uses its known system's region. Without hubs, the old Main run route. An empty
/// list when the game data is not in yet.
pub(crate) fn route_places(
    store: &mut Store,
    sde: Option<&Sde>,
    session: &Session,
) -> Result<Vec<RoutePlace>, mop_store::StoreError> {
    let stations = saved_stations(store)?;
    let Some(sde) = sde else {
        return Ok(Vec::new());
    };
    let mut places: Vec<RoutePlace> = Vec::new();
    for place in stations {
        let Some(system_id) = super::freight::place_system(place, Some(sde), session) else {
            continue;
        };
        let Ok(Some(system)) = sde.system(system_id) else {
            continue;
        };
        if places.iter().any(|held| held.region_id == system.region_id) {
            continue;
        }
        places.push(RoutePlace {
            place,
            region_id: system.region_id,
            region_name: system.region_name,
        });
    }
    Ok(places)
}

/// The saved hubs' regions and the extra ones, deduplicated and ascending, and whether some hub's
/// place has no known system yet.
struct ComputedRegions {
    regions: Vec<u32>,
    incomplete: bool,
}

/// The saved hubs' regions and the extra ones. A place whose system is not known yet, or missing
/// game data, marks the list incomplete.
fn regions_of(cx: &mut Shared) -> Result<ComputedRegions, String> {
    let stations = saved_stations(&mut cx.store)
        .map_err(|error| format!("Could not read the saved hubs: {error}"))?;
    let Some(sde) = cx.sde.as_ref() else {
        return Ok(ComputedRegions {
            regions: Vec::new(),
            incomplete: true,
        });
    };
    let mut regions: Vec<u32> = Vec::new();
    let mut incomplete = false;
    for place in stations {
        let Some(system_id) = super::freight::place_system(place, Some(sde), &cx.session) else {
            incomplete = true;
            continue;
        };
        let Ok(Some(system)) = sde.system(system_id) else {
            incomplete = true;
            continue;
        };
        if !regions.contains(&system.region_id) {
            regions.push(system.region_id);
        }
    }
    let extra = market_data::extra_regions(&mut cx.store)
        .map_err(|error| format!("Could not read the extra regions: {error}"))?;
    for region in extra {
        if !regions.contains(&region) {
            regions.push(region);
        }
    }
    regions.sort_unstable();
    Ok(ComputedRegions {
        regions,
        incomplete,
    })
}

/// Whether the hour since the last run has passed.
fn due(last_ended: Option<i64>, now: i64) -> bool {
    match last_ended {
        None => true,
        // An ended time so far back that the sum overflows is long due.
        Some(at) => now >= at.checked_add(RETRY_GAP_SECS).unwrap_or(i64::MAX),
    }
}

/// Sets the run's state up for the plan's days. A wait EVE Ref asked for stays.
fn begin(inner: &mut Inner, plan: Plan, now: i64) {
    // The rows of a recent newest day are kept across runs, to see later whether it was filling.
    inner.recent = plan
        .held
        .iter()
        .filter(|(_, (_, to))| is_recent(*to, plan.wanted_to))
        .filter_map(|(region, (_, to))| {
            let rows = rows_in(&plan.usual, *region);
            (rows > 0).then_some(((*region, *to), rows))
        })
        .collect();
    inner.total = plan.needs.len();
    inner.remaining = plan.needs.into();
    inner.asked = None;
    inner.done = 0;
    inner.held = plan.held;
    inner.loose.clear();
    inner.yesterday = plan.wanted_to;
    inner.saves.noted_step = None;
    inner.busy = false;
    inner.running = true;
    inner.next_at = inner.next_at.max(now);
    inner.failure = None;
}

/// Queues the next day's request when the gap has passed.
fn pump(cx: &mut Shared, ctx: &Context, held: &Handle, now: i64) {
    let mut inner = lock(&held.inner);
    if !inner.running || inner.busy || now < inner.next_at {
        return;
    }
    let Some(need) = inner.remaining.pop_front() else {
        inner.running = false;
        inner.busy = false;
        inner.last_ended = Some(now);
        return;
    };
    let Some(bytes) = inner.bytes.clone() else {
        inner.running = false;
        inner.busy = false;
        inner.last_ended = Some(now);
        inner.remaining.clear();
        inner.failure = Some("The sales history client is not set up.".to_owned());
        return;
    };
    let tx = inner.tx.clone();
    let job_need = need.clone();
    inner.asked = Some(need);
    inner.busy = true;
    inner.next_at = now.checked_add(REQUEST_GAP_SECS).unwrap_or(i64::MAX);
    let job = Job {
        client: Client(bytes),
        need: job_need,
        tx,
        ctx: ctx.clone(),
        handle: held.clone(),
        data_dir: cx.data_dir.clone(),
        now,
    };
    let queued = cx.worker.run(Box::new(move || job.run()));
    if !queued {
        inner.busy = false;
        inner.running = false;
        inner.saves.saving = false;
        inner.last_ended = Some(now);
        inner.remaining.clear();
        inner.failure = Some(WORKER_STOPPED.to_owned());
    }
}

/// Sends a failure answer if the day ends without an answer, such as when the worker panics.
struct AnswerGuard {
    day: i64,
    tx: Sender<Answer>,
    ctx: Context,
    sent: bool,
}

impl AnswerGuard {
    fn new(day: i64, tx: Sender<Answer>, ctx: Context) -> Self {
        Self {
            day,
            tx,
            ctx,
            sent: false,
        }
    }

    /// Sends the day's normal answer and disarms the guard.
    fn send(mut self, outcome: Outcome) {
        drop(self.tx.send(Answer {
            day: self.day,
            outcome,
        }));
        self.sent = true;
        self.ctx.request_repaint();
    }
}

impl Drop for AnswerGuard {
    fn drop(&mut self) {
        if !self.sent {
            drop(self.tx.send(Answer {
                day: self.day,
                outcome: Outcome::Failed(WORKER_STOPPED.to_owned()),
            }));
            self.ctx.request_repaint();
        }
    }
}

/// One day's request on the worker.
struct Job {
    client: Client,
    need: Need,
    tx: Sender<Answer>,
    ctx: Context,
    handle: Handle,
    data_dir: PathBuf,
    /// The clock time the day was asked at, saved as its update time.
    now: i64,
}

impl Job {
    fn run(self) {
        let guard = AnswerGuard::new(self.need.day, self.tx.clone(), self.ctx.clone());
        let outcome = match day_text(self.need.day) {
            Some(text) => {
                // An empty list asks for every region of the file.
                let regions = if self.need.regions.contains(&EVERY_REGION) {
                    Vec::new()
                } else {
                    self.need.regions.clone()
                };
                match fetch_day(&self.client, &text, &regions) {
                    Ok(Some(rows)) => self.save_rows(rows),
                    Ok(None) => self.save_missing(),
                    Err(MarketError::RateLimited { retry_after_secs }) => Outcome::RateLimited {
                        seconds: retry_after_secs,
                    },
                    Err(error) => Outcome::Failed(error.to_string()),
                }
            }
            None => Outcome::Failed(OUT_OF_RANGE.to_owned()),
        };
        guard.send(outcome);
    }

    /// Opens the worker's own store, marking the day as saving first.
    fn open_store(&self) -> Result<Store, String> {
        lock(&self.handle.inner).saves.saving = true;
        Store::open(&self.data_dir.join(crate::USER_DB), self.now)
            .map(|opened| opened.store)
            .map_err(|error| save_error(&error))
    }

    /// Saves a day with rows, then its bookkeeping.
    fn save_rows(&self, rows: Vec<EverefRow>) -> Outcome {
        let mut store = match self.open_store() {
            Ok(store) => store,
            Err(text) => return Outcome::Failed(text),
        };
        #[cfg(test)]
        {
            let action = {
                let mut gate = lock(&AFTER_OPEN);
                if gate.as_ref().is_some_and(|(dir, _)| *dir == self.data_dir) {
                    gate.take().map(|(_, action)| action)
                } else {
                    None
                }
            };
            if let Some(action) = action {
                action();
            }
        }
        let mut pause = |duration: Duration| thread::sleep(duration);
        match store_day_rows(
            &mut store,
            &self.handle,
            &self.need,
            rows,
            self.now,
            &mut pause,
        ) {
            Ok(()) => Outcome::Saved,
            Err(text) => Outcome::Failed(text),
        }
    }

    /// Runs a missing day's bookkeeping.
    fn save_missing(&self) -> Outcome {
        let mut store = match self.open_store() {
            Ok(store) => store,
            Err(text) => return Outcome::Failed(text),
        };
        match store_missing_day(&mut store, &self.handle, self.need.day, self.now) {
            Ok(()) => Outcome::Saved,
            Err(text) => Outcome::Failed(text),
        }
    }
}

/// A day as `YYYY-MM-DD`, as EVE Ref's files are named.
pub(super) fn day_text(day: i64) -> Option<String> {
    let seconds = day.checked_mul(DAY_SECS)?;
    let text = crate::orders::rows::utc_text(seconds);
    text.split_once(' ').map(|(date, _)| date.to_owned())
}

/// Takes one finished day's answer. It writes and reads nothing in the store.
fn apply(cx: &mut Shared, ctx: &Context, held: &Handle, answer: Answer) {
    let now = (cx.clock)();
    let asked = {
        let mut inner = lock(&held.inner);
        inner.saves.saving = false;
        inner.asked.take()
    };
    let Some(need) = asked.filter(|need| need.day == answer.day) else {
        end_run(
            held,
            now,
            Some("The sales history answer is not the day asked for.".to_owned()),
        );
        return;
    };
    match answer.outcome {
        Outcome::Saved => {
            let finished = {
                let mut inner = lock(&held.inner);
                inner.busy = false;
                inner.done = inner.done.checked_add(1).unwrap_or(inner.total);
                inner.remaining.is_empty()
            };
            if finished {
                end_run(held, now, None);
            }
            ctx.request_repaint();
        }
        Outcome::RateLimited { seconds } => {
            let mut inner = lock(&held.inner);
            inner.busy = false;
            inner.remaining.push_front(need);
            let wait = i64::try_from(seconds).unwrap_or(i64::MAX);
            inner.next_at = now.checked_add(wait).unwrap_or(i64::MAX);
        }
        Outcome::Failed(text) => end_run(held, now, Some(text)),
    }
}

/// Whether a day is yesterday or the day before, whose file may still be missing or filling up.
fn is_recent(day: i64, yesterday: i64) -> bool {
    day == yesterday || yesterday.checked_sub(1) == Some(day)
}

/// Whether a day's rows are far fewer than another day's: EVE Ref puts a day's file up almost empty
/// and fills it over the next hours. A quiet day has more than half the rows of a busy one.
fn is_thin(rows: u64, usual: u64) -> bool {
    u128::from(rows)
        .checked_mul(2)
        .is_some_and(|twice| twice < u128::from(usual))
}

/// A region's rows in one file, or all of them with every region.
fn rows_in(written: &BTreeMap<u32, u64>, region: u32) -> u64 {
    if region == EVERY_REGION {
        // A file holds tens of thousands of rows, so this cannot saturate.
        written
            .values()
            .fold(0, |sum, rows| sum.saturating_add(*rows))
    } else {
        written.get(&region).copied().unwrap_or(0)
    }
}

/// Splits the regions of a recent day's file into those it is still filling up for and those it is
/// complete for, by the rows each region usually has.
fn split_filling(
    store: &mut Store,
    held: &Handle,
    need: &Need,
    written: &BTreeMap<u32, u64>,
) -> Result<(Vec<u32>, Vec<u32>), String> {
    let usual = market_data::rows_a_day(store)?;
    let inner = lock(&held.inner);
    let recent = is_recent(need.day, inner.yesterday);
    Ok(need.regions.iter().partition(|region| {
        recent
            && is_thin(rows_in(written, **region), rows_in(&usual, **region))
            && inner
                .held
                .get(region)
                .is_none_or(|(_, held_to)| need.day > *held_to)
    }))
}

/// Splits the regions of a day EVE Ref does not have into those it may still come for and those it
/// is empty for. Yesterday or the day before is just not published yet for a region holding nothing
/// newer; it stays out of that region's range, so the next run asks for it again.
fn split_missing(held: &Handle, need: &Need) -> (Vec<u32>, Vec<u32>) {
    let inner = lock(&held.inner);
    let recent = is_recent(need.day, inner.yesterday);
    need.regions.iter().partition(|region| {
        recent
            && inner
                .held
                .get(region)
                .is_none_or(|(_, held_to)| need.day > *held_to)
    })
}

/// Takes `regions` off every waiting day newer than `day`, because one of them saving later would
/// widen a held range over the missing day and it would never be asked again.
fn skip_newer(held: &Handle, day: i64, regions: &[u32]) {
    let mut inner = lock(&held.inner);
    let before = inner.remaining.len();
    for need in inner.remaining.iter_mut().filter(|need| need.day > day) {
        need.regions.retain(|region| !regions.contains(region));
    }
    inner.remaining.retain(|need| !need.regions.is_empty());
    // Days are only taken away here, so this cannot saturate, and every one was still waiting, so
    // the count cannot exceed the total.
    let dropped = before.saturating_sub(inner.remaining.len());
    inner.total = inner.total.checked_sub(dropped).unwrap_or(inner.total);
}

/// Groups a day's rows per region, dropping regions the day was not asked for. Rows sort by type
/// id with a stable sort, so two rows for one item keep their order and the later one wins.
fn group_rows(need: &Need, rows: Vec<EverefRow>) -> BTreeMap<u32, Vec<(TypeId, HistoryDay)>> {
    let every = need.regions.contains(&EVERY_REGION);
    let mut grouped: BTreeMap<u32, Vec<(TypeId, HistoryDay)>> = BTreeMap::new();
    for row in rows {
        // A region removed while its day was on the way is not saved.
        if !every && !need.regions.contains(&row.region) {
            continue;
        }
        grouped
            .entry(row.region)
            .or_default()
            .push((row.type_id, row.day));
    }
    for day_rows in grouped.values_mut() {
        day_rows.sort_by_key(|(type_id, _)| *type_id);
    }
    grouped
}

/// Saves one day's rows per region in chunks, then moves the regions' held ranges over it.
fn store_day_rows(
    store: &mut Store,
    handle: &Handle,
    need: &Need,
    rows: Vec<EverefRow>,
    now: i64,
    pause: &mut dyn FnMut(Duration),
) -> Result<(), String> {
    let grouped = group_rows(need, rows);
    let written = write_day_chunks(store, handle, need.day, &grouped, pause)?;
    finish_day(store, handle, need.day, &written, false, now)
}

/// Runs a missing day's bookkeeping.
fn store_missing_day(store: &mut Store, handle: &Handle, day: i64, now: i64) -> Result<(), String> {
    finish_day(store, handle, day, &BTreeMap::new(), true, now)
}

/// The rows the next save writes, from how long this one took: a slow commit halves it, not under
/// the fewest; a quick one adds a quarter, not over the most.
fn next_rows(rows: usize, took: Duration) -> usize {
    if took > Duration::from_millis(100) {
        rows.checked_div(2)
            .unwrap_or(SAVE_ROWS_MIN)
            .max(SAVE_ROWS_MIN)
    } else if took < Duration::from_millis(50) {
        rows.checked_div(4)
            .and_then(|more| rows.checked_add(more))
            .unwrap_or(SAVE_ROWS_MAX)
            .min(SAVE_ROWS_MAX)
    } else {
        rows
    }
}

/// Writes a day's grouped rows in chunks, each in its own transaction, changing the next chunk's
/// size by how long this one took and pausing between chunks so the window's own writes are not
/// kept waiting by SQLite's polling. A region that is no longer asked for is dropped from the
/// counts and nothing more is written.
fn write_day_chunks(
    store: &mut Store,
    handle: &Handle,
    day: i64,
    grouped: &BTreeMap<u32, Vec<(TypeId, HistoryDay)>>,
    pause: &mut dyn FnMut(Duration),
) -> Result<BTreeMap<u32, u64>, String> {
    let mut written: BTreeMap<u32, u64> = BTreeMap::new();
    let mut rows_now = lock(&handle.inner)
        .rows_a_save
        .clamp(SAVE_ROWS_MIN, SAVE_ROWS_MAX);
    let mut regions = grouped.iter().peekable();
    while let Some((region, day_rows)) = regions.next() {
        let mut offset = 0usize;
        while offset < day_rows.len() {
            let end = offset.saturating_add(rows_now).min(day_rows.len());
            let Some(chunk) = day_rows.get(offset..end) else {
                break;
            };
            let started = Instant::now();
            let outcome = store
                .in_one_save(|store| {
                    let asked = {
                        let inner = lock(&handle.inner);
                        inner.asked.as_ref().is_some_and(|asked| {
                            asked.day == day
                                && (asked.regions.contains(region)
                                    || asked.regions.contains(&EVERY_REGION))
                        })
                    };
                    if !asked {
                        return Ok::<_, mop_store::StoreError>(None);
                    }
                    store.write_day_rows(*region, chunk).map(Some)
                })
                .map_err(|error| save_error(&error))?;
            let took = started.elapsed();
            let wrote = match outcome {
                Ok(Some(count)) => {
                    let slot = written.entry(*region).or_insert(0);
                    *slot = slot
                        .checked_add(count)
                        .ok_or_else(|| save_error(&mop_store::StoreError::TooLarge))?;
                    lock(&handle.inner).saves.untold = true;
                    true
                }
                Ok(None) => {
                    written.remove(region);
                    false
                }
                Err(error) => return Err(save_error(&error)),
            };
            offset = end;
            if wrote {
                let next = next_rows(rows_now, took);
                rows_now = next;
                lock(&handle.inner).rows_a_save = next;
            }
            let more = offset < day_rows.len() || regions.peek().is_some();
            if more {
                pause(took.clamp(SAVE_PAUSE_MIN, SAVE_PAUSE_MAX));
            }
        }
    }
    Ok(written)
}

/// Does the day's bookkeeping in one transaction: the current `asked` need, whether a recent file
/// is still filling, the days skipped, the held ranges, the update time and the rows a day.
fn finish_day(
    store: &mut Store,
    handle: &Handle,
    day: i64,
    written: &BTreeMap<u32, u64>,
    missing: bool,
    now: i64,
) -> Result<(), String> {
    let saved = store
        .in_one_save(|store| -> Result<bool, String> {
            let current = {
                let inner = lock(&handle.inner);
                inner.asked.clone()
            };
            let Some(need) = current.filter(|need| need.day == day) else {
                return Ok(false);
            };
            let regions = if missing {
                let (waiting, empty) = split_missing(handle, &need);
                skip_newer(handle, need.day, &waiting);
                empty
            } else {
                let (filling, complete) = split_filling(store, handle, &need, written)?;
                skip_newer(handle, need.day, &filling);
                complete
            };
            if regions.is_empty() {
                return Ok(false);
            }
            save_progress(store, handle, day, &regions, written, now)?;
            Ok(true)
        })
        .map_err(|error| save_error(&error))?;
    if saved? {
        lock(&handle.inner).saves.untold = true;
    }
    Ok(())
}

/// Moves the held ranges of `regions` over a day and saves them, the day's row counts and the
/// update time. The day may have no rows, as an older missing day does. Without regions the day
/// only counts as done.
fn save_progress(
    store: &mut Store,
    held: &Handle,
    day: i64,
    regions: &[u32],
    written: &BTreeMap<u32, u64>,
    now: i64,
) -> Result<(), String> {
    let (ranges, newest) = {
        let mut guard = lock(&held.inner);
        let inner = &mut *guard;
        let mut newest = BTreeSet::new();
        for region in regions {
            let loose = inner.loose.entry(*region).or_default();
            loose.insert(day);
            let range = widened(inner.held.get(region).copied(), loose);
            let rows = rows_in(written, *region);
            if is_recent(day, inner.yesterday) {
                inner.recent.insert((*region, day), rows);
            }
            if let Some(mut range) = range {
                // A first download starts with the newest day and only now sees it was filling. A
                // much older day says little about it.
                while range.0 < range.1
                    && range.1.checked_sub(day).is_some_and(|days| days <= 7)
                    && inner
                        .recent
                        .get(&(*region, range.1))
                        .is_some_and(|newest| is_thin(*newest, rows))
                    && let Some(before) = range.1.checked_sub(1)
                {
                    range.1 = before;
                }
                inner.held.insert(*region, range);
                if range.1 == day {
                    newest.insert(*region);
                }
            }
        }
        (inner.held.clone(), newest)
    };
    save_held_in(store, &ranges)?;
    store
        .set_setting(KEY_UPDATED_AT, &now.to_string())
        .map_err(|error| save_error(&error))?;
    // The newest day's rows are the ones the disk sizes use.
    let rows: BTreeMap<u32, u64> = written
        .iter()
        .filter(|(region, _)| newest.contains(region) || newest.contains(&EVERY_REGION))
        .map(|(region, rows)| (*region, *rows))
        .collect();
    if !rows.is_empty() {
        market_data::save_rows_a_day(store, &rows)?;
    }
    Ok(())
}

/// A held range grown over the loose days that touch it, which leave the set. Without a range the
/// newest loose day starts one.
fn widened(range: Option<(i64, i64)>, loose: &mut BTreeSet<i64>) -> Option<(i64, i64)> {
    let (mut from, mut to) = match range {
        Some(range) => range,
        None => {
            let day = loose.pop_last()?;
            (day, day)
        }
    };
    loop {
        if let Some(next) = to.checked_add(1)
            && loose.remove(&next)
        {
            to = next;
        } else if let Some(before) = from.checked_sub(1)
            && loose.remove(&before)
        {
            from = before;
        } else {
            return Some((from, to));
        }
    }
}

/// Ends the run, keeping `failure` as its last words.
fn end_run(held: &Handle, now: i64, failure: Option<String>) {
    let mut inner = lock(&held.inner);
    inner.running = false;
    inner.busy = false;
    inner.saves.saving = false;
    inner.asked = None;
    inner.remaining.clear();
    inner.last_ended = Some(now);
    inner.failure = failure;
}

fn save_error(error: &mop_store::StoreError) -> String {
    format!("Could not save the sales history: {error}")
}

/// The first and last day the saved history holds for a region. `None` when it does not cover it.
pub(crate) fn held_days(cx: &Shared, region: u32) -> Option<(i64, i64)> {
    let held = read_held(cx).ok()?;
    let own = held.get(&region).copied();
    let every = held.get(&EVERY_REGION).copied();
    match (own, every) {
        (Some(own), Some(every)) => Some(joined(own, every)),
        (own, every) => own.or(every),
    }
}

/// How many days a period of `keep` days drops of one region, or of every region without one, and
/// how many are stored. Without `keep` every day goes. The days are counted in the store with
/// the prune's own rule, whatever the held ranges say. Days past the `saved` period are leaving
/// already and count for neither.
pub(crate) fn days_dropped(
    cx: &mut Shared,
    region: Option<u32>,
    saved: Option<i64>,
    keep: Option<i64>,
) -> Result<(u64, u64), String> {
    let fail = |error: mop_store::StoreError| format!("Could not count the saved days: {error}");
    let today = (cx.clock)().div_euclid(DAY_SECS);
    let from = saved.map_or(Ok(i64::MIN), |saved| first_day(today, saved))?;
    let (before, longer) = match keep {
        Some(keep) => (first_day(today, keep)?, kept_longer(&mut cx.store, today)?),
        None => (i64::MAX, BTreeMap::new()),
    };
    cx.store
        .days_to_prune(region, from, before, &longer)
        .map_err(fail)
}

/// Gives each of `regions` the range every region was held for, when all regions is turned off. A
/// request still out is saved for them alone.
pub(crate) fn split_every(
    cx: &mut Shared,
    ctx: &Context,
    regions: &BTreeSet<u32>,
) -> Result<(), String> {
    let handle = handle(ctx);
    let saved = cx
        .store
        .in_one_save(|store| -> Result<(), String> {
            let mut held = load_held_in(store)?;
            let changed = if let Some(every) = held.remove(&EVERY_REGION) {
                for region in regions {
                    let range = held.get(region).map_or(every, |own| joined(*own, every));
                    held.insert(*region, range);
                }
                true
            } else {
                false
            };
            {
                let mut inner = lock(&handle.inner);
                inner.held = held.clone();
                inner.loose.clear();
                if let Some(asked) = &mut inner.asked
                    && asked.regions.contains(&EVERY_REGION)
                {
                    asked.regions = regions.iter().copied().collect();
                }
                inner.wanted = None;
                inner.last_planned = None;
            }
            if changed {
                save_held_in(store, &held)?;
            }
            Ok(())
        })
        .map_err(|error| save_error(&error))?;
    saved?;
    Ok(())
}

/// Deletes a removed region's rows and forgets its held range, so adding it again fetches its days
/// again. A run that was fetching the region is planned again.
pub(crate) fn forget_region(cx: &mut Shared, ctx: &Context, region: u32) -> Result<(), String> {
    let handle = handle(ctx);
    let saved = cx
        .store
        .in_one_save(|store| -> Result<(), String> {
            let mut held = load_held_in(store)?;
            let had = held.remove(&region).is_some();
            {
                let mut inner = lock(&handle.inner);
                inner.held.remove(&region);
                inner.loose.remove(&region);
                if let Some(asked) = &mut inner.asked {
                    asked.regions.retain(|asked| *asked != region);
                }
                inner.wanted = None;
                inner.last_planned = None;
                inner.last_ended = None;
            }
            if had {
                save_held_in(store, &held)?;
            }
            store
                .forget_region_history(region)
                .map_err(|error| save_error(&error))?;
            Ok(())
        })
        .map_err(|error| save_error(&error))?;
    saved?;
    Ok(())
}

fn read_text_in(store: &Store, key: &str) -> Result<Option<String>, String> {
    store.setting(key).map_err(|error| save_error(&error))
}

fn read_day_in(store: &Store, key: &str) -> Result<Option<i64>, String> {
    Ok(read_text_in(store, key)?.and_then(|text| text.parse::<i64>().ok()))
}

/// The held ranges as saved, or the one range an earlier version saved for its region list.
fn read_held(cx: &Shared) -> Result<Held, String> {
    read_held_in(&cx.store)
}

fn read_held_in(store: &Store) -> Result<Held, String> {
    if let Some(text) = read_text_in(store, KEY_HELD)? {
        // Text that cannot be read holds nothing: the days are fetched again.
        return Ok(parse_held(&text).unwrap_or_default());
    }
    let (Some(from), Some(to), Some(regions)) = (
        read_day_in(store, KEY_HAVE_FROM)?,
        read_day_in(store, KEY_HAVE_TO)?,
        read_text_in(store, KEY_HAVE_REGIONS)?,
    ) else {
        return Ok(Held::new());
    };
    if from > to {
        return Ok(Held::new());
    }
    if regions == "all" {
        return Ok(Held::from([(EVERY_REGION, (from, to))]));
    }
    Ok(regions
        .split(',')
        .filter_map(|part| part.parse::<u32>().ok())
        .map(|region| (region, (from, to)))
        .collect())
}

/// The held ranges, moved to their own setting when an earlier version saved them.
fn load_held(cx: &mut Shared) -> Result<Held, String> {
    load_held_in(&mut cx.store)
}

fn load_held_in(store: &mut Store) -> Result<Held, String> {
    let held = read_held_in(store)?;
    if read_text_in(store, KEY_HELD)?.is_none() && !held.is_empty() {
        save_held_in(store, &held)?;
    }
    Ok(held)
}

fn parse_held(text: &str) -> Option<Held> {
    let mut held = Held::new();
    for part in text.split(',').filter(|part| !part.is_empty()) {
        let mut words = part.split(':');
        let region = words.next()?.parse().ok()?;
        let from: i64 = words.next()?.parse().ok()?;
        let to: i64 = words.next()?.parse().ok()?;
        if words.next().is_some() || from > to {
            return None;
        }
        held.insert(region, (from, to));
    }
    Some(held)
}

/// Saves the held ranges and drops an earlier version's one range, which would no longer be true.
fn save_held(cx: &mut Shared, held: &Held) -> Result<(), String> {
    save_held_in(&mut cx.store, held)
}

fn save_held_in(store: &mut Store, held: &Held) -> Result<(), String> {
    let text = held
        .iter()
        .map(|(region, (from, to))| format!("{region}:{from}:{to}"))
        .collect::<Vec<_>>()
        .join(",");
    store
        .set_setting(KEY_HELD, &text)
        .map_err(|error| save_error(&error))?;
    for key in [KEY_HAVE_FROM, KEY_HAVE_TO, KEY_HAVE_REGIONS] {
        store
            .clear_setting(key)
            .map_err(|error| save_error(&error))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::Duration;

    use bzip2::Compression;
    use bzip2::write::BzEncoder;
    use egui::Context;
    use mop_core::money::Money;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::industry::IndustryData;
    use mop_esi::places::{StructureEntry, StructureNames};
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::{Density, TradeRouteSetup};

    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::NoEve;
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000;
    /// Day 400, for tests that store days: a stored day is never before 1970.
    const LATE: i64 = 400 * DAY_SECS;
    const STRUCTURE_DOMAIN: i64 = 1_000_000_000_001;
    const STRUCTURE_FORGE: i64 = 1_000_000_000_002;
    const JITA: i64 = 60_003_760;
    const AMARR: i64 = 60_008_494;
    const DODIXIE: i64 = 60_001_216;
    const AMARR_SYSTEM: u32 = 30_002_187;

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705")
    }

    /// A data folder with Domain and Sinq Laison, their systems and stations, beside the fixture's
    /// The Forge.
    fn data_dir_with_domain() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("sde.sqlite");
        import(&fixture_dir(), &path).expect("import");
        let db = rusqlite::Connection::open(&path).expect("open game data");
        db.execute_batch(
            "INSERT INTO regions (region_id, name) VALUES (10000043, 'Domain');
             INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
                 VALUES (30002187, 'Amarr', 'amarr', 10000043, 1000000);
             INSERT INTO stations (id, name, system_id)
                 VALUES (60008494, 'Amarr VIII', 30002187);
             INSERT INTO regions (region_id, name) VALUES (10000032, 'Sinq Laison');
             INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
                 VALUES (30002659, 'Dodixie', 'dodixie', 10000032, 1000000);
             INSERT INTO stations (id, name, system_id)
                 VALUES (60001216, 'Dodixie IX', 30002659);",
        )
        .expect("seed game data");
        drop(db);
        dir
    }

    /// Game data with Domain, its Amarr system and station beside the fixture's The Forge.
    fn sde_with_domain() -> (tempfile::TempDir, Sde) {
        let dir = data_dir_with_domain();
        let sde = Sde::open(&dir.path().join("sde.sqlite")).expect("open game data");
        (dir, sde)
    }

    fn session_with(structures: &[(i64, u32)]) -> Session {
        let mut session = Session::new(Box::new(NoEve));
        let mut names = StructureNames::new();
        for &(id, system_id) in structures {
            names.insert(
                id,
                StructureEntry {
                    name: Some("Keepstar".to_owned()),
                    system_id: Some(system_id),
                    refused: false,
                    checked_at: 0,
                },
            );
        }
        session.set_structures(names);
        session
    }

    fn open_store(dir: &tempfile::TempDir) -> Store {
        Store::open(&dir.path().join("eve.db"), 1_000)
            .expect("open")
            .store
    }

    /// The worker's own connection to the shared user database.
    fn open_worker_store(cx: &Shared) -> Store {
        Store::open(&cx.data_dir.join(crate::USER_DB), (cx.clock)())
            .expect("open worker store")
            .store
    }

    struct NoFetch;

    impl Fetch for NoFetch {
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

    struct NoHttp;

    impl Http for NoHttp {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    struct NoBytes;

    impl BytesHttp for NoBytes {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    /// Answers every day with an empty published file unless scripted, and records the day asked
    /// for.
    #[derive(Clone)]
    struct FakeHistory {
        calls: Arc<Mutex<Vec<String>>>,
        body: Arc<Vec<u8>>,
        replies: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    }

    impl FakeHistory {
        fn new() -> Self {
            let mut encoder = BzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(
                    b"average,date,highest,lowest,order_count,volume,http_last_modified,region_id,type_id\r\n",
                )
                .expect("the day compresses");
            Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                body: Arc::new(encoder.finish().expect("the day compresses")),
                replies: Arc::new(Mutex::new(BTreeMap::new())),
            }
        }

        fn put_day(&self, date: &str, rows: &[(u32, TypeId, HistoryDay)]) {
            lock(&self.replies).insert(date.to_owned(), compressed_day(date, rows));
        }

        fn calls(&self) -> Vec<String> {
            lock(&self.calls).clone()
        }
    }

    impl BytesHttp for FakeHistory {
        fn get_bytes(
            &self,
            url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            let date = url
                .rsplit('/')
                .next()
                .and_then(|name| name.strip_prefix("market-history-"))
                .and_then(|name| name.strip_suffix(".csv.bz2"))
                .unwrap_or_default()
                .to_owned();
            lock(&self.calls).push(date.clone());
            let body = lock(&self.replies)
                .get(&date)
                .cloned()
                .unwrap_or_else(|| (*self.body).clone());
            Ok(BytesResponse {
                status: 200,
                etag: None,
                last_modified: None,
                retry_after: None,
                body,
            })
        }
    }

    /// A day's date as `YYYY-MM-DD`, for the Unix days these tests script.
    fn date_of(day: i64) -> String {
        let shifted = day + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted - era * 146_097;
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_index + 2) / 5 + 1;
        let month = if month_index < 10 {
            month_index + 3
        } else {
            month_index - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02}")
    }

    /// A price in ISK written with four decimals, as a day's file holds it.
    fn money_text(money: Money) -> String {
        let value = money.ten_thousandths();
        format!(
            "{}.{:04}",
            value.div_euclid(10_000),
            value.rem_euclid(10_000)
        )
    }

    /// One day's compressed file with `rows` of `(region, type_id, day)`.
    fn compressed_day(date: &str, rows: &[(u32, TypeId, HistoryDay)]) -> Vec<u8> {
        let mut text =
            "average,date,highest,lowest,order_count,volume,http_last_modified,region_id,type_id\n"
                .to_owned();
        for (region, type_id, day) in rows {
            text.push_str(&format!(
                "{},{date},{},{},{},{},stamp,{region},{type_id}\n",
                money_text(day.average),
                money_text(day.highest),
                money_text(day.lowest),
                day.orders,
                day.volume
            ));
        }
        let mut encoder = BzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(text.as_bytes())
            .expect("the day compresses");
        encoder.finish().expect("the day compresses")
    }

    fn shared(dir: &tempfile::TempDir, ctx: Context, clock: &Arc<AtomicI64>) -> Shared {
        let sde = Sde::open(&dir.path().join("sde.sqlite")).expect("open game data");
        let store = Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("open store")
            .store;
        let at = Arc::clone(clock);
        Shared {
            sde: Some(sde),
            store,
            worker: Worker::spawn(ctx, Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoBytes))),
            plex_http: Arc::new(NoHttp),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(move || at.load(Ordering::SeqCst)),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn add_hub(store: &mut Store, name: &str, from: i64, to: i64) -> i64 {
        let id = store.add_hub(name).expect("add hub");
        let mut hub = store.hub(id).expect("read hub");
        hub.from_station = from;
        hub.to_station = to;
        store.save_hub(&hub).expect("save hub");
        id
    }

    fn save_setting(cx: &mut Shared, key: &str, value: &str) {
        cx.store.set_setting(key, value).expect("save setting");
    }

    fn saved(cx: &Shared, key: &str) -> Option<String> {
        cx.store.setting(key).expect("read setting")
    }

    /// The regions held, or the first or last day they all share, from the held ranges.
    fn held_part(cx: &Shared, key: &str) -> Option<String> {
        let held = parse_held(&saved(cx, KEY_HELD)?)?;
        let (from, to) = *held.values().next()?;
        assert!(
            held.values().all(|range| *range == (from, to)),
            "the regions hold the same days: {held:?}"
        );
        Some(match key {
            KEY_HAVE_FROM => from.to_string(),
            KEY_HAVE_TO => to.to_string(),
            _ => held
                .keys()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(","),
        })
    }

    fn set_structures(cx: &mut Shared, structures: &[(i64, Option<u32>)]) {
        let mut names = StructureNames::new();
        for &(id, system_id) in structures {
            names.insert(
                id,
                StructureEntry {
                    name: Some("Keepstar".to_owned()),
                    system_id,
                    refused: false,
                    checked_at: 0,
                },
            );
        }
        cx.session.set_structures(names);
    }

    fn load_session(cx: &mut Shared, structures: &[(i64, Option<u32>)]) {
        set_structures(cx, structures);
        cx.session.mark_loaded();
    }

    fn run_frames(cx: &mut Shared, ctx: &Context, clock: &Arc<AtomicI64>, frames: usize) {
        for _ in 0..frames {
            clock.fetch_add(2, Ordering::SeqCst);
            tick(cx, ctx);
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn settle_until(
        cx: &mut Shared,
        ctx: &Context,
        clock: &Arc<AtomicI64>,
        what: &str,
        done: impl Fn(&Shared, &Context) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            if !busy(ctx) {
                clock.fetch_add(2, Ordering::SeqCst);
            }
            tick(cx, ctx);
            if done(cx, ctx) {
                return;
            }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("{what} did not finish");
    }

    #[test]
    fn the_saved_week_counts_only_a_covered_region_with_enough_days() {
        use super::super::week_sales::{WeekSales, held};
        const DOMAIN: u32 = 10_000_043;
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(NOW));
        let mut cx = shared(&dir, Context::default(), &clock);
        let today = NOW.div_euclid(DAY_SECS);
        let rows: Vec<(TypeId, HistoryDay)> = (1..=8)
            .map(|ago| {
                let price = Money::from_ten_thousandths(50_000);
                let day = HistoryDay {
                    day: today - ago,
                    average: price,
                    highest: price,
                    lowest: price,
                    volume: 10,
                    orders: 1,
                };
                (34, day)
            })
            .collect();
        cx.store.add_day_history(DOMAIN, &rows).expect("the days");
        assert_eq!(held(&cx, DOMAIN, NOW), None, "nothing is marked as held");

        save_held(&mut cx, &Held::from([(10_000_043, (today - 8, today - 1))])).expect("held");
        let week = |days, units| {
            Some(WeekSales {
                days,
                units: BTreeMap::from([(34, units)]),
            })
        };
        assert_eq!(held(&cx, DOMAIN, NOW), week(7, 70));
        assert_eq!(held(&cx, 10_000_002, NOW), None, "another region");

        save_held(
            &mut cx,
            &Held::from([(EVERY_REGION, (today - 8, today - 3))]),
        )
        .expect("held");
        assert_eq!(held(&cx, DOMAIN, NOW), week(5, 50));
        save_held(
            &mut cx,
            &Held::from([(EVERY_REGION, (today - 8, today - 4))]),
        )
        .expect("held");
        assert_eq!(held(&cx, DOMAIN, NOW), None, "four days are too few");
    }

    #[test]
    fn without_hubs_the_regions_come_from_the_main_run_route() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = open_store(&dir);
        let setup = TradeRouteSetup {
            from_station: JITA,
            to_station: 60_001_216,
            ..TradeRouteSetup::default()
        };
        store
            .save_trade_route_setup("Main run", &setup)
            .expect("save route");

        assert_eq!(
            saved_stations(&mut store).expect("stations"),
            [JITA, 60_001_216]
        );
    }

    #[test]
    fn saved_hubs_give_both_stations_of_every_hub_and_not_the_main_run_route() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = open_store(&dir);
        let setup = TradeRouteSetup {
            from_station: 60_001_216,
            to_station: 60_000_142,
            ..TradeRouteSetup::default()
        };
        store
            .save_trade_route_setup("Main run", &setup)
            .expect("save route");
        let beta = store.add_hub("Beta").expect("hub");
        let mut beta_hub = store.hub(beta).expect("hub");
        beta_hub.from_station = 60_008_494;
        beta_hub.to_station = 60_003_760;
        store.save_hub(&beta_hub).expect("save hub");
        store.add_hub("Alpha").expect("hub");

        assert_eq!(
            saved_stations(&mut store).expect("stations"),
            [JITA, AMARR, AMARR, JITA],
            "hubs in name order, each hub's From then To"
        );
    }

    #[test]
    fn route_places_uses_each_region_once_and_a_structures_known_system() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_sde_dir, sde) = sde_with_domain();
        let session = session_with(&[
            (STRUCTURE_DOMAIN, 30_002_187),
            (STRUCTURE_FORGE, 30_001_142),
        ]);
        let mut store = open_store(&dir);
        let first = store.add_hub("One").expect("hub");
        let mut hub = store.hub(first).expect("hub");
        hub.from_station = STRUCTURE_DOMAIN;
        hub.to_station = JITA;
        store.save_hub(&hub).expect("save hub");
        let second = store.add_hub("Two").expect("hub");
        let mut hub = store.hub(second).expect("hub");
        hub.from_station = AMARR;
        hub.to_station = STRUCTURE_FORGE;
        store.save_hub(&hub).expect("save hub");

        let places = route_places(&mut store, Some(&sde), &session).expect("places");

        let found: Vec<(i64, u32, &str)> = places
            .iter()
            .map(|place| (place.place, place.region_id, place.region_name.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (STRUCTURE_DOMAIN, 10_000_043, "Domain"),
                (JITA, 10_000_002, "The Forge"),
            ],
            "the structure's region comes from its known system and repeats are dropped"
        );
    }

    #[test]
    fn a_structure_hub_waits_for_the_session_and_fetches_its_days_once() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(NOW));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Home", STRUCTURE_DOMAIN, JITA);
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));

        run_frames(&mut cx, &ctx, &clock, 30);
        assert!(
            fake.calls().is_empty(),
            "nothing is planned before the saved session loads"
        );
        assert_eq!(saved(&cx, KEY_HELD), None);

        load_session(&mut cx, &[(STRUCTURE_DOMAIN, Some(AMARR_SYSTEM))]);
        settle_until(&mut cx, &ctx, &clock, "the first run", |_, ctx| {
            !running(ctx)
        });
        assert_eq!(
            fake.calls().len(),
            30,
            "a new install starts at 30 days, fetched once"
        );
        assert_eq!(
            held_part(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043")
        );
        assert_eq!(held_part(&cx, KEY_HAVE_FROM).as_deref(), Some("-19"));
        assert_eq!(held_part(&cx, KEY_HAVE_TO).as_deref(), Some("10"));
        drop(cx);

        let clock = Arc::new(AtomicI64::new(NOW));
        let ctx = Context::default();
        let mut again = shared(&dir, ctx.clone(), &clock);
        load_session(&mut again, &[(STRUCTURE_DOMAIN, Some(AMARR_SYSTEM))]);
        let fake = FakeHistory::new();
        enable(&mut again, &ctx, Arc::new(fake.clone()));

        run_frames(&mut again, &ctx, &clock, 10);
        assert!(fake.calls().is_empty(), "a second start asks for nothing");
        clock.store(NOW + DAY_SECS, Ordering::SeqCst);
        settle_until(&mut again, &ctx, &clock, "the new day", |_, ctx| {
            !running(ctx)
        });
        assert_eq!(
            fake.calls(),
            ["1970-01-12".to_owned()],
            "only the new day is asked for"
        );
        assert_eq!(held_part(&again, KEY_HAVE_FROM).as_deref(), Some("-18"));
        assert_eq!(held_part(&again, KEY_HAVE_TO).as_deref(), Some("11"));
    }

    #[test]
    fn an_unreadable_structure_keeps_the_held_list_and_range() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(NOW));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Home", STRUCTURE_DOMAIN, JITA);
        save_setting(&mut cx, KEY_HAVE_FROM, "-354");
        save_setting(&mut cx, KEY_HAVE_TO, "10");
        save_setting(&mut cx, KEY_HAVE_REGIONS, "10000002,10000043");
        load_session(&mut cx, &[(STRUCTURE_DOMAIN, None)]);
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));

        run_frames(&mut cx, &ctx, &clock, 10);
        assert!(fake.calls().is_empty(), "no year starts over");
        assert_eq!(
            held_part(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043"),
            "the held list stays while the structure has no system"
        );
        assert_eq!(held_part(&cx, KEY_HAVE_FROM).as_deref(), Some("-354"));
        assert_eq!(held_part(&cx, KEY_HAVE_TO).as_deref(), Some("10"));

        clock.store(clock.load(Ordering::SeqCst) + DAY_SECS, Ordering::SeqCst);
        settle_until(&mut cx, &ctx, &clock, "the new day", |_, ctx| !running(ctx));
        assert_eq!(
            fake.calls(),
            ["1970-01-12".to_owned()],
            "only the new day is fetched for the held regions"
        );
        assert_eq!(
            held_part(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043")
        );
        assert_eq!(held_part(&cx, KEY_HAVE_FROM).as_deref(), Some("-353"));
        assert_eq!(held_part(&cx, KEY_HAVE_TO).as_deref(), Some("11"));

        set_structures(&mut cx, &[(STRUCTURE_DOMAIN, Some(AMARR_SYSTEM))]);
        run_frames(&mut cx, &ctx, &clock, 10);
        assert_eq!(
            fake.calls().len(),
            1,
            "the known structure matches the held list and fetches nothing more"
        );
    }

    #[test]
    fn a_first_import_fetches_the_known_regions_when_a_structure_stays_unknown() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(NOW));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Home", JITA, STRUCTURE_DOMAIN);
        load_session(&mut cx, &[(STRUCTURE_DOMAIN, None)]);
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));
        settle_until(&mut cx, &ctx, &clock, "The Forge's days", |_, ctx| {
            fake.calls().len() >= 30 && !running(ctx)
        });
        run_frames(&mut cx, &ctx, &clock, 10);
        assert_eq!(fake.calls().len(), 30, "Jita's region is fetched, once");
        assert_eq!(
            held_part(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002")
        );
    }

    #[test]
    fn a_structure_region_is_added_once_its_system_is_known() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(NOW));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Home", STRUCTURE_DOMAIN, JITA);
        save_setting(&mut cx, KEY_HAVE_FROM, "-354");
        save_setting(&mut cx, KEY_HAVE_TO, "10");
        save_setting(&mut cx, KEY_HAVE_REGIONS, "10000002");
        cx.store
            .add_day_history(
                10_000_002,
                &[(
                    34,
                    HistoryDay {
                        day: 5,
                        average: Money::from_ten_thousandths(10_000),
                        highest: Money::from_ten_thousandths(10_000),
                        lowest: Money::from_ten_thousandths(10_000),
                        volume: 1,
                        orders: 1,
                    },
                )],
            )
            .expect("seed old day");
        load_session(&mut cx, &[(STRUCTURE_DOMAIN, None)]);
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));

        run_frames(&mut cx, &ctx, &clock, 10);
        assert!(
            fake.calls().is_empty(),
            "nothing is fetched for a missing region"
        );
        assert_eq!(
            held_part(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002")
        );

        set_structures(&mut cx, &[(STRUCTURE_DOMAIN, Some(AMARR_SYSTEM))]);
        settle_until(&mut cx, &ctx, &clock, "the added region", |_, ctx| {
            fake.calls().len() >= 30 && !running(ctx)
        });
        assert_eq!(fake.calls().len(), 30, "the new region starts at 30 days");
        run_frames(&mut cx, &ctx, &clock, 10);
        assert_eq!(fake.calls().len(), 30, "no second run follows");
        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:-354:10,10000043:-19:10"),
            "the year already held stays beside the new region's days"
        );
        assert_eq!(held_days(&cx, 10_000_002), Some((-354, 10)));
        assert_eq!(held_days(&cx, 10_000_043), Some((-19, 10)));
        let old = cx.store.day_history(34, 10_000_002).expect("old rows");
        assert_eq!(old.len(), 1, "the day already held stays");
        assert_eq!(old.first().map(|day| day.day), Some(5));
    }

    #[test]
    fn a_deleted_hub_shortens_the_held_list_without_fetching() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(NOW));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge and Domain", JITA, AMARR);
        let sinq = add_hub(&mut cx.store, "Sinq and Domain", DODIXIE, AMARR);
        save_setting(&mut cx, KEY_HAVE_FROM, "-354");
        save_setting(&mut cx, KEY_HAVE_TO, "10");
        save_setting(&mut cx, KEY_HAVE_REGIONS, "10000002,10000032,10000043");
        cx.store.delete_hub(sinq).expect("delete hub");
        load_session(&mut cx, &[]);
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));

        run_frames(&mut cx, &ctx, &clock, 10);
        assert!(fake.calls().is_empty(), "a deleted hub downloads nothing");
        assert_eq!(
            held_part(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043")
        );
        assert_eq!(held_part(&cx, KEY_HAVE_FROM).as_deref(), Some("-354"));
        assert_eq!(held_part(&cx, KEY_HAVE_TO).as_deref(), Some("10"));
    }

    #[test]
    fn an_added_hub_fetches_the_range_once_and_keeps_the_old_days() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(NOW));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge and Domain", JITA, AMARR);
        add_hub(&mut cx.store, "Sinq and Domain", DODIXIE, AMARR);
        save_setting(&mut cx, KEY_HAVE_FROM, "-354");
        save_setting(&mut cx, KEY_HAVE_TO, "10");
        save_setting(&mut cx, KEY_HAVE_REGIONS, "10000002,10000043");
        cx.store
            .add_day_history(
                10_000_002,
                &[(
                    34,
                    HistoryDay {
                        day: 5,
                        average: Money::from_ten_thousandths(10_000),
                        highest: Money::from_ten_thousandths(10_000),
                        lowest: Money::from_ten_thousandths(10_000),
                        volume: 1,
                        orders: 1,
                    },
                )],
            )
            .expect("seed old day");
        load_session(&mut cx, &[]);
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));

        settle_until(&mut cx, &ctx, &clock, "the added region", |_, ctx| {
            fake.calls().len() >= 365 && !running(ctx)
        });
        assert_eq!(fake.calls().len(), 365, "one run of the range");
        run_frames(&mut cx, &ctx, &clock, 10);
        assert_eq!(
            fake.calls().len(),
            365,
            "never a second run for the same added regions"
        );
        assert_eq!(
            held_part(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000032,10000043")
        );
        assert_eq!(held_part(&cx, KEY_HAVE_FROM).as_deref(), Some("-354"));
        assert_eq!(held_part(&cx, KEY_HAVE_TO).as_deref(), Some("10"));
        let old = cx.store.day_history(34, 10_000_002).expect("old rows");
        assert_eq!(old.len(), 1, "the day already held stays");
        assert_eq!(old.first().map(|day| day.day), Some(5));
    }

    #[test]
    fn the_wake_covers_the_gap_the_idle_check_and_the_cap() {
        // The import is off: nothing is asked for.
        assert_eq!(wake_after(false, true, false, NOW + 1, NOW), None);
        assert_eq!(wake_after(false, false, false, NOW, NOW), None);
        // A run is going and no request is on the worker: the rest of the gap.
        assert_eq!(wake_after(true, true, false, NOW + 1, NOW), Some(1));
        // A rate limit waits its seconds.
        assert_eq!(wake_after(true, true, false, NOW + 120, NOW), Some(120));
        // A gap already passed wakes at once.
        assert_eq!(wake_after(true, true, false, NOW - 5, NOW), Some(0));
        // A wait longer than an hour still wakes at most an hour later.
        assert_eq!(
            wake_after(true, true, false, NOW + 7_200, NOW),
            Some(RETRY_GAP_SECS)
        );
        // A request is on the worker, which asks for a frame itself.
        assert_eq!(
            wake_after(true, true, true, NOW + 1, NOW),
            Some(RETRY_GAP_SECS)
        );
        // No run going: an idle check once a minute, whether a run just ended, the hour is long
        // past or nothing has run yet. `due` keeps the hour between two runs.
        assert_eq!(
            wake_after(true, false, false, NOW, NOW),
            Some(IDLE_GAP_SECS)
        );
        assert_eq!(
            wake_after(true, false, false, NOW, NOW - 7_200),
            Some(IDLE_GAP_SECS)
        );
        assert_eq!(wake_after(true, false, false, NOW, NOW), Some(60));
    }

    #[test]
    fn a_request_clears_the_plan_and_hour_waits_but_not_a_rate_limit_wait() {
        let ctx = Context::default();
        let held = handle(&ctx);
        {
            let mut inner = lock(&held.inner);
            inner.last_planned = Some(NOW);
            inner.last_ended = Some(NOW);
            inner.next_at = NOW + 120;
        }
        request(&ctx);
        let inner = lock(&held.inner);
        assert_eq!(inner.last_planned, None, "the planning wait is cleared");
        assert_eq!(inner.last_ended, None, "the hour wait is cleared");
        assert_eq!(inner.next_at, NOW + 120, "EVE Ref's rate-limit wait stays");
    }

    fn price_day(day: i64) -> HistoryDay {
        HistoryDay {
            day,
            average: Money::from_ten_thousandths(10_000),
            highest: Money::from_ten_thousandths(10_000),
            lowest: Money::from_ten_thousandths(10_000),
            volume: 1,
            orders: 1,
        }
    }

    fn wanted(keep: &[(u32, i64)]) -> Wanted {
        Wanted {
            keep: keep.iter().copied().collect(),
            others: 365,
        }
    }

    fn need(day: i64, regions: &[u32]) -> Need {
        Need {
            day,
            regions: regions.to_vec(),
        }
    }

    #[test]
    fn each_day_is_asked_once_for_the_regions_that_lack_it() {
        // Today is day 100. Region 1 holds up to 97 of its 5 days, region 2 nothing of its 7.
        let wanted = wanted(&[(1, 5), (2, 7)]);
        let held = Held::from([(1, (95, 97))]);
        assert_eq!(
            needs_of(&wanted, &held, 100, 99).expect("needs"),
            [
                need(98, &[1, 2]),
                need(99, &[1, 2]),
                need(97, &[2]),
                need(96, &[2]),
                need(95, &[2]),
                need(94, &[2]),
                need(93, &[2]),
            ]
        );
        let full = Held::from([(1, (95, 99)), (2, (93, 99))]);
        assert_eq!(needs_of(&wanted, &full, 100, 99).expect("needs"), []);
    }

    #[test]
    fn a_held_range_grows_only_over_days_that_touch_it() {
        let mut loose = BTreeSet::from([12, 14]);
        assert_eq!(widened(Some((15, 20)), &mut loose), Some((14, 20)));
        assert_eq!(loose, BTreeSet::from([12]), "13 is missing");
        loose.insert(13);
        assert_eq!(widened(Some((14, 20)), &mut loose), Some((12, 20)));
        assert!(loose.is_empty());
        assert_eq!(widened(None, &mut BTreeSet::from([9])), Some((9, 9)));
        assert_eq!(widened(None, &mut BTreeSet::new()), None);
    }

    #[test]
    fn two_ranges_join_only_when_they_touch() {
        assert_eq!(joined((1, 5), (6, 9)), (1, 9));
        assert_eq!(joined((4, 9), (1, 5)), (1, 9));
        assert_eq!(joined((1, 5), (7, 20)), (7, 20), "the longer one");
        assert_eq!(joined((1, 9), (11, 12)), (1, 9));
    }

    #[test]
    fn held_text_that_does_not_parse_holds_nothing() {
        assert_eq!(parse_held(""), Some(Held::new()));
        assert_eq!(
            parse_held("1:-3:4,2:5:5"),
            Some(Held::from([(1, (-3, 4)), (2, (5, 5))]))
        );
        for bad in ["1:2", "1:5:4", "1:2:3:4", "x:1:2"] {
            assert_eq!(parse_held(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_region_added_during_a_run_joins_it_and_no_day_is_lost() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(NOW));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        load_session(&mut cx, &[]);
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));
        settle_until(&mut cx, &ctx, &clock, "ten days", |_, _| {
            fake.calls().len() >= 10
        });
        assert!(running(&ctx));

        save_setting(&mut cx, "market_data.extra_regions", "10000032");
        run_frames(&mut cx, &ctx, &clock, 3);
        save_setting(&mut cx, "market_data.extra_regions", "10000032,10000043");
        settle_until(&mut cx, &ctx, &clock, "the run", |_, ctx| !running(ctx));
        run_frames(&mut cx, &ctx, &clock, 10);

        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:-19:10,10000032:-19:10,10000043:-19:10")
        );
        let calls = fake.calls();
        let mut times: BTreeMap<&str, usize> = BTreeMap::new();
        for day in &calls {
            *times.entry(day.as_str()).or_default() += 1;
        }
        assert_eq!(times.len(), 30, "the 30 days and no other");
        let twice = calls.len() - times.len();
        assert!(
            (10..=16).contains(&twice),
            "only the days fetched before both regions were in are asked again: {twice}"
        );
    }

    #[test]
    fn a_shorter_period_drops_one_regions_days_and_no_other() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge and Domain", JITA, AMARR);
        let rows: Vec<(TypeId, HistoryDay)> = (310..=399).map(|day| (34, price_day(day))).collect();
        for region in [10_000_002, 10_000_043, 10_000_032] {
            cx.store.add_day_history(region, &rows).expect("rows");
        }
        save_setting(&mut cx, KEY_HELD, "10000002:310:399,10000043:310:399");
        save_setting(&mut cx, "market_data.keep_days", "90");
        save_setting(
            &mut cx,
            "market_data.keep_regions",
            "10000002=90,10000043=7",
        );
        load_session(&mut cx, &[]);
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));
        settle_prune(&mut cx, &ctx, &clock);

        assert!(fake.calls().is_empty(), "nothing is missing");
        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:310:399,10000043:393:399")
        );
        let days = |region| cx.store.day_history(34, region).expect("days").len();
        assert_eq!(days(10_000_002), 90);
        assert_eq!(days(10_000_043), 7);
        assert_eq!(
            days(10_000_032),
            90,
            "a region not in use keeps the longest"
        );
    }

    #[test]
    fn items_on_a_hub_keep_the_days_their_prices_are_compared_with() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        let hub = add_hub(&mut cx.store, "Forge and Domain", JITA, AMARR);
        let rows: Vec<(TypeId, HistoryDay)> = (310..=399)
            .flat_map(|day| [34, 35].map(|id| (id, price_day(day))))
            .collect();
        for region in [10_000_002, 10_000_043] {
            cx.store.add_day_history(region, &rows).expect("rows");
        }
        // The hub was last updated two days ago and shows item 34; a deleted hub shows 35.
        let shown = |item: u32| {
            format!(
                r#"{{"prices_at":null,"fetched_at":{},"from":[30000142,10000002],"to":[30002187,10000043],"items":[{item}],"kept":[]}}"#,
                LATE - 2 * DAY_SECS
            )
        };
        save_setting(
            &mut cx,
            &format!("markets.saved.hub.{hub}.{JITA}.{AMARR}"),
            &shown(34),
        );
        save_setting(
            &mut cx,
            &format!("markets.saved.hub.{}.{JITA}.{AMARR}", hub + 1),
            &shown(35),
        );
        save_setting(&mut cx, "market_data.keep_regions", "10000002=7,10000043=7");
        save_setting(&mut cx, KEY_HELD, "10000002:310:399,10000043:310:399");
        load_session(&mut cx, &[]);
        enable(&mut cx, &ctx, Arc::new(FakeHistory::new()));
        settle_prune(&mut cx, &ctx, &clock);

        for region in [10_000_002, 10_000_043] {
            let first = |item| {
                cx.store
                    .day_history(item, region)
                    .expect("days")
                    .first()
                    .map(|day| day.day)
            };
            assert_eq!(first(34), Some(398 - 32), "32 days before the hub's update");
            assert_eq!(first(35), Some(393), "7 days");
        }
    }

    #[test]
    fn all_regions_off_keeps_the_days_each_region_had() {
        let stored = Held::from([(EVERY_REGION, (-79, 10)), (10_000_002, (-354, -80))]);
        let wanted = wanted(&[(10_000_002, 365), (10_000_043, 90)]);
        assert_eq!(
            held_for(&wanted, &stored),
            Held::from([(10_000_002, (-354, 10)), (10_000_043, (-79, 10))])
        );
    }

    #[test]
    fn a_removed_region_is_deleted_and_fetched_again_when_added_back() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        let rows: Vec<(TypeId, HistoryDay)> = (370..=399).map(|day| (34, price_day(day))).collect();
        cx.store.add_day_history(10_000_043, &rows).expect("rows");
        save_setting(&mut cx, KEY_HELD, "10000002:370:399,10000043:370:399");
        save_setting(
            &mut cx,
            "market_data.keep_regions",
            "10000002=30,10000043=30",
        );
        load_session(&mut cx, &[]);
        assert_eq!(
            days_dropped(&mut cx, Some(10_000_043), Some(30), None),
            Ok((30, 30))
        );
        assert_eq!(
            days_dropped(&mut cx, Some(10_000_043), Some(30), Some(7)),
            Ok((23, 30))
        );
        assert_eq!(
            days_dropped(&mut cx, Some(10_000_043), Some(30), Some(90)),
            Ok((0, 30))
        );
        assert_eq!(
            days_dropped(&mut cx, Some(10_000_032), Some(30), Some(7)),
            Ok((0, 0))
        );

        forget_region(&mut cx, &ctx, 10_000_043).expect("forgotten");
        assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000002:370:399"));
        let left = cx.store.day_history(34, 10_000_043).expect("days");
        assert!(left.is_empty());

        save_setting(&mut cx, "market_data.extra_regions", "10000043");
        let fake = FakeHistory::new();
        enable(&mut cx, &ctx, Arc::new(fake.clone()));
        settle_until(&mut cx, &ctx, &clock, "the region", |_, ctx| {
            fake.calls().len() >= 30 && !running(ctx)
        });
        assert_eq!(fake.calls().len(), 30);
    }

    #[test]
    fn an_item_whose_update_failed_keeps_the_days_of_its_own_book() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let mut cx = shared(&dir, Context::default(), &clock);
        let hub = add_hub(&mut cx.store, "Forge and Domain", JITA, AMARR);
        for region in [10_000_002, 10_000_043] {
            cx.store
                .save_order_book(region, 34, LATE - 10 * DAY_SECS, &[])
                .expect("an older book");
        }
        save_setting(
            &mut cx,
            &format!("markets.saved.hub.{hub}.{JITA}.{AMARR}"),
            &format!(
                r#"{{"prices_at":null,"fetched_at":{LATE},"from":[30000142,10000002],"to":[30002187,10000043],"items":[34,35],"kept":[34]}}"#
            ),
        );
        let longer = kept_longer(&mut cx.store, 400).expect("items");
        assert_eq!(longer.get(&(10_000_043, 34)), Some(&(390 - 32)));
        assert_eq!(longer.get(&(10_000_043, 35)), Some(&(400 - 32)));
    }

    #[test]
    fn a_region_removed_right_after_all_regions_off_is_not_held() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        save_setting(&mut cx, KEY_HELD, "0:370:399");
        {
            let held = handle(&ctx);
            let mut inner = lock(&held.inner);
            inner.held = Held::from([(EVERY_REGION, (370, 399))]);
            inner.asked = Some(need(369, &[EVERY_REGION]));
        }
        let shown = BTreeSet::from([10_000_002, 10_000_032]);
        split_every(&mut cx, &ctx, &shown).expect("split");
        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:370:399,10000032:370:399")
        );
        forget_region(&mut cx, &ctx, 10_000_032).expect("forgotten");

        // The answer still out is for The Forge alone.
        let held = handle(&ctx);
        let asked = lock(&held.inner).asked.clone().expect("a day is out");
        let now = (cx.clock)();
        let mut worker = open_worker_store(&cx);
        store_day_rows(&mut worker, &held, &asked, Vec::new(), now, &mut |_| {})
            .expect("the day saves");
        apply(
            &mut cx,
            &ctx,
            &held,
            Answer {
                day: 369,
                outcome: Outcome::Saved,
            },
        );
        assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000002:369:399"));
        assert_eq!(held_days(&cx, 10_000_032), None);
    }

    /// Runs one plan and answers each request with `rows` rows for The Forge on that day.
    fn answer_all(cx: &mut Shared, ctx: &Context, rows: impl Fn(i64) -> u32) -> Vec<i64> {
        let held = handle(ctx);
        let mut asked = Vec::new();
        let made = plan(cx, &held).expect("a plan");
        begin(&mut lock(&held.inner), made, (cx.clock)());
        let mut worker = open_worker_store(cx);
        loop {
            let next = lock(&held.inner).remaining.pop_front();
            let Some(next) = next else {
                return asked;
            };
            let day = next.day;
            asked.push(day);
            lock(&held.inner).asked = Some(next.clone());
            let rows = (0..rows(day))
                .map(|index| EverefRow {
                    type_id: 34 + index,
                    region: 10_000_002,
                    day: price_day(day),
                })
                .collect();
            store_day_rows(&mut worker, &held, &next, rows, (cx.clock)(), &mut |_| {})
                .expect("the day saves");
            apply(
                cx,
                ctx,
                &held,
                Answer {
                    day,
                    outcome: Outcome::Saved,
                },
            );
        }
    }

    #[test]
    fn a_newest_file_still_filling_up_is_asked_again() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        save_setting(&mut cx, "market_data.keep_regions", "10000002=7");
        save_setting(&mut cx, "market_data.keep_days", "30");

        // A first download, not knowing yet how many rows are usual.
        let asked = answer_all(&mut cx, &ctx, |day| if day == 399 { 3 } else { 10 });
        assert_eq!(asked, [399, 398, 397, 396, 395, 394, 393]);
        assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000002:393:398"));
        assert_eq!(
            saved(&cx, "market_data.rows_by_region").as_deref(),
            Some("10000002=10")
        );

        // Still empty an hour later, then a quiet but complete day.
        assert_eq!(answer_all(&mut cx, &ctx, |_| 0), [399]);
        assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000002:393:398"));
        assert_eq!(answer_all(&mut cx, &ctx, |_| 6), [399]);
        assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000002:393:399"));
        assert_eq!(answer_all(&mut cx, &ctx, |_| 6), [0_i64; 0]);
    }

    #[test]
    fn an_earlier_installs_empty_newest_day_is_fetched_again() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        for day in 35..399 {
            let rows: Vec<_> = (34..38).map(|id| (id, price_day(day))).collect();
            cx.store.add_day_history(10_000_002, &rows).expect("rows");
        }
        save_setting(&mut cx, KEY_HAVE_FROM, "35");
        save_setting(&mut cx, KEY_HAVE_TO, "399");
        save_setting(&mut cx, KEY_HAVE_REGIONS, "10000002");
        assert_eq!(answer_all(&mut cx, &ctx, |_| 4), [399]);
        assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000002:35:399"));
    }

    #[test]
    fn a_period_put_back_stops_the_days_from_leaving() {
        let ctx = Context::default();
        let held = handle(&ctx);
        let (year, month) = (wanted(&[(10_000_002, 365)]), wanted(&[(10_000_002, 30)]));
        lock(&held.inner).pruned = Some((400, year.clone()));
        start_prune(&held, &year, 400);
        assert!(lock(&held.inner).pruning.is_none(), "done today");
        lock(&held.inner).prune_items = PRUNE_ITEMS_MAX;
        start_prune(&held, &month, 400);
        // The player takes it back while the days are still leaving.
        start_prune(&held, &year, 400);
        let inner = lock(&held.inner);
        let going = inner.pruning.as_ref().expect("a new pass");
        assert_eq!(going.wanted, year);
        assert_eq!(
            inner.prune_items, PRUNE_ITEMS_START,
            "each pass starts small"
        );
    }

    #[test]
    fn a_thin_first_day_is_seen_after_a_stop() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        save_setting(&mut cx, "market_data.keep_regions", "10000002=7");
        save_setting(&mut cx, "market_data.keep_days", "30");
        // The app closed after the newest day alone was saved, with 3 rows.
        save_setting(&mut cx, KEY_HELD, "10000002:399:399");
        save_setting(&mut cx, "market_data.rows_by_region", "10000002=3");
        answer_all(&mut cx, &ctx, |_| 10);
        assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000002:393:398"));
    }

    #[test]
    fn a_region_counts_its_rows_on_its_own_newest_day() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge and Domain", JITA, AMARR);
        for day in 390..400 {
            let forge = if day == 399 { 1 } else { 10 };
            let rows: Vec<_> = (34..34 + forge).map(|id| (id, price_day(day))).collect();
            cx.store.add_day_history(10_000_002, &rows).expect("rows");
            let rows: Vec<_> = (34..36).map(|id| (id, price_day(day))).collect();
            cx.store.add_day_history(10_000_043, &rows).expect("rows");
        }
        save_setting(&mut cx, KEY_HAVE_FROM, "390");
        save_setting(&mut cx, KEY_HAVE_TO, "399");
        save_setting(&mut cx, KEY_HAVE_REGIONS, "10000002,10000043");
        plan(&mut cx, &handle(&ctx)).expect("a plan");
        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:390:398,10000043:390:399")
        );
        assert_eq!(
            saved(&cx, "market_data.rows_by_region").as_deref(),
            Some("10000002=10,10000043=2")
        );
    }

    fn history_day_at(day: i64, price: i64, volume: u64, orders: u64) -> HistoryDay {
        let money = Money::from_ten_thousandths(price);
        HistoryDay {
            day,
            average: money,
            highest: money,
            lowest: money,
            volume,
            orders,
        }
    }

    type RawHistoryRow = (i64, i64, i64, i64, i64, i64, i64, i64);

    /// Every stored sales history row, all columns, in a fixed order.
    fn raw_history(path: &Path) -> Vec<RawHistoryRow> {
        let conn = rusqlite::Connection::open(path).expect("open database");
        let mut stmt = conn
            .prepare(
                "SELECT type_id, region, day, average, highest, lowest, volume, orders \
                 FROM market_history ORDER BY type_id, region, day",
            )
            .expect("history query");
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            })
            .expect("history rows");
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .expect("history rows read")
    }

    #[test]
    fn a_fresh_install_saves_exact_rows_in_chunks() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge and Domain", JITA, AMARR);
        load_session(&mut cx, &[]);

        let fake = FakeHistory::new();
        let mut reference = Store::open(&dir.path().join("reference.sqlite"), NOW)
            .expect("reference store")
            .store;
        for day in 370..=399 {
            let date = date_of(day);
            let mut file_rows = Vec::new();
            if day == 399 {
                for offset in 0..1099_i64 {
                    let type_id = TypeId::try_from(1000 + offset).expect("type id");
                    let row = history_day_at(day, 10_000 + offset, 10, 1);
                    file_rows.push((10_000_002, type_id, row));
                }
                // A repeated item: the later row must win.
                file_rows.push((10_000_002, 1000, history_day_at(day, 777_000, 999, 7)));
                for offset in 0..510_i64 {
                    let type_id = TypeId::try_from(3000 + offset).expect("type id");
                    file_rows.push((
                        10_000_043,
                        type_id,
                        history_day_at(day, 20_000 + offset, 20, 2),
                    ));
                }
            } else {
                file_rows.push((10_000_002, 5000, history_day_at(day, 30_000 + day, 3, 1)));
                file_rows.push((10_000_043, 5001, history_day_at(day, 40_000 + day, 4, 1)));
            }
            let mut forge = Vec::new();
            let mut domain = Vec::new();
            for (region, type_id, row) in &file_rows {
                if *region == 10_000_002 {
                    forge.push((*type_id, row.clone()));
                } else {
                    domain.push((*type_id, row.clone()));
                }
            }
            reference
                .add_day_history(10_000_002, &forge)
                .expect("reference rows");
            reference
                .add_day_history(10_000_043, &domain)
                .expect("reference rows");
            fake.put_day(&date, &file_rows);
        }

        let requests = fake.clone();
        enable(&mut cx, &ctx, Arc::new(fake));
        settle_until(&mut cx, &ctx, &clock, "the first run", |_, ctx| {
            requests.calls().len() >= 30 && !running(ctx)
        });

        assert_eq!(
            raw_history(&cx.data_dir.join(crate::USER_DB)),
            raw_history(&dir.path().join("reference.sqlite")),
            "every stored column matches one transaction a region"
        );
        assert_eq!(
            cx.store
                .day_history(1000, 10_000_002)
                .expect("the repeated item")
                .iter()
                .find(|day| day.day == 399)
                .map(|day| day.average),
            Some(Money::from_ten_thousandths(777_000)),
            "the later row of a repeated item wins"
        );
        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:370:399,10000043:370:399")
        );
        assert_eq!(
            saved(&cx, "market_data.rows_by_region").as_deref(),
            Some("10000002=1100,10000043=510")
        );
    }

    #[test]
    fn an_added_region_matches_the_reference_and_leaves_the_old_rows() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        let old: Vec<_> = (370..=399)
            .map(|day| (34, history_day_at(day, 555_000 + day, 9, 1)))
            .collect();
        cx.store
            .add_day_history(10_000_002, &old)
            .expect("old rows");
        let old_rows = raw_history(&cx.data_dir.join(crate::USER_DB));
        save_setting(&mut cx, KEY_HELD, "10000002:370:399");
        save_setting(&mut cx, "market_data.keep_regions", "10000002=30");
        save_setting(&mut cx, "market_data.keep_days", "30");

        let fake = FakeHistory::new();
        let mut reference = Store::open(&dir.path().join("reference.sqlite"), NOW)
            .expect("reference store")
            .store;
        for day in 370..=399 {
            let date = date_of(day);
            let mut domain_rows = Vec::new();
            for type_id in [34_u32, 35, 36] {
                domain_rows.push((type_id, history_day_at(day, 70_000 + day, 5, 2)));
            }
            reference
                .add_day_history(10_000_043, &domain_rows)
                .expect("reference rows");
            let mut file_rows: Vec<_> = domain_rows
                .into_iter()
                .map(|(type_id, row)| (10_000_043, type_id, row))
                .collect();
            // The file also holds The Forge: it is not asked for and must not change.
            file_rows.push((10_000_002, 34, history_day_at(day, 999_000, 99, 9)));
            fake.put_day(&date, &file_rows);
        }

        save_setting(&mut cx, "market_data.extra_regions", "10000043");
        load_session(&mut cx, &[]);
        let requests = fake.clone();
        enable(&mut cx, &ctx, Arc::new(fake));
        settle_until(&mut cx, &ctx, &clock, "the added region", |_, ctx| {
            requests.calls().len() >= 30 && !running(ctx)
        });

        let after = raw_history(&cx.data_dir.join(crate::USER_DB));
        let forge_rows: Vec<_> = after
            .iter()
            .filter(|row| row.1 == 10_000_002)
            .copied()
            .collect();
        assert_eq!(forge_rows, old_rows, "The Forge's rows are unchanged");
        let domain_rows: Vec<_> = after
            .iter()
            .filter(|row| row.1 == 10_000_043)
            .copied()
            .collect();
        let reference_rows: Vec<_> = raw_history(&dir.path().join("reference.sqlite"))
            .into_iter()
            .filter(|row| row.1 == 10_000_043)
            .collect();
        assert_eq!(domain_rows, reference_rows, "Domain equals the reference");
        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:370:399,10000043:370:399")
        );
    }

    #[test]
    fn a_region_removed_halfway_is_deleted_and_the_other_day_is_held() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        let held = handle(&ctx);
        {
            let mut inner = lock(&held.inner);
            inner.yesterday = 399;
            inner.asked = Some(need(399, &[10_000_002, 10_000_043]));
            inner.total = 1;
            inner.running = true;
            inner.busy = true;
        }
        let mut rows = Vec::new();
        for offset in 0..1100_u32 {
            rows.push(EverefRow {
                region: 10_000_002,
                type_id: 1000 + offset,
                day: price_day(399),
            });
        }
        for offset in 0..510_u32 {
            rows.push(EverefRow {
                region: 10_000_043,
                type_id: 3000 + offset,
                day: price_day(399),
            });
        }
        let asked = need(399, &[10_000_002, 10_000_043]);
        let grouped = group_rows(&asked, rows);
        let mut worker = open_worker_store(&cx);
        let mut acted = false;
        let written = write_day_chunks(&mut worker, &held, 399, &grouped, &mut |_| {
            if !acted {
                acted = true;
                forget_region(&mut cx, &ctx, 10_000_002).expect("forgotten");
            }
        })
        .expect("chunks saved");
        finish_day(&mut worker, &held, 399, &written, false, (cx.clock)())
            .expect("bookkeeping saved");

        assert_eq!(
            worker.day_rows_by_region(399).expect("rows"),
            BTreeMap::from([(10_000_043, 510)])
        );
        assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000043:399:399"));
        assert_eq!(held_days(&cx, 10_000_002), None);
        assert_eq!(held_days(&cx, 10_000_043), Some((399, 399)));
        assert!(
            worker
                .day_history(1000, 10_000_002)
                .expect("rows")
                .is_empty()
        );
    }

    #[test]
    fn all_regions_turned_off_halfway_holds_the_kept_regions() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        save_setting(&mut cx, KEY_HELD, "0:398:398");
        let held = handle(&ctx);
        {
            let mut inner = lock(&held.inner);
            inner.held = Held::from([(EVERY_REGION, (398, 398))]);
            inner.yesterday = 399;
            inner.asked = Some(need(399, &[EVERY_REGION]));
            inner.total = 1;
            inner.running = true;
            inner.busy = true;
        }
        let mut rows = Vec::new();
        for offset in 0..1100_u32 {
            rows.push(EverefRow {
                region: 10_000_002,
                type_id: 1000 + offset,
                day: price_day(399),
            });
        }
        for offset in 0..510_u32 {
            rows.push(EverefRow {
                region: 10_000_032,
                type_id: 2000 + offset,
                day: price_day(399),
            });
            rows.push(EverefRow {
                region: 10_000_043,
                type_id: 3000 + offset,
                day: price_day(399),
            });
        }
        let asked = need(399, &[EVERY_REGION]);
        let grouped = group_rows(&asked, rows);
        let mut worker = open_worker_store(&cx);
        let mut acted = false;
        let written = write_day_chunks(&mut worker, &held, 399, &grouped, &mut |_| {
            if !acted {
                acted = true;
                split_every(&mut cx, &ctx, &BTreeSet::from([10_000_002, 10_000_043]))
                    .expect("split");
            }
        })
        .expect("chunks saved");
        finish_day(&mut worker, &held, 399, &written, false, (cx.clock)())
            .expect("bookkeeping saved");

        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:398:399,10000043:398:399")
        );
        assert_eq!(
            worker.day_rows_by_region(399).expect("rows"),
            BTreeMap::from([(10_000_002, 1100), (10_000_043, 510)])
        );
    }

    #[test]
    fn a_stop_after_the_first_chunk_is_asked_again_and_ends_right() {
        let dir = data_dir_with_domain();
        let rows: Vec<(u32, TypeId, HistoryDay)> = (0..1100_u32)
            .map(|offset| {
                (
                    10_000_002,
                    1000 + offset,
                    history_day_at(399, 10_000 + i64::from(offset), 5, 1),
                )
            })
            .collect();
        let sorted: Vec<(TypeId, HistoryDay)> = rows
            .iter()
            .map(|(_, type_id, row)| (*type_id, row.clone()))
            .collect();
        let first_chunk: Vec<(TypeId, HistoryDay)> =
            sorted.iter().take(SAVE_ROWS_START).cloned().collect();
        {
            let clock = Arc::new(AtomicI64::new(LATE));
            let ctx = Context::default();
            let mut cx = shared(&dir, ctx, &clock);
            add_hub(&mut cx.store, "Forge", JITA, JITA);
            save_setting(&mut cx, KEY_HELD, "10000002:393:398");
            save_setting(&mut cx, "market_data.keep_regions", "10000002=7");
            save_setting(&mut cx, "market_data.keep_days", "30");
            let mut worker = open_worker_store(&cx);
            worker
                .in_one_save(|store| -> mop_store::Result<()> {
                    store.write_day_rows(10_000_002, &first_chunk)?;
                    Ok(())
                })
                .expect("the first chunk commits")
                .expect("the first chunk writes");
            assert_eq!(saved(&cx, KEY_HELD).as_deref(), Some("10000002:393:398"));
        }

        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut again = shared(&dir, ctx.clone(), &clock);
        load_session(&mut again, &[]);
        let fake = FakeHistory::new();
        fake.put_day(&date_of(399), &rows);
        let requests = fake.clone();
        enable(&mut again, &ctx, Arc::new(fake));
        settle_until(&mut again, &ctx, &clock, "the day again", |_, ctx| {
            !requests.calls().is_empty() && !running(ctx)
        });

        assert_eq!(requests.calls(), [date_of(399)], "the day is asked again");
        assert_eq!(saved(&again, KEY_HELD).as_deref(), Some("10000002:393:399"));
        assert_eq!(
            again.store.day_rows_by_region(399).expect("rows"),
            BTreeMap::from([(10_000_002, 1100)])
        );
        let reference = dir.path().join("reference.sqlite");
        let mut expected = Store::open(&reference, NOW).expect("reference store").store;
        expected
            .add_day_history(10_000_002, &sorted)
            .expect("reference rows");
        let stored: Vec<_> = raw_history(&again.data_dir.join(crate::USER_DB))
            .into_iter()
            .filter(|row| row.1 == 10_000_002 && row.2 == 399)
            .collect();
        let wanted: Vec<_> = raw_history(&reference)
            .into_iter()
            .filter(|row| row.1 == 10_000_002 && row.2 == 399)
            .collect();
        assert_eq!(stored, wanted);
    }

    #[test]
    fn the_revision_rises_at_seven_days_and_at_the_end_only() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        save_setting(&mut cx, "market_data.keep_regions", "10000002=10");
        save_setting(&mut cx, "market_data.keep_days", "30");
        load_session(&mut cx, &[]);
        let fake = FakeHistory::new();
        let requests = fake.clone();
        enable(&mut cx, &ctx, Arc::new(fake));
        let held = handle(&ctx);
        let mut revision = cx.store.revision();
        let mut rises = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut finished = false;
        while Instant::now() < deadline {
            if !busy(&ctx) {
                clock.fetch_add(2, Ordering::SeqCst);
            }
            tick(&mut cx, &ctx);
            let after = cx.store.revision();
            if after != revision {
                let (done, running) = {
                    let inner = lock(&held.inner);
                    (inner.done, inner.running)
                };
                assert_eq!(after, revision + 1, "each note raises the revision once");
                rises.push((done, running));
                revision = after;
            }
            if requests.calls().len() >= 10 && !running(&ctx) {
                finished = true;
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(finished, "the revision notes did not finish");
        assert_eq!(rises, [(7, true), (10, false)]);
        assert_eq!(requests.calls().len(), 10);
    }

    #[test]
    fn the_next_save_size_follows_the_commit_time() {
        assert_eq!(next_rows(500, Duration::from_millis(101)), 250);
        assert_eq!(next_rows(100, Duration::from_millis(900)), 100);
        assert_eq!(next_rows(100, Duration::from_millis(10)), 125);
        assert_eq!(next_rows(450, Duration::from_millis(10)), 562);
        assert_eq!(next_rows(1_900, Duration::from_millis(10)), 2_000);
        assert_eq!(next_rows(200, Duration::from_millis(50)), 200);
        assert_eq!(next_rows(200, Duration::from_millis(100)), 200);
    }

    fn panic_history_client() -> ! {
        panic!("the test history client panics");
    }

    struct PanickingHistory;

    impl BytesHttp for PanickingHistory {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            panic_history_client();
        }
    }

    /// Checks that a panicking worker's day was cleaned up and its data version hold was let go.
    fn assert_panicked_worker_was_cleaned_up(cx: &mut Shared, ctx: &Context) {
        assert!(!running(ctx), "no run is going after the worker panicked");
        assert!(!busy(ctx), "no day is out after the worker panicked");
        assert!(
            !lock(&handle(ctx).inner).saves.saving,
            "saving is cleared after the worker panicked"
        );
        assert_eq!(failure(ctx).as_deref(), Some(WORKER_STOPPED));

        let before = cx.store.data_version();
        let mut other = Store::open(&cx.data_dir.join(crate::USER_DB), (cx.clock)())
            .expect("the second connection opens")
            .store;
        other
            .set_setting("test.after_worker_panic", &before.to_string())
            .expect("the second connection writes");
        assert_ne!(
            cx.store.data_version(),
            before,
            "the data version follows a write again"
        );
    }

    #[test]
    fn a_panicking_client_still_sends_the_failed_answer() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        load_session(&mut cx, &[]);
        enable(&mut cx, &ctx, Arc::new(PanickingHistory));

        settle_until(&mut cx, &ctx, &clock, "the worker panic", |_, ctx| {
            !running(ctx) && failure(ctx).is_some()
        });
        for _ in 0..3 {
            clock.fetch_add(2, Ordering::SeqCst);
            tick(&mut cx, &ctx);
        }
        assert_panicked_worker_was_cleaned_up(&mut cx, &ctx);
    }

    #[test]
    fn a_panic_after_opening_the_store_still_sends_the_failed_answer() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = shared(&dir, ctx.clone(), &clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        load_session(&mut cx, &[]);
        let (reached, wait_reached) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        *lock(&AFTER_OPEN) = Some((
            cx.data_dir.clone(),
            Box::new(move || {
                reached.send(()).expect("the test waits for the open");
                if gate.recv().is_ok() {
                    panic!("the worker stops after opening its store");
                }
            }),
        ));
        enable(&mut cx, &ctx, Arc::new(FakeHistory::new()));
        clock.fetch_add(2, Ordering::SeqCst);
        tick(&mut cx, &ctx);
        wait_reached
            .recv_timeout(Duration::from_secs(5))
            .expect("the worker opened its store");

        // A tick while the worker waits after opening holds the data version.
        clock.fetch_add(2, Ordering::SeqCst);
        tick(&mut cx, &ctx);
        assert!(lock(&handle(&ctx).inner).saves.saving);
        let held_version = cx.store.data_version();
        release.send(()).expect("the worker goes on");
        settle_until(&mut cx, &ctx, &clock, "the worker panic", |_, ctx| {
            !running(ctx) && failure(ctx).is_some()
        });
        for _ in 0..3 {
            clock.fetch_add(2, Ordering::SeqCst);
            tick(&mut cx, &ctx);
        }
        assert_panicked_worker_was_cleaned_up(&mut cx, &ctx);
        assert_eq!(
            cx.store.setting("test.after_worker_panic").expect("read"),
            Some(held_version.to_string()),
            "the second write went through after the hold was let go"
        );
    }

    /// Ticks until no row past its period is left.
    fn settle_prune(cx: &mut Shared, ctx: &Context, clock: &Arc<AtomicI64>) {
        settle_until(cx, ctx, clock, "the old days", |_, ctx| {
            !pruning(ctx) && lock(&handle(ctx).inner).pruned.is_some()
        });
    }

    /// A store where The Forge keeps 7 days and holds days 380 to 399 of items 34 up to, but not
    /// including, `34 + items`.
    fn twenty_days(
        dir: &tempfile::TempDir,
        ctx: &Context,
        clock: &Arc<AtomicI64>,
        items: u32,
    ) -> Shared {
        let mut cx = shared(dir, ctx.clone(), clock);
        add_hub(&mut cx.store, "Forge", JITA, JITA);
        let rows: Vec<(TypeId, HistoryDay)> = (380..=399)
            .flat_map(|day| (34..34 + items).map(move |id| (id, price_day(day))))
            .collect();
        cx.store.add_day_history(10_000_002, &rows).expect("rows");
        save_setting(&mut cx, KEY_HELD, "10000002:380:399");
        save_setting(&mut cx, "market_data.keep_regions", "10000002=7");
        save_setting(&mut cx, "market_data.keep_days", "7");
        load_session(&mut cx, &[]);
        cx
    }

    /// Keeps the worker busy until the sender is dropped.
    fn block_worker(cx: &Shared) -> Sender<()> {
        let (release, gate) = mpsc::channel::<()>();
        assert!(
            cx.worker
                .run(Box::new(move || while gate.recv().is_ok() {}))
        );
        release
    }

    #[test]
    fn a_frame_drops_no_day_and_asks_for_no_frame() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = twenty_days(&dir, &ctx, &clock, 100);
        let release = block_worker(&cx);
        enable(&mut cx, &ctx, Arc::new(FakeHistory::new()));
        // Turning the import on asks for the first two frames.
        let mut waits = Vec::new();
        for _ in 0..10 {
            clock.fetch_add(2, Ordering::SeqCst);
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| tick(&mut cx, &ctx));
            output.textures_delta.clear();
            let root = output.viewport_output.get(&egui::ViewportId::ROOT);
            waits.push(root.expect("the window").repaint_delay);
        }
        let waits = waits.split_off(4);

        assert!(pruning(&ctx), "the old days are on their way out");
        assert_eq!(
            saved(&cx, KEY_HELD).as_deref(),
            Some("10000002:393:399"),
            "the range is cut before the first day goes"
        );
        assert_eq!(cx.store.day_history_rows().expect("rows"), 2_000);
        assert!(
            waits.iter().all(|wait| *wait > Duration::from_secs(30)),
            "only the idle check asks for a frame: {waits:?}"
        );

        let revision = cx.store.revision();
        drop(release);
        settle_prune(&mut cx, &ctx, &clock);
        assert_eq!(cx.store.day_history_rows().expect("rows"), 700);
        assert_eq!(cx.store.revision(), revision, "no page shows what left");
    }

    #[test]
    fn a_write_from_the_window_goes_through_while_days_leave() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = twenty_days(&dir, &ctx, &clock, 3_000);
        enable(&mut cx, &ctx, Arc::new(FakeHistory::new()));
        run_frames(&mut cx, &ctx, &clock, 1);
        let mut during = 0;
        let mut longest = Duration::ZERO;
        let deadline = Instant::now() + Duration::from_secs(120);
        while pruning(&ctx) {
            assert!(Instant::now() < deadline, "the old days never left");
            let started = Instant::now();
            save_setting(&mut cx, "test.window_write", &during.to_string());
            longest = longest.max(started.elapsed());
            during += 1;
            run_frames(&mut cx, &ctx, &clock, 1);
        }
        assert!(during >= 3, "{during} writes while the days left");
        assert!(longest < Duration::from_secs(5), "a write took {longest:?}");
        assert_eq!(cx.store.day_history_rows().expect("rows"), 21_000);
        assert_eq!(failure(&ctx), None);
    }

    #[test]
    fn closing_while_days_leave_prunes_again_at_the_next_start() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        {
            let ctx = Context::default();
            let mut cx = twenty_days(&dir, &ctx, &clock, 100);
            let held = handle(&ctx);
            plan(&mut cx, &held).expect("a plan");
            let mut worker = open_worker_store(&cx);
            let more =
                prune_step(&mut worker, &held, &mut KeptLonger::default(), 9).expect("a step");
            assert!(more);
            // Items 34 to 43 lost 13 days each.
            assert_eq!(cx.store.day_history_rows().expect("rows"), 1_870);
        }
        let ctx = Context::default();
        let mut again = shared(&dir, ctx.clone(), &clock);
        load_session(&mut again, &[]);
        let fake = FakeHistory::new();
        enable(&mut again, &ctx, Arc::new(fake.clone()));
        settle_prune(&mut again, &ctx, &clock);
        assert_eq!(again.store.day_history_rows().expect("rows"), 700);
        assert_eq!(saved(&again, KEY_HELD).as_deref(), Some("10000002:393:399"));
        assert!(fake.calls().is_empty(), "nothing is missing");
    }

    #[test]
    fn a_question_about_a_deletion_stops_the_days_from_leaving() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = twenty_days(&dir, &ctx, &clock, 100);
        let held = handle(&ctx);
        plan(&mut cx, &held).expect("a plan");
        let mut worker = open_worker_store(&cx);
        let mut longer = KeptLonger::default();
        hold(&ctx, LATE);
        assert_eq!(prune_step(&mut worker, &held, &mut longer, 9), Ok(false));
        assert_eq!(cx.store.day_history_rows().expect("rows"), 2_000);
        release(&ctx);
        assert_eq!(prune_step(&mut worker, &held, &mut longer, 9), Ok(true));
        assert_eq!(cx.store.day_history_rows().expect("rows"), 1_870);
    }

    #[test]
    fn an_item_a_hub_starts_to_show_between_two_steps_keeps_its_days() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = twenty_days(&dir, &ctx, &clock, 100);
        let held = handle(&ctx);
        plan(&mut cx, &held).expect("a plan");
        let mut worker = open_worker_store(&cx);
        let mut longer = KeptLonger::default();
        assert_eq!(prune_step(&mut worker, &held, &mut longer, 9), Ok(true));
        let hub = cx.store.hubs().expect("hubs").first().expect("a hub").id;
        save_setting(
            &mut cx,
            &format!("markets.saved.hub.{hub}.{JITA}.{JITA}"),
            &format!(
                r#"{{"prices_at":null,"fetched_at":{LATE},"from":[30000142,10000002],"to":[30000142,10000002],"items":[34,50],"kept":[]}}"#
            ),
        );
        while prune_step(&mut worker, &held, &mut longer, 9).expect("a step") {}
        let days = |item| cx.store.day_history(item, 10_000_002).expect("days").len();
        assert_eq!(days(34), 7, "its days had left already");
        assert_eq!(days(50), 20, "it came in time");
        assert_eq!(days(51), 7);
    }

    #[test]
    fn a_longer_period_stops_a_step_planned_for_the_shorter_one() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = twenty_days(&dir, &ctx, &clock, 100);
        let held = handle(&ctx);
        plan(&mut cx, &held).expect("a plan");
        let mut worker = open_worker_store(&cx);
        let mut longer = KeptLonger::default();
        assert_eq!(prune_step(&mut worker, &held, &mut longer, 9), Ok(true));
        save_setting(&mut cx, "market_data.keep_regions", "10000002=30");
        plan(&mut cx, &held).expect("a plan for 30 days");
        while prune_step(&mut worker, &held, &mut longer, 9).expect("a step") {}
        assert_eq!(cx.store.day_history_rows().expect("rows"), 1_870);
        let pruned = lock(&held.inner).pruned.clone().expect("done");
        assert_eq!(pruned.1.keep, BTreeMap::from([(10_000_002, 30)]));
    }

    #[test]
    fn a_change_just_before_a_step_takes_the_lock_drops_nothing() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = twenty_days(&dir, &ctx, &clock, 100);
        let held = handle(&ctx);
        plan(&mut cx, &held).expect("a plan");
        let mut worker = open_worker_store(&cx);
        let read = |worker: &mut Store| {
            let going = leaving(&held).expect("days to drop");
            let longer = KeptLonger {
                read_at: Some((worker.data_version(), going.today)),
                items: kept_longer(worker, going.today).expect("items"),
            };
            (going, longer)
        };
        let all = |cx: &Shared| cx.store.day_history_rows().expect("rows");

        // The window saves something, such as a hub's new items.
        let (going, longer) = read(&mut worker);
        save_setting(&mut cx, "test.window_write", "1");
        assert_eq!(drop_items(&mut worker, &held, going, &longer, 9), Ok(true));
        assert_eq!(all(&cx), 2_000, "the items are read again first");

        // The player is asked about a deletion.
        let (going, longer) = read(&mut worker);
        hold(&ctx, LATE);
        assert_eq!(drop_items(&mut worker, &held, going, &longer, 9), Ok(true));
        assert_eq!(all(&cx), 2_000, "nothing leaves behind the question");
        release(&ctx);

        // Another period replaces the one that was read.
        let (going, longer) = read(&mut worker);
        start_prune(&held, &wanted(&[(10_000_002, 30)]), 400);
        assert_eq!(drop_items(&mut worker, &held, going, &longer, 9), Ok(true));
        assert_eq!(all(&cx), 2_000, "the shorter period no longer counts");

        let (going, longer) = read(&mut worker);
        start_prune(&held, &wanted(&[(10_000_002, 7)]), 400);
        assert_eq!(drop_items(&mut worker, &held, going, &longer, 9), Ok(true));
        let (going, longer) = read(&mut worker);
        assert_eq!(drop_items(&mut worker, &held, going, &longer, 9), Ok(true));
        assert_eq!(
            all(&cx),
            1_870,
            "unchanged, items 34 to 43 lose 13 days each"
        );
    }

    #[test]
    fn a_failed_prune_is_told_and_tried_again() {
        let dir = data_dir_with_domain();
        let clock = Arc::new(AtomicI64::new(LATE));
        let ctx = Context::default();
        let mut cx = twenty_days(&dir, &ctx, &clock, 100);
        // An item id no item can have: the prune stops when it gets there.
        let edit = |sql: &str| {
            rusqlite::Connection::open(dir.path().join("user.sqlite"))
                .expect("the store opens")
                .execute_batch(sql)
                .expect("the row changes");
        };
        let release = block_worker(&cx);
        enable(&mut cx, &ctx, Arc::new(FakeHistory::new()));
        run_frames(&mut cx, &ctx, &clock, 1);
        edit("INSERT INTO market_history VALUES (9999999999, 10000002, 399, 1, 1, 1, 1, 1)");
        drop(release);
        settle_until(&mut cx, &ctx, &clock, "the failure", |_, ctx| {
            failure(ctx).is_some()
        });
        edit("DELETE FROM market_history WHERE type_id = 9999999999");
        settle_prune(&mut cx, &ctx, &clock);
        assert_eq!(cx.store.day_history_rows().expect("rows"), 700);
        assert_eq!(failure(&ctx), None, "the retry worked");
    }

    #[test]
    fn the_next_step_covers_fewer_items_after_a_slow_one() {
        assert_eq!(next_items(40, Duration::from_millis(51)), 20);
        assert_eq!(next_items(6, Duration::from_secs(1)), 5);
        assert_eq!(next_items(20, Duration::from_millis(24)), 25);
        assert_eq!(next_items(900, Duration::from_millis(1)), 1_000);
        assert_eq!(next_items(20, Duration::from_millis(50)), 20);
    }
}
