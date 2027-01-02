//! The Markets page's cached snapshot: everything the page draws, loaded in one pass.
//!
//! The snapshot is rebuilt only when an update, a hub switch or saved books mark it dirty. No
//! draw function calls the store; they read these fields.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::freight::RateCard;
use mop_core::industry::TypeId;
use mop_core::money::Rate;
use mop_store::Store;
use mop_store::hub_reads::HubRead;
use mop_store::hub_sales::Sales;
use mop_store::hubs::{BuyStyle, Hauling, Hub};
use mop_store::orders::StationOrders;
use mop_store::plans::SellMode;
use mop_store::trade_routes::{DEFAULT_FROM_STATION, DEFAULT_TO_STATION};

use crate::kit::presets::Choice;
use crate::status::Notice;

use super::books::{Book, BookDetail, Period};
use super::settings_store::{self, MarketSettings};

/// Shown in place of a hub's name before any hub is loaded.
pub const NOT_SAVED: &str = "Not saved";
/// Hub reads shown per item: the seven earlier reads plus the current one.
const READS_SHOWN: u32 = 8;
/// Ten-thousandths of a unit in one whole m³ or ISK.
const TEN_THOUSANDTHS_PER_UNIT: i64 = 10_000;
/// The pick used when a hub holds a fractional cargo or budget, which no whole preset represents.
const FRACTIONAL_PICK: Choice = Choice::Other(-1);

/// Which hub the page works on: one saved hub, or an unsaved route between two stations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageHub {
    /// The saved hub with this id.
    Saved(i64),
    /// A route not saved to a hub, running between these two stations.
    Any {
        /// Where the cargo is bought.
        from_station: i64,
        /// Where the cargo is sold.
        to_station: i64,
    },
}

impl PageHub {
    /// An unsaved route to `to_station`, starting at the default source station.
    pub fn any(to_station: i64) -> Self {
        Self::Any {
            from_station: DEFAULT_FROM_STATION,
            to_station,
        }
    }
}

/// Everything the Markets page draws, loaded once and refreshed only when marked dirty.
#[derive(Debug, Clone)]
pub struct PageData {
    pub active: PageHub,
    pub hub: Option<Hub>,
    pub hubs: Vec<Hub>,
    /// The unsaved pair's buy style for this run; it starts on sell orders.
    pub any_buy_style: BuyStyle,
    /// The unsaved pair's sell style for this run; it starts selling into buy orders.
    pub any_sell_mode: SellMode,
    /// The unsaved pair's hauling choice for this run; it starts not counted.
    pub any_hauling: Hauling,
    /// The freight service the unsaved pair picked for this run.
    pub any_service: Option<i64>,
    /// The unsaved pair's own freight rates for this run.
    pub any_own_rates: RateCard,
    pub stock: BTreeSet<TypeId>,
    pub hidden: BTreeSet<TypeId>,
    pub item_styles: BTreeMap<TypeId, BuyStyle>,
    /// Saved sell choices of the loaded hub's items.
    pub item_sells: BTreeMap<TypeId, SellMode>,
    /// The loaded hub's least margin for Restock; `None` for no limit or an unsaved pair.
    pub margin: Option<Rate>,
    /// Sell choices made on an unsaved pair during this run.
    pub any_item_sells: BTreeMap<TypeId, SellMode>,
    pub characters: BTreeSet<u64>,
    pub settings: MarketSettings,
    pub cargo_pick: Choice,
    pub budget_pick: Option<Choice>,
    pub dest_orders: StationOrders,
    pub source_orders: StationOrders,
    pub sales: Sales,
    pub reads: BTreeMap<TypeId, Vec<HubRead>>,
    pub books: Vec<Book>,
    pub details: BTreeMap<TypeId, BookDetail>,
    /// The period picked for the sold-a-day figures.
    pub picked_period: Period,
    /// Whether the 90-day figures may show.
    pub quarter: Quarter,
    pub show_hidden: bool,
    dirty: bool,
    pub(crate) loads: u64,
    revision: u64,
}

