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
    let computed = regions_of(cx, data.all_regions)?;
    let stored_marker = read_text(cx, KEY_HAVE_REGIONS)?;
    let mut from = read_day(cx, KEY_HAVE_FROM)?;
    let mut to = read_day(cx, KEY_HAVE_TO)?;
    let regions = plan_regions(
        cx,
        held,
        computed,
        data.all_regions,
        stored_marker.as_deref(),
        &mut from,
        &mut to,
    )?;
    if !regions.fetch {
        return Ok(Plan {
            regions: regions.regions,
            marker: regions.marker,
            wanted_to,
            from: None,
            to: None,
            days: Vec::new(),
        });
    }
    let PlanRegions {
        regions, marker, ..
    } = regions;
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

/// The region list a plan fetches with, and whether it is ready to fetch at all.
struct PlanRegions {
    regions: Vec<u32>,
    marker: String,
    fetch: bool,
}

/// Decides the region list from the saved region list, saving a narrower list or clearing the
/// held range and marker when a region was added or changed.
fn plan_regions(
    cx: &mut Shared,
    held: &Handle,
    computed: ComputedRegions,
    all_regions: bool,
    stored_marker: Option<&str>,
    from: &mut Option<i64>,
    to: &mut Option<i64>,
) -> Result<PlanRegions, String> {
    let mut computed = computed;
    if computed.incomplete {
        // A hub in a structure whose system is not known yet has no region to add, and may never
        // have one. Keep every held region, take the known ones, and add the missing region once
        // its structure is known.
        let mut regions = stored_marker.and_then(held_regions).unwrap_or_default();
        for region in &computed.regions {
            if !regions.contains(region) {
                regions.push(*region);
            }
        }
        regions.sort_unstable();
        computed.marker = marker_of(&regions);
        computed.regions = regions;
    }
    // A route whose stations are not in the game data yet has no regions to fetch. Leave the held
    // range alone rather than taking the empty list for a changed one.
    if !all_regions && computed.regions.is_empty() {
        return Ok(PlanRegions {
            regions: computed.regions,
            marker: computed.marker,
            fetch: false,
        });
    }
    match stored_marker {
        None => {
            if from.is_some() || to.is_some() {
                clear_held(cx)?;
                lock(&held.inner).last_ended = None;
            }
            *from = None;
            *to = None;
        }
        Some(saved) if saved == computed.marker => {}
        Some(saved) => {
            if list_is_part_of(&computed.marker, saved) {
                // A deleted hub only narrows the list. The held range stays and nothing old is
                // fetched again.
                save_kept_marker(cx, &computed.marker, *from, *to)?;
            } else {
                // A region was added or changed, so every held day lacks it. Start over at once,
                // keeping the rows already saved for the other regions.
                clear_held(cx)?;
                lock(&held.inner).last_ended = None;
                *from = None;
                *to = None;
            }
        }
    }
    Ok(PlanRegions {
        regions: computed.regions,
        marker: computed.marker,
        fetch: true,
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

/// The text a region list is saved as.
fn marker_of(regions: &[u32]) -> String {
    regions
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// The saved hubs' regions, sorted and deduplicated, with the marker they save as, and whether
/// some hub's place has no known system yet.
struct ComputedRegions {
    regions: Vec<u32>,
    marker: String,
    incomplete: bool,
}

/// The saved hubs' regions, deduplicated and ascending. An empty list with every region. A place
/// whose system is not known yet, or missing game data, marks the list incomplete.
fn regions_of(cx: &mut Shared, all_regions: bool) -> Result<ComputedRegions, String> {
    if all_regions {
        return Ok(ComputedRegions {
            regions: Vec::new(),
            marker: "all".to_owned(),
            incomplete: false,
        });
    }
    let stations = saved_stations(&mut cx.store)
        .map_err(|error| format!("Could not read the saved hubs: {error}"))?;
    let Some(sde) = cx.sde.as_ref() else {
        return Ok(ComputedRegions {
            regions: Vec::new(),
            marker: String::new(),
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
    let marker = marker_of(&regions);
    Ok(ComputedRegions {
        regions,
        marker,
        incomplete,
    })
}

/// The regions a saved marker names, sorted. `all` is every region, and no other marker has an
/// empty list meaning every region. `None` when the marker cannot name any region to fetch.
fn held_regions(marker: &str) -> Option<Vec<u32>> {
    if marker == "all" {
        return Some(Vec::new());
    }
    if marker.is_empty() {
        return None;
    }
    let mut regions = Vec::new();
    for part in marker.split(',') {
        let region: u32 = part.parse().ok()?;
        if !regions.contains(&region) {
            regions.push(region);
        }
    }
    regions.sort_unstable();
    Some(regions)
}

/// Whether `new` is the same as or a part of `held`, so no old day is missing a new region. The
/// list `all` holds every region.
fn list_is_part_of(new: &str, held: &str) -> bool {
    if held == "all" {
        return true;
    }
    if new == "all" || new.is_empty() {
        return false;
    }
    let (Some(new), Some(held)) = (held_regions(new), held_regions(held)) else {
        return false;
    };
    new.iter().all(|region| held.contains(region))
}

/// Saves a narrower region list while keeping the held range, with no re-download.
fn save_kept_marker(
    cx: &mut Shared,
    marker: &str,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<(), String> {
    match (from, to) {
        (Some(held_from), Some(held_to)) => save_held(cx, held_from, held_to, marker),
        _ => cx
            .store
            .set_setting(KEY_HAVE_REGIONS, marker)
            .map_err(|error| save_error(&error)),
    }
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
pub(super) fn day_text(day: i64) -> Option<String> {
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

/// The first and last day the saved history holds for a region. `None` when it does not cover it.
pub(super) fn held_days(cx: &Shared, region: u32) -> Option<(i64, i64)> {
    let marker = read_text(cx, KEY_HAVE_REGIONS).ok()??;
    let regions = held_regions(&marker)?;
    // An empty list is every region.
    if !regions.is_empty() && !regions.contains(&region) {
        return None;
    }
    let from = read_day(cx, KEY_HAVE_FROM).ok()??;
    let to = read_day(cx, KEY_HAVE_TO).ok()??;
    Some((from, to))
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

        save_held(&mut cx, today - 8, today - 1, "10000043").expect("held");
        let week = |days, units| {
            Some(WeekSales {
                days,
                units: BTreeMap::from([(34, units)]),
            })
        };
        assert_eq!(held(&cx, DOMAIN, NOW), week(7, 70));
        assert_eq!(held(&cx, 10_000_002, NOW), None, "another region");

        save_held(&mut cx, today - 8, today - 3, "all").expect("held");
        assert_eq!(held(&cx, DOMAIN, NOW), week(5, 50));
        save_held(&mut cx, today - 8, today - 4, "all").expect("held");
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
    fn a_structure_hub_waits_for_the_session_and_fetches_the_year_once() {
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
        assert_eq!(saved(&cx, KEY_HAVE_FROM), None);

        load_session(&mut cx, &[(STRUCTURE_DOMAIN, Some(AMARR_SYSTEM))]);
        settle_until(&mut cx, &ctx, &clock, "the first year", |_, ctx| {
            !running(ctx)
        });
        assert_eq!(fake.calls().len(), 365, "one year, not two");
        assert_eq!(
            saved(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043")
        );
        assert_eq!(saved(&cx, KEY_HAVE_FROM).as_deref(), Some("-354"));
        assert_eq!(saved(&cx, KEY_HAVE_TO).as_deref(), Some("10"));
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
        assert_eq!(saved(&again, KEY_HAVE_FROM).as_deref(), Some("-353"));
        assert_eq!(saved(&again, KEY_HAVE_TO).as_deref(), Some("11"));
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
            saved(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043"),
            "the held list stays while the structure has no system"
        );
        assert_eq!(saved(&cx, KEY_HAVE_FROM).as_deref(), Some("-354"));
        assert_eq!(saved(&cx, KEY_HAVE_TO).as_deref(), Some("10"));

        clock.store(clock.load(Ordering::SeqCst) + DAY_SECS, Ordering::SeqCst);
        settle_until(&mut cx, &ctx, &clock, "the new day", |_, ctx| !running(ctx));
        assert_eq!(
            fake.calls(),
            ["1970-01-12".to_owned()],
            "only the new day is fetched for the held regions"
        );
        assert_eq!(
            saved(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043")
        );
        assert_eq!(saved(&cx, KEY_HAVE_FROM).as_deref(), Some("-353"));
        assert_eq!(saved(&cx, KEY_HAVE_TO).as_deref(), Some("11"));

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
        settle_until(&mut cx, &ctx, &clock, "The Forge's year", |_, ctx| {
            fake.calls().len() >= 365 && !running(ctx)
        });
        run_frames(&mut cx, &ctx, &clock, 10);
        assert_eq!(fake.calls().len(), 365, "Jita's region is fetched, once");
        assert_eq!(saved(&cx, KEY_HAVE_REGIONS).as_deref(), Some("10000002"));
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
        assert_eq!(saved(&cx, KEY_HAVE_REGIONS).as_deref(), Some("10000002"));

        set_structures(&mut cx, &[(STRUCTURE_DOMAIN, Some(AMARR_SYSTEM))]);
        settle_until(&mut cx, &ctx, &clock, "the added region", |_, ctx| {
            fake.calls().len() >= 365 && !running(ctx)
        });
        assert_eq!(fake.calls().len(), 365, "the range is fetched once");
        run_frames(&mut cx, &ctx, &clock, 10);
        assert_eq!(fake.calls().len(), 365, "no second run follows");
        assert_eq!(
            saved(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043")
        );
        assert_eq!(saved(&cx, KEY_HAVE_FROM).as_deref(), Some("-354"));
        assert_eq!(saved(&cx, KEY_HAVE_TO).as_deref(), Some("10"));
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
            saved(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000043")
        );
        assert_eq!(saved(&cx, KEY_HAVE_FROM).as_deref(), Some("-354"));
        assert_eq!(saved(&cx, KEY_HAVE_TO).as_deref(), Some("10"));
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
            saved(&cx, KEY_HAVE_REGIONS).as_deref(),
            Some("10000002,10000032,10000043")
        );
        assert_eq!(saved(&cx, KEY_HAVE_FROM).as_deref(), Some("-354"));
        assert_eq!(saved(&cx, KEY_HAVE_TO).as_deref(), Some("10"));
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
}
