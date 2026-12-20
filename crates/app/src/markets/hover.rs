//! The hover receipt of a Restock or Explore row: the asks, the player's position, demand,
//! tags, restock lines, profits and buys, laid out from data the caller already worked out.

use egui::Ui;
use mop_core::fees::{BrokerFee, broker_charge};
use mop_core::money::Money;
use mop_core::price_step::one_step_under;
use mop_store::FeeSettings;
use mop_store::hub_sales::ItemSales;
use mop_store::orders::OwnOrder;

use super::books::{Book, BookDetail, broker_rate};
use super::buy_style::Style as BuyStyle;
use super::flags::Tag;
use crate::kit::notes::{self, Receipt};
use crate::orders::rows::grouped;
use crate::theme::Style;

/// The literal value of a line whose number could not be worked out.
const MISSING: &str = "Missing";
/// The demand share line's label.
const SHARE_LABEL: &str = "Share (7d, all trades, both sides)";

/// The restock part of a hover receipt: the lines the Restock row worked out, what capped the
/// quantity, and how many units to buy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restock<'a> {
    pub lines: &'a [(&'a str, &'a str)],
    pub cap_label: &'a str,
    pub to_buy: Option<u64>,
}

/// Everything the one hover receipt shows, passed in rather than read or worked out here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverData<'a> {
    pub title: &'a str,
    pub kind: &'a str,
    pub book: &'a Book,
    pub detail: &'a BookDetail,
    pub own_sells: &'a [OwnOrder],
    pub item_sales: Option<&'a ItemSales>,
    pub character_sales: &'a [(&'a str, Option<Money>)],
    pub region_name: &'a str,
    pub tags: &'a [Tag],
    pub fees: &'a FeeSettings,
    pub profit_sell_now: Option<Money>,
    pub profit_list: Option<Money>,
    pub sell_list: bool,
    pub buy_now: Option<Money>,
    pub buy_order: Option<Money>,
    pub buy_style: BuyStyle,
    pub restock: Option<Restock<'a>>,
    pub source: &'a str,
}

/// Draws the one hover receipt for a Restock or Explore row.
pub fn show(ui: &mut Ui, style: &Style, data: &HoverData<'_>) {
    let (lines, total) = build(data);
    let borrowed: Vec<(&str, &str)> = lines
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect();
    notes::receipt(
        ui,
        style,
        &Receipt {
            title: data.title,
            subtitle: Some(data.kind),
            lines: &borrowed,
            total: (total.0.as_str(), total.1.as_str()),
            source: data.source,
        },
    );
}

/// The owned lines and total of the receipt, in order.
fn build(data: &HoverData<'_>) -> (Vec<(String, String)>, (String, String)) {
    let mut lines: Vec<(String, String)> = Vec::new();
    let asks = push_asks(&mut lines, data);
    push_position(&mut lines, data, &asks);
    push_demand(&mut lines, data);
    push_tags_and_restock(&mut lines, data);
    push_profits_and_buys(&mut lines, data);
    (lines, total(data))
}

/// The hub's serving sell orders, sorted by price then order id, each marked when the player owns
/// the order.
fn push_asks(lines: &mut Vec<(String, String)>, data: &HoverData<'_>) -> Vec<(u64, Money, u64)> {
    let mut asks: Vec<(u64, Money, u64)> = data.detail.sell.clone();
    asks.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    if asks.is_empty() {
        lines.push(("Hub sell orders".to_owned(), "None listed".to_owned()));
    } else {
        for (id, price, units) in &asks {
            let mut value = format!("{} units", grouped(*units));
            if is_own(data.own_sells, *id) {
                value.push_str(" · yours");
            }
            lines.push((price.format_isk(), value));
        }
    }
    asks
}