impl Default for PageData {
    fn default() -> Self {
        let settings = MarketSettings::default();
        let cargo_pick = settings.cargo.chosen;
        Self {
            active: PageHub::any(DEFAULT_TO_STATION),
            hub: None,
            hubs: Vec::new(),
            any_buy_style: BuyStyle::SellOrders,
            any_sell_mode: SellMode::BuyOrders,
            any_hauling: Hauling::NotCounted,
            any_service: None,
            any_own_rates: RateCard::default(),
            stock: BTreeSet::new(),
            hidden: BTreeSet::new(),
            item_styles: BTreeMap::new(),
            item_sells: BTreeMap::new(),
            margin: None,
            any_item_sells: BTreeMap::new(),
            characters: BTreeSet::new(),
            settings,
            cargo_pick,
            budget_pick: None,
            dest_orders: StationOrders::default(),
            source_orders: StationOrders::default(),
            sales: Sales::default(),
            reads: BTreeMap::new(),
            books: Vec::new(),
            details: BTreeMap::new(),
            picked_period: Period::Week,
            quarter: Quarter::default(),
            show_hidden: false,
            dirty: true,
            loads: 0,
            revision: 0,
        }
    }
}

/// Whether the destination region's last 90 days are there to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quarter {
    Ready,
    /// The region keeps only this many days.
    Kept(i64),
    /// The region keeps enough days and they are not all there yet.
    #[default]
    Missing,
    /// The days are there, and the hub's prices are from before its newest ones.
    Old,
}

/// The hub lists, styles and characters read from the store.
struct HubSnapshot {
    stock: BTreeSet<TypeId>,
    hidden: BTreeSet<TypeId>,
    item_styles: BTreeMap<TypeId, BuyStyle>,
    item_sells: BTreeMap<TypeId, SellMode>,
    margin: Option<Rate>,
    characters: BTreeSet<u64>,
}

/// The fields a successful load replaces, with the notices settings produced.
struct Loaded {
    hub: Option<Hub>,
    hubs: Vec<Hub>,
    snapshot: HubSnapshot,
    settings: MarketSettings,
    cargo_pick: Choice,
    budget_pick: Option<Choice>,
    dest_orders: StationOrders,
    source_orders: StationOrders,
    sales: Sales,
    reads: BTreeMap<TypeId, Vec<HubRead>>,
    notices: Vec<Notice>,
}

impl PageData {
    /// Loads the page snapshot when dirty; a failed load clears the hub and everything worked
    /// out for it, so no previous hub stays on screen under another hub's tab.
    pub fn ensure(
        &mut self,
        store: &mut Store,
        all: &[u64],
        to_region: u32,
        now: i64,
        notices: &mut Vec<Notice>,
    ) {
        if !self.dirty {
            return;
        }
        // A reload count cannot reach the top of u64 in the life of a window, so this cannot saturate.
        self.loads = self.loads.saturating_add(1);
        match load(store, self.active, all, to_region, now) {
            Ok(loaded) => {
                self.hub = loaded.hub;
                self.hubs = loaded.hubs;
                self.stock = loaded.snapshot.stock;
                self.hidden = loaded.snapshot.hidden;
                self.item_styles = loaded.snapshot.item_styles;
                self.item_sells = loaded.snapshot.item_sells;
                self.margin = loaded.snapshot.margin;
                self.characters = loaded.snapshot.characters;
                self.settings = loaded.settings;
                self.cargo_pick = loaded.cargo_pick;
                self.budget_pick = loaded.budget_pick;
                self.dest_orders = loaded.dest_orders;
                self.source_orders = loaded.source_orders;
                self.sales = loaded.sales;
                self.reads = loaded.reads;
                notices.extend(loaded.notices);
                self.dirty = false;
                self.bump_revision();
            }
            Err(error) => {
                notices.push(Notice::error(format!(
                    "Could not load the Markets page: {error}"
                )));
                self.clear_hub();
                self.dirty = false;
            }
        }
    }

