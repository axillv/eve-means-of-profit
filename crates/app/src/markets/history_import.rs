//! The daily sales history download: EVE Ref's one file a day for the route's regions, each region
//! kept for its own period from the Market data section.
//!
//! One file holds every region, so a run asks for each day once and saves it for the regions that
//! lack it. The worker fetches one day at a time; the UI thread saves each answer and asks for the
//! next day. A region added or a period changed during a run is taken in before the next day. The state lives in the egui context, as the Markets page's update does, and `App::new`
//! leaves it off until `App::import_sales_history_at_start` turns it on.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::RangeInclusive;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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
/// How long one frame spends on dropping rows, and the item ids one step covers.
const PRUNE_SLICE: Duration = Duration::from_millis(25);
const PRUNE_ITEMS: TypeId = 40;
/// The seconds one [`hold`] lasts without another.
const HOLD_SECS: i64 = 2;
/// The seconds in a whole UTC day.
const DAY_SECS: i64 = 86_400;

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
    /// The day's rows, already narrowed to the regions asked for.
    Rows(Vec<EverefRow>),
    /// EVE Ref does not have the day.
    Missing,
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

/// The one run's state, kept between frames.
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

/// The last run's failure text, until a later day is saved.
pub fn failure(ctx: &Context) -> Option<String> {
    lock(&handle(ctx).inner).failure.clone()
}

