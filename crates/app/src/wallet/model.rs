//! The Wallet page's pure model: the ledger over the ticked characters, the trades and the
//! journal lines shown by the period and filters. No store, network or clock.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::{BTreeMap, BTreeSet};

use mop_core::industry::TypeId;
use mop_core::ledger::{Booking, Entry, Kind, Ledger, LedgerError, kind_of, ledger};
use mop_core::money::Money;
use mop_store::wallet::{JournalRow, TransactionRow};

use crate::kit::character_filter::Pick;
use crate::kit::fmt::Separators;
use crate::markets::short_station;
use crate::orders::rows::civil_from_days;
use crate::wallet::data::{CharacterHistory, History};

/// Seconds in one day.
const SECONDS_PER_DAY: i64 = 86_400;

/// The window the Wallet page shows and the prior window it compares with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Period {
    Day,
    Week,
    #[default]
    Month,
    Quarter,
    Year,
    All,
}

impl Period {
    pub const ALL: [Period; 6] = [
        Period::Day,
        Period::Week,
        Period::Month,
        Period::Quarter,
        Period::Year,
        Period::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Period::Day => "24 hours",
            Period::Week => "7 days",
            Period::Month => "30 days",
            Period::Quarter => "90 days",
            Period::Year => "1 year",
            Period::All => "All",
        }
    }

    pub fn prior_label(self) -> String {
        format!("Prior {}", self.label())
    }

    /// The window in seconds; `None` for all history.
    pub fn seconds(self) -> Option<i64> {
        match self {
            Period::Day => Some(SECONDS_PER_DAY),
            Period::Week => Some(7 * SECONDS_PER_DAY),
            Period::Month => Some(30 * SECONDS_PER_DAY),
            Period::Quarter => Some(90 * SECONDS_PER_DAY),
            Period::Year => Some(365 * SECONDS_PER_DAY),
            Period::All => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Period::Day => "24h",
            Period::Week => "7d",
            Period::Month => "30d",
            Period::Quarter => "90d",
            Period::Year => "1y",
            Period::All => "all",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|period| period.code() == code)
    }
}

/// Which side of the market the Transactions table shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    #[default]
    All,
    Sold,
    Bought,
}

/// Which flow the Journal table shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Flow {
    #[default]
    All,
    Income,
    Expense,
}

/// One shown trade, with its signed total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trade {
    pub at: i64,
    pub type_id: TypeId,
    pub item: String,
    pub sold: bool,
    pub quantity: u32,
    pub unit_price: Money,
    /// The total: positive for a sale, negative for a purchase.
    pub total: Money,
    pub client: Option<String>,
    pub place_short: String,
    pub place_full: String,
    pub character: String,
}

/// One shown journal line, with its derived label and description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalLine {
    pub at: i64,
    pub type_label: String,
    pub amount: Option<Money>,
    pub balance: Option<Money>,
    pub character: String,
    pub description: String,
}

/// The number of trades before the side filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TradeCounts {
    pub all: usize,
    pub sold: usize,
    pub bought: usize,
}

/// The number of journal lines after the kind filter and before the flow filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LineCounts {
    pub all: usize,
    pub income: usize,
    pub expense: usize,
}

/// Everything the Wallet page needs from the history and filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub ledger: Ledger,
    pub since: Option<i64>,
    /// Why the prior period or the change does not show, in one line for the hover.
    pub late: Option<String>,
    /// What the shown period itself lacks, in one line for the hover.
    pub partial: Option<String>,
    pub trades: Vec<Trade>,
    pub trade_counts: TradeCounts,
    pub sold: Money,
    pub bought: Money,
    pub lines: Vec<JournalLine>,
    pub line_counts: LineCounts,
    pub income: Money,
    pub expense: Money,
    pub net: Money,
}

/// What the ledger part of the Wallet model is built from.
pub struct Totals<'a> {
    pub history: &'a History,
    pub pick: &'a Pick,
    pub period: Period,
    pub now: i64,
    pub balances: &'a BTreeMap<u64, Money>,
}

/// The ledger and what the shown and prior periods lack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerPart {
    pub ledger: Ledger,
    pub since: Option<i64>,
    pub late: Option<String>,
    pub partial: Option<String>,
}

/// What the model is built from.
pub struct Input<'a> {
    pub history: &'a History,
    pub pick: &'a Pick,
    pub period: Period,
    pub now: i64,
    pub items: &'a BTreeMap<TypeId, String>,
    pub places: &'a BTreeMap<i64, String>,
    /// The names of the player's hubs by their station, shown instead of the short station name.
    pub hubs: &'a BTreeMap<i64, String>,
    /// The wallet balance EVE gave last, by login character.
    pub balances: &'a BTreeMap<u64, Money>,
    pub parties: &'a BTreeMap<i64, String>,
    pub side: Side,
    pub flow: Flow,
    pub kind: Option<Kind>,
    pub sep: Separators,
}

/// Days without a wallet line are normal; lines are missing only when the balance does not follow
/// from the line before. Within a day that is EVE's order of lines in one moment, not a gap.
const GAP: i64 = SECONDS_PER_DAY;

/// How far back EVE's journal goes on every read.
const SERVED: i64 = 30 * SECONDS_PER_DAY;

/// The part of the time one character's journal covers.
struct Span<'a> {
    name: &'a str,
    /// Where what is known starts and ends; `None` without a line and a read.
    ends: Option<(i64, i64)>,
    /// Whether the end is a read from EVE and not only the last imported line.
    read: bool,
    /// The times between which lines are missing, rising.
    gaps: Vec<(i64, i64)>,
}

impl<'a> Span<'a> {
    /// `balance` is the wallet balance EVE gave last, for a login character.
    fn of(character: &'a CharacterHistory, balance: Option<Money>) -> Self {
        let first = character.journal.iter().map(|row| row.at).min();
        let last = character.journal.iter().map(|row| row.at).max();
        // A read covers the days EVE serves, also for a character that did nothing in them.
        let served = character
            .fetched_at
            .and_then(|at| at.checked_sub(SERVED).map(|from| (from, at)));
        let ends = match (first.zip(last), served) {
            (Some((first, last)), Some((from, at))) => Some((first.min(from), last.max(at))),
            (lines, served) => lines.or(served),
        };
        let mut gaps = gaps(&character.journal);
        // Between the last line and the days EVE still served, nothing happened only when the
        // balance is still the one after that line.
        if let (Some(last), Some((from, _))) = (last, served)
            && last < from
            && !character
                .journal
                .iter()
                .any(|row| row.at == last && balance.is_some() && row.balance == balance)
        {
            gaps.push((last, from));
        }
        Self {
            name: &character.name,
            ends,
            read: served.is_some(),
            gaps,
        }
    }

    /// Why the character's lines do not cover `from < at <= to`, or `None` when they do. A history
    /// that ends up to `slack` seconds before `to` still counts as covering it.
    fn lacks(&self, from: i64, to: i64, slack: i64) -> Result<Option<String>, LedgerError> {
        let name = self.name;
        let Some((first, last)) = self.ends else {
            return Ok(Some(format!("No history of {name}")));
        };
        if first > from {
            return Ok(Some(format!(
                "History of {name} starts {}",
                day_text(first)
            )));
        }
        if to.checked_sub(last).ok_or(LedgerError::OutOfRange)? > slack {
            return Ok(Some(format!("History of {name} ends {}", day_text(last))));
        }
        let missing = self
            .gaps
            .iter()
            .find(|(start, end)| *start < to && *end > from);
        Ok(missing.map(|(start, end)| {
            format!(
                "History of {name} is missing {} to {}",
                day_text(*start),
                day_text(*end)
            )
        }))
    }
}

/// The times between which `journal` misses lines: the balance after a line is not the balance
/// before the next one, more than a day later. The rows come by EVE's id; lines of one second can
/// have their balances in another order, so any line of the one second may lead to any of the other.
fn gaps(journal: &[JournalRow]) -> Vec<(i64, i64)> {
    journal
        .iter()
        .zip(journal.iter().skip(1))
        .filter(|(before, after)| {
            let apart = after
                .at
                .checked_sub(before.at)
                .is_some_and(|apart| apart > GAP);
            let known = before.balance.is_some() && after.balance.is_some();
            apart
                && known
                && after.amount.is_some()
                && !follows(before, after)
                && !journal
                    .iter()
                    .filter(|row| row.at == before.at)
                    .any(|earlier| {
                        journal
                            .iter()
                            .any(|later| later.at == after.at && follows(earlier, later))
                    })
        })
        .map(|(before, after)| (before.at, after.at))
        .collect()
}

