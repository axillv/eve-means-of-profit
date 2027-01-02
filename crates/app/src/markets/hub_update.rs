//! The page's side of a hub update: start the job for the route on screen, save its answer, and
//! show the last saved books of a route without the network.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use egui::Context;
use mop_core::industry::TypeId;
use mop_core::volume::Volume;
use mop_esi::http::Http;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_market::book::{self, StationRef};
use mop_market::fuzzwork::BytesHttp;
use mop_sde::RouteKind;
use mop_sde::map::StarMap;
use mop_store::StoreError;
use mop_store::hub_reads::HubRead;
use mop_store::hubs::{Hub, PriceMode};
use mop_store::plans::SellMode;
use serde_json::{Value, json};

use crate::Shared;
use crate::kit::presets::Choice;
use crate::markets::books;
use crate::markets::data::{PageData, PageHub};
use crate::markets::hub_job::{self, Done, Request};
use crate::markets::settings_store;
use crate::status::Notice;

/// Ten-thousandths of a cubic metre in one whole cubic metre.
const TEN_THOUSANDTHS_PER_M3: i64 = 10_000;

/// What a saved item list and a running answer belong to: one saved hub on its route (id, From,
/// To), so a hub moved to another station starts without the old one's prices, or an unsaved
/// pair's two stations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Hub(i64, i64, i64),
    Pair(i64, i64),
}

/// A finished answer kept until the page shows its target.
struct Finished {
    books: Vec<books::Book>,
    details: BTreeMap<TypeId, books::BookDetail>,
    note: Option<String>,
}

/// The job's answer, with the route and the hub it was made for.
struct Answer {
    result: Result<Done, String>,
    target: Target,
    from_id: i64,
    to_id: i64,
    characters: Vec<u64>,
    now: i64,
}

struct Inner {
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
    running: bool,
    ready: BTreeMap<Target, Finished>,
    bytes: Arc<dyn BytesHttp + Send + Sync>,
    http: Option<Arc<dyn Http + Send + Sync>>,
}

/// The page's handle, kept in the egui context like the other markets jobs.
#[derive(Clone)]
struct Handle {
    inner: Arc<Mutex<Inner>>,
    markets: Arc<Mutex<Option<hub_job::Markets>>>,
}

fn handle_key() -> egui::Id {
    egui::Id::new("markets hub update")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn handle(ctx: &Context) -> Handle {
    if let Some(held) = ctx.data(|data| data.get_temp::<Handle>(handle_key())) {
        return held;
    }
    let (tx, rx) = mpsc::channel();
    let made = Handle {
        inner: Arc::new(Mutex::new(Inner {
            tx,
            rx,
            running: false,
            ready: BTreeMap::new(),
            bytes: Arc::new(mop_market::http::UreqHttp::new()),
            http: None,
        })),
        markets: Arc::new(Mutex::new(None)),
    };
    ctx.data_mut(|data| data.insert_temp(handle_key(), made.clone()));
    made
}

/// Replaces the two network clients; tests replay canned answers through them.
pub fn set_clients(
    ctx: &Context,
    bytes: Arc<dyn BytesHttp + Send + Sync>,
    http: Arc<dyn Http + Send + Sync>,
) {
    let held = handle(ctx);
    let mut inner = lock(&held.inner);
    inner.bytes = bytes;
    inner.http = Some(http);
    *lock(&held.markets) = None;
}

/// Whether an update is queued or running.
pub fn running(ctx: &Context) -> bool {
    lock(&handle(ctx).inner).running
}

/// The saved hub the page is on, if it is on a saved hub.
fn active_hub(data: &PageData) -> Option<&Hub> {
    let PageHub::Saved(id) = data.active else {
        return None;
    };
    data.hub
        .as_ref()
        .filter(|hub| hub.id == id)
        .or_else(|| data.hubs.iter().find(|hub| hub.id == id))
}

/// The two end ids of the route on screen.
fn route_ids(data: &PageData) -> Option<(i64, i64)> {
    match data.active {
        PageHub::Saved(_) => active_hub(data).map(|hub| (hub.from_station, hub.to_station)),
        PageHub::Any {
            from_station,
            to_station,
        } => Some((from_station, to_station)),
    }
}

/// What the saved list and any running answer belong to on screen.
fn target_of(data: &PageData) -> Target {
    match data.active {
        PageHub::Saved(id) => {
            let (from, to) = route_ids(data).unwrap_or_default();
            Target::Hub(id, from, to)
        }
        PageHub::Any {
            from_station,
            to_station,
        } => Target::Pair(from_station, to_station),
    }
}

/// A cargo preset choice as a volume: its whole m³ times ten thousand, or zero without a value.
fn cargo_volume(presets: &crate::kit::presets::Presets, choice: Choice) -> Volume {
    let whole = match choice {
        Choice::Preset(index) => presets.list.get(index).map(|preset| preset.value),
        Choice::Other(value) => Some(value),
    };
    whole
        .and_then(|m3| m3.checked_mul(TEN_THOUSANDTHS_PER_M3))
        .map_or_else(Volume::default, Volume::from_ten_thousandths)
}

/// The number of rows the unsaved pair's Explore view asks for.
fn pair_top_n(ctx: &Context) -> u32 {
    crate::markets::explore_view::pair_top_n(ctx)
}

/// The fee profiles of the route on screen for the active hub's seller or the Best skilled
/// logged-in character of an unsaved pair.
fn request_fees(
    cx: &mut Shared,
    data: &PageData,
    from_id: i64,
    to_id: i64,
) -> Option<super::inputs::FeeProfile> {
    let legacy = match cx.store.fee_settings() {
        Ok(fees) => fees,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the fee settings: {error}"
            )));
            return None;
        }
    };
    let (seller, covered) = match active_hub(data) {
        Some(hub) => (
            hub.seller,
            data.characters
                .iter()
                .filter_map(|id| i64::try_from(*id).ok())
                .collect::<BTreeSet<i64>>(),
        ),
        None => (None, BTreeSet::new()),
    };
    let logged_in: Vec<(u64, String)> = cx
        .session
        .characters()
        .iter()
        .map(|character| (character.id, character.name.clone()))
        .collect();
    match super::inputs::resolve_profile(
        &mut cx.store,
        cx.sde.as_ref(),
        from_id,
        to_id,
        seller,
        &covered,
        &logged_in,
        legacy,
    ) {
        Ok(profile) => Some(profile),
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the fee settings: {error}"
            )));
            Some(super::inputs::FeeProfile::from_settings(legacy))
        }
    }
}

/// Builds the job's request from the hub or pair on screen.
fn build_request(
    cx: &mut Shared,
    ctx: &Context,
    data: &PageData,
) -> Option<(Target, i64, i64, Request)> {
    let (from_id, to_id) = route_ids(data)?;
    let target = target_of(data);
    let fees = request_fees(cx, data, from_id, to_id)?;
    let (from, to, buy_style, price_mode, cargo, budget, top_n, hidden, stock, characters, hub) =
        match active_hub(data) {
            Some(hub) => {
                let Ok(top_n) = usize::try_from(hub.top_n) else {
                    cx.notices
                        .push(Notice::error("The hub's item count is out of range."));
                    return None;
                };
                (
                    hub.from_station,
                    hub.to_station,
                    hub.buy_style,
                    hub.price_mode,
                    hub.cargo,
                    hub.budget,
                    top_n,
                    data.hidden.clone(),
                    data.stock.clone(),
                    data.characters.iter().copied().collect::<Vec<_>>(),
                    Some(hub.clone()),
                )
            }
            None => {
                let Ok(top_n) = usize::try_from(pair_top_n(ctx)) else {
                    cx.notices
                        .push(Notice::error("The pair's item count is out of range."));
                    return None;
                };
                (
                    from_id,
                    to_id,
                    data.any_buy_style,
                    match data.any_sell_mode {
                        SellMode::BuyOrders => PriceMode::SellNow,
                        SellMode::SellOrder => PriceMode::List,
                    },
                    cargo_volume(&data.settings.cargo, data.cargo_pick),
                    settings_store::budget(
                        &data.settings.budget,
                        data.budget_pick.unwrap_or(data.settings.budget.chosen),
                    ),
                    top_n,
                    BTreeSet::new(),
                    BTreeSet::new(),
                    data.characters.iter().copied().collect::<Vec<_>>(),
                    None,
                )
            }
        };
    let now = (cx.clock)();
    let min_sold_per_day = hub
        .as_ref()
        .map_or(super::explore_view::UNSAVED_MIN_SOLD, |hub| {
            hub.min_sold_per_day
        });
    let week_sales =
        place_region(cx, to).and_then(|region| super::week_sales::held(cx, region, now));
    let request = Request {
        from,
        to,
        buy_style,
        price_mode,
        cargo,
        budget,
        fees,
        top_n,
        hidden,
        stock,
        characters,
        hub,
        min_sold_per_day,
        week_sales,
        now,
        data_dir: cx.data_dir.clone(),
    };
    Some((target, from_id, to_id, request))
}

/// The region a station or a known structure sits in.
fn place_region(cx: &Shared, place: i64) -> Option<u32> {
    let sde = cx.sde.as_ref()?;
    let system = super::freight::place_system(place, Some(sde), &cx.session)?;
    Some(sde.system(system).ok()??.region_id)
}

