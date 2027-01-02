//! The rows, counts and hover receipts of the Orders page.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use egui::{Color32, Ui};
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};

use crate::kit::fmt::{self, Separators};
use crate::kit::notes::{self, ValueTone};
use crate::orders::compare::{Compared, Standing};
use crate::orders::fee_bill::FeeBill;
use crate::table::model::{Cell, Column, ColumnKind, Row, SortKey};
use crate::theme::Style;
use crate::wallet::model::Period;

/// The narrowest width of the Item column, in points.
const ITEM_MIN: f32 = 150.0;
/// Seconds in a day.
const DAY: i64 = 86_400;
/// Seconds in an hour.
const HOUR: i64 = 3_600;
/// Seconds in a minute.
const MINUTE: i64 = 60;
/// The column ids in table order.
const COLUMN_IDS: [&str; 9] = [
    "item",
    "side",
    "price",
    "best",
    "state",
    "left",
    "expires",
    "location",
    "character",
];

/// One open order, as the Orders page shows it and compares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub order_id: i64,
    pub type_id: TypeId,
    pub sell: bool,
    pub corporation: bool,
    pub item: String,
    pub character_id: u64,
    pub character: String,
    pub place: String,
    pub place_full: String,
    pub price: Money,
    pub left: u64,
    pub total: u64,
    pub issued: i64,
    pub expires: i64,
    pub escrow: Option<Money>,
    pub compared: Compared,
    pub broker_rate: Option<Rate>,
    pub relist_fee: Option<Money>,
    pub near_system: Option<String>,
    pub region_name: Option<String>,
}

/// Which lines the table shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Sell,
    Buy,
    Behind,
}

impl Filter {
    pub fn code(self) -> &'static str {
        match self {
            Filter::All => "all",
            Filter::Sell => "sell",
            Filter::Buy => "buy",
            Filter::Behind => "behind",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "all" => Some(Filter::All),
            "sell" => Some(Filter::Sell),
            "buy" => Some(Filter::Buy),
            "behind" => Some(Filter::Behind),
            _ => None,
        }
    }
}

/// How many lines each filter holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub all: usize,
    pub sell: usize,
    pub buy: usize,
    pub behind: usize,
}

/// The footer figures of the lines shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sums {
    pub orders: usize,
    pub sell: Option<Money>,
    pub escrow: Option<Money>,
    pub escrow_missing: usize,
}

/// Counts every line and each filter's share.
pub fn counts(lines: &[Line]) -> Counts {
    let mut counts = Counts {
        all: lines.len(),
        ..Counts::default()
    };
    for line in lines {
        // Counts lines in memory, far from the top of its type.
        if line.sell {
            counts.sell = counts.sell.saturating_add(1);
        } else {
            counts.buy = counts.buy.saturating_add(1);
        }
        if line.compared.standing.is_behind() {
            counts.behind = counts.behind.saturating_add(1);
        }
    }
    counts
}

/// The lines a filter shows, in the given order.
pub fn shown(lines: &[Line], filter: Filter) -> Vec<&Line> {
    lines
        .iter()
        .filter(|line| match filter {
            Filter::All => true,
            Filter::Sell => line.sell,
            Filter::Buy => !line.sell,
            Filter::Behind => line.compared.standing.is_behind(),
        })
        .collect()
}

/// The footer figures of the lines shown: their count, the sell value left, and the escrow of the
/// buys that have one.
pub fn sums(lines: &[&Line]) -> Sums {
    let mut sell: Option<i128> = Some(0);
    let mut escrow: Option<i128> = Some(0);
    let mut known_escrow = false;
    let mut escrow_missing = 0_usize;
    for line in lines {
        if line.sell {
            if let Some(total) = sell {
                let value =
                    i128::from(line.price.ten_thousandths()).checked_mul(i128::from(line.left));
                sell = value.and_then(|value| total.checked_add(value));
            }
        } else {
            match line.escrow {
                Some(amount) => {
                    known_escrow = true;
                    if let Some(total) = escrow {
                        escrow = total.checked_add(i128::from(amount.ten_thousandths()));
                    }
                }
                None => {
                    // Counts lines in memory, far from the top of its type.
                    escrow_missing = escrow_missing.saturating_add(1);
                }
            }
        }
    }
    Sums {
        orders: lines.len(),
        sell: money_of(sell),
        escrow: if known_escrow { money_of(escrow) } else { None },
        escrow_missing,
    }
}

fn money_of(amount: Option<i128>) -> Option<Money> {
    amount
        .and_then(|amount| i64::try_from(amount).ok())
        .map(Money::from_ten_thousandths)
}

/// Sorts the lines in their base order: sells first, then item name without case, then order id.
pub fn sort_lines(lines: &mut [Line]) {
    lines.sort_by(|left, right| {
        right
            .sell
            .cmp(&left.sell)
            .then_with(|| left.item.to_lowercase().cmp(&right.item.to_lowercase()))
            .then_with(|| left.order_id.cmp(&right.order_id))
    });
}

/// The one or two words of how a line stands.
pub fn state_word(line: &Line) -> String {
    let verb = if line.sell { "Undercut" } else { "Outbid" };
    match line.compared.standing {
        Standing::Behind => verb.to_owned(),
        Standing::Near(Some(jumps)) => format!("{verb} {jumps}j"),
        Standing::Near(None) => format!("{verb} ?j"),
        Standing::First => "First".to_owned(),
        Standing::Stale => "Stale".to_owned(),
        Standing::Expired => "Expired".to_owned(),
        Standing::Unread => fmt::MISSING.to_owned(),
    }
}

/// The colour of a line's state word: orange for a warning, plain for a near rival, mute for
/// first place and an unread market.
pub fn state_tone(style: &Style, line: &Line) -> Color32 {
    match line.compared.standing {
        Standing::Behind | Standing::Stale | Standing::Expired => style.stale,
        Standing::Near(_) => style.text,
        Standing::First | Standing::Unread => style.mute,
    }
}

/// The colour of a line's best price: orange only when behind, mute when the market is missing,
/// plain otherwise.
pub fn best_tone(style: &Style, line: &Line) -> Color32 {
    if line.compared.best.is_none() {
        style.mute
    } else if line.compared.standing == Standing::Behind {
        style.stale
    } else {
        style.text
    }
}