/// Whether a run is going.
pub fn running(ctx: &Context) -> bool {
    lock(&handle(ctx).inner).running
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
        return;
    }
    let answers: Vec<Answer> = lock(&held.inner).rx.try_iter().collect();
    for answer in answers {
        apply(cx, ctx, &held, answer);
    }
    let now = (cx.clock)();
    if lock(&held.inner)
        .hold_until
        .is_some_and(|until| now < until)
    {
        ctx.request_repaint_after(Duration::from_secs(1));
        return;
    }
    if let Err(text) = prune_some(cx, ctx, &held) {
        end_run(&held, now, Some(text));
    }
    let (busy, running) = {
        let inner = lock(&held.inner);
        (inner.busy, inner.running)
    };
    if busy {
        wake_later(ctx, &held, now);
        return;
    }
    if running {
        if !changed(cx, &held, now) {
            pump(cx, ctx, &held, now);
            wake_later(ctx, &held, now);
            return;
        }
        // Every day saved so far is in the held ranges, so the new plan only asks for the rest.
        let mut inner = lock(&held.inner);
        inner.running = false;
        inner.remaining.clear();
        inner.last_ended = None;
        inner.last_planned = None;
    }
    // The saved hubs' structures and their systems are only known once the session has loaded.
    // Planning before then would read a structure hub as having no region and start the whole year
    // over, only to start it again when the session arrived.
    if !cx.session.loaded() {
        wake_later(ctx, &held, now);
        return;
    }
    if !plan_due(&held, now) {
        wake_later(ctx, &held, now);
        return;
    }
    lock(&held.inner).last_planned = Some(now);
    let planned = plan(cx, &held);
    let plan = match planned {
        Ok(plan) => plan,
        Err(text) => {
            end_run(&held, now, Some(text));
            wake_later(ctx, &held, now);
            return;
        }
    };
    let mut inner = lock(&held.inner);
    if inner.pruning.is_some() {
        ctx.request_repaint();
    }
    if inner.running || inner.busy || plan.needs.is_empty() || !due(inner.last_ended, now) {
        drop(inner);
        wake_later(ctx, &held, now);
        return;
    }
    begin(&mut inner, plan, now);
    drop(inner);
    pump(cx, ctx, &held, now);
    wake_later(ctx, &held, now);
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
fn kept_longer(cx: &mut Shared, today: i64) -> Result<BTreeMap<(u32, TypeId), i64>, String> {
    let mut longer = BTreeMap::new();
    for shown in hub_update::shown_items(&mut cx.store).map_err(|error| save_error(&error))? {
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

/// Rows leaving in steps, so the window never waits for them. The held ranges are cut before the
/// first step and a new start of the app prunes again, so stopping halfway loses nothing.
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
    inner.pruning = Some(Pruning {
        wanted: wanted.clone(),
        today,
        next: 0,
    });
}

/// Drops rows for a moment, a few items at a time, and asks for the next frame while any are left.
fn prune_some(cx: &mut Shared, ctx: &Context, handle: &Handle) -> Result<(), String> {
    let Some(mut going) = lock(&handle.inner).pruning.take() else {
        return Ok(());
    };
    // Read in each frame: a Markets update may have brought new items meanwhile.
    let longer = kept_longer(cx, going.today)?;
    let started = Instant::now();
    while started.elapsed() < PRUNE_SLICE {
        let first = cx
            .store
            .next_history_type(going.next)
            .map_err(|error| save_error(&error))?;
        let Some(first) = first else {
            lock(&handle.inner).pruned = Some((going.today, going.wanted));
            return Ok(());
        };
        let last = first.checked_add(PRUNE_ITEMS).unwrap_or(TypeId::MAX);
        prune_rows(cx, &going, &longer, first..=last)?;
        let Some(next) = last.checked_add(1) else {
            lock(&handle.inner).pruned = Some((going.today, going.wanted));
            return Ok(());
        };
        going.next = next;
    }
    lock(&handle.inner).pruning = Some(going);
    ctx.request_repaint();
    Ok(())
}

/// One step of a prune: every region's rows of a few items.
fn prune_rows(
    cx: &mut Shared,
    going: &Pruning,
    longer: &BTreeMap<(u32, TypeId), i64>,
    types: RangeInclusive<TypeId>,
) -> Result<(), String> {
    let (wanted, today) = (&going.wanted, going.today);
    if let Some(keep) = wanted.keep.get(&EVERY_REGION) {
        cx.store
            .prune_day_history(first_day(today, *keep)?, longer, types)
            .map_err(|error| save_error(&error))?;
        return Ok(());
    }
    for (region, keep) in &wanted.keep {
        cx.store
            .prune_region_history(*region, first_day(today, *keep)?, longer, types.clone())
            .map_err(|error| save_error(&error))?;
    }
    let regions: Vec<u32> = wanted.keep.keys().copied().collect();
    cx.store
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
    // An empty list asks for every region of the file.
    let regions = if need.regions.contains(&EVERY_REGION) {
        Vec::new()
    } else {
        need.regions.clone()
    };
    let day = need.day;
    inner.asked = Some(need);
    inner.busy = true;
    inner.next_at = now.checked_add(REQUEST_GAP_SECS).unwrap_or(i64::MAX);
    let job = Job {
        client: Client(bytes),
        day,
        regions,
        tx,
        ctx: ctx.clone(),
    };
    let queued = cx.worker.run(Box::new(move || job.run()));
    if !queued {
        inner.busy = false;
        inner.running = false;
        inner.last_ended = Some(now);
        inner.remaining.clear();
        inner.failure = Some("The background worker has stopped. Restart the app.".to_owned());
    }
}

/// One day's request on the worker.
struct Job {
    client: Client,
    day: i64,
    regions: Vec<u32>,
    tx: Sender<Answer>,
    ctx: Context,
}

impl Job {
    fn run(self) {
        let outcome = match day_text(self.day) {
            Some(text) => match fetch_day(&self.client, &text, &self.regions) {
                Ok(Some(rows)) => Outcome::Rows(rows),
                Ok(None) => Outcome::Missing,
                Err(MarketError::RateLimited { retry_after_secs }) => Outcome::RateLimited {
                    seconds: retry_after_secs,
                },
                Err(error) => Outcome::Failed(error.to_string()),
            },
            None => Outcome::Failed(OUT_OF_RANGE.to_owned()),
        };
        drop(self.tx.send(Answer {
            day: self.day,
            outcome,
        }));
        self.ctx.request_repaint();
    }
}

/// A day as `YYYY-MM-DD`, as EVE Ref's files are named.
pub(super) fn day_text(day: i64) -> Option<String> {
    let seconds = day.checked_mul(DAY_SECS)?;
    let text = crate::orders::rows::utc_text(seconds);
    text.split_once(' ').map(|(date, _)| date.to_owned())
}

/// Takes one finished day's answer.
fn apply(cx: &mut Shared, ctx: &Context, held: &Handle, answer: Answer) {
    let now = (cx.clock)();
    let Some(need) = lock(&held.inner)
        .asked
        .take()
        .filter(|need| need.day == answer.day)
    else {
        end_run(
            held,
            now,
            Some("The sales history answer is not the day asked for.".to_owned()),
        );
        return;
    };
    match answer.outcome {
        Outcome::Rows(rows) => save_day(cx, ctx, held, &need, rows, now),
        Outcome::Missing => {
            let (waiting, empty) = split_missing(held, &need);
            skip_newer(held, need.day, &waiting);
            record_day(cx, ctx, held, need.day, &empty, &BTreeMap::new(), now);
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
    cx: &Shared,
    held: &Handle,
    need: &Need,
    written: &BTreeMap<u32, u64>,
) -> Result<(Vec<u32>, Vec<u32>), String> {
    let usual = market_data::rows_a_day(&cx.store)?;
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

/// Saves one day's rows per region, then moves the regions' held ranges over it.
fn save_day(
    cx: &mut Shared,
    ctx: &Context,
    held: &Handle,
    need: &Need,
    rows: Vec<EverefRow>,
    now: i64,
) {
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
    let mut written = BTreeMap::new();
    for (region, day_rows) in &grouped {
        match cx.store.add_day_history(*region, day_rows) {
            Ok(count) => {
                written.insert(*region, count);
            }
            Err(error) => {
                end_run(held, now, Some(save_error(&error)));
                return;
            }
        }
    }
    let (filling, complete) = match split_filling(cx, held, need, &written) {
        Ok(split) => split,
        Err(error) => {
            end_run(held, now, Some(error));
            return;
        }
    };
    skip_newer(held, need.day, &filling);
    record_day(cx, ctx, held, need.day, &complete, &written, now);
}

/// Moves the held ranges of `regions` over a day and saves them, the day's row counts and the
/// update time. The day may have no rows, as an older missing day does. Without regions the day
/// only counts as done.
fn record_day(
    cx: &mut Shared,
    ctx: &Context,
    held: &Handle,
    day: i64,
    regions: &[u32],
    written: &BTreeMap<u32, u64>,
    now: i64,
) {
    if !regions.is_empty()
        && let Err(error) = save_progress(cx, held, day, regions, written, now)
    {
        end_run(held, now, Some(error));
        return;
    }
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

/// The saving half of [`record_day`].
fn save_progress(
    cx: &mut Shared,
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
    save_held(cx, &ranges)?;
    cx.store
        .set_setting(KEY_UPDATED_AT, &now.to_string())
        .map_err(|error| save_error(&error))?;
    // The newest day's rows are the ones the disk sizes use.
    let rows: BTreeMap<u32, u64> = written
        .iter()
        .filter(|(region, _)| newest.contains(region) || newest.contains(&EVERY_REGION))
        .map(|(region, rows)| (*region, *rows))
        .collect();
    if !rows.is_empty() {
        market_data::save_rows_a_day(&mut cx.store, &rows)?;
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
        Some(keep) => (first_day(today, keep)?, kept_longer(cx, today)?),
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
    let mut held = load_held(cx)?;
    if let Some(every) = held.remove(&EVERY_REGION) {
        for region in regions {
            let range = held.get(region).map_or(every, |own| joined(*own, every));
            held.insert(*region, range);
        }
        save_held(cx, &held)?;
    }
    let handle = handle(ctx);
    let mut inner = lock(&handle.inner);
    inner.held = held;
    inner.loose.clear();
    if let Some(asked) = &mut inner.asked
        && asked.regions.contains(&EVERY_REGION)
    {
        asked.regions = regions.iter().copied().collect();
    }
    inner.wanted = None;
    inner.last_planned = None;
    Ok(())
}

/// Deletes a removed region's rows and forgets its held range, so adding it again fetches its days
/// again. A run that was fetching the region is planned again.
pub(crate) fn forget_region(cx: &mut Shared, ctx: &Context, region: u32) -> Result<(), String> {
    let mut held = load_held(cx)?;
    if held.remove(&region).is_some() {
        save_held(cx, &held)?;
    }
    {
        let handle = handle(ctx);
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
    cx.store
        .forget_region_history(region)
        .map_err(|error| save_error(&error))?;
    Ok(())
}

fn read_text(cx: &Shared, key: &str) -> Result<Option<String>, String> {
    cx.store.setting(key).map_err(|error| save_error(&error))
}

fn read_day(cx: &Shared, key: &str) -> Result<Option<i64>, String> {
    Ok(read_text(cx, key)?.and_then(|text| text.parse::<i64>().ok()))
}

/// The held ranges as saved, or the one range an earlier version saved for its region list.
fn read_held(cx: &Shared) -> Result<Held, String> {
    if let Some(text) = read_text(cx, KEY_HELD)? {
        // Text that cannot be read holds nothing: the days are fetched again.
        return Ok(parse_held(&text).unwrap_or_default());
    }
    let (Some(from), Some(to), Some(regions)) = (
        read_day(cx, KEY_HAVE_FROM)?,
        read_day(cx, KEY_HAVE_TO)?,
        read_text(cx, KEY_HAVE_REGIONS)?,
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
    let held = read_held(cx)?;
    if read_text(cx, KEY_HELD)?.is_none() && !held.is_empty() {
        save_held(cx, &held)?;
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
    let text = held
        .iter()
        .map(|(region, (from, to))| format!("{region}:{from}:{to}"))
        .collect::<Vec<_>>()
        .join(",");
    cx.store
        .set_setting(KEY_HELD, &text)
        .map_err(|error| save_error(&error))?;
    for key in [KEY_HAVE_FROM, KEY_HAVE_TO, KEY_HAVE_REGIONS] {
        cx.store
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
    use std::sync::{Arc, Mutex};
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

    /// Answers every day with an empty published file and records the day asked for.
    #[derive(Clone)]
    struct FakeHistory {
        calls: Arc<Mutex<Vec<String>>>,
        body: Arc<Vec<u8>>,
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
            }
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
            lock(&self.calls).push(date);
            Ok(BytesResponse {
                status: 200,
                etag: None,
                last_modified: None,
                retry_after: None,
                body: (*self.body).clone(),
            })
        }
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
        for _ in 0..5_000 {
            clock.fetch_add(2, Ordering::SeqCst);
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
        run_frames(&mut cx, &ctx, &clock, 5);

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
        run_frames(&mut cx, &ctx, &clock, 5);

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
        let longer = kept_longer(&mut cx, 400).expect("items");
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
        apply(
            &mut cx,
            &ctx,
            &held,
            Answer {
                day: 369,
                outcome: Outcome::Rows(Vec::new()),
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
        loop {
            let next = lock(&held.inner).remaining.pop_front();
            let Some(next) = next else {
                return asked;
            };
            let day = next.day;
            asked.push(day);
            lock(&held.inner).asked = Some(next);
            let rows = (0..rows(day))
                .map(|index| EverefRow {
                    type_id: 34 + index,
                    region: 10_000_002,
                    day: price_day(day),
                })
                .collect();
            apply(
                cx,
                ctx,
                &held,
                Answer {
                    day,
                    outcome: Outcome::Rows(rows),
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
        start_prune(&held, &month, 400);
        // The player takes it back while the days are still leaving.
        start_prune(&held, &year, 400);
        let inner = lock(&held.inner);
        let going = inner.pruning.as_ref().expect("a new pass");
        assert_eq!(going.wanted, year);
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
}