/// Starts one job for the route on screen. A press while one runs does nothing.
pub fn start(cx: &mut Shared, ctx: &Context, data: &PageData) {
    let held = handle(ctx);
    if lock(&held.inner).running {
        return;
    }
    if matches!(data.active, PageHub::Saved(_)) && data.hub.is_none() {
        cx.notices
            .push(Notice::error("Could not update: the hub is not loaded."));
        return;
    }
    let Some((target, from_id, to_id, request)) = build_request(cx, ctx, data) else {
        return;
    };
    let used_characters = request.characters.clone();
    let now = request.now;
    let (tx, bytes, http) = {
        let mut inner = lock(&held.inner);
        inner.running = true;
        (
            inner.tx.clone(),
            Arc::clone(&inner.bytes),
            inner
                .http
                .clone()
                .unwrap_or_else(|| Arc::clone(&cx.plex_http)),
        )
    };
    let clients = hub_job::Clients {
        markets: Arc::clone(&held.markets),
        bytes,
        http,
        eve: cx.session.eve(),
    };
    let job_ctx = ctx.clone();
    let job = Box::new(move || {
        let result = hub_job::run(&request, &clients);
        let answer = Answer {
            result,
            target,
            from_id,
            to_id,
            characters: used_characters,
            now,
        };
        drop(tx.send(answer));
        job_ctx.request_repaint();
    });
    if !cx.worker.run(job) {
        lock(&held.inner).running = false;
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
        ctx.request_repaint();
    }
}

/// Takes in a finished job from the app's frame loop: saves it and keeps the books until the page
/// shows its target. A failed job gives its one notice here.
pub fn tick(cx: &mut Shared, ctx: &Context) {
    let held = handle(ctx);
    let answers: Vec<Answer> = lock(&held.inner).rx.try_iter().collect();
    for answer in answers {
        let Answer {
            result,
            target,
            from_id,
            to_id,
            characters,
            now,
        } = answer;
        lock(&held.inner).running = false;
        let done = match result {
            Ok(done) => done,
            Err(error) => {
                cx.notices.push(Notice::error(error));
                continue;
            }
        };
        let skipped = skipped_notice(cx, &done.skipped);
        let (books, details) = match save(cx, &done, target, from_id, to_id, &characters, now) {
            Ok(saved) => match load_saved_books(cx, &saved, from_id, to_id) {
                Ok(Some((books, details))) => (books, details),
                Ok(None) => (done.books, done.details),
                Err(error) => {
                    cx.notices.push(Notice::error(error));
                    (done.books, done.details)
                }
            },
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Could not save the market data: {error}"
                )));
                (done.books, done.details)
            }
        };
        if let Some(text) = skipped {
            cx.notices.push(Notice::info(text));
        }
        lock(&held.inner).ready.insert(
            target,
            Finished {
                books,
                details,
                note: done.note,
            },
        );
    }
}

/// The one notice for an update that could not fetch every item, naming at most three.
fn skipped_notice(cx: &Shared, skipped: &[TypeId]) -> Option<String> {
    const SHOWN: usize = 3;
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
    if count > SHOWN {
        let rest = count.checked_sub(SHOWN)?;
        let shown = names.get(..SHOWN)?.join(", ");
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

/// Takes in any finished job and hands the page the answer for its hub or pair, if one is waiting.
pub fn show(cx: &mut Shared, ctx: &Context, data: &mut PageData) {
    tick(cx, ctx);
    let target = target_of(data);
    let finished = lock(&handle(ctx).inner).ready.remove(&target);
    if let Some(finished) = finished {
        data.accept_books(finished.books, finished.details);
        if let Some(note) = finished.note {
            cx.notices.push(Notice::info(note));
        }
    }
}

/// Saves the answer's books, histories, hub reads and route setting in one commit. A failing write
/// leaves nothing of this update, and the caller shows one notice. Items that failed this run keep
/// their earlier saved entry, and their books are never written over.
fn save(
    cx: &mut Shared,
    done: &Done,
    target: Target,
    from_id: i64,
    to_id: i64,
    characters: &[u64],
    now: i64,
) -> Result<Saved, StoreError> {
    let prior = match read_saved(cx, target, (from_id, to_id))? {
        Some(text) => parse_saved(&text),
        None => None,
    };
    let fresh: BTreeSet<TypeId> = done.items.iter().map(|item| item.type_id).collect();
    let prior_items = prior
        .as_ref()
        .map_or_else(Vec::new, |saved| saved.items.clone());
    let mut kept = BTreeSet::new();
    for &type_id in &done.skipped {
        if prior_items.contains(&type_id) && !fresh.contains(&type_id) {
            kept.insert(type_id);
        }
    }
    let from_region = done.from.region;
    let to_region = done.to.region;
    let mut items: Vec<TypeId> = done.items.iter().map(|item| item.type_id).collect();
    for (index, &type_id) in prior_items.iter().enumerate() {
        if kept.contains(&type_id) {
            let at = index.min(items.len());
            items.insert(at, type_id);
        }
    }
    let saved = Saved {
        prices_at: done.prices_at,
        fetched_at: now,
        from: (done.from.system, done.from.region),
        to: (done.to.system, done.to.region),
        items,
        kept,
    };
    let value = saved_text(&saved);
    cx.store.in_one_save(|store| -> Result<(), StoreError> {
        for item in &done.items {
            store.save_order_book(from_region, item.type_id, item.fetched_at, &item.source)?;
            store.save_order_book(to_region, item.type_id, item.fetched_at, &item.destination)?;
            store.save_day_history(item.type_id, to_region, &item.days)?;
            store.save_day_history(item.type_id, from_region, &item.source_days)?;
        }
        if let Target::Hub(hub_id, _, _) = target {
            save_reads(store, done, hub_id, from_id, to_id, characters, now)?;
        }
        // With the rows: the clean-up of old history keeps the days of the items on this list.
        store.set_setting(&saved_key(target), &value)
    })??;
    remember(cx, target, Some(saved.clone()));
    Ok(saved)
}

/// Writes one hub read per item, skipping the reads when the hub was deleted while the job ran.
fn save_reads(
    store: &mut mop_store::Store,
    done: &Done,
    hub_id: i64,
    from_id: i64,
    to_id: i64,
    characters: &[u64],
    now: i64,
) -> Result<(), StoreError> {
    let exists = match store.hub(hub_id) {
        Ok(_) => true,
        Err(StoreError::NotFound) => false,
        Err(error) => return Err(error),
    };
    if !exists {
        return Ok(());
    }
    let hub = u64::try_from(hub_id).map_err(|_error| StoreError::TooLarge)?;
    let sales = store.hub_sales(to_id, from_id, characters, done.to.region, now)?;
    for item in &done.items {
        let detail = done.details.get(&item.type_id);
        let listed_units = match detail {
            Some(detail) => detail.sell.iter().try_fold(0_u64, |sum, entry| {
                sum.checked_add(entry.2).ok_or(StoreError::TooLarge)
            })?,
            None => 0,
        };
        let seller_count = match detail {
            Some(detail) => {
                u64::try_from(detail.sell.len()).map_err(|_error| StoreError::TooLarge)?
            }
            None => 0,
        };
        let your_7d_units = sales.items.get(&item.type_id).map_or(0, |item| item.units);
        let region_7d_units = detail.and_then(|detail| detail.sold_a_week).unwrap_or(0);
        store.save_hub_read(&HubRead {
            hub,
            type_id: item.type_id,
            at: item.fetched_at,
            listed_units,
            seller_count,
            your_7d_units,
            region_7d_units,
        })?;
    }
    Ok(())
}

/// Fills `data` with the last saved books of its route; does nothing when none are saved.
pub fn load_saved(cx: &mut Shared, data: &mut PageData) {
    let Some((from_id, to_id)) = route_ids(data) else {
        return;
    };
    let target = target_of(data);
    let saved = match read_saved(cx, target, (from_id, to_id)) {
        Ok(None) => {
            remember(cx, target, None);
            return;
        }
        Ok(Some(text)) => match parse_saved(&text) {
            Some(saved) => {
                remember(cx, target, Some(saved.clone()));
                saved
            }
            None => {
                remember(cx, target, None);
                cx.notices
                    .push(Notice::error("Could not read the saved market data."));
                return;
            }
        },
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the saved market data: {error}"
            )));
            return;
        }
    };
    match load_saved_books(cx, &saved, from_id, to_id) {
        Ok(Some((books, details))) => data.accept_books(books, details),
        Ok(None) => {}
        Err(error) => cx.notices.push(Notice::error(error)),
    }
}

/// The page's books and details for one saved route.
type SavedBooks = (Vec<books::Book>, BTreeMap<TypeId, books::BookDetail>);

/// Reads the stored books a saved setting names. An item whose earlier book was kept loads that
/// book at its own older time, without checking it against the update's time.
fn load_saved_books(
    cx: &Shared,
    saved: &Saved,
    from_id: i64,
    to_id: i64,
) -> Result<Option<SavedBooks>, String> {
    let (Ok(from_uid), Ok(to_uid)) = (u64::try_from(from_id), u64::try_from(to_id)) else {
        return Ok(None);
    };
    let from = StationRef {
        id: from_uid,
        system: saved.from.0,
        region: saved.from.1,
    };
    let to = StationRef {
        id: to_uid,
        system: saved.to.0,
        region: saved.to.1,
    };
    let Some(sde) = cx.sde.as_ref() else {
        return Ok(None);
    };
    let star = sde
        .star_map()
        .map_err(|error| format!("Could not load the saved market data: {error}"))?;
    let mut volumes = BTreeMap::new();
    for &type_id in &saved.items {
        if volumes.contains_key(&type_id) {
            continue;
        }
        if let Ok(Some(item)) = sde.item(type_id)
            && let Some(volume) = item.haul_volume()
        {
            volumes.insert(type_id, volume);
        }
    }
    let from_books = books_by_type(&cx.store, from.region)
        .map_err(|error| format!("Could not load the saved market data: {error}"))?;
    let to_books = if from.region == to.region {
        from_books.clone()
    } else {
        books_by_type(&cx.store, to.region)
            .map_err(|error| format!("Could not load the saved market data: {error}"))?
    };
    let held = super::history_import::held_days(cx, to.region);
    let mut books = Vec::new();
    let mut details = BTreeMap::new();
    for &type_id in &saved.items {
        let Some(&volume) = volumes.get(&type_id) else {
            continue;
        };
        let (Some(from_book), Some(to_book)) = (from_books.get(&type_id), to_books.get(&type_id))
        else {
            continue;
        };
        if !saved.kept.contains(&type_id)
            && (!book_is_current(from_book, saved.fetched_at, from_id)
                || !book_is_current(to_book, saved.fetched_at, to_id))
        {
            continue;
        }
        let days = cx
            .store
            .day_history(type_id, to.region)
            .map_err(|error| format!("Could not load the saved market data: {error}"))?;
        let source_days = if from.region == to.region {
            days.clone()
        } else {
            cx.store
                .day_history(type_id, from.region)
                .map_err(|error| format!("Could not load the saved market data: {error}"))?
        };
        let fetched_at = from_book.fetched_at.min(to_book.fetched_at);
        let Some(today) = fetched_at.checked_div(86_400) else {
            continue;
        };
        let book = books::book_of(
            type_id,
            fetched_at,
            volume,
            &from_book.orders,
            &to_book.orders,
            from,
            to,
            &star,
            &days,
            &source_days,
        );
        let serving = book::serving_orders(&to_book.orders, to, to.region, |a, b| {
            jumps_between(&star, a, b)
        });
        let selling: Vec<&book::Order> =
            serving.into_iter().filter(|order| !order.is_buy).collect();
        let detail = books::book_detail(&selling, &days, &source_days, today, held);
        details.insert(type_id, detail);
        books.push(book);
    }
    if books.is_empty() {
        Ok(None)
    } else {
        Ok(Some((books, details)))
    }
}