    /// Drops the loaded hub and everything worked out for it, leaving nothing another hub could
    /// show or change.
    pub fn clear_hub(&mut self) {
        self.hub = None;
        self.stock.clear();
        self.hidden.clear();
        self.item_styles.clear();
        self.item_sells.clear();
        self.margin = None;
        self.characters.clear();
        self.cargo_pick = self.settings.cargo.chosen;
        self.budget_pick = None;
        self.dest_orders = StationOrders::default();
        self.source_orders = StationOrders::default();
        self.sales = Sales::default();
        self.reads.clear();
        self.books.clear();
        self.details.clear();
        self.bump_revision();
    }

    /// Marks the snapshot stale so the next [`Self::ensure`] reloads it.
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// The saved sell choice in use for one item on the active saved hub, or the pair's choice
    /// kept for this run; `None` when the item has no saved choice.
    pub fn sell_choice(&self, type_id: TypeId) -> Option<SellMode> {
        match self.active {
            PageHub::Saved(_) => self.item_sells.get(&type_id).copied(),
            PageHub::Any { .. } => self.any_item_sells.get(&type_id).copied(),
        }
    }

    /// Remembers a sell choice for one item at once, on the saved hub or for the pair this run,
    /// and moves the revision so the views work out their numbers again.
    pub fn note_sell_choice(&mut self, type_id: TypeId, mode: SellMode) {
        match self.active {
            PageHub::Saved(_) => {
                self.item_sells.insert(type_id, mode);
            }
            PageHub::Any { .. } => {
                self.any_item_sells.insert(type_id, mode);
            }
        }
        self.bump_revision();
    }

    /// Moves the revision without marking the snapshot stale, for settings kept in memory.
    pub fn touch(&mut self) {
        self.bump_revision();
    }

    /// Switches to the saved hub with `id`, dropping the books and marking the snapshot stale.
    pub fn select_saved(&mut self, id: i64) {
        self.active = PageHub::Saved(id);
        self.clear_books();
    }

    /// Switches to an unsaved route to `to_station`, dropping the books and marking it stale.
    pub fn select_any(&mut self, to_station: i64) {
        self.active = PageHub::any(to_station);
        self.clear_books();
    }

    /// Switches to an unsaved route from `from_station` to `to_station`, dropping the books and
    /// marking it stale.
    pub fn select_pair(&mut self, from_station: i64, to_station: i64) {
        self.active = PageHub::Any {
            from_station,
            to_station,
        };
        self.clear_books();
    }

    /// Replaces the books and details and marks the snapshot stale.
    pub fn accept_books(&mut self, books: Vec<Book>, details: BTreeMap<TypeId, BookDetail>) {
        self.books = books;
        self.details = details;
        self.dirty = true;
        self.bump_revision();
    }

    /// Flips whether hidden rows are drawn.
    pub fn toggle_show_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.bump_revision();
    }

    /// The period the sold-a-day figures cover: the one picked, or 30 days while 90 are not held.
    pub fn period(&self) -> Period {
        if self.picked_period == Period::Quarter && self.quarter != Quarter::Ready {
            Period::Month
        } else {
            self.picked_period
        }
    }

    /// A counter that moves whenever the data the views draw from may have changed.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The loaded hub's name, or [`NOT_SAVED`] when no hub is loaded.
    pub fn hub_label(&self) -> String {
        self.hub
            .as_ref()
            .map_or_else(|| NOT_SAVED.to_owned(), |hub| hub.name.clone())
    }

    fn clear_books(&mut self) {
        self.books.clear();
        self.details.clear();
        self.dirty = true;
        self.bump_revision();
    }

    fn bump_revision(&mut self) {
        // A revision cannot reach the top of u64 in the life of a window, so this cannot saturate.
        self.revision = self.revision.saturating_add(1);
    }
}