/// Where the player's cheapest sell order stands, and what moving it to first place costs.
fn push_position(
    lines: &mut Vec<(String, String)>,
    data: &HoverData<'_>,
    asks: &[(u64, Money, u64)],
) {
    if data.own_sells.is_empty() {
        lines.push(("Position".to_owned(), "Not listed".to_owned()));
        return;
    }
    let Some(cheapest_own) = data.own_sells.iter().map(|order| order.price).min() else {
        return;
    };
    let ahead: Vec<&(u64, Money, u64)> = asks
        .iter()
        .filter(|(id, price, _)| !is_own(data.own_sells, *id) && *price < cheapest_own)
        .collect();
    let position = u64::try_from(ahead.len())
        .ok()
        .and_then(|count| count.checked_add(1));
    lines.push((
        "Position".to_owned(),
        position.map_or_else(|| MISSING.to_owned(), grouped),
    ));
    let ahead_units = ahead
        .iter()
        .try_fold(0_u64, |sum, (_, _, units)| sum.checked_add(*units));
    lines.push((
        "Units ahead".to_owned(),
        ahead_units.map_or_else(|| MISSING.to_owned(), grouped),
    ));
    if ahead.is_empty() {
        return;
    }
    let cheapest_ahead = ahead.iter().map(|(_, price, _)| *price).min();
    let first = cheapest_ahead.and_then(one_step_under);
    lines.push((
        "First place".to_owned(),
        first.map_or_else(|| MISSING.to_owned(), |price| price.format_isk()),
    ));
    let Some(first) = first else {
        return;
    };
    let own_units = data
        .own_sells
        .iter()
        .try_fold(0_u64, |sum, order| sum.checked_add(order.volume_remain));
    let fee = own_units
        .and_then(|units| first.checked_mul_qty(units))
        .and_then(|gross| broker_charge(gross, BrokerFee::Npc(broker_rate(data.fees))).ok())
        .and_then(|charge| charge.total());
    lines.push(("Repost fee".to_owned(), money_text(fee)));
}

/// The player's sales rate, each character's sales, their share and the region's sales.
fn push_demand(lines: &mut Vec<(String, String)>, data: &HoverData<'_>) {
    let region_label = format!("Region 7d incl. {}", data.region_name);
    match data.item_sales {
        None => {
            lines.push(("Your rate".to_owned(), "No sales yet".to_owned()));
            lines.push((SHARE_LABEL.to_owned(), MISSING.to_owned()));
            lines.push((region_label, MISSING.to_owned()));
        }
        Some(sales) => {
            lines.push(("Your units sold (7d)".to_owned(), grouped(sales.units)));
            for (name, money) in data.character_sales {
                lines.push(((*name).to_owned(), money_text(*money)));
            }
            let share = sales
                .region_units
                .filter(|units| *units > 0)
                .and_then(|region| {
                    i128::from(sales.units)
                        .checked_mul(100)?
                        .checked_div(i128::from(region))
                })
                .map_or_else(|| MISSING.to_owned(), |percent| format!("{percent}%"));
            lines.push((SHARE_LABEL.to_owned(), share));
            lines.push((
                region_label,
                sales
                    .region_units
                    .map_or_else(|| MISSING.to_owned(), grouped),
            ));
        }
    }
}

fn push_tags_and_restock(lines: &mut Vec<(String, String)>, data: &HoverData<'_>) {
    for tag in data.tags {
        lines.push((tag.word.to_owned(), tag.hover.clone()));
    }
    if let Some(restock) = data.restock {
        for (label, value) in restock.lines {
            lines.push(((*label).to_owned(), (*value).to_owned()));
        }
        lines.push(("Capped by".to_owned(), restock.cap_label.to_owned()));
    }
}

fn push_profits_and_buys(lines: &mut Vec<(String, String)>, data: &HoverData<'_>) {
    lines.push(("Sell now".to_owned(), money_text(data.profit_sell_now)));
    lines.push(("List".to_owned(), money_text(data.profit_list)));
    let buy_now_label = if data.buy_style == BuyStyle::SellOrders {
        "Buy now (current)"
    } else {
        "Buy now"
    };
    let buy_order_label = if data.buy_style == BuyStyle::BuyOrder {
        "Buy order (current)"
    } else {
        "Buy order"
    };
    lines.push((buy_now_label.to_owned(), money_text(data.buy_now)));
    lines.push((buy_order_label.to_owned(), money_text(data.buy_order)));
    let saves = data
        .buy_now
        .and_then(|now| data.buy_order.and_then(|order| now.checked_sub(order)));
    lines.push(("Buy order saves".to_owned(), money_text(saves)));
    lines.push(("Buy style".to_owned(), "Right-click to switch".to_owned()));
}

