//! One hub update: rank the items worth looking at from summary prices, then read their exact order
//! books and sales history. This module only computes an answer; the caller saves it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mop_core::explore::{self, ExploreInput, HubPrice, Source};
use mop_core::fees::BrokerFee;
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::trade_route::Order as TradeOrder;
use mop_core::volume::Volume;
use mop_esi::error::EsiError;
use mop_esi::http::Http;
use mop_esi::layer::Layer;
use mop_market::book::{self, StationRef};
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse, FuzzworkMarket, Side, Stat, SummaryRow};
use mop_market::history::{History, HistoryDay};
use mop_sde::RouteKind;
use mop_sde::Sde;
use mop_sde::map::StarMap;
use mop_store::hubs::{BuyStyle, Hub, PriceMode};

use crate::build::buy_list::too_soon_notice;
use crate::markets::books::{self, Book, BookDetail};
use crate::markets::inputs::FeeProfile;
use crate::markets::week_sales::{self, WeekSales};
use crate::session::{EveAccess, lock_eve, while_player_waits};

/// One end of the trade as the player picked it: a station or a player structure, by id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub from: i64,
    pub to: i64,
    pub buy_style: BuyStyle,
    pub price_mode: PriceMode,
    pub cargo: Volume,
    pub budget: Option<Money>,
    pub fees: FeeProfile,
    pub top_n: usize,
    pub hidden: BTreeSet<TypeId>,
    pub stock: BTreeSet<TypeId>,
    /// The characters to try at a structure, in order.
    pub characters: Vec<u64>,
    /// The saved hub the update is for; `None` for an unsaved pair.
    pub hub: Option<Hub>,
    /// The fewest units the destination region must sell a day for an item to be picked.
    pub min_sold_per_day: u32,
    /// The destination region's week of sales when the saved history holds it; otherwise the run
    /// downloads it.
    pub week_sales: Option<WeekSales>,
    pub now: i64,
    pub data_dir: PathBuf,
}

/// The clients one run shares with the app.
pub struct Clients {
    pub markets: Arc<Mutex<Option<Markets>>>,
    pub bytes: Arc<dyn BytesHttp + Send + Sync>,
    pub http: Arc<dyn Http + Send + Sync>,
    pub eve: Arc<Mutex<Box<dyn EveAccess>>>,
}

/// One item's raw orders and history, for saving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub type_id: TypeId,
    pub fetched_at: i64,
    pub source: Vec<book::Order>,
    pub destination: Vec<book::Order>,
    pub days: Vec<HistoryDay>,
    pub source_days: Vec<HistoryDay>,
}

/// What one run computes for the page and the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    pub books: Vec<Book>,
    pub details: BTreeMap<TypeId, BookDetail>,
    pub items: Vec<Fetched>,
    /// Items whose order book or history failed this run; they keep their earlier saved data.
    pub skipped: Vec<TypeId>,
    pub from: StationRef,
    pub to: StationRef,
    pub prices_at: Option<i64>,
    pub note: Option<String>,
}

/// The client the two Fuzzwork markets read through. A local wrapper lets an `Arc` implement the
/// feed trait, so the job and the page can share one client.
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
pub struct Markets {
    bytes: Arc<dyn BytesHttp + Send + Sync>,
    from_region: u32,
    to_region: u32,
    from: FuzzworkMarket<Feed>,
    to: FuzzworkMarket<Feed>,
    /// The last downloaded week of sales, with its region and the day it was read.
    week: Option<(u32, i64, WeekSales)>,
}