/// Whether a saved region book still serves this end of the hub: its own fetch, a newer book
/// holding orders at a structure, or for an NPC station any newer region book. An older book is
/// skipped.
fn book_is_current(book: &mop_store::OrderBook, saved_at: i64, end_id: i64) -> bool {
    if book.fetched_at < saved_at {
        return false;
    }
    if book.fetched_at == saved_at || end_id < FIRST_STRUCTURE_ID {
        return true;
    }
    let Ok(end) = u64::try_from(end_id) else {
        return false;
    };
    book.orders.iter().any(|order| order.location_id == end)
}

/// Each region's saved books, once per region, by item.
fn books_by_type(
    store: &mop_store::Store,
    region: u32,
) -> Result<BTreeMap<TypeId, mop_store::OrderBook>, StoreError> {
    let mut by_type = BTreeMap::new();
    for book in store.order_books(region)? {
        by_type.insert(book.type_id, book);
    }
    Ok(by_type)
}

/// The items the last update could not fetch, which keep an older book. The header's age leaves
/// them out, so one failed item does not make the whole page look old.
pub fn kept_items(cx: &Shared, data: &PageData) -> BTreeSet<TypeId> {
    route_ids(data)
        .and_then(|route| cached_saved(cx, target_of(data), route))
        .map(|saved| saved.kept)
        .unwrap_or_default()
}

/// When the prices on screen were made, for the header's age.
pub fn prices_at(cx: &Shared, data: &PageData) -> Option<i64> {
    let route = route_ids(data)?;
    let target = target_of(data);
    cached_saved(cx, target, route).and_then(|saved| saved.prices_at)
}

/// The destination's region: from the game data for a station, from the saved setting for a
/// structure; `None` when not known yet.
pub fn to_region(cx: &Shared, data: &PageData) -> Option<u32> {
    let (from_id, to_id) = route_ids(data)?;
    if to_id < FIRST_STRUCTURE_ID {
        let sde = cx.sde.as_ref()?;
        let station = sde.station(to_id).ok()??;
        let system = sde.system(station.system_id).ok()??;
        return Some(system.region_id);
    }
    let target = target_of(data);
    cached_saved(cx, target, (from_id, to_id)).map(|saved| saved.to.1)
}

fn jumps_between(star: &StarMap, from: u32, to: u32) -> Option<u32> {
    star.jumps(from, to, RouteKind::Shortest).ok().flatten()
}

/// One route's saved setting: when its prices and books were fetched, both ends' system and
/// region, and its item ids in order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Saved {
    prices_at: Option<i64>,
    fetched_at: i64,
    from: (u32, u32),
    to: (u32, u32),
    items: Vec<TypeId>,
    /// Items whose book was kept from an earlier update because their fetch failed.
    kept: BTreeSet<TypeId>,
}

/// The setting text for one saved route: its times, places, items and kept items.
fn saved_text(saved: &Saved) -> String {
    json!({
        "prices_at": saved.prices_at,
        "fetched_at": saved.fetched_at,
        "from": [saved.from.0, saved.from.1],
        "to": [saved.to.0, saved.to.1],
        "items": saved.items,
        "kept": saved.kept,
    })
    .to_string()
}

fn saved_key(target: Target) -> String {
    match target {
        Target::Hub(id, from, to) => format!("markets.saved.hub.{id}.{from}.{to}"),
        Target::Pair(from, to) => old_saved_key(from, to),
    }
}

/// The items one saved hub or unsaved pair shows, with both ends' regions and its last update.
pub(super) struct ShownItems {
    pub(super) hub: bool,
    pub(super) from_region: u32,
    pub(super) to_region: u32,
    pub(super) fetched_at: i64,
    /// Each item with the time its own book was fetched: an item whose update failed keeps an
    /// older book.
    pub(super) items: Vec<(TypeId, i64)>,
}

/// What every saved hub and every pair looked at shows. A deleted hub's list is left out.
pub(super) fn shown_items(store: &mut mop_store::Store) -> Result<Vec<ShownItems>, StoreError> {
    let hubs: BTreeSet<String> = store.hubs()?.iter().map(|hub| hub.id.to_string()).collect();
    let mut shown = Vec::new();
    for (key, text) in store.settings_starting("markets.saved.")? {
        let hub = match key.strip_prefix("markets.saved.hub.") {
            Some(rest) => {
                if !rest.split('.').next().is_some_and(|id| hubs.contains(id)) {
                    continue;
                }
                true
            }
            None => false,
        };
        let Some(saved) = parse_saved(&text) else {
            continue;
        };
        let mut items = Vec::new();
        for &type_id in &saved.items {
            let mut fetched_at = saved.fetched_at;
            if saved.kept.contains(&type_id) {
                for region in [saved.from.1, saved.to.1] {
                    if let Some(book) = store.order_book(region, type_id)? {
                        fetched_at = fetched_at.min(book.fetched_at);
                    }
                }
            }
            items.push((type_id, fetched_at));
        }
        shown.push(ShownItems {
            hub,
            from_region: saved.from.1,
            to_region: saved.to.1,
            fetched_at: saved.fetched_at,
            items,
        });
    }
    Ok(shown)
}

fn old_saved_key(from: i64, to: i64) -> String {
    format!("markets.saved.{from}.{to}")
}

/// Reads the target's own saved list; a hub with none yet reads the route's older list.
fn read_saved(
    cx: &Shared,
    target: Target,
    route: (i64, i64),
) -> Result<Option<String>, StoreError> {
    let text = cx.store.setting(&saved_key(target))?;
    if text.is_some() || !matches!(target, Target::Hub(..)) {
        return Ok(text);
    }
    cx.store.setting(&old_saved_key(route.0, route.1))
}

fn parse_saved(text: &str) -> Option<Saved> {
    let value: Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    let prices_at = object.get("prices_at").and_then(|value| match value {
        Value::Null => Some(None),
        Value::Number(number) => number.as_i64().map(Some),
        Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => None,
    })?;
    let fetched_at = object.get("fetched_at")?.as_i64()?;
    let from = parse_place(object.get("from")?)?;
    let to = parse_place(object.get("to")?)?;
    let items = object
        .get("items")?
        .as_array()?
        .iter()
        .map(|item| u32::try_from(item.as_u64()?).ok())
        .collect::<Option<Vec<TypeId>>>()?;
    let kept = match object.get("kept") {
        None | Some(Value::Null) => BTreeSet::new(),
        Some(value) => value
            .as_array()?
            .iter()
            .map(|item| u32::try_from(item.as_u64()?).ok())
            .collect::<Option<BTreeSet<TypeId>>>()?,
    };
    Some(Saved {
        prices_at,
        fetched_at,
        from,
        to,
        items,
        kept,
    })
}

fn parse_place(value: &Value) -> Option<(u32, u32)> {
    let array = value.as_array()?;
    if array.len() != 2 {
        return None;
    }
    let system = u32::try_from(array.first()?.as_u64()?).ok()?;
    let region = u32::try_from(array.get(1)?.as_u64()?).ok()?;
    Some((system, region))
}

/// The saved settings already parsed for a store revision, so the page does not read them every
/// frame. A write changes the revision and clears the old values.
#[derive(Default)]
struct StoreCache {
    revision: u64,
    targets: BTreeMap<Target, Option<Saved>>,
}

fn saved_cache() -> &'static Mutex<BTreeMap<(PathBuf, usize), StoreCache>> {
    static CACHE: OnceLock<Mutex<BTreeMap<(PathBuf, usize), StoreCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn store_key(cx: &Shared) -> (PathBuf, usize) {
    (cx.data_dir.clone(), std::ptr::from_ref(&cx.store).addr())
}

fn recall(cx: &Shared, target: Target) -> Option<Option<Saved>> {
    let key = store_key(cx);
    let revision = cx.store.revision();
    let mut cache = lock(saved_cache());
    let entry = cache.entry(key).or_default();
    if entry.revision != revision {
        entry.revision = revision;
        entry.targets.clear();
    }
    entry.targets.get(&target).cloned()
}

fn remember(cx: &Shared, target: Target, saved: Option<Saved>) {
    let key = store_key(cx);
    let revision = cx.store.revision();
    let mut cache = lock(saved_cache());
    let entry = cache.entry(key).or_default();
    if entry.revision != revision {
        entry.revision = revision;
        entry.targets.clear();
    }
    entry.targets.insert(target, saved);
}

