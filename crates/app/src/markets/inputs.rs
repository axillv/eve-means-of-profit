//! The values the Markets page's two views need, worked out once from one load of the page data.
//!
//! No drawing here: Restock and Explore take these and show them.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::fees::{BrokerFee, FeeError, instant_sell, sell_order};
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::price_step::one_step_under;
use mop_core::restock::RestockItem;
use mop_core::volume::Volume;
use mop_store::FeeSettings;
use mop_store::hubs::{BuyStyle, Hub};
use mop_store::orders::OwnOrder;
use mop_store::plans::SellMode as StoredSellMode;

use crate::kit::presets::{Choice, Presets};

use super::books::{Book, broker_rate, sales_rate};
use super::buy_style;
use super::data::PageData;
use super::settings_store;

/// Ten-thousandths of a unit in one whole m³.
const TEN_THOUSANDTHS_PER_M3: i64 = 10_000;
/// Parts per million in one whole rate.
const PPM: i128 = 1_000_000;
/// The largest part of a million below one whole ppm, for rounding a rate product up.
const PPM_ROUND_UP: i128 = 999_999;
/// Days in a week, which turns a week's units sold into a day's.
const DAYS_PER_WEEK: u64 = 7;

/// Owned values worked out from one load of the page data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageInputs {
    /// One per stock type with a book and a known cost, by type id.
    ///
    /// `RestockItem::your_sold_a_day` is `None` when the wallets were not read and `Some(0)`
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
    /// The fee settings the values were worked out with.
    pub fees: FeeSettings,
    /// The hold size the run uses.
    pub cargo: Volume,
    /// The budget the run uses, when it has one.
    pub budget: Option<Money>,
    /// One share per covered character, in the caller's order.
    pub shares: Vec<Share>,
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

/// Works out the owned values of one load of the page data.
pub fn build(
    data: &PageData,
    fees: &FeeSettings,
    places: &Places,
    names: impl Fn(TypeId) -> String,
    characters: &[(u64, String)],
) -> PageInputs {
    let default_hub = Hub::default();
    let hub = data.hub.as_ref().unwrap_or(&default_hub);
    let tax = sales_rate(fees);
    let broker_ppm = broker_rate(fees);
    let broker = BrokerFee::Npc(broker_ppm);

    let (items, unknown_profit) = stock_items(data, hub, tax, broker_ppm, broker);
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
        fees: *fees,
        cargo,
        budget,
        shares,
    }
}

/// One item per stock type with a book and a known cost, and the stock types with no hub price.
fn stock_items(
    data: &PageData,
    hub: &Hub,
    tax: Rate,
    broker_ppm: Rate,
    broker: BrokerFee,
) -> (Vec<RestockItem>, BTreeSet<TypeId>) {
    let mut items = Vec::new();
    let mut unknown_profit = BTreeSet::new();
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
        let Some(unit_cost) = unit_cost(book, style, broker_ppm) else {
            continue;
        };
        let (unit_profit, unknown) = match profit(book, hub.sell_style, unit_cost, tax, broker) {
            Err(_) => continue,
            Ok(None) => (Money::ZERO, true),
            Ok(Some(profit)) => (profit, false),
        };
        if unknown {
            unknown_profit.insert(type_id);
        }
        let region_sold_a_day = data
            .details
            .get(&type_id)
            .and_then(|detail| detail.sold_a_week)
            .and_then(|week| week.checked_div(DAYS_PER_WEEK));
        let your_sold_a_day = if data.sales.sales.is_some() {
            let units = data
                .sales
                .items
                .get(&type_id)
                .map_or(0, |sales| sales.units);
            units.checked_div(DAYS_PER_WEEK)
        } else {
            None
        };
        items.push(RestockItem {
            type_id,
            listed,
            region_sold_a_day,
            your_sold_a_day,
            unit_cost,
            unit_profit,
            unit_volume: book.unit_volume,
        });
    }
    (items, unknown_profit)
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

/// What one unit costs to buy at the source: from the cheapest sell order, or a buy order's bid
/// plus the broker fee on it.
fn unit_cost(book: &Book, style: BuyStyle, broker: Rate) -> Option<Money> {
    match style {
        BuyStyle::SellOrders => book.sell.iter().map(|order| order.price).min(),
        BuyStyle::BuyOrder => {
            let bid = buy_style::bid(book)?;
            let fee = fee_up(bid, broker)?;
            bid.checked_add(fee)
        }
    }
}

