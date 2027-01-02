//! The values the Markets page's two views need, worked out once from one load of the page data.
//!
//! No drawing here: Restock and Explore take these and show them.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::fees::BrokerFee;
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::restock::{RestockItem, earns_margin};
use mop_core::stock::CharacterId;
use mop_core::trade_route::Order;
use mop_core::volume::Volume;
use mop_sde::Sde;
use mop_store::hubs::{BuyStyle, Hub};
use mop_store::orders::OwnOrder;
use mop_store::plans::SellMode;
use mop_store::{FeeSettings, Store, StoreError};

use crate::kit::presets::{Choice, Presets};

use super::books::{self, Book, StationFees, buy_broker, fee_up, sales_rate, sell_broker};
use super::buy_style;
use super::data::{PageData, PageHub};
use super::freight::Freight;
use super::sell_ways::{self, RowWays, WayMap, Ways};
use super::settings_store;

/// Ten-thousandths of a unit in one whole m³.
const TEN_THOUSANDTHS_PER_M3: i64 = 10_000;

/// What the margin used for an item with no price at the hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stand {
    /// The destination region's 30-day median daily average.
    Median(Money),
    /// No median either: nothing was tested.
    NoPrice,
}

/// One route's fee profiles: what is paid at the source for a buy order and at the destination
/// for a sale, each with the skills and standings source that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeProfile {
    pub buy: StationFees,
    pub sell: StationFees,
}

impl Default for FeeProfile {
    fn default() -> Self {
        Self::from_settings(FeeSettings::default())
    }
}

impl FeeProfile {
    /// Both ends with one typed profile and no station names, as unit tests build them.
    pub fn from_settings(settings: FeeSettings) -> Self {
        let station = StationFees::from_settings(settings);
        Self {
            buy: station.clone(),
            sell: station,
        }
    }

    /// The destination's selling profile.
    pub fn sell_settings(&self) -> &FeeSettings {
        &self.sell.settings
    }

    /// The source's buying profile.
    pub fn buy_settings(&self) -> &FeeSettings {
        &self.buy.settings
    }
}

/// Resolves the buy and sell fee profiles for a route with the chosen seller.
#[expect(
    clippy::too_many_arguments,
    reason = "one route's both stations, seller, coverage, logged-in list, typed fallback and game data"
)]
pub fn resolve_profile(
    store: &mut Store,
    sde: Option<&Sde>,
    from_station: i64,
    to_station: i64,
    seller: Option<u64>,
    covered: &BTreeSet<CharacterId>,
    logged_in: &[(u64, String)],
    legacy: FeeSettings,
) -> Result<FeeProfile, StoreError> {
    let sell = books::station_fees(store, sde, to_station, seller, covered, logged_in, legacy)?;
    let mut buy = match &sell.source {
        mop_store::FeeSource::Character { id, .. } => books::station_fees(
            store,
            sde,
            from_station,
            Some(*id),
            &BTreeSet::new(),
            logged_in,
            legacy,
        )?,
        mop_store::FeeSource::Typed => books::station_fees(
            store,
            sde,
            from_station,
            None,
            &BTreeSet::new(),
            &[],
            legacy,
        )?,
    };
    // Both ends use one seller; the source's broker fee is that seller's at the source station.
    buy.named = sell.named;
    Ok(FeeProfile { buy, sell })
}

/// Owned values worked out from one load of the page data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageInputs {
    /// One per stock type with a book and a known cost, by type id.
    ///
    /// `RestockItem::your_sold_a_week` is `None` when the wallets were not read and `Some(0)`
    /// when they were read with no sale of the item. `restock` treats both as no rate and gives
    /// `DaysLeft::NoSalesYet` for both unless nothing is listed, which is `SoldOut`; `Some(0)` is
    /// the read, no-sales-yet case.
    pub items: Vec<RestockItem>,
    /// Stock types whose hub price is unknown; their unit profit is zero.
    pub unknown_profit: BTreeSet<TypeId>,
    /// Stock types left out because a book or cost is missing or a value overflowed.
    pub left_out: usize,
    /// The name of every type in the stock list and in the books.
    pub names: BTreeMap<TypeId, String>,
    /// The source station's short name.
    pub from: String,
    /// The destination station's short name.
    pub to: String,
    /// The destination's region name, or an empty string when it is not known.
    pub region: String,
    /// The fee profiles the values were worked out with.
    pub fees: FeeProfile,
    /// The hold size the run uses.
    pub cargo: Volume,
    /// The budget the run uses, when it has one.
    pub budget: Option<Money>,
    /// The freight the active hub or unsaved pair counts, worked out once per load.
    pub freight: Freight,
    /// For each kept stock type: what one unit costs to buy (without broker fees) and the
    /// freight paid on it.
    pub values: BTreeMap<TypeId, StockValue>,
    /// One share per covered character, in the caller's order.
    pub shares: Vec<Share>,
    /// Both ways and the way in use for each kept stock type.
    pub ways: WayMap,
    /// The items whose marked way has no price, when the margin was not tested at one of the
    /// hub's sell orders.
    pub stands: BTreeMap<TypeId, Stand>,
}

/// The per-unit values the Restock footer needs beside each stock item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StockValue {
    /// What one unit costs to buy, without broker fees, for collateral.
    pub unit_value: Money,
    /// The per-unit freight already taken from the item's unit profit.
    pub unit_freight: Money,
}

/// One character's seven days at the hub, for the hub card.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Share {
    /// The character's name.
    pub name: String,
    /// Seven-day sales, or `None` when their wallet was not read.
    pub sales: Option<Money>,
    /// Seven-day fees paid at this hub, or `None` when their wallet was not read.
    pub fees: Option<Money>,
    /// Seven-day net: sales minus fees when both are known.
    pub net: Option<Money>,
}

/// The names the caller looked up: short station names and the destination's region ("" when not known).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Places {
    /// The source station's short name.
    pub from: String,
    /// The destination station's short name.
    pub to: String,
    /// The destination's region name, or an empty string when it is not known.
    pub region: String,
}

/// Works out the owned values of one load of the page data with the typed profile at both ends.
pub fn build(
    data: &PageData,
    fees: &FeeSettings,
    places: &Places,
    names: impl Fn(TypeId) -> String,
    characters: &[(u64, String)],
    freight: &Freight,
) -> PageInputs {
    let profile = FeeProfile::from_settings(*fees);
    build_with_profile(data, &profile, places, names, characters, freight)
}