impl Markets {
    pub(crate) fn new(bytes: Arc<dyn BytesHttp + Send + Sync>, from: u32, to: u32) -> Self {
        Self {
            from_region: from,
            to_region: to,
            from: FuzzworkMarket::new(Feed(Arc::clone(&bytes)), from),
            to: FuzzworkMarket::new(Feed(Arc::clone(&bytes)), to),
            bytes,
            week: None,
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

#[derive(Clone, Copy)]
struct Place {
    station: StationRef,
    /// The structure id and the character that answered for it in step 1.
    structure: Option<(i64, u64)>,
}

/// One side of a summary file, by item.
type Rows = BTreeMap<TypeId, SummaryRow>;

/// The summary rows and time one run needs.
struct Summary {
    from_sell: Rows,
    from_buy: Rows,
    to_buy: Rows,
    to_sell: Rows,
    prices_at: Option<i64>,
    note: Option<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs one hub update and returns its answer, or the sentence the player reads.
/// Only the player's `Update` starts one, and a structure's prices need a login.
pub fn run(request: &Request, clients: &Clients) -> Result<Done, String> {
    while_player_waits(&clients.eve, || run_update(request, clients))
}

fn run_update(request: &Request, clients: &Clients) -> Result<Done, String> {
    let sde = Sde::open(&request.data_dir.join("sde.sqlite"))
        .map_err(|error| format!("Could not open the game data: {error}"))?;
    let star = sde
        .star_map()
        .map_err(|error| format!("Could not read the map: {error}"))?;
    let from = resolve_place(request, &sde, clients, request.from)?;
    let to = resolve_place(request, &sde, clients, request.to)?;
    let structures = read_structures(request, clients, &from, &to)?;
    let summary = refresh(request, clients, from.station.region, to.station.region)?;
    let from_quotes = quotes_for(&from, &structures)?;
    let to_quotes = quotes_for(&to, &structures)?;
    let sales = week_sales(request, clients, to.station.region);
    let ranked = rank(
        request,
        &sde,
        &summary,
        sales.as_ref(),
        from_quotes.as_ref(),
        to_quotes.as_ref(),
    );
    let fetched = fetch_books(request, clients, &star, &from, &to, &structures, ranked)?;
    Ok(Done {
        books: fetched.books,
        details: fetched.details,
        items: fetched.items,
        skipped: fetched.skipped,
        from: from.station,
        to: to.station,
        prices_at: summary.prices_at,
        note: summary.note,
    })
}

/// Resolves one end: a station from the game data, or a structure through the hub's characters.
fn resolve_place(
    request: &Request,
    sde: &Sde,
    clients: &Clients,
    id: i64,
) -> Result<Place, String> {
    let station = sde
        .station(id)
        .map_err(|error| format!("Could not read the station: {error}"))?;
    if station.is_some() {
        let reference = books::station_ref(sde, id)?;
        return Ok(Place {
            station: reference,
            structure: None,
        });
    }
    let mut last_error = None;
    for &character in &request.characters {
        let answer = {
            let mut eve = lock_eve(&clients.eve);
            eve.structure_info(character, id, request.now)
        };
        match answer {
            Ok(Some(info)) => {
                let system = sde
                    .system(info.system_id)
                    .map_err(|error| format!("Could not read the system: {error}"))?
                    .ok_or_else(|| "The structure's system is not in the game data.".to_owned())?;
                let reference = StationRef {
                    id: u64::try_from(id).map_err(|_outside| {
                        "A structure id is outside the supported range.".to_owned()
                    })?,
                    system: info.system_id,
                    region: system.region_id,
                };
                return Ok(Place {
                    station: reference,
                    structure: Some((id, character)),
                });
            }
            Ok(None) => {}
            Err(error) => last_error = Some(error.to_string()),
        }
    }
    if let Some(error) = last_error {
        return Err(error);
    }
    Err(format!(
        "None of this hub's characters can dock at structure {id}."
    ))
}

/// Reads each structure end's whole book once for this run.
fn read_structures(
    request: &Request,
    clients: &Clients,
    from: &Place,
    to: &Place,
) -> Result<BTreeMap<i64, Vec<book::Order>>, String> {
    let mut books = BTreeMap::new();
    for place in [from, to] {
        let Some((id, answered_by)) = place.structure else {
            continue;
        };
        if books.contains_key(&id) {
            continue;
        }
        let orders = read_structure_book(request, clients, id, place.station.system, answered_by)?;
        books.insert(id, orders);
    }
    Ok(books)
}

/// Reads one structure's whole book, trying the character that answered first and then the rest.
fn read_structure_book(
    request: &Request,
    clients: &Clients,
    id: i64,
    system: u32,
    answered_by: u64,
) -> Result<Vec<book::Order>, String> {
    let structure_id = u64::try_from(id)
        .map_err(|_outside| "A structure id is outside the supported range.".to_owned())?;
    let mut characters = Vec::with_capacity(request.characters.len());
    characters.push(answered_by);
    for &character in &request.characters {
        if character != answered_by {
            characters.push(character);
        }
    }
    let mut last_error = None;
    for character in characters {
        let answer = {
            let mut eve = lock_eve(&clients.eve);
            eve.structure_orders(character, structure_id, system, request.now)
        };
        match answer {
            Ok(Some(orders)) => return Ok(orders),
            Ok(None) => {}
            Err(error) => last_error = Some(error.to_string()),
        }
    }
    if let Some(error) = last_error {
        return Err(error);
    }
    Err(format!(
        "None of this hub's characters can dock at structure {id}."
    ))
}

/// Refreshes both summary regions and takes the rows the ranking needs.
fn refresh(
    request: &Request,
    clients: &Clients,
    from_region: u32,
    to_region: u32,
) -> Result<Summary, String> {
    let mut markets = lock(&clients.markets);
    if let Some(held) = markets.as_mut() {
        held.set_region(from_region, to_region);
    } else {
        *markets = Some(Markets::new(
            Arc::clone(&clients.bytes),
            from_region,
            to_region,
        ));
    }
    let Some(held) = markets.as_mut() else {
        return Err("The market prices are not ready.".to_owned());
    };
    let from = held
        .from
        .refresh(request.now)
        .map_err(|error| format!("Could not get the source prices: {error}"))?;
    let to = held
        .to
        .refresh(request.now)
        .map_err(|error| format!("Could not get the destination prices: {error}"))?;
    let published = [held.from.published_at(), held.to.published_at()]
        .into_iter()
        .flatten()
        .min();
    let note = [from, to]
        .into_iter()
        .find_map(|refresh| too_soon_notice(true, &refresh, published, request.now));
    Ok(Summary {
        from_sell: rows_of(held.from.rows(), Side::Sell),
        from_buy: rows_of(held.from.rows(), Side::Buy),
        to_buy: rows_of(held.to.rows(), Side::Buy),
        to_sell: rows_of(held.to.rows(), Side::Sell),
        prices_at: published,
        note,
    })
}

/// The destination region's week of sales: the saved one, else this run's download, kept for the
/// rest of the day. `None` when neither can be had; the prices alone rank the items then.
fn week_sales(request: &Request, clients: &Clients, region: u32) -> Option<WeekSales> {
    if let Some(held) = &request.week_sales {
        return Some(held.clone());
    }
    let today = request.now.checked_div(86_400)?;
    if let Some(markets) = lock(&clients.markets).as_ref()
        && let Some((held_region, day, sales)) = &markets.week
        && (*held_region, *day) == (region, today)
    {
        return Some(sales.clone());
    }
    let sales = week_sales::download(&clients.bytes, region, request.now)?;
    if let Some(markets) = lock(&clients.markets).as_mut() {
        markets.week = Some((region, today, sales.clone()));
    }
    Some(sales)
}

fn rows_of<'a>(rows: impl Iterator<Item = (TypeId, Side, &'a SummaryRow)>, side: Side) -> Rows {
    rows.filter(|(_, held_side, _)| *held_side == side)
        .map(|(type_id, _, row)| (type_id, row.clone()))
        .collect()
}

/// One side's prices at a structure: the best price and the total units behind it.
#[derive(Debug, Clone, Copy, Default)]
struct StructureQuote {
    best_sell: Option<Money>,
    sell_units: u64,
    best_buy: Option<Money>,
    buy_units: u64,
}

/// The per-item prices at one structure end.
fn quotes_for(
    place: &Place,
    structures: &BTreeMap<i64, Vec<book::Order>>,
) -> Result<Option<BTreeMap<TypeId, StructureQuote>>, String> {
    let Some((id, _)) = place.structure else {
        return Ok(None);
    };
    let Some(orders) = structures.get(&id) else {
        return Ok(None);
    };
    Ok(Some(structure_quotes(orders)?))
}

fn structure_quotes(orders: &[book::Order]) -> Result<BTreeMap<TypeId, StructureQuote>, String> {
    let mut quotes: BTreeMap<TypeId, StructureQuote> = BTreeMap::new();
    for order in orders {
        let quote = quotes.entry(order.type_id).or_default();
        if order.is_buy {
            quote.best_buy = Some(match quote.best_buy {
                Some(price) if price >= order.price => price,
                _ => order.price,
            });
            quote.buy_units = quote
                .buy_units
                .checked_add(order.volume_remain)
                .ok_or_else(units_overflow)?;
        } else {
            quote.best_sell = Some(match quote.best_sell {
                Some(price) if price <= order.price => price,
                _ => order.price,
            });
            quote.sell_units = quote
                .sell_units
                .checked_add(order.volume_remain)
                .ok_or_else(units_overflow)?;
        }
    }
    Ok(quotes)
}

fn units_overflow() -> String {
    "The structure order book has more units than the supported range.".to_owned()
}

/// One source price and the units behind it.
#[derive(Clone, Copy)]
struct SourcePrices {
    price: Money,
    units: u64,
}

/// One destination's buy order and best sell price.
#[derive(Clone, Copy)]
struct DestinationPrices {
    buy: Option<TradeOrder>,
    best_ask: Option<Money>,
}

/// Ranks the items to fetch: profitable ones that sell at the destination, by the better of both
/// ways' profit per m³, then the stock list.
fn rank(
    request: &Request,
    sde: &Sde,
    summary: &Summary,
    sales: Option<&WeekSales>,
    from_quotes: Option<&BTreeMap<TypeId, StructureQuote>>,
    to_quotes: Option<&BTreeMap<TypeId, StructureQuote>>,
) -> Vec<(TypeId, Volume)> {
    let hub = request.hub.as_ref();
    let buy_fee = books::buy_broker(hub, request.from, request.fees.buy_settings());
    let list_fee = books::sell_broker(hub, request.to, request.fees.sell_settings());
    let tax = books::sales_rate(request.fees.sell_settings());
    let mut found: Vec<(TypeId, Money, Volume)> = Vec::new();
    for type_id in source_candidates(request, summary, from_quotes) {
        if sales.is_some_and(|week| !week.sells(type_id, request.min_sold_per_day)) {
            continue;
        }
        let Some(volume) = volume_of(sde, type_id) else {
            continue;
        };
        let Some(source) = source_prices(request, summary, from_quotes, type_id) else {
            continue;
        };
        // One unit over the hub's ISK per item means none to buy, so it takes no place.
        if hub.is_some_and(|hub| source.price > hub.max_per_item) {
            continue;
        }
        let Some(destination) = destination_prices(summary, to_quotes, type_id) else {
            continue;
        };
        let mut best: Option<Money> = None;
        for hub_price in [HubPrice::SellNow, HubPrice::List] {
            let Some(row) = price_row(
                request,
                type_id,
                volume,
                source,
                destination,
                buy_fee,
                list_fee,
                tax,
                hub_price,
            ) else {
                continue;
            };
            if row.units == 0 || row.run_profit <= Money::ZERO {
                continue;
            }
            best = Some(match best {
                Some(held) if held >= row.profit_per_m3 => held,
                _ => row.profit_per_m3,
            });
        }
        let Some(profit_per_m3) = best else {
            continue;
        };
        found.push((type_id, profit_per_m3, volume));
    }
    found.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    found.retain(|(type_id, _, _)| !request.hidden.contains(type_id));
    found.truncate(request.top_n);
    let mut ranked: Vec<(TypeId, Volume)> = found
        .into_iter()
        .map(|(type_id, _, volume)| (type_id, volume))
        .collect();
    for &type_id in &request.stock {
        if ranked.iter().any(|(held, _)| *held == type_id) {
            continue;
        }
        let Some(volume) = volume_of(sde, type_id) else {
            continue;
        };
        ranked.push((type_id, volume));
    }
    ranked
}

fn source_candidates(
    request: &Request,
    summary: &Summary,
    from_quotes: Option<&BTreeMap<TypeId, StructureQuote>>,
) -> Vec<TypeId> {
    let Some(quotes) = from_quotes else {
        return match request.buy_style {
            BuyStyle::SellOrders => summary.from_sell.keys().copied().collect(),
            BuyStyle::BuyOrder => summary.from_buy.keys().copied().collect(),
        };
    };
    quotes
        .iter()
        .filter_map(|(&type_id, quote)| {
            let present = match request.buy_style {
                BuyStyle::SellOrders => quote.best_sell.is_some(),
                BuyStyle::BuyOrder => quote.best_buy.is_some(),
            };
            present.then_some(type_id)
        })
        .collect()
}

fn source_prices(
    request: &Request,
    summary: &Summary,
    from_quotes: Option<&BTreeMap<TypeId, StructureQuote>>,
    type_id: TypeId,
) -> Option<SourcePrices> {
    let fill_days = request.hub.as_ref().and_then(|hub| hub.fill_days);
    if let Some(quotes) = from_quotes {
        let quote = quotes.get(&type_id)?;
        return match request.buy_style {
            BuyStyle::SellOrders => Some(SourcePrices {
                price: quote.best_sell?,
                units: quote.sell_units,
            }),
            BuyStyle::BuyOrder => Some(SourcePrices {
                price: quote.best_buy?,
                units: books::fill_units(Some(quote.buy_units), fill_days)?,
            }),
        };
    }
    match request.buy_style {
        BuyStyle::SellOrders => {
            let row = summary.from_sell.get(&type_id)?;
            Some(SourcePrices {
                price: row.price(Side::Sell, Stat::FivePercent),
                units: row.volume,
            })
        }
        BuyStyle::BuyOrder => {
            let row = summary.from_buy.get(&type_id)?;
            Some(SourcePrices {
                price: row.price(Side::Buy, Stat::Best),
                units: books::fill_units(Some(row.volume), fill_days)?,
            })
        }
    }
}

fn destination_prices(
    summary: &Summary,
    to_quotes: Option<&BTreeMap<TypeId, StructureQuote>>,
    type_id: TypeId,
) -> Option<DestinationPrices> {
    let destination = if let Some(quotes) = to_quotes {
        let quote = quotes.get(&type_id)?;
        DestinationPrices {
            buy: quote.best_buy.map(|price| TradeOrder {
                price,
                units: quote.buy_units,
            }),
            best_ask: quote.best_sell,
        }
    } else {
        let buy = summary.to_buy.get(&type_id).map(|row| TradeOrder {
            price: row.price(Side::Buy, Stat::FivePercent),
            units: row.volume,
        });
        let best_ask = summary
            .to_sell
            .get(&type_id)
            .map(|row| row.price(Side::Sell, Stat::Best));
        DestinationPrices { buy, best_ask }
    };
    (destination.buy.is_some() || destination.best_ask.is_some()).then_some(destination)
}

#[expect(
    clippy::too_many_arguments,
    reason = "one row's prices come from the request, the item, both ends and the fee settings"
)]
fn price_row(
    request: &Request,
    type_id: TypeId,
    volume: Volume,
    source: SourcePrices,
    destination: DestinationPrices,
    buy_fee: BrokerFee,
    list_fee: BrokerFee,
    tax: Rate,
    hub_price: HubPrice,
) -> Option<mop_core::trade_route::RouteRow> {
    let sell_orders = [TradeOrder {
        price: source.price,
        units: source.units,
    }];
    let source = match request.buy_style {
        BuyStyle::SellOrders => Source::SellOrders(&sell_orders),
        BuyStyle::BuyOrder => Source::BuyOrder {
            best_bid: source.price,
            units: source.units,
            fee: buy_fee,
        },
    };
    let hub_buy_orders: Vec<TradeOrder> = destination.buy.into_iter().collect();
    let input = ExploreInput {
        type_id,
        source,
        hub_buy_orders: &hub_buy_orders,
        hub_best_ask: destination.best_ask,
        unit_volume: volume,
        cargo: request.cargo,
        budget: request.budget,
        hub_price,
        list_fee,
        tax,
        min_margin: Rate::from_ppm(0),
        jumps: 0,
        freight: None,
    };
    explore::price(&input).ok()
}