/// `price` times `rate`, rounded up to a ten-thousandth so it is never below the exact fee.
fn fee_up(price: Money, rate: Rate) -> Option<Money> {
    if price < Money::ZERO {
        return None;
    }
    let product = i128::from(price.ten_thousandths()).checked_mul(i128::from(rate.ppm()))?;
    let fee = product.checked_add(PPM_ROUND_UP)?.checked_div(PPM)?;
    i64::try_from(fee).ok().map(Money::from_ten_thousandths)
}

/// What one unit brings at the hub after fees minus `unit_cost`, or `None` when the hub holds no
/// price for the item. A negative result is a loss.
fn profit(
    book: &Book,
    sell_style: StoredSellMode,
    unit_cost: Money,
    tax: Rate,
    broker: BrokerFee,
) -> Result<Option<Money>, FeeError> {
    let net = match sell_style {
        StoredSellMode::BuyOrders => {
            let Some(price) = book.buy.iter().map(|order| order.price).max() else {
                return Ok(None);
            };
            instant_sell(price, tax)?.net
        }
        StoredSellMode::SellOrder => {
            let Some(price) = book.best_ask.and_then(one_step_under) else {
                return Ok(None);
            };
            sell_order(price, broker, tax)?.net
        }
    };
    net.checked_sub(unit_cost)
        .map(Some)
        .ok_or(FeeError::Overflow)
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

#[cfg(test)]
mod tests {
    use mop_core::money::{Money, Rate};
    use mop_core::trade_route::Order;
    use mop_core::volume::Volume;
    use mop_store::FeeSettings;
    use mop_store::hub_sales::{CharacterSales, ItemSales};
    use mop_store::hubs::{BuyStyle, Hub};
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
    fn stock_without_a_book_is_left_out_and_rates_are_whole_days() {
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

        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
        assert_eq!(inputs.items.len(), 1);
        assert_eq!(inputs.left_out, 1);
        assert_eq!(inputs.items[0].type_id, 34);
        assert_eq!(inputs.items[0].listed, 7);
        assert_eq!(inputs.items[0].region_sold_a_day, Some(10));

        data.details.insert(34, detail(Some(71)));
        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
        assert_eq!(inputs.items[0].region_sold_a_day, Some(10));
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

        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
        assert_eq!(inputs.left_out, 0);
        assert_eq!(inputs.items.len(), 2);
        assert_eq!(inputs.items[0].unit_cost, isk("4.00"));
        assert_eq!(inputs.items[1].unit_cost, isk("1,031.03"));
        assert_eq!(inputs.items[1].unit_cost.ten_thousandths(), 10_310_300);
    }

    #[test]
    fn profits_for_both_sell_styles_at_four_and_a_half_percent_tax_and_three_percent_fee() {
        let mut priced = book(34);
        priced.buy = vec![order(isk("120,000.00"), 10)];
        priced.best_ask = Some(isk("130,000.00"));
        let tax = Rate::from_ppm(45_000);
        let broker = BrokerFee::Npc(Rate::from_ppm(30_000));
        let cost = isk("100,000.00");

        let sell_now = profit(&priced, StoredSellMode::BuyOrders, cost, tax, broker)
            .expect("a profit")
            .expect("a hub price");
        assert_eq!(sell_now, isk("14,600.00"));

        let list = profit(&priced, StoredSellMode::SellOrder, cost, tax, broker)
            .expect("a profit")
            .expect("a hub price");
        assert_eq!(list, isk("20,157.50"));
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

        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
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

        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
        assert_eq!(inputs.items[0].your_sold_a_day, None);

        data.sales.sales = Some(Money::ZERO);
        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
        assert_eq!(inputs.items[0].your_sold_a_day, Some(0));

        data.sales.items.insert(
            34,
            ItemSales {
                units: 70,
                region_units: None,
            },
        );
        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
        assert_eq!(inputs.items[0].your_sold_a_day, Some(10));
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

        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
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

        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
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
        assert_eq!(inputs.fees, FeeSettings::default());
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

        let inputs = build(&data, &FeeSettings::default(), &places(), name, &characters);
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
        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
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
        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
        assert_eq!(inputs.cargo, volume(80_000));
        assert_eq!(inputs.budget, Some(isk("500,000,000.00")));

        data.hub = Some(Hub {
            cargo: volume(12_500),
            budget: Some(isk("250,000,000.00")),
            ..Hub::default()
        });
        let inputs = build(&data, &FeeSettings::default(), &places(), name, &[]);
        assert_eq!(inputs.cargo, volume(12_500));
        assert_eq!(inputs.budget, Some(isk("250,000,000.00")));
    }
}