/// Works out the owned values of one load of the page data.
pub fn build_with_profile(
    data: &PageData,
    fees: &FeeProfile,
    places: &Places,
    names: impl Fn(TypeId) -> String,
    characters: &[(u64, String)],
    freight: &Freight,
) -> PageInputs {
    let default_hub = Hub::default();
    let hub_option = data.hub.as_ref();
    let hub = hub_option.unwrap_or(&default_hub);
    let (from_station, to_station) = match hub_option {
        Some(hub) => (hub.from_station, hub.to_station),
        None => match data.active {
            PageHub::Any {
                from_station,
                to_station,
            } => (from_station, to_station),
            PageHub::Saved(_) => (default_hub.from_station, default_hub.to_station),
        },
    };
    let tax = sales_rate(fees.sell_settings());
    let buy_fee = buy_broker(hub_option, from_station, fees.buy_settings());
    let sell_fee = sell_broker(hub_option, to_station, fees.sell_settings());

    let StockItems {
        items,
        unknown_profit,
        values,
        ways,
        stands,
    } = stock_items(data, hub, tax, buy_fee, sell_fee, freight);
    // Each stock type is visited once, so the included items can never outnumber the stock list.
    let left_out = data.stock.len().saturating_sub(items.len());

    let types: BTreeSet<TypeId> = data
        .stock
        .iter()
        .copied()
        .chain(data.books.iter().map(|book| book.type_id))
        .collect();
    let names: BTreeMap<TypeId, String> = types
        .into_iter()
        .map(|type_id| (type_id, names(type_id)))
        .collect();

    let (cargo, budget) = match &data.hub {
        Some(hub) => (hub.cargo, hub.budget),
        None => (
            cargo_volume(&data.settings.cargo, data.cargo_pick),
            settings_store::budget(
                &data.settings.budget,
                data.budget_pick.unwrap_or(data.settings.budget.chosen),
            ),
        ),
    };

    let shares = shares(data, characters);

    PageInputs {
        items,
        unknown_profit,
        left_out,
        names,
        from: places.from.clone(),
        to: places.to.clone(),
        region: places.region.clone(),
        fees: fees.clone(),
        cargo,
        budget,
        freight: freight.clone(),
        values,
        shares,
        ways,
        stands,
    }
}

/// What [`stock_items`] works out, one entry per kept stock type in each map.
#[derive(Default)]
struct StockItems {
    items: Vec<RestockItem>,
    unknown_profit: BTreeSet<TypeId>,
    values: BTreeMap<TypeId, StockValue>,
    ways: WayMap,
    stands: BTreeMap<TypeId, Stand>,
}

/// One item per stock type with a book and a known cost, the stock types with no hub price, and
/// each kept type's per-unit cost and freight.
fn stock_items(
    data: &PageData,
    hub: &Hub,
    tax: Rate,
    buy_fee: BrokerFee,
    sell_fee: BrokerFee,
    freight: &Freight,
) -> StockItems {
    let mut kept = StockItems::default();
    for &type_id in &data.stock {
        let Some(book) = data.books.iter().find(|book| book.type_id == type_id) else {
            continue;
        };
        let Some(listed) = listed(data.dest_orders.sells.get(&type_id).map(Vec::as_slice)) else {
            continue;
        };
        let style = data
            .item_styles
            .get(&type_id)
            .copied()
            .unwrap_or(hub.buy_style);
        let (goods, unit_cost, sell_orders, source_missing) = match style {
            BuyStyle::SellOrders => {
                let mut orders = book.sell.clone();
                orders.sort_by_key(|order| order.price);
                match orders.first().map(|order| order.price) {
                    Some(goods) => (goods, goods, Some(orders), false),
                    None => (Money::ZERO, Money::ZERO, Some(orders), true),
                }
            }
            BuyStyle::BuyOrder => {
                let Some(goods) = goods_value(book, style) else {
                    continue;
                };
                let Some(unit_cost) = unit_cost(style, goods, buy_fee) else {
                    continue;
                };
                (goods, unit_cost, None, false)
            }
        };
        let mut unit_freight = Money::ZERO;
        let mut ways = Ways::default();
        let mut unknown = source_missing;
        if !source_missing {
            match sell_ways::freight_unit(freight, type_id, book.unit_volume, goods) {
                Some(charge) => {
                    unit_freight = charge;
                    ways = sell_ways::unit_profits(book, unit_cost, unit_freight, tax, sell_fee);
                }
                None => unknown = true,
            }
        }
        let saved = match data.active {
            PageHub::Saved(_) => data.item_sells.get(&type_id).copied(),
            PageHub::Any { .. } => data.any_item_sells.get(&type_id).copied(),
        };
        let chosen = sell_ways::in_use(saved, hub.sell_style, ways);
        let chosen_profit = if unknown { None } else { ways.profit(chosen) };
        let unit_profit = if unknown || chosen_profit.is_none() {
            kept.unknown_profit.insert(type_id);
            Money::ZERO
        } else {
            chosen_profit.unwrap_or(Money::ZERO)
        };
        kept.ways.insert(type_id, RowWays { ways, chosen });
        let detail = data.details.get(&type_id);
        // A missing source price or freight charge leaves nothing to test.
        let (margin_units, stand) = match data.margin.filter(|_| !unknown) {
            Some(margin) => margin_limit(&MarginTest {
                book,
                marked: chosen,
                median: detail.and_then(|detail| detail.margin_middle),
                sell_orders: sell_orders.as_deref(),
                unit_cost,
                unit_freight,
                margin,
                freight,
                tax,
                sell_fee,
            }),
            None => (None, None),
        };
        kept.stands.extend(stand.map(|stand| (type_id, stand)));
        let region_sold = detail.and_then(|detail| detail.sold(data.period()));
        let your_sold_a_week = your_week(data, type_id);
        kept.items.push(RestockItem {
            type_id,
            listed,
            sell_orders,
            region_sold,
            your_sold_a_week,
            unit_cost,
            unit_profit,
            unit_volume: book.unit_volume,
            margin_units,
        });
        kept.values.insert(
            type_id,
            StockValue {
                unit_value: goods,
                unit_freight,
            },
        );
    }
    kept
}

/// The price the margin is measured against, the way sold at it, and what stood in for a hub
/// price. With no price for the marked way the item is tested as a listing: under the hub's
/// cheapest sell order, else at the region's median. `None` when there is neither.
fn margin_price(
    book: &Book,
    marked: SellMode,
    median: Option<Money>,
) -> Option<(Money, SellMode, Option<Stand>)> {
    let at = |mode| sell_ways::sale_price(book, mode).map(|price| (price, mode, None));
    at(marked)
        .or_else(|| at(SellMode::SellOrder))
        .or_else(|| median.map(|price| (price, SellMode::SellOrder, Some(Stand::Median(price)))))
}

