//! The daily sales history download: EVE Ref's one file a day for the route's regions, kept for
//! the Keep period the Market data section saves.
//!
//! The worker fetches one day at a time; the UI thread saves each answer and asks for the next
//! day. The state lives in the egui context, as the Markets page's update does, and `App::new`
//! leaves it off until `App::import_sales_history_at_start` turns it on.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use egui::Context;
use mop_core::industry::TypeId;
use mop_market::error::MarketError;
use mop_market::everef::{EverefRow, fetch_day};
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_market::history::HistoryDay;
use mop_sde::Sde;
use mop_store::Store;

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
/// The seconds in a whole UTC day.
const DAY_SECS: i64 = 86_400;

const KEY_HAVE_FROM: &str = "market_data.have_from";
const KEY_HAVE_TO: &str = "market_data.have_to";
const KEY_HAVE_REGIONS: &str = "market_data.have_regions";
const KEY_UPDATED_AT: &str = "market_data.updated_at";
const KEY_ROWS_PER_DAY: &str = "market_data.rows_per_day";

/// What a day's request could not do because its date cannot be written.
const OUT_OF_RANGE: &str = "The sales history day is out of range.";

/// The client the days are read through. A local wrapper lets an `Arc` implement the feed trait,
/// so the state and the worker can share one client.
#[derive(Clone)]
struct Client(Arc<dyn BytesHttp + Send + Sync>);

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
    /// The run's region list; empty with every region.
    regions: Vec<u32>,
    /// The run's region list as the saved text.
    regions_marker: String,
    /// The days this run still asks for, in order.
    remaining: VecDeque<i64>,
    /// How many days this run asks for.
    total: usize,
    /// How many of them are done.
    done: usize,
    /// The earliest clock time the next request may start.
    next_at: i64,
    /// The held range before this run, moved as days are saved.
    from: Option<i64>,
    to: Option<i64>,
    /// Yesterday of the run's start, for the quiet end of a missing newest day.
    yesterday: i64,
    /// The newest day saved this run, whose rows the disk size uses.
    newest_day: Option<i64>,
    /// The newest day a planning pass pruned before, so it runs once per window.
    pruned_from: Option<i64>,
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
            regions: Vec::new(),
            regions_marker: String::new(),
            remaining: VecDeque::new(),
            total: 0,
            done: 0,
            next_at: 0,
            from: None,
            to: None,
            yesterday: 0,
            newest_day: None,
            pruned_from: None,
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
    let (busy, running) = {
        let inner = lock(&held.inner);
        (inner.busy, inner.running)
    };
    if busy {
        wake_later(ctx, &held, now);
        return;
    }
    if running {
        pump(cx, ctx, &held, now);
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
    if inner.running || inner.busy || plan.days.is_empty() || !due(inner.last_ended, now) {
        drop(inner);
        wake_later(ctx, &held, now);
        return;
    }
    begin(&mut inner, &plan, now);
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

/// What the wanted window and the held range say the next run must fetch.
struct Plan {
    regions: Vec<u32>,
    marker: String,
    wanted_to: i64,
    from: Option<i64>,
    to: Option<i64>,
    days: Vec<i64>,
}

/// Reads the wanted window and the held range, prunes and narrows the range first, and lists the
/// days still missing.
fn plan(cx: &mut Shared, held: &Handle) -> Result<Plan, String> {
    let data = market_data::load(&mut cx.store, &mut cx.notices);
    let now = (cx.clock)();
    let today = now.div_euclid(DAY_SECS);
    let wanted_from = today
        .checked_sub(data.keep_days)
        .ok_or_else(|| OUT_OF_RANGE.to_owned())?;
    let wanted_to = today
        .checked_sub(1)
        .ok_or_else(|| OUT_OF_RANGE.to_owned())?;
    let (regions, marker) = regions_of(cx, data.all_regions)?;
    // A route whose stations are not in the game data yet has no regions to fetch. Leave the held
    // range alone rather than taking the empty list for a changed one.
    if !data.all_regions && regions.is_empty() {
        return Ok(Plan {
            regions,
            marker,
            wanted_to,
            from: None,
            to: None,
            days: Vec::new(),
        });
    }

    let stored_marker = read_text(cx, KEY_HAVE_REGIONS)?;
    let mut from = read_day(cx, KEY_HAVE_FROM)?;
    let mut to = read_day(cx, KEY_HAVE_TO)?;
    if stored_marker.as_deref() != Some(marker.as_str()) {
        // A different region list starts over, at once rather than after the hour.
        if stored_marker.is_some() || from.is_some() || to.is_some() {
            clear_held(cx)?;
            lock(&held.inner).last_ended = None;
        }
        from = None;
        to = None;
    }
    if from.is_none() || to.is_none() {
        from = None;
        to = None;
    }

    let wants_prune = lock(&held.inner).pruned_from != Some(wanted_from);
    if wants_prune {
        cx.store
            .prune_day_history(wanted_from)
            .map_err(|error| save_error(&error))?;
        lock(&held.inner).pruned_from = Some(wanted_from);
    }

    let mut narrowed = false;
    if let Some(held_from) = from
        && held_from < wanted_from
    {
        from = Some(wanted_from);
        narrowed = true;
    }
    if let Some(held_to) = to
        && held_to > wanted_to
    {
        to = Some(wanted_to);
        narrowed = true;
    }
    if let (Some(held_from), Some(held_to)) = (from, to)
        && held_from > held_to
    {
        from = None;
        to = None;
        narrowed = true;
    }
    if narrowed {
        match (from, to) {
            (Some(held_from), Some(held_to)) => save_held(cx, held_from, held_to, &marker)?,
            _ => clear_held(cx)?,
        }
    }

    let days = missing_days(from, to, wanted_from, wanted_to)?;
    Ok(Plan {
        regions,
        marker,
        wanted_to,
        from,
        to,
        days,
    })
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

/// The saved hubs' regions, deduplicated and ascending. An empty list with every region.
fn regions_of(cx: &mut Shared, all_regions: bool) -> Result<(Vec<u32>, String), String> {
    if all_regions {
        return Ok((Vec::new(), "all".to_owned()));
    }
    let places = route_places(&mut cx.store, cx.sde.as_ref(), &cx.session)
        .map_err(|error| format!("Could not read the saved hubs: {error}"))?;
    let mut regions: Vec<u32> = places.iter().map(|place| place.region_id).collect();
    regions.sort_unstable();
    let marker = regions
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    Ok((regions, marker))
}

/// The days outside the held range. A held range is filled forward to yesterday, then back to the
/// wanted window's first day; without one, yesterday downward.
fn missing_days(
    from: Option<i64>,
    to: Option<i64>,
    wanted_from: i64,
    wanted_to: i64,
) -> Result<Vec<i64>, String> {
    let Some((held_from, held_to)) = from.zip(to) else {
        let mut days = Vec::new();
        let mut day = wanted_to;
        loop {
            days.push(day);
            if day == wanted_from {
                break;
            }
            day = day.checked_sub(1).ok_or_else(|| OUT_OF_RANGE.to_owned())?;
        }
        return Ok(days);
    };
    let mut days = Vec::new();
    if held_to < wanted_to {
        let mut day = held_to
            .checked_add(1)
            .ok_or_else(|| OUT_OF_RANGE.to_owned())?;
        loop {
            days.push(day);
            if day == wanted_to {
                break;
            }
            day = day.checked_add(1).ok_or_else(|| OUT_OF_RANGE.to_owned())?;
        }
    }
    if held_from > wanted_from {
        let mut day = held_from
            .checked_sub(1)
            .ok_or_else(|| OUT_OF_RANGE.to_owned())?;
        loop {
            days.push(day);
            if day == wanted_from {
                break;
            }
            day = day.checked_sub(1).ok_or_else(|| OUT_OF_RANGE.to_owned())?;
        }
    }
    Ok(days)
}

/// Whether the hour since the last run has passed.
fn due(last_ended: Option<i64>, now: i64) -> bool {
    match last_ended {
        None => true,
        // An ended time so far back that the sum overflows is long due.
        Some(at) => now >= at.checked_add(RETRY_GAP_SECS).unwrap_or(i64::MAX),
    }
}

/// Sets the run's state up for the plan's days.
fn begin(inner: &mut Inner, plan: &Plan, now: i64) {
    inner.regions = plan.regions.clone();
    inner.regions_marker = plan.marker.clone();
    inner.remaining = plan.days.iter().copied().collect();
    inner.total = plan.days.len();
    inner.done = 0;
    inner.from = plan.from;
    inner.to = plan.to;
    inner.yesterday = plan.wanted_to;
    inner.newest_day = None;
    inner.busy = false;
    inner.running = true;
    inner.next_at = now;
    inner.failure = None;
}

/// Queues the next day's request when the gap has passed.
fn pump(cx: &mut Shared, ctx: &Context, held: &Handle, now: i64) {
    let mut inner = lock(&held.inner);
    if !inner.running || inner.busy || now < inner.next_at {
        return;
    }
    let Some(day) = inner.remaining.pop_front() else {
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
    let regions = inner.regions.clone();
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
fn day_text(day: i64) -> Option<String> {
    let seconds = day.checked_mul(DAY_SECS)?;
    let text = crate::orders::rows::utc_text(seconds);
    text.split_once(' ').map(|(date, _)| date.to_owned())
}

/// Takes one finished day's answer.
fn apply(cx: &mut Shared, ctx: &Context, held: &Handle, answer: Answer) {
    let now = (cx.clock)();
    let yesterday = lock(&held.inner).yesterday;
    match answer.outcome {
        Outcome::Rows(rows) => save_day(cx, ctx, held, answer.day, rows, now),
        Outcome::Missing => {
            if not_published_yet(held, answer.day, yesterday) {
                skip_day(ctx, held, answer.day, now);
            } else {
                record_day(cx, ctx, held, answer.day, 0, now);
            }
        }
        Outcome::RateLimited { seconds } => {
            let mut inner = lock(&held.inner);
            inner.busy = false;
            inner.remaining.push_front(answer.day);
            let wait = i64::try_from(seconds).unwrap_or(i64::MAX);
            inner.next_at = now.checked_add(wait).unwrap_or(i64::MAX);
        }
        Outcome::Failed(text) => end_run(held, now, Some(text)),
    }
}

/// Whether a missing day is just not published yet: yesterday or the day before, and newer than
/// every day held or saved so far. Such a day is left out of the held range, so the next run asks
/// for it again.
fn not_published_yet(held: &Handle, day: i64, yesterday: i64) -> bool {
    let newer_than_held = lock(&held.inner).to.is_none_or(|held_to| day > held_to);
    (day == yesterday || yesterday.checked_sub(1) == Some(day)) && newer_than_held
}

/// Counts a day EVE Ref has not published yet as done: nothing is saved and the held range does
/// not move, so the next run asks for it again. Every newer day still waiting is dropped with it,
/// because one of them saving later would widen the held range over the missing day and it would
/// never be asked again.
fn skip_day(ctx: &Context, held: &Handle, day: i64, now: i64) {
    let finished = {
        let mut inner = lock(&held.inner);
        inner.busy = false;
        let dropped = inner
            .remaining
            .iter()
            .filter(|queued| **queued > day)
            .count();
        inner.remaining.retain(|queued| *queued <= day);
        // Every dropped day was still waiting, so the count cannot exceed the total.
        inner.total = inner.total.checked_sub(dropped).unwrap_or(inner.total);
        inner.done = inner.done.checked_add(1).unwrap_or(inner.total);
        inner.remaining.is_empty()
    };
    if finished {
        end_run(held, now, None);
    }
    ctx.request_repaint();
}

/// Saves one day's rows per region, then moves the held range over it.
fn save_day(
    cx: &mut Shared,
    ctx: &Context,
    held: &Handle,
    day: i64,
    rows: Vec<EverefRow>,
    now: i64,
) {
    let mut grouped: BTreeMap<u32, Vec<(TypeId, HistoryDay)>> = BTreeMap::new();
    for row in rows {
        grouped
            .entry(row.region)
            .or_default()
            .push((row.type_id, row.day));
    }
    let mut written: u64 = 0;
    for (region, day_rows) in &grouped {
        match cx.store.add_day_history(*region, day_rows) {
            Ok(count) => match written.checked_add(count) {
                Some(total) => written = total,
                None => {
                    end_run(
                        held,
                        now,
                        Some("Could not save the sales history: too many rows.".to_owned()),
                    );
                    return;
                }
            },
            Err(error) => {
                end_run(held, now, Some(save_error(&error)));
                return;
            }
        }
    }
    record_day(cx, ctx, held, day, written, now);
}

/// Moves the held range over a day and saves it, its row count and the update time. The day may
/// have no rows, as an older missing day does.
fn record_day(cx: &mut Shared, ctx: &Context, held: &Handle, day: i64, rows: u64, now: i64) {
    let marker = lock(&held.inner).regions_marker.clone();
    let (from, to) = {
        let mut inner = lock(&held.inner);
        let from = inner.from.map_or(day, |held_from| held_from.min(day));
        let to = inner.to.map_or(day, |held_to| held_to.max(day));
        inner.from = Some(from);
        inner.to = Some(to);
        (from, to)
    };
    if let Err(error) = save_held(cx, from, to, &marker) {
        end_run(held, now, Some(error));
        return;
    }
    if let Err(error) = cx.store.set_setting(KEY_UPDATED_AT, &now.to_string()) {
        end_run(held, now, Some(save_error(&error)));
        return;
    }
    let newest = {
        let mut inner = lock(&held.inner);
        let newest = inner.newest_day.is_none_or(|saved| day >= saved);
        if newest {
            inner.newest_day = Some(day);
        }
        newest
    };
    if newest && let Err(error) = cx.store.set_setting(KEY_ROWS_PER_DAY, &rows.to_string()) {
        end_run(held, now, Some(save_error(&error)));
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

/// Ends the run, keeping `failure` as its last words.
fn end_run(held: &Handle, now: i64, failure: Option<String>) {
    let mut inner = lock(&held.inner);
    inner.running = false;
    inner.busy = false;
    inner.remaining.clear();
    inner.last_ended = Some(now);
    inner.failure = failure;
}

fn save_error(error: &mop_store::StoreError) -> String {
    format!("Could not save the sales history: {error}")
}

fn read_text(cx: &Shared, key: &str) -> Result<Option<String>, String> {
    cx.store.setting(key).map_err(|error| save_error(&error))
}

fn read_day(cx: &Shared, key: &str) -> Result<Option<i64>, String> {
    Ok(read_text(cx, key)?.and_then(|text| text.parse::<i64>().ok()))
}

fn save_held(cx: &mut Shared, from: i64, to: i64, marker: &str) -> Result<(), String> {
    for (key, value) in [
        (KEY_HAVE_FROM, from.to_string()),
        (KEY_HAVE_TO, to.to_string()),
        (KEY_HAVE_REGIONS, marker.to_owned()),
    ] {
        cx.store
            .set_setting(key, &value)
            .map_err(|error| save_error(&error))?;
    }
    Ok(())
}

fn clear_held(cx: &mut Shared) -> Result<(), String> {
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

    use std::path::{Path, PathBuf};

    use mop_esi::places::{StructureEntry, StructureNames};
    use mop_sde::import;
    use mop_store::TradeRouteSetup;

    use crate::session::NoEve;

    const NOW: i64 = 1_000_000;
    const STRUCTURE_DOMAIN: i64 = 1_000_000_000_001;
    const STRUCTURE_FORGE: i64 = 1_000_000_000_002;
    const JITA: i64 = 60_003_760;
    const AMARR: i64 = 60_008_494;

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705")
    }

    /// Game data with Domain, its Amarr system and station beside the fixture's The Forge.
    fn sde_with_domain() -> (tempfile::TempDir, Sde) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("sde.sqlite");
        import(&fixture_dir(), &path).expect("import");
        let db = rusqlite::Connection::open(&path).expect("open game data");
        db.execute(
            "INSERT INTO regions (region_id, name) VALUES (10000043, 'Domain')",
            [],
        )
        .expect("region");
        db.execute(
            "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
             VALUES (30002187, 'Amarr', 'amarr', 10000043, 1000000)",
            [],
        )
        .expect("system");
        db.execute(
            "INSERT INTO stations (id, name, system_id)
             VALUES (60008494, 'Amarr VIII', 30002187)",
            [],
        )
        .expect("station");
        drop(db);
        let sde = Sde::open(&path).expect("open game data");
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
}
