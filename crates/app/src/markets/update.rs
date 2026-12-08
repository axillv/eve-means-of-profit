//! One worker job behind the Markets page's two buttons: rank the items from Fuzzwork's summary
//! prices, then read their exact ESI order books and sales history. The worker never touches the
//! store; the page saves the answer when it takes it in.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use egui::Context;
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::price_step::one_step_over;
use mop_core::trade_route::{self, Order, RouteInput};
use mop_core::volume::Volume;
use mop_esi::http::Http;
use mop_esi::layer::Layer;
use mop_market::book::{self, StationRef};
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse, FuzzworkMarket, Side, Stat, SummaryRow};
use mop_market::history::{History, HistoryDay};
use mop_sde::Sde;
use mop_sde::map::StarMap;

use crate::Shared;
use crate::build::buy_list::too_soon_notice;
use crate::markets::books::{self, Book, Resolved, station_ref};
use crate::markets::buy_style::{self, Style};
use crate::status::{Level, Notice};

/// The client the two Fuzzwork markets read through. A local wrapper lets an `Arc` implement the
/// feed trait, so the worker and the page can share one client.
#[derive(Clone)]
struct Feed(Arc<dyn BytesHttp + Send + Sync>);

impl BytesHttp for Feed {
    fn get_bytes(
        &self,
        url: &str,
        if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        self.0.get_bytes(url, if_none_match)
    }
}

/// The two summary markets, one per end of the route. Kept between jobs so a repeat press sees the
/// held file and its 15-minute gap. A route change starts them afresh.
struct Markets {
    bytes: Arc<dyn BytesHttp + Send + Sync>,
    from_region: u32,
    to_region: u32,
    from: FuzzworkMarket<Feed>,
    to: FuzzworkMarket<Feed>,
}

impl Markets {
    fn new(bytes: Arc<dyn BytesHttp + Send + Sync>, from: u32, to: u32) -> Self {
        Self {
            from_region: from,
            to_region: to,
            from: FuzzworkMarket::new(Feed(Arc::clone(&bytes)), from),
            to: FuzzworkMarket::new(Feed(Arc::clone(&bytes)), to),
            bytes,
        }
    }

    fn set_region(&mut self, from: u32, to: u32) {
        if self.from_region != from || self.to_region != to {
            self.from_region = from;
            self.to_region = to;
            self.from = FuzzworkMarket::new(Feed(Arc::clone(&self.bytes)), from);
            self.to = FuzzworkMarket::new(Feed(Arc::clone(&self.bytes)), to);
        }
    }
}

/// What the worker answers the page with.
struct Answer {
    books: Vec<Book>,
    /// The raw answers the books were built from, for saving after the page has drawn them.
    items: Vec<Fetched>,
    /// The regions the two books were fetched for. Zero when the job failed before fetching.
    from_region: u32,
    to_region: u32,
    prices_at: Option<i64>,
    /// A plain error on failure, an info note when the prices were too recent to download.
    error: Option<Notice>,
}

/// One item's raw books and sales history, as ESI answered them.
struct Fetched {
    type_id: TypeId,
    fetched_at: i64,
    sell: Vec<book::Order>,
    buy: Vec<book::Order>,
    days: Vec<HistoryDay>,
    source_days: Vec<HistoryDay>,
}

struct Inner {
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
    running: bool,
    prices_at: Option<i64>,
    cap: usize,
    bytes: Arc<dyn BytesHttp + Send + Sync>,
    http: Option<Arc<dyn Http + Send + Sync>>,
}

/// The page's handle, kept in the egui context like the characters page's.
#[derive(Clone)]
pub struct Handle {
    inner: Arc<Mutex<Inner>>,
    markets: Arc<Mutex<Option<Markets>>>,
}