fn cached_saved(cx: &Shared, target: Target, route: (i64, i64)) -> Option<Saved> {
    if let Some(hit) = recall(cx, target) {
        return hit;
    }
    let saved = match read_saved(cx, target, route) {
        Ok(Some(text)) => parse_saved(&text),
        Ok(None) | Err(_) => None,
    };
    remember(cx, target, saved.clone());
    saved
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use egui::Context;
    use mop_core::industry::TypeId;
    use mop_core::money::Money;
    use mop_core::volume::Volume;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::industry::IndustryData;
    use mop_market::book::{Order as MarketOrder, Range};
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_market::history::HistoryDay;
    use mop_sde::map::StarMap;
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::hub_reads::HubRead;
    use mop_store::wallet::TransactionRow;
    use mop_store::{Density, Store};
    use rusqlite::{Connection, params};
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::markets::books::{Book, BookDetail};
    use crate::markets::data::PageData;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::status::Level;
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_800_000_000;
    const LATER: i64 = NOW + 500;
    const JITA: i64 = 60_003_760;
    const AMARR: i64 = 60_008_494;
    const STRUCTURE: i64 = 1_035_466_617_946;
    const FORGE: u32 = 10_000_002;
    const DOMAIN: u32 = 10_000_043;
    const JITA_SYSTEM: u32 = 30_000_142;
    const AMARR_SYSTEM: u32 = 30_002_187;
    const TRITANIUM: TypeId = 34;
    const MEXALLON: TypeId = 36;
    const ISOGEN: TypeId = 37;
    const TODAY: i64 = NOW / 86_400;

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

    struct NoHttp;

    impl Http for NoHttp {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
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

    struct Env {
        _dir: TempDir,
        cx: Shared,
        star: StarMap,
    }

    fn shared(dir: &TempDir, sde: Option<Sde>) -> Shared {
        Shared {
            sde,
            store: Store::open(&dir.path().join("user.sqlite"), NOW)
                .expect("the store opens")
                .store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoBytes))),
            plex_http: Arc::new(NoHttp),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().join("data"),
            config_dir: dir.path().join("data"),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn env() -> Env {
        let dir = TempDir::new().expect("a temporary directory");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("esi")).expect("the esi folder");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        import(&fixture, &data.join("sde.sqlite")).expect("the fixture imports");
        {
            let db = Connection::open(data.join("sde.sqlite")).expect("the game data opens");
            db.execute(
                "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
                params![DOMAIN, "Domain"],
            )
            .expect("the region is named");
            db.execute(
                "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![AMARR_SYSTEM, "Amarr", "amarr", DOMAIN, 1_000_000_i32],
            )
            .expect("the system is named");
            db.execute(
                "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
                params![
                    AMARR,
                    "Amarr VIII (FromOris) - Emperor Family Academy",
                    AMARR_SYSTEM
                ],
            )
            .expect("the station is named");
        }
        let sde = Sde::open(&data.join("sde.sqlite")).expect("the game data opens");
        let star = sde.star_map().expect("the map opens");
        let cx = shared(&dir, Some(sde));
        Env {
            _dir: dir,
            cx,
            star,
        }
    }

    fn volume(cx: &Shared, type_id: TypeId) -> Volume {
        cx.sde
            .as_ref()
            .expect("game data")
            .item(type_id)
            .expect("item read")
            .expect("item exists")
            .haul_volume()
            .expect("item volume")
    }

    fn order(
        order_id: u64,
        type_id: TypeId,
        location: i64,
        system: u32,
        is_buy: bool,
        price: &str,
        units: u64,
    ) -> MarketOrder {
        MarketOrder {
            order_id,
            type_id,
            location_id: u64::try_from(location).expect("a positive id"),
            system_id: system,
            is_buy,
            price: Money::parse_isk(price).expect("a price"),
            volume_remain: units,
            range: Range::Station,
        }
    }

    fn history_day(day: i64, volume: u64) -> HistoryDay {
        let price = Money::parse_isk("5.00").expect("a price");
        HistoryDay {
            day,
            average: price,
            highest: price,
            lowest: price,
            volume,
            orders: 1,
        }
    }

    struct Plan {
        type_id: TypeId,
        volume: Volume,
        source: Vec<MarketOrder>,
        destination: Vec<MarketOrder>,
        days: Vec<HistoryDay>,
        source_days: Vec<HistoryDay>,
    }

    fn plan(
        cx: &Shared,
        type_id: TypeId,
        source: Vec<MarketOrder>,
        destination: Vec<MarketOrder>,
        days: Vec<HistoryDay>,
        source_days: Vec<HistoryDay>,
    ) -> Plan {
        Plan {
            type_id,
            volume: volume(cx, type_id),
            source,
            destination,
            days,
            source_days,
        }
    }

    fn done(
        from: StationRef,
        to: StationRef,
        now: i64,
        prices_at: Option<i64>,
        note: Option<String>,
        plans: Vec<Plan>,
        star: &StarMap,
    ) -> Done {
        let today = now / 86_400;
        let mut books = Vec::new();
        let mut details = BTreeMap::new();
        let mut items = Vec::new();
        for plan in plans {
            let book = books::book_of(
                plan.type_id,
                now,
                plan.volume,
                &plan.source,
                &plan.destination,
                from,
                to,
                star,
                &plan.days,
                &plan.source_days,
            );
            let serving = book::serving_orders(&plan.destination, to, to.region, |a, b| {
                jumps_between(star, a, b)
            });
            let selling: Vec<&MarketOrder> =
                serving.into_iter().filter(|order| !order.is_buy).collect();
            let detail = books::book_detail(&selling, &plan.days, &plan.source_days, today, None);
            details.insert(plan.type_id, detail);
            books.push(book);
            items.push(hub_job::Fetched {
                type_id: plan.type_id,
                fetched_at: now,
                source: plan.source,
                destination: plan.destination,
                days: plan.days,
                source_days: plan.source_days,
            });
        }
        Done {
            books,
            details,
            items,
            skipped: Vec::new(),
            from,
            to,
            prices_at,
            note,
        }
    }

    fn send_answer(ctx: &Context, answer: Answer) {
        let held = handle(ctx);
        lock(&held.inner).tx.send(answer).expect("the answer sends");
    }

    fn station(id: i64, system: u32, region: u32) -> StationRef {
        StationRef {
            id: u64::try_from(id).expect("a positive id"),
            system,
            region,
        }
    }

    fn stored_hub(cx: &mut Shared, from: i64, to: i64) -> i64 {
        let name = format!("Hub {}", cx.store.hubs().expect("hubs read").len() + 1);
        let id = cx.store.add_hub(&name).expect("hub added");
        let mut hub = cx.store.hub(id).expect("hub read");
        hub.from_station = from;
        hub.to_station = to;
        cx.store.save_hub(&hub).expect("hub saved");
        cx.store
            .set_hub_characters(id, &BTreeSet::from([9001_i64]))
            .expect("characters saved");
        id
    }

    fn loaded_page(cx: &mut Shared, hub_id: i64) -> PageData {
        let mut data = PageData::default();
        data.select_saved(hub_id);
        data.ensure(&mut cx.store, &[9001], DOMAIN, NOW, &mut cx.notices);
        data
    }

    fn sentinel_book() -> (Book, BTreeMap<TypeId, BookDetail>) {
        let book = Book {
            type_id: ISOGEN,
            fetched_at: 1,
            unit_volume: Volume::from_ten_thousandths(10_000),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: None,
        };
        let details = BTreeMap::from([(
            ISOGEN,
            BookDetail {
                source_middle: None,
                source_sold_a_week: None,
                sold_a_week: None,
                sell: Vec::new(),
                ..BookDetail::default()
            },
        )]);
        (book, details)
    }

    #[test]
    fn an_answer_for_the_route_on_screen_fills_books_and_writes_hub_reads() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        env.cx
            .store
            .save_transactions(
                9001,
                NOW,
                &[TransactionRow {
                    transaction_id: 1,
                    at: NOW - 10,
                    client_id: 9001,
                    is_buy: false,
                    is_personal: true,
                    journal_ref_id: 1,
                    location_id: AMARR,
                    quantity: 15,
                    type_id: TRITANIUM,
                    unit_price: Money::from_ten_thousandths(50_000),
                }],
            )
            .expect("the sale is saved");
        let mut data = loaded_page(&mut env.cx, hub_id);
        env.cx.notices.clear();
        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(AMARR, AMARR_SYSTEM, DOMAIN);
        let plans = vec![
            plan(
                &env.cx,
                MEXALLON,
                vec![order(1, MEXALLON, JITA, JITA_SYSTEM, false, "4.00", 9_000)],
                vec![order(2, MEXALLON, AMARR, AMARR_SYSTEM, false, "5.00", 400)],
                Vec::new(),
                Vec::new(),
            ),
            plan(
                &env.cx,
                TRITANIUM,
                vec![order(3, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 9_000)],
                vec![
                    order(4, TRITANIUM, AMARR, AMARR_SYSTEM, false, "5.00", 300),
                    order(5, TRITANIUM, AMARR, AMARR_SYSTEM, false, "5.10", 200),
                ],
                vec![history_day(TODAY - 1, 1_000)],
                vec![history_day(TODAY - 1, 500)],
            ),
        ];
        let done = done(from, to, NOW, Some(NOW - 100), None, plans, &env.star);
        let expected_books = done.books.clone();
        let expected_details = done.details.clone();
        let ctx = Context::default();
        send_answer(
            &ctx,
            Answer {
                result: Ok(done),
                target: Target::Hub(hub_id, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut data);
        assert_eq!(data.books, expected_books);
        assert_eq!(data.details, expected_details);
        assert!(env.cx.notices.is_empty());
        let hub = u64::try_from(hub_id).expect("a positive id");
        assert_eq!(
            env.cx.store.hub_reads(hub, TRITANIUM, 10).expect("reads"),
            vec![HubRead {
                hub,
                type_id: TRITANIUM,
                at: NOW,
                listed_units: 500,
                seller_count: 2,
                your_7d_units: 15,
                region_7d_units: 1_000,
            }]
        );
        assert_eq!(
            env.cx.store.hub_reads(hub, MEXALLON, 10).expect("reads"),
            vec![HubRead {
                hub,
                type_id: MEXALLON,
                at: NOW,
                listed_units: 400,
                seller_count: 1,
                your_7d_units: 0,
                region_7d_units: 0,
            }]
        );
    }

    fn structure_answer(
        cx: &Shared,
        star: &StarMap,
        type_id: TypeId,
        order_id: u64,
        units: u64,
        now: i64,
    ) -> Done {
        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(STRUCTURE, AMARR_SYSTEM, DOMAIN);
        let plans = vec![plan(
            cx,
            type_id,
            vec![order(
                order_id,
                type_id,
                JITA,
                JITA_SYSTEM,
                false,
                "4.00",
                units,
            )],
            vec![
                order(
                    order_id + 10,
                    type_id,
                    STRUCTURE,
                    AMARR_SYSTEM,
                    false,
                    "6.00",
                    units,
                ),
                order(
                    order_id + 20,
                    type_id,
                    STRUCTURE,
                    AMARR_SYSTEM,
                    true,
                    "5.50",
                    units / 2,
                ),
            ],
            vec![history_day(TODAY, 700)],
            vec![history_day(TODAY, 300)],
        )];
        done(from, to, now, Some(now - 50), None, plans, star)
    }

    #[test]
    fn an_answer_for_another_route_is_saved_and_not_shown() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        let mut data = loaded_page(&mut env.cx, hub_id);
        let (sentinel, sentinel_details) = sentinel_book();
        data.books = vec![sentinel.clone()];
        data.details = sentinel_details.clone();
        env.cx.notices.clear();
        let done = structure_answer(&env.cx, &env.star, TRITANIUM, 100, 500, NOW);
        let answer_books = done.books.clone();
        let answer_details = done.details.clone();
        let ctx = Context::default();
        send_answer(
            &ctx,
            Answer {
                result: Ok(done),
                target: Target::Pair(JITA, STRUCTURE),
                from_id: JITA,
                to_id: STRUCTURE,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut data);
        assert_eq!(data.books, vec![sentinel]);
        assert_eq!(data.details, sentinel_details);
        assert!(
            env.cx
                .store
                .setting(&saved_key(Target::Pair(JITA, STRUCTURE)))
                .expect("setting read")
                .is_some()
        );
        data.select_any(STRUCTURE);
        load_saved(&mut env.cx, &mut data);
        assert_eq!(data.books, answer_books);
        assert_eq!(data.details, answer_details);
    }

    #[test]
    fn save_then_load_in_a_fresh_page_gives_the_same_books_at_a_structure() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, STRUCTURE);
        let mut data = loaded_page(&mut env.cx, hub_id);
        env.cx.notices.clear();
        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(STRUCTURE, AMARR_SYSTEM, DOMAIN);
        let plans = vec![
            plan(
                &env.cx,
                TRITANIUM,
                vec![order(11, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 900)],
                vec![order(
                    12,
                    TRITANIUM,
                    STRUCTURE,
                    AMARR_SYSTEM,
                    false,
                    "6.00",
                    500,
                )],
                vec![history_day(TODAY, 700)],
                vec![history_day(TODAY, 300)],
            ),
            plan(
                &env.cx,
                MEXALLON,
                vec![order(21, MEXALLON, JITA, JITA_SYSTEM, false, "1.00", 400)],
                vec![order(
                    22,
                    MEXALLON,
                    STRUCTURE,
                    AMARR_SYSTEM,
                    false,
                    "2.00",
                    250,
                )],
                Vec::new(),
                Vec::new(),
            ),
        ];
        let done = done(from, to, NOW, Some(NOW - 1_234), None, plans, &env.star);
        let expected_books = done.books.clone();
        let expected_details = done.details.clone();
        let ctx = Context::default();
        send_answer(
            &ctx,
            Answer {
                result: Ok(done),
                target: Target::Hub(hub_id, JITA, STRUCTURE),
                from_id: JITA,
                to_id: STRUCTURE,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut data);
        assert_eq!(data.books, expected_books);
        assert_eq!(data.details, expected_details);
        let mut fresh = loaded_page(&mut env.cx, hub_id);
        load_saved(&mut env.cx, &mut fresh);
        assert_eq!(fresh.books, expected_books);
        assert_eq!(fresh.details, expected_details);
        assert_eq!(prices_at(&env.cx, &fresh), Some(NOW - 1_234));
        assert_eq!(to_region(&env.cx, &fresh), Some(DOMAIN));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "both routes save into one store before the replacement books are written"
    )]
    fn a_replaced_region_book_still_loads_stations_and_skips_a_structure_item() {
        let mut env = env();
        let station_hub = stored_hub(&mut env.cx, JITA, AMARR);
        let structure_hub = stored_hub(&mut env.cx, JITA, STRUCTURE);
        let mut station_data = loaded_page(&mut env.cx, station_hub);
        let structure_data = loaded_page(&mut env.cx, structure_hub);
        env.cx.notices.clear();
        let ctx = Context::default();
        let station_from = station(JITA, JITA_SYSTEM, FORGE);
        let station_to = station(AMARR, AMARR_SYSTEM, DOMAIN);
        let station_done = done(
            station_from,
            station_to,
            NOW,
            None,
            None,
            vec![plan(
                &env.cx,
                TRITANIUM,
                vec![order(31, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 900)],
                vec![order(
                    32,
                    TRITANIUM,
                    AMARR,
                    AMARR_SYSTEM,
                    false,
                    "5.00",
                    400,
                )],
                Vec::new(),
                Vec::new(),
            )],
            &env.star,
        );
        send_answer(
            &ctx,
            Answer {
                result: Ok(station_done),
                target: Target::Hub(station_hub, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut station_data);

        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(STRUCTURE, AMARR_SYSTEM, DOMAIN);
        let structure_done = done(
            from,
            to,
            NOW,
            None,
            None,
            vec![
                plan(
                    &env.cx,
                    MEXALLON,
                    vec![order(41, MEXALLON, JITA, JITA_SYSTEM, false, "1.00", 900)],
                    vec![order(
                        42,
                        MEXALLON,
                        STRUCTURE,
                        AMARR_SYSTEM,
                        false,
                        "2.00",
                        400,
                    )],
                    Vec::new(),
                    Vec::new(),
                ),
                plan(
                    &env.cx,
                    ISOGEN,
                    vec![order(51, ISOGEN, JITA, JITA_SYSTEM, false, "2.00", 900)],
                    vec![order(
                        52,
                        ISOGEN,
                        STRUCTURE,
                        AMARR_SYSTEM,
                        false,
                        "3.00",
                        400,
                    )],
                    Vec::new(),
                    Vec::new(),
                ),
            ],
            &env.star,
        );
        let mut structure_data = structure_data;
        send_answer(
            &ctx,
            Answer {
                result: Ok(structure_done),
                target: Target::Hub(structure_hub, JITA, STRUCTURE),
                from_id: JITA,
                to_id: STRUCTURE,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut structure_data);

        env.cx
            .store
            .save_order_book(
                FORGE,
                TRITANIUM,
                LATER,
                &[order(
                    61,
                    TRITANIUM,
                    JITA,
                    JITA_SYSTEM,
                    false,
                    "4.20",
                    1_000,
                )],
            )
            .expect("newer Forge book");
        env.cx
            .store
            .save_order_book(
                DOMAIN,
                TRITANIUM,
                LATER,
                &[order(
                    62,
                    TRITANIUM,
                    AMARR,
                    AMARR_SYSTEM,
                    false,
                    "9.00",
                    100,
                )],
            )
            .expect("newer Domain book");
        env.cx
            .store
            .save_order_book(DOMAIN, MEXALLON, LATER, &[])
            .expect("newer Domain book for the structure route's first item");

        let mut fresh_station = loaded_page(&mut env.cx, station_hub);
        load_saved(&mut env.cx, &mut fresh_station);
        assert_eq!(fresh_station.books.len(), 1);
        assert_eq!(fresh_station.books[0].type_id, TRITANIUM);
        assert_eq!(fresh_station.books[0].fetched_at, LATER);
        assert_eq!(
            fresh_station.details[&TRITANIUM].sell,
            vec![(62, Money::parse_isk("9.00").expect("a price"), 100)]
        );

        let mut fresh_structure = loaded_page(&mut env.cx, structure_hub);
        load_saved(&mut env.cx, &mut fresh_structure);
        let ids: Vec<TypeId> = fresh_structure
            .books
            .iter()
            .map(|book| book.type_id)
            .collect();
        assert_eq!(ids, vec![ISOGEN]);
        assert_eq!(fresh_structure.details.len(), 1);
        assert!(fresh_structure.details.contains_key(&ISOGEN));
    }

    #[test]
    fn an_error_answer_keeps_books_clears_running_and_allows_a_second_start() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir, None);
        let mut data = PageData::default();
        data.active = PageHub::Saved(7);
        data.hub = Some(Hub {
            id: 7,
            name: "Main".to_owned(),
            from_station: JITA,
            to_station: AMARR,
            ..Hub::default()
        });
        data.characters = BTreeSet::from([9001]);
        let (kept, kept_details) = sentinel_book();
        data.books = vec![kept.clone()];
        data.details = kept_details.clone();
        let ctx = Context::default();
        set_clients(&ctx, Arc::new(NoBytes), Arc::new(NoHttp));
        start(&mut cx, &ctx, &data);
        assert!(running(&ctx));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            tick(&mut cx, &ctx);
            show(&mut cx, &ctx, &mut data);
            if !running(&ctx) {
                break;
            }
            assert!(Instant::now() < deadline, "the first job did not finish");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cx.notices.len(), 1);
        assert_eq!(cx.notices[0].level, Level::Error);
        assert!(
            cx.notices[0]
                .text
                .starts_with("Could not open the game data"),
            "{}",
            cx.notices[0].text
        );
        assert_eq!(data.books, vec![kept]);
        assert_eq!(data.details, kept_details);
        assert!(!running(&ctx));
        cx.notices.clear();
        start(&mut cx, &ctx, &data);
        assert!(running(&ctx));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            tick(&mut cx, &ctx);
            show(&mut cx, &ctx, &mut data);
            if !running(&ctx) {
                break;
            }
            assert!(Instant::now() < deadline, "the second job did not finish");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn route_plan(
        cx: &Shared,
        type_id: TypeId,
        source_price: &str,
        destination_price: &str,
    ) -> Plan {
        plan(
            cx,
            type_id,
            vec![order(
                1_000 + u64::from(type_id),
                type_id,
                JITA,
                JITA_SYSTEM,
                false,
                source_price,
                1_000,
            )],
            vec![order(
                2_000 + u64::from(type_id),
                type_id,
                AMARR,
                AMARR_SYSTEM,
                false,
                destination_price,
                1_000,
            )],
            vec![history_day(TODAY - 1, 1_000)],
            vec![history_day(TODAY - 1, 1_000)],
        )
    }

    fn book_ids(data: &PageData) -> Vec<TypeId> {
        data.books.iter().map(|book| book.type_id).collect()
    }

    fn stored_route_done(
        env: &mut Env,
        type_id: TypeId,
        source_price: &str,
        destination_price: &str,
    ) -> Done {
        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(AMARR, AMARR_SYSTEM, DOMAIN);
        done(
            from,
            to,
            NOW,
            Some(NOW - 10),
            None,
            vec![route_plan(
                &env.cx,
                type_id,
                source_price,
                destination_price,
            )],
            &env.star,
        )
    }

    #[test]
    fn a_hub_moved_to_another_station_does_not_load_its_old_route() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        let done = stored_route_done(&mut env, TRITANIUM, "1.00", "2.00");
        save(
            &mut env.cx,
            &done,
            Target::Hub(hub_id, JITA, AMARR),
            JITA,
            AMARR,
            &[9001],
            NOW,
        )
        .expect("the update saves");
        let mut before = loaded_page(&mut env.cx, hub_id);
        load_saved(&mut env.cx, &mut before);
        assert_eq!(book_ids(&before), vec![TRITANIUM]);

        let mut hub = env.cx.store.hub(hub_id).expect("the hub");
        hub.to_station = STRUCTURE;
        env.cx.store.save_hub(&hub).expect("the hub saves");
        let mut moved = loaded_page(&mut env.cx, hub_id);
        load_saved(&mut env.cx, &mut moved);
        assert!(book_ids(&moved).is_empty(), "Amarr's books stay at Amarr");
    }

    #[test]
    fn two_hubs_on_one_route_keep_their_own_saved_lists() {
        let mut env = env();
        let hub_a = stored_hub(&mut env.cx, JITA, AMARR);
        let hub_b = stored_hub(&mut env.cx, JITA, AMARR);
        let ctx = Context::default();
        let old = stored_route_done(&mut env, ISOGEN, "2.00", "3.00");
        save(
            &mut env.cx,
            &old,
            Target::Pair(JITA, AMARR),
            JITA,
            AMARR,
            &[9001],
            NOW,
        )
        .expect("the old route list saves");
        let mut data_a = loaded_page(&mut env.cx, hub_a);
        load_saved(&mut env.cx, &mut data_a);
        assert_eq!(book_ids(&data_a), vec![ISOGEN]);
        let mut data_b = loaded_page(&mut env.cx, hub_b);
        load_saved(&mut env.cx, &mut data_b);
        assert_eq!(
            book_ids(&data_b),
            vec![ISOGEN],
            "each hub reads the old route list"
        );

        let trit = stored_route_done(&mut env, TRITANIUM, "4.00", "5.00");
        send_answer(
            &ctx,
            Answer {
                result: Ok(trit),
                target: Target::Hub(hub_a, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut data_a);
        assert_eq!(book_ids(&data_a), vec![TRITANIUM]);

        let mut fresh_b = loaded_page(&mut env.cx, hub_b);
        load_saved(&mut env.cx, &mut fresh_b);
        assert_eq!(
            book_ids(&fresh_b),
            vec![ISOGEN],
            "updating one hub leaves the other's items alone"
        );

        let mex = stored_route_done(&mut env, MEXALLON, "1.00", "2.00");
        send_answer(
            &ctx,
            Answer {
                result: Ok(mex),
                target: Target::Hub(hub_b, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut fresh_b);
        assert_eq!(book_ids(&fresh_b), vec![MEXALLON]);

        let mut fresh_a = loaded_page(&mut env.cx, hub_a);
        load_saved(&mut env.cx, &mut fresh_a);
        assert_eq!(book_ids(&fresh_a), vec![TRITANIUM]);
        let mut fresh_b_again = loaded_page(&mut env.cx, hub_b);
        load_saved(&mut env.cx, &mut fresh_b_again);
        assert_eq!(book_ids(&fresh_b_again), vec![MEXALLON]);
        assert_ne!(
            saved_key(Target::Hub(hub_a, JITA, AMARR)),
            saved_key(Target::Hub(hub_b, JITA, AMARR))
        );
        assert!(
            env.cx
                .store
                .setting(&old_saved_key(JITA, AMARR))
                .expect("old setting read")
                .is_some(),
            "the old route list stays for a hub that has not been updated"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "both hubs' multi-item answers and their book assertions read best together"
    )]
    fn a_hub_loads_a_shared_item_from_a_newer_structure_book_five_minutes_later() {
        let mut env = env();
        let hub_a = stored_hub(&mut env.cx, JITA, STRUCTURE);
        let hub_b = stored_hub(&mut env.cx, JITA, STRUCTURE);
        let later = NOW + 300;
        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(STRUCTURE, AMARR_SYSTEM, DOMAIN);
        let done_a = done(
            from,
            to,
            NOW,
            Some(NOW - 50),
            None,
            vec![
                plan(
                    &env.cx,
                    TRITANIUM,
                    vec![order(1, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 900)],
                    vec![order(
                        2,
                        TRITANIUM,
                        STRUCTURE,
                        AMARR_SYSTEM,
                        false,
                        "6.00",
                        500,
                    )],
                    Vec::new(),
                    Vec::new(),
                ),
                plan(
                    &env.cx,
                    MEXALLON,
                    vec![order(3, MEXALLON, JITA, JITA_SYSTEM, false, "1.00", 900)],
                    vec![order(
                        4,
                        MEXALLON,
                        STRUCTURE,
                        AMARR_SYSTEM,
                        false,
                        "2.00",
                        300,
                    )],
                    Vec::new(),
                    Vec::new(),
                ),
            ],
            &env.star,
        );
        save(
            &mut env.cx,
            &done_a,
            Target::Hub(hub_a, JITA, STRUCTURE),
            JITA,
            STRUCTURE,
            &[9001],
            NOW,
        )
        .expect("hub A saves");
        let done_b = done(
            from,
            to,
            later,
            Some(later - 50),
            None,
            vec![plan(
                &env.cx,
                TRITANIUM,
                vec![order(5, TRITANIUM, JITA, JITA_SYSTEM, false, "4.50", 900)],
                vec![order(
                    6,
                    TRITANIUM,
                    STRUCTURE,
                    AMARR_SYSTEM,
                    false,
                    "6.50",
                    400,
                )],
                Vec::new(),
                Vec::new(),
            )],
            &env.star,
        );
        save(
            &mut env.cx,
            &done_b,
            Target::Hub(hub_b, JITA, STRUCTURE),
            JITA,
            STRUCTURE,
            &[9001],
            later,
        )
        .expect("hub B saves");

        let mut data_a = loaded_page(&mut env.cx, hub_a);
        load_saved(&mut env.cx, &mut data_a);
        assert_eq!(book_ids(&data_a), vec![TRITANIUM, MEXALLON]);
        let trit = data_a
            .books
            .iter()
            .find(|book| book.type_id == TRITANIUM)
            .expect("the shared item");
        assert_eq!(trit.fetched_at, later);
        assert_eq!(
            trit.best_ask,
            Some(Money::parse_isk("6.50").expect("a price"))
        );
        assert_eq!(
            data_a.details[&TRITANIUM].sell,
            vec![(6, Money::parse_isk("6.50").expect("a price"), 400)]
        );
        let mex = data_a
            .books
            .iter()
            .find(|book| book.type_id == MEXALLON)
            .expect("the item only hub A updated");
        assert_eq!(mex.fetched_at, NOW);
        assert_eq!(
            mex.best_ask,
            Some(Money::parse_isk("2.00").expect("a price"))
        );
        assert_eq!(
            data_a.books.iter().map(|book| book.fetched_at).min(),
            Some(NOW),
            "the header's age stays that of the oldest book shown"
        );
    }

    #[test]
    fn a_station_hub_takes_a_newer_region_book_and_skips_an_older_one() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(AMARR, AMARR_SYSTEM, DOMAIN);
        let saved_done = done(
            from,
            to,
            NOW,
            Some(NOW - 50),
            None,
            vec![
                plan(
                    &env.cx,
                    TRITANIUM,
                    vec![order(11, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 900)],
                    vec![order(
                        12,
                        TRITANIUM,
                        AMARR,
                        AMARR_SYSTEM,
                        false,
                        "5.00",
                        500,
                    )],
                    Vec::new(),
                    Vec::new(),
                ),
                plan(
                    &env.cx,
                    MEXALLON,
                    vec![order(21, MEXALLON, JITA, JITA_SYSTEM, false, "1.00", 900)],
                    vec![order(22, MEXALLON, AMARR, AMARR_SYSTEM, false, "2.00", 500)],
                    Vec::new(),
                    Vec::new(),
                ),
            ],
            &env.star,
        );
        save(
            &mut env.cx,
            &saved_done,
            Target::Hub(hub_id, JITA, AMARR),
            JITA,
            AMARR,
            &[9001],
            NOW,
        )
        .expect("the hub saves");
        env.cx
            .store
            .save_order_book(FORGE, TRITANIUM, LATER, &[])
            .expect("newer Forge book");
        env.cx
            .store
            .save_order_book(DOMAIN, TRITANIUM, LATER, &[])
            .expect("newer Domain book");
        let old = NOW - 100;
        env.cx
            .store
            .save_order_book(
                FORGE,
                MEXALLON,
                old,
                &[order(31, MEXALLON, JITA, JITA_SYSTEM, false, "0.90", 100)],
            )
            .expect("older Forge book");
        env.cx
            .store
            .save_order_book(
                DOMAIN,
                MEXALLON,
                old,
                &[order(32, MEXALLON, AMARR, AMARR_SYSTEM, false, "1.90", 100)],
            )
            .expect("older Domain book");

        let mut data = loaded_page(&mut env.cx, hub_id);
        load_saved(&mut env.cx, &mut data);
        assert_eq!(
            book_ids(&data),
            vec![TRITANIUM],
            "the newer station book loads and the older one is skipped"
        );
        assert_eq!(data.books[0].fetched_at, LATER);
    }

    #[test]
    fn starting_on_a_hub_that_did_not_load_records_nothing_and_shows_a_notice() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, STRUCTURE);
        let hub = u64::try_from(hub_id).expect("a positive id");
        let kept = HubRead {
            hub,
            type_id: TRITANIUM,
            at: NOW - 100,
            listed_units: 500,
            seller_count: 2,
            your_7d_units: 15,
            region_7d_units: 1_000,
        };
        env.cx
            .store
            .save_hub_read(&kept)
            .expect("the earlier read saves");
        let ctx = Context::default();
        set_clients(&ctx, Arc::new(NoBytes), Arc::new(NoHttp));
        let mut data = PageData::default();
        data.select_saved(hub_id);
        data.hubs = env.cx.store.hubs().expect("the hubs read");
        assert!(data.hub.is_none(), "the hub's load failed");
        let before = env.cx.store.revision();
        env.cx.notices.clear();

        start(&mut env.cx, &ctx, &data);

        assert!(!running(&ctx));
        assert_eq!(env.cx.notices.len(), 1);
        assert_eq!(
            env.cx.notices[0].text,
            "Could not update: the hub is not loaded."
        );
        assert_eq!(env.cx.notices[0].level, Level::Error);
        assert_eq!(env.cx.store.revision(), before, "nothing was recorded");
        assert_eq!(
            env.cx
                .store
                .hub_reads(hub, TRITANIUM, 10)
                .expect("the reads"),
            vec![kept]
        );
    }

    #[test]
    fn an_answer_after_a_hub_switch_lands_on_its_own_hub() {
        let mut env = env();
        let hub_a = stored_hub(&mut env.cx, JITA, AMARR);
        let hub_b = stored_hub(&mut env.cx, JITA, AMARR);
        let ctx = Context::default();
        let mex = stored_route_done(&mut env, MEXALLON, "1.00", "2.00");
        save(
            &mut env.cx,
            &mex,
            Target::Hub(hub_b, JITA, AMARR),
            JITA,
            AMARR,
            &[9001],
            NOW,
        )
        .expect("hub B saves");
        let mut data = loaded_page(&mut env.cx, hub_b);
        load_saved(&mut env.cx, &mut data);
        assert_eq!(book_ids(&data), vec![MEXALLON]);
        env.cx.notices.clear();

        let trit = stored_route_done(&mut env, TRITANIUM, "4.00", "5.00");
        send_answer(
            &ctx,
            Answer {
                result: Ok(trit),
                target: Target::Hub(hub_a, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut data);
        assert_eq!(
            book_ids(&data),
            vec![MEXALLON],
            "the answer for hub A does not land on hub B"
        );

        data.select_saved(hub_a);
        data.ensure(&mut env.cx.store, &[9001], DOMAIN, NOW, &mut env.cx.notices);
        load_saved(&mut env.cx, &mut data);
        assert_eq!(book_ids(&data), vec![TRITANIUM]);
        let mut fresh_b = loaded_page(&mut env.cx, hub_b);
        load_saved(&mut env.cx, &mut fresh_b);
        assert_eq!(book_ids(&fresh_b), vec![MEXALLON]);
        assert!(env.cx.notices.is_empty());
    }

    #[test]
    fn any_pair_update_uses_its_buy_sell_cargo_budget_and_top() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir, None);
        let ctx = Context::default();
        crate::markets::explore_view::set_pair_top_n(&ctx, 100);
        let mut data = PageData::default();
        data.select_pair(JITA, AMARR);
        data.any_buy_style = mop_store::hubs::BuyStyle::BuyOrder;
        data.any_sell_mode = SellMode::SellOrder;
        data.cargo_pick = Choice::Other(1_000);
        data.budget_pick = Some(Choice::Preset(0));

        let (target, from_id, to_id, request) =
            build_request(&mut cx, &ctx, &data).expect("the pair builds a request");
        assert_eq!(target, Target::Pair(JITA, AMARR));
        assert_eq!((from_id, to_id), (JITA, AMARR));
        assert_eq!(request.buy_style, mop_store::hubs::BuyStyle::BuyOrder);
        assert_eq!(request.price_mode, PriceMode::List);
        assert_eq!(request.cargo, Volume::from_ten_thousandths(10_000_000));
        assert_eq!(
            request.budget,
            Some(Money::from_ten_thousandths(5_000_000_000_000))
        );
        assert_eq!(request.top_n, 100);
        assert_eq!(request.hub, None);
        assert!(request.hidden.is_empty());
        assert!(request.stock.is_empty());
    }

    #[test]
    fn a_finished_update_is_saved_when_markets_is_not_drawn() {
        let mut env = env();
        let hub = stored_hub(&mut env.cx, JITA, AMARR);
        let ctx = Context::default();
        let trit = stored_route_done(&mut env, TRITANIUM, "4.00", "5.00");
        let expected_books = trit.books.clone();
        send_answer(
            &ctx,
            Answer {
                result: Ok(trit),
                target: Target::Hub(hub, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        assert!(
            env.cx
                .store
                .setting(&saved_key(Target::Hub(hub, JITA, AMARR)))
                .expect("setting read")
                .is_some()
        );
        let mut fresh = loaded_page(&mut env.cx, hub);
        load_saved(&mut env.cx, &mut fresh);
        assert_eq!(fresh.books, expected_books);

        env.cx.notices.clear();
        send_answer(
            &ctx,
            Answer {
                result: Err("the market is down".to_owned()),
                target: Target::Hub(hub, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        tick(&mut env.cx, &ctx);
        assert_eq!(env.cx.notices.len(), 1);
        assert_eq!(env.cx.notices[0].text, "the market is down");
    }

    #[test]
    fn skipped_notices_name_one_three_or_the_first_three_and_more() {
        let env = env();
        let hobgoblin: TypeId = 2456;
        assert_eq!(
            skipped_notice(&env.cx, &[hobgoblin]).expect("a notice"),
            "1 item not updated: Hobgoblin II."
        );
        assert_eq!(
            skipped_notice(&env.cx, &[hobgoblin, TRITANIUM, MEXALLON]).expect("a notice"),
            "3 items not updated: Hobgoblin II, Tritanium, Mexallon."
        );
        assert_eq!(
            skipped_notice(
                &env.cx,
                &[hobgoblin, TRITANIUM, MEXALLON, 35, ISOGEN, 38, 39, 40,]
            )
            .expect("a notice"),
            "8 items not updated: Hobgoblin II, Tritanium, Mexallon and 5 more."
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the two updates, the notice and the earlier book kept read best together"
    )]
    fn a_skipped_item_keeps_its_earlier_book_and_gets_no_new_read() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        let hub = u64::try_from(hub_id).expect("a positive id");
        let ctx = Context::default();
        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(AMARR, AMARR_SYSTEM, DOMAIN);
        let first = done(
            from,
            to,
            NOW,
            Some(NOW - 10),
            None,
            vec![
                plan(
                    &env.cx,
                    TRITANIUM,
                    vec![order(1, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 900)],
                    vec![order(2, TRITANIUM, AMARR, AMARR_SYSTEM, false, "5.00", 400)],
                    vec![history_day(TODAY - 1, 1_000)],
                    vec![history_day(TODAY - 1, 500)],
                ),
                plan(
                    &env.cx,
                    MEXALLON,
                    vec![order(3, MEXALLON, JITA, JITA_SYSTEM, false, "1.00", 900)],
                    vec![order(4, MEXALLON, AMARR, AMARR_SYSTEM, false, "2.00", 300)],
                    Vec::new(),
                    Vec::new(),
                ),
            ],
            &env.star,
        );
        send_answer(
            &ctx,
            Answer {
                result: Ok(first),
                target: Target::Hub(hub_id, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        env.cx.notices.clear();
        let earlier_from = env
            .cx
            .store
            .order_book(FORGE, MEXALLON)
            .expect("book read")
            .expect("earlier source book");
        let earlier_to = env
            .cx
            .store
            .order_book(DOMAIN, MEXALLON)
            .expect("book read")
            .expect("earlier destination book");
        let earlier_reads = env.cx.store.hub_reads(hub, MEXALLON, 10).expect("reads");
        assert_eq!(earlier_reads.len(), 1);

        let mut data = loaded_page(&mut env.cx, hub_id);
        load_saved(&mut env.cx, &mut data);
        assert_eq!(book_ids(&data).len(), 2);

        let mut second = done(
            from,
            to,
            LATER,
            Some(LATER - 10),
            None,
            vec![plan(
                &env.cx,
                TRITANIUM,
                vec![order(11, TRITANIUM, JITA, JITA_SYSTEM, false, "4.50", 900)],
                vec![order(
                    12,
                    TRITANIUM,
                    AMARR,
                    AMARR_SYSTEM,
                    false,
                    "5.50",
                    400,
                )],
                vec![history_day(TODAY - 1, 1_000)],
                vec![history_day(TODAY - 1, 500)],
            )],
            &env.star,
        );
        second.skipped = vec![MEXALLON, ISOGEN];
        send_answer(
            &ctx,
            Answer {
                result: Ok(second),
                target: Target::Hub(hub_id, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: LATER,
            },
        );
        tick(&mut env.cx, &ctx);
        show(&mut env.cx, &ctx, &mut data);

        assert_eq!(env.cx.notices.len(), 1);
        assert_eq!(env.cx.notices[0].level, Level::Notice);
        assert_eq!(
            env.cx.notices[0].text,
            "2 items not updated: Mexallon, Isogen."
        );
        assert_eq!(
            env.cx.store.order_book(FORGE, MEXALLON).expect("book read"),
            Some(earlier_from),
            "the earlier source book is kept, not overwritten with an empty one"
        );
        assert_eq!(
            env.cx
                .store
                .order_book(DOMAIN, MEXALLON)
                .expect("book read"),
            Some(earlier_to),
            "the earlier destination book is kept"
        );
        assert!(
            env.cx
                .store
                .order_book(DOMAIN, ISOGEN)
                .expect("book read")
                .is_none(),
            "an item with no earlier saved book gets no book"
        );
        assert_eq!(
            env.cx.store.hub_reads(hub, MEXALLON, 10).expect("reads"),
            earlier_reads,
            "a skipped item records no new hub read"
        );
        assert!(
            env.cx
                .store
                .hub_reads(hub, ISOGEN, 10)
                .expect("reads")
                .is_empty()
        );

        let trit = data
            .books
            .iter()
            .find(|book| book.type_id == TRITANIUM)
            .expect("the updated item");
        assert_eq!(trit.fetched_at, LATER);
        assert_eq!(
            trit.best_ask,
            Some(Money::parse_isk("5.50").expect("a price"))
        );
        let mex = data
            .books
            .iter()
            .find(|book| book.type_id == MEXALLON)
            .expect("the kept item");
        assert_eq!(
            mex.fetched_at, NOW,
            "the kept book keeps its own older time"
        );
        assert_eq!(
            mex.best_ask,
            Some(Money::parse_isk("2.00").expect("a price"))
        );
        assert!(
            !data.books.iter().any(|book| book.type_id == ISOGEN),
            "an item with no earlier book has no price"
        );
        let mut fresh = loaded_page(&mut env.cx, hub_id);
        load_saved(&mut env.cx, &mut fresh);
        assert_eq!(fresh.books, data.books);
        assert_eq!(fresh.details, data.details);
    }

    /// SQLite's file change counter, the four bytes at offset 24 of the database file: up by one
    /// for each commit that changed the file.
    fn commit_count(cx: &Shared) -> u32 {
        let bytes = std::fs::read(cx.data_dir.with_file_name("user.sqlite"))
            .expect("the database file reads");
        u32::from_be_bytes(bytes[24..28].try_into().expect("four bytes"))
    }

    fn three_item_done(env: &Env) -> Done {
        let from = station(JITA, JITA_SYSTEM, FORGE);
        let to = station(AMARR, AMARR_SYSTEM, DOMAIN);
        let plans = [TRITANIUM, MEXALLON, ISOGEN]
            .map(|type_id| route_plan(&env.cx, type_id, "4.00", "5.00"));
        done(from, to, NOW, Some(NOW - 10), None, plans.into(), &env.star)
    }

    #[test]
    fn an_answer_with_several_items_takes_one_commit_for_its_rows_and_its_list() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        let hub = u64::try_from(hub_id).expect("a positive id");
        let ctx = Context::default();
        send_answer(
            &ctx,
            Answer {
                result: Ok(three_item_done(&env)),
                target: Target::Hub(hub_id, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );

        let before = commit_count(&env.cx);
        tick(&mut env.cx, &ctx);

        assert_eq!(commit_count(&env.cx) - before, 1);
        assert!(env.cx.notices.is_empty());
        assert_eq!(env.cx.store.order_books(FORGE).expect("books").len(), 3);
        assert_eq!(env.cx.store.order_books(DOMAIN).expect("books").len(), 3);
        for type_id in [TRITANIUM, MEXALLON, ISOGEN] {
            for region in [FORGE, DOMAIN] {
                assert_eq!(
                    env.cx.store.day_history(type_id, region).expect("days"),
                    vec![history_day(TODAY - 1, 1_000)]
                );
            }
            assert_eq!(
                env.cx
                    .store
                    .hub_reads(hub, type_id, 10)
                    .expect("reads")
                    .len(),
                1
            );
        }
        assert!(
            env.cx
                .store
                .setting(&saved_key(Target::Hub(hub_id, JITA, AMARR)))
                .expect("setting read")
                .is_some()
        );
    }

    #[test]
    fn a_refused_row_in_the_second_item_leaves_none_of_the_updates_rows() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        let hub = u64::try_from(hub_id).expect("a positive id");
        let ctx = Context::default();
        let mut done = three_item_done(&env);
        done.items[1].days[0].volume = u64::MAX;
        send_answer(
            &ctx,
            Answer {
                result: Ok(done),
                target: Target::Hub(hub_id, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );

        tick(&mut env.cx, &ctx);

        assert_eq!(env.cx.notices.len(), 1);
        assert_eq!(env.cx.notices[0].level, Level::Error);
        assert_eq!(
            env.cx.notices[0].text,
            "Could not save the market data: the number is too large to store"
        );
        assert_eq!(env.cx.store.order_books(FORGE).expect("books"), Vec::new());
        assert_eq!(env.cx.store.order_books(DOMAIN).expect("books"), Vec::new());
        for type_id in [TRITANIUM, MEXALLON, ISOGEN] {
            for region in [FORGE, DOMAIN] {
                assert_eq!(
                    env.cx.store.day_history(type_id, region).expect("days"),
                    Vec::new()
                );
            }
            assert_eq!(
                env.cx.store.hub_reads(hub, type_id, 10).expect("reads"),
                Vec::new()
            );
        }
        assert_eq!(
            env.cx
                .store
                .setting(&saved_key(Target::Hub(hub_id, JITA, AMARR)))
                .expect("setting read"),
            None
        );
    }

    #[test]
    fn a_refused_item_list_leaves_none_of_the_updates_rows() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        let ctx = Context::default();
        let done = three_item_done(&env);
        Connection::open(env._dir.path().join("user.sqlite"))
            .expect("the store opens")
            .execute_batch(
                "CREATE TRIGGER refuse BEFORE INSERT ON app_settings
                 WHEN NEW.key LIKE 'markets.saved.%'
                 BEGIN SELECT RAISE(ABORT, 'refused'); END",
            )
            .expect("the list is refused");
        send_answer(
            &ctx,
            Answer {
                result: Ok(done),
                target: Target::Hub(hub_id, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );

        tick(&mut env.cx, &ctx);

        assert_eq!(env.cx.notices.len(), 1);
        assert_eq!(env.cx.notices[0].level, Level::Error);
        assert_eq!(env.cx.store.order_books(FORGE).expect("books"), Vec::new());
        assert_eq!(env.cx.store.day_history_rows().expect("rows"), 0);
    }

    #[test]
    fn a_failed_update_saves_nothing_and_records_no_read() {
        let mut env = env();
        let hub_id = stored_hub(&mut env.cx, JITA, AMARR);
        let hub = u64::try_from(hub_id).expect("a positive id");
        let ctx = Context::default();
        let trit = stored_route_done(&mut env, TRITANIUM, "4.00", "5.00");
        send_answer(
            &ctx,
            Answer {
                result: Ok(trit),
                target: Target::Hub(hub_id, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: NOW,
            },
        );
        tick(&mut env.cx, &ctx);
        env.cx.notices.clear();
        let before_revision = env.cx.store.revision();
        let before_setting = env
            .cx
            .store
            .setting(&saved_key(Target::Hub(hub_id, JITA, AMARR)))
            .expect("setting read");
        let before_reads = env.cx.store.hub_reads(hub, TRITANIUM, 10).expect("reads");

        send_answer(
            &ctx,
            Answer {
                result: Err("the structure order list failed".to_owned()),
                target: Target::Hub(hub_id, JITA, AMARR),
                from_id: JITA,
                to_id: AMARR,
                characters: vec![9001],
                now: LATER,
            },
        );
        tick(&mut env.cx, &ctx);

        assert_eq!(env.cx.notices.len(), 1);
        assert_eq!(env.cx.notices[0].level, Level::Error);
        assert_eq!(env.cx.notices[0].text, "the structure order list failed");
        assert_eq!(
            env.cx.store.revision(),
            before_revision,
            "a full failure writes nothing"
        );
        assert_eq!(
            env.cx
                .store
                .setting(&saved_key(Target::Hub(hub_id, JITA, AMARR)))
                .expect("setting read"),
            before_setting
        );
        assert_eq!(
            env.cx.store.hub_reads(hub, TRITANIUM, 10).expect("reads"),
            before_reads
        );
    }

    #[test]
    fn a_hub_saved_item_list_of_800_and_2000_items_round_trips() {
        let mut env = env();
        let key = saved_key(Target::Hub(7, JITA, AMARR));
        for count in [800_usize, 2_000_usize] {
            let items: Vec<TypeId> = (0..count)
                .map(|index| 10_000 + u32::try_from(index).expect("a type id"))
                .collect();
            let saved = Saved {
                prices_at: Some(NOW),
                fetched_at: NOW,
                from: (JITA_SYSTEM, FORGE),
                to: (AMARR_SYSTEM, DOMAIN),
                items: items.clone(),
                kept: BTreeSet::from([items[0]]),
            };
            let text = saved_text(&saved);
            assert!(
                text.len() > 4_096,
                "{count} items took only {} bytes",
                text.len()
            );
            env.cx
                .store
                .set_setting(&key, &text)
                .expect("the item list saves");
            let read = env
                .cx
                .store
                .setting(&key)
                .expect("the setting reads")
                .expect("the list is there");
            let parsed = parse_saved(&read).expect("the list parses");
            assert_eq!(parsed.items, items);
            assert_eq!(parsed.kept, BTreeSet::from([items[0]]));
        }
    }
}