/// The columns of the Orders table, with the Item column taking `first_width`.
pub fn columns(first_width: f32) -> Vec<Column> {
    vec![
        column("item", "Item", ColumnKind::Text, first_width.max(ITEM_MIN)),
        column("side", "Side", ColumnKind::Text, 60.0),
        column("price", "Price", ColumnKind::Money, 130.0),
        column("best", "Best price", ColumnKind::Money, 130.0),
        column("state", "State", ColumnKind::Text, 104.0),
        column("left", "Left", ColumnKind::Number, 130.0),
        column("expires", "Expires", ColumnKind::Number, 76.0),
        column("location", "Location", ColumnKind::Text, 96.0),
        column("character", "Character", ColumnKind::Text, 106.0),
    ]
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

/// The table rows of the lines, keyed by order id and with cells in column order.
pub fn rows(lines: &[Line], now: i64, sep: Separators) -> Vec<Row> {
    lines
        .iter()
        .map(|line| Row {
            key: line.order_id.cast_unsigned(),
            depth: 0,
            cells: COLUMN_IDS
                .iter()
                .map(|id| cell_for(id, line, now, sep))
                .collect(),
        })
        .collect()
}

/// One line's cells for the columns shown, each under its own header. A column with no cell
/// shows a missing value.
pub fn cells_for(line: &Line, now: i64, sep: Separators, columns: &[Column]) -> Vec<Cell> {
    columns
        .iter()
        .map(|column| cell_for(column.id, line, now, sep))
        .collect()
}

/// A cell of the Orders table. Its copy value stays empty, since the shared table reads a changed
/// copy value under the same row key as fresh data, and here only the filters move the rows.
fn cell(shown: impl Into<String>, key: SortKey) -> Cell {
    Cell {
        text: shown.into(),
        lead: None,
        note: None,
        plain: String::new(),
        key,
    }
}

fn missing_cell() -> Cell {
    cell(fmt::MISSING, SortKey::Missing)
}

fn text_cell(shown: &str) -> Cell {
    cell(shown, SortKey::Text(shown.to_lowercase()))
}

fn money_cell(amount: Money, sep: Separators) -> Cell {
    cell(
        fmt::isk(amount, sep),
        SortKey::Int(i128::from(amount.ten_thousandths())),
    )
}

fn cell_for(id: &str, line: &Line, now: i64, sep: Separators) -> Cell {
    match id {
        "item" => text_cell(line.item.as_str()),
        "side" => text_cell(if line.sell { "Sell" } else { "Buy" }),
        "price" => money_cell(line.price, sep),
        "best" => match line.compared.best {
            Some(best) => money_cell(best, sep),
            None => missing_cell(),
        },
        "state" => cell(
            state_word(line),
            SortKey::Int(line.compared.standing.rank()),
        ),
        "left" => cell(
            format!(
                "{} / {}",
                grouped_units(line.left, sep),
                grouped_units(line.total, sep)
            ),
            SortKey::Int(i128::from(line.left)),
        ),
        "expires" => expires_cell(line, now),
        "location" => text_cell(line.place.as_str()),
        "character" => text_cell(line.character.as_str()),
        _ => missing_cell(),
    }
}

fn expires_cell(line: &Line, now: i64) -> Cell {
    // The difference of two i64 times always fits i128.
    let remaining = i128::from(line.expires).saturating_sub(i128::from(now));
    let text = if remaining <= 0 {
        "Expired".to_owned()
    } else if remaining >= i128::from(DAY) {
        format!("{}d", remaining.div_euclid(i128::from(DAY)))
    } else if remaining >= i128::from(HOUR) {
        format!("{}h", remaining.div_euclid(i128::from(HOUR)))
    } else {
        format!("{}m", remaining.div_euclid(i128::from(MINUTE)))
    };
    cell(text, SortKey::Int(remaining))
}

fn grouped_units(value: u64, sep: Separators) -> String {
    let digits = value.to_string();
    let len = digits.len();
    // The longest u64 has 20 digits and 6 group separators.
    let mut out = String::with_capacity(26);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0
            && len
                .checked_sub(index)
                .is_some_and(|left| left.is_multiple_of(3))
        {
            out.push(sep.group());
        }
        out.push(digit);
    }
    out
}

/// The parts of one receipt, already worked out, ready to draw.
struct Parts {
    title: String,
    subtitle: String,
    lines: Vec<(String, String, ValueTone, bool)>,
    total: (String, String, ValueTone),
    source: String,
}

impl Parts {
    fn draw(&self, ui: &mut Ui, style: &Style) {
        let lines: Vec<notes::DetailLine<'_>> = self
            .lines
            .iter()
            .map(|(label, value, tone, indent)| notes::DetailLine {
                label: label.as_str(),
                value: value.as_str(),
                tone: *tone,
                indent: *indent,
            })
            .collect();
        let total = notes::DetailLine {
            label: self.total.0.as_str(),
            value: self.total.1.as_str(),
            tone: self.total.2,
            indent: false,
        };
        notes::detailed_receipt(
            ui,
            style,
            &notes::DetailReceipt {
                title: self.title.as_str(),
                subtitle: Some(self.subtitle.as_str()),
                lines: &lines,
                total,
                source: self.source.as_str(),
            },
        );
    }
}

/// Draws the hover receipt of one order's item, best price or state cell.
pub fn order_receipt(ui: &mut Ui, style: &Style, line: &Line, now: i64, sep: Separators) {
    order_parts(line, now, sep).draw(ui, style);
}

fn order_parts(line: &Line, now: i64, sep: Separators) -> Parts {
    let standing = line.compared.standing;
    let verb = if line.sell { "Undercut" } else { "Outbid" };
    let side = if line.sell { "sell" } else { "buy" };
    // An old book can still say that the order was beaten only elsewhere in the region.
    if let (Standing::Stale, Some(near)) = (standing, line.compared.near) {
        return near_parts(line, now, sep, verb, side, near.jumps);
    }
    match standing {
        Standing::Behind | Standing::First | Standing::Stale => {
            market_parts(line, now, sep, verb, side, standing == Standing::First)
        }
        Standing::Near(jumps) => near_parts(line, now, sep, verb, side, jumps),
        Standing::Unread => simple_parts(line, sep, "Market", "Not read", "Press Update"),
        Standing::Expired => simple_parts(line, sep, "State", "Expired", ""),
    }
}

fn price_line(line: &Line, sep: Separators) -> (String, String, ValueTone, bool) {
    (
        "Price".to_owned(),
        fmt::isk(line.price, sep),
        ValueTone::Plain,
        false,
    )
}

fn market_parts(
    line: &Line,
    now: i64,
    sep: Separators,
    verb: &str,
    side: &str,
    first: bool,
) -> Parts {
    let mut lines = vec![price_line(line, sep)];
    lines.push((
        "Market best".to_owned(),
        money_text(line.compared.market_best, sep),
        ValueTone::Plain,
        false,
    ));
    lines.push((
        "Position".to_owned(),
        position_text(line.compared.position),
        ValueTone::Plain,
        false,
    ));
    let behind = line.compared.position.is_some_and(|position| position > 1);
    if behind {
        lines.push((
            "Units ahead".to_owned(),
            line.compared.units_ahead.map_or_else(
                || fmt::MISSING.to_owned(),
                |units| grouped_units(units, sep),
            ),
            ValueTone::Plain,
            false,
        ));
        lines.push((
            "First place".to_owned(),
            money_text(line.compared.first_place, sep),
            ValueTone::Plain,
            false,
        ));
        lines.push((
            "Broker fee".to_owned(),
            line.broker_rate
                .map_or_else(|| fmt::MISSING.to_owned(), |rate| percent_text(rate, sep)),
            ValueTone::Plain,
            false,
        ));
        lines.push((
            "Relist fee".to_owned(),
            money_text(line.relist_fee, sep),
            ValueTone::Plain,
            false,
        ));
    }
    let (total, tone) = if behind {
        (
            (format!("{verb} by"), money_text(line.compared.gap, sep)),
            ValueTone::Stale,
        )
    } else if first {
        (("State".to_owned(), "First".to_owned()), ValueTone::Plain)
    } else {
        (("State".to_owned(), "Stale".to_owned()), ValueTone::Plain)
    };
    let source = market_source(
        &format!("{} {side} orders", line.place),
        line.compared.read_at,
        now,
    );
    Parts {
        title: line.item.clone(),
        subtitle: state_word(line),
        lines,
        total: (total.0, total.1, tone),
        source,
    }
}