fn volume_of(sde: &Sde, type_id: TypeId) -> Option<Volume> {
    match sde.item(type_id) {
        Ok(Some(item)) => item.haul_volume(),
        _ => None,
    }
}

/// What one item batch computes: the books, the extra details and the raw data to save.
struct FetchedBooks {
    books: Vec<Book>,
    details: BTreeMap<TypeId, BookDetail>,
    items: Vec<Fetched>,
    skipped: Vec<TypeId>,
}

/// How many items in a row may fail before the app treats EVE as down and stops asking.
const FAILED_ITEMS_TO_STOP: usize = 5;

/// One item's orders and history as fetched for this run.
struct ItemData {
    source: Vec<book::Order>,
    destination: Vec<book::Order>,
    days: Vec<HistoryDay>,
    source_days: Vec<HistoryDay>,
}

/// Why one item's fetch failed: skip it, or stop the whole update because EVE asked us to.
enum FetchFailure {
    Skipped(String),
    Stopped(String),
}

/// Fetches each ranked item's books and history, builds its book and detail, and keeps the raw data.
fn fetch_books(
    request: &Request,
    clients: &Clients,
    star: &StarMap,
    from: &Place,
    to: &Place,
    structures: &BTreeMap<i64, Vec<book::Order>>,
    ranked: Vec<(TypeId, Volume)>,
) -> Result<FetchedBooks, String> {
    let mut layer = Layer::open(&request.data_dir.join("esi"), &*clients.http)
        .map_err(|error| format!("Could not open the market books: {error}"))?;
    let today = request
        .now
        .checked_div(86_400)
        .ok_or_else(|| "The clock is outside the supported range.".to_owned())?;
    let from_orders = structure_orders_for(from, structures);
    let to_orders = structure_orders_for(to, structures);
    let mut books = Vec::with_capacity(ranked.len());
    let mut details = BTreeMap::new();
    let mut items = Vec::with_capacity(ranked.len());
    let mut skipped = Vec::new();
    let mut failed_in_a_row: usize = 0;
    let mut last_failure = None;
    for (type_id, volume) in ranked {
        let item = match fetch_item(
            &mut layer,
            request,
            from,
            to,
            from_orders,
            to_orders,
            type_id,
        ) {
            Ok(item) => {
                failed_in_a_row = 0;
                item
            }
            Err(FetchFailure::Stopped(message)) => return Err(message),
            Err(FetchFailure::Skipped(message)) => {
                skipped.push(type_id);
                let Some(failures) = failed_in_a_row.checked_add(1) else {
                    return Err(message);
                };
                failed_in_a_row = failures;
                if failed_in_a_row >= FAILED_ITEMS_TO_STOP {
                    return Err(message);
                }
                last_failure = Some(message);
                continue;
            }
        };
        let ItemData {
            source,
            destination,
            days,
            source_days,
        } = item;
        let book = books::book_of(
            type_id,
            request.now,
            volume,
            &source,
            &destination,
            from.station,
            to.station,
            star,
            &days,
            &source_days,
        );
        let serving = book::serving_orders(&destination, to.station, to.station.region, |a, b| {
            jumps_between(star, a, b)
        });
        let selling: Vec<&book::Order> =
            serving.into_iter().filter(|order| !order.is_buy).collect();
        // ESI's history reaches back more than a year.
        let full = today
            .checked_sub(books::Period::Quarter.days())
            .zip(today.checked_sub(1));
        let detail = books::book_detail(&selling, &days, &source_days, today, full);
        details.insert(type_id, detail);
        books.push(book);
        items.push(Fetched {
            type_id,
            fetched_at: request.now,
            source,
            destination,
            days,
            source_days,
        });
    }
    // A short list can fail whole without five failures in a row; that is a failed update too.
    if let Some(message) = last_failure
        && items.is_empty()
    {
        return Err(message);
    }
    Ok(FetchedBooks {
        books,
        details,
        items,
        skipped,
    })
}

