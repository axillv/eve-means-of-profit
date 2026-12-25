//! The hover receipt of a Restock or Explore row: the asks, the player's position, demand,
//! tags, restock lines, profits and buys, laid out from data the caller already worked out.

use egui::Ui;
use mop_core::fees::{BrokerFee, broker_charge};
use mop_core::money::{Money, Rate};
use mop_core::price_step::one_step_under;
use mop_core::volume::Volume;
use mop_store::hub_sales::ItemSales;
use mop_store::orders::OwnOrder;

use super::books::{Book, BookDetail};
use super::buy_style::Style as BuyStyle;
use super::flags::Tag;
use crate::kit::notes::{self, Receipt, ValueTone};
use crate::orders::rows::grouped;
use crate::theme::Style;

/// The literal value of a line whose number could not be worked out.
const MISSING: &str = "Missing";
/// The demand share line's label.
const SHARE_LABEL: &str = "Share (7d, all trades, both sides)";

/// One line of a profit receipt, already worked out by the row's builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfitLine {
    pub label: String,
    pub value: String,
    pub tone: ValueTone,
    pub indent: bool,
}

/// The parts of one unit's profit, ready to lay out as a receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfitReceipt {
    pub lines: Vec<ProfitLine>,
    pub total_label: String,
    pub total_value: String,
    pub total_tone: ValueTone,
}

/// What freight contributes to one unit's profit receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreightPart {
    /// Freight is not counted.
    NotCounted,
    /// The player carries the cargo.
    SelfCarried,
    /// Freight cannot be worked out, with the reason.
    Unknown(String),
    /// A service or own-rate card charges the unit part.
    Card {
        name: String,
        /// Unit volume, the per-m³ rate and the per-unit volume charge.
        volume: Option<(Volume, Money, Money)>,
        /// Collateral rate and the per-unit collateral charge.
        collateral: Option<(Rate, Money)>,
        /// Whether the card also has a jump, contract or minimum charge.
        fixed_note: bool,
    },
}

/// One broker line of a receipt: the rate shown on the label and the amount charged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrokerLine {
    /// The broker rate plus the structure's SCC, when there is one.
    pub rate: Rate,
    /// The broker fee plus the structure's SCC.
    pub amount: Money,
}

/// One unit's profit before it is turned into lines: every cost is a positive magnitude.
pub struct ProfitInput<'a> {
    pub price: Money,
    pub tax_rate: Rate,
    pub tax: Money,
    pub sale_broker: Option<BrokerLine>,
    pub source_label: &'a str,
    pub source_price: Money,
    pub source_broker: Option<BrokerLine>,
    pub freight: FreightPart,
    pub total: Money,
}

/// The source line label: `Jita sell` or `Jita buy order`.
pub fn source_label(source_name: &str, buy_order: bool) -> String {
    let name = if source_name.is_empty() {
        "Source"
    } else {
        source_name
    };
    if buy_order {
        format!("{name} buy order")
    } else {
        format!("{name} sell")
    }
}

/// The small source line: its base, then the age of the book when both times are known.
pub fn source_text(base: &str, fetched_at: Option<i64>, now: Option<i64>) -> String {
    let (Some(fetched_at), Some(now)) = (fetched_at, now) else {
        return base.to_owned();
    };
    if fetched_at <= 0 {
        return base.to_owned();
    }
    let seconds = now.saturating_sub(fetched_at).max(0);
    let age = if seconds < 60 {
        "just now".to_owned()
    } else if seconds < 3_600 {
        format!("{} min ago", seconds.checked_div(60).unwrap_or(0))
    } else if seconds < 86_400 {
        format!("{} h ago", seconds.checked_div(3_600).unwrap_or(0))
    } else {
        format!("{} d ago", seconds.checked_div(86_400).unwrap_or(0))
    };
    format!("{base}, {age}")
}

