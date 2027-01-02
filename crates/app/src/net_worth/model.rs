//! The Net worth page's sums, without drawing: filters, per-day totals, rows, axis and changes.
//! Pure code: no store, no egui and no clock.
//!
//! The `saturating_*` calls here work on moments, day numbers, tick positions and remainders, never
//! on an amount: days are seconds over 86,400 and remainders are below their divisor, so none of
//! them comes near the end of its type.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::net_worth::{CharacterKey, Part, STALE_AFTER};
use mop_core::price_history::day_of;
use mop_market::plex::PLEX;
use mop_store::net_worth::Account;

use crate::kit::character_filter::Pick;
use crate::kit::fmt::MISSING;
use crate::net_worth::data::load::HiddenPoint;
use crate::net_worth::data::pricer::PriceSource;
use crate::net_worth::data::{MemberValue, ValuedPoint};
use crate::net_worth::summary::{self, SummaryError};
use crate::orders::rows::{civil_from_days, utc_text};

/// Neighbouring points further apart than this many seconds are not joined by the line.
pub const GAP_SECS: i64 = 259_200;
const SECONDS_PER_DAY: i64 = 86_400;
const RANGE_SLACK: i64 = 2 * SECONDS_PER_DAY;
const LONG_DAY_SPAN: i64 = 300;
const MAX_STEPS: i128 = 5;
const DAY_TICK_COUNT: i64 = 4;

/// One band of the chart, from the bottom of the stack to the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Band {
    Part(Part),
    Plex,
}

impl Band {
    /// Every band, bottom first.
    pub const ALL: [Band; 9] = [
        Band::Part(Part::Assets),
        Band::Part(Part::Wallet),
        Band::Part(Part::SellOrders),
        Band::Plex,
        Band::Part(Part::IndustryJobs),
        Band::Part(Part::BuyEscrow),
        Band::Part(Part::Contracts),
        Band::Part(Part::ContractCollateral),
        Band::Part(Part::Implants),
    ];

    /// The band's name in rows and lists.
    pub fn label(self) -> &'static str {
        match self {
            Band::Part(Part::Assets) => "Assets",
            Band::Part(Part::Wallet) => "Wallet",
            Band::Part(Part::SellOrders) => "Sell orders",
            Band::Plex => "PLEX vault",
            Band::Part(Part::IndustryJobs) => "Jobs",
            Band::Part(Part::BuyEscrow) => "Buy escrow",
            Band::Part(Part::Contracts) => "Contracts",
            Band::Part(Part::ContractCollateral) => "Collateral",
            Band::Part(Part::Implants) => "Implants",
        }
    }
}

/// The character filter's id for a character key: the id itself, or the 64-bit FNV-1a hash of a
/// name with the top bit set, so names are stable between starts and never clash with EVE ids.
pub fn filter_id(key: &CharacterKey) -> u64 {
    match key {
        CharacterKey::Id(id) => *id,
        CharacterKey::Name(name) => {
            let mut hash = 0xcbf2_9ce4_8422_2325_u64;
            for byte in name.as_bytes() {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash | (1_u64 << 63)
        }
    }
}

/// What could not be worked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelError {
    Overflow,
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => f.write_str("net worth is too large to add up"),
        }
    }
}

impl std::error::Error for ModelError {}

impl From<SummaryError> for ModelError {
    fn from(_error: SummaryError) -> Self {
        Self::Overflow
    }
}

/// One band's amount at one day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Value {
    pub amount: Money,
    /// At least one counted character has this band unknown; show a dash when the amount is zero.
    pub incomplete: bool,
}

impl Value {
    const ZERO: Self = Self {
        amount: Money::ZERO,
        incomplete: false,
    };

    /// This value with another added: the amounts summed, and unknown when either is.
    fn plus(self, other: Self) -> Result<Self, ModelError> {
        Ok(Self {
            amount: self
                .amount
                .checked_add(other.amount)
                .ok_or(ModelError::Overflow)?,
            incomplete: self.incomplete || other.incomplete,
        })
    }

    /// Whether the band has something to show: an amount or an unknown.
    fn is_active(self) -> bool {
        self.amount != Money::ZERO || self.incomplete
    }
}

/// One stored day of the chart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Day {
    /// Unix seconds of the point.
    pub at: i64,
    pub total: Money,
    /// One value for each band of [`Model::bands`].
    pub values: Vec<Value>,
    /// Names of the counted characters whose data was stale at this point, sorted.
    pub older: Vec<String>,
    /// The price words and the recorded time, or `jEve`.
    pub source: String,
}

/// The change between two points. It counts only what both of them know: a character added or
/// removed in between, a part fetched for the first time and PLEX without a price are left out,
/// since none of them is a gain or a loss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeResult {
    Change {
        amount: Money,
        percent: Option<i64>,
        price_moves: Option<Money>,
        everything_else: Option<Money>,
        /// What was left out, one line each: a character, or a character and its parts.
        left_out: Vec<String>,
    },
    /// The two points know nothing in common; the text says so.
    Missing(String),
}

/// The change since the point before the last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Since2 {
    pub label: String,
    pub change: ChangeResult,
}

/// The change over the whole range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Over {
    pub label: String,
    pub change: ChangeResult,
}

/// One row of the by-character table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterRow {
    pub name: String,
    pub assets: Value,
    pub wallet: Value,
    pub sell_orders: Value,
    pub other: Value,
    pub total: Value,
    /// Age in seconds when the data is older than `STALE_AFTER`.
    pub stale: Option<i64>,
}

/// The footer of the by-character table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub assets: Value,
    pub wallet: Value,
    pub sell_orders: Value,
    pub other: Value,
    pub total: Value,
}

/// One row of the parts table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartRow {
    pub band: Band,
    pub value: Value,
    /// Share of the total in tenths of a percent, rounded half away from zero.
    pub share: i64,
    pub prices: String,
}

/// Everything the page draws, worked out once from the loaded points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub days: Vec<Day>,
    pub segments: Vec<Range<usize>>,
    pub bands: Vec<Band>,
    pub axis: Vec<Money>,
    pub day_ticks: Vec<(i64, String)>,
    pub total: Money,
    pub incomplete: Vec<String>,
    pub unpriced: BTreeMap<TypeId, u64>,
    pub since: Option<Since2>,
    pub over_range: Option<Over>,
    pub characters: Vec<CharacterRow>,
    pub character_totals: Totals,
    pub parts: Vec<PartRow>,
}

impl Model {
    /// For each pair of neighbouring segments, the two records either side of the gap between
    /// them: the last record before the gap and the first record after it.
    pub fn gaps(&self) -> Vec<Range<usize>> {
        let mut gaps = Vec::new();
        for pair in self.segments.windows(2) {
            let (Some(left), Some(right)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            let Some(before) = left.end.checked_sub(1) else {
                continue;
            };
            let Some(end) = before.checked_add(2) else {
                continue;
            };
            if right.start == left.end {
                gaps.push(before..end);
            }
        }
        gaps
    }
}

/// What the model is built from.
pub struct Input<'a> {
    pub points: &'a [ValuedPoint],
    pub repriced: Option<&'a ValuedPoint>,
    pub accounts: &'a [Account],
    pub pick: &'a Pick,
    pub shown: &'a BTreeSet<Band>,
    pub from: i64,
    pub range_days: Option<i64>,
    pub now: i64,
    pub price: &'a str,
    pub name: &'a dyn Fn(&CharacterKey) -> String,
}

/// One row of the list of points taken off the chart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenRow {
    /// Unix seconds of the point.
    pub at: i64,
    pub when: String,
    /// Whether every counted value is jEve's own.
    pub imported: bool,
    /// The total the chart showed for it; `None` when it is too large to add up.
    pub total: Option<Money>,
}

/// The rows of the hidden points, in their order, with the totals under the input's filters.
pub fn hidden_rows(hidden: &[HiddenPoint], input: &Input<'_>) -> Vec<HiddenRow> {
    let bands: Vec<Band> = input.shown.iter().copied().collect();
    hidden
        .iter()
        .map(|point| HiddenRow {
            at: point.at,
            when: moment_text(point.at, input.now),
            imported: point
                .valued
                .as_ref()
                .is_ok_and(|valued| all_imported(valued, input)),
            total: point
                .valued
                .as_ref()
                .ok()
                .and_then(|valued| shown_total(valued, input, &bands)),
        })
        .collect()
}

/// The sum of the shown bands at one point; `None` when it does not fit.
fn shown_total(point: &ValuedPoint, input: &Input<'_>, bands: &[Band]) -> Option<Money> {
    shown_values(point, input, bands)
        .ok()?
        .into_iter()
        .try_fold(Money::ZERO, |sum, value| sum.checked_add(value.amount))
}

/// A moment as `23 Nov 19:40` in EVE time, with the year when it is not the year of `now`.
pub fn moment_text(at: i64, now: i64) -> String {
    let (year, _month, _date) = civil_from_days(day_of(at));
    let (this_year, _month, _date) = civil_from_days(day_of(now));
    let day = short_day(day_of(at));
    let time = short_time(at);
    if year == this_year {
        format!("{day} {time}")
    } else {
        format!("{day} {year} {time}")
    }
}

/// Works out the page's model from the points; `None` when there are no points.
pub fn build(input: &Input<'_>) -> Result<Option<Model>, ModelError> {
    let Some(last_point) = input.points.last() else {
        return Ok(None);
    };
    let shown_bands: Vec<Band> = Band::ALL
        .into_iter()
        .filter(|band| input.shown.contains(band))
        .collect();

    let mut raw_days = Vec::with_capacity(input.points.len());
    for point in input.points {
        raw_days.push((point.value.at, shown_values(point, input, &shown_bands)?));
    }
    let active: Vec<usize> = (0..shown_bands.len())
        .filter(|&index| {
            raw_days
                .iter()
                .any(|(_, values)| values.get(index).is_some_and(|value| value.is_active()))
        })
        .collect();
    let bands: Vec<Band> = active
        .iter()
        .filter_map(|&index| shown_bands.get(index).copied())
        .collect();

    let mut days = Vec::with_capacity(input.points.len());
    for (point, (at, raw_values)) in input.points.iter().zip(&raw_days) {
        let mut values = Vec::with_capacity(bands.len());
        let mut total = Money::ZERO;
        for &index in &active {
            let Some(&value) = raw_values.get(index) else {
                continue;
            };
            total = total
                .checked_add(value.amount)
                .ok_or(ModelError::Overflow)?;
            values.push(value);
        }
        days.push(Day {
            at: *at,
            total,
            values,
            older: older_names(point, input),
            source: day_source(point, input),
        });
    }

    let segments = segments(&days);
    let total = days.last().map_or(Money::ZERO, |day| day.total);
    let axis = axis_for(stack_max(&days)?);
    let day_ticks = day_ticks_of(&days);
    let incomplete = incomplete_names(last_point, input);
    let unpriced = last_unpriced(last_point, input, &shown_bands)?;
    let since = since_change(input)?;
    let over_range = over_range_change(input)?;
    let (characters, character_totals) = character_rows(last_point, input)?;
    let parts = part_rows(last_point, input, &shown_bands, total)?;

    Ok(Some(Model {
        days,
        segments,
        bands,
        axis,
        day_ticks,
        total,
        incomplete,
        unpriced,
        since,
        over_range,
        characters,
        character_totals,
        parts,
    }))
}