fn total(data: &HoverData<'_>) -> (String, String) {
    match data.restock {
        Some(restock) => (
            "To buy".to_owned(),
            restock.to_buy.map_or_else(|| MISSING.to_owned(), grouped),
        ),
        None => {
            let profit = if data.sell_list {
                data.profit_list
            } else {
                data.profit_sell_now
            };
            ("Profit/unit".to_owned(), money_text(profit))
        }
    }
}

/// Whether `order_id` is one of the player's own sell orders.
fn is_own(own_sells: &[OwnOrder], order_id: u64) -> bool {
    own_sells
        .iter()
        .any(|order| u64::try_from(order.order_id).ok() == Some(order_id))
}

/// An amount in ISK, or the literal `Missing` when the caller has none.
fn money_text(amount: Option<Money>) -> String {
    amount.map_or_else(|| MISSING.to_owned(), |money| money.format_isk())
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_core::money::Rate;
    use mop_core::volume::Volume;

    use super::*;
    use crate::kit::marks::Tone;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn book() -> Book {
        Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
            sold_a_day: Some(14),
            source_sold_a_day: Some(14),
            best_bid: Some(isk("62.00")),
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: Some(isk("63.00")),
        }
    }

    const RESTOCK_LINES: &[(&str, &str)] = &[
        ("Sold/day", "45"),
        ("Stock", "7 days"),
        ("Wanted", "315"),
        ("Listed", "-22"),
    ];

    struct Fixture {
        book: Book,
        detail: BookDetail,
        own: Vec<OwnOrder>,
        item: Option<ItemSales>,
        chars: Vec<(&'static str, Option<Money>)>,
        tags: Vec<Tag>,
        fees: FeeSettings,
        profit_sell_now: Option<Money>,
        profit_list: Option<Money>,
        sell_list: bool,
        buy_now: Option<Money>,
        buy_order: Option<Money>,
        buy_style: BuyStyle,
        restock: Option<Restock<'static>>,
        kind: &'static str,
        title: &'static str,
        region: &'static str,
        source: &'static str,
    }

    impl Fixture {
        fn data(&self) -> HoverData<'_> {
            HoverData {
                title: self.title,
                kind: self.kind,
                book: &self.book,
                detail: &self.detail,
                own_sells: &self.own,
                item_sales: self.item.as_ref(),
                character_sales: &self.chars,
                region_name: self.region,
                tags: &self.tags,
                fees: &self.fees,
                profit_sell_now: self.profit_sell_now,
                profit_list: self.profit_list,
                sell_list: self.sell_list,
                buy_now: self.buy_now,
                buy_order: self.buy_order,
                buy_style: self.buy_style,
                restock: self.restock,
                source: self.source,
            }
        }
    }

    fn fixture_a() -> Fixture {
        Fixture {
            book: book(),
            detail: BookDetail {
                source_middle: Some(isk("64.00")),
                source_sold_a_week: Some(98),
                sold_a_week: Some(280),
                sell: vec![
                    (7001, isk("63.00"), 500),
                    (7002, isk("65.00"), 100),
                    (7000, isk("60.01"), 250),
                ],
            },
            own: vec![OwnOrder {
                order_id: 7002,
                character_id: 9001,
                price: isk("65.00"),
                volume_remain: 100,
            }],
            item: Some(ItemSales {
                units: 14,
                region_units: Some(280),
            }),
            chars: vec![("Ava", Some(isk("1000.00"))), ("Ben", Some(isk("500.00")))],
            tags: vec![Tag {
                word: "Spike",
                tone: Tone::Warn,
                hover: "Spike: source 25%, hub 31%".to_owned(),
            }],
            fees: FeeSettings {
                broker_override: Some(Rate::from_ppm(25_000)),
                ..FeeSettings::default()
            },
            profit_sell_now: Some(isk("10.00")),
            profit_list: Some(isk("12.50")),
            sell_list: false,
            buy_now: Some(isk("62.50")),
            buy_order: Some(isk("60.00")),
            buy_style: BuyStyle::BuyOrder,
            restock: None,
            kind: "Explore",
            title: "Hobgoblin II",
            region: "Rens",
            source: "Rens sell, ESI, 4 min ago",
        }
    }

    fn fixture_b() -> Fixture {
        let mut fixture = fixture_a();
        fixture.detail.sell.clear();
        fixture.own.clear();
        fixture.tags.clear();
        fixture.chars.clear();
        fixture.item = None;
        fixture.profit_sell_now = None;
        fixture.profit_list = Some(isk("12.50"));
        fixture.sell_list = true;
        fixture.buy_now = None;
        fixture.buy_order = Some(isk("60.00"));
        fixture.buy_style = BuyStyle::SellOrders;
        fixture.region = "Rens";
        fixture
    }

    fn has(lines: &[(String, String)], label: &str, value: &str) -> bool {
        lines
            .iter()
            .any(|(line_label, line_value)| line_label == label && line_value == value)
    }

    fn harness(data: HoverData<'static>) -> Harness<'static> {
        let style = Style::eve_dense();
        let mut first = true;
        let harness = Harness::builder()
            .with_size(vec2(500.0, 1200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if first {
                    first = false;
                    return;
                }
                show(ui, &style, &data);
            });
        Style::eve_dense().apply(&harness.ctx);
        harness
    }

    #[test]
    fn fixture_a_shows_sorted_asks_position_and_demand() {
        let fixture = fixture_a();
        let (lines, _) = build(&fixture.data());
        assert_eq!(
            lines
                .first()
                .map(|(label, value)| (label.as_str(), value.as_str())),
            Some(("60.01", "250 units"))
        );
        for (label, value) in [
            ("63.00", "500 units"),
            ("65.00", "100 units · yours"),
            ("Position", "3"),
            ("First place", "60.00"),
            ("Repost fee", "150.00"),
            ("Units ahead", "750"),
            ("Your units sold (7d)", "14"),
            ("Ava", "1,000.00"),
            ("Ben", "500.00"),
            ("Share (7d, all trades, both sides)", "5%"),
            ("Region 7d incl. Rens", "280"),
            ("Spike", "Spike: source 25%, hub 31%"),
        ] {
            assert!(
                has(&lines, label, value),
                "missing ({label:?}, {value:?}) in {lines:?}"
            );
        }
    }

    #[test]
    fn fixture_b_shows_missing_demand_and_unlisted_position() {
        let fixture = fixture_b();
        let (lines, _) = build(&fixture.data());
        for (label, value) in [
            ("Hub sell orders", "None listed"),
            ("Position", "Not listed"),
            ("Your rate", "No sales yet"),
            ("Region 7d incl. Rens", "Missing"),
            ("Sell now", "Missing"),
        ] {
            assert!(
                has(&lines, label, value),
                "missing ({label:?}, {value:?}) in {lines:?}"
            );
        }
    }

    #[test]
    fn totals_pick_the_profit_and_the_current_buy_line_is_marked() {
        let mut fixture = fixture_a();
        let (_, total) = build(&fixture.data());
        assert_eq!(total, ("Profit/unit".to_owned(), "10.00".to_owned()));
        assert!(has(
            &build(&fixture.data()).0,
            "Buy order (current)",
            "60.00"
        ));

        fixture.sell_list = true;
        let (_, total) = build(&fixture.data());
        assert_eq!(total, ("Profit/unit".to_owned(), "12.50".to_owned()));

        fixture.buy_style = BuyStyle::SellOrders;
        let (lines, _) = build(&fixture.data());
        assert!(has(&lines, "Buy now (current)", "62.50"));
        assert!(has(&lines, "Buy order saves", "2.50"));
    }

    #[test]
    fn restock_shows_its_lines_capped_and_to_buy_total() {
        let mut fixture = fixture_b();
        fixture.kind = "Restock";
        fixture.restock = Some(Restock {
            lines: RESTOCK_LINES,
            cap_label: "Cargo",
            to_buy: Some(262),
        });
        let (lines, total) = build(&fixture.data());
        assert_eq!(total, ("To buy".to_owned(), "262".to_owned()));
        assert!(has(&lines, "Capped by", "Cargo"));
        for &(label, value) in RESTOCK_LINES {
            assert!(
                has(&lines, label, value),
                "missing ({label:?}, {value:?}) in {lines:?}"
            );
        }
    }

    #[test]
    fn drawing_fixture_a_finds_its_title_kind_and_character() {
        let fixture = Box::leak(Box::new(fixture_a()));
        let mut harness = harness(fixture.data());
        harness.run_steps(2);
        for text in ["Hobgoblin II", "Explore", "Ava"] {
            assert!(
                harness.query_by_label(text).is_some(),
                "missing {text:?} in the receipt"
            );
        }
    }
}