/// Whether the balance after `before` and the amount of `after` give the balance after `after`.
fn follows(before: &JournalRow, after: &JournalRow) -> bool {
    match (before.balance, after.amount, after.balance) {
        // A sum out of range cannot be the balance that was written.
        (Some(held), Some(amount), Some(balance)) => held.checked_add(amount) == Some(balance),
        _ => false,
    }
}

fn day_text(at: i64) -> String {
    let (year, month, day) = civil_from_days(at.div_euclid(SECONDS_PER_DAY));
    format!("{year:04}-{month:02}-{day:02}")
}

/// The first reason any of the characters does not cover `from < at <= to`, with `slack` seconds
/// allowed at the end; a character read from EVE gets `read_slack` instead.
fn first_lack(
    spans: &[Span<'_>],
    (from, to): (i64, i64),
    slack: i64,
    read_slack: i64,
) -> Result<Option<String>, LedgerError> {
    for span in spans {
        let slack = if span.read { read_slack } else { slack };
        if let Some(reason) = span.lacks(from, to, slack)? {
            return Ok(Some(reason));
        }
    }
    Ok(None)
}

fn own_of(history: &History) -> Result<BTreeSet<i64>, LedgerError> {
    history
        .characters
        .iter()
        .map(|character| i64::try_from(character.id).map_err(|_error| LedgerError::OutOfRange))
        .collect()
}

fn ticked_of<'a>(history: &'a History, pick: &Pick) -> Vec<&'a CharacterHistory> {
    history
        .characters
        .iter()
        .filter(|character| pick.holds(character.id))
        .collect()
}

fn start_of(period: Period, now: i64) -> Result<Option<i64>, LedgerError> {
    match period.seconds() {
        Some(seconds) => Ok(Some(
            now.checked_sub(seconds).ok_or(LedgerError::OutOfRange)?,
        )),
        None => Ok(None),
    }
}

/// The ledger over the ticked characters: its lines, the oldest kept line, and why the shown
/// period or the prior one does not compare.
pub fn totals(input: &Totals<'_>) -> Result<LedgerPart, LedgerError> {
    let own = own_of(input.history)?;
    let ticked = ticked_of(input.history, input.pick);
    let spans: Vec<Span<'_>> = ticked
        .iter()
        .map(|character| Span::of(character, input.balances.get(&character.id).copied()))
        .collect();
    let oldest = ticked
        .iter()
        .flat_map(|character| character.journal.iter().map(|row| row.at))
        .min();
    let start = start_of(input.period, input.now)?;
    let mut entries: Vec<Entry<'_>> = Vec::new();
    for (character, span) in ticked.iter().zip(&spans) {
        add_entries(character, &span.gaps, &mut entries)?;
    }
    // The shown period may lack its last tenth, at most a day; the page header shows the age.
    let slack = input
        .period
        .seconds()
        .map_or(GAP, |seconds| seconds.div_euclid(10).min(GAP));
    let partial = match start.or(oldest) {
        Some(from) => first_lack(&spans, (from, input.now), slack, slack)?,
        None => None,
    };
    let (late, covered_from) = match (start, input.period.seconds()) {
        (Some(start), Some(seconds)) if !spans.is_empty() => {
            let from = start.checked_sub(seconds).ok_or(LedgerError::OutOfRange)?;
            let late = first_lack(&spans, (from, start), slack, 0)?;
            let covered = late.is_none().then_some(from);
            (late, covered)
        }
        _ => (None, None),
    };
    let mut ledger = ledger(
        &entries,
        &own,
        input.now,
        input.period.seconds(),
        oldest,
        covered_from,
    )?;
    // Against a period with missing lines a change would be the missing lines, not the player's.
    if partial.is_some() {
        ledger.change = None;
        for line in &mut ledger.lines {
            line.change = None;
        }
    }
    let late = late.or_else(|| start.and(partial.clone()));
    Ok(LedgerPart {
        ledger,
        since: oldest,
        late,
        partial,
    })
}

/// Builds the Wallet page's model from the kept history.
pub fn build(input: &Input<'_>) -> Result<Model, LedgerError> {
    let own = own_of(input.history)?;
    let ticked = ticked_of(input.history, input.pick);
    let start = start_of(input.period, input.now)?;
    let part = totals(&Totals {
        history: input.history,
        pick: input.pick,
        period: input.period,
        now: input.now,
        balances: input.balances,
    })?;
    let (trades, trade_counts, sold, bought) = build_trades(input, &ticked, start)?;
    let (lines, line_counts, income, expense, net) = build_lines(input, &ticked, &own, start)?;
    Ok(Model {
        ledger: part.ledger,
        since: part.since,
        late: part.late,
        partial: part.partial,
        trades,
        trade_counts,
        sold,
        bought,
        lines,
        line_counts,
        income,
        expense,
        net,
    })
}

/// The character's journal lines, and its bought trades that have no line. A trade from before
/// the first kept line, or from a time with missing lines, is left out: its line may be missing.
fn add_entries<'a>(
    character: &'a CharacterHistory,
    gaps: &[(i64, i64)],
    entries: &mut Vec<Entry<'a>>,
) -> Result<(), LedgerError> {
    let lookup = LineLookup::of(character);
    let mut paid: BTreeSet<i64> = BTreeSet::new();
    for row in &character.journal {
        let trade = lookup.trade_for(row);
        // Only money going out pays for a trade: a sale line with the same trade does not.
        if let Some(trade) = trade
            && is_market_line(&row.ref_type)
            && row.amount.is_some_and(|amount| amount < Money::ZERO)
        {
            paid.insert(trade.transaction_id);
        }
        entries.push(entry_of(row, trade));
    }
    let Some(first) = character.journal.iter().map(|row| row.at).min() else {
        return Ok(());
    };
    for trade in &character.transactions {
        let missing = gaps
            .iter()
            .any(|(start, end)| trade.at > *start && trade.at < *end);
        if !trade.is_buy || missing || trade.at < first || paid.contains(&trade.transaction_id) {
            continue;
        }
        let value = trade
            .unit_price
            .checked_mul_qty(u64::from(trade.quantity))
            .ok_or(LedgerError::OutOfRange)?;
        entries.push(Entry {
            at: trade.at,
            ref_type: "market_escrow",
            amount: Some(
                Money::ZERO
                    .checked_sub(value)
                    .ok_or(LedgerError::OutOfRange)?,
            ),
            first_party: None,
            second_party: None,
            booking: Booking::Fill,
        });
    }
    Ok(())
}

/// One journal line for the ledger. An escrow line that belongs to a trade paid for it, also when
/// only the sold side of that trade is kept, as in a trade with oneself.
fn entry_of<'a>(row: &'a JournalRow, trade: Option<&TransactionRow>) -> Entry<'a> {
    let paid = trade.is_some() && row.amount.is_some_and(|amount| amount < Money::ZERO);
    let booking = if row.ref_type == "market_escrow" && paid {
        Booking::Paid
    } else {
        Booking::Line
    };
    Entry {
        at: row.at,
        ref_type: row.ref_type.as_str(),
        amount: row.amount,
        first_party: row.first_party_id,
        second_party: row.second_party_id,
        booking,
    }
}

/// The two kinds of line EVE writes for a trade's price: a sale, and the escrow of a direct buy.
fn is_market_line(ref_type: &str) -> bool {
    matches!(ref_type, "market_transaction" | "market_escrow")
}

/// The hub's name for a station that is one, else the short station name.
fn short_place(input: &Input<'_>, location: i64, full: &str) -> String {
    input
        .hubs
        .get(&location)
        .cloned()
        .unwrap_or_else(|| short_station(full))
}

fn in_window(at: i64, now: i64, start: Option<i64>) -> bool {
    match start {
        Some(start) => at > start && at <= now,
        None => at <= now,
    }
}