/// Turns one unit's profit parts into receipt lines, making the shown lines add up to the total.
pub fn profit_receipt(input: &ProfitInput<'_>) -> ProfitReceipt {
    let total_cents = cents(input.total);
    let price_cents = cents(input.price);
    let sale_broker = input.sale_broker.map(|line| cents(line.amount));
    let source_cents = cents(input.source_price);
    let source_broker = input.source_broker.map(|line| cents(line.amount));
    let mut tax_cents = cents(input.tax);
    let mut lines = Vec::new();
    let (total_label, freight_is_counted) = match &input.freight {
        FreightPart::Card { .. } => ("Profit/unit", true),
        FreightPart::SelfCarried => ("Profit/unit", false),
        FreightPart::NotCounted | FreightPart::Unknown(_) => ("Profit/unit (excl. freight)", false),
    };
    if !freight_is_counted {
        // Without a counted freight line the tax line takes any cent left by the divisions.
        let sale_broker = sale_broker.unwrap_or(0);
        let source_broker = source_broker.unwrap_or(0);
        tax_cents = price_cents
            .checked_sub(sale_broker)
            .and_then(|value| value.checked_sub(source_cents))
            .and_then(|value| value.checked_sub(source_broker))
            .and_then(|value| value.checked_sub(total_cents))
            .unwrap_or(tax_cents);
    }
    push_cost_lines(
        &mut lines,
        input,
        price_cents,
        tax_cents,
        sale_broker,
        source_cents,
        source_broker,
    );
    if let FreightPart::Card {
        name,
        volume,
        collateral,
        fixed_note,
    } = &input.freight
    {
        let sale_broker = sale_broker.unwrap_or(0);
        let source_broker = source_broker.unwrap_or(0);
        let freight_cents = price_cents
            .checked_sub(tax_cents)
            .and_then(|value| value.checked_sub(sale_broker))
            .and_then(|value| value.checked_sub(source_cents))
            .and_then(|value| value.checked_sub(source_broker))
            .and_then(|value| value.checked_sub(total_cents))
            .unwrap_or(0);
        push_card_freight(
            &mut lines,
            name,
            volume,
            collateral,
            *fixed_note,
            freight_cents,
        );
    } else {
        push_unpriced_freight(&mut lines, &input.freight);
    }
    let total_tone = if total_cents > 0 {
        ValueTone::Good
    } else if total_cents < 0 {
        ValueTone::Bad
    } else {
        ValueTone::Plain
    };
    ProfitReceipt {
        lines,
        total_label: total_label.to_owned(),
        total_value: format_cents(total_cents),
        total_tone,
    }
}

fn push_unpriced_freight(lines: &mut Vec<ProfitLine>, freight: &FreightPart) {
    match freight {
        FreightPart::NotCounted => lines.push(ProfitLine {
            label: "Freight".to_owned(),
            value: "Not counted".to_owned(),
            tone: ValueTone::Stale,
            indent: false,
        }),
        FreightPart::SelfCarried => lines.push(ProfitLine {
            label: "Freight, Self".to_owned(),
            value: "0.00".to_owned(),
            tone: ValueTone::Plain,
            indent: false,
        }),
        FreightPart::Unknown(reason) => {
            lines.push(ProfitLine {
                label: "Freight".to_owned(),
                value: "—".to_owned(),
                tone: ValueTone::Plain,
                indent: false,
            });
            lines.push(ProfitLine {
                label: reason.clone(),
                value: String::new(),
                tone: ValueTone::Mute,
                indent: true,
            });
        }
        FreightPart::Card { .. } => {}
    }
}

fn push_card_freight(
    lines: &mut Vec<ProfitLine>,
    name: &str,
    volume: &Option<(Volume, Money, Money)>,
    collateral: &Option<(Rate, Money)>,
    fixed_note: bool,
    freight_cents: i128,
) {
    lines.push(ProfitLine {
        label: format!("Freight, {name}"),
        value: format_cents(-freight_cents),
        tone: ValueTone::Plain,
        indent: false,
    });
    let mut parts: Vec<(String, i128)> = Vec::new();
    if let Some((unit_volume, rate, charge)) = volume {
        parts.push((
            format!(
                "{} m³ at {}",
                unit_volume.to_plain(),
                format_cents(cents(*rate))
            ),
            cents(*charge),
        ));
    }
    if let Some((rate, charge)) = collateral {
        parts.push((
            format!("Collateral {}%", rate.to_percent_string()),
            cents(*charge),
        ));
    }
    let mut remaining = freight_cents;
    let last = parts.len().saturating_sub(1);
    for (index, (label, amount)) in parts.into_iter().enumerate() {
        let shown = if index == last { remaining } else { amount };
        remaining = remaining.checked_sub(shown).unwrap_or(0);
        lines.push(ProfitLine {
            label,
            value: format_cents(-shown),
            tone: ValueTone::Mute,
            indent: true,
        });
    }
    if fixed_note {
        lines.push(ProfitLine {
            label: "Jumps, contract and minimum: in the footer".to_owned(),
            value: String::new(),
            tone: ValueTone::Mute,
            indent: true,
        });
    }
}