/// The filtered values of every shown band at one point, in the order of `bands`.
fn shown_values(
    point: &ValuedPoint,
    input: &Input<'_>,
    bands: &[Band],
) -> Result<Vec<Value>, ModelError> {
    let mut values = Vec::with_capacity(bands.len());
    for &band in bands {
        let value = match band {
            Band::Part(part) => part_value(point, part, input)?,
            Band::Plex => plex_band_value(point, input)?,
        };
        values.push(value);
    }
    Ok(values)
}

/// One part's sum over the counted characters, and whether any of them has it unknown.
fn part_value(point: &ValuedPoint, part: Part, input: &Input<'_>) -> Result<Value, ModelError> {
    let mut amount = Money::ZERO;
    let mut incomplete = false;
    for (key, member) in &point.members {
        if !input.pick.holds(filter_id(key)) {
            continue;
        }
        let value = member.parts.get(&part).copied().unwrap_or(Money::ZERO);
        amount = amount.checked_add(value).ok_or(ModelError::Overflow)?;
        if member.unknown.contains(&part) {
            incomplete = true;
        }
    }
    Ok(Value { amount, incomplete })
}

/// The PLEX vault's value for the counted accounts at one point.
fn plex_band_value(point: &ValuedPoint, input: &Input<'_>) -> Result<Value, ModelError> {
    let units = counted_plex_units(point, input.accounts, input.pick)?;
    if units == 0 {
        return Ok(Value::ZERO);
    }
    match point.plex_price {
        Some(price) => {
            let amount = price.checked_mul_qty(units).ok_or(ModelError::Overflow)?;
            Ok(Value {
                amount,
                incomplete: false,
            })
        }
        None => Ok(Value {
            amount: Money::ZERO,
            incomplete: true,
        }),
    }
}

/// The PLEX units of the accounts the pick counts.
fn counted_plex_units(
    point: &ValuedPoint,
    accounts: &[Account],
    pick: &Pick,
) -> Result<u64, ModelError> {
    match pick {
        Pick::All => point
            .plex_by_account
            .values()
            .try_fold(0_u64, |sum, &units| {
                sum.checked_add(units).ok_or(ModelError::Overflow)
            }),
        Pick::Only(_) => {
            let mut total = 0_u64;
            for account in accounts {
                if !account.characters.iter().any(|id| pick.holds(*id)) {
                    continue;
                }
                let Some(&units) = point.plex_by_account.get(&account.id) else {
                    continue;
                };
                total = total.checked_add(units).ok_or(ModelError::Overflow)?;
            }
            Ok(total)
        }
    }
}