fn build_trades(
    input: &Input<'_>,
    ticked: &[&CharacterHistory],
    start: Option<i64>,
) -> Result<(Vec<Trade>, TradeCounts, Money, Money), LedgerError> {
    let mut rows: Vec<(i64, i64, Trade)> = Vec::new();
    let mut counts = TradeCounts::default();
    for character in ticked {
        for row in &character.transactions {
            if !in_window(row.at, input.now, start) {
                continue;
            }
            let magnitude = row
                .unit_price
                .checked_mul_qty(u64::from(row.quantity))
                .ok_or(LedgerError::OutOfRange)?;
            let sold = !row.is_buy;
            let total = if sold {
                magnitude
            } else {
                Money::ZERO
                    .checked_sub(magnitude)
                    .ok_or(LedgerError::OutOfRange)?
            };
            let item = input
                .items
                .get(&row.type_id)
                .cloned()
                .unwrap_or_else(|| format!("Type {}", row.type_id));
            let place_full = input
                .places
                .get(&row.location_id)
                .cloned()
                .unwrap_or_else(|| format!("Location {}", row.location_id));
            let place_short = short_place(input, row.location_id, &place_full);
            let client = input.parties.get(&row.client_id).cloned();
            let trade = Trade {
                at: row.at,
                type_id: row.type_id,
                item,
                sold,
                quantity: row.quantity,
                unit_price: row.unit_price,
                total,
                client,
                place_short,
                place_full,
                character: character.name.clone(),
            };
            counts.all = counts.all.checked_add(1).ok_or(LedgerError::OutOfRange)?;
            if sold {
                counts.sold = counts.sold.checked_add(1).ok_or(LedgerError::OutOfRange)?;
            } else {
                counts.bought = counts
                    .bought
                    .checked_add(1)
                    .ok_or(LedgerError::OutOfRange)?;
            }
            rows.push((row.at, row.transaction_id, trade));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut trades = Vec::new();
    let mut sold_total = Money::ZERO;
    let mut bought_total = Money::ZERO;
    for (_, _, trade) in rows {
        let keep = match input.side {
            Side::All => true,
            Side::Sold => trade.sold,
            Side::Bought => !trade.sold,
        };
        if !keep {
            continue;
        }
        if trade.sold {
            sold_total = sold_total
                .checked_add(trade.total)
                .ok_or(LedgerError::OutOfRange)?;
        } else {
            let positive = Money::ZERO
                .checked_sub(trade.total)
                .ok_or(LedgerError::OutOfRange)?;
            bought_total = bought_total
                .checked_add(positive)
                .ok_or(LedgerError::OutOfRange)?;
        }
        trades.push(trade);
    }
    Ok((trades, counts, sold_total, bought_total))
}

/// The kept trades and placements of one character, indexed for line descriptions.
struct LineLookup<'a> {
    by_transaction: BTreeMap<i64, &'a TransactionRow>,
    by_journal: BTreeMap<i64, &'a TransactionRow>,
    placement_places: BTreeMap<i64, BTreeSet<i64>>,
}

impl<'a> LineLookup<'a> {
    fn of(character: &'a CharacterHistory) -> Self {
        let mut by_transaction = BTreeMap::new();
        let mut by_journal = BTreeMap::new();
        for row in &character.transactions {
            by_transaction.entry(row.transaction_id).or_insert(row);
            by_journal.entry(row.journal_ref_id).or_insert(row);
        }
        let mut placement_places: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        for placement in &character.placements {
            placement_places
                .entry(placement.issued)
                .or_default()
                .insert(placement.location_id);
        }
        Self {
            by_transaction,
            by_journal,
            placement_places,
        }
    }

    fn trade_for(&self, row: &JournalRow) -> Option<&'a TransactionRow> {
        let by_context = (row.context_id_type.as_deref() == Some("market_transaction_id"))
            .then_some(row.context_id)
            .flatten()
            .and_then(|id| self.by_transaction.get(&id).copied());
        by_context.or_else(|| self.by_journal.get(&row.id).copied())
    }
}