/// What one item's margin is tested with.
struct MarginTest<'a> {
    book: &'a Book,
    /// The source's sell orders, cheapest first, or `None` for an item bought with a buy order.
    sell_orders: Option<&'a [Order]>,
    unit_cost: Money,
    unit_freight: Money,
    /// The way of selling the row is marked with.
    marked: SellMode,
    /// The destination region's median price, when its history has one.
    median: Option<Money>,
    margin: Rate,
    freight: &'a Freight,
    tax: Rate,
    sell_fee: BrokerFee,
}

/// The unit limit the margin sets, and what stood in for a hub price.
fn margin_limit(test: &MarginTest<'_>) -> (Option<u64>, Option<Stand>) {
    match margin_price(test.book, test.marked, test.median) {
        Some((price, mode, stand)) => (margin_units(test, price, mode), stand),
        None => (None, Some(Stand::NoPrice)),
    }
}

/// The most units, cheapest first, that earn the margin; `None` when nothing limits the item,
/// which includes a profit that cannot be worked out.
fn margin_units(test: &MarginTest<'_>, price: Money, mode: SellMode) -> Option<u64> {
    let profit = |cost, freight| match mode {
        SellMode::SellOrder => {
            sell_ways::listing_profit(price, cost, freight, test.tax, test.sell_fee)
        }
        SellMode::BuyOrders => {
            sell_ways::unit_profits(test.book, cost, freight, test.tax, test.sell_fee).sell_now
        }
    };
    let known = profit(test.unit_cost, test.unit_freight)?;
    let earns = |profit| earns_margin(profit, price, test.margin);
    let Some(orders) = test.sell_orders else {
        return (!earns(known)).then_some(0);
    };
    let mut units = 0_u64;
    for order in orders {
        // An order the freight card cannot carry is judged before freight, as unknown freight is.
        let freight = sell_ways::freight_unit(
            test.freight,
            test.book.type_id,
            test.book.unit_volume,
            order.price,
        )
        .unwrap_or(Money::ZERO);
        let passes = profit(order.price, freight).is_some_and(earns);
        if !passes {
            break;
        }
        // More units than a u64 holds is refused by the restock itself.
        units = units.checked_add(order.units)?;
    }
    Some(units)
}

/// One share per covered character, in the order given.
fn shares(data: &PageData, characters: &[(u64, String)]) -> Vec<Share> {
    let mut shares = Vec::new();
    for (id, name) in characters {
        if !data.characters.contains(id) {
            continue;
        }
        let (sales, fees) = match data.sales.characters.get(id) {
            Some(character) => (character.sales, character.fees),
            None => (None, None),
        };
        let net = match (sales, fees) {
            (Some(sales), Some(fees)) => sales.checked_sub(fees),
            _ => None,
        };
        shares.push(Share {
            name: name.clone(),
            sales,
            fees,
            net,
        });
    }
    shares
}

/// The checked sum of the player's listed units for one type, or zero when none are listed.
fn listed(orders: Option<&[OwnOrder]>) -> Option<u64> {
    let Some(orders) = orders else {
        return Some(0);
    };
    orders
        .iter()
        .try_fold(0_u64, |sum, order| sum.checked_add(order.volume_remain))
}

/// What one unit costs to buy at the source without a broker fee: the cheapest sell order, or
/// the bid placed one step over the best buy order.
fn goods_value(book: &Book, style: BuyStyle) -> Option<Money> {
    match style {
        BuyStyle::SellOrders => book.sell.iter().map(|order| order.price).min(),
        BuyStyle::BuyOrder => buy_style::bid(book),
    }
}

/// What one unit costs to buy at the source: the goods value, plus the broker fee of a buy
/// order placed at that value.
fn unit_cost(style: BuyStyle, goods: Money, broker: BrokerFee) -> Option<Money> {
    match style {
        BuyStyle::SellOrders => Some(goods),
        BuyStyle::BuyOrder => {
            let fee = fee_up(goods, broker)?;
            goods.checked_add(fee)
        }
    }
}

/// A cargo preset choice as a volume: its whole m³ times ten thousand, or zero without a value.
fn cargo_volume(presets: &Presets, choice: Choice) -> Volume {
    let whole = match choice {
        Choice::Preset(index) => presets.list.get(index).map(|preset| preset.value),
        Choice::Other(value) => Some(value),
    };
    whole
        .and_then(|m3| m3.checked_mul(TEN_THOUSANDTHS_PER_M3))
        .map_or_else(Volume::default, Volume::from_ten_thousandths)
}

/// The units the player sold of one item over the week. `None` when the wallets were not read.
pub(super) fn your_week(data: &PageData, type_id: TypeId) -> Option<u64> {
    data.sales.sales?;
    Some(
        data.sales
            .items
            .get(&type_id)
            .map_or(0, |sales| sales.units),
    )
}

#[cfg(test)]
mod tests {
    use mop_core::freight::RateCard;
    use mop_core::money::{Money, Rate};
    use mop_core::restock::{CapReason, RestockSettings, restock};
    use mop_core::trade_route::Order;
    use mop_core::volume::Volume;
    use mop_store::FeeSettings;
    use mop_store::hub_sales::{CharacterSales, ItemSales};
    use mop_store::hubs::{BuyStyle, Hauling, Hub};
    use mop_store::orders::{OwnOrder, StationOrders};
    use mop_store::plans::SellMode as StoredSellMode;

    use super::*;
    use crate::kit::presets::{Choice, Preset, Presets, Unit};
    use crate::markets::books::BookDetail;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn volume(whole_m3: i64) -> Volume {
        Volume::from_ten_thousandths(whole_m3 * 10_000)
    }

    fn order(price: Money, units: u64) -> Order {
        Order { price, units }
    }

    fn book(type_id: TypeId) -> Book {
        Book {
            type_id,
            fetched_at: 0,
            unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: None,
        }
    }

    fn own_sell(order_id: i64, units: u64) -> OwnOrder {
        OwnOrder {
            order_id,
            character_id: 9001,
            price: isk("4.00"),
            volume_remain: units,
        }
    }

    fn detail(sold_a_week: Option<u64>) -> BookDetail {
        BookDetail {
            source_middle: None,
            source_sold_a_week: None,
            sold_a_week,
            sell: Vec::new(),
            ..BookDetail::default()
        }
    }

    fn places() -> Places {
        Places {
            from: "Jita 4-4".to_owned(),
            to: "Amarr 8-8".to_owned(),
            region: "Domain".to_owned(),
        }
    }

    fn name(type_id: TypeId) -> String {
        format!("Type {type_id}")
    }