/// Fetches one item's orders and history, keeping the request order the app has always used.
fn fetch_item(
    layer: &mut Layer<'_>,
    request: &Request,
    from: &Place,
    to: &Place,
    from_orders: Option<&[book::Order]>,
    to_orders: Option<&[book::Order]>,
    type_id: TypeId,
) -> Result<ItemData, FetchFailure> {
    if from.station.region == to.station.region {
        let mut orders = region_orders(layer, request.now, from.station.region, type_id)
            .map_err(|error| order_failure("Could not read the source order book", &error))?;
        add_structure_orders(&mut orders, from_orders, type_id);
        add_structure_orders(&mut orders, to_orders, type_id);
        let history = History::new(from.station.region)
            .fetch(layer, request.now, type_id)
            .map_err(|error| history_failure("Could not read the sales history", &error))?;
        return Ok(ItemData {
            destination: orders.clone(),
            source: orders,
            source_days: history.clone(),
            days: history,
        });
    }
    let mut source = region_orders(layer, request.now, from.station.region, type_id)
        .map_err(|error| order_failure("Could not read the source order book", &error))?;
    add_structure_orders(&mut source, from_orders, type_id);
    let mut destination = region_orders(layer, request.now, to.station.region, type_id)
        .map_err(|error| order_failure("Could not read the destination order book", &error))?;
    add_structure_orders(&mut destination, to_orders, type_id);
    let days = History::new(to.station.region)
        .fetch(layer, request.now, type_id)
        .map_err(|error| history_failure("Could not read the sales history", &error))?;
    let source_days = History::new(from.station.region)
        .fetch(layer, request.now, type_id)
        .map_err(|error| history_failure("Could not read the sales history", &error))?;
    Ok(ItemData {
        source,
        destination,
        days,
        source_days,
    })
}

/// Whether an ESI answer means asking for more items would only fail too.
fn stops_item_requests(error: &EsiError) -> bool {
    matches!(
        error,
        EsiError::ErrorLimited { .. }
            | EsiError::RateLimited { .. }
            | EsiError::Forbidden { .. }
            | EsiError::LoginExpired
    )
}

fn order_failure(context: &str, error: &EsiError) -> FetchFailure {
    let message = format!("{context}: {error}");
    if stops_item_requests(error) {
        FetchFailure::Stopped(message)
    } else {
        FetchFailure::Skipped(message)
    }
}

fn history_failure(context: &str, error: &MarketError) -> FetchFailure {
    let message = format!("{context}: {error}");
    let stop = match error {
        MarketError::RateLimited { .. } => true,
        MarketError::Http { status } => *status == 401 || *status == 403,
        MarketError::Network(_)
        | MarketError::Json(_)
        | MarketError::BadPrice { .. }
        | MarketError::BadRange { .. }
        | MarketError::BadHeader { .. }
        | MarketError::Overflow
        | MarketError::Gzip(_)
        | MarketError::Bzip2(_)
        | MarketError::BadRow { .. }
        | MarketError::TooLarge
        | MarketError::SummaryRule => false,
    };
    if stop {
        FetchFailure::Stopped(message)
    } else {
        FetchFailure::Skipped(message)
    }
}

fn region_orders(
    layer: &mut Layer<'_>,
    now: i64,
    region: u32,
    type_id: TypeId,
) -> Result<Vec<book::Order>, EsiError> {
    book::fetch_orders(layer, now, region, type_id).map(|fetched| fetched.orders)
}

fn structure_orders_for<'a>(
    place: &Place,
    structures: &'a BTreeMap<i64, Vec<book::Order>>,
) -> Option<&'a [book::Order]> {
    let (id, _) = place.structure?;
    structures.get(&id).map(Vec::as_slice)
}

/// Appends the item's structure orders to the region's, skipping order ids already there.
fn add_structure_orders(
    target: &mut Vec<book::Order>,
    extra: Option<&[book::Order]>,
    type_id: TypeId,
) {
    let Some(extra) = extra else {
        return;
    };
    let mut seen: BTreeSet<u64> = target.iter().map(|order| order.order_id).collect();
    for order in extra.iter().filter(|order| order.type_id == type_id) {
        if seen.insert(order.order_id) {
            target.push(order.clone());
        }
    }
}