fn push_cost_lines(
    lines: &mut Vec<ProfitLine>,
    input: &ProfitInput<'_>,
    price_cents: i128,
    tax_cents: i128,
    sale_broker: Option<i128>,
    source_cents: i128,
    source_broker: Option<i128>,
) {
    lines.push(ProfitLine {
        label: "Price".to_owned(),
        value: format_cents(price_cents),
        tone: ValueTone::Plain,
        indent: false,
    });
    lines.push(ProfitLine {
        label: format!("Sales tax {}%", input.tax_rate.to_percent_string()),
        value: format_cents(-tax_cents),
        tone: ValueTone::Plain,
        indent: false,
    });
    if let (Some(broker), Some(line)) = (sale_broker, input.sale_broker) {
        lines.push(ProfitLine {
            label: format!("Broker fee {}%", line.rate.to_percent_string()),
            value: format_cents(-broker),
            tone: ValueTone::Plain,
            indent: false,
        });
    }
    lines.push(ProfitLine {
        label: input.source_label.to_owned(),
        value: format_cents(-source_cents),
        tone: ValueTone::Plain,
        indent: false,
    });
    if let (Some(broker), Some(line)) = (source_broker, input.source_broker) {
        lines.push(ProfitLine {
            label: format!("Broker fee {}%", line.rate.to_percent_string()),
            value: format_cents(-broker),
            tone: ValueTone::Plain,
            indent: false,
        });
    }
}

/// Rounds an amount to whole cents, half away from zero.
fn cents(amount: Money) -> i128 {
    let raw = i128::from(amount.ten_thousandths());
    let (magnitude, negative) = if raw < 0 {
        (raw.checked_neg().unwrap_or(raw), true)
    } else {
        (raw, false)
    };
    let rounded = magnitude
        .checked_add(50)
        .and_then(|value| value.checked_div(100))
        .unwrap_or(0);
    if negative {
        rounded.checked_neg().unwrap_or(0)
    } else {
        rounded
    }
}

/// Groups whole cents with commas and two decimals, with a minus sign on a negative amount.
fn format_cents(cents: i128) -> String {
    let negative = cents < 0;
    let magnitude = cents.checked_abs().unwrap_or(cents);
    let whole = magnitude.checked_div(100).unwrap_or(0);
    let part = magnitude.checked_rem(100).unwrap_or(0);
    let digits = whole.to_string();
    let len = digits.len();
    let mut grouped = String::with_capacity(len + len / 3 + 4);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if negative {
        if magnitude == 0 { "" } else { "−" }
    } else {
        ""
    };
    format!("{sign}{grouped}.{part:02}")
}