fn near_parts(
    line: &Line,
    now: i64,
    sep: Separators,
    verb: &str,
    side: &str,
    jumps: Option<u32>,
) -> Parts {
    let lines = vec![
        price_line(line, sep),
        (
            "Market best".to_owned(),
            money_text(line.compared.market_best, sep),
            ValueTone::Plain,
            false,
        ),
        (
            "Position".to_owned(),
            position_text(line.compared.position),
            ValueTone::Plain,
            false,
        ),
        (
            "Region best".to_owned(),
            money_text(line.compared.best, sep),
            ValueTone::Plain,
            false,
        ),
        (
            "System".to_owned(),
            system_text(line.near_system.as_deref(), jumps),
            ValueTone::Plain,
            false,
        ),
    ];
    let region = line.region_name.as_deref().unwrap_or(line.place.as_str());
    let source = market_source(
        &format!("{region} {side} orders"),
        line.compared.read_at,
        now,
    );
    Parts {
        title: line.item.clone(),
        subtitle: state_word(line),
        lines,
        total: (
            format!("{verb} by"),
            money_text(line.compared.gap, sep),
            ValueTone::Plain,
        ),
        source,
    }
}

fn simple_parts(line: &Line, sep: Separators, label: &str, value: &str, source: &str) -> Parts {
    Parts {
        title: line.item.clone(),
        subtitle: state_word(line),
        lines: vec![price_line(line, sep)],
        total: (label.to_owned(), value.to_owned(), ValueTone::Plain),
        source: source.to_owned(),
    }
}

fn money_text(amount: Option<Money>, sep: Separators) -> String {
    match amount {
        Some(amount) => fmt::isk(amount, sep),
        None => fmt::MISSING.to_owned(),
    }
}

/// A fee rate as the receipt writes it: at least two and at most four decimals, trailing zeros
/// past the second dropped, with the player's decimal mark and `%`: `1.2211%`, `3.00%`.
fn percent_text(rate: Rate, sep: Separators) -> String {
    let ppm = rate.ppm();
    let whole = ppm.div_euclid(10_000);
    let fraction = format!("{:04}", ppm.rem_euclid(10_000));
    let kept = fraction.trim_end_matches('0').len().max(2);
    let digits = fraction.get(..kept).unwrap_or(&fraction);
    format!("{}%", fmt::field(&format!("{whole}.{digits}"), sep))
}

fn position_text(position: Option<u64>) -> String {
    match position {
        Some(position) => ordinal(position),
        None => fmt::MISSING.to_owned(),
    }
}

fn ordinal(number: u64) -> String {
    let suffix = match (number.rem_euclid(100), number.rem_euclid(10)) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{number}{suffix}")
}

fn system_text(name: Option<&str>, jumps: Option<u32>) -> String {
    let Some(name) = name else {
        return fmt::MISSING.to_owned();
    };
    match jumps {
        Some(1) => format!("{name}, 1 jump"),
        Some(jumps) => format!("{name}, {jumps} jumps"),
        None => format!("{name}, ? jumps"),
    }
}

/// The market source of an order's book, with ESI and the age of the read when there is one.
fn market_source(base: &str, read_at: Option<i64>, now: i64) -> String {
    match read_at {
        Some(read_at) => {
            let with_esi = format!("{base}, ESI");
            crate::markets::hover::source_text(&with_esi, Some(read_at), Some(now))
        }
        None => base.to_owned(),
    }
}

/// Draws the hover receipt of the Fee bill setup card's numbers.
pub fn fee_receipt(
    ui: &mut Ui,
    style: &Style,
    bill: &FeeBill,
    period: Period,
    now: i64,
    sep: Separators,
) {
    fee_parts(bill, period, now, sep).draw(ui, style);
}