/// Gate jumps between two systems on the shortest route, when the map knows both.
fn jumps_between(star: &StarMap, from: u32, to: u32) -> Option<u32> {
    star.jumps(from, to, RouteKind::Shortest).ok().flatten()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::volume::Volume;
    use mop_esi::character_data::{CharacterData, Kind, Refreshed};
    use mop_esi::characters::Character;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::import;
    use mop_store::FeeSettings;
    use mop_store::hubs::{BuyStyle, PriceMode};
    use rusqlite::{Connection, params};
    use tempfile::TempDir;

    use super::*;
    use crate::session::eve::StructureInfo;
    use crate::session::{EveAccess, PendingLogin};

    const NOW: i64 = 1_000_000;
    const AT_NOW: &str = "Mon, 12 Jan 1970 13:46:40 GMT";
    const JITA: i64 = 60_003_760;
    const AMARR: i64 = 60_008_494;
    const STRUCTURE: i64 = 1_035_466_617_946;
    const FORGE: u32 = 10_000_002;
    const DOMAIN: u32 = 10_000_043;
    const JITA_SYSTEM: u32 = 30_000_142;
    const AMARR_SYSTEM: u32 = 30_002_187;
    const TRITANIUM: u32 = 34;
    const PYERITE: u32 = 35;
    const MEXALLON: u32 = 36;
    const ISOGEN: u32 = 37;
    const HISTORY: &str = r#"[{"average":4.5,"date":"1970-01-12","highest":5.0,"lowest":4.0,"order_count":2,"volume":1000}]"#;

    type MarketBodies = BTreeMap<(u32, u32), String>;
    type OrderAnswers = BTreeMap<(u64, u64), Result<Option<Vec<book::Order>>, String>>;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn id_u64(id: i64) -> u64 {
        u64::try_from(id).expect("a positive id")
    }

    struct Env {
        _dir: TempDir,
        data: PathBuf,
    }

    fn env() -> Env {
        let dir = TempDir::new().expect("a temporary directory");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("esi")).expect("the esi folder");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        import(&fixture, &data.join("sde.sqlite")).expect("the fixture imports");
        let db = Connection::open(data.join("sde.sqlite")).expect("the game data opens");
        db.execute(
            "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
            params![10_000_043_i64, "Domain"],
        )
        .expect("the region is named");
        db.execute(
            "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                30_002_187_i64,
                "Amarr",
                "amarr",
                10_000_043_i64,
                1_000_000_i32
            ],
        )
        .expect("the system is named");
        db.execute(
            "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
            params![
                60_008_494_i64,
                "Amarr VIII (FromOris) - Emperor Family Academy",
                30_002_187_i64
            ],
        )
        .expect("the station is named");
        drop(db);
        Env { _dir: dir, data }
    }

    fn summary(rows: &[&str]) -> String {
        let mut text = "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet"
            .to_owned();
        for row in rows {
            text.push('\n');
            text.push_str(row);
        }
        text
    }

    #[derive(Clone)]
    struct SummaryFeed {
        body: Arc<Vec<u8>>,
        calls: Arc<Mutex<usize>>,
    }

    impl SummaryFeed {
        fn new(text: &str) -> Self {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(text.as_bytes())
                .expect("the summary is written");
            let body = encoder.finish().expect("the summary is zipped");
            Self {
                body: Arc::new(body),
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> usize {
            *locked(&self.calls)
        }
    }

    impl BytesHttp for SummaryFeed {
        fn get_bytes(&self, _url: &str, _etag: Option<&str>) -> Result<BytesResponse, MarketError> {
            *locked(&self.calls) += 1;
            Ok(BytesResponse {
                status: 200,
                etag: Some("\"1\"".to_owned()),
                last_modified: Some(AT_NOW.to_owned()),
                retry_after: None,
                body: self.body.as_ref().clone(),
            })
        }
    }

    #[derive(Clone)]
    struct EsiFake {
        calls: Arc<Mutex<Vec<String>>>,
        orders: Arc<MarketBodies>,
        histories: Arc<MarketBodies>,
    }

    impl EsiFake {
        fn new(orders: MarketBodies, histories: MarketBodies) -> Self {
            Self {
                calls: Arc::default(),
                orders: Arc::new(orders),
                histories: Arc::new(histories),
            }
        }

        fn calls(&self) -> Vec<String> {
            locked(&self.calls).clone()
        }
    }

    fn market_key(url: &str) -> (u32, u32) {
        let region = url
            .split("/markets/")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .and_then(|text| text.parse::<u32>().ok())
            .expect("a region in the URL");
        let type_id = url
            .split("type_id=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .and_then(|text| text.parse::<u32>().ok())
            .expect("a type id in the URL");
        (region, type_id)
    }

    impl Http for EsiFake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.url.clone());
            let key = market_key(&request.url);
            let source = if request.url.contains("/history/") {
                &self.histories
            } else {
                &self.orders
            };
            let body = source
                .get(&key)
                .ok_or_else(|| EsiError::Network(format!("unexpected request {}", request.url)))?
                .clone();
            Ok(HttpResponse {
                status: 200,
                headers: vec![("last-modified".to_owned(), AT_NOW.to_owned())],
                body: body.into_bytes(),
            })
        }
    }

    #[derive(Default)]
    struct EveState {
        infos: BTreeMap<(u64, i64), Result<Option<StructureInfo>, String>>,
        orders: OrderAnswers,
        info_calls: Vec<(u64, i64)>,
        order_calls: Vec<(u64, u64, u32)>,
        may_ask: bool,
        /// Whether the keychain could ask at each structure call.
        could_ask: Vec<bool>,
    }

    #[derive(Clone, Default)]
    struct EveFake {
        state: Arc<Mutex<EveState>>,
    }

    impl EveFake {
        fn set_info(
            &self,
            character: u64,
            structure: i64,
            answer: Result<Option<StructureInfo>, String>,
        ) {
            locked(&self.state)
                .infos
                .insert((character, structure), answer);
        }

        fn set_orders(
            &self,
            character: u64,
            structure: u64,
            answer: Result<Option<Vec<book::Order>>, String>,
        ) {
            locked(&self.state)
                .orders
                .insert((character, structure), answer);
        }

        fn info_calls(&self) -> Vec<(u64, i64)> {
            locked(&self.state).info_calls.clone()
        }

        fn order_calls(&self) -> Vec<(u64, u64, u32)> {
            locked(&self.state).order_calls.clone()
        }
    }

    impl EveAccess for EveFake {
        fn characters(&self) -> Vec<Character> {
            Vec::new()
        }

        fn begin_login(&mut self) -> Result<PendingLogin, String> {
            Err("no login in tests".to_owned())
        }

        fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
            Err(EsiError::Cancelled)
        }

        fn refresh_all(
            &mut self,
            _data: &mut CharacterData,
            _now: i64,
        ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
            Vec::new()
        }

        fn let_keychain_ask(&mut self, may: bool) {
            locked(&self.state).may_ask = may;
        }

        fn structure_info(
            &mut self,
            character_id: u64,
            structure_id: i64,
            _now: i64,
        ) -> Result<Option<StructureInfo>, EsiError> {
            let mut state = locked(&self.state);
            state.info_calls.push((character_id, structure_id));
            let may_ask = state.may_ask;
            state.could_ask.push(may_ask);
            state
                .infos
                .get(&(character_id, structure_id))
                .cloned()
                .unwrap_or(Ok(None))
                .map_err(EsiError::Network)
        }

        fn structure_orders(
            &mut self,
            character_id: u64,
            structure_id: u64,
            system: u32,
            _now: i64,
        ) -> Result<Option<Vec<book::Order>>, EsiError> {
            let mut state = locked(&self.state);
            state.order_calls.push((character_id, structure_id, system));
            let may_ask = state.may_ask;
            state.could_ask.push(may_ask);
            state
                .orders
                .get(&(character_id, structure_id))
                .cloned()
                .unwrap_or(Ok(None))
                .map_err(EsiError::Network)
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

    fn esi_order(
        order_id: u64,
        type_id: u32,
        location_id: u64,
        system_id: u32,
        is_buy: bool,
        price: &str,
        units: u64,
    ) -> String {
        format!(
            r#"{{"order_id":{order_id},"type_id":{type_id},"location_id":{location_id},"system_id":{system_id},"is_buy_order":{is_buy},"price":{price},"volume_remain":{units},"range":"station"}}"#
        )
    }

    fn raw_order(
        order_id: u64,
        type_id: u32,
        location_id: u64,
        system_id: u32,
        is_buy: bool,
        price: &str,
        units: u64,
    ) -> book::Order {
        book::Order {
            order_id,
            type_id,
            location_id,
            system_id,
            is_buy,
            price: Money::parse_isk(price).expect("a price"),
            volume_remain: units,
            range: book::Range::Station,
        }
    }

    fn json_list(orders: &[String]) -> String {
        format!("[{}]", orders.join(","))
    }

    /// A summary where each item is profitable on both ends with the same margin.
    fn profitable_summary(types: &[u32]) -> String {
        let mut rows = Vec::new();
        for &type_id in types {
            rows.push(format!(
                "10000002|{type_id}|false,4.00,4.10,3.90,0.0,4.00,100000,3,4.00,1"
            ));
            rows.push(format!(
                "10000043|{type_id}|true,5.00,5.10,4.90,0.0,5.00,100000,2,5.00,1"
            ));
        }
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        summary(&rows)
    }

    /// An HTTP fake that answers every request with one status and headers.
    #[derive(Clone)]
    struct StatusHttp {
        status: u16,
        headers: Vec<(String, String)>,
        calls: Arc<Mutex<usize>>,
    }

    impl StatusHttp {
        fn new(status: u16, headers: &[(&str, &str)]) -> Self {
            Self {
                status,
                headers: headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect(),
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> usize {
            *locked(&self.calls)
        }
    }

    impl Http for StatusHttp {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            *locked(&self.calls) += 1;
            Ok(HttpResponse {
                status: self.status,
                headers: self.headers.clone(),
                body: Vec::new(),
            })
        }
    }

    fn station_orders() -> (MarketBodies, MarketBodies) {
        let mut orders = BTreeMap::new();
        let mut histories = BTreeMap::new();
        for type_id in [TRITANIUM, PYERITE, MEXALLON, ISOGEN] {
            orders.insert(
                (FORGE, type_id),
                json_list(&[esi_order(
                    100 + u64::from(type_id),
                    type_id,
                    id_u64(JITA),
                    JITA_SYSTEM,
                    false,
                    "4.00",
                    100_000,
                )]),
            );
            orders.insert(
                (DOMAIN, type_id),
                json_list(&[esi_order(
                    200 + u64::from(type_id),
                    type_id,
                    id_u64(AMARR),
                    AMARR_SYSTEM,
                    true,
                    "5.00",
                    100_000,
                )]),
            );
            histories.insert((FORGE, type_id), HISTORY.to_owned());
            histories.insert((DOMAIN, type_id), HISTORY.to_owned());
        }
        (orders, histories)
    }

    fn request(env: &Env, from: i64, to: i64) -> Request {
        Request {
            from,
            to,
            buy_style: BuyStyle::SellOrders,
            price_mode: PriceMode::SellNow,
            cargo: Volume::from_ten_thousandths(10_000_000),
            budget: None,
            fees: FeeProfile::from_settings(FeeSettings::default()),
            top_n: 50,
            hidden: BTreeSet::new(),
            stock: BTreeSet::new(),
            characters: Vec::new(),
            hub: None,
            min_sold_per_day: 5,
            week_sales: Some(WeekSales {
                days: 7,
                units: [TRITANIUM, PYERITE, MEXALLON, ISOGEN]
                    .map(|type_id| (type_id, 7_000))
                    .into(),
            }),
            now: NOW,
            data_dir: env.data.clone(),
        }
    }

    fn clients(summary_text: &str, esi: &EsiFake, eve: &EveFake) -> (Clients, SummaryFeed) {
        let feed = SummaryFeed::new(summary_text);
        let clients = Clients {
            markets: Arc::new(Mutex::new(None)),
            bytes: Arc::new(feed.clone()),
            http: Arc::new(esi.clone()),
            eve: Arc::new(Mutex::new(Box::new(eve.clone()))),
        };
        (clients, feed)
    }

    fn structure_info() -> StructureInfo {
        StructureInfo {
            name: "Trade Fort".to_owned(),
            system_id: JITA_SYSTEM,
            type_id: None,
        }
    }

    #[test]
    fn one_plan_ranks_profitable_items_and_appends_unprofitable_stock() {
        let env = env();
        let summary_text = summary(&[
            "10000002|34|false,4.50,4.60,4.40,0.0,4.50,100000,3,4.50,1",
            "10000002|35|false,4.00,4.10,3.90,0.0,4.00,100000,3,4.00,1",
            "10000002|36|false,1.00,1.10,0.90,0.0,1.00,100000,3,1.00,1",
            "10000002|37|false,2.00,2.10,1.90,0.0,2.00,100000,3,2.00,1",
            "10000043|34|true,5.05,5.10,5.00,0.0,5.05,100000,2,5.05,1",
            "10000043|35|true,4.35,4.40,4.30,0.0,4.35,100000,2,4.35,1",
            "10000043|36|true,1.10,1.15,1.05,0.0,1.10,100000,2,1.10,1",
            "10000043|37|true,1.50,1.55,1.45,0.0,1.50,100000,2,1.50,1",
        ]);
        let (orders, histories) = station_orders();
        let esi = EsiFake::new(orders, histories);
        let eve = EveFake::default();
        let (clients, _feed) = clients(&summary_text, &esi, &eve);
        let mut request = request(&env, JITA, AMARR);
        request.top_n = 2;
        request.hidden = BTreeSet::from([TRITANIUM]);
        request.stock = BTreeSet::from([ISOGEN]);
        // The stock item is read even when nobody bought one all week.
        if let Some(week) = request.week_sales.as_mut() {
            week.units.remove(&ISOGEN);
        }
        let done = run(&request, &clients).expect("the run answers");
        let ids: Vec<TypeId> = done.items.iter().map(|item| item.type_id).collect();
        assert_eq!(ids, vec![PYERITE, MEXALLON, ISOGEN]);
        assert_eq!(done.books.len(), 3);
        let urls = esi.calls();
        assert_eq!(urls.len(), 12);
        assert!(
            urls.iter().all(|url| {
                let (_, type_id) = market_key(url);
                [PYERITE, MEXALLON, ISOGEN].contains(&type_id)
            }),
            "{urls:?}"
        );
        assert!(
            urls.iter().all(|url| market_key(url).1 != TRITANIUM),
            "the hidden item was never asked for: {urls:?}"
        );
    }

    #[test]
    fn an_item_nobody_buys_does_not_take_a_place_however_good_its_price() {
        let env = env();
        let summary_text = summary(&[
            "10000002|34|false,4.00,4.10,3.90,0.0,4.00,100000,3,4.00,1",
            "10000002|35|false,4.00,4.10,3.90,0.0,4.00,100000,3,4.00,1",
            "10000002|36|false,4.00,4.10,3.90,0.0,4.00,100000,3,4.00,1",
            "10000043|34|true,5.00,5.10,4.90,0.0,5.00,100000,2,5.00,1",
            "10000043|35|true,900.00,900.00,900.00,0.0,900.00,100000,2,900.00,1",
            "10000043|36|true,800.00,800.00,800.00,0.0,800.00,100000,2,800.00,1",
        ]);
        let (orders, histories) = station_orders();
        let esi = EsiFake::new(orders, histories);
        let (clients, _feed) = clients(&summary_text, &esi, &EveFake::default());
        let request = Request {
            top_n: 1,
            week_sales: Some(WeekSales {
                days: 7,
                units: BTreeMap::from([(TRITANIUM, 35), (MEXALLON, 34)]),
            }),
            ..request(&env, JITA, AMARR)
        };
        let done = run(&request, &clients).expect("the run answers");
        let ids: Vec<TypeId> = done.items.iter().map(|item| item.type_id).collect();
        assert_eq!(ids, vec![TRITANIUM]);
    }

    #[test]
    fn an_item_over_the_hubs_isk_per_item_does_not_take_a_place() {
        let env = env();
        let summary_text = summary(&[
            "10000002|34|false,4.00,4.10,3.90,0.0,4.00,100000,3,4.00,1",
            "10000002|35|false,4.01,4.10,3.90,0.0,4.01,100000,3,4.01,1",
            "10000043|34|true,5.00,5.10,4.90,0.0,5.00,100000,2,5.00,1",
            "10000043|35|true,900.00,900.00,900.00,0.0,900.00,100000,2,900.00,1",
        ]);
        let (orders, histories) = station_orders();
        let esi = EsiFake::new(orders, histories);
        let (clients, _feed) = clients(&summary_text, &esi, &EveFake::default());
        let request = Request {
            top_n: 1,
            hub: Some(Hub {
                max_per_item: Money::parse_isk("4.00").expect("a price"),
                ..Hub::default()
            }),
            ..request(&env, JITA, AMARR)
        };
        let done = run(&request, &clients).expect("the run answers");
        let ids: Vec<TypeId> = done.items.iter().map(|item| item.type_id).collect();
        assert_eq!(ids, vec![TRITANIUM]);
    }

    #[test]
    fn a_destination_structure_reads_its_book_once_and_shows_its_sell_order() {
        let env = env();
        let summary_text = summary(&["10000002|34|false,4.50,4.60,4.40,0.0,4.50,100000,3,4.50,1"]);
        let orders = BTreeMap::from([(
            (FORGE, TRITANIUM),
            json_list(&[esi_order(
                1,
                TRITANIUM,
                id_u64(JITA),
                JITA_SYSTEM,
                false,
                "4.50",
                100_000,
            )]),
        )]);
        let histories = BTreeMap::from([((FORGE, TRITANIUM), HISTORY.to_owned())]);
        let esi = EsiFake::new(orders, histories);
        let eve = EveFake::default();
        eve.set_info(111, STRUCTURE, Ok(None));
        eve.set_info(222, STRUCTURE, Ok(Some(structure_info())));
        eve.set_orders(
            222,
            id_u64(STRUCTURE),
            Ok(Some(vec![
                raw_order(
                    900,
                    TRITANIUM,
                    id_u64(STRUCTURE),
                    JITA_SYSTEM,
                    false,
                    "6.00",
                    500,
                ),
                raw_order(
                    901,
                    TRITANIUM,
                    id_u64(STRUCTURE),
                    JITA_SYSTEM,
                    false,
                    "6.50",
                    200,
                ),
                raw_order(
                    902,
                    TRITANIUM,
                    id_u64(STRUCTURE),
                    JITA_SYSTEM,
                    true,
                    "5.50",
                    700,
                ),
            ])),
        );
        let (clients, _feed) = clients(&summary_text, &esi, &eve);
        let request = Request {
            to: STRUCTURE,
            characters: vec![111, 222],
            ..request(&env, JITA, STRUCTURE)
        };
        let done = run(&request, &clients).expect("the run answers");
        assert_eq!(done.to.id, id_u64(STRUCTURE));
        assert_eq!(done.to.system, JITA_SYSTEM);
        assert_eq!(done.to.region, FORGE);
        assert_eq!(eve.info_calls(), vec![(111, STRUCTURE), (222, STRUCTURE)]);
        assert_eq!(
            eve.order_calls(),
            vec![(222, id_u64(STRUCTURE), JITA_SYSTEM)]
        );
        assert_eq!(locked(&eve.state).could_ask, vec![true, true, true]);
        assert!(!locked(&eve.state).may_ask);
        let book = done.books.first().expect("one book");
        assert_eq!(
            book.best_ask,
            Some(Money::parse_isk("6.00").expect("a price"))
        );
        let detail = done.details.get(&TRITANIUM).expect("a detail");
        assert_eq!(
            detail.sell,
            vec![
                (900, Money::parse_isk("6.00").expect("a price"), 500),
                (901, Money::parse_isk("6.50").expect("a price"), 200),
            ]
        );
    }

    #[test]
    fn an_order_id_in_both_answers_is_kept_once() {
        let env = env();
        let summary_text = summary(&["10000002|34|false,4.50,4.60,4.40,0.0,4.50,100000,3,4.50,1"]);
        let orders = BTreeMap::from([(
            (FORGE, TRITANIUM),
            json_list(&[
                esi_order(
                    77,
                    TRITANIUM,
                    id_u64(JITA),
                    JITA_SYSTEM,
                    false,
                    "4.50",
                    100_000,
                ),
                esi_order(
                    88,
                    TRITANIUM,
                    id_u64(JITA),
                    JITA_SYSTEM,
                    true,
                    "5.00",
                    100_000,
                ),
            ]),
        )]);
        let histories = BTreeMap::from([((FORGE, TRITANIUM), HISTORY.to_owned())]);
        let esi = EsiFake::new(orders, histories);
        let eve = EveFake::default();
        eve.set_info(111, STRUCTURE, Ok(Some(structure_info())));
        eve.set_orders(
            111,
            id_u64(STRUCTURE),
            Ok(Some(vec![
                raw_order(
                    77,
                    TRITANIUM,
                    id_u64(STRUCTURE),
                    JITA_SYSTEM,
                    false,
                    "6.00",
                    500,
                ),
                raw_order(
                    78,
                    TRITANIUM,
                    id_u64(STRUCTURE),
                    JITA_SYSTEM,
                    true,
                    "5.50",
                    700,
                ),
            ])),
        );
        let (clients, _feed) = clients(&summary_text, &esi, &eve);
        let request = Request {
            to: STRUCTURE,
            characters: vec![111],
            ..request(&env, JITA, STRUCTURE)
        };
        let done = run(&request, &clients).expect("the run answers");
        let item = done.items.first().expect("one item");
        let count = item
            .destination
            .iter()
            .filter(|order| order.order_id == 77)
            .count();
        assert_eq!(count, 1);
        assert_eq!(item.destination.len(), 3);
        let urls = esi.calls();
        assert_eq!(
            urls.len(),
            2,
            "one orders and one history request: {urls:?}"
        );
        assert_eq!(
            urls.iter().filter(|url| url.contains("/orders/")).count(),
            1
        );
    }

    #[test]
    fn no_character_can_dock_returns_the_sentence_without_region_requests() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::new(), BTreeMap::new());
        let eve = EveFake::default();
        let (clients, feed) = clients(&summary(&[]), &esi, &eve);
        let request = Request {
            to: STRUCTURE,
            characters: vec![111, 222],
            ..request(&env, JITA, STRUCTURE)
        };
        let error = run(&request, &clients).expect_err("no one can dock");
        assert_eq!(
            error,
            format!("None of this hub's characters can dock at structure {STRUCTURE}.")
        );
        assert!(esi.calls().is_empty());
        assert!(eve.order_calls().is_empty());
        assert_eq!(feed.calls(), 0);
    }

    #[test]
    fn both_price_modes_rank_by_the_better_way_and_fetch_an_item_only_one_way_earns() {
        let env = env();
        // PYERITE earns more when listed: 8.10 less tax and broker against a 4.00 source beats
        // its 4.55 buy order. TRITANIUM earns only into the buy order: its 4.60 ask loses money
        // against 4.00, so ranking must still fetch it.
        let summary_text = summary(&[
            "10000002|34|false,4.00,4.10,3.90,0.0,4.00,100000,3,4.00,1",
            "10000002|35|false,4.00,4.10,3.90,0.0,4.00,100000,3,4.00,1",
            "10000043|34|true,4.10,4.20,4.00,0.0,4.10,100000,2,4.10,1",
            "10000043|34|false,4.60,4.70,4.50,0.0,4.60,100000,2,4.60,1",
            "10000043|35|true,4.55,4.60,4.40,0.0,4.55,100000,2,4.50,1",
            "10000043|35|false,8.10,8.20,8.00,0.0,8.10,100000,2,8.05,1",
        ]);
        let (orders, histories) = station_orders();
        let esi = EsiFake::new(orders, histories);
        let eve = EveFake::default();
        let mut sell_now = request(&env, JITA, AMARR);
        sell_now.price_mode = PriceMode::SellNow;
        let (clients_now, _feed_now) = clients(&summary_text, &esi, &eve);
        let done_now = run(&sell_now, &clients_now).expect("sell now answers");
        let ids_now: Vec<TypeId> = done_now.items.iter().map(|item| item.type_id).collect();
        assert_eq!(ids_now, vec![PYERITE, TRITANIUM]);

        let mut list = request(&env, JITA, AMARR);
        list.price_mode = PriceMode::List;
        let (clients_list, _feed_list) = clients(&summary_text, &esi, &eve);
        let done_list = run(&list, &clients_list).expect("list answers");
        let ids_list: Vec<TypeId> = done_list.items.iter().map(|item| item.type_id).collect();
        assert_eq!(ids_list, vec![PYERITE, TRITANIUM]);
        assert!(done_list.items.iter().any(|item| item.type_id == TRITANIUM));
    }

    #[test]
    fn one_failed_item_is_skipped_and_the_rest_are_fetched() {
        let env = env();
        let summary_text = profitable_summary(&[TRITANIUM, PYERITE, MEXALLON]);
        let (mut orders, histories) = station_orders();
        orders.remove(&(FORGE, PYERITE));
        let esi = EsiFake::new(orders, histories);
        let eve = EveFake::default();
        let (clients, _feed) = clients(&summary_text, &esi, &eve);
        let request = request(&env, JITA, AMARR);
        let done = run(&request, &clients).expect("the update answers");
        let mut ids: Vec<TypeId> = done.items.iter().map(|item| item.type_id).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![TRITANIUM, MEXALLON]);
        assert_eq!(done.skipped, vec![PYERITE]);
        assert_eq!(done.books.len(), 2);
        let urls = esi.calls();
        assert_eq!(
            urls.len(),
            9,
            "four requests for each good item and one for the failed item: {urls:?}"
        );
        let pyerite_requests = urls
            .iter()
            .filter(|url| market_key(url).1 == PYERITE)
            .count();
        assert_eq!(
            pyerite_requests, 1,
            "the failed item's history is not asked for after its orders fail"
        );
    }

    #[test]
    fn five_failed_items_in_a_row_stop_asking() {
        let env = env();
        let summary_text =
            profitable_summary(&[TRITANIUM, PYERITE, MEXALLON, ISOGEN, 38, 39, 40, 2456]);
        let esi = EsiFake::new(BTreeMap::new(), BTreeMap::new());
        let eve = EveFake::default();
        let (clients, _feed) = clients(&summary_text, &esi, &eve);
        let mut request = request(&env, JITA, AMARR);
        request.week_sales = Some(WeekSales {
            days: 7,
            units: [TRITANIUM, PYERITE, MEXALLON, ISOGEN, 38, 39, 40, 2456]
                .map(|type_id| (type_id, 7_000))
                .into(),
        });
        let error = run(&request, &clients).expect_err("five failures stop the update");
        assert!(
            error.starts_with("Could not read the source order book: "),
            "{error}"
        );
        assert_eq!(
            esi.calls().len(),
            5,
            "no request is made after the fifth failed item"
        );
    }

    #[test]
    fn an_error_limit_answer_stops_at_once() {
        let env = env();
        let summary_text = profitable_summary(&[TRITANIUM, PYERITE, MEXALLON]);
        let feed = SummaryFeed::new(&summary_text);
        let http = StatusHttp::new(420, &[("x-esi-error-limit-reset", "41")]);
        let clients = Clients {
            markets: Arc::new(Mutex::new(None)),
            bytes: Arc::new(feed),
            http: Arc::new(http.clone()),
            eve: Arc::new(Mutex::new(Box::new(EveFake::default()))),
        };
        let request = request(&env, JITA, AMARR);
        let error = run(&request, &clients).expect_err("the error limit stops the update");
        assert_eq!(
            error,
            "Could not read the source order book: EVE asked the app to stop for 41 s after too many failed requests"
        );
        assert_eq!(http.calls(), 1, "no further item is asked for");
    }

    #[test]
    fn a_refused_login_answer_stops_at_once() {
        let env = env();
        let summary_text = profitable_summary(&[TRITANIUM, PYERITE, MEXALLON]);
        let feed = SummaryFeed::new(&summary_text);
        let http = StatusHttp::new(403, &[]);
        let clients = Clients {
            markets: Arc::new(Mutex::new(None)),
            bytes: Arc::new(feed),
            http: Arc::new(http.clone()),
            eve: Arc::new(Mutex::new(Box::new(EveFake::default()))),
        };
        let request = request(&env, JITA, AMARR);
        let error = run(&request, &clients).expect_err("the refused login stops the update");
        assert!(
            error.starts_with("Could not read the source order book: EVE refused "),
            "{error}"
        );
        assert_eq!(http.calls(), 1, "no further item is asked for");
    }

    #[test]
    fn a_structure_order_list_failure_stops_before_price_files_and_item_requests() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::new(), BTreeMap::new());
        let eve = EveFake::default();
        eve.set_info(111, STRUCTURE, Ok(Some(structure_info())));
        eve.set_orders(
            111,
            id_u64(STRUCTURE),
            Err("structure orders down".to_owned()),
        );
        let (clients, feed) = clients(&summary(&[]), &esi, &eve);
        let request = Request {
            to: STRUCTURE,
            characters: vec![111],
            ..request(&env, JITA, STRUCTURE)
        };
        let error = run(&request, &clients).expect_err("the structure list fails the update");
        assert_eq!(
            error,
            "could not reach EVE's servers: structure orders down"
        );
        assert_eq!(
            eve.order_calls(),
            vec![(111, id_u64(STRUCTURE), JITA_SYSTEM)]
        );
        assert!(esi.calls().is_empty());
        assert_eq!(feed.calls(), 0);
    }
}