/// Draws the Profit/unit receipt of one row's price, Profit/unit, ISK/m³ or Profit cell.
pub fn show_profit(ui: &mut Ui, style: &Style, title: &str, receipt: &ProfitReceipt, source: &str) {
    let lines: Vec<notes::DetailLine<'_>> = receipt
        .lines
        .iter()
        .map(|line| notes::DetailLine {
            label: line.label.as_str(),
            value: line.value.as_str(),
            tone: line.tone,
            indent: line.indent,
        })
        .collect();
    let total = notes::DetailLine {
        label: receipt.total_label.as_str(),
        value: receipt.total_value.as_str(),
        tone: receipt.total_tone,
        indent: false,
    };
    notes::detailed_receipt(
        ui,
        style,
        &notes::DetailReceipt {
            title,
            subtitle: Some("Profit/unit"),
            lines: &lines,
            total,
            source,
        },
    );
}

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
    /// The broker fee on a sell order placed at the destination hub.
    pub sell_fee: BrokerFee,
    pub profit_sell_now: Option<Money>,
    pub profit_list: Option<Money>,
    pub sell_list: bool,
    pub buy_now: Option<Money>,
    pub buy_order: Option<Money>,
    pub buy_style: BuyStyle,
    pub restock: Option<Restock<'a>>,
    pub source: &'a str,
    /// Whether the profit lines exclude freight because it is not counted.
    pub excl_freight: bool,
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
        .and_then(|gross| broker_charge(gross, data.sell_fee).ok())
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
    let suffix = if data.excl_freight {
        " (excl. freight)"
    } else {
        ""
    };
    lines.push((
        format!("Sell now{suffix}"),
        money_text(data.profit_sell_now),
    ));
    lines.push((format!("List{suffix}"), money_text(data.profit_list)));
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
            let label = if data.excl_freight {
                "Profit/unit (excl. freight)"
            } else {
                "Profit/unit"
            };
            (label.to_owned(), money_text(profit))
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
    use mop_core::fees::BrokerFee;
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
        sell_fee: BrokerFee,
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
        excl_freight: bool,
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
                sell_fee: self.sell_fee,
                profit_sell_now: self.profit_sell_now,
                profit_list: self.profit_list,
                sell_list: self.sell_list,
                buy_now: self.buy_now,
                buy_order: self.buy_order,
                buy_style: self.buy_style,
                restock: self.restock,
                source: self.source,
                excl_freight: self.excl_freight,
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
            sell_fee: BrokerFee::Npc(Rate::from_ppm(25_000)),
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
            excl_freight: false,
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

    fn picture_input(total: Money, freight: FreightPart) -> ProfitInput<'static> {
        ProfitInput {
            price: isk("1,089,000.00"),
            tax_rate: Rate::parse_percent("3.37").expect("a tax rate"),
            tax: isk("36,699.30"),
            sale_broker: Some(BrokerLine {
                rate: Rate::parse_percent("1").expect("a broker rate"),
                amount: isk("10,890.00"),
            }),
            source_label: "Jita sell",
            source_price: isk("762,300.00"),
            source_broker: None,
            freight,
            total,
        }
    }

    fn freight_part() -> FreightPart {
        FreightPart::Card {
            name: "Alliance courier".to_owned(),
            volume: Some((
                Volume::parse_decimal("5").expect("a volume"),
                isk("300.00"),
                isk("1,500.00"),
            )),
            collateral: Some((Rate::parse_percent("1").expect("a rate"), isk("7,623.00"))),
            fixed_note: false,
        }
    }

    fn push_cents(lines: &[ProfitLine]) -> i128 {
        lines
            .iter()
            .filter(|line| !line.indent)
            .filter_map(|line| {
                let text = line.value.replace('−', "-").replace(',', "");
                Money::parse_isk(&text).ok()
            })
            .map(|value| i128::from(value.ten_thousandths()) / 100)
            .sum()
    }

    #[test]
    fn the_picture_receipt_adds_up_to_its_total() {
        let counted = profit_receipt(&picture_input(isk("269,987.70"), freight_part()));
        assert_eq!(
            counted
                .lines
                .iter()
                .map(|line| (line.label.as_str(), line.value.as_str(), line.indent))
                .collect::<Vec<_>>(),
            vec![
                ("Price", "1,089,000.00", false),
                ("Sales tax 3.37%", "−36,699.30", false),
                ("Broker fee 1%", "−10,890.00", false),
                ("Jita sell", "−762,300.00", false),
                ("Freight, Alliance courier", "−9,123.00", false),
                ("5 m³ at 300.00", "−1,500.00", true),
                ("Collateral 1%", "−7,623.00", true),
            ]
        );
        assert_eq!(counted.total_label, "Profit/unit");
        assert_eq!(counted.total_value, "269,987.70");
        assert_eq!(counted.total_tone, ValueTone::Good);
        assert_eq!(push_cents(&counted.lines), 26_998_770);

        let not_counted =
            profit_receipt(&picture_input(isk("279,110.70"), FreightPart::NotCounted));
        assert_eq!(not_counted.total_label, "Profit/unit (excl. freight)");
        assert_eq!(not_counted.total_value, "279,110.70");
        assert!(
            not_counted
                .lines
                .iter()
                .any(|line| line.label == "Freight" && line.value == "Not counted")
        );
        assert_eq!(push_cents(&not_counted.lines), 27_911_070);
    }

    #[test]
    fn self_unknown_and_fixed_cards_add_their_lines() {
        let myself = profit_receipt(&picture_input(isk("279,110.70"), FreightPart::SelfCarried));
        assert!(
            myself
                .lines
                .iter()
                .any(|line| line.label == "Freight, Self" && line.value == "0.00")
        );
        let unknown = profit_receipt(&picture_input(
            isk("279,110.70"),
            FreightPart::Unknown("No gate route is known.".to_owned()),
        ));
        assert!(
            unknown
                .lines
                .iter()
                .any(|line| line.label == "Freight" && line.value == "—")
        );
        assert!(
            unknown
                .lines
                .iter()
                .any(|line| line.label == "No gate route is known.")
        );
        let mut fixed = freight_part();
        if let FreightPart::Card { fixed_note, .. } = &mut fixed {
            *fixed_note = true;
        }
        let note = profit_receipt(&picture_input(isk("269,987.70"), fixed));
        assert!(
            note.lines
                .iter()
                .any(|line| line.label == "Jumps, contract and minimum: in the footer")
        );
    }

    #[test]
    fn the_item_receipt_marks_its_profit_lines_when_freight_is_not_counted() {
        let mut fixture = fixture_a();
        fixture.excl_freight = true;
        let (lines, total) = build(&fixture.data());
        assert!(has(&lines, "Sell now (excl. freight)", "10.00"));
        assert!(has(&lines, "List (excl. freight)", "12.50"));
        assert_eq!(
            total,
            ("Profit/unit (excl. freight)".to_owned(), "10.00".to_owned(),)
        );
    }

    #[test]
    fn a_loss_is_red_and_its_lines_still_add_up() {
        let mut input = picture_input(isk("-0.25"), freight_part());
        input.price = isk("110.00");
        input.tax_rate = Rate::parse_percent("7.5").expect("a rate");
        input.tax = isk("8.25");
        input.sale_broker = None;
        input.source_label = "Jita sell";
        input.source_price = isk("100.00");
        input.freight = FreightPart::Card {
            name: "Own rates".to_owned(),
            volume: Some((
                Volume::parse_decimal("1").expect("a volume"),
                isk("2.00"),
                isk("2.00"),
            )),
            collateral: None,
            fixed_note: false,
        };
        let receipt = profit_receipt(&input);
        assert_eq!(receipt.total_value, "−0.25");
        assert_eq!(receipt.total_tone, ValueTone::Bad);
        assert_eq!(push_cents(&receipt.lines), -25);
    }

    #[test]
    fn a_structure_broker_line_shows_the_rate_with_scc_and_adds_up() {
        // Listing at 10,000,000 in a 5% structure with 0.5% SCC pays 550,000, not 300,000.
        let input = ProfitInput {
            price: isk("10,000,000.00"),
            tax_rate: Rate::parse_percent("7.5").expect("a rate"),
            tax: isk("750,000.00"),
            sale_broker: Some(BrokerLine {
                rate: Rate::parse_percent("5.5").expect("a rate"),
                amount: isk("550,000.00"),
            }),
            source_label: "Jita sell",
            source_price: Money::ZERO,
            source_broker: None,
            freight: FreightPart::NotCounted,
            total: isk("8,700,000.00"),
        };
        let receipt = profit_receipt(&input);
        assert!(
            receipt
                .lines
                .iter()
                .any(|line| line.label == "Broker fee 5.5%" && line.value == "−550,000.00")
        );
        assert_eq!(push_cents(&receipt.lines), 870_000_000);
    }

    #[test]
    fn repost_fee_uses_the_hub_structure_fee_and_scc() {
        let mut fixture = fixture_a();
        fixture.sell_fee = BrokerFee::structure(Rate::parse_percent("5").expect("a rate"));
        let (lines, _) = build(&fixture.data());
        // 100 own units at 60.00 ISK is 6,000.00: 5% broker 300.00 + 0.5% SCC 30.00 = 330.00.
        assert!(has(&lines, "Repost fee", "330.00"));
    }
}