    #[test]
    fn stock_without_a_book_is_left_out_and_rates_are_whole_weeks() {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34, 35]);
        let mut listed_book = book(34);
        listed_book.sell = vec![order(isk("4.00"), 100)];
        data.books = vec![listed_book];
        data.details.insert(34, detail(Some(70)));
        data.dest_orders = StationOrders {
            sells: BTreeMap::from([(34, vec![own_sell(1, 3), own_sell(2, 4)])]),
            buys: BTreeMap::new(),
        };

        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items.len(), 1);
        assert_eq!(inputs.left_out, 1);
        assert_eq!(inputs.items[0].type_id, 34);
        assert_eq!(inputs.items[0].listed, 7);
        assert_eq!(
            inputs.items[0].region_sold,
            Some(mop_core::restock::Sold::week(70))
        );

        data.details.insert(34, detail(Some(71)));
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(
            inputs.items[0].region_sold,
            Some(mop_core::restock::Sold::week(71))
        );
    }

    #[test]
    fn costs_come_from_sell_orders_or_a_bid_plus_its_rounded_up_fee() {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34, 35]);
        let mut sell_book = book(34);
        sell_book.sell = vec![order(isk("5.00"), 10), order(isk("4.00"), 20)];
        let mut buy_book = book(35);
        buy_book.best_bid = Some(isk("1,000.00"));
        data.books = vec![sell_book, buy_book];
        data.item_styles.insert(35, BuyStyle::BuyOrder);

        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.left_out, 0);
        assert_eq!(inputs.items.len(), 2);
        assert_eq!(inputs.items[0].unit_cost, isk("4.00"));
        assert_eq!(inputs.items[1].unit_cost, isk("1,031.03"));
        assert_eq!(inputs.items[1].unit_cost.ten_thousandths(), 10_310_300);
    }

    #[test]
    fn sell_order_items_carry_sorted_source_orders_and_keep_an_empty_source() {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34, 35]);
        let mut listed = book(34);
        listed.sell = vec![order(isk("5.00"), 20), order(isk("4.00"), 100)];
        let mut empty = book(35);
        empty.sell = Vec::new();
        data.books = vec![listed, empty];
        data.details.insert(34, detail(Some(240)));
        data.details.insert(35, detail(Some(70)));

        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.left_out, 0);
        assert_eq!(inputs.items.len(), 2);
        assert_eq!(
            inputs.items[0].sell_orders,
            Some(vec![order(isk("4.00"), 100), order(isk("5.00"), 20)])
        );
        assert_eq!(inputs.items[1].sell_orders, Some(Vec::new()));
        assert!(inputs.unknown_profit.contains(&35));
        let restocked = restock(&inputs.items, &RestockSettings::default()).expect("a restock");
        assert_eq!(
            (
                restocked.rows[0].to_buy,
                restocked.rows[0].cost,
                restocked.rows[0].cap
            ),
            (120, isk("500.00"), Some(CapReason::Listed))
        );
        assert_eq!(
            (
                restocked.rows[1].to_buy,
                restocked.rows[1].cost,
                restocked.rows[1].cap
            ),
            (0, Money::ZERO, Some(CapReason::Listed))
        );
    }

    #[test]
    fn profits_for_both_sell_styles_at_four_and_a_half_percent_tax_and_three_percent_fee() {
        let mut priced = book(34);
        priced.buy = vec![order(isk("120,000.00"), 10)];
        priced.best_ask = Some(isk("130,000.00"));
        let tax = Rate::from_ppm(45_000);
        let broker = BrokerFee::Npc(Rate::from_ppm(30_000));
        let cost = isk("100,000.00");

        let ways = sell_ways::unit_profits(&priced, cost, Money::ZERO, tax, broker);
        assert_eq!(ways.sell_now, Some(isk("14,600.00")));
        assert_eq!(ways.list, Some(isk("20,157.50")));
    }

    #[test]
    fn a_unit_listed_at_12_40_charges_the_broker_rate_not_the_order_minimum() {
        let mut priced = book(34);
        // Listed one step under the 12.41 ISK best ask, at 12.40 ISK.
        priced.best_ask = Some(isk("12.41"));
        let tax = Rate::from_ppm(33_700);
        let broker = BrokerFee::Npc(Rate::from_ppm(10_000));
        let ways = sell_ways::unit_profits(&priced, Money::ZERO, Money::ZERO, tax, broker);
        let unit_profit = ways.list.expect("a hub price");
        assert_eq!(unit_profit, Money::from_ten_thousandths(118_621));
        assert!(unit_profit > Money::ZERO);
    }

    #[test]
    fn no_hub_buyer_is_unknown_at_zero_and_a_loss_stays_negative() {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34, 35]);
        let mut no_buyer = book(34);
        no_buyer.sell = vec![order(isk("100.00"), 10)];
        let mut loss = book(35);
        loss.sell = vec![order(isk("100.00"), 10)];
        loss.buy = vec![order(isk("100.00"), 10)];
        data.books = vec![no_buyer, loss];

        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.left_out, 0);
        assert_eq!(inputs.unknown_profit, BTreeSet::from([34]));
        assert_eq!(inputs.items.len(), 2);
        assert_eq!(inputs.items[0].unit_profit, Money::ZERO);
        assert_eq!(inputs.items[1].unit_profit, isk("-7.50"));
        assert!(inputs.items[1].unit_profit < Money::ZERO);
    }

    #[test]
    fn an_unread_wallet_is_none_and_a_read_one_without_a_sale_is_zero() {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut sell_book = book(34);
        sell_book.sell = vec![order(isk("4.00"), 10)];
        data.books = vec![sell_book];

        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].your_sold_a_week, None);

        data.sales.sales = Some(Money::ZERO);
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].your_sold_a_week, Some(0));

        data.sales.items.insert(
            34,
            ItemSales {
                units: 70,
                region_units: None,
            },
        );
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].your_sold_a_week, Some(70));
    }

    #[test]
    fn an_overflowing_listed_sum_leaves_the_item_out() {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut sell_book = book(34);
        sell_book.sell = vec![order(isk("4.00"), 10)];
        data.books = vec![sell_book];
        data.dest_orders = StationOrders {
            sells: BTreeMap::from([(34, vec![own_sell(1, u64::MAX), own_sell(2, 1)])]),
            buys: BTreeMap::new(),
        };

        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert!(inputs.items.is_empty());
        assert_eq!(inputs.left_out, 1);
        assert!(inputs.unknown_profit.is_empty());
    }

    #[test]
    fn names_cover_stock_and_books_and_places_are_copied() {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut sell_book = book(34);
        sell_book.sell = vec![order(isk("4.00"), 10)];
        data.books = vec![sell_book, book(99)];

        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(
            inputs.names,
            BTreeMap::from([(34, "Type 34".to_owned()), (99, "Type 99".to_owned()),])
        );
        assert_eq!(
            (
                inputs.from.as_str(),
                inputs.to.as_str(),
                inputs.region.as_str(),
            ),
            ("Jita 4-4", "Amarr 8-8", "Domain")
        );
        assert_eq!(inputs.fees, FeeProfile::default());
    }

    #[test]
    fn shares_keep_the_given_order_and_skip_uncovered_characters() {
        let mut data = PageData::default();
        data.characters = BTreeSet::from([9001, 9002, 9003]);
        data.sales.sales = Some(isk("150.00"));
        data.sales.characters.insert(
            9001,
            CharacterSales {
                sales: Some(isk("100.00")),
                fees: Some(isk("20.00")),
                unmatched_fees: None,
                purchases: None,
            },
        );
        data.sales.characters.insert(
            9002,
            CharacterSales {
                sales: Some(isk("50.00")),
                fees: None,
                unmatched_fees: None,
                purchases: None,
            },
        );
        let characters = [
            (9002, "Rin".to_owned()),
            (9999, "Other".to_owned()),
            (9001, "Axillv".to_owned()),
            (9003, "Unread".to_owned()),
        ];

        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &characters,
            &Freight::NotCounted,
        );
        assert_eq!(
            inputs.shares,
            vec![
                Share {
                    name: "Rin".to_owned(),
                    sales: Some(isk("50.00")),
                    fees: None,
                    net: None,
                },
                Share {
                    name: "Axillv".to_owned(),
                    sales: Some(isk("100.00")),
                    fees: Some(isk("20.00")),
                    net: Some(isk("80.00")),
                },
                Share {
                    name: "Unread".to_owned(),
                    sales: None,
                    fees: None,
                    net: None,
                },
            ]
        );
    }

    #[test]
    fn cargo_and_budget_come_from_the_hub_or_the_chosen_presets() {
        let mut data = PageData::default();
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.cargo, volume(62_500));
        assert_eq!(inputs.budget, None);

        data.settings.cargo = Presets {
            unit: Unit::Volume,
            list: vec![Preset {
                name: "Custom".to_owned(),
                value: 80_000,
            }],
            default: 0,
            chosen: Choice::Preset(0),
        };
        data.cargo_pick = Choice::Preset(0);
        data.settings.budget.chosen = Choice::Preset(0);
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.cargo, volume(80_000));
        assert_eq!(inputs.budget, Some(isk("500,000,000.00")));

        data.hub = Some(Hub {
            cargo: volume(12_500),
            budget: Some(isk("250,000,000.00")),
            ..Hub::default()
        });
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.cargo, volume(12_500));
        assert_eq!(inputs.budget, Some(isk("250,000,000.00")));
    }

    #[test]
    fn freight_takes_the_unit_part_from_restock_profit() {
        // Hobgoblin II: 5 m³, bought at 762,300 ISK and sold into a 1,000,000 ISK buy order.
        // Sales tax 7.5%: net 925,000; profit before freight 925,000 - 762,300 = 162,700.
        // Card 300 ISK/m³ and 1% collateral: 300 * 5 = 1,500; 1% of 762,300 = 7,623;
        // unit freight 1,500 + 7,623 = 9,123 ISK; profit after freight 162,700 - 9,123 = 153,577.
        let mut data = PageData::default();
        data.stock = BTreeSet::from([587]);
        let mut hobgoblin = book(587);
        hobgoblin.unit_volume = volume(5);
        hobgoblin.sell = vec![order(isk("762,300.00"), 100)];
        hobgoblin.buy = vec![order(isk("1,000,000.00"), 100)];
        data.books = vec![hobgoblin];
        data.details.insert(587, detail(Some(70)));
        let card = RateCard {
            per_m3: Some(isk("300.00")),
            collateral: Some(Rate::parse_percent("1").expect("a rate")),
            ..RateCard::default()
        };
        data.hub = Some(Hub {
            hauling: Hauling::OwnRates,
            own_rates: card.clone(),
            ..Hub::default()
        });
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &freight,
        );
        assert_eq!(inputs.items.len(), 1);
        assert_eq!(inputs.items[0].unit_cost, isk("762,300.00"));
        assert_eq!(inputs.items[0].unit_profit, isk("153,577.00"));
        assert_eq!(inputs.values[&587].unit_value, isk("762,300.00"));
        assert_eq!(inputs.values[&587].unit_freight, isk("9,123.00"));

        // Not counted leaves today's profit, and Self is the same in profit.
        let plain = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(plain.items[0].unit_profit, isk("162,700.00"));
        let myself = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::Myself,
        );
        assert_eq!(myself.items[0].unit_profit, plain.items[0].unit_profit);
    }

    #[test]
    fn restock_keeps_a_row_that_loses_money_after_freight_and_keeps_to_buy() {
        // Tritanium: 1 m³, bought at 100 ISK and sold into a 110 ISK buy order.
        // Tax 7.5% on 110 = 8.25, net 101.75; profit before freight 1.75 ISK a unit.
        // Card 2 ISK/m³: freight 2 ISK a unit, profit after freight -0.25 ISK.
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut tritanium = book(34);
        tritanium.unit_volume = volume(1);
        tritanium.sell = vec![order(isk("100.00"), 1_000)];
        tritanium.buy = vec![order(isk("110.00"), 1_000)];
        data.books = vec![tritanium];
        data.details.insert(34, detail(Some(70)));
        let card = RateCard {
            per_m3: Some(isk("2.00")),
            ..RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &freight,
        );
        assert_eq!(inputs.items.len(), 1);
        assert_eq!(inputs.items[0].unit_profit, isk("-0.25"));
        let settings = RestockSettings::default();
        let restocked = restock(&inputs.items, &settings).expect("a restock");
        assert_eq!(restocked.rows.len(), 1);
        assert_eq!(restocked.rows[0].to_buy, 70);
        assert_eq!(restocked.rows[0].profit, isk("-17.50"));

        // Not counted keeps the same item, the same To buy and the old profit.
        let plain = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        let plain_restock = restock(&plain.items, &settings).expect("a restock");
        assert_eq!(plain_restock.rows[0].to_buy, restocked.rows[0].to_buy);
        assert_eq!(plain.items[0].unit_profit, isk("1.75"));
    }

    #[test]
    fn restock_makes_profit_unknown_when_one_unit_cannot_be_carried() {
        // Tritanium: 1 m³, bought at 100 ISK and sold into a 110 ISK buy order; profit 1.75.
        // Card contract limit 0.5 m³ cannot carry one unit, so the profit is unknown, not the
        // profit without freight.
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut tritanium = book(34);
        tritanium.unit_volume = volume(1);
        tritanium.sell = vec![order(isk("100.00"), 1_000)];
        tritanium.buy = vec![order(isk("110.00"), 1_000)];
        data.books = vec![tritanium];
        data.details.insert(34, detail(Some(70)));
        let card = RateCard {
            max_m3: Some(Volume::parse_decimal("0.5").expect("a volume")),
            ..RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &freight,
        );
        assert_eq!(inputs.items.len(), 1);
        assert_eq!(inputs.items[0].unit_profit, Money::ZERO);
        assert_eq!(inputs.unknown_profit, BTreeSet::from([34]));
        assert_eq!(inputs.values[&34].unit_freight, Money::ZERO);
        let restocked = restock(&inputs.items, &RestockSettings::default()).expect("a restock");
        assert_eq!(restocked.rows.len(), 1);
        assert_eq!(restocked.rows[0].to_buy, 70);
    }

    #[test]
    fn restock_keeps_a_hull_too_valuable_for_one_contract_unknown() {
        // A 1.2B ISK hull sold into a 1.5B buy order makes 187.5M before freight, but the
        // 1B contract limit cannot carry even one unit, so its profit is unknown.
        let mut data = PageData::default();
        data.stock = BTreeSet::from([587]);
        let mut hull = book(587);
        hull.unit_volume = volume(1);
        hull.sell = vec![order(isk("1,200,000,000.00"), 10)];
        hull.buy = vec![order(isk("1,500,000,000.00"), 10)];
        data.books = vec![hull];
        data.details.insert(587, detail(Some(70)));
        let card = RateCard {
            max_collateral: Some(isk("1,000,000,000.00")),
            ..RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &freight,
        );
        assert_eq!(inputs.items.len(), 1);
        assert_eq!(inputs.items[0].unit_profit, Money::ZERO);
        assert_eq!(inputs.unknown_profit, BTreeSet::from([587]));
        assert_eq!(inputs.values[&587].unit_freight, Money::ZERO);
        let plain = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(plain.items[0].unit_profit, isk("187,500,000.00"));
    }

    const NPC_STATION: i64 = 60_003_760;
    const STRUCTURE: i64 = 1_000_000_000_001;

    fn structure_hub() -> Hub {
        Hub {
            from_station: STRUCTURE,
            to_station: STRUCTURE,
            buy_structure_fee: Some(Rate::parse_percent("5").expect("a rate")),
            sell_structure_fee: Some(Rate::parse_percent("5").expect("a rate")),
            ..Hub::default()
        }
    }

    #[test]
    fn restock_unit_cost_with_a_buy_order_uses_the_structure_fee_and_scc() {
        // Bid at 10,000,000 ISK: 5% + 0.5% SCC = 550,000 fee, so unit cost is 10,550,000.
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut book = book(34);
        book.best_bid = Some(isk("9,999,000.00"));
        data.books = vec![book];
        data.hub = Some(Hub {
            buy_style: BuyStyle::BuyOrder,
            ..structure_hub()
        });
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].unit_cost, isk("10,550,000.00"));
        assert_eq!(inputs.values[&34].unit_value, isk("10,000,000.00"));

        // The same hub's fee at an NPC source station pays 3% = 300,000, not 550,000.
        data.hub = Some(Hub {
            buy_style: BuyStyle::BuyOrder,
            from_station: NPC_STATION,
            ..structure_hub()
        });
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].unit_cost, isk("10,300,000.00"));

        // A structure with no fee set on the hub also pays 300,000.
        data.hub = Some(Hub {
            buy_style: BuyStyle::BuyOrder,
            buy_structure_fee: None,
            ..structure_hub()
        });
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].unit_cost, isk("10,300,000.00"));
    }

    #[test]
    fn one_billion_sale_tax_difference_is_41_25_million() {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut priced = book(34);
        priced.unit_volume = volume(1);
        priced.sell = vec![order(isk("1.00"), 10)];
        priced.buy = vec![order(isk("1,000,000,000.00"), 100)];
        data.books = vec![priced];
        data.details.insert(34, detail(Some(70)));
        data.hub = Some(Hub::default());
        let profile = |accounting: u8| FeeProfile {
            buy: StationFees::from_settings(FeeSettings {
                accounting,
                ..FeeSettings::default()
            }),
            sell: StationFees::from_settings(FeeSettings {
                accounting,
                ..FeeSettings::default()
            }),
        };
        let high = build_with_profile(
            &data,
            &profile(5),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        let low = build_with_profile(
            &data,
            &profile(0),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(high.items[0].unit_profit, isk("966,249,999.00"));
        assert_eq!(low.items[0].unit_profit, isk("924,999,999.00"));
        let difference = high.items[0]
            .unit_profit
            .checked_sub(low.items[0].unit_profit)
            .expect("the tax difference");
        assert_eq!(difference, isk("41,250,000.00"));
    }

    #[test]
    fn restock_unit_profit_when_listing_uses_the_structure_fee_and_scc() {
        // Listing at 10,000,000 ISK in a 5% + 0.5% structure pays 550,000, not 300,000:
        // 10,000,000 - 750,000 tax - 550,000 fee - 8,000,000 cost = 700,000.
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut book = book(34);
        book.sell = vec![order(isk("8,000,000.00"), 100)];
        book.best_ask = Some(isk("10,000,001.00"));
        data.books = vec![book];
        data.hub = Some(Hub {
            sell_style: StoredSellMode::SellOrder,
            ..structure_hub()
        });
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].unit_profit, isk("700,000.00"));

        // At an NPC destination station it pays 3% = 300,000, so profit is 950,000.
        data.hub = Some(Hub {
            sell_style: StoredSellMode::SellOrder,
            to_station: NPC_STATION,
            ..structure_hub()
        });
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].unit_profit, isk("950,000.00"));

        // A structure with no fee set also pays 300,000.
        data.hub = Some(Hub {
            sell_style: StoredSellMode::SellOrder,
            sell_structure_fee: None,
            ..structure_hub()
        });
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        assert_eq!(inputs.items[0].unit_profit, isk("950,000.00"));
    }

    /// One 1 m³ item sold into a 1,000,000 ISK buy order, with `asks` at the source.
    fn margin_data(asks: &[(&str, u64)], margin_ppm: u32) -> PageData {
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut item = book(34);
        item.unit_volume = volume(1);
        item.sell = asks
            .iter()
            .map(|&(price, units)| order(isk(price), units))
            .collect();
        item.buy = vec![order(isk("1,000,000.00"), 100)];
        data.books = vec![item];
        data.details.insert(34, detail(Some(700)));
        data.margin = Some(Rate::from_ppm(margin_ppm));
        data
    }

    fn margin_units_of(data: &PageData, freight: &Freight) -> Option<u64> {
        let inputs = build(data, &FeeSettings::default(), &places(), name, &[], freight);
        inputs.items[0].margin_units
    }

    fn own_card(card: RateCard) -> Freight {
        Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        }
    }

    #[test]
    fn margin_and_profit_use_the_named_sellers_fees() {
        // Accounting 5 leaves 3.375% tax on the 1,000,000 ISK sale, so 966,250 net. A 5% margin
        // keeps 50,000, so 916,250 is the dearest price that passes. Without skills the tax is
        // 7.5% and the dearest passing price is 875,000.
        let asks = [
            ("875,000.00", 10),
            ("900,000.00", 10),
            ("916,250.00", 10),
            ("916,250.0001", 10),
        ];
        let data = margin_data(&asks, 50_000);
        let typed = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        let seller = StationFees {
            source: mop_store::FeeSource::Character {
                id: 90_000_001,
                name: "Seller".to_owned(),
            },
            named: true,
            ..StationFees::from_settings(FeeSettings {
                accounting: 5,
                ..FeeSettings::default()
            })
        };
        let fees = FeeProfile {
            buy: StationFees::default(),
            sell: seller,
        };
        let named = build_with_profile(&data, &fees, &places(), name, &[], &Freight::NotCounted);
        assert_eq!(typed.items[0].margin_units, Some(10));
        assert_eq!(typed.items[0].unit_profit, isk("50,000.00"));
        assert_eq!(named.items[0].margin_units, Some(30));
        assert_eq!(named.items[0].unit_profit, isk("91,250.00"));
    }

    #[test]
    fn margin_stops_at_the_first_source_order_that_earns_too_little() {
        // Sales tax 7.5% on 1,000,000 leaves 925,000. 5% of the price is 50,000, so 875,000
        // is the dearest price that passes.
        let asks = [("800,000.00", 10), ("875,000.00", 10), ("875,000.0001", 10)];
        let data = margin_data(&asks, 50_000);
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), Some(20));
        // At 0% an exact break-even passes: 925,000 bought, 925,000 earned.
        let data = margin_data(&[("925,000.00", 10), ("925,000.0001", 10)], 0);
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), Some(10));
        // No margin asked, nothing tested.
        let mut data = margin_data(&asks, 0);
        data.margin = None;
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), None);
    }

    #[test]
    fn margin_counts_each_orders_own_freight_and_collateral() {
        // 1% collateral is 8,000, 9,000 and 9,200 on the three prices. Profit before freight is
        // 125,000, 25,000 and 5,000; after it 117,000, 16,000 and -4,200.
        let asks = [("800,000.00", 10), ("900,000.00", 10), ("920,000.00", 10)];
        let card = own_card(RateCard {
            collateral: Some(Rate::parse_percent("1").expect("a rate")),
            ..RateCard::default()
        });
        let data = margin_data(&asks, 0);
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), Some(30));
        assert_eq!(margin_units_of(&data, &card), Some(20));
        // 2% of the price is 20,000: the second order passes only without collateral.
        let data = margin_data(&asks, 20_000);
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), Some(20));
        assert_eq!(margin_units_of(&data, &card), Some(10));
        // Freight that is not known is not taken off.
        let unknown = Freight::Unknown("no route".to_owned());
        assert_eq!(margin_units_of(&data, &unknown), Some(20));

        // A contract limit of 850,000 cannot carry the dearer units, so their orders are judged
        // before freight: the 920,000 order earns 5,000 (0.5%), under 2% (20,000), and fails.
        let limited = own_card(RateCard {
            max_collateral: Some(isk("850,000.00")),
            ..RateCard::default()
        });
        let data = margin_data(&asks, 20_000);
        assert_eq!(margin_units_of(&data, &limited), Some(20));
        // At 0% the 920,000 order earns 5,000 and passes. A 5,000,000 ask loses 4,075,000 a
        // unit before freight (925,000 - 5,000,000), so the limit cannot carry it past the test.
        let dear = [
            ("800,000.00", 10),
            ("900,000.00", 10),
            ("920,000.00", 10),
            ("5,000,000.00", 10),
        ];
        let data = margin_data(&dear, 0);
        assert_eq!(margin_units_of(&data, &limited), Some(30));
        // It cannot carry even the cheapest: the first unit's profit is unknown and nothing is tested.
        let none = own_card(RateCard {
            max_collateral: Some(isk("1.00")),
            ..RateCard::default()
        });
        assert_eq!(margin_units_of(&data, &none), None);
    }

    #[test]
    fn margin_tests_the_way_the_row_is_marked() {
        // List: one step under 1,200,000 is 1,199,000; 7.5% tax and 3% broker leave
        // 1,073,105. 5% of 1,199,000 is 59,950: 1,000,000 earns 73,105 and 1,020,000 earns
        // 53,105. Selling now leaves 925,000, so both lose.
        let mut data = margin_data(&[("1,000,000.00", 5), ("1,020,000.00", 5)], 50_000);
        data.books[0].best_ask = Some(isk("1,200,000.00"));
        data.any_item_sells.insert(34, StoredSellMode::SellOrder);
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), Some(5));
        data.any_item_sells.insert(34, StoredSellMode::BuyOrders);
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), Some(0));
        let inputs = build(
            &data,
            &FeeSettings::default(),
            &places(),
            name,
            &[],
            &Freight::NotCounted,
        );
        let restocked = restock(&inputs.items, &RestockSettings::default()).expect("a restock");
        assert_eq!(
            (restocked.rows[0].to_buy, restocked.rows[0].cap),
            (0, Some(CapReason::Margin))
        );
    }

    /// Accounting 5 and a 1% broker, with the hub marked to list and one buyer at 8,000 ISK.
    fn listing_data(asks: &[(&str, u64)], margin_ppm: u32, middle: Option<&str>) -> PageData {
        let mut data = margin_data(asks, margin_ppm);
        data.any_item_sells.insert(34, StoredSellMode::SellOrder);
        data.books[0].buy = vec![order(isk("8,000.00"), 1_000)];
        data.details.get_mut(&34).expect("a detail").margin_middle = middle.map(isk);
        data
    }

    fn listing_build(data: &PageData) -> PageInputs {
        let fees = FeeSettings {
            accounting: 5,
            broker_override: Some(Rate::from_ppm(10_000)),
            ..FeeSettings::default()
        };
        build(data, &fees, &places(), name, &[], &Freight::NotCounted)
    }

    fn units_and_stand(data: &PageData) -> (Option<u64>, Option<Stand>) {
        let inputs = listing_build(data);
        let item = inputs.items.first().expect("the item");
        (item.margin_units, inputs.stands.get(&34).copied())
    }

    fn stand_of(data: &PageData) -> Option<Stand> {
        units_and_stand(data).1
    }

    #[test]
    fn margin_without_a_listing_uses_the_hub_median() {
        let median = Some(Stand::Median(isk("14,500.00")));
        let asks = [("10,000.00", 247)];
        let data = listing_data(&asks, 200_000, Some("14,500.00"));
        assert_eq!(units_and_stand(&data), (Some(247), median));
        let data = listing_data(&asks, 300_000, Some("14,500.00"));
        assert_eq!(units_and_stand(&data), (Some(0), median));

        let asks = [("9,500.00", 100), ("10,000.00", 147)];
        let data = listing_data(&asks, 0, Some("10,400.00"));
        let median = Some(Stand::Median(isk("10,400.00")));
        assert_eq!(units_and_stand(&data), (Some(100), median));
    }

    #[test]
    fn margin_without_any_price_buys_as_before_and_says_so() {
        let data = listing_data(&[("10,000.00", 247)], 200_000, None);
        assert_eq!(units_and_stand(&data), (None, Some(Stand::NoPrice)));
    }

    #[test]
    fn margin_takes_the_hub_listing_before_the_median() {
        let mut data = listing_data(&[("10,000.00", 247)], 0, Some("14,500.00"));
        data.any_item_sells.clear();
        data.books[0].buy = Vec::new();
        data.books[0].best_ask = Some(isk("9,000.00"));
        assert_eq!(units_and_stand(&data), (Some(0), None));
    }

    #[test]
    fn no_margin_tests_and_tags_nothing() {
        let mut data = listing_data(&[("10,000.00", 247)], 0, None);
        data.margin = None;
        assert_eq!(units_and_stand(&data), (None, None));
    }

    #[test]
    fn a_listing_nets_the_price_less_tax_and_broker() {
        let net = |price: &str| {
            let tax = Rate::from_ppm(33_700);
            let broker = BrokerFee::Npc(Rate::from_ppm(10_000));
            sell_ways::listing_profit(isk(price), Money::ZERO, Money::ZERO, tax, broker)
        };
        assert_eq!(net("14,500.00"), Some(isk("13,866.35")));
        assert_eq!(net("10,400.00"), Some(isk("9,945.52")));
        assert_eq!(net("8,999.00"), Some(isk("8,605.7437")));
    }

    #[test]
    fn margin_leaves_an_item_without_a_sale_price_alone() {
        let mut data = margin_data(&[("2,000,000.00", 5)], 0);
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), Some(0));
        data.books[0].buy = Vec::new();
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), None);
        assert_eq!(stand_of(&data), Some(Stand::NoPrice));
        let data = margin_data(&[], 0);
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), None);
    }

    #[test]
    fn margin_tests_a_buy_order_item_with_its_fee() {
        // The bid is one step over 1,000: 1,001, and 3% broker makes it 1,031.03. Selling into
        // a 1,200 buy order leaves 1,110 after 7.5% tax: 78.97 a unit, over 5% (60).
        let mut data = PageData::default();
        data.stock = BTreeSet::from([34]);
        let mut item = book(34);
        item.best_bid = Some(isk("1,000.00"));
        item.buy = vec![order(isk("1,200.00"), 100)];
        data.books = vec![item];
        data.details.insert(34, detail(Some(70)));
        data.item_styles.insert(34, BuyStyle::BuyOrder);
        data.margin = Some(Rate::from_ppm(50_000));
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), None);
        // 1,120 leaves 1,036: 4.97 a unit, under 5% (56) and over 0%.
        data.books[0].buy = vec![order(isk("1,120.00"), 100)];
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), Some(0));
        data.margin = Some(Rate::from_ppm(0));
        assert_eq!(margin_units_of(&data, &Freight::NotCounted), None);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one self-contained setup of a store, game data station, two characters and the resolved profile"
    )]
    fn best_skilled_buy_side_uses_the_same_seller_at_the_source_station() {
        use std::path::Path;

        use mop_core::fees::{Standing, npc_broker_rate};
        use mop_store::{CharacterStanding, FeeSource, StandingKind, Store};

        let dir = tempfile::tempdir().expect("a temporary directory");
        let mut store = Store::open(&dir.path().join("user.sqlite"), 1_000)
            .expect("the store opens")
            .store;
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        mop_sde::import(&source, &db).expect("the fixture imports");
        let conn = rusqlite::Connection::open(&db).expect("the game data opens");
        conn.execute(
            "INSERT INTO stations (id, name, system_id, owner_id, faction_id) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                60_008_494_i64,
                "Amarr VIII (Oris) - Emperor Family Academy",
                30_002_187_i64,
                1_000_061_i64,
                500_003_i64
            ],
        )
        .expect("the Amarr station is named");
        drop(conn);
        let sde = Sde::open(&db).expect("the fixture opens");

        let kessa_skills = BTreeMap::from([(16_622_u32, 5), (3_446, 5)]);
        store
            .save_character_skills(90_000_011, "Kessa Dorn", &kessa_skills, 1_000)
            .expect("Kessa skills");
        store
            .save_character_standings(
                90_000_011,
                "Kessa Dorn",
                &[CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_003,
                    standing: Standing::from_hundredths(200).expect("standing"),
                }],
                1_000,
            )
            .expect("Kessa standings");
        store
            .save_character_skills(90_000_012, "Tamo Rhul", &kessa_skills, 1_000)
            .expect("Tamo skills");
        store
            .save_character_standings(
                90_000_012,
                "Tamo Rhul",
                &[
                    CharacterStanding {
                        from: StandingKind::Faction,
                        from_id: 500_001,
                        standing: Standing::from_hundredths(523).expect("standing"),
                    },
                    CharacterStanding {
                        from: StandingKind::NpcCorp,
                        from_id: 1_000_035,
                        standing: Standing::from_hundredths(610).expect("standing"),
                    },
                ],
                1_000,
            )
            .expect("Tamo standings");

        let profile = resolve_profile(
            &mut store,
            Some(&sde),
            60_003_760,
            60_008_494,
            None,
            &BTreeSet::new(),
            &[
                (90_000_012, "Tamo Rhul".to_owned()),
                (90_000_011, "Kessa Dorn".to_owned()),
            ],
            FeeSettings::default(),
        )
        .expect("the profile");
        let kessa = FeeSource::Character {
            id: 90_000_011,
            name: "Kessa Dorn".to_owned(),
        };
        assert_eq!(profile.sell.source, kessa);
        assert_eq!(profile.sell.settings.accounting, 5);
        assert_eq!(sales_rate(profile.sell_settings()), Rate::from_ppm(33_750));
        assert_eq!(
            books::broker_rate(profile.sell_settings()),
            Rate::from_ppm(14_400)
        );
        assert_eq!(profile.buy.source, kessa);
        assert_eq!(
            books::broker_rate(profile.buy_settings()),
            Rate::from_ppm(15_000),
            "the source uses Kessa's Jita fee, not Tamo's better 1.2211%"
        );
        assert_eq!(
            npc_broker_rate(
                5,
                Standing::from_hundredths(523).expect("standing"),
                Standing::from_hundredths(610).expect("standing"),
            )
            .expect("rate"),
            Rate::from_ppm(12_211)
        );
    }
}