fn build_lines(
    input: &Input<'_>,
    ticked: &[&CharacterHistory],
    own: &BTreeSet<i64>,
    start: Option<i64>,
) -> Result<(Vec<JournalLine>, LineCounts, Money, Money, Money), LedgerError> {
    let mut counts = LineCounts::default();
    let mut income = Money::ZERO;
    let mut expense = Money::ZERO;
    let mut rows: Vec<(i64, i64, JournalLine)> = Vec::new();
    for character in ticked {
        let lookup = LineLookup::of(character);
        for row in &character.journal {
            if !in_window(row.at, input.now, start) {
                continue;
            }
            let entry = entry_of(row, lookup.trade_for(row));
            let kind = kind_of(&entry, own);
            if input.kind.is_some_and(|wanted| wanted != kind) {
                continue;
            }
            counts.all = counts.all.checked_add(1).ok_or(LedgerError::OutOfRange)?;
            match row.amount {
                Some(amount) if amount > Money::ZERO => {
                    counts.income = counts
                        .income
                        .checked_add(1)
                        .ok_or(LedgerError::OutOfRange)?;
                }
                Some(amount) if amount < Money::ZERO => {
                    counts.expense = counts
                        .expense
                        .checked_add(1)
                        .ok_or(LedgerError::OutOfRange)?;
                }
                Some(_) | None => {}
            }
            let keeps_flow = match input.flow {
                Flow::All => true,
                Flow::Income => row.amount.is_some_and(|amount| amount > Money::ZERO),
                Flow::Expense => row.amount.is_some_and(|amount| amount < Money::ZERO),
            };
            if !keeps_flow {
                continue;
            }
            if let Some(amount) = row.amount {
                if amount > Money::ZERO {
                    income = income.checked_add(amount).ok_or(LedgerError::OutOfRange)?;
                } else if amount < Money::ZERO {
                    let paid = Money::ZERO
                        .checked_sub(amount)
                        .ok_or(LedgerError::OutOfRange)?;
                    expense = expense.checked_add(paid).ok_or(LedgerError::OutOfRange)?;
                }
            }
            let line = JournalLine {
                at: row.at,
                type_label: type_label(&row.ref_type, kind),
                amount: row.amount,
                balance: row.balance,
                character: character.name.clone(),
                description: describe(row, kind, &lookup, input),
            };
            rows.push((row.at, row.id, line));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let lines = rows.into_iter().map(|(_, _, line)| line).collect();
    let net = income.checked_sub(expense).ok_or(LedgerError::OutOfRange)?;
    Ok((lines, counts, income, expense, net))
}

fn type_label(ref_type: &str, kind: Kind) -> String {
    match kind {
        Kind::Sales => "Sale".to_owned(),
        Kind::Bounties => "Bounty".to_owned(),
        Kind::Purchases => "Purchase".to_owned(),
        Kind::BrokerAndRelist => {
            if ref_type == "relist_fee" {
                "Relist fee".to_owned()
            } else {
                "Broker fee".to_owned()
            }
        }
        Kind::SalesTax => "Sales tax".to_owned(),
        Kind::Courier => "Courier contract".to_owned(),
        Kind::BuyEscrow => "Buy escrow".to_owned(),
        Kind::IndustryJobs => "Industry job".to_owned(),
        Kind::OwnTransfers => "Own transfer".to_owned(),
        Kind::Other => words(ref_type),
    }
}

fn words(ref_type: &str) -> String {
    let spaced = ref_type.replace('_', " ");
    let mut letters = spaced.chars();
    let mut out = String::with_capacity(spaced.len());
    if let Some(first) = letters.next() {
        out.extend(first.to_uppercase());
        out.push_str(letters.as_str());
    }
    out
}

fn describe(row: &JournalRow, kind: Kind, lookup: &LineLookup<'_>, input: &Input<'_>) -> String {
    if is_market_line(&row.ref_type)
        && let Some(trade) = lookup.trade_for(row)
        && (trade.is_buy || row.ref_type == "market_transaction")
    {
        return trade_description(trade, input);
    }
    if kind == Kind::SalesTax
        && let Some(second) = row.second_party_id
        && let Some(name) = input.parties.get(&second)
    {
        return format!("Paid to {name}");
    }
    if is_broker_or_relist(&row.ref_type)
        && let Some(places) = lookup.placement_places.get(&row.at)
        && places.len() == 1
        && let Some(&location) = places.iter().next()
        && let Some(name) = input.places.get(&location)
    {
        return format!("Order at {}", short_place(input, location, name));
    }
    row.description.clone()
}

fn is_broker_or_relist(ref_type: &str) -> bool {
    matches!(ref_type, "brokers_fee" | "broker_fee" | "relist_fee")
}

fn trade_description(trade: &TransactionRow, input: &Input<'_>) -> String {
    let item = input
        .items
        .get(&trade.type_id)
        .map_or_else(|| format!("Type {}", trade.type_id), String::clone);
    let quantity = grouped(u64::from(trade.quantity), input.sep);
    let Some(name) = input.parties.get(&trade.client_id) else {
        return format!("{quantity} {item}");
    };
    if trade.is_buy {
        format!("{quantity} {item} from {name}")
    } else {
        format!("{quantity} {item} to {name}")
    }
}

fn grouped(n: u64, sep: Separators) -> String {
    let digits = n.to_string();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::data::CharacterHistory;
    use mop_store::hub_sales::Placement;

    const NOW: i64 = 1_800_043_200;
    const DAY_START: i64 = NOW - 20 * 3_600;
    const DAY: i64 = 86_400;
    const KESSA: u64 = 101;
    const TAMO: u64 = 102;
    const HOBGOBLIN: TypeId = 1_001;
    const NANITE: TypeId = 1_002;
    const CAP_BOOSTER: TypeId = 1_003;
    const WARRIOR: TypeId = 1_004;
    const BARRAGE: TypeId = 1_005;
    const HAMMERHEAD: TypeId = 1_006;
    const STRONTIUM: TypeId = 1_007;
    const DAMAGE_CONTROL: TypeId = 1_008;
    const STATION: i64 = 60_003_760;
    const OTHER_STATION: i64 = 60_003_761;
    const JITA_FULL: &str = "Jita IV - Moon 4 - Caldari Navy Assembly Plant";
    const VARR: i64 = 5_001;
    const ORU: i64 = 5_002;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn at(hour: i64, minute: i64) -> i64 {
        DAY_START + hour * 3_600 + minute * 60
    }

    fn journal(id: i64, at: i64, ref_type: &str, amount: Option<Money>) -> JournalRow {
        JournalRow {
            id,
            at,
            ref_type: ref_type.to_owned(),
            ref_id: None,
            first_party_id: None,
            second_party_id: None,
            amount,
            balance: None,
            reason: None,
            tax: None,
            tax_receiver_id: None,
            context_id: None,
            context_id_type: None,
            description: format!("EVE {id}"),
        }
    }

    fn transaction(
        id: i64,
        at: i64,
        type_id: TypeId,
        quantity: u32,
        unit_price: &str,
        is_buy: bool,
        client: (i64, i64),
    ) -> TransactionRow {
        TransactionRow {
            transaction_id: id,
            at,
            client_id: client.0,
            is_buy,
            is_personal: true,
            journal_ref_id: client.1,
            location_id: STATION,
            quantity,
            type_id,
            unit_price: isk(unit_price),
        }
    }

    fn character(id: u64, name: &str) -> CharacterHistory {
        CharacterHistory {
            id,
            name: name.to_owned(),
            journal: Vec::new(),
            fetched_at: Some(NOW),
            transactions: Vec::new(),
            placements: Vec::new(),
        }
    }

    fn items() -> BTreeMap<TypeId, String> {
        BTreeMap::from([
            (HOBGOBLIN, "Hobgoblin II".to_owned()),
            (NANITE, "Nanite Repair Paste".to_owned()),
            (CAP_BOOSTER, "Cap Booster 800".to_owned()),
            (WARRIOR, "Warrior II".to_owned()),
            (BARRAGE, "Barrage M".to_owned()),
            (HAMMERHEAD, "Hammerhead II".to_owned()),
            (STRONTIUM, "Strontium Clathrates".to_owned()),
            (DAMAGE_CONTROL, "Damage Control II".to_owned()),
        ])
    }

    static NO_HUBS: BTreeMap<i64, String> = BTreeMap::new();
    static NO_BALANCES: BTreeMap<u64, Money> = BTreeMap::new();

    fn places() -> BTreeMap<i64, String> {
        BTreeMap::from([
            (STATION, JITA_FULL.to_owned()),
            (
                OTHER_STATION,
                "Amarr VIII (Oris) - Emperor Family Academy".to_owned(),
            ),
        ])
    }

    fn parties() -> BTreeMap<i64, String> {
        BTreeMap::from([
            (VARR, "Varr Oksaen".to_owned()),
            (ORU, "Oru Sentek".to_owned()),
        ])
    }

    fn trades_history() -> History {
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.transactions = vec![
            transaction(
                11,
                at(19, 31),
                HOBGOBLIN,
                5,
                "1,089,000.00",
                false,
                (VARR, 1),
            ),
            transaction(10, at(18, 52), NANITE, 40, "31,900.00", false, (VARR, 2)),
            transaction(9, at(17, 8), CAP_BOOSTER, 20, "42,990.00", false, (VARR, 3)),
            transaction(8, at(15, 20), BARRAGE, 1_800, "391.11", true, (ORU, 4)),
            transaction(
                7,
                at(13, 57),
                HAMMERHEAD,
                2,
                "1,620,000.00",
                false,
                (VARR, 5),
            ),
            transaction(6, at(11, 2), STRONTIUM, 400, "2,950.00", false, (VARR, 6)),
            transaction(
                5,
                at(9, 36),
                DAMAGE_CONTROL,
                1,
                "690,000.00",
                false,
                (VARR, 7),
            ),
            transaction(4, at(1, 44), HOBGOBLIN, 3, "1,089,000.00", false, (VARR, 8)),
        ];
        let mut tamo = character(TAMO, "Tamo Rhul");
        tamo.transactions = vec![
            transaction(3, at(16, 44), WARRIOR, 10, "262,000.00", false, (VARR, 9)),
            transaction(2, at(12, 15), NANITE, 300, "21,480.00", true, (ORU, 10)),
            transaction(1, at(8, 11), WARRIOR, 200, "228,700.00", true, (ORU, 11)),
        ];
        History {
            characters: vec![kessa, tamo],
        }
    }

    fn make_input<'a>(
        history: &'a History,
        pick: &'a Pick,
        period: Period,
        items: &'a BTreeMap<TypeId, String>,
        places: &'a BTreeMap<i64, String>,
        parties: &'a BTreeMap<i64, String>,
    ) -> Input<'a> {
        Input {
            history,
            pick,
            period,
            now: NOW,
            items,
            places,
            hubs: &NO_HUBS,
            balances: &NO_BALANCES,
            parties,
            side: Side::All,
            flow: Flow::All,
            kind: None,
            sep: Separators::CommaDot,
        }
    }

    #[test]
    fn period_labels_seconds_and_codes_round_trip() {
        assert_eq!(Period::default(), Period::Month);
        assert_eq!(Period::Day.label(), "24 hours");
        assert_eq!(Period::Week.label(), "7 days");
        assert_eq!(Period::Month.label(), "30 days");
        assert_eq!(Period::Quarter.label(), "90 days");
        assert_eq!(Period::Year.label(), "1 year");
        assert_eq!(Period::All.label(), "All");
        assert_eq!(Period::Day.seconds(), Some(86_400));
        assert_eq!(Period::Week.seconds(), Some(604_800));
        assert_eq!(Period::Month.seconds(), Some(2_592_000));
        assert_eq!(Period::Quarter.seconds(), Some(7_776_000));
        assert_eq!(Period::Year.seconds(), Some(31_536_000));
        assert_eq!(Period::All.seconds(), None);
        assert_eq!(Period::Day.prior_label(), "Prior 24 hours");
        assert_eq!(Period::Month.prior_label(), "Prior 30 days");
        assert_eq!(Period::Year.prior_label(), "Prior 1 year");
        assert_eq!(Period::All.prior_label(), "Prior All");
        for period in Period::ALL {
            assert_eq!(Period::from_code(period.code()), Some(period));
        }
        assert_eq!(Period::from_code("2d"), None);
    }

    #[test]
    fn two_character_trades_give_the_exact_counts_and_sums() {
        let history = trades_history();
        let (items, places, parties) = (items(), places(), parties());
        let input = make_input(&history, &Pick::All, Period::Day, &items, &places, &parties);
        let model = build(&input).expect("model");

        assert_eq!(
            model.trade_counts,
            TradeCounts {
                all: 11,
                sold: 8,
                bought: 3,
            }
        );
        assert_eq!(model.sold, isk("18,577,800.00"));
        assert_eq!(model.bought, isk("52,887,998.00"));
        let times: Vec<i64> = model.trades.iter().map(|trade| trade.at).collect();
        assert_eq!(
            times,
            vec![
                at(19, 31),
                at(18, 52),
                at(17, 8),
                at(16, 44),
                at(15, 20),
                at(13, 57),
                at(12, 15),
                at(11, 2),
                at(9, 36),
                at(8, 11),
                at(1, 44),
            ]
        );
        let first = &model.trades[0];
        assert_eq!(first.type_id, HOBGOBLIN);
        assert_eq!(first.item, "Hobgoblin II");
        assert!(first.sold);
        assert_eq!(first.quantity, 5);
        assert_eq!(first.unit_price, isk("1,089,000.00"));
        assert_eq!(first.total, isk("5,445,000.00"));
        assert_eq!(first.client.as_deref(), Some("Varr Oksaen"));
        assert_eq!(first.place_short, "Jita 4-4");
        assert_eq!(first.place_full, JITA_FULL);
        assert_eq!(first.character, "Kessa Dorn");
        let bought = &model.trades[4];
        assert_eq!(bought.item, "Barrage M");
        assert!(!bought.sold);
        assert_eq!(bought.quantity, 1_800);
        assert_eq!(bought.unit_price, isk("391.11"));
        assert_eq!(bought.total, isk("-703,998.00"));
        assert_eq!(bought.client.as_deref(), Some("Oru Sentek"));
        let tamo = &model.trades[3];
        assert_eq!(tamo.character, "Tamo Rhul");
        assert_eq!(tamo.total, isk("2,620,000.00"));
    }

    #[test]
    fn one_character_ticked_filters_trades_to_that_character() {
        let history = trades_history();
        let (items, places, parties) = (items(), places(), parties());
        let tamo = Pick::Only(BTreeSet::from([TAMO]));
        let input = make_input(&history, &tamo, Period::Day, &items, &places, &parties);
        let model = build(&input).expect("tamo");
        assert_eq!(
            model.trade_counts,
            TradeCounts {
                all: 3,
                sold: 1,
                bought: 2,
            }
        );
        assert_eq!(model.sold, isk("2,620,000.00"));
        assert_eq!(model.bought, isk("52,184,000.00"));
        assert_eq!(model.trades.len(), 3);
        assert!(
            model
                .trades
                .iter()
                .all(|trade| trade.character == "Tamo Rhul")
        );

        let kessa = Pick::Only(BTreeSet::from([KESSA]));
        let input = make_input(&history, &kessa, Period::Day, &items, &places, &parties);
        let model = build(&input).expect("kessa");
        assert_eq!(
            model.trade_counts,
            TradeCounts {
                all: 8,
                sold: 7,
                bought: 1,
            }
        );
        assert_eq!(model.sold, isk("15,957,800.00"));
        assert_eq!(model.bought, isk("703,998.00"));
        assert_eq!(model.trades.len(), 8);
        assert!(
            model
                .trades
                .iter()
                .all(|trade| trade.character == "Kessa Dorn")
        );
    }

    #[test]
    fn side_filter_keeps_counts_and_sums_only_the_shown_rows() {
        let history = trades_history();
        let (items, places, parties) = (items(), places(), parties());
        let counts = TradeCounts {
            all: 11,
            sold: 8,
            bought: 3,
        };

        let mut input = make_input(&history, &Pick::All, Period::Day, &items, &places, &parties);
        input.side = Side::Sold;
        let sold = build(&input).expect("sold");
        assert_eq!(sold.trade_counts, counts);
        assert_eq!(sold.trades.len(), 8);
        assert!(sold.trades.iter().all(|trade| trade.sold));
        assert_eq!(sold.sold, isk("18,577,800.00"));
        assert_eq!(sold.bought, Money::ZERO);

        input.side = Side::Bought;
        let bought = build(&input).expect("bought");
        assert_eq!(bought.trade_counts, counts);
        assert_eq!(bought.trades.len(), 3);
        assert!(bought.trades.iter().all(|trade| !trade.sold));
        assert_eq!(bought.sold, Money::ZERO);
        assert_eq!(bought.bought, isk("52,887,998.00"));
    }

    #[test]
    fn own_transfer_between_them_sums_both_sides_or_one() {
        let kessa_id = i64::try_from(KESSA).expect("id");
        let tamo_id = i64::try_from(TAMO).expect("id");
        let mut out = journal(
            1,
            NOW - 100,
            "player_donation",
            Some(isk("-150,000,000.00")),
        );
        out.first_party_id = Some(kessa_id);
        out.second_party_id = Some(tamo_id);
        let mut incoming = journal(1, NOW - 100, "player_donation", Some(isk("150,000,000.00")));
        incoming.first_party_id = Some(tamo_id);
        incoming.second_party_id = Some(kessa_id);
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.journal = vec![out];
        let mut tamo = character(TAMO, "Tamo Rhul");
        tamo.journal = vec![incoming];
        let history = History {
            characters: vec![kessa, tamo],
        };
        let (items, places, parties) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());

        let input = make_input(&history, &Pick::All, Period::Day, &items, &places, &parties);
        let both = build(&input).expect("both");
        let line = both
            .ledger
            .lines
            .iter()
            .find(|line| line.kind == Kind::OwnTransfers)
            .expect("own transfers");
        assert_eq!(line.entries, 2);
        assert_eq!(line.current, Money::ZERO);
        assert_eq!(both.ledger.current, Money::ZERO);
        assert_eq!(both.lines.len(), 2);
        assert!(
            both.lines
                .iter()
                .all(|line| line.type_label == "Own transfer")
        );
        assert_eq!(
            both.line_counts,
            LineCounts {
                all: 2,
                income: 1,
                expense: 1,
            }
        );
        assert_eq!(both.income, isk("150,000,000.00"));
        assert_eq!(both.expense, isk("150,000,000.00"));
        assert_eq!(both.net, Money::ZERO);

        let only = Pick::Only(BTreeSet::from([KESSA]));
        let input = make_input(&history, &only, Period::Day, &items, &places, &parties);
        let one = build(&input).expect("one");
        let line = one
            .ledger
            .lines
            .iter()
            .find(|line| line.kind == Kind::OwnTransfers)
            .expect("own transfers");
        assert_eq!(line.entries, 1);
        assert_eq!(line.current, isk("-150,000,000.00"));
        assert_eq!(one.lines.len(), 1);
        assert_eq!(one.income, Money::ZERO);
        assert_eq!(one.expense, isk("150,000,000.00"));
        assert_eq!(one.net, isk("-150,000,000.00"));
    }

    fn lines_history() -> History {
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.journal = vec![
            journal(1, NOW - 10, "bounty_prizes", Some(isk("30.00"))),
            journal(2, NOW - 20, "bounty_prizes", Some(isk("-12.00"))),
            journal(3, NOW - 30, "bounty_prizes", Some(Money::ZERO)),
            journal(4, NOW - 40, "bounty_prizes", None),
            journal(5, NOW - 50, "market_transaction", Some(isk("100.00"))),
            journal(6, NOW - 60, "market_transaction", Some(isk("-40.00"))),
        ];
        History {
            characters: vec![kessa],
        }
    }

    #[test]
    fn journal_filters_count_after_kind_and_sum_the_shown_lines() {
        let history = lines_history();
        let (items, places, parties) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let mut input = make_input(&history, &Pick::All, Period::Day, &items, &places, &parties);
        input.kind = Some(Kind::Bounties);

        let all = build(&input).expect("all bounties");
        assert_eq!(
            all.line_counts,
            LineCounts {
                all: 4,
                income: 1,
                expense: 1,
            }
        );
        assert_eq!(all.lines.len(), 4);
        assert_eq!(all.lines[0].amount, Some(isk("30.00")));
        assert_eq!(all.lines[1].amount, Some(isk("-12.00")));
        assert_eq!(all.lines[2].amount, Some(Money::ZERO));
        assert_eq!(all.lines[3].amount, None);
        assert!(all.lines.iter().all(|line| line.type_label == "Bounty"));
        assert_eq!(all.income, isk("30.00"));
        assert_eq!(all.expense, isk("12.00"));
        assert_eq!(all.net, isk("18.00"));

        input.flow = Flow::Income;
        let income = build(&input).expect("income");
        assert_eq!(income.line_counts, all.line_counts);
        assert_eq!(income.lines.len(), 1);
        assert_eq!(income.lines[0].amount, Some(isk("30.00")));
        assert_eq!(income.income, isk("30.00"));
        assert_eq!(income.expense, Money::ZERO);
        assert_eq!(income.net, isk("30.00"));

        input.flow = Flow::Expense;
        let expense = build(&input).expect("expense");
        assert_eq!(expense.line_counts, all.line_counts);
        assert_eq!(expense.lines.len(), 1);
        assert_eq!(expense.lines[0].amount, Some(isk("-12.00")));
        assert_eq!(expense.income, Money::ZERO);
        assert_eq!(expense.expense, isk("12.00"));
        assert_eq!(expense.net, isk("-12.00"));

        input.kind = None;
        input.flow = Flow::All;
        let every = build(&input).expect("every line");
        assert_eq!(
            every.line_counts,
            LineCounts {
                all: 6,
                income: 2,
                expense: 2,
            }
        );
        assert_eq!(every.lines.len(), 6);
        assert_eq!(every.income, isk("130.00"));
        assert_eq!(every.expense, isk("52.00"));
        assert_eq!(every.net, isk("78.00"));

        input.kind = Some(Kind::Other);
        let none = build(&input).expect("no other kind");
        assert_eq!(none.line_counts, LineCounts::default());
        assert!(none.lines.is_empty());
        assert_eq!(none.net, Money::ZERO);
    }

    #[test]
    fn type_labels_map_every_kind_and_spell_other_eve_words() {
        let cases = [
            ("market_transaction", Kind::Sales, "Sale"),
            ("market_transaction", Kind::Purchases, "Purchase"),
            ("brokers_fee", Kind::BrokerAndRelist, "Broker fee"),
            ("broker_fee", Kind::BrokerAndRelist, "Broker fee"),
            ("relist_fee", Kind::BrokerAndRelist, "Relist fee"),
            ("market_provider_tax", Kind::BrokerAndRelist, "Broker fee"),
            ("transaction_tax", Kind::SalesTax, "Sales tax"),
            ("bounty_prizes", Kind::Bounties, "Bounty"),
            ("contract_reward", Kind::Courier, "Courier contract"),
            ("market_escrow", Kind::BuyEscrow, "Buy escrow"),
            ("industry_job_tax", Kind::IndustryJobs, "Industry job"),
            ("player_donation", Kind::OwnTransfers, "Own transfer"),
            ("insurance", Kind::Other, "Insurance"),
            ("player_donation", Kind::Other, "Player donation"),
            ("market_transaction", Kind::Other, "Market transaction"),
        ];
        for (ref_type, kind, expected) in cases {
            assert_eq!(type_label(ref_type, kind), expected, "{ref_type}");
        }
    }

    fn line_at(id: i64) -> i64 {
        NOW - (id - 8_990)
    }

    fn description_history() -> History {
        let with_trade = |mut row: JournalRow, trade: i64| {
            row.context_id_type = Some("market_transaction_id".to_owned());
            row.context_id = Some(trade);
            row
        };
        let with_second = |mut row: JournalRow, second: i64| {
            row.second_party_id = Some(second);
            row
        };
        let line = |id: i64, ref_type: &str, amount: Option<&str>| {
            journal(id, line_at(id), ref_type, amount.map(isk))
        };
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.transactions = vec![
            transaction(
                7001,
                NOW - 101,
                HOBGOBLIN,
                5,
                "1,089,000.00",
                false,
                (VARR, 9002),
            ),
            transaction(7002, NOW - 102, BARRAGE, 1_800, "391.11", true, (ORU, 9004)),
            transaction(
                7003,
                NOW - 103,
                HOBGOBLIN,
                5,
                "1,089,000.00",
                false,
                (9999, 9010),
            ),
            transaction(
                7004,
                NOW - 104,
                BARRAGE,
                1_800,
                "391.11",
                true,
                (9998, 9011),
            ),
        ];
        kessa.journal = vec![
            with_trade(line(9001, "market_transaction", Some("5,445,000.00")), 7001),
            line(9002, "market_transaction", Some("5,445,000.00")),
            line(9003, "market_transaction", Some("1.00")),
            with_trade(line(9004, "market_transaction", Some("-703,998.00")), 7002),
            with_second(line(9005, "transaction_tax", Some("-10.00")), VARR),
            with_second(line(9006, "transaction_tax", Some("-10.00")), 9997),
            line(9007, "brokers_fee", Some("-5.00")),
            line(9008, "relist_fee", Some("-5.00")),
            line(9009, "brokers_fee", Some("-5.00")),
            with_trade(line(9010, "market_transaction", Some("5,445,000.00")), 7003),
            with_trade(line(9011, "market_transaction", Some("-703,998.00")), 7004),
            line(9012, "insurance", Some("-3.00")),
        ];
        kessa.placements = vec![
            Placement {
                order_id: 55,
                location_id: STATION,
                issued: line_at(9007),
            },
            Placement {
                order_id: 56,
                location_id: STATION,
                issued: line_at(9008),
            },
            Placement {
                order_id: 57,
                location_id: OTHER_STATION,
                issued: line_at(9008),
            },
        ];
        History {
            characters: vec![kessa],
        }
    }

    #[test]
    fn descriptions_cover_trades_tax_broker_relist_and_fallbacks() {
        let history = description_history();
        let (items, places, parties) = (items(), places(), parties());
        let input = make_input(&history, &Pick::All, Period::Day, &items, &places, &parties);
        let model = build(&input).expect("model");
        let desc = |id: i64| -> String {
            model
                .lines
                .iter()
                .find(|line| line.at == line_at(id))
                .map(|line| line.description.clone())
                .expect("line")
        };
        assert_eq!(desc(9001), "5 Hobgoblin II to Varr Oksaen");
        assert_eq!(desc(9002), "5 Hobgoblin II to Varr Oksaen");
        assert_eq!(desc(9003), "EVE 9003");
        assert_eq!(desc(9004), "1,800 Barrage M from Oru Sentek");
        assert_eq!(desc(9005), "Paid to Varr Oksaen");
        assert_eq!(desc(9006), "EVE 9006");
        assert_eq!(desc(9007), "Order at Jita 4-4");
        assert_eq!(desc(9008), "EVE 9008");
        assert_eq!(desc(9009), "EVE 9009");
        assert_eq!(desc(9010), "5 Hobgoblin II");
        assert_eq!(desc(9011), "1,800 Barrage M");
        assert_eq!(desc(9012), "EVE 9012");
        let insurance = model
            .lines
            .iter()
            .find(|line| line.at == line_at(9012))
            .expect("insurance line");
        assert_eq!(insurance.type_label, "Insurance");

        // A station that is one of the player's hubs shows the hub's name, and keeps its full name.
        let hubs = BTreeMap::from([(60_003_760, "Home hub".to_owned())]);
        let mut input = input;
        input.hubs = &hubs;
        let named = build(&input).expect("hub model");
        assert!(
            named
                .lines
                .iter()
                .any(|line| line.description == "Order at Home hub")
        );
        let trade = named
            .trades
            .iter()
            .find(|trade| trade.place_short == "Home hub")
            .expect("a trade at the hub");
        assert_eq!(
            trade.place_full,
            "Jita IV - Moon 4 - Caldari Navy Assembly Plant"
        );
        input.hubs = &NO_HUBS;
        input.sep = Separators::DotComma;
        let dotted = build(&input).expect("dotted model");
        let dotted_desc = |id: i64| -> String {
            dotted
                .lines
                .iter()
                .find(|line| line.at == line_at(id))
                .map(|line| line.description.clone())
                .expect("line")
        };
        assert_eq!(dotted_desc(9004), "1.800 Barrage M from Oru Sentek");
        assert_eq!(dotted_desc(9011), "1.800 Barrage M");
    }

    #[test]
    fn late_and_covered_from_show_the_prior_period_only_when_all_are_covered() {
        let days = |count: i64| NOW - count * DAY;
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.journal = vec![
            journal(1, days(70), "bounty_prizes", Some(isk("100.00"))),
            journal(2, days(1), "bounty_prizes", Some(isk("10.00"))),
        ];
        let mut tamo = character(TAMO, "Tamo Rhul");
        tamo.journal = vec![
            journal(1, days(65), "bounty_prizes", Some(isk("50.00"))),
            journal(2, days(45), "bounty_prizes", Some(isk("20.00"))),
        ];
        // Tamo did nothing for 45 days: the wallet still holds what the last line left.
        tamo.journal[1].balance = Some(isk("70.00"));
        let balances = BTreeMap::from([(TAMO, isk("70.00"))]);
        let covered = History {
            characters: vec![kessa.clone(), tamo.clone()],
        };
        let (items, places, parties) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let mut input = make_input(
            &covered,
            &Pick::All,
            Period::Month,
            &items,
            &places,
            &parties,
        );
        input.balances = &balances;
        let model = build(&input).expect("covered");
        assert_eq!(model.since, Some(days(70)));
        assert_eq!(model.late, None);
        assert_eq!(model.ledger.current, isk("10.00"));
        assert_eq!(model.ledger.prior, Some(isk("20.00")));
        assert_eq!(model.ledger.change, Some(isk("-10.00")));

        tamo.journal = vec![journal(2, days(45), "bounty_prizes", Some(isk("20.00")))];
        let late_history = History {
            characters: vec![kessa.clone(), tamo.clone()],
        };
        let input = make_input(
            &late_history,
            &Pick::All,
            Period::Month,
            &items,
            &places,
            &parties,
        );
        let model = build(&input).expect("late");
        assert_eq!(model.since, Some(days(70)));
        assert_eq!(
            model.late.as_deref(),
            Some("History of Tamo Rhul starts 2026-12-01")
        );
        assert_eq!(model.partial, None);
        assert_eq!(model.ledger.prior, None);
        assert_eq!(model.ledger.change, None);

        tamo.journal.clear();
        let missing_history = History {
            characters: vec![kessa, tamo.clone()],
        };
        let input = make_input(
            &missing_history,
            &Pick::All,
            Period::Month,
            &items,
            &places,
            &parties,
        );
        let model = build(&input).expect("missing");
        // Without a line the last read still covers the 30 days EVE serves, not the 30 before.
        assert_eq!(
            model.late.as_deref(),
            Some("History of Tamo Rhul starts 2026-12-16")
        );
        assert_eq!(model.partial, None);
        assert_eq!(model.ledger.prior, None);

        let only_late = Pick::Only(BTreeSet::from([TAMO]));
        let no_lines = History {
            characters: vec![tamo],
        };
        let input = make_input(
            &no_lines,
            &only_late,
            Period::Month,
            &items,
            &places,
            &parties,
        );
        let model = build(&input).expect("only late");
        assert_eq!(model.since, None);
        assert_eq!(
            model.late.as_deref(),
            Some("History of Tamo Rhul starts 2026-12-16")
        );

        let all_input = make_input(&covered, &Pick::All, Period::All, &items, &places, &parties);
        let model = build(&all_input).expect("all history");
        assert_eq!(model.late, None);
        assert_eq!(model.ledger.prior, None);
        assert_eq!(model.ledger.change, None);
    }

    #[test]
    fn overflow_in_a_trade_total_or_line_sum_is_out_of_range() {
        let max = Money::from_ten_thousandths(i64::MAX);
        let (items, places, parties) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let mut trade_character = character(KESSA, "Kessa Dorn");
        trade_character.transactions = vec![TransactionRow {
            transaction_id: 1,
            at: NOW - 10,
            client_id: VARR,
            is_buy: false,
            is_personal: true,
            journal_ref_id: 1,
            location_id: STATION,
            quantity: 2,
            type_id: HOBGOBLIN,
            unit_price: max,
        }];
        let trades = History {
            characters: vec![trade_character],
        };
        let input = make_input(&trades, &Pick::All, Period::Day, &items, &places, &parties);
        assert_eq!(build(&input), Err(LedgerError::OutOfRange));

        let mut journal_character = character(KESSA, "Kessa Dorn");
        journal_character.journal = vec![
            journal(1, NOW - 10, "bounty_prizes", Some(max)),
            journal(
                2,
                NOW - 20,
                "bounty_prizes",
                Some(Money::from_ten_thousandths(1)),
            ),
        ];
        let lines = History {
            characters: vec![journal_character],
        };
        let input = make_input(&lines, &Pick::All, Period::Day, &items, &places, &parties);
        assert_eq!(build(&input), Err(LedgerError::OutOfRange));
    }

    /// EVE's own booking: a direct buy is an escrow line naming its trade, a filled buy order has
    /// no line, and placing the order is an escrow line that names no trade.
    #[test]
    fn purchases_are_the_bought_trades_and_escrow_is_what_orders_still_hold() {
        let mut kessa = character(KESSA, "Kessa Dorn");
        let mut direct = journal(1, at(8, 0), "market_escrow", Some(isk("-703,998.00")));
        direct.context_id = Some(71);
        direct.context_id_type = Some("market_transaction_id".to_owned());
        kessa.journal = vec![
            direct,
            journal(2, at(9, 0), "market_escrow", Some(isk("-6,444,000.00"))),
        ];
        kessa.transactions = vec![
            transaction(71, at(8, 0), BARRAGE, 1_800, "391.11", true, (ORU, 901)),
            // 100 of the 300 ordered at 21,480.00 fill.
            transaction(72, at(10, 0), NANITE, 100, "21,480.00", true, (ORU, 902)),
            // Older than the first kept line, so its escrow line is not kept either.
            transaction(70, at(7, 0), WARRIOR, 1, "228,700.00", true, (ORU, 900)),
        ];
        let history = History {
            characters: vec![kessa],
        };
        let (items, places, parties) = (items(), places(), parties());
        let mut input = make_input(&history, &Pick::All, Period::Day, &items, &places, &parties);
        let model = build(&input).expect("model");
        let row = |kind: Kind| {
            model
                .ledger
                .lines
                .iter()
                .find(|line| line.kind == kind)
                .map(|line| (line.entries, line.current))
                .expect("the row")
        };
        assert_eq!(row(Kind::Purchases), (2, isk("-2,851,998.00")));
        assert_eq!(row(Kind::BuyEscrow), (1, isk("-4,296,000.00")));
        assert_eq!(model.ledger.current, isk("-7,147,998.00"));

        let labels: Vec<(&str, &str)> = model
            .lines
            .iter()
            .map(|line| (line.type_label.as_str(), line.description.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                ("Buy escrow", "EVE 2"),
                ("Purchase", "1,800 Barrage M from Oru Sentek"),
            ]
        );
        input.kind = Some(Kind::Purchases);
        assert_eq!(build(&input).expect("purchases").lines.len(), 1);
    }

    #[test]
    fn a_sale_line_does_not_pay_for_a_bought_trade_of_the_same_id() {
        let mut kessa = character(KESSA, "Kessa Dorn");
        let mut sale = journal(1, at(8, 0), "market_transaction", Some(isk("703,998.00")));
        sale.context_id = Some(71);
        sale.context_id_type = Some("market_transaction_id".to_owned());
        kessa.journal = vec![
            sale,
            journal(2, at(7, 0), "market_escrow", Some(isk("-703,998.00"))),
        ];
        kessa.transactions = vec![transaction(
            71,
            at(8, 0),
            BARRAGE,
            1_800,
            "391.11",
            true,
            (ORU, 901),
        )];
        let history = History {
            characters: vec![kessa],
        };
        let (items, places, parties) = (items(), places(), parties());
        let input = make_input(&history, &Pick::All, Period::Day, &items, &places, &parties);
        let ledger = build(&input).expect("model").ledger;
        let current = |kind: Kind| {
            ledger
                .lines
                .iter()
                .find(|line| line.kind == kind)
                .map(|line| line.current)
        };
        assert_eq!(current(Kind::Sales), Some(isk("703,998.00")));
        assert_eq!(current(Kind::Purchases), Some(isk("-703,998.00")));
        assert_eq!(current(Kind::BuyEscrow), Some(Money::ZERO));
        assert_eq!(ledger.current, Money::ZERO);
    }

    /// A line with the balance after it.
    fn balanced(id: i64, at: i64, amount: &str, balance: &str) -> JournalRow {
        let mut row = journal(id, at, "bounty_prizes", Some(isk(amount)));
        row.balance = Some(isk(balance));
        row
    }

    fn month(kessa: CharacterHistory) -> Model {
        let history = History {
            characters: vec![kessa],
        };
        let (items, places, parties) = (items(), places(), parties());
        let input = make_input(
            &history,
            &Pick::All,
            Period::Month,
            &items,
            &places,
            &parties,
        );
        build(&input).expect("model")
    }

    #[test]
    fn missing_lines_hide_the_comparison_and_say_which_days_are_missing() {
        let days = |count: i64| NOW - count * DAY;
        let mut kessa = character(KESSA, "Kessa Dorn");
        // 100 days of quiet between the first two lines is not a gap: the balance follows. Between
        // 40 and 36 days ago the balance rises by 900 without a line.
        kessa.journal = vec![
            balanced(1, days(170), "100.00", "100.00"),
            balanced(2, days(70), "10.00", "110.00"),
            balanced(3, days(40), "5.00", "115.00"),
            balanced(4, days(36), "20.00", "1,035.00"),
            balanced(5, days(10), "15.00", "1,050.00"),
        ];
        let model = month(kessa.clone());
        assert_eq!(
            model.late.as_deref(),
            Some("History of Kessa Dorn is missing 2026-12-06 to 2026-12-10")
        );
        assert_eq!(model.partial, None);
        assert_eq!(model.ledger.current, isk("15.00"));
        assert_eq!(model.ledger.prior, None);
        assert_eq!(model.ledger.change, None);

        // The same lines without the jump compare as before.
        kessa.journal[3].balance = Some(isk("135.00"));
        kessa.journal[4].balance = Some(isk("150.00"));
        let model = month(kessa);
        assert_eq!(model.late, None);
        assert_eq!(model.ledger.prior, Some(isk("25.00")));
        assert_eq!(model.ledger.change, Some(isk("-10.00")));
    }

    #[test]
    fn a_history_that_ends_early_shows_its_prior_period_but_no_change() {
        let days = |count: i64| NOW - count * DAY;
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.fetched_at = None;
        kessa.journal = vec![
            balanced(1, days(70), "100.00", "100.00"),
            balanced(2, days(45), "30.00", "130.00"),
            balanced(3, days(10), "20.00", "150.00"),
        ];
        let model = month(kessa);
        let reason = Some("History of Kessa Dorn ends 2027-01-05");
        assert_eq!(model.partial.as_deref(), reason);
        assert_eq!(model.late.as_deref(), reason);
        assert_eq!(model.ledger.current, isk("20.00"));
        assert_eq!(model.ledger.prior, Some(isk("30.00")));
        assert_eq!(model.ledger.change, None);
        assert!(model.ledger.lines.iter().all(|line| line.change.is_none()));
    }

    #[test]
    fn a_purchase_among_missing_lines_moves_nothing_out_of_escrow() {
        let days = |count: i64| NOW - count * DAY;
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.journal = vec![
            balanced(1, days(20), "100.00", "100.00"),
            balanced(2, days(10), "50.00", "9,000.00"),
        ];
        kessa.transactions = vec![transaction(
            71,
            days(15),
            BARRAGE,
            1_800,
            "391.11",
            true,
            (ORU, 901),
        )];
        let model = month(kessa);
        for line in &model.ledger.lines {
            if matches!(line.kind, Kind::Purchases | Kind::BuyEscrow) {
                assert_eq!((line.entries, line.current), (0, Money::ZERO));
            }
        }
        assert_eq!(model.ledger.current, isk("150.00"));
        // The trade itself is known and stays in Transactions.
        assert_eq!(model.bought, isk("703,998.00"));
    }

    fn model_of(kessa: CharacterHistory, period: Period, balance: Option<&str>) -> Model {
        let history = History {
            characters: vec![kessa],
        };
        let balances: BTreeMap<u64, Money> = balance
            .map(|amount| (KESSA, isk(amount)))
            .into_iter()
            .collect();
        let (items, places, parties) = (items(), places(), parties());
        let mut input = make_input(&history, &Pick::All, period, &items, &places, &parties);
        input.balances = &balances;
        build(&input).expect("model")
    }

    /// The last line is 45 days old and EVE serves 30, so 15 days are known only by the balance.
    #[test]
    fn days_before_the_served_ones_are_covered_only_when_the_balance_still_follows() {
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.journal = vec![
            balanced(1, NOW - 70 * DAY, "100.00", "100.00"),
            balanced(2, NOW - 45 * DAY, "30.00", "130.00"),
        ];
        let quiet = model_of(kessa.clone(), Period::Month, Some("130.00"));
        assert_eq!(quiet.late, None);
        assert_eq!(quiet.ledger.prior, Some(isk("30.00")));
        assert_eq!(quiet.ledger.change, Some(isk("-30.00")));

        let reason = Some("History of Kessa Dorn is missing 2026-12-01 to 2026-12-16");
        for balance in [Some("5,000.00"), None] {
            let moved = model_of(kessa.clone(), Period::Month, balance);
            assert_eq!(moved.late.as_deref(), reason);
            assert_eq!(moved.partial, None);
            assert_eq!(moved.ledger.prior, None);
            assert_eq!(moved.ledger.change, None);
        }
    }

    #[test]
    fn an_old_read_gives_no_change_over_24_hours_but_does_over_30_days() {
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.fetched_at = Some(NOW - 20 * 3_600);
        kessa.journal = vec![
            balanced(1, NOW - 80 * DAY, "100.00", "100.00"),
            balanced(2, NOW - 30 * 3_600, "30.00", "130.00"),
            balanced(3, NOW - 21 * 3_600, "20.00", "150.00"),
        ];
        let day = model_of(kessa.clone(), Period::Day, Some("150.00"));
        assert_eq!(
            day.partial.as_deref(),
            Some("History of Kessa Dorn ends 2027-01-15")
        );
        assert_eq!(day.ledger.prior, Some(isk("30.00")));
        assert_eq!(day.ledger.change, None);
        let month = model_of(kessa.clone(), Period::Month, Some("150.00"));
        assert_eq!(month.partial, None);
        assert_eq!(month.ledger.change, Some(isk("50.00")));

        // Read 47 hours ago, one hour into the day before: that day is not known either.
        kessa.journal.truncate(1);
        kessa.fetched_at = Some(NOW - 47 * 3_600);
        let older = model_of(kessa, Period::Day, Some("100.00"));
        assert!(older.late.is_some());
        assert_eq!(older.ledger.prior, None);
    }

    /// A sale and its tax share a second, and the line with the lower id has the later balance.
    #[test]
    fn lines_of_one_second_in_another_order_are_no_gap() {
        let mut kessa = character(KESSA, "Kessa Dorn");
        kessa.journal = vec![
            balanced(1, NOW - 70 * DAY, "100.00", "100.00"),
            balanced(2, NOW - 50 * DAY, "-5.00", "195.00"),
            balanced(3, NOW - 50 * DAY, "100.00", "200.00"),
            balanced(4, NOW - 5 * DAY, "1.00", "196.00"),
        ];
        let model = model_of(kessa, Period::Month, Some("196.00"));
        assert_eq!(model.late, None);
        assert_eq!(model.ledger.prior, Some(isk("95.00")));
        assert_eq!(model.ledger.change, Some(isk("-94.00")));
    }
}