/// Builds every field of a fresh snapshot from the store.
fn load(
    store: &mut Store,
    active: PageHub,
    all: &[u64],
    to_region: u32,
    now: i64,
) -> Result<Loaded, String> {
    let hubs = store.hubs().map_err(|error| error.to_string())?;
    let (settings, notices) = settings_store::load(store);

    let (hub, snapshot, from_station, to_station) = match active {
        PageHub::Saved(id) => {
            let hub = hubs
                .iter()
                .find(|hub| hub.id == id)
                .cloned()
                .ok_or_else(|| format!("hub {id} not found"))?;
            let snapshot = saved_snapshot(store, &hub, all)?;
            let from_station = hub.from_station;
            let to_station = hub.to_station;
            (Some(hub), snapshot, from_station, to_station)
        }
        PageHub::Any {
            from_station,
            to_station,
        } => (
            None,
            HubSnapshot {
                stock: BTreeSet::new(),
                hidden: BTreeSet::new(),
                item_styles: BTreeMap::new(),
                item_sells: BTreeMap::new(),
                margin: None,
                characters: all.iter().copied().collect(),
            },
            from_station,
            to_station,
        ),
    };
    let chars: Vec<u64> = snapshot.characters.iter().copied().collect();
    let dest_orders = store
        .station_orders(to_station, &chars)
        .map_err(|error| error.to_string())?;
    let source_orders = store
        .station_orders(from_station, &chars)
        .map_err(|error| error.to_string())?;
    let sales = store
        .hub_sales(to_station, from_station, &chars, to_region, now)
        .map_err(|error| error.to_string())?;

    let reads = match &hub {
        Some(hub) => load_reads(store, hub, &snapshot.stock, &sales)?,
        None => BTreeMap::new(),
    };
    let (cargo_pick, budget_pick) = picks(&settings, hub.as_ref());

    Ok(Loaded {
        hub,
        hubs,
        snapshot,
        settings,
        cargo_pick,
        budget_pick,
        dest_orders,
        source_orders,
        sales,
        reads,
        notices,
    })
}

/// Reads a saved hub's stock, hidden items, item styles and selected characters.
fn saved_snapshot(store: &mut Store, hub: &Hub, all: &[u64]) -> Result<HubSnapshot, String> {
    let stock: BTreeSet<TypeId> = store
        .hub_stock(hub.id)
        .map_err(|error| error.to_string())?
        .into_iter()
        .collect();
    let hidden: BTreeSet<TypeId> = store
        .hub_hidden(hub.id)
        .map_err(|error| error.to_string())?
        .into_iter()
        .collect();
    let mut item_styles: BTreeMap<TypeId, BuyStyle> = stock
        .iter()
        .map(|&type_id| (type_id, hub.buy_style))
        .collect();
    let overrides = store
        .hub_item_styles(hub.id)
        .map_err(|error| error.to_string())?;
    item_styles.extend(overrides);
    let item_sells = store
        .hub_item_sells(hub.id)
        .map_err(|error| error.to_string())?;
    let margin = store
        .hub_margin(hub.id)
        .map_err(|error| error.to_string())?;
    let chosen = store
        .hub_characters(hub.id)
        .map_err(|error| error.to_string())?;
    let characters = if chosen.is_empty() {
        all.iter().copied().collect()
    } else {
        chosen
            .into_iter()
            .map(|id| u64::try_from(id).map_err(|error| error.to_string()))
            .collect::<Result<BTreeSet<_>, _>>()?
    };
    Ok(HubSnapshot {
        stock,
        hidden,
        item_styles,
        item_sells,
        margin,
        characters,
    })
}

/// Reads each stock or sold item's recent hub reads, including empty lists.
fn load_reads(
    store: &mut Store,
    hub: &Hub,
    stock: &BTreeSet<TypeId>,
    sales: &Sales,
) -> Result<BTreeMap<TypeId, Vec<HubRead>>, String> {
    let hub_id = u64::try_from(hub.id).map_err(|error| error.to_string())?;
    let types: BTreeSet<TypeId> = stock.iter().chain(sales.items.keys()).copied().collect();
    let mut reads = BTreeMap::new();
    for type_id in types {
        let list = store
            .hub_reads(hub_id, type_id, READS_SHOWN)
            .map_err(|error| error.to_string())?;
        reads.insert(type_id, list);
    }
    Ok(reads)
}