fn fee_parts(bill: &FeeBill, period: Period, now: i64, sep: Separators) -> Parts {
    let mut lines: Vec<(String, String, ValueTone, bool)> = Vec::new();
    lines.push((
        "Broker and relist".to_owned(),
        fmt::isk(bill.broker, sep),
        ValueTone::Plain,
        false,
    ));
    for share in &bill.by_character {
        lines.push((
            share.name.clone(),
            fmt::isk(share.broker, sep),
            ValueTone::Plain,
            true,
        ));
    }
    lines.push((
        "Sales tax".to_owned(),
        fmt::isk(bill.tax, sep),
        ValueTone::Plain,
        false,
    ));
    for share in &bill.by_character {
        lines.push((
            share.name.clone(),
            fmt::isk(share.tax, sep),
            ValueTone::Plain,
            true,
        ));
    }
    let mut source_lines: Vec<String> = Vec::new();
    if let Some(late) = &bill.late {
        source_lines.push(late.clone());
    } else if period != Period::All
        && let Some(prior) = bill.prior
    {
        source_lines.push(format!("{} {}", period.prior_label(), fmt::isk(prior, sep)));
    }
    // The prior period's reason is the shown period's own when that one has missing lines.
    if let Some(partial) = &bill.partial
        && bill.late.as_ref() != Some(partial)
    {
        source_lines.push(partial.clone());
    }
    source_lines.push(match bill.read_at {
        Some(read_at) => {
            let base = "Wallet journal, ESI";
            crate::markets::hover::source_text(base, Some(read_at), Some(now))
        }
        None => "Wallet journal".to_owned(),
    });
    Parts {
        title: "Fee bill".to_owned(),
        subtitle: period.label().to_owned(),
        lines,
        total: (
            "Total".to_owned(),
            fmt::isk(bill.total, sep),
            ValueTone::Plain,
        ),
        source: source_lines.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;

    use super::*;
    use crate::orders::compare::Near;
    use crate::orders::fee_bill::Share;

    const NOW: i64 = 1_800_000_000;
    const DAY_SECS: i64 = 86_400;
    const HOBGOBLIN: TypeId = 24_582;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn compared(standing: Standing) -> Compared {
        Compared {
            standing,
            best: None,
            market_best: None,
            gap: None,
            position: None,
            units_ahead: None,
            first_place: None,
            near: None,
            read_at: None,
        }
    }

    fn sample_line(order_id: i64, sell: bool, item: &str) -> Line {
        Line {
            order_id,
            type_id: HOBGOBLIN,
            sell,
            corporation: false,
            item: item.to_owned(),
            character_id: 101,
            character: "Kessa Dorn".to_owned(),
            place: "Amamake".to_owned(),
            place_full: "Amamake - 1st".to_owned(),
            price: isk("1,000.00"),
            left: 10,
            total: 20,
            issued: NOW - 10 * DAY_SECS,
            expires: NOW + 30 * DAY_SECS,
            escrow: None,
            compared: compared(Standing::First),
            broker_rate: Some(Rate::from_ppm(30_000)),
            relist_fee: None,
            near_system: None,
            region_name: Some("The Forge".to_owned()),
        }
    }

    fn behind(standing: Standing, sell: bool, price: &str, best: &str) -> Compared {
        let price = isk(price);
        let best = isk(best);
        let gap = if sell {
            price.checked_sub(best)
        } else {
            best.checked_sub(price)
        };
        Compared {
            standing,
            best: Some(best),
            market_best: Some(best),
            gap,
            position: Some(3),
            units_ahead: Some(140),
            first_place: Some(if sell {
                isk("1,078,000.00")
            } else {
                isk("1,081,000.00")
            }),
            near: None,
            read_at: Some(NOW - 240),
        }
    }

    fn set_standing(line: &mut Line, standing: Standing) {
        line.compared = compared(standing);
    }

    fn picture_a_lines() -> Vec<Line> {
        let mut lines = Vec::new();

        let mut row1 = sample_line(101, true, "Hobgoblin II");
        row1.price = isk("1,089,000.00");
        row1.compared = behind(Standing::Behind, true, "1,089,000.00", "1,079,000.00");
        row1.left = 22;
        row1.total = 300;
        row1.expires = NOW + 61 * DAY_SECS;
        row1.place = "Amamake".to_owned();
        lines.push(row1);

        let mut row2 = sample_line(102, true, "Cap Booster 800");
        row2.price = isk("42,990.00");
        row2.compared = behind(Standing::Behind, true, "42,990.00", "41,850.00");
        row2.left = 180;
        row2.total = 400;
        row2.expires = NOW + 74 * DAY_SECS;
        lines.push(row2);

        let mut row3 = sample_line(103, true, "Liquid Ozone");
        row3.price = isk("124.30");
        row3.compared = behind(Standing::Behind, true, "124.30", "118.90");
        row3.left = 52_000;
        row3.total = 60_000;
        row3.expires = NOW + 52 * DAY_SECS;
        lines.push(row3);

        let mut row4 = sample_line(104, false, "Damage Control II");
        row4.price = isk("440,000.01");
        row4.compared = behind(Standing::Behind, false, "440,000.01", "441,200.00");
        row4.left = 5;
        row4.total = 5;
        row4.expires = NOW + 88 * DAY_SECS;
        row4.place = "Jita 4-4".to_owned();
        lines.push(row4);

        let mut row5 = sample_line(105, false, "Barrage M");
        row5.price = isk("391.11");
        row5.compared = Compared {
            standing: Standing::Near(Some(1)),
            best: Some(isk("396.20")),
            market_best: Some(isk("391.11")),
            gap: Some(isk("5.09")),
            position: Some(1),
            units_ahead: Some(0),
            first_place: None,
            near: Some(Near {
                price: isk("396.20"),
                system: 30_000_001,
                jumps: Some(1),
                gap: isk("5.09"),
            }),
            read_at: Some(NOW - 240),
        };
        row5.left = 1_800;
        row5.total = 3_600;
        row5.expires = NOW + 86 * DAY_SECS;
        row5.place = "Jita 4-4".to_owned();
        lines.push(row5);

        lines
    }

    #[test]
    fn picture_a_first_five_rows_have_their_exact_cells() {
        let sep = Separators::CommaDot;
        let lines = picture_a_lines();
        let built = rows(&lines, NOW, sep);
        let texts: Vec<Vec<&str>> = built
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.text.as_str()).collect())
            .collect();
        assert_eq!(
            texts,
            vec![
                vec![
                    "Hobgoblin II",
                    "Sell",
                    "1,089,000.00",
                    "1,079,000.00",
                    "Undercut",
                    "22 / 300",
                    "61d",
                    "Amamake",
                    "Kessa Dorn",
                ],
                vec![
                    "Cap Booster 800",
                    "Sell",
                    "42,990.00",
                    "41,850.00",
                    "Undercut",
                    "180 / 400",
                    "74d",
                    "Amamake",
                    "Kessa Dorn",
                ],
                vec![
                    "Liquid Ozone",
                    "Sell",
                    "124.30",
                    "118.90",
                    "Undercut",
                    "52,000 / 60,000",
                    "52d",
                    "Amamake",
                    "Kessa Dorn",
                ],
                vec![
                    "Damage Control II",
                    "Buy",
                    "440,000.01",
                    "441,200.00",
                    "Outbid",
                    "5 / 5",
                    "88d",
                    "Jita 4-4",
                    "Kessa Dorn",
                ],
                vec![
                    "Barrage M",
                    "Buy",
                    "391.11",
                    "396.20",
                    "Outbid 1j",
                    "1,800 / 3,600",
                    "86d",
                    "Jita 4-4",
                    "Kessa Dorn",
                ],
            ]
        );
        assert_eq!(built[0].key, 101);
        assert_eq!(built[0].depth, 0);
        assert_eq!(built[0].cells[4].key, SortKey::Int(0));
        assert_eq!(built[4].cells[4].key, SortKey::Int(1));
        assert_eq!(built[0].cells[5].key, SortKey::Int(22));
        assert_eq!(
            built[0].cells[6].key,
            SortKey::Int(i128::from(61 * DAY_SECS))
        );
        for cell in &built[0].cells {
            assert!(cell.plain.is_empty());
        }
    }

    #[test]
    fn a_negative_order_id_keeps_its_unsigned_bits_as_its_key() {
        let line = sample_line(-7, true, "Tritanium");
        let built = rows(std::slice::from_ref(&line), NOW, Separators::CommaDot);
        assert_eq!(built[0].key, (-7_i64).cast_unsigned());
        assert_eq!(built[0].key, u64::MAX - 6);
    }

    #[test]
    fn columns_have_the_approved_widths_ids_and_kinds() {
        let all = columns(720.0);
        let ids: Vec<&str> = all.iter().map(|column| column.id).collect();
        assert_eq!(
            ids,
            vec![
                "item",
                "side",
                "price",
                "best",
                "state",
                "left",
                "expires",
                "location",
                "character"
            ]
        );
        let labels: Vec<&str> = all.iter().map(|column| column.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Item",
                "Side",
                "Price",
                "Best price",
                "State",
                "Left",
                "Expires",
                "Location",
                "Character"
            ]
        );
        let widths: Vec<f32> = all.iter().map(|column| column.width).collect();
        assert_eq!(
            widths,
            vec![720.0, 60.0, 130.0, 130.0, 104.0, 130.0, 76.0, 96.0, 106.0]
        );
        assert_eq!(columns(40.0)[0].width, 150.0);
        assert_eq!(all[0].kind, ColumnKind::Text);
        assert_eq!(all[2].kind, ColumnKind::Money);
        assert_eq!(all[3].kind, ColumnKind::Money);
        assert_eq!(all[5].kind, ColumnKind::Number);
        assert_eq!(all[6].kind, ColumnKind::Number);
        assert_eq!(all[7].kind, ColumnKind::Text);
    }

    #[test]
    fn hiding_columns_keeps_each_cell_under_its_own_header() {
        let line = sample_line(11, true, "Tritanium");
        let all = columns(720.0);
        let full = rows(std::slice::from_ref(&line), NOW, Separators::CommaDot)[0]
            .cells
            .clone();
        let pick = |shown: &[Column]| {
            let cells = cells_for(&line, NOW, Separators::CommaDot, shown);
            assert_eq!(cells.len(), shown.len());
            for (column, cell) in shown.iter().zip(&cells) {
                let at = all
                    .iter()
                    .position(|full_column| full_column.id == column.id)
                    .expect("the column exists");
                assert_eq!(cell, &full[at], "the cell under {}", column.label);
            }
            cells
        };
        let without_side: Vec<Column> = all
            .iter()
            .filter(|column| column.id != "side")
            .cloned()
            .collect();
        let shown = pick(&without_side);
        let item_at = without_side
            .iter()
            .position(|column| column.id == "item")
            .expect("item shown");
        assert_eq!(shown[item_at].text, "Tritanium");
        let price_at = without_side
            .iter()
            .position(|column| column.id == "price")
            .expect("price shown");
        assert_eq!(shown[price_at].text, "1,000.00");

        let without_location_and_price: Vec<Column> = all
            .iter()
            .filter(|column| column.id != "location" && column.id != "price")
            .cloned()
            .collect();
        let shown = pick(&without_location_and_price);
        let left_at = without_location_and_price
            .iter()
            .position(|column| column.id == "left")
            .expect("left shown");
        assert_eq!(shown[left_at].text, "10 / 20");

        let mut with_unknown = all;
        with_unknown.push(column("mystery", "Mystery", ColumnKind::Text, 40.0));
        let shown = cells_for(&line, NOW, Separators::CommaDot, &with_unknown);
        assert_eq!(shown.last(), Some(&missing_cell()));
    }

    #[test]
    fn expires_reads_whole_days_hours_minutes_and_expired_and_sorts_by_seconds() {
        let mut line = sample_line(1, true, "Tritanium");
        let cases = [
            (61 * DAY_SECS + 3_600, "61d"),
            (DAY_SECS, "1d"),
            (DAY_SECS - 1, "23h"),
            (HOUR, "1h"),
            (HOUR - 1, "59m"),
            (MINUTE, "1m"),
            (MINUTE - 1, "0m"),
            (0, "Expired"),
            (-5, "Expired"),
        ];
        for (remaining, expected) in cases {
            line.expires = NOW + remaining;
            let cell = cell_for("expires", &line, NOW, Separators::CommaDot);
            assert_eq!(cell.text, expected, "remaining {remaining}");
            assert_eq!(cell.key, SortKey::Int(i128::from(remaining)));
        }
        line.expires = NOW + 2 * DAY_SECS;
        assert_eq!(
            cell_for("expires", &line, NOW, Separators::CommaDot).text,
            "2d"
        );
    }

    #[test]
    fn left_uses_the_chosen_separators_and_sorts_by_units_left() {
        let mut line = sample_line(1, true, "Tritanium");
        line.left = 52_000;
        line.total = 60_000;
        let space = cell_for("left", &line, NOW, Separators::SpaceComma);
        assert_eq!(space.text, "52\u{202F}000 / 60\u{202F}000");
        assert_eq!(space.key, SortKey::Int(52_000));
        let dot = cell_for("left", &line, NOW, Separators::DotComma);
        assert_eq!(dot.text, "52.000 / 60.000");
        let cell = cell_for("price", &line, NOW, Separators::DotComma);
        assert_eq!(cell.text, "1.000,00");
    }

    #[test]
    fn filters_have_their_codes_and_default_to_all() {
        assert_eq!(Filter::default(), Filter::All);
        for (filter, code) in [
            (Filter::All, "all"),
            (Filter::Sell, "sell"),
            (Filter::Buy, "buy"),
            (Filter::Behind, "behind"),
        ] {
            assert_eq!(filter.code(), code);
            assert_eq!(Filter::from_code(code), Some(filter));
        }
        assert_eq!(Filter::from_code("other"), None);

        let mut sell = sample_line(1, true, "Alpha");
        sell.compared = behind(Standing::Behind, true, "1,000.00", "999.00");
        let mut buy_near = sample_line(2, false, "Beta");
        buy_near.compared = compared(Standing::Near(Some(1)));
        let mut buy_first = sample_line(3, false, "Gamma");
        buy_first.compared = compared(Standing::First);
        let lines = vec![sell, buy_near, buy_first];
        assert_eq!(
            counts(&lines),
            Counts {
                all: 3,
                sell: 1,
                buy: 2,
                behind: 2,
            }
        );
        assert_eq!(shown(&lines, Filter::All).len(), 3);
        let sells: Vec<i64> = shown(&lines, Filter::Sell)
            .iter()
            .map(|line| line.order_id)
            .collect();
        assert_eq!(sells, vec![1]);
        let buys: Vec<i64> = shown(&lines, Filter::Buy)
            .iter()
            .map(|line| line.order_id)
            .collect();
        assert_eq!(buys, vec![2, 3]);
        let behind_ids: Vec<i64> = shown(&lines, Filter::Behind)
            .iter()
            .map(|line| line.order_id)
            .collect();
        assert_eq!(behind_ids, vec![1, 2]);
    }

    #[test]
    fn sums_add_sells_in_i128_and_count_buys_without_escrow() {
        let mut sell_one = sample_line(1, true, "Alpha");
        sell_one.price = isk("1,000.00");
        sell_one.left = 3;
        let mut sell_two = sample_line(2, true, "Beta");
        sell_two.price = isk("1,089,000.00");
        sell_two.left = 22;
        let mut buy_one = sample_line(3, false, "Gamma");
        buy_one.escrow = Some(isk("16,600,000.00"));
        let mut buy_two = sample_line(4, false, "Delta");
        buy_two.escrow = Some(isk("400.00"));
        let mut buy_three = sample_line(5, false, "Epsilon");
        buy_three.escrow = None;

        let lines = [sell_one, sell_two, buy_one, buy_two, buy_three];
        let refs: Vec<&Line> = lines.iter().collect();
        let got = sums(&refs);
        assert_eq!(got.orders, 5);
        assert_eq!(got.sell, Some(isk("23,961,000.00")));
        assert_eq!(got.escrow, Some(isk("16,600,400.00")));
        assert_eq!(got.escrow_missing, 1);

        let only_sells: Vec<&Line> = lines[..2].iter().collect();
        let got = sums(&only_sells);
        assert_eq!(got.escrow, None);
        assert_eq!(got.escrow_missing, 0);

        let only_missing_buy: Vec<&Line> = vec![&lines[4]];
        let got = sums(&only_missing_buy);
        assert_eq!(got.sell, Some(Money::ZERO));
        assert_eq!(got.escrow, None);
        assert_eq!(got.escrow_missing, 1);
    }

    #[test]
    fn an_out_of_range_sell_sum_is_none() {
        let mut huge = sample_line(1, true, "Huge");
        huge.price = Money::from_ten_thousandths(i64::MAX);
        huge.left = 2;
        let mut normal = sample_line(2, true, "Normal");
        normal.price = isk("10.00");
        normal.left = 1;
        let refs = vec![&huge, &normal];
        let got = sums(&refs);
        assert_eq!(got.orders, 2);
        assert_eq!(got.sell, None);

        let mut exact = sample_line(3, true, "Exact");
        exact.price = Money::from_ten_thousandths(i64::MAX / 2);
        exact.left = 2;
        assert_eq!(
            sums(&[&exact]).sell,
            Some(Money::from_ten_thousandths((i64::MAX / 2) * 2))
        );

        let mut overflow_escrow = sample_line(4, false, "Buy");
        overflow_escrow.escrow = Some(Money::from_ten_thousandths(i64::MAX));
        let mut another = sample_line(5, false, "Buy 2");
        another.escrow = Some(Money::from_ten_thousandths(1));
        assert_eq!(sums(&[&overflow_escrow, &another]).escrow, None);
    }

    #[test]
    fn sort_lines_puts_sells_first_then_item_without_case_then_order_id() {
        let mut lines = vec![
            sample_line(9, false, "apple"),
            sample_line(4, true, "Zinc"),
            sample_line(7, true, "apple"),
            sample_line(2, true, "Apple"),
            sample_line(1, true, "beta"),
            sample_line(8, false, "Apple"),
            sample_line(3, true, "apple"),
        ];
        sort_lines(&mut lines);
        let order: Vec<i64> = lines.iter().map(|line| line.order_id).collect();
        assert_eq!(order, vec![2, 3, 7, 1, 4, 8, 9]);
    }

    #[test]
    fn state_words_cover_every_standing_and_both_sides() {
        let mut line = sample_line(1, true, "Alpha");
        for (standing, expected) in [
            (Standing::Behind, "Undercut"),
            (Standing::Near(Some(1)), "Undercut 1j"),
            (Standing::Near(Some(0)), "Undercut 0j"),
            (Standing::Near(None), "Undercut ?j"),
            (Standing::First, "First"),
            (Standing::Stale, "Stale"),
            (Standing::Expired, "Expired"),
            (Standing::Unread, "–"),
        ] {
            set_standing(&mut line, standing);
            assert_eq!(state_word(&line), expected);
        }
        line.sell = false;
        for (standing, expected) in [
            (Standing::Behind, "Outbid"),
            (Standing::Near(Some(1)), "Outbid 1j"),
            (Standing::Near(None), "Outbid ?j"),
        ] {
            set_standing(&mut line, standing);
            assert_eq!(state_word(&line), expected);
        }
    }

    #[test]
    fn state_tone_and_best_tone_follow_the_standing() {
        let style = Style::eve_dense();
        let mut line = sample_line(1, true, "Alpha");
        for (standing, tone) in [
            (Standing::Behind, style.stale),
            (Standing::Stale, style.stale),
            (Standing::Expired, style.stale),
            (Standing::Near(Some(1)), style.text),
            (Standing::First, style.mute),
            (Standing::Unread, style.mute),
        ] {
            set_standing(&mut line, standing);
            assert_eq!(state_tone(&style, &line), tone);
        }
        line.compared.best = Some(isk("1,000.00"));
        line.compared.standing = Standing::Behind;
        assert_eq!(best_tone(&style, &line), style.stale);
        line.compared.standing = Standing::Near(Some(1));
        assert_eq!(best_tone(&style, &line), style.text);
        line.compared.standing = Standing::First;
        assert_eq!(best_tone(&style, &line), style.text);
        line.compared.standing = Standing::Stale;
        assert_eq!(best_tone(&style, &line), style.text);
        line.compared.best = None;
        assert_eq!(best_tone(&style, &line), style.mute);
    }

    #[test]
    fn best_price_cell_is_missing_until_the_market_is_read() {
        let mut line = sample_line(1, true, "Alpha");
        set_standing(&mut line, Standing::Unread);
        let cell = cell_for("best", &line, NOW, Separators::CommaDot);
        assert_eq!(cell, missing_cell());
        line.compared.best = Some(isk("999.50"));
        let cell = cell_for("best", &line, NOW, Separators::CommaDot);
        assert_eq!(cell.text, "999.50");
        assert_eq!(cell.key, SortKey::Int(9_995_000));
    }

    #[test]
    fn a_broker_fee_rate_keeps_two_to_four_decimals() {
        assert_eq!(
            percent_text(Rate::from_ppm(12_211), Separators::CommaDot),
            "1.2211%"
        );
        assert_eq!(
            percent_text(Rate::from_ppm(30_000), Separators::CommaDot),
            "3.00%"
        );
        assert_eq!(
            percent_text(Rate::from_ppm(10_000), Separators::CommaDot),
            "1.00%"
        );
        assert_eq!(
            percent_text(Rate::from_ppm(12_340), Separators::CommaDot),
            "1.234%"
        );
        assert_eq!(
            percent_text(Rate::from_ppm(12_211), Separators::DotComma),
            "1,2211%"
        );
    }

    #[test]
    fn ordinal_spells_place_suffixes() {
        for (number, expected) in [
            (1, "1st"),
            (2, "2nd"),
            (3, "3rd"),
            (4, "4th"),
            (11, "11th"),
            (12, "12th"),
            (13, "13th"),
            (21, "21st"),
            (22, "22nd"),
            (23, "23rd"),
            (101, "101st"),
            (111, "111th"),
            (112, "112th"),
            (113, "113th"),
        ] {
            assert_eq!(ordinal(number), expected);
        }
    }

    #[test]
    fn behind_receipt_has_price_market_position_ahead_first_place_and_relist() {
        let mut line = sample_line(1, true, "Hobgoblin II");
        line.price = isk("1,089,000.00");
        line.compared = behind(Standing::Behind, true, "1,089,000.00", "1,079,000.00");
        line.relist_fee = Some(isk("47,432.00"));
        let parts = order_parts(&line, NOW, Separators::CommaDot);
        assert_eq!(parts.title, "Hobgoblin II");
        assert_eq!(parts.subtitle, "Undercut");
        assert_eq!(
            parts.lines,
            vec![
                (
                    "Price".to_owned(),
                    "1,089,000.00".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Market best".to_owned(),
                    "1,079,000.00".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Position".to_owned(),
                    "3rd".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Units ahead".to_owned(),
                    "140".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "First place".to_owned(),
                    "1,078,000.00".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Broker fee".to_owned(),
                    "3.00%".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Relist fee".to_owned(),
                    "47,432.00".to_owned(),
                    ValueTone::Plain,
                    false
                ),
            ]
        );
        assert_eq!(
            parts.total,
            (
                "Undercut by".to_owned(),
                "10,000.00".to_owned(),
                ValueTone::Stale
            )
        );
        assert_eq!(parts.source, "Amamake sell orders, ESI, 4 min ago");
    }

    #[test]
    fn behind_buy_uses_outbid_and_dash_for_unknown_relist_fee() {
        let mut line = sample_line(1, false, "Barrage M");
        line.price = isk("391.11");
        line.compared = behind(Standing::Behind, false, "391.11", "392.50");
        line.compared.position = Some(2);
        line.compared.units_ahead = Some(100);
        line.compared.first_place = Some(isk("392.60"));
        let parts = order_parts(&line, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "Outbid");
        assert!(parts.lines.contains(&(
            "Relist fee".to_owned(),
            "–".to_owned(),
            ValueTone::Plain,
            false
        )));
        assert_eq!(
            parts.total,
            ("Outbid by".to_owned(), "1.39".to_owned(), ValueTone::Stale)
        );
    }

    #[test]
    fn first_receipt_shows_state_first_without_ahead_lines() {
        let mut line = sample_line(1, true, "Tritanium");
        line.price = isk("5.00");
        line.compared = Compared {
            standing: Standing::First,
            best: Some(isk("5.00")),
            market_best: Some(isk("5.00")),
            gap: None,
            position: Some(1),
            units_ahead: Some(0),
            first_place: None,
            near: None,
            read_at: Some(NOW - 240),
        };
        let parts = order_parts(&line, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "First");
        assert_eq!(
            parts.lines,
            vec![
                (
                    "Price".to_owned(),
                    "5.00".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Market best".to_owned(),
                    "5.00".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Position".to_owned(),
                    "1st".to_owned(),
                    ValueTone::Plain,
                    false
                ),
            ]
        );
        assert_eq!(
            parts.total,
            ("State".to_owned(), "First".to_owned(), ValueTone::Plain)
        );
        assert_eq!(parts.source, "Amamake sell orders, ESI, 4 min ago");
    }

    #[test]
    fn stale_with_ahead_shows_the_behind_lines_and_stale_without_one_shows_state() {
        let mut ahead = sample_line(1, true, "Tritanium");
        ahead.price = isk("1,089,000.00");
        ahead.compared = behind(Standing::Stale, true, "1,089,000.00", "1,079,000.00");
        ahead.relist_fee = Some(isk("47,432.00"));
        let parts = order_parts(&ahead, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "Stale");
        assert!(parts.lines.iter().any(|line| line.0 == "Units ahead"));
        assert_eq!(
            parts.total,
            (
                "Undercut by".to_owned(),
                "10,000.00".to_owned(),
                ValueTone::Stale
            )
        );

        let mut alone = sample_line(1, true, "Tritanium");
        alone.price = isk("1,089,000.00");
        alone.compared = Compared {
            standing: Standing::Stale,
            best: Some(isk("1,089,000.00")),
            market_best: Some(isk("1,089,000.00")),
            gap: None,
            position: Some(1),
            units_ahead: Some(0),
            first_place: None,
            near: None,
            read_at: Some(NOW - 90_000),
        };
        let parts = order_parts(&alone, NOW, Separators::CommaDot);
        assert_eq!(parts.lines.len(), 3);
        assert_eq!(
            parts.total,
            ("State".to_owned(), "Stale".to_owned(), ValueTone::Plain)
        );
    }

    #[test]
    fn near_receipt_adds_region_best_and_system_and_plain_total() {
        let mut line = sample_line(1, false, "Barrage M");
        line.price = isk("391.11");
        line.compared = Compared {
            standing: Standing::Near(Some(1)),
            best: Some(isk("396.20")),
            market_best: Some(isk("391.11")),
            gap: Some(isk("5.09")),
            position: Some(1),
            units_ahead: Some(0),
            first_place: None,
            near: Some(Near {
                price: isk("396.20"),
                system: 30_000_001,
                jumps: Some(1),
                gap: isk("5.09"),
            }),
            read_at: Some(NOW - 240),
        };
        line.near_system = Some("Perimeter".to_owned());
        line.region_name = Some("The Forge".to_owned());
        let parts = order_parts(&line, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "Outbid 1j");
        assert_eq!(
            parts.lines,
            vec![
                (
                    "Price".to_owned(),
                    "391.11".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Market best".to_owned(),
                    "391.11".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Position".to_owned(),
                    "1st".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Region best".to_owned(),
                    "396.20".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "System".to_owned(),
                    "Perimeter, 1 jump".to_owned(),
                    ValueTone::Plain,
                    false
                ),
            ]
        );
        assert_eq!(
            parts.total,
            ("Outbid by".to_owned(), "5.09".to_owned(), ValueTone::Plain)
        );
        assert_eq!(parts.source, "The Forge buy orders, ESI, 4 min ago");

        let mut zero = line.clone();
        zero.compared.standing = Standing::Near(Some(0));
        zero.sell = true;
        let parts = order_parts(&zero, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "Undercut 0j");
        assert_eq!(parts.lines[4].1, "Perimeter, 0 jumps");
        assert_eq!(parts.total.0, "Undercut by");

        let mut unknown = line;
        unknown.compared.standing = Standing::Near(None);
        let parts = order_parts(&unknown, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "Outbid ?j");
        assert_eq!(parts.lines[4].1, "Perimeter, ? jumps");
    }

    #[test]
    fn unread_and_expired_receipts_show_their_short_forms() {
        let mut unread = sample_line(1, true, "Tritanium");
        unread.price = isk("5.00");
        unread.compared = compared(Standing::Unread);
        let parts = order_parts(&unread, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "–");
        assert_eq!(
            parts.lines,
            vec![(
                "Price".to_owned(),
                "5.00".to_owned(),
                ValueTone::Plain,
                false
            )]
        );
        assert_eq!(
            parts.total,
            ("Market".to_owned(), "Not read".to_owned(), ValueTone::Plain)
        );
        assert_eq!(parts.source, "Press Update");

        let mut expired = sample_line(1, true, "Tritanium");
        expired.price = isk("5.00");
        expired.compared = compared(Standing::Expired);
        let parts = order_parts(&expired, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "Expired");
        assert_eq!(
            parts.lines,
            vec![(
                "Price".to_owned(),
                "5.00".to_owned(),
                ValueTone::Plain,
                false
            )]
        );
        assert_eq!(
            parts.total,
            ("State".to_owned(), "Expired".to_owned(), ValueTone::Plain)
        );
        assert_eq!(parts.source, "");
    }

    #[test]
    fn fee_parts_list_broker_tax_per_character_total_and_prior_source() {
        let bill = FeeBill {
            sales: isk("1,120,000,000.00"),
            broker: isk("13,453,646.68"),
            tax: isk("37,727,913.59"),
            total: isk("51,181,560.27"),
            share_tenths: Some(46),
            prior: Some(isk("48,178,675.28")),
            by_character: vec![
                Share {
                    id: 101,
                    name: "Kessa Dorn".to_owned(),
                    broker: isk("9,841,206.18"),
                    tax: isk("27,384,758.79"),
                },
                Share {
                    id: 102,
                    name: "Tamo Rhul".to_owned(),
                    broker: isk("3,612,440.50"),
                    tax: isk("10,343,154.80"),
                },
            ],
            late: None,
            partial: None,
            read_at: Some(NOW - 240),
        };
        let parts = fee_parts(&bill, Period::Month, NOW, Separators::CommaDot);
        assert_eq!(parts.title, "Fee bill");
        assert_eq!(parts.subtitle, "30 days");
        assert_eq!(
            parts.lines,
            vec![
                (
                    "Broker and relist".to_owned(),
                    "13,453,646.68".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Kessa Dorn".to_owned(),
                    "9,841,206.18".to_owned(),
                    ValueTone::Plain,
                    true
                ),
                (
                    "Tamo Rhul".to_owned(),
                    "3,612,440.50".to_owned(),
                    ValueTone::Plain,
                    true
                ),
                (
                    "Sales tax".to_owned(),
                    "37,727,913.59".to_owned(),
                    ValueTone::Plain,
                    false
                ),
                (
                    "Kessa Dorn".to_owned(),
                    "27,384,758.79".to_owned(),
                    ValueTone::Plain,
                    true
                ),
                (
                    "Tamo Rhul".to_owned(),
                    "10,343,154.80".to_owned(),
                    ValueTone::Plain,
                    true
                ),
            ]
        );
        assert_eq!(
            parts.total,
            (
                "Total".to_owned(),
                "51,181,560.27".to_owned(),
                ValueTone::Plain
            )
        );
        assert_eq!(
            parts.source,
            "Prior 30 days 48,178,675.28\nWallet journal, ESI, 4 min ago"
        );
    }

    #[test]
    fn fee_parts_use_late_partial_and_nothing_for_all() {
        let mut bill = FeeBill {
            sales: Money::ZERO,
            broker: isk("1,000.00"),
            tax: isk("500.00"),
            total: isk("1,500.00"),
            share_tenths: None,
            prior: None,
            by_character: Vec::new(),
            late: Some("History of Kessa Dorn starts 2027-01-14".to_owned()),
            partial: Some("One character has not been read".to_owned()),
            read_at: None,
        };
        let parts = fee_parts(&bill, Period::Day, NOW, Separators::CommaDot);
        assert_eq!(parts.subtitle, "24 hours");
        assert_eq!(
            parts.source,
            "History of Kessa Dorn starts 2027-01-14\nOne character has not been read\nWallet journal"
        );

        bill.late = None;
        bill.partial = None;
        bill.prior = Some(isk("2,000.00"));
        bill.read_at = Some(NOW - 240);
        let parts = fee_parts(&bill, Period::All, NOW, Separators::CommaDot);
        assert_eq!(parts.source, "Wallet journal, ESI, 4 min ago");

        let parts = fee_parts(&bill, Period::Week, NOW, Separators::CommaDot);
        assert_eq!(
            parts.source,
            "Prior 7 days 2,000.00\nWallet journal, ESI, 4 min ago"
        );
    }

    fn harness(build: impl FnMut(&mut Ui) + 'static) -> Harness<'static> {
        let style = Style::eve_dense();
        let mut build = build;
        let mut first = true;
        let harness = Harness::builder()
            .with_size(egui::vec2(600.0, 500.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if first {
                    first = false;
                    return;
                }
                build(ui);
            });
        Style::eve_dense().apply(&harness.ctx);
        harness
    }

    fn drawn_texts(harness: &Harness<'_, ()>) -> Vec<String> {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Noop
                | egui::Shape::Circle(_)
                | egui::Shape::Ellipse(_)
                | egui::Shape::LineSegment { .. }
                | egui::Shape::Path(_)
                | egui::Shape::Rect(_)
                | egui::Shape::Mesh(_)
                | egui::Shape::QuadraticBezier(_)
                | egui::Shape::CubicBezier(_)
                | egui::Shape::Callback(_) => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn order_receipt_draws_the_behind_texts_in_a_harness() {
        let mut line = sample_line(1, true, "Hobgoblin II");
        line.price = isk("1,089,000.00");
        line.compared = behind(Standing::Behind, true, "1,089,000.00", "1,079,000.00");
        line.broker_rate = Some(Rate::from_ppm(12_211));
        line.relist_fee = Some(isk("57,919.22"));
        let mut harness = harness(move |ui| {
            let style = Style::eve_dense();
            order_receipt(ui, &style, &line, NOW, Separators::CommaDot);
        });
        harness.run_steps(2);
        assert_eq!(
            drawn_texts(&harness),
            vec![
                "Hobgoblin II",
                "Undercut",
                "Price",
                "1,089,000.00",
                "Market best",
                "1,079,000.00",
                "Position",
                "3rd",
                "Units ahead",
                "140",
                "First place",
                "1,078,000.00",
                "Broker fee",
                "1.2211%",
                "Relist fee",
                "57,919.22",
                "Undercut by",
                "10,000.00",
                "Amamake sell orders, ESI, 4 min ago",
            ]
        );
    }

    #[test]
    fn order_receipt_draws_the_near_texts_in_a_harness() {
        let mut line = sample_line(1, false, "Barrage M");
        line.price = isk("391.11");
        line.compared = Compared {
            standing: Standing::Near(Some(1)),
            best: Some(isk("396.20")),
            market_best: Some(isk("391.11")),
            gap: Some(isk("5.09")),
            position: Some(1),
            units_ahead: Some(0),
            first_place: None,
            near: Some(Near {
                price: isk("396.20"),
                system: 30_000_001,
                jumps: Some(1),
                gap: isk("5.09"),
            }),
            read_at: Some(NOW - 240),
        };
        line.near_system = Some("Perimeter".to_owned());
        line.region_name = Some("The Forge".to_owned());
        let mut harness = harness(move |ui| {
            let style = Style::eve_dense();
            order_receipt(ui, &style, &line, NOW, Separators::CommaDot);
        });
        harness.run_steps(2);
        assert_eq!(
            drawn_texts(&harness),
            vec![
                "Barrage M",
                "Outbid 1j",
                "Price",
                "391.11",
                "Market best",
                "391.11",
                "Position",
                "1st",
                "Region best",
                "396.20",
                "System",
                "Perimeter, 1 jump",
                "Outbid by",
                "5.09",
                "The Forge buy orders, ESI, 4 min ago",
            ]
        );
    }

    #[test]
    fn order_receipt_draws_unread_and_expired_texts_in_a_harness() {
        let mut unread = sample_line(1, true, "Tritanium");
        unread.price = isk("5.00");
        unread.compared = compared(Standing::Unread);
        let mut unread_harness = harness(move |ui| {
            let style = Style::eve_dense();
            order_receipt(ui, &style, &unread, NOW, Separators::CommaDot);
        });
        unread_harness.run_steps(2);
        assert_eq!(
            drawn_texts(&unread_harness),
            vec![
                "Tritanium",
                "–",
                "Price",
                "5.00",
                "Market",
                "Not read",
                "Press Update",
            ]
        );

        let mut expired = sample_line(1, true, "Tritanium");
        expired.price = isk("5.00");
        expired.compared = compared(Standing::Expired);
        let mut expired_harness = harness(move |ui| {
            let style = Style::eve_dense();
            order_receipt(ui, &style, &expired, NOW, Separators::CommaDot);
        });
        expired_harness.run_steps(2);
        assert_eq!(
            drawn_texts(&expired_harness),
            vec![
                "Tritanium",
                "Expired",
                "Price",
                "5.00",
                "State",
                "Expired",
                ""
            ]
        );
    }

    #[test]
    fn fee_receipt_draws_the_picture_texts_in_a_harness() {
        let bill = FeeBill {
            sales: isk("1,120,000,000.00"),
            broker: isk("13,453,646.68"),
            tax: isk("37,727,913.59"),
            total: isk("51,181,560.27"),
            share_tenths: Some(46),
            prior: Some(isk("48,178,675.28")),
            by_character: vec![
                Share {
                    id: 101,
                    name: "Kessa Dorn".to_owned(),
                    broker: isk("9,841,206.18"),
                    tax: isk("27,384,758.79"),
                },
                Share {
                    id: 102,
                    name: "Tamo Rhul".to_owned(),
                    broker: isk("3,612,440.50"),
                    tax: isk("10,343,154.80"),
                },
            ],
            late: None,
            partial: None,
            read_at: Some(NOW - 240),
        };
        let mut harness = harness(move |ui| {
            let style = Style::eve_dense();
            fee_receipt(ui, &style, &bill, Period::Month, NOW, Separators::CommaDot);
        });
        harness.run_steps(2);
        assert_eq!(
            drawn_texts(&harness),
            vec![
                "Fee bill",
                "30 days",
                "Broker and relist",
                "13,453,646.68",
                "Kessa Dorn",
                "9,841,206.18",
                "Tamo Rhul",
                "3,612,440.50",
                "Sales tax",
                "37,727,913.59",
                "Kessa Dorn",
                "27,384,758.79",
                "Tamo Rhul",
                "10,343,154.80",
                "Total",
                "51,181,560.27",
                "Prior 30 days 48,178,675.28\nWallet journal, ESI, 4 min ago",
            ]
        );
    }

    #[test]
    fn an_order_behind_a_rival_with_no_units_still_says_by_how_much() {
        let mut line = sample_line(1, true, "Hobgoblin II");
        line.price = isk("1,089,000.00");
        line.compared = behind(Standing::Behind, true, "1,089,000.00", "1,079,000.00");
        line.compared.units_ahead = Some(0);
        let parts = order_parts(&line, NOW, Separators::CommaDot);
        assert_eq!(
            parts.total,
            (
                "Undercut by".to_owned(),
                "10,000.00".to_owned(),
                ValueTone::Stale
            )
        );
        assert!(parts.lines.iter().any(|line| line.0 == "First place"));
    }

    #[test]
    fn one_reason_for_both_periods_is_said_once() {
        let reason = "History of Kessa Dorn is missing 2026-11-01 to 2026-11-09".to_owned();
        let bill = FeeBill {
            sales: Money::ZERO,
            broker: Money::ZERO,
            tax: Money::ZERO,
            total: Money::ZERO,
            share_tenths: None,
            prior: None,
            by_character: Vec::new(),
            late: Some(reason.clone()),
            partial: Some(reason.clone()),
            read_at: None,
        };
        let parts = fee_parts(&bill, Period::Month, NOW, Separators::CommaDot);
        assert_eq!(parts.source, format!("{reason}\nWallet journal"));
    }

    #[test]
    fn a_stale_order_beaten_only_in_the_region_names_that_price() {
        let mut line = picture_a_lines().remove(4);
        line.compared.standing = Standing::Stale;
        line.near_system = Some("Perimeter".to_owned());
        let parts = order_parts(&line, NOW, Separators::CommaDot);
        let value = |label: &str| {
            parts
                .lines
                .iter()
                .find(|line| line.0 == label)
                .map(|line| line.1.as_str())
        };
        assert_eq!(value("Region best"), Some("396.20"));
        assert_eq!(value("System"), Some("Perimeter, 1 jump"));
        assert_eq!(parts.total.0, "Outbid by");
        assert_eq!(parts.total.1, "5.09");
        assert_eq!(parts.subtitle, "Stale");
    }
}