/// Every counted character whose shown parts are unknown, by name.
fn incomplete_names(point: &ValuedPoint, input: &Input<'_>) -> Vec<String> {
    let mut rows: Vec<(String, Vec<&'static str>)> = Vec::new();
    for (key, member) in &point.members {
        if !input.pick.holds(filter_id(key)) {
            continue;
        }
        let mut labels = Vec::new();
        for band in Band::ALL {
            if !input.shown.contains(&band) {
                continue;
            }
            let Band::Part(part) = band else {
                continue;
            };
            if member.unknown.contains(&part) {
                labels.push(band.label());
            }
        }
        if !labels.is_empty() {
            rows.push(((input.name)(key), labels));
        }
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rows.into_iter()
        .map(|(name, labels)| format!("{name}: {}", labels.join(", ")))
        .collect()
}

/// The unpriced units of the last day: counted characters, shown parts, and PLEX.
fn last_unpriced(
    point: &ValuedPoint,
    input: &Input<'_>,
    shown_bands: &[Band],
) -> Result<BTreeMap<TypeId, u64>, ModelError> {
    let mut out: BTreeMap<TypeId, u64> = BTreeMap::new();
    for (key, member) in &point.members {
        if !input.pick.holds(filter_id(key)) {
            continue;
        }
        for &band in shown_bands {
            let Band::Part(part) = band else {
                continue;
            };
            let Some(units) = member.unpriced.get(&part) else {
                continue;
            };
            for (&type_id, &count) in units {
                let entry = out.entry(type_id).or_insert(0);
                *entry = entry.checked_add(count).ok_or(ModelError::Overflow)?;
            }
        }
    }
    if input.shown.contains(&Band::Plex) {
        let units = counted_plex_units(point, input.accounts, input.pick)?;
        if units > 0 && point.plex_price.is_none() {
            let entry = out.entry(PLEX).or_insert(0);
            *entry = entry.checked_add(units).ok_or(ModelError::Overflow)?;
        }
    }
    Ok(out)
}

/// The counted characters stale at one point, sorted by name.
fn older_names(point: &ValuedPoint, input: &Input<'_>) -> Vec<String> {
    let mut names: Vec<String> = point
        .value
        .stale
        .iter()
        .filter(|(key, _age)| input.pick.holds(filter_id(key)))
        .map(|(key, _age)| (input.name)(key))
        .collect();
    names.sort();
    names
}

/// Whether a point has counted characters and all their values are jEve's own.
fn all_imported(point: &ValuedPoint, input: &Input<'_>) -> bool {
    let mut counted = point
        .members
        .iter()
        .filter(|(key, _member)| input.pick.holds(filter_id(key)))
        .map(|(_key, member)| member);
    let first = counted.next();
    first.is_some_and(|member| member.imported) && counted.all(|member| member.imported)
}

/// Where a point's prices came from, with its recorded time.
fn day_source(point: &ValuedPoint, input: &Input<'_>) -> String {
    let at = point.value.at;
    let time = short_time(at);
    if all_imported(point, input) {
        return format!("jEve, recorded {time}");
    }
    let priced_on = match point.source {
        PriceSource::Copy { published_at } => published_at.map(day_of),
        PriceSource::History { newest_day } => newest_day,
    };
    if let Some(day) = priced_on
        && day != day_of(at)
    {
        return format!("{} of {}, recorded {time}", input.price, short_day(day));
    }
    format!("{}, recorded {time}", input.price)
}

/// A point's moment as UTC `HH:MM`.
fn short_time(at: i64) -> String {
    let text = utc_text(at);
    text.split_once(' ')
        .map_or(text.as_str(), |(_day, time)| time)
        .to_owned()
}

/// Whether each day is joined to the next by the chart's line: a gap over `GAP_SECS` splits.
fn segments(days: &[Day]) -> Vec<Range<usize>> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut previous: Option<i64> = None;
    for (index, day) in days.iter().enumerate() {
        if previous.is_some_and(|before| day.at.saturating_sub(before) > GAP_SECS) {
            segments.push(start..index);
            start = index;
        }
        previous = Some(day.at);
    }
    if !days.is_empty() {
        segments.push(start..days.len());
    }
    segments
}

/// The highest stack top over the days, or zero: each day's sum of the parts above zero.
fn stack_max(days: &[Day]) -> Result<Money, ModelError> {
    let mut highest = Money::ZERO;
    for day in days {
        let mut top = Money::ZERO;
        for value in &day.values {
            if value.amount > Money::ZERO {
                top = top.checked_add(value.amount).ok_or(ModelError::Overflow)?;
            }
        }
        if top > highest {
            highest = top;
        }
    }
    Ok(highest)
}

/// Axis ticks from zero in steps of 1, 2 or 5 times a power of ten ISK.
fn axis_for(top: Money) -> Vec<Money> {
    let top_units = i128::from(top.ten_thousandths());
    if top_units <= 0 {
        return vec![Money::ZERO];
    }
    let Some(step) = axis_step(top_units) else {
        return vec![Money::ZERO];
    };
    let Some(numerator) = top_units.checked_add(step.saturating_sub(1)) else {
        return vec![Money::ZERO];
    };
    let intervals = numerator / step;
    let Some(rounded) = intervals.checked_mul(step) else {
        return vec![Money::ZERO];
    };
    let mut ticks = Vec::new();
    if rounded <= i128::from(i64::MAX) {
        for index in 0..=intervals {
            let units = index.saturating_mul(step);
            let Ok(count) = i64::try_from(units) else {
                continue;
            };
            ticks.push(Money::from_ten_thousandths(count));
        }
    } else {
        for index in 0..intervals {
            let Ok(count) = i64::try_from(index.saturating_mul(step)) else {
                break;
            };
            ticks.push(Money::from_ten_thousandths(count));
        }
        ticks.push(Money::from_ten_thousandths(i64::MAX));
    }
    ticks
}

/// The smallest 1, 2 or 5 times a power of ten (in ten-thousandths) that reaches `top` in at
/// most five steps.
fn axis_step(top: i128) -> Option<i128> {
    let mut magnitude = 1_i128;
    for _ in 0..=20 {
        for multiplier in [1_i128, 2, 5] {
            let step = multiplier.checked_mul(magnitude)?;
            if top <= step.checked_mul(MAX_STEPS)? {
                return Some(step);
            }
        }
        magnitude = magnitude.checked_mul(10)?;
    }
    None
}

/// The x-axis ticks: up to four whole days evenly spread from the first to the last.
fn day_ticks_of(days: &[Day]) -> Vec<(i64, String)> {
    let (Some(first), Some(last)) = (days.first(), days.last()) else {
        return Vec::new();
    };
    day_ticks_between(day_of(first.at), day_of(last.at))
}

/// Up to four ticks from `first_day` to `last_day`, inclusive, as day start seconds and text.
fn day_ticks_between(first_day: i64, last_day: i64) -> Vec<(i64, String)> {
    let span = last_day.saturating_sub(first_day);
    let long = span > LONG_DAY_SPAN;
    let offsets: Vec<i64> = if span <= 0 {
        vec![first_day]
    } else {
        let count = i64::min(DAY_TICK_COUNT, span.saturating_add(1));
        let den = count - 1;
        (0..count)
            .map(|index| {
                let numerator = span.saturating_mul(index);
                let quotient = numerator / den;
                let remainder = numerator % den;
                if remainder.saturating_mul(2) >= den {
                    first_day.saturating_add(quotient + 1)
                } else {
                    first_day.saturating_add(quotient)
                }
            })
            .collect()
    };
    offsets
        .into_iter()
        .map(|day| {
            let at = day.saturating_mul(SECONDS_PER_DAY);
            let text = if long {
                month_year_text(day)
            } else {
                short_day(day)
            };
            (at, text)
        })
        .collect()
}

/// A day number as `26 Sep`.
fn short_day(day: i64) -> String {
    let (year, month, date) = civil_from_days(day);
    let name = month_name(month);
    if name.is_empty() {
        format!("{year:04}-{month:02}-{date:02}")
    } else {
        format!("{date} {name}")
    }
}

/// A day number as `Sep 2025`.
fn month_year_text(day: i64) -> String {
    let (year, month, _date) = civil_from_days(day);
    format!("{} {year}", month_name(month))
}

/// The EVE style month name of a calendar month, or an empty string outside one to twelve.
fn month_name(month: i64) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

/// What two points both know under the filters, and the names of what only one of them does.
struct Common {
    parts: BTreeSet<(CharacterKey, Part)>,
    accounts: BTreeSet<i64>,
    left_out: Vec<String>,
}

/// How many of two days know a part of one character.
enum Known {
    Both,
    One,
    /// Neither, which the page already marks as incomplete, or nothing to know.
    Neither,
}

/// Whether both days know `part` of one character.
fn part_known(before: &MemberValue, after: &MemberValue, part: Part) -> Known {
    let held = [before, after].into_iter().any(|member| {
        member
            .parts
            .get(&part)
            .is_some_and(|amount| *amount != Money::ZERO)
    });
    // Only jEve's history holds implants. The app's own days give them as zero, which is no loss
    // where jEve's days end.
    if part == Part::Implants && before.imported != after.imported {
        return if held { Known::One } else { Known::Neither };
    }
    // The app's days from before it read contracts do not know them. That is worth naming only
    // beside a day that had some.
    let contracts = matches!(part, Part::Contracts | Part::ContractCollateral);
    if contracts && before.unknown.contains(&part) != after.unknown.contains(&part) {
        return if held { Known::One } else { Known::Neither };
    }
    match (
        before.unknown.contains(&part),
        after.unknown.contains(&part),
    ) {
        (false, false) => Known::Both,
        (true, true) => Known::Neither,
        _ => Known::One,
    }
}

/// Works out what `first` and `last` can be compared on.
fn common(first: &ValuedPoint, last: &ValuedPoint, input: &Input<'_>) -> Common {
    let mut parts = BTreeSet::new();
    let mut left_out = Vec::new();
    let keys: BTreeSet<&CharacterKey> = first
        .members
        .keys()
        .chain(last.members.keys())
        .filter(|key| input.pick.holds(filter_id(key)))
        .collect();
    for key in keys {
        let (Some(before), Some(after)) = (first.members.get(key), last.members.get(key)) else {
            left_out.push((input.name)(key));
            continue;
        };
        let mut missing = Vec::new();
        for band in Band::ALL {
            let Band::Part(part) = band else {
                continue;
            };
            if !input.shown.contains(&band) {
                continue;
            }
            match part_known(before, after, part) {
                Known::Both => {
                    parts.insert((key.clone(), part));
                }
                Known::Neither => {}
                Known::One => missing.push(band.label()),
            }
        }
        if !missing.is_empty() {
            left_out.push(format!("{}: {}", (input.name)(key), missing.join(", ")));
        }
    }
    left_out.sort();
    let mut accounts = BTreeSet::new();
    if input.shown.contains(&Band::Plex) {
        let before = counted_accounts(first, input);
        let after = counted_accounts(last, input);
        // A count of zero needs no price: its value is known.
        let known = |point: &ValuedPoint, ids: &BTreeSet<i64>| {
            point.plex_price.is_some()
                || ids.iter().all(|id| {
                    point
                        .plex_by_account
                        .get(id)
                        .is_none_or(|&units| units == 0)
                })
        };
        let priced = known(first, &before) && known(last, &after);
        if priced {
            accounts = before.intersection(&after).copied().collect();
        }
        if before != after || !priced {
            left_out.push(Band::Plex.label().to_owned());
        }
    }
    Common {
        parts,
        accounts,
        left_out,
    }
}

/// The accounts with a PLEX count on a point's day, zero included, that the pick counts.
fn counted_accounts(point: &ValuedPoint, input: &Input<'_>) -> BTreeSet<i64> {
    point
        .plex_by_account
        .iter()
        .filter(|&(id, _units)| match input.pick {
            Pick::All => true,
            Pick::Only(_) => input.accounts.iter().any(|account| {
                account.id == *id
                    && account
                        .characters
                        .iter()
                        .any(|held| input.pick.holds(*held))
            }),
        })
        .map(|(id, _units)| *id)
        .collect()
}

/// The sum of what `common` names at one point, its PLEX at `plex_price`.
fn common_total(
    point: &ValuedPoint,
    common: &Common,
    plex_price: Option<Money>,
) -> Result<Money, ModelError> {
    let mut total = Money::ZERO;
    for (key, part) in &common.parts {
        let amount = point
            .members
            .get(key)
            .and_then(|member| member.parts.get(part))
            .copied()
            .unwrap_or(Money::ZERO);
        total = total.checked_add(amount).ok_or(ModelError::Overflow)?;
    }
    if let Some(price) = plex_price {
        for id in &common.accounts {
            let units = point.plex_by_account.get(id).copied().unwrap_or(0);
            let value = price.checked_mul_qty(units).ok_or(ModelError::Overflow)?;
            total = total.checked_add(value).ok_or(ModelError::Overflow)?;
        }
    }
    Ok(total)
}

/// The change from `first` to `last` over what both know, split when `repriced` gives `first` at
/// the prices of `last`.
fn change_between(
    first: &ValuedPoint,
    last: &ValuedPoint,
    repriced: Option<&ValuedPoint>,
    input: &Input<'_>,
) -> Result<ChangeResult, ModelError> {
    let common = common(first, last, input);
    if common.parts.is_empty() && common.accounts.is_empty() {
        let day = short_day(day_of(first.value.at));
        return Ok(ChangeResult::Missing(format!(
            "Nothing to compare with {day}"
        )));
    }
    let totals = [
        (
            first.value.at,
            common_total(first, &common, first.plex_price)?,
        ),
        (last.value.at, common_total(last, &common, last.plex_price)?),
    ];
    let repriced = match repriced {
        // PLEX all used up has no price on the last day: then its own day's price stands, so the
        // loss is not taken for a price move.
        Some(point) => Some(common_total(
            point,
            &common,
            point.plex_price.or(first.plex_price),
        )?),
        None => None,
    };
    let summary = summary::summarise(&totals, repriced)?;
    let since = summary.and_then(|summary| summary.since);
    let Some(over) = summary.and_then(|summary| summary.over_range) else {
        // Two points always have a change over their range.
        return Err(ModelError::Overflow);
    };
    Ok(ChangeResult::Change {
        amount: over.change.amount,
        percent: over.change.percent,
        price_moves: since.map(|since| since.price_moves),
        everything_else: since.map(|since| since.everything_else),
        left_out: common.left_out,
    })
}

/// The change between the last two points, over what both know.
fn since_change(input: &Input<'_>) -> Result<Option<Since2>, ModelError> {
    let ([.., previous, last], Some(repriced)) = (input.points, input.repriced) else {
        return Ok(None);
    };
    Ok(Some(Since2 {
        label: days_between(previous, last),
        change: change_between(previous, last, Some(repriced), input)?,
    }))
}

/// The change from the first to the last point, over what both know. Two points give none, since
/// it would repeat [`since_change`].
fn over_range_change(input: &Input<'_>) -> Result<Option<Over>, ModelError> {
    let [first, _, .., last] = input.points else {
        return Ok(None);
    };
    let close = i128::from(first.value.at) - i128::from(input.from) < i128::from(RANGE_SLACK);
    let label = match (close, input.range_days) {
        (true, None) => "all time".to_owned(),
        (true, Some(365)) => "1 year".to_owned(),
        (true, Some(days)) => days_text(days.max(1)),
        (false, _) => days_between(first, last),
    };
    Ok(Some(Over {
        label,
        change: change_between(first, last, None, input)?,
    }))
}

/// The days between two points, at least one.
fn days_between(first: &ValuedPoint, last: &ValuedPoint) -> String {
    days_text(
        day_of(last.value.at)
            .saturating_sub(day_of(first.value.at))
            .max(1),
    )
}

/// One day or many.
fn days_text(days: i64) -> String {
    if days == 1 {
        "1 day".to_owned()
    } else {
        format!("{days} days")
    }
}

/// The by-character rows of the last day and their totals.
fn character_rows(
    point: &ValuedPoint,
    input: &Input<'_>,
) -> Result<(Vec<CharacterRow>, Totals), ModelError> {
    let mut rows = Vec::new();
    for (key, member) in &point.members {
        if !input.pick.holds(filter_id(key)) {
            continue;
        }
        let row = character_row(key, member, input)?;
        rows.push(row);
    }
    rows.sort_by(|left, right| {
        right
            .total
            .amount
            .cmp(&left.total.amount)
            .then_with(|| left.name.cmp(&right.name))
    });
    if input.shown.contains(&Band::Plex) {
        let plex = plex_band_value(point, input)?;
        if plex.amount > Money::ZERO {
            rows.push(CharacterRow {
                name: "PLEX vault".to_owned(),
                assets: Value::ZERO,
                wallet: Value::ZERO,
                sell_orders: Value::ZERO,
                other: plex,
                total: plex,
                stale: None,
            });
        }
    }
    let totals = totals_of(&rows)?;
    Ok((rows, totals))
}

/// One counted character's row at the last day.
fn character_row(
    key: &CharacterKey,
    member: &MemberValue,
    input: &Input<'_>,
) -> Result<CharacterRow, ModelError> {
    let mut assets = Value::ZERO;
    let mut wallet = Value::ZERO;
    let mut sell_orders = Value::ZERO;
    let mut other = Value::ZERO;
    for band in Band::ALL {
        if !input.shown.contains(&band) {
            continue;
        }
        let Band::Part(part) = band else {
            continue;
        };
        let value = Value {
            amount: member.parts.get(&part).copied().unwrap_or(Money::ZERO),
            incomplete: member.unknown.contains(&part),
        };
        let sum = match part {
            Part::Assets => &mut assets,
            Part::Wallet => &mut wallet,
            Part::SellOrders => &mut sell_orders,
            Part::IndustryJobs
            | Part::BuyEscrow
            | Part::Contracts
            | Part::ContractCollateral
            | Part::Implants => &mut other,
        };
        *sum = sum.plus(value)?;
    }
    let total = assets.plus(wallet)?.plus(sell_orders)?.plus(other)?;
    let stale = input
        .now
        .checked_sub(member.record_at)
        .filter(|age| *age > STALE_AFTER);
    Ok(CharacterRow {
        name: (input.name)(key),
        assets,
        wallet,
        sell_orders,
        other,
        total,
        stale,
    })
}

/// The totals of the character rows.
fn totals_of(rows: &[CharacterRow]) -> Result<Totals, ModelError> {
    let mut totals = Totals {
        assets: Value::ZERO,
        wallet: Value::ZERO,
        sell_orders: Value::ZERO,
        other: Value::ZERO,
        total: Value::ZERO,
    };
    for row in rows {
        totals.assets = totals.assets.plus(row.assets)?;
        totals.wallet = totals.wallet.plus(row.wallet)?;
        totals.sell_orders = totals.sell_orders.plus(row.sell_orders)?;
        totals.other = totals.other.plus(row.other)?;
        totals.total = totals.total.plus(row.total)?;
    }
    Ok(totals)
}

/// The parts table of the last day.
fn part_rows(
    point: &ValuedPoint,
    input: &Input<'_>,
    shown_bands: &[Band],
    total: Money,
) -> Result<Vec<PartRow>, ModelError> {
    let values = shown_values(point, input, shown_bands)?;
    let mut rows = Vec::new();
    for (&band, &value) in shown_bands.iter().zip(&values) {
        if !value.is_active() {
            continue;
        }
        let share = share_tenths(value.amount, total)?;
        let prices = prices_text(band, point, input);
        rows.push(PartRow {
            band,
            value,
            share,
            prices,
        });
    }
    Ok(rows)
}

/// A part's share of `total` in tenths of a percent, rounded half away from zero.
fn share_tenths(amount: Money, total: Money) -> Result<i64, ModelError> {
    let den = i128::from(total.ten_thousandths());
    if den == 0 {
        return Ok(0);
    }
    let num = i128::from(amount.ten_thousandths())
        .checked_mul(1000)
        .ok_or(ModelError::Overflow)?;
    let quotient = num / den;
    let remainder = num % den;
    let rounded = if remainder.unsigned_abs().saturating_mul(2) >= den.unsigned_abs() {
        let direction = if (num < 0) ^ (den < 0) { -1 } else { 1 };
        quotient
            .checked_add(direction)
            .ok_or(ModelError::Overflow)?
    } else {
        quotient
    };
    i64::try_from(rounded).map_err(|_error| ModelError::Overflow)
}

/// The price words of a part row.
fn prices_text(band: Band, point: &ValuedPoint, input: &Input<'_>) -> String {
    let Band::Part(part) = band else {
        return "PLEX market".to_owned();
    };
    if imported_only(point, part, input.pick) {
        return "jEve".to_owned();
    }
    match part {
        Part::Assets | Part::IndustryJobs => input.price.to_owned(),
        Part::Wallet | Part::Contracts | Part::ContractCollateral | Part::Implants => {
            MISSING.to_owned()
        }
        Part::SellOrders => "Own price".to_owned(),
        Part::BuyEscrow => "Escrow".to_owned(),
    }
}

/// Whether every counted character with a nonzero amount of `part` is imported.
fn imported_only(point: &ValuedPoint, part: Part, pick: &Pick) -> bool {
    let mut any = false;
    for (key, member) in &point.members {
        if !pick.holds(filter_id(key)) {
            continue;
        }
        let amount = member.parts.get(&part).copied().unwrap_or(Money::ZERO);
        if amount == Money::ZERO {
            continue;
        }
        any = true;
        if !member.imported {
            return false;
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use mop_core::money::Money;
    use mop_core::net_worth::{CharacterKey, NetWorthError, Part, PointValue};
    use mop_store::net_worth::Account;

    use super::{
        Band, ChangeResult, GAP_SECS, Input, MISSING, Model, ModelError, Value, axis_for, build,
        day_ticks_between, filter_id, hidden_rows, moment_text,
    };
    use crate::kit::character_filter::Pick;
    use crate::net_worth::data::load::HiddenPoint;
    use crate::net_worth::data::pricer::PriceSource;
    use crate::net_worth::data::{MemberValue, ValuedPoint};

    const DAY: i64 = 86_400;
    /// 2001-09-09 01:46:40 UTC, day 11,574.
    const BASE: i64 = 1_000_000_000;
    const PRICE: &str = "Forge sell 5%";
    const KESSA: u64 = 101;
    const TAMO: u64 = 102;
    const ORIN: u64 = 103;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn kessa() -> CharacterKey {
        CharacterKey::Id(KESSA)
    }

    fn tamo() -> CharacterKey {
        CharacterKey::Id(TAMO)
    }

    fn orin() -> CharacterKey {
        CharacterKey::Id(ORIN)
    }

    fn name_of(key: &CharacterKey) -> String {
        match key {
            CharacterKey::Id(KESSA) => "Kessa Dorn".to_owned(),
            CharacterKey::Id(TAMO) => "Tamo Rhul".to_owned(),
            CharacterKey::Id(ORIN) => "Orin Vask".to_owned(),
            CharacterKey::Id(other) => format!("Character {other}"),
            CharacterKey::Name(name) => name.clone(),
        }
    }

    fn all_bands() -> BTreeSet<Band> {
        Band::ALL.into_iter().collect()
    }

    fn accounts() -> Vec<Account> {
        vec![
            Account {
                id: 1,
                name: "Alpha".to_owned(),
                characters: vec![KESSA],
            },
            Account {
                id: 2,
                name: "Beta".to_owned(),
                characters: vec![TAMO, ORIN],
            },
            Account {
                id: 3,
                name: "Empty".to_owned(),
                characters: Vec::new(),
            },
        ]
    }

    fn member_of(
        record_at: i64,
        parts: &[(Part, Money)],
        imported: bool,
        unknown: &[Part],
    ) -> MemberValue {
        let mut map: BTreeMap<Part, Money> = Part::ALL
            .into_iter()
            .map(|part| (part, Money::ZERO))
            .collect();
        for &(part, amount) in parts {
            map.insert(part, amount);
        }
        MemberValue {
            parts: map,
            record_at,
            imported,
            unknown: unknown.iter().copied().collect(),
            unpriced: BTreeMap::new(),
        }
    }

    fn member(
        record_at: i64,
        parts: &[(Part, &str)],
        imported: bool,
        unknown: &[Part],
    ) -> MemberValue {
        let amounts: Vec<(Part, Money)> = parts
            .iter()
            .map(|&(part, text)| (part, isk(text)))
            .collect();
        member_of(record_at, &amounts, imported, unknown)
    }

    fn with_unpriced(
        mut member: MemberValue,
        part: Part,
        type_id: mop_core::industry::TypeId,
        units: u64,
    ) -> MemberValue {
        member
            .unpriced
            .entry(part)
            .or_default()
            .insert(type_id, units);
        member
    }

    fn copy_source() -> PriceSource {
        PriceSource::Copy {
            published_at: Some(BASE),
        }
    }

    fn point(
        at: i64,
        members: Vec<(CharacterKey, MemberValue)>,
        plex: &[(i64, u64)],
        plex_price: Option<&str>,
        source: PriceSource,
    ) -> ValuedPoint {
        let plex_by_account: BTreeMap<i64, u64> = plex.iter().copied().collect();
        let plex_units = plex_by_account
            .values()
            .try_fold(0_u64, |sum, &units| sum.checked_add(units))
            .expect("PLEX units");
        let plex_price = plex_price.map(isk);
        let plex_value = plex_price
            .and_then(|price| price.checked_mul_qty(plex_units))
            .unwrap_or(Money::ZERO);
        let value = PointValue {
            at,
            by_part: BTreeMap::new(),
            by_character: BTreeMap::new(),
            total: Money::ZERO,
            unknown: BTreeMap::new(),
            unpriced: BTreeMap::new(),
            stale: Vec::new(),
        };
        ValuedPoint {
            value,
            plex_units,
            plex_by_account,
            plex_price,
            plex_value,
            total: Money::ZERO,
            unpriced: BTreeMap::new(),
            source,
            members: members.into_iter().collect(),
        }
    }

    fn with_stale(mut point: ValuedPoint, stale: Vec<(CharacterKey, i64)>) -> ValuedPoint {
        point.value.stale = stale;
        point
    }

    fn build_default(
        points: &[ValuedPoint],
        repriced: Option<&ValuedPoint>,
        pick: &Pick,
        shown: &BTreeSet<Band>,
        from: i64,
        range_days: Option<i64>,
    ) -> Result<Option<Model>, ModelError> {
        let accounts = accounts();
        let now = points.last().map_or(BASE, |point| point.value.at);
        let input = Input {
            points,
            repriced,
            accounts: &accounts,
            pick,
            shown,
            from,
            range_days,
            now,
            price: PRICE,
            name: &name_of,
        };
        build(&input)
    }

    fn one_member_point(at: i64, wallet: &str, source: PriceSource) -> ValuedPoint {
        point(
            at,
            vec![(kessa(), member(at, &[(Part::Wallet, wallet)], false, &[]))],
            &[],
            None,
            source,
        )
    }

    fn three_characters(at: i64) -> Vec<(CharacterKey, MemberValue)> {
        vec![
            (
                kessa(),
                member(
                    at,
                    &[
                        (Part::Assets, "5,000,000,000.00"),
                        (Part::Wallet, "1,200,000,000.00"),
                        (Part::SellOrders, "900,000,000.00"),
                        (Part::IndustryJobs, "50,000,000.00"),
                        (Part::BuyEscrow, "10,000,000.00"),
                    ],
                    false,
                    &[],
                ),
            ),
            (
                tamo(),
                member(
                    at,
                    &[
                        (Part::Assets, "300,000,000.00"),
                        (Part::Wallet, "500,117,776.01"),
                        (Part::SellOrders, "70,000,000.00"),
                        (Part::IndustryJobs, "11,284,000.00"),
                        (Part::BuyEscrow, "5,000,000.00"),
                    ],
                    false,
                    &[],
                ),
            ),
            (
                orin(),
                member(
                    at,
                    &[
                        (Part::Assets, "78,757,540.00"),
                        (Part::Wallet, "205,000,000.00"),
                        (Part::SellOrders, "8,608,300.00"),
                        (Part::BuyEscrow, "1,553,998.18"),
                    ],
                    false,
                    &[],
                ),
            ),
        ]
    }

    fn three_character_points() -> Vec<ValuedPoint> {
        (0..4)
            .map(|index| {
                let at = BASE + index * DAY;
                point(
                    at,
                    three_characters(at),
                    &[(1, 70), (2, 30), (3, 10)],
                    Some("5,412,000.00"),
                    copy_source(),
                )
            })
            .collect()
    }

    #[test]
    fn bands_list_labels_and_order() {
        let labels = [
            "Assets",
            "Wallet",
            "Sell orders",
            "PLEX vault",
            "Jobs",
            "Buy escrow",
            "Contracts",
            "Collateral",
            "Implants",
        ];
        assert_eq!(Band::ALL.len(), labels.len());
        for (band, label) in Band::ALL.into_iter().zip(labels) {
            assert_eq!(band.label(), label);
        }
    }

    #[test]
    fn filter_id_keeps_ids_and_hashes_names_with_the_top_bit() {
        assert_eq!(filter_id(&CharacterKey::Id(KESSA)), KESSA);
        assert_eq!(
            filter_id(&CharacterKey::Name("bar".to_owned())),
            0x8039_3419_1339_461a
        );
        assert_eq!(
            filter_id(&CharacterKey::Name("Jita Alt".to_owned())),
            0x9802_fc5d_e4b3_8bb0
        );
        for name in ["", "a", "bar", "Jita Alt"] {
            let id = filter_id(&CharacterKey::Name(name.to_owned()));
            assert_ne!(id & (1_u64 << 63), 0);
        }
    }

    #[test]
    fn three_characters_over_four_days_give_exact_totals_shares_and_rows() {
        let points = three_character_points();
        let model = build_default(&points, None, &Pick::All, &all_bands(), BASE, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.days.len(), 4);
        assert_eq!(model.total, isk("8,935,641,614.19"));
        assert_eq!(
            model.bands,
            vec![
                Band::Part(Part::Assets),
                Band::Part(Part::Wallet),
                Band::Part(Part::SellOrders),
                Band::Plex,
                Band::Part(Part::IndustryJobs),
                Band::Part(Part::BuyEscrow),
            ]
        );
        let last = model.days.last().expect("last day");
        assert_eq!(last.total, model.total);
        assert_eq!(last.total, isk("8,935,641,614.19"));
        // The prices of the made-up history were published on its first day.
        assert_eq!(last.source, "Forge sell 5% of 9 Sep, recorded 01:46");
        let shares: Vec<(Band, Money, i64, &str)> = model
            .parts
            .iter()
            .map(|row| (row.band, row.value.amount, row.share, row.prices.as_str()))
            .collect();
        assert_eq!(
            shares,
            vec![
                (
                    Band::Part(Part::Assets),
                    isk("5,378,757,540.00"),
                    602,
                    PRICE
                ),
                (
                    Band::Part(Part::Wallet),
                    isk("1,905,117,776.01"),
                    213,
                    MISSING
                ),
                (
                    Band::Part(Part::SellOrders),
                    isk("978,608,300.00"),
                    110,
                    "Own price"
                ),
                (Band::Plex, isk("595,320,000.00"), 67, "PLEX market"),
                (
                    Band::Part(Part::IndustryJobs),
                    isk("61,284,000.00"),
                    7,
                    PRICE
                ),
                (
                    Band::Part(Part::BuyEscrow),
                    isk("16,553,998.18"),
                    2,
                    "Escrow"
                ),
            ]
        );
        assert!(model.parts.iter().all(|row| !row.value.incomplete));
        assert_eq!(model.incomplete, Vec::<String>::new());
        assert!(model.unpriced.is_empty());
        assert_eq!(model.segments, vec![0..4]);
    }

    #[test]
    fn three_characters_rows_add_up_to_the_total() {
        let points = three_character_points();
        let model = build_default(&points, None, &Pick::All, &all_bands(), BASE, Some(90))
            .expect("model")
            .expect("points");
        let names: Vec<&str> = model
            .characters
            .iter()
            .map(|row| row.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["Kessa Dorn", "Tamo Rhul", "Orin Vask", "PLEX vault"]
        );
        let kessa = &model.characters[0];
        assert_eq!(kessa.assets.amount, isk("5,000,000,000.00"));
        assert_eq!(kessa.wallet.amount, isk("1,200,000,000.00"));
        assert_eq!(kessa.sell_orders.amount, isk("900,000,000.00"));
        assert_eq!(kessa.other.amount, isk("60,000,000.00"));
        assert_eq!(kessa.total.amount, isk("7,160,000,000.00"));
        assert!(!kessa.total.incomplete);
        assert_eq!(kessa.stale, None);
        assert_eq!(model.characters[1].total.amount, isk("886,401,776.01"));
        assert_eq!(model.characters[2].total.amount, isk("293,919,838.18"));
        let plex = &model.characters[3];
        assert_eq!(plex.assets.amount, Money::ZERO);
        assert_eq!(plex.wallet.amount, Money::ZERO);
        assert_eq!(plex.sell_orders.amount, Money::ZERO);
        assert_eq!(plex.other.amount, isk("595,320,000.00"));
        assert_eq!(plex.total.amount, isk("595,320,000.00"));
        let totals = model.character_totals;
        assert_eq!(totals.assets.amount, isk("5,378,757,540.00"));
        assert_eq!(totals.wallet.amount, isk("1,905,117,776.01"));
        assert_eq!(totals.sell_orders.amount, isk("978,608,300.00"));
        assert_eq!(totals.other.amount, isk("673,157,998.18"));
        assert_eq!(totals.total.amount, model.total);
    }

    #[test]
    fn each_pick_rule_counts_its_characters_and_plex_accounts() {
        let points = three_character_points();
        let cases: [(&[u64], &str, &str, &str); 4] = [
            (
                &[KESSA],
                "7,538,840,000.00",
                "7,160,000,000.00",
                "378,840,000.00",
            ),
            (
                &[TAMO],
                "1,048,761,776.01",
                "886,401,776.01",
                "162,360,000.00",
            ),
            (
                &[ORIN],
                "456,279,838.18",
                "293,919,838.18",
                "162,360,000.00",
            ),
            (&[999], "0.00", "0.00", "0.00"),
        ];
        for (ids, total, character_total, plex_total) in cases {
            let pick = Pick::Only(ids.iter().copied().collect());
            let model = build_default(&points, None, &pick, &all_bands(), BASE, Some(90))
                .expect("model")
                .expect("points");
            assert_eq!(model.total, isk(total), "ids {ids:?}");
            if ids == [999] {
                assert!(model.characters.is_empty());
                assert!(model.bands.is_empty());
                assert_eq!(model.character_totals.total.amount, Money::ZERO);
            } else {
                assert_eq!(model.characters[0].total.amount, isk(character_total));
                let plex = model
                    .characters
                    .iter()
                    .find(|row| row.name == "PLEX vault")
                    .expect("PLEX row");
                assert_eq!(plex.total.amount, isk(plex_total));
                assert_eq!(model.character_totals.total.amount, model.total);
            }
        }
    }

    #[test]
    fn plex_counts_every_account_for_all_and_only_accounts_with_a_ticked_character() {
        let at = BASE;
        let members = vec![(kessa(), member(at, &[(Part::Wallet, "1.00")], false, &[]))];
        let point = point(
            at,
            members,
            &[(1, 70), (3, 10), (99, 5)],
            Some("5,412,000.00"),
            copy_source(),
        );
        let points = vec![point];
        let all = build_default(&points, None, &Pick::All, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(
            all.total,
            isk("1.00")
                .checked_add(isk("460,020,000.00"))
                .expect("total")
        );
        let only_kessa = Pick::Only(BTreeSet::from([KESSA]));
        let kessa_model = build_default(&points, None, &only_kessa, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(
            kessa_model.total,
            isk("1.00")
                .checked_add(isk("378,840,000.00"))
                .expect("total")
        );
        let empty_pick = Pick::Only(BTreeSet::new());
        let none = build_default(&points, None, &empty_pick, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(none.total, Money::ZERO);
    }

    #[test]
    fn hidden_parts_and_hidden_plex_leave_the_totals() {
        let points = three_character_points();
        let mut shown = all_bands();
        shown.remove(&Band::Part(Part::Wallet));
        let model = build_default(&points, None, &Pick::All, &shown, BASE, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.total, isk("7,030,523,838.18"));
        assert!(!model.bands.contains(&Band::Part(Part::Wallet)));
        assert!(
            model
                .parts
                .iter()
                .all(|row| row.band != Band::Part(Part::Wallet))
        );
        assert!(
            model
                .characters
                .iter()
                .all(|row| row.wallet.amount == Money::ZERO)
        );
        assert_eq!(model.character_totals.total.amount, model.total);

        let mut no_plex = all_bands();
        no_plex.remove(&Band::Plex);
        let model = build_default(&points, None, &Pick::All, &no_plex, BASE, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.total, isk("8,340,321,614.19"));
        assert_eq!(model.characters.len(), 3);
        assert!(!model.bands.contains(&Band::Plex));
        assert!(model.parts.iter().all(|row| row.band != Band::Plex));
    }

    #[test]
    fn an_unknown_asset_is_never_zero_and_marks_the_sum_incomplete() {
        let at = BASE;
        let members = vec![(
            kessa(),
            member(at, &[(Part::Wallet, "100.00")], false, &[Part::Assets]),
        )];
        let points = vec![point(at, members, &[], None, copy_source())];
        let model = build_default(&points, None, &Pick::All, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(model.total, isk("100.00"));
        assert_eq!(
            model.bands,
            vec![Band::Part(Part::Assets), Band::Part(Part::Wallet)]
        );
        let assets = model.days[0].values[0];
        assert_eq!(assets.amount, Money::ZERO);
        assert!(assets.incomplete);
        let row = model
            .parts
            .iter()
            .find(|row| row.band == Band::Part(Part::Assets))
            .expect("assets row");
        assert_eq!(row.value.amount, Money::ZERO);
        assert!(row.value.incomplete);
        assert_eq!(row.share, 0);
        assert_eq!(row.prices, PRICE);
        assert_eq!(model.incomplete, vec!["Kessa Dorn: Assets".to_owned()]);
        assert!(model.characters[0].total.incomplete);
        assert_eq!(model.character_totals.total.amount, model.total);
    }

    #[test]
    fn a_part_fetched_for_the_first_time_is_no_gain() {
        let points = vec![
            point(
                BASE,
                vec![(
                    kessa(),
                    member(BASE, &[(Part::Wallet, "100.00")], false, &[Part::Assets]),
                )],
                &[],
                None,
                copy_source(),
            ),
            point(
                BASE + DAY,
                vec![(
                    kessa(),
                    member(
                        BASE + DAY,
                        &[(Part::Wallet, "100.00")],
                        false,
                        &[Part::Assets],
                    ),
                )],
                &[],
                None,
                copy_source(),
            ),
            point(
                BASE + 2 * DAY,
                vec![(
                    kessa(),
                    member(
                        BASE + 2 * DAY,
                        &[(Part::Wallet, "100.00"), (Part::Assets, "50.00")],
                        false,
                        &[],
                    ),
                )],
                &[],
                None,
                copy_source(),
            ),
        ];
        let repriced = point(
            BASE + DAY,
            vec![(
                kessa(),
                member(
                    BASE + DAY,
                    &[(Part::Wallet, "100.00")],
                    false,
                    &[Part::Assets],
                ),
            )],
            &[],
            None,
            copy_source(),
        );
        let model = build_default(
            &points,
            Some(&repriced),
            &Pick::All,
            &all_bands(),
            BASE,
            Some(90),
        )
        .expect("model")
        .expect("points");
        let since = model.since.expect("since");
        assert_eq!(since.label, "1 day");
        assert_eq!(
            since.change,
            ChangeResult::Change {
                amount: Money::ZERO,
                percent: Some(0),
                price_moves: Some(Money::ZERO),
                everything_else: Some(Money::ZERO),
                left_out: vec!["Kessa Dorn: Assets".to_owned()],
            },
            "the 50.00 of assets fetched for the first time are no gain"
        );
        let over = model.over_range.expect("over range");
        assert_eq!(over.label, "90 days");
        assert_eq!(
            over.change,
            ChangeResult::Change {
                amount: Money::ZERO,
                percent: Some(0),
                price_moves: None,
                everything_else: None,
                left_out: vec!["Kessa Dorn: Assets".to_owned()],
            }
        );
    }

    #[test]
    fn matching_unknown_sets_let_both_comparisons_through() {
        let make = |at: i64, wallet: &str| {
            point(
                at,
                vec![(
                    kessa(),
                    member(at, &[(Part::Wallet, wallet)], false, &[Part::Assets]),
                )],
                &[],
                None,
                copy_source(),
            )
        };
        let points = vec![
            make(BASE, "100.00"),
            make(BASE + DAY, "110.00"),
            make(BASE + 2 * DAY, "120.00"),
        ];
        let repriced = make(BASE + DAY, "110.00");
        let model = build_default(
            &points,
            Some(&repriced),
            &Pick::All,
            &all_bands(),
            BASE,
            Some(90),
        )
        .expect("model")
        .expect("points");
        assert_eq!(
            model.since.expect("since").change,
            ChangeResult::Change {
                amount: isk("10.00"),
                percent: Some(909),
                price_moves: Some(Money::ZERO),
                everything_else: Some(isk("10.00")),
                left_out: Vec::new(),
            }
        );
        assert_eq!(
            model.over_range.expect("over range").change,
            ChangeResult::Change {
                amount: isk("20.00"),
                percent: Some(2_000),
                price_moves: None,
                everything_else: None,
                left_out: Vec::new(),
            }
        );
    }

    #[test]
    fn imported_contracts_collateral_and_implants_get_their_own_bands_and_rows() {
        let at = BASE;
        let name_key = CharacterKey::Name("bar".to_owned());
        let imported = member(
            at,
            &[
                (Part::Contracts, "10.00"),
                (Part::ContractCollateral, "20.00"),
                (Part::Implants, "30.00"),
            ],
            true,
            &[],
        );
        let points = vec![point(
            at,
            vec![
                (name_key.clone(), imported),
                (kessa(), member(at, &[(Part::Wallet, "999.00")], false, &[])),
            ],
            &[],
            None,
            copy_source(),
        )];
        let pick = Pick::Only(BTreeSet::from([filter_id(&name_key)]));
        let model = build_default(&points, None, &pick, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(
            model.bands,
            vec![
                Band::Part(Part::Contracts),
                Band::Part(Part::ContractCollateral),
                Band::Part(Part::Implants),
            ]
        );
        assert_eq!(model.total, isk("60.00"));
        let labels: Vec<&str> = model.parts.iter().map(|row| row.band.label()).collect();
        assert_eq!(labels, vec!["Contracts", "Collateral", "Implants"]);
        assert!(model.parts.iter().all(|row| row.prices == "jEve"));
        let shares: Vec<i64> = model.parts.iter().map(|row| row.share).collect();
        assert_eq!(shares, vec![167, 333, 500]);
        assert_eq!(model.days[0].source, "jEve, recorded 01:46");
        assert_eq!(model.characters.len(), 1);
        assert_eq!(model.characters[0].name, "bar");
        assert_eq!(model.characters[0].other.amount, isk("60.00"));
        assert_eq!(model.characters[0].total.amount, isk("60.00"));
        assert_eq!(model.character_totals.other.amount, isk("60.00"));
        assert_eq!(model.character_totals.total.amount, model.total);
    }

    #[test]
    fn an_imported_only_amount_says_jeve_for_any_part() {
        let at = BASE;
        let imported = member(at, &[(Part::Assets, "50.00")], true, &[]);
        let seen = member(at, &[(Part::Assets, "100.00")], false, &[]);
        let points = vec![point(
            at,
            vec![(kessa(), imported), (tamo(), seen)],
            &[],
            None,
            copy_source(),
        )];
        let pick = Pick::Only(BTreeSet::from([KESSA]));
        let model = build_default(&points, None, &pick, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(model.parts[0].prices, "jEve");
        assert_eq!(model.parts[0].value.amount, isk("50.00"));
        assert_eq!(model.days[0].source, "jEve, recorded 01:46");

        let all = build_default(&points, None, &Pick::All, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(all.parts[0].prices, PRICE);
        assert_eq!(all.parts[0].value.amount, isk("150.00"));
        assert_eq!(all.days[0].source, "Forge sell 5%, recorded 01:46");
    }

    #[test]
    fn source_names_a_history_day_other_than_the_points_own_day() {
        let at = BASE + 5 * DAY;
        let own_day = BASE.div_euclid(DAY) + 5;
        let same = point(
            at,
            vec![(kessa(), member(at, &[(Part::Wallet, "1.00")], false, &[]))],
            &[],
            None,
            PriceSource::History {
                newest_day: Some(own_day),
            },
        );
        let model = build_default(&[same], None, &Pick::All, &all_bands(), BASE, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.days[0].source, "Forge sell 5%, recorded 01:46");

        let other = point(
            at,
            vec![(kessa(), member(at, &[(Part::Wallet, "1.00")], false, &[]))],
            &[],
            None,
            PriceSource::History {
                newest_day: Some(own_day - 7),
            },
        );
        let model = build_default(&[other], None, &Pick::All, &all_bands(), BASE, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(
            model.days[0].source,
            "Forge sell 5% of 7 Sep, recorded 01:46"
        );
    }

    #[test]
    fn since_splits_the_change_over_one_and_three_days() {
        for (days, label) in [(1_i64, "1 day"), (3, "3 days")] {
            let points = vec![
                one_member_point(BASE, "1,000.00", copy_source()),
                one_member_point(BASE + days * DAY, "1,100.00", copy_source()),
            ];
            let repriced = one_member_point(BASE, "1,050.00", copy_source());
            let model = build_default(
                &points,
                Some(&repriced),
                &Pick::All,
                &all_bands(),
                BASE - 30 * DAY,
                Some(90),
            )
            .expect("model")
            .expect("points");
            assert!(model.over_range.is_none());
            let since = model.since.expect("since");
            assert_eq!(since.label, label);
            assert_eq!(
                since.change,
                ChangeResult::Change {
                    amount: isk("100.00"),
                    percent: Some(1_000),
                    price_moves: Some(isk("50.00")),
                    everything_else: Some(isk("50.00")),
                    left_out: Vec::new(),
                }
            );
        }
    }

    #[test]
    fn two_points_have_no_range_change() {
        let points = vec![
            one_member_point(BASE, "1,000.00", copy_source()),
            one_member_point(BASE + DAY, "1,100.00", copy_source()),
        ];
        let model = build_default(
            &points,
            None,
            &Pick::All,
            &all_bands(),
            BASE - 30 * DAY,
            Some(90),
        )
        .expect("model")
        .expect("points");
        assert!(model.over_range.is_none());
        assert!(model.since.is_none());
    }

    #[test]
    fn range_label_uses_the_ranges_words_only_when_the_first_point_is_near_from() {
        let points = vec![
            one_member_point(BASE, "100.00", copy_source()),
            one_member_point(BASE + 6 * DAY, "110.00", copy_source()),
            one_member_point(BASE + 12 * DAY, "120.00", copy_source()),
        ];
        let close = build_default(
            &points,
            None,
            &Pick::All,
            &all_bands(),
            BASE - DAY,
            Some(90),
        )
        .expect("model")
        .expect("points");
        let over = close.over_range.expect("over range");
        assert_eq!(over.label, "90 days");
        assert_eq!(
            over.change,
            ChangeResult::Change {
                amount: isk("20.00"),
                percent: Some(2_000),
                price_moves: None,
                everything_else: None,
                left_out: Vec::new(),
            }
        );

        let far = build_default(
            &points,
            None,
            &Pick::All,
            &all_bands(),
            BASE - 30 * DAY,
            Some(90),
        )
        .expect("model")
        .expect("points");
        assert_eq!(far.over_range.expect("over range").label, "12 days");

        let edge = build_default(
            &points,
            None,
            &Pick::All,
            &all_bands(),
            BASE - 2 * DAY,
            Some(90),
        )
        .expect("model")
        .expect("points");
        assert_eq!(edge.over_range.expect("over range").label, "12 days");
    }

    #[test]
    fn a_part_below_zero_leaves_the_stack_top_and_total_exact() {
        let at = BASE;
        let points = vec![point(
            at,
            vec![(
                kessa(),
                member(
                    at,
                    &[
                        (Part::Assets, "4,450,000,000.00"),
                        (Part::Wallet, "1,200,000,000.00"),
                        (Part::Contracts, "-150,000,000.00"),
                    ],
                    false,
                    &[],
                ),
            )],
            &[],
            None,
            copy_source(),
        )];
        let model = build_default(&points, None, &Pick::All, &all_bands(), BASE, None)
            .expect("model")
            .expect("points");
        let day = model.days.first().expect("a day");
        assert_eq!(day.total, isk("5,500,000,000.00"));
        let stack_top = isk("4,450,000,000.00")
            .checked_add(isk("1,200,000,000.00"))
            .expect("a test sum");
        assert_eq!(stack_top, isk("5,650,000,000.00"));
        assert_eq!(model.axis, axis_for(stack_top));
        let top = model.axis.last().copied().expect("an axis tick");
        assert!(
            top >= stack_top,
            "the axis top {top:?} covers {stack_top:?}"
        );
    }

    #[test]
    fn axis_ticks_step_by_one_two_or_five_times_a_power_of_ten() {
        assert_eq!(axis_for(Money::ZERO), vec![Money::ZERO]);
        assert_eq!(
            axis_for(isk("0.4")),
            vec![Money::ZERO, isk("0.1"), isk("0.2"), isk("0.3"), isk("0.4")]
        );
        assert_eq!(
            axis_for(isk("9,100,000,000.00")),
            vec![
                Money::ZERO,
                isk("2,000,000,000.00"),
                isk("4,000,000,000.00"),
                isk("6,000,000,000.00"),
                isk("8,000,000,000.00"),
                isk("10,000,000,000.00"),
            ]
        );
        assert_eq!(
            axis_for(isk("18,308,667.89")),
            vec![
                Money::ZERO,
                isk("5,000,000.00"),
                isk("10,000,000.00"),
                isk("15,000,000.00"),
                isk("20,000,000.00"),
            ]
        );
        let max = Money::from_ten_thousandths(i64::MAX);
        let ticks = axis_for(max);
        assert_eq!(
            ticks,
            vec![
                Money::ZERO,
                isk("200,000,000,000,000.00"),
                isk("400,000,000,000,000.00"),
                isk("600,000,000,000,000.00"),
                isk("800,000,000,000,000.00"),
                max,
            ]
        );
    }

    #[test]
    fn day_ticks_spread_up_to_four_whole_days() {
        assert_eq!(day_ticks_between(0, 0), vec![(0, "1 Jan".to_owned())]);
        assert_eq!(
            day_ticks_between(0, 1),
            vec![(0, "1 Jan".to_owned()), (DAY, "2 Jan".to_owned())]
        );
        assert_eq!(
            day_ticks_between(0, 6),
            vec![
                (0, "1 Jan".to_owned()),
                (2 * DAY, "3 Jan".to_owned()),
                (4 * DAY, "5 Jan".to_owned()),
                (6 * DAY, "7 Jan".to_owned()),
            ]
        );
        assert_eq!(
            day_ticks_between(0, 90),
            vec![
                (0, "1 Jan".to_owned()),
                (30 * DAY, "31 Jan".to_owned()),
                (60 * DAY, "2 Mar".to_owned()),
                (90 * DAY, "1 Apr".to_owned()),
            ]
        );
        assert_eq!(
            day_ticks_between(0, 700),
            vec![
                (0, "Jan 1970".to_owned()),
                (233 * DAY, "Aug 1970".to_owned()),
                (467 * DAY, "Apr 1971".to_owned()),
                (700 * DAY, "Dec 1971".to_owned()),
            ]
        );
    }

    #[test]
    fn sums_that_overflow_are_an_error() {
        let max = Money::from_ten_thousandths(i64::MAX);
        let points = vec![point(
            BASE,
            vec![
                (kessa(), member_of(BASE, &[(Part::Wallet, max)], false, &[])),
                (tamo(), member_of(BASE, &[(Part::Wallet, max)], false, &[])),
            ],
            &[],
            None,
            copy_source(),
        )];
        assert_eq!(
            build_default(&points, None, &Pick::All, &all_bands(), BASE, None,),
            Err(ModelError::Overflow)
        );

        let plex_points = vec![point(
            BASE,
            vec![(kessa(), member(BASE, &[(Part::Wallet, "1.00")], false, &[]))],
            &[(1, 2)],
            Some("922,337,203,685,477.5807"),
            copy_source(),
        )];
        assert_eq!(
            build_default(&plex_points, None, &Pick::All, &all_bands(), BASE, None,),
            Err(ModelError::Overflow)
        );
    }

    #[test]
    fn an_unpriced_vault_is_unpriced_and_incomplete_without_a_character_row() {
        let at = BASE;
        let points = vec![point(
            at,
            vec![(kessa(), member(at, &[(Part::Wallet, "100.00")], false, &[]))],
            &[(1, 10)],
            None,
            copy_source(),
        )];
        let model = build_default(&points, None, &Pick::All, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(model.total, isk("100.00"));
        assert_eq!(model.bands, vec![Band::Part(Part::Wallet), Band::Plex]);
        let plex_value = model.days[0].values[1];
        assert_eq!(
            plex_value,
            Value {
                amount: Money::ZERO,
                incomplete: true
            }
        );
        let row = model
            .parts
            .iter()
            .find(|row| row.band == Band::Plex)
            .expect("PLEX row");
        assert_eq!(row.value.amount, Money::ZERO);
        assert!(row.value.incomplete);
        assert_eq!(row.share, 0);
        assert_eq!(row.prices, "PLEX market");
        assert_eq!(model.unpriced, BTreeMap::from([(44_992, 10)]));
        assert!(model.incomplete.is_empty());
        assert_eq!(model.characters.len(), 1);
        assert_eq!(model.characters[0].name, "Kessa Dorn");
        assert_eq!(model.character_totals.total.amount, model.total);
    }

    #[test]
    fn unpriced_units_respect_pick_and_shown_parts() {
        let at = BASE;
        let kessa_member = with_unpriced(
            member(at, &[(Part::Assets, "0.00")], false, &[]),
            Part::Assets,
            34,
            500,
        );
        let tamo_member = with_unpriced(
            member(at, &[(Part::Assets, "0.00")], false, &[]),
            Part::Assets,
            34,
            200,
        );
        let points = vec![point(
            at,
            vec![(kessa(), kessa_member), (tamo(), tamo_member)],
            &[],
            None,
            copy_source(),
        )];
        let pick = Pick::Only(BTreeSet::from([KESSA]));
        let model = build_default(&points, None, &pick, &all_bands(), at, None)
            .expect("model")
            .expect("points");
        assert_eq!(model.unpriced, BTreeMap::from([(34, 500)]));

        let mut hidden = all_bands();
        hidden.remove(&Band::Part(Part::Assets));
        let model = build_default(&points, None, &pick, &hidden, at, None)
            .expect("model")
            .expect("points");
        assert!(model.unpriced.is_empty());
    }

    #[test]
    fn stale_characters_are_listed_by_name_and_character_rows_carry_their_age() {
        let last_at = BASE + 3 * DAY;
        let stale = vec![
            (tamo(), 90_000),
            (kessa(), 90_000),
            (CharacterKey::Id(999), 90_000),
        ];
        let points = vec![with_stale(
            point(last_at, three_characters(last_at), &[], None, copy_source()),
            stale,
        )];
        let pick = Pick::Only(BTreeSet::from([KESSA, TAMO]));
        let now = last_at + 100_000;
        let accounts = accounts();
        let shown = all_bands();
        let input = Input {
            points: &points,
            repriced: None,
            accounts: &accounts,
            pick: &pick,
            shown: &shown,
            from: BASE,
            range_days: Some(90),
            now,
            price: PRICE,
            name: &name_of,
        };
        let model = build(&input).expect("model").expect("points");
        assert_eq!(
            model.days[0].older,
            vec!["Kessa Dorn".to_owned(), "Tamo Rhul".to_owned()]
        );
        assert_eq!(model.characters[0].stale, Some(100_000));
        assert_eq!(model.characters[1].stale, Some(100_000));
    }

    #[test]
    fn a_gap_over_the_chart_limit_splits_and_a_gap_at_it_joins() {
        let joined = vec![
            one_member_point(0, "1.00", copy_source()),
            one_member_point(GAP_SECS, "2.00", copy_source()),
            one_member_point(2 * GAP_SECS, "3.00", copy_source()),
        ];
        let model = build_default(&joined, None, &Pick::All, &all_bands(), -DAY, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.segments, vec![0..3]);

        let split = vec![
            one_member_point(0, "1.00", copy_source()),
            one_member_point(GAP_SECS, "2.00", copy_source()),
            one_member_point(2 * GAP_SECS + 1, "3.00", copy_source()),
        ];
        let model = build_default(&split, None, &Pick::All, &all_bands(), -DAY, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.segments, vec![0..2, 2..3]);
    }

    #[test]
    fn a_gap_starts_only_beyond_the_limit() {
        let at_limit = vec![
            one_member_point(0, "1.00", copy_source()),
            one_member_point(GAP_SECS, "2.00", copy_source()),
        ];
        let model = build_default(&at_limit, None, &Pick::All, &all_bands(), -DAY, Some(90))
            .expect("model")
            .expect("points");
        assert!(model.gaps().is_empty());

        let over = vec![
            one_member_point(0, "1.00", copy_source()),
            one_member_point(GAP_SECS + 1, "2.00", copy_source()),
        ];
        let model = build_default(&over, None, &Pick::All, &all_bands(), -DAY, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.gaps(), vec![0..2]);
    }

    #[test]
    fn every_pair_of_segments_is_a_gap_of_the_two_records_either_side() {
        let points = vec![
            one_member_point(0, "1.00", copy_source()),
            one_member_point(2 * GAP_SECS, "2.00", copy_source()),
            one_member_point(4 * GAP_SECS, "3.00", copy_source()),
        ];
        let model = build_default(&points, None, &Pick::All, &all_bands(), -DAY, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.segments, vec![0..1, 1..2, 2..3]);
        assert_eq!(model.gaps(), vec![0..2, 1..3]);
    }

    #[test]
    fn one_record_has_no_gaps() {
        let points = vec![one_member_point(0, "1.00", copy_source())];
        let model = build_default(&points, None, &Pick::All, &all_bands(), -DAY, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.segments, vec![0..1]);
        assert!(model.gaps().is_empty());
    }

    #[test]
    fn no_points_give_no_model() {
        assert_eq!(
            build_default(&[], None, &Pick::All, &all_bands(), 0, None,),
            Ok(None)
        );
    }

    #[test]
    fn day_ticks_of_the_model_follow_its_first_and_last_days() {
        let points = three_character_points();
        let model = build_default(&points, None, &Pick::All, &all_bands(), BASE, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(model.day_ticks.len(), 4);
        let first_day = BASE.div_euclid(DAY);
        assert_eq!(model.day_ticks[0].0, first_day * DAY);
        assert_eq!(model.day_ticks[0].1, "9 Sep");
        let last_day = (BASE + 3 * DAY).div_euclid(DAY);
        assert_eq!(model.day_ticks[3].0, last_day * DAY);
        assert_eq!(model.day_ticks[3].1, "12 Sep");
    }

    #[test]
    fn a_known_zero_and_a_never_fetched_amount_differ_in_every_cell() {
        let points = [point(
            BASE,
            vec![
                (
                    kessa(),
                    member(BASE, &[(Part::Wallet, "10.00")], false, &[]),
                ),
                (
                    tamo(),
                    member(
                        BASE,
                        &[(Part::Wallet, "4.00"), (Part::BuyEscrow, "1.00")],
                        false,
                        &[Part::Assets, Part::IndustryJobs],
                    ),
                ),
            ],
            &[],
            None,
            copy_source(),
        )];
        let model = build_default(&points, None, &Pick::All, &all_bands(), BASE, Some(90))
            .expect("model")
            .expect("points");
        let value = |text: &str, incomplete: bool| Value {
            amount: isk(text),
            incomplete,
        };
        let known = &model.characters[0];
        assert_eq!(known.assets, value("0.00", false));
        assert_eq!(known.other, value("0.00", false));
        assert_eq!(known.total, value("10.00", false));
        let partly = &model.characters[1];
        assert_eq!(partly.assets, value("0.00", true));
        assert_eq!(partly.wallet, value("4.00", false));
        assert_eq!(partly.other, value("1.00", true));
        assert_eq!(partly.total, value("5.00", true));
        assert_eq!(model.character_totals.assets, value("0.00", true));
        assert_eq!(model.character_totals.wallet, value("14.00", false));
        assert_eq!(model.character_totals.total, value("15.00", true));
    }

    #[test]
    fn a_day_without_a_plex_price_is_not_compared() {
        let make = |at: i64, price: Option<&str>| {
            point(
                at,
                vec![(kessa(), member(at, &[(Part::Wallet, "100.00")], false, &[]))],
                &[(1, 500)],
                price,
                copy_source(),
            )
        };
        let points = [
            make(BASE, Some("5,200,000.00")),
            make(BASE + DAY, Some("5,200,000.00")),
            make(BASE + 2 * DAY, None),
        ];
        let repriced = make(BASE + DAY, None);
        let build_with = |shown: &BTreeSet<Band>| {
            build_default(&points, Some(&repriced), &Pick::All, shown, BASE, Some(90))
                .expect("model")
                .expect("points")
        };
        let model = build_with(&all_bands());
        let left_out = vec!["PLEX vault".to_owned()];
        assert_eq!(
            model.since.expect("since").change,
            ChangeResult::Change {
                amount: Money::ZERO,
                percent: Some(0),
                price_moves: Some(Money::ZERO),
                everything_else: Some(Money::ZERO),
                left_out: left_out.clone(),
            }
        );
        assert_eq!(
            model.over_range.expect("over range").change,
            ChangeResult::Change {
                amount: Money::ZERO,
                percent: Some(0),
                price_moves: None,
                everything_else: None,
                left_out,
            }
        );

        let mut without = all_bands();
        without.remove(&Band::Plex);
        assert_eq!(
            build_with(&without).since.expect("since").change,
            ChangeResult::Change {
                amount: Money::ZERO,
                percent: Some(0),
                price_moves: Some(Money::ZERO),
                everything_else: Some(Money::ZERO),
                left_out: Vec::new(),
            }
        );
    }

    #[test]
    fn a_known_zero_part_has_no_band_and_a_never_fetched_one_has() {
        let bands = |unknown: &[Part]| {
            let points = [point(
                BASE,
                vec![(
                    kessa(),
                    member(BASE, &[(Part::Wallet, "100.00")], false, unknown),
                )],
                &[],
                None,
                copy_source(),
            )];
            build_default(&points, None, &Pick::All, &all_bands(), BASE, Some(90))
                .expect("model")
                .expect("points")
                .bands
        };
        assert_eq!(bands(&[]), vec![Band::Part(Part::Wallet)]);
        assert_eq!(
            bands(&[Part::Assets]),
            vec![Band::Part(Part::Assets), Band::Part(Part::Wallet)]
        );
    }

    #[test]
    fn a_character_added_or_removed_between_two_days_is_no_gain_or_loss() {
        let wallet = |key: CharacterKey, at: i64, amount: &str| {
            (key, member(at, &[(Part::Wallet, amount)], false, &[]))
        };
        let at = |day: i64| BASE + day * DAY;
        let day = |number: i64, members: Vec<(CharacterKey, MemberValue)>| {
            point(at(number), members, &[], None, copy_source())
        };
        let points = [
            day(
                0,
                vec![
                    wallet(kessa(), at(0), "100.00"),
                    wallet(orin(), at(0), "40.00"),
                ],
            ),
            day(1, vec![wallet(kessa(), at(1), "110.00")]),
            day(
                2,
                vec![
                    wallet(kessa(), at(2), "115.00"),
                    wallet(tamo(), at(2), "17,770.00"),
                ],
            ),
        ];
        let repriced = day(1, vec![wallet(kessa(), at(1), "110.00")]);
        let model = build_default(
            &points,
            Some(&repriced),
            &Pick::All,
            &all_bands(),
            BASE,
            Some(90),
        )
        .expect("model")
        .expect("points");
        assert_eq!(model.total, isk("17,885.00"), "the total counts everyone");
        assert_eq!(
            model.since.expect("since").change,
            ChangeResult::Change {
                amount: isk("5.00"),
                percent: Some(455),
                price_moves: Some(Money::ZERO),
                everything_else: Some(isk("5.00")),
                left_out: vec!["Tamo Rhul".to_owned()],
            }
        );
        assert_eq!(
            model.over_range.expect("over range").change,
            ChangeResult::Change {
                amount: isk("15.00"),
                percent: Some(1_500),
                price_moves: None,
                everything_else: None,
                left_out: vec!["Orin Vask".to_owned(), "Tamo Rhul".to_owned()],
            }
        );
    }

    #[test]
    fn days_with_nothing_in_common_have_no_change() {
        let points = [
            one_member_point(BASE, "100.00", copy_source()),
            point(
                BASE + DAY,
                vec![(
                    tamo(),
                    member(BASE + DAY, &[(Part::Wallet, "5.00")], false, &[]),
                )],
                &[],
                None,
                copy_source(),
            ),
        ];
        let repriced = one_member_point(BASE, "100.00", copy_source());
        let model = build_default(
            &points,
            Some(&repriced),
            &Pick::All,
            &all_bands(),
            BASE,
            Some(90),
        )
        .expect("model")
        .expect("points");
        assert_eq!(
            model.since.expect("since").change,
            ChangeResult::Missing("Nothing to compare with 9 Sep".to_owned())
        );
    }

    #[test]
    fn a_first_plex_count_is_no_gain_and_more_plex_is() {
        let make = |day: i64, plex: &[(i64, u64)]| {
            point(
                BASE + day * DAY,
                vec![(
                    kessa(),
                    member(BASE + day * DAY, &[(Part::Wallet, "100.00")], false, &[]),
                )],
                plex,
                plex.iter()
                    .any(|(_, units)| *units > 0)
                    .then_some("5,000,000.00"),
                copy_source(),
            )
        };
        let since = |before: &[(i64, u64)], after: &[(i64, u64)]| {
            let points = [make(0, before), make(1, after)];
            build_default(
                &points,
                Some(&make(0, before)),
                &Pick::All,
                &all_bands(),
                BASE,
                Some(90),
            )
            .expect("model")
            .expect("points")
            .since
            .expect("since")
            .change
        };
        let change = |amount: &str, percent: i64, left_out: Vec<String>| ChangeResult::Change {
            amount: isk(amount),
            percent: Some(percent),
            price_moves: Some(Money::ZERO),
            everything_else: Some(isk(amount)),
            left_out,
        };
        assert_eq!(
            since(&[], &[(1, 500)]),
            change("0.00", 0, vec!["PLEX vault".to_owned()])
        );
        // 100 PLEX on top of 100, beside a wallet of 100.00.
        assert_eq!(
            since(&[(1, 100)], &[(1, 200)]),
            change("500,000,000.00", 10_000, Vec::new())
        );
        // All of it used: a real loss, though a count of zero has no price.
        assert_eq!(
            since(&[(1, 100)], &[(1, 0)]),
            change("-500,000,000.00", -10_000, Vec::new())
        );
    }

    #[test]
    fn an_older_market_copy_is_named_and_unimported_contracts_do_not_say_jeve() {
        let source = PriceSource::Copy {
            published_at: Some(BASE - 2 * DAY),
        };
        let mut only = one_member_point(BASE, "1.00", source);
        for held in only.members.values_mut() {
            held.parts.insert(Part::Contracts, isk("4.00"));
        }
        let model = build_default(&[only], None, &Pick::All, &all_bands(), BASE, Some(90))
            .expect("model")
            .expect("points");
        assert_eq!(
            model.days[0].source,
            "Forge sell 5% of 7 Sep, recorded 01:46"
        );
        let contracts = model
            .parts
            .iter()
            .find(|row| row.band == Band::Part(Part::Contracts))
            .expect("the contracts row");
        assert_eq!(contracts.prices, MISSING);
    }

    #[test]
    fn the_end_of_jeves_days_is_no_loss_of_contracts() {
        let wallet = (Part::Wallet, "5,000,000,000.00");
        let jeve = [
            wallet,
            (Part::Contracts, "500,000,000.00"),
            (Part::Implants, "300,000,000.00"),
        ];
        let day =
            |at: i64, held: MemberValue| point(at, vec![(kessa(), held)], &[], None, copy_source());
        let points = [
            day(BASE, member(BASE, &jeve, true, &[])),
            day(
                BASE + DAY,
                member(
                    BASE + DAY,
                    &[wallet],
                    false,
                    &[Part::Contracts, Part::ContractCollateral],
                ),
            ),
        ];
        let model = build_default(
            &points,
            Some(&points[0]),
            &Pick::All,
            &all_bands(),
            BASE,
            Some(90),
        )
        .expect("model")
        .expect("points");
        assert_eq!(
            model.since.expect("since").change,
            ChangeResult::Change {
                amount: Money::ZERO,
                percent: Some(0),
                price_moves: Some(Money::ZERO),
                everything_else: Some(Money::ZERO),
                left_out: vec!["Kessa Dorn: Contracts, Implants".to_owned()],
            }
        );
    }

    #[test]
    fn contracts_the_app_read_are_compared_with_jeves() {
        let wallet = (Part::Wallet, "5,000,000,000.00");
        let day =
            |at: i64, held: MemberValue| point(at, vec![(kessa(), held)], &[], None, copy_source());
        let points = [
            day(
                BASE,
                member(
                    BASE,
                    &[wallet, (Part::Contracts, "500,000,000.00")],
                    true,
                    &[],
                ),
            ),
            day(
                BASE + DAY,
                member(
                    BASE + DAY,
                    &[wallet, (Part::Contracts, "740,000,000.00")],
                    false,
                    &[],
                ),
            ),
        ];
        let model = build_default(
            &points,
            Some(&points[0]),
            &Pick::All,
            &all_bands(),
            BASE,
            Some(90),
        )
        .expect("model")
        .expect("points");
        let ChangeResult::Change {
            amount, left_out, ..
        } = model.since.expect("since").change
        else {
            panic!("a change");
        };
        assert_eq!(amount, isk("240,000,000.00"));
        assert_eq!(left_out, Vec::<String>::new());
    }

    #[test]
    fn plex_used_up_is_a_loss_and_not_a_price_move() {
        let make = |at: i64, units: u64, price: Option<&str>| {
            let held = member(at, &[(Part::Wallet, "0.00")], false, &[]);
            point(
                at,
                vec![(kessa(), held)],
                &[(1, units)],
                price,
                copy_source(),
            )
        };
        let points = [
            make(BASE, 100, Some("5,000,000.00")),
            make(BASE + DAY, 0, None),
        ];
        let repriced = make(BASE, 100, None);
        let model = build_default(
            &points,
            Some(&repriced),
            &Pick::All,
            &all_bands(),
            BASE,
            Some(90),
        )
        .expect("model")
        .expect("points");
        assert_eq!(
            model.since.expect("since").change,
            ChangeResult::Change {
                amount: isk("-500,000,000.00"),
                percent: Some(-10_000),
                price_moves: Some(Money::ZERO),
                everything_else: Some(isk("-500,000,000.00")),
                left_out: Vec::new(),
            }
        );
    }
    #[test]
    fn a_moment_names_its_year_only_when_it_is_another() {
        // 2026-11-23 19:40 UTC, read on 2026-12-25 and on 2027-01-01.
        assert_eq!(moment_text(1_795_462_800, 1_798_228_320), "23 Nov 19:40");
        assert_eq!(
            moment_text(1_795_462_800, 1_798_761_600),
            "23 Nov 2026 19:40"
        );
    }

    #[test]
    fn hidden_rows_total_what_the_filters_count() {
        let hidden = [
            HiddenPoint {
                at: BASE,
                valued: Ok(point(
                    BASE,
                    three_characters(BASE),
                    &[(1, 100), (2, 10)],
                    Some("5,000,000.00"),
                    copy_source(),
                )),
            },
            HiddenPoint {
                at: BASE - DAY,
                valued: Ok(point(
                    BASE - DAY,
                    vec![(
                        tamo(),
                        member(BASE - DAY, &[(Part::Implants, "3.00")], true, &[]),
                    )],
                    &[],
                    None,
                    copy_source(),
                )),
            },
            HiddenPoint {
                at: BASE - 2 * DAY,
                valued: Err(NetWorthError::Overflow),
            },
        ];
        let accounts = accounts();
        let rows = |pick: &Pick, shown: &BTreeSet<Band>| {
            hidden_rows(
                &hidden,
                &Input {
                    points: &[],
                    repriced: None,
                    accounts: &accounts,
                    pick,
                    shown,
                    from: 0,
                    range_days: None,
                    now: BASE,
                    price: PRICE,
                    name: &name_of,
                },
            )
            .into_iter()
            .map(|row| (row.at, row.when, row.imported, row.total))
            .collect::<Vec<_>>()
        };

        assert_eq!(
            rows(&Pick::All, &all_bands()),
            vec![
                (
                    BASE,
                    "9 Sep 01:46".to_owned(),
                    false,
                    Some(isk("8,890,321,614.19"))
                ),
                (
                    BASE - DAY,
                    "8 Sep 01:46".to_owned(),
                    true,
                    Some(isk("3.00"))
                ),
                (BASE - 2 * DAY, "7 Sep 01:46".to_owned(), false, None),
            ]
        );
        // Tamo's wallet alone.
        let tamo_wallet = rows(
            &Pick::Only(BTreeSet::from([TAMO])),
            &BTreeSet::from([Band::Part(Part::Wallet)]),
        );
        assert_eq!(
            tamo_wallet.first().and_then(|row| row.3),
            Some(isk("500,117,776.01"))
        );
    }
}