/// Works out the cargo and budget picks from the hub's held values. A fractional value has no
/// whole pick; the page shows the hub's exact amount in its chip instead.
fn picks(settings: &MarketSettings, hub: Option<&Hub>) -> (Choice, Option<Choice>) {
    let Some(hub) = hub else {
        return (settings.cargo.chosen, None);
    };
    let cargo_pick = whole_value(hub.cargo.ten_thousandths()).map_or(FRACTIONAL_PICK, |cargo| {
        settings_store::choice(&settings.cargo, cargo)
    });
    let budget_pick = hub.budget.map(|budget| {
        whole_value(budget.ten_thousandths()).map_or(FRACTIONAL_PICK, |budget| {
            settings_store::choice(&settings.budget, budget)
        })
    });
    (cargo_pick, budget_pick)
}

/// A ten-thousandths value as a whole unit, or `None` when it has a fraction.
fn whole_value(ten_thousandths: i64) -> Option<i64> {
    if ten_thousandths.checked_rem(TEN_THOUSANDTHS_PER_UNIT) != Some(0) {
        return None;
    }
    ten_thousandths.checked_div(TEN_THOUSANDTHS_PER_UNIT)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use mop_core::freight::RateCard;
    use mop_core::money::Money;
    use mop_core::volume::Volume;
    use mop_store::Store;
    use mop_store::changes::OrderRow;
    use mop_store::hub_reads::HubRead;
    use mop_store::hubs::{BuyStyle, Hauling};
    use mop_store::orders::OwnOrder;
    use mop_store::wallet::TransactionRow;
    use tempfile::TempDir;

    use super::*;
    use crate::kit::presets::Choice;

    const NOW: i64 = 1_800_000_000;
    const ALL: &[u64] = &[9001, 9002];
    const TO_REGION: u32 = 10_000_043;
    const SOURCE: i64 = 60_003_760;
    const DEST: i64 = 60_008_494;

    fn m(count: i64) -> Money {
        Money::from_ten_thousandths(count)
    }

    fn v(count: i64) -> Volume {
        Volume::from_ten_thousandths(count)
    }

    fn order(order_id: i64, type_id: TypeId, price: Money, volume_remain: u64) -> OrderRow {
        OrderRow {
            order_id,
            type_id,
            location_id: DEST,
            is_buy: false,
            price,
            volume_remain,
        }
    }

    fn transaction(transaction_id: i64, quantity: u32, type_id: TypeId) -> TransactionRow {
        TransactionRow {
            transaction_id,
            at: NOW,
            client_id: 9001,
            is_buy: false,
            is_personal: true,
            journal_ref_id: transaction_id,
            location_id: DEST,
            quantity,
            type_id,
            unit_price: m(100_000),
        }
    }

    struct Seeded {
        _dir: TempDir,
        store: Store,
        hub: i64,
    }

    fn seeded() -> Seeded {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let mut store = Store::open(&path, NOW).expect("open").store;
        let hub = store.add_hub("Main").expect("add hub");
        let mut stored = store.hub(hub).expect("hub");
        stored.budget = Some(m(5_000_000_000_000));
        store.save_hub(&stored).expect("save hub");
        store
            .set_hub_characters(hub, &BTreeSet::from([9001i64]))
            .expect("hub characters");
        store.set_stock_item(hub, 34).expect("stock 34");
        store.set_stock_item(hub, 36).expect("stock 36");
        store.set_hidden(hub, 35, true).expect("hidden 35");
        store
            .set_item_style(hub, 36, Some(BuyStyle::BuyOrder))
            .expect("item style 36");
        store
            .record_orders(9001, NOW, &[order(11, 34, m(50_500_000), 700)])
            .expect("orders 9001");
        store
            .record_orders(9002, NOW, &[order(12, 34, m(51_000_000), 100)])
            .expect("orders 9002");
        store
            .save_transactions(9001, NOW, &[transaction(1, 10, 34), transaction(2, 4, 37)])
            .expect("transactions");
        store
            .save_hub_read(&HubRead {
                hub: u64::try_from(hub).expect("id"),
                type_id: 34,
                at: NOW,
                listed_units: 500,
                seller_count: 3,
                your_7d_units: 10,
                region_7d_units: 100,
            })
            .expect("hub read");
        Seeded {
            _dir: dir,
            store,
            hub,
        }
    }

    fn loaded(seeded: &mut Seeded, data: &mut PageData, notices: &mut Vec<Notice>) {
        data.ensure(&mut seeded.store, ALL, TO_REGION, NOW, notices);
    }

    #[test]
    fn caching_and_books_kept() {
        let mut seeded = seeded();
        let mut data = PageData::default();
        let mut notices = Vec::new();
        data.select_saved(seeded.hub);
        loaded(&mut seeded, &mut data, &mut notices);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(data.loads, 1);

        let books = vec![Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: v(10_000),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: None,
        }];
        let details = BTreeMap::from([(
            34,
            BookDetail {
                source_middle: None,
                source_sold_a_week: None,
                sold_a_week: None,
                sell: Vec::new(),
                ..BookDetail::default()
            },
        )]);
        data.accept_books(books, details);
        data.invalidate();
        loaded(&mut seeded, &mut data, &mut notices);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(
            (data.loads, data.books.len(), data.details.len()),
            (2, 1, 1)
        );
    }

    #[test]
    fn any_unsaved_uses_defaults_and_all_characters() {
        let mut seeded = seeded();
        let mut data = PageData::default();
        let mut notices = Vec::new();
        data.select_any(DEST);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(
            (data.hub_label(), data.hub.is_none(), data.active),
            (
                "Not saved".to_owned(),
                true,
                PageHub::Any {
                    from_station: SOURCE,
                    to_station: DEST,
                },
            )
        );
        assert_eq!(
            (
                data.stock.is_empty(),
                data.hidden.is_empty(),
                data.item_styles.is_empty(),
                data.reads.is_empty(),
                data.cargo_pick,
                data.budget_pick,
            ),
            (true, true, true, true, Choice::Preset(1), None)
        );
        assert_eq!(data.characters, BTreeSet::from([9001, 9002]));
        assert_eq!(data.any_buy_style, BuyStyle::SellOrders);
        assert_eq!(data.any_sell_mode, SellMode::BuyOrders);
        assert_eq!(data.any_hauling, Hauling::NotCounted);
        assert_eq!(data.any_service, None);
        assert_eq!(data.any_own_rates, RateCard::default());

        // Its buy and sell styles, hauling, service and own rates last for the run across a pair
        // change and a load.
        let own = RateCard {
            per_m3: Some(m(1_000_000)),
            ..RateCard::default()
        };
        data.any_buy_style = BuyStyle::BuyOrder;
        data.any_sell_mode = SellMode::SellOrder;
        data.any_hauling = Hauling::OwnRates;
        data.any_service = Some(7);
        data.any_own_rates = own.clone();
        data.select_pair(SOURCE, DEST);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(data.any_buy_style, BuyStyle::BuyOrder);
        assert_eq!(data.any_sell_mode, SellMode::SellOrder);
        assert_eq!(data.any_hauling, Hauling::OwnRates);
        assert_eq!(data.any_service, Some(7));
        assert_eq!(data.any_own_rates, own);
    }

    #[test]
    fn saved_contents_and_settings_notice_on_success() {
        let mut seeded = seeded();
        seeded
            .store
            .set_setting("markets.cargo_presets", "junk")
            .expect("bad cargo setting");
        let mut data = PageData::default();
        let mut notices = Vec::new();
        data.select_saved(seeded.hub);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(
            (data.stock.clone(), data.hidden.clone()),
            (BTreeSet::from([34, 36]), BTreeSet::from([35]))
        );
        assert_eq!(
            (
                data.item_styles[&34],
                data.item_styles[&36],
                data.characters.clone(),
            ),
            (
                BuyStyle::SellOrders,
                BuyStyle::BuyOrder,
                BTreeSet::from([9001u64]),
            )
        );
        assert_eq!(
            (
                data.cargo_pick,
                data.budget_pick,
                notices.len(),
                notices[0].text.as_str(),
            ),
            (
                Choice::Preset(1),
                Some(Choice::Preset(0)),
                1,
                "Could not read the saved Cargo presets; the default is used.",
            )
        );
    }

    #[test]
    fn orders_sales_reads_and_missing_wallet() {
        let mut seeded = seeded();
        let mut data = PageData::default();
        let mut notices = Vec::new();
        data.select_saved(seeded.hub);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(
            data.dest_orders.sells[&34],
            vec![OwnOrder {
                order_id: 11,
                character_id: 9001,
                price: m(50_500_000),
                volume_remain: 700,
            }]
        );
        assert_eq!(
            (
                data.sales.sales,
                data.sales.net,
                data.sales.characters[&9001].sales,
                data.reads[&34].len(),
                data.reads[&36].is_empty(),
                data.reads.contains_key(&37),
                data.reads.len(),
            ),
            (
                Some(m(1_400_000)),
                None,
                Some(m(1_400_000)),
                1,
                true,
                true,
                3,
            )
        );
        seeded
            .store
            .set_hub_characters(seeded.hub, &BTreeSet::new())
            .expect("clear characters");
        data.invalidate();
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(
            (
                data.characters.clone(),
                data.sales.sales,
                data.sales.net,
                data.sales.characters.get(&9002).cloned(),
                data.sales.characters[&9001].sales,
            ),
            (
                BTreeSet::from([9001, 9002]),
                None,
                None,
                None,
                Some(m(1_400_000)),
            )
        );
    }

    #[test]
    fn failure_clears_the_hub_stock_sales_and_books_with_one_notice() {
        let mut seeded = seeded();
        let mut data = PageData::default();
        let mut notices = Vec::new();
        data.select_saved(seeded.hub);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(data.loads, 1);
        notices.clear();
        assert!(data.sales.sales.is_some());
        assert!(!data.stock.is_empty());
        let books = vec![Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: v(10_000),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: None,
        }];
        data.accept_books(books, BTreeMap::new());

        data.select_saved(999_999);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(
            (data.loads, notices.len(), notices[0].text.as_str()),
            (
                2,
                1,
                "Could not load the Markets page: hub 999999 not found"
            )
        );
        assert!(data.hub.is_none());
        assert!(data.stock.is_empty());
        assert!(data.hidden.is_empty());
        assert!(data.item_styles.is_empty());
        assert!(data.characters.is_empty());
        assert!(data.dest_orders.sells.is_empty());
        assert!(data.source_orders.sells.is_empty());
        assert_eq!(data.sales, Sales::default());
        assert!(data.reads.is_empty());
        assert!(data.books.is_empty());
        assert!(data.details.is_empty());
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!((data.loads, notices.len()), (2, 1));
    }

    #[test]
    fn fractional_cargo_and_budget_load_with_their_exact_values() {
        let mut seeded = seeded();
        let mut stored = seeded.store.hub(seeded.hub).expect("hub");
        stored.cargo = v(625_005_000);
        stored.budget = Some(m(625_005_000));
        seeded
            .store
            .save_hub(&stored)
            .expect("save fractional cargo and budget");
        let mut data = PageData::default();
        let mut notices = Vec::new();
        data.select_saved(seeded.hub);
        loaded(&mut seeded, &mut data, &mut notices);
        assert_eq!(data.loads, 1);
        assert!(notices.is_empty());
        let hub = data.hub.as_ref().expect("the hub loads");
        assert_eq!(hub.cargo, v(625_005_000));
        assert_eq!(hub.budget, Some(m(625_005_000)));
        assert_eq!(
            (data.cargo_pick, data.budget_pick),
            (FRACTIONAL_PICK, Some(FRACTIONAL_PICK))
        );
    }
}