fn inner_key() -> egui::Id {
    egui::Id::new("markets update")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn handle(ctx: &Context) -> Handle {
    if let Some(held) = ctx.data(|data| data.get_temp::<Handle>(inner_key())) {
        return held;
    }
    let (tx, rx) = mpsc::channel();
    let made = Handle {
        inner: Arc::new(Mutex::new(Inner {
            tx,
            rx,
            running: false,
            prices_at: None,
            cap: 50,
            bytes: Arc::new(mop_market::http::UreqHttp::new()),
            http: None,
        })),
        markets: Arc::new(Mutex::new(None)),
    };
    ctx.data_mut(|data| data.insert_temp(inner_key(), made.clone()));
    made
}

/// Swaps both clients; tests replay canned answers through them.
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

/// Sets how many items a first pass takes. 50 in the app; a small number in tests.
pub fn set_cap(ctx: &Context, cap: usize) {
    lock(&handle(ctx).inner).cap = cap;
}

/// How many items a first pass takes. 50 in the app.
pub fn cap(ctx: &Context) -> usize {
    lock(&handle(ctx).inner).cap
}

/// Whether an update is queued or running.
pub fn running(ctx: &Context) -> bool {
    lock(&handle(ctx).inner).running
}

/// When Fuzzwork made the prices the header shows, if any have been read.
pub fn prices_at(ctx: &Context) -> Option<i64> {
    lock(&handle(ctx).inner).prices_at
}

/// Puts back the saved price time when the page loads its saved books.
pub(crate) fn restore_prices_at(ctx: &Context, at: Option<i64>) {
    lock(&handle(ctx).inner).prices_at = at;
}

/// Starts one job for the route on screen. A press while one runs does nothing.
pub(crate) fn start(cx: &mut Shared, ctx: &Context, resolved: &Resolved) {
    // A press reads the pins and hides again, so a change saved elsewhere is taken in.
    crate::markets::picks::reload(ctx);
    let picks = crate::markets::picks::load(cx, ctx);
    let held = handle(ctx);
    let (tx, bytes, http, cap) = {
        let mut inner = lock(&held.inner);
        if inner.running {
            return;
        }
        inner.running = true;
        (
            inner.tx.clone(),
            Arc::clone(&inner.bytes),
            inner
                .http
                .clone()
                .unwrap_or_else(|| Arc::clone(&cx.plex_http)),
            inner.cap,
        )
    };
    let Some(sde) = cx.sde.as_ref() else {
        stopped(&held, cx, ctx, "The game data is not loaded yet.");
        return;
    };
    let from = station_ref(sde, resolved.setup.from_station);
    let to = station_ref(sde, resolved.setup.to_station);
    if let (Ok(from), Ok(to)) = (&from, &to) {
        let mut markets = lock(&held.markets);
        match markets.as_mut() {
            Some(markets) => markets.set_region(from.region, to.region),
            None => *markets = Some(Markets::new(Arc::clone(&bytes), from.region, to.region)),
        }
    }
    let job = Job {
        markets: Arc::clone(&held.markets),
        from,
        to,
        resolved: resolved.clone(),
        buy: resolved.buy,
        now: (cx.clock)(),
        data_dir: cx.data_dir.clone(),
        http,
        cap,
        pinned: picks.pinned,
        hidden: picks.hidden,
        tx,
        ctx: ctx.clone(),
    };
    if !cx.worker.run(Box::new(move || job.run())) {
        stopped(
            &held,
            cx,
            ctx,
            "The background worker has stopped. Restart the app.",
        );
    }
}

/// Clears the running flag when a job could not be queued.
fn stopped(held: &Handle, cx: &mut Shared, ctx: &Context, text: &str) {
    lock(&held.inner).running = false;
    cx.notices.push(Notice::error(text));
    ctx.request_repaint();
}

/// Takes in the answer, if one arrived, and lets the buttons go.
pub fn tick(cx: &mut Shared, ctx: &Context) {
    let held = handle(ctx);
    let answers: Vec<Answer> = lock(&held.inner).rx.try_iter().collect();
    for answer in answers {
        let failed = answer
            .error
            .as_ref()
            .is_some_and(|notice| notice.level == Level::Error);
        {
            let mut inner = lock(&held.inner);
            inner.running = false;
            if !failed {
                inner.prices_at = answer.prices_at;
            }
        }
        if !failed {
            books::seed(ctx, &answer.books);
            if let Err(error) = save(cx, &answer) {
                cx.notices.push(Notice::error(format!(
                    "Could not save the market data: {error}"
                )));
            }
        }
        if let Some(notice) = answer.error {
            cx.notices.push(notice);
        }
    }
}

/// Saves the answer's books, sales history and price time. The first store error stops it, so the
/// rows already written stay and the caller shows one notice.
fn save(cx: &mut Shared, answer: &Answer) -> Result<(), mop_store::StoreError> {
    for item in &answer.items {
        cx.store.save_order_book(
            answer.from_region,
            item.type_id,
            item.fetched_at,
            &item.sell,
        )?;
        cx.store
            .save_order_book(answer.to_region, item.type_id, item.fetched_at, &item.buy)?;
        cx.store
            .save_day_history(item.type_id, answer.to_region, &item.days)?;
        cx.store
            .save_day_history(item.type_id, answer.from_region, &item.source_days)?;
    }
    if let Some(at) = answer.prices_at {
        cx.store.set_setting("markets.prices_at", &at.to_string())?;
    }
    Ok(())
}

/// Everything the job needs, snapshotted before it leaves the UI thread.
struct Job {
    markets: Arc<Mutex<Option<Markets>>>,
    from: Result<StationRef, String>,
    to: Result<StationRef, String>,
    resolved: Resolved,
    /// The buy style the job was started with, so a later change cannot mix the ranking.
    buy: buy_style::Buy,
    now: i64,
    data_dir: PathBuf,
    http: Arc<dyn Http + Send + Sync>,
    cap: usize,
    pinned: Vec<TypeId>,
    hidden: Vec<TypeId>,
    tx: Sender<Answer>,
    ctx: Context,
}

/// One refresh: the source's sell rows, the destination's buy rows, the source's buy rows, the
/// price time and an optional note.
type Refreshed = (Rows, Rows, Rows, Option<i64>, Option<Notice>);

impl Job {
    fn run(self) {
        let answer = self.work();
        drop(self.tx.send(answer));
        self.ctx.request_repaint();
    }

    fn work(&self) -> Answer {
        let (Ok(from), Ok(to)) = (&self.from, &self.to) else {
            return failure("The route's stations are not in the game data.".to_owned());
        };
        let sde = match Sde::open(&self.data_dir.join("sde.sqlite")) {
            Ok(sde) => sde,
            Err(error) => return failure(format!("Could not open the game data: {error}")),
        };
        let star = match sde.star_map() {
            Ok(star) => star,
            Err(error) => return failure(format!("Could not read the map: {error}")),
        };
        let (sell, buy, source_buy, prices_at, note) = match self.refresh() {
            Ok(held) => held,
            Err(text) => return failure(text),
        };
        let ranked = self.rank(&sde, &sell, &buy, &source_buy);
        self.books(&star, from, to, ranked, prices_at, note)
    }

    /// Refreshes both summaries and takes a copy of the held rows for the ranking.
    fn refresh(&self) -> Result<Refreshed, String> {
        let mut markets = lock(&self.markets);
        let held = markets
            .as_mut()
            .ok_or_else(|| "The market prices are not ready.".to_owned())?;
        let from = held
            .from
            .refresh(self.now)
            .map_err(|error| format!("Could not get the source prices: {error}"))?;
        let to = held
            .to
            .refresh(self.now)
            .map_err(|error| format!("Could not get the destination prices: {error}"))?;
        let published = [held.from.published_at(), held.to.published_at()]
            .into_iter()
            .flatten()
            .min();
        let note = [from, to]
            .into_iter()
            // Only a too-soon answer gives a note; a download or an unchanged file says nothing.
            .find_map(|refresh| too_soon_notice(true, &refresh, published, self.now))
            .map(Notice::info);
        let sell = rows_of(held.from.rows(), Side::Sell);
        let buy = rows_of(held.to.rows(), Side::Buy);
        let source_buy = rows_of(held.from.rows(), Side::Buy);
        Ok((sell, buy, source_buy, published, note))
    }

    /// Ranks the items held on both sides by profit per m³, drops the hidden ones, keeps the best
    /// `cap`, then appends every pinned id the game data gives a volume, profit or not.
    fn rank(&self, sde: &Sde, sell: &Rows, buy: &Rows, source_buy: &Rows) -> Vec<(TypeId, Volume)> {
        let freight = self.resolved.freight.as_ref();
        let jumps = freight.map_or(0, |freight| freight.jumps);
        let card = freight.map(|freight| &freight.card);
        let tax = books::sales_rate(&self.resolved.fees);
        let mode = books::sell_mode(self.resolved.setup.sell_mode, &self.resolved.fees);
        let buy_order = self.buy.style == Style::BuyOrder;
        let buy_fee = self.buy.fee(&self.resolved.fees);
        let candidates: Vec<(TypeId, Option<&SummaryRow>, Option<&SummaryRow>)> = if buy_order {
            source_buy
                .iter()
                .map(|(type_id, row)| (*type_id, None, Some(row)))
                .collect()
        } else {
            sell.iter()
                .map(|(type_id, row)| (*type_id, Some(row), None))
                .collect()
        };
        let mut found: Vec<(TypeId, Money, Volume)> = Vec::new();
        for (type_id, source, source_bid) in candidates {
            let Some(destination) = buy.get(&type_id) else {
                continue;
            };
            let Ok(Some(item)) = sde.item(type_id) else {
                continue;
            };
            let Some(volume) = item.haul_volume() else {
                continue;
            };
            let sell_orders = if buy_order {
                let Some(source_bid) = source_bid else {
                    continue;
                };
                let Some(bid) = one_step_over(source_bid.price(Side::Buy, Stat::Best)) else {
                    continue;
                };
                [Order {
                    price: bid,
                    units: source_bid.volume,
                }]
            } else {
                let Some(source) = source else {
                    continue;
                };
                [Order {
                    price: source.price(Side::Sell, Stat::FivePercent),
                    units: source.volume,
                }]
            };
            let buy_orders = [Order {
                price: destination.price(Side::Buy, Stat::FivePercent),
                units: destination.volume,
            }];
            let input = RouteInput {
                type_id,
                sell_orders: &sell_orders,
                buy_orders: &buy_orders,
                unit_volume: volume,
                cargo: self.resolved.setup.cargo,
                budget: self.resolved.setup.budget,
                mode,
                tax,
                buy_fee,
                min_margin: self.resolved.setup.min_margin,
                jumps,
                freight: card,
            };
            let Ok(row) = trade_route::route(&input) else {
                continue;
            };
            if row.units == 0 {
                continue;
            }
            found.push((type_id, row.profit_per_m3, volume));
        }
        found.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        found.retain(|(type_id, _, _)| !self.hidden.contains(type_id));
        found.truncate(self.cap);
        let mut ranked: Vec<(TypeId, Volume)> = found
            .into_iter()
            .map(|(type_id, _, volume)| (type_id, volume))
            .collect();
        for &type_id in &self.pinned {
            if ranked.iter().any(|(ranked, _)| *ranked == type_id) {
                continue;
            }
            let Ok(Some(item)) = sde.item(type_id) else {
                continue;
            };
            let Some(volume) = item.haul_volume() else {
                continue;
            };
            ranked.push((type_id, volume));
        }
        ranked
    }

    /// Reads the books and history of the ranked items through the shared ESI layer.
    fn books(
        &self,
        star: &StarMap,
        from: &StationRef,
        to: &StationRef,
        ranked: Vec<(TypeId, Volume)>,
        prices_at: Option<i64>,
        note: Option<Notice>,
    ) -> Answer {
        let mut layer = match Layer::open(&self.data_dir.join("esi"), &*self.http) {
            Ok(layer) => layer,
            Err(error) => return failure(format!("Could not open the market books: {error}")),
        };
        let mut books = Vec::with_capacity(ranked.len());
        let mut items = Vec::with_capacity(ranked.len());
        for (type_id, volume) in ranked {
            let source = match book::fetch_orders(&mut layer, self.now, from.region, type_id) {
                Ok(orders) => orders,
                Err(error) => {
                    return failure(format!("Could not read the source order book: {error}"));
                }
            };
            let destination = match book::fetch_orders(&mut layer, self.now, to.region, type_id) {
                Ok(orders) => orders,
                Err(error) => {
                    return failure(format!(
                        "Could not read the destination order book: {error}"
                    ));
                }
            };
            let days = match History::new(to.region).fetch(&mut layer, self.now, type_id) {
                Ok(days) => days,
                Err(error) => {
                    return failure(format!("Could not read the sales history: {error}"));
                }
            };
            let source_days = match History::new(from.region).fetch(&mut layer, self.now, type_id) {
                Ok(days) => days,
                Err(error) => {
                    return failure(format!("Could not read the sales history: {error}"));
                }
            };
            books.push(books::book_of(
                type_id,
                self.now,
                volume,
                &source.orders,
                &destination.orders,
                *from,
                *to,
                star,
                &days,
                &source_days,
            ));
            items.push(Fetched {
                type_id,
                fetched_at: self.now,
                sell: source.orders,
                buy: destination.orders,
                days,
                source_days,
            });
        }
        Answer {
            books,
            items,
            from_region: from.region,
            to_region: to.region,
            prices_at,
            error: note,
        }
    }
}

/// One side of the summary file, by item.
type Rows = BTreeMap<TypeId, SummaryRow>;

fn rows_of<'a>(rows: impl Iterator<Item = (TypeId, Side, &'a SummaryRow)>, side: Side) -> Rows {
    rows.filter(|(_, held_side, _)| *held_side == side)
        .map(|(type_id, _, row)| (type_id, row.clone()))
        .collect()
}

fn failure(text: String) -> Answer {
    Answer {
        books: Vec::new(),
        items: Vec::new(),
        from_region: 0,
        to_region: 0,
        prices_at: None,
        error: Some(Notice::error(text)),
    }
}
