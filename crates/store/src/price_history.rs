//! The price history: one reading a day for each market the user chose, kept as long as the
//! market's retention allows, and the room the history takes.

use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};
use std::ops::RangeInclusive;

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::price_history::{ROW_BYTES, Retention, RetentionError, days_to_drop};
use mop_market::fuzzwork::{Side, SummaryRow};
use mop_market::history::{DayStat, HISTORY_DAYS, HistoryDay, summarise};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::{bad_code, from_stored, to_stored_u64};

const MARKETS: &str = "history_markets";
const READINGS: &str = "price_history";
const DAY_HISTORY: &str = "market_history";
const SETTINGS: &str = "history_settings";
const MARKET_COLUMNS: &str = "id, kind, place, daily_days, total_days, enabled";

/// What kind of place a market is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketKind {
    Region,
    System,
    Station,
    Structure,
}

/// A market whose price readings are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryMarket {
    pub id: i64,
    pub kind: MarketKind,
    /// The region, system, station or structure id.
    pub place: u64,
    pub retention: Retention,
    /// A disabled market records nothing, but its readings are kept.
    pub enabled: bool,
}

/// What a recording or a retention change did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordOutcome {
    pub rows_written: u64,
    pub days_dropped: u64,
}

/// What a retention change did: it writes no readings, so `rows_written` is always 0.
pub type ThinOutcome = RecordOutcome;

/// How much one market's history holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketUsage {
    pub market: i64,
    pub days: u32,
    pub first_day: Option<i64>,
    pub last_day: Option<i64>,
    pub rows: u64,
    /// `rows` times `ROW_BYTES`. An estimate; see `database_bytes` for the file's real size.
    pub estimated_bytes: u64,
}

/// The price history settings: the size limit, if any, and whether prices refresh by themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistorySettings {
    pub limit_bytes: Option<u64>,
    pub auto_refresh: bool,
}

/// The stored columns of one market, before they are turned back into Rust types.
type RawMarket = (i64, i64, i64, i64, Option<i64>, i64);

/// The stored columns of one price reading: day, side, min, max, weighted average, median, five
/// percent, volume and orders.
type RawReading = (i64, i64, i64, i64, i64, i64, i64, i64, i64);

fn kind_code(kind: MarketKind) -> i64 {
    match kind {
        MarketKind::Region => 0,
        MarketKind::System => 1,
        MarketKind::Station => 2,
        MarketKind::Structure => 3,
    }
}

fn kind_from_code(code: i64) -> Option<MarketKind> {
    match code {
        0 => Some(MarketKind::Region),
        1 => Some(MarketKind::System),
        2 => Some(MarketKind::Station),
        3 => Some(MarketKind::Structure),
        _ => None,
    }
}

fn side_code(side: Side) -> i64 {
    match side {
        Side::Sell => 0,
        Side::Buy => 1,
    }
}

fn side_from_code(code: i64) -> Option<Side> {
    match code {
        0 => Some(Side::Sell),
        1 => Some(Side::Buy),
        _ => None,
    }
}

pub(crate) fn flag_from_stored(value: i64, table: &str, row: i64, column: &str) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(bad_code(table, row, column, value)),
    }
}

/// A retention rule read from the database. The daily period and the total limit are checked
/// the same way a new rule is, so a stored rule the app would refuse is bad data.
fn retention_from_stored(id: i64, daily: i64, total: Option<i64>) -> Result<Retention> {
    let daily_days: u32 = from_stored(daily, MARKETS, id, "daily_days")?;
    let total_days: Option<u32> = total
        .map(|value| from_stored(value, MARKETS, id, "total_days"))
        .transpose()?;
    Retention::new(daily_days, total_days).map_err(|err| {
        let column = match err {
            RetentionError::TotalBelowDaily => "total_days",
            RetentionError::ZeroDaily | RetentionError::Overflow => "daily_days",
        };
        StoreError::BadData(format!("{MARKETS} row {id}, column {column}: {err}"))
    })
}

/// A rule the store will keep: the same checks as a new rule, reported as a reason the user can read.
fn checked_retention(retention: Retention) -> Result<Retention> {
    Retention::new(retention.daily_days, retention.total_days)
        .map_err(|err| StoreError::InvalidRetention(err.to_string()))
}

fn raw_market(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawMarket> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn market_from_stored(raw: RawMarket) -> Result<HistoryMarket> {
    let (id, kind, place, daily, total, enabled) = raw;
    let kind = kind_from_code(kind).ok_or_else(|| bad_code(MARKETS, id, "kind", kind))?;
    Ok(HistoryMarket {
        id,
        kind,
        place: from_stored(place, MARKETS, id, "place")?,
        retention: retention_from_stored(id, daily, total)?,
        enabled: flag_from_stored(enabled, MARKETS, id, "enabled")?,
    })
}

/// The market with this id, or `NotFound`.
fn market_row(conn: &Connection, id: i64) -> Result<HistoryMarket> {
    let raw = conn
        .query_row(
            &format!("SELECT {MARKET_COLUMNS} FROM history_markets WHERE id = ?1"),
            params![id],
            raw_market,
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    market_from_stored(raw)
}

fn reading_error(day: i64, column: &str, value: i64) -> StoreError {
    StoreError::BadData(format!(
        "{READINGS} day {day}, column {column}: {value} is not a valid value"
    ))
}

/// The stored columns of one day of ESI sales history, read as whatever SQLite holds: day,
/// average, highest, lowest, volume and orders.
type RawHistoryDay = (Value, Value, Value, Value, Value, Value);

fn raw_history_day(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawHistoryDay> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn history_error(type_id: TypeId, day: Option<i64>, column: &str, value: &str) -> StoreError {
    let row = match day {
        Some(day) => format!("{type_id}/{day}"),
        None => type_id.to_string(),
    };
    StoreError::BadData(format!(
        "{DAY_HISTORY} row {row}, column {column}: {value} is out of range"
    ))
}

fn history_integer(type_id: TypeId, day: Option<i64>, column: &str, value: Value) -> Result<i64> {
    match value {
        Value::Integer(value) => Ok(value),
        Value::Null => Err(history_error(type_id, day, column, "NULL")),
        Value::Real(value) => Err(history_error(type_id, day, column, &value.to_string())),
        Value::Text(value) => Err(history_error(type_id, day, column, &format!("{value:?}"))),
        Value::Blob(value) => Err(history_error(type_id, day, column, &format!("{value:?}"))),
    }
}

fn history_money(type_id: TypeId, day: i64, column: &str, value: Value) -> Result<Money> {
    let value = history_integer(type_id, Some(day), column, value)?;
    if value < 0 {
        return Err(history_error(
            type_id,
            Some(day),
            column,
            &value.to_string(),
        ));
    }
    Ok(Money::from_ten_thousandths(value))
}

fn history_u64(type_id: TypeId, day: i64, column: &str, value: Value) -> Result<u64> {
    let value = history_integer(type_id, Some(day), column, value)?;
    u64::try_from(value)
        .ok()
        .ok_or_else(|| history_error(type_id, Some(day), column, &value.to_string()))
}

fn history_day_from_stored(type_id: TypeId, raw: RawHistoryDay) -> Result<HistoryDay> {
    let (day, average, highest, lowest, volume, orders) = raw;
    let day = history_integer(type_id, None, "day", day)?;
    Ok(HistoryDay {
        day,
        average: history_money(type_id, day, "average", average)?,
        highest: history_money(type_id, day, "highest", highest)?,
        lowest: history_money(type_id, day, "lowest", lowest)?,
        volume: history_u64(type_id, day, "volume", volume)?,
        orders: history_u64(type_id, day, "orders", orders)?,
    })
}

fn write_history_day(
    conn: &Connection,
    type_id: TypeId,
    region: u32,
    day: &HistoryDay,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO market_history (type_id, region, day, average, highest, lowest, volume, orders) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            i64::from(type_id),
            i64::from(region),
            day.day,
            day.average.ten_thousandths(),
            day.highest.ten_thousandths(),
            day.lowest.ten_thousandths(),
            to_stored_u64(day.volume)?,
            to_stored_u64(day.orders)?,
        ],
    )?;
    Ok(())
}

fn write_day_rows_in(conn: &Connection, region: u32, rows: &[(TypeId, HistoryDay)]) -> Result<u64> {
    let mut written: u64 = 0;
    for (type_id, day) in rows {
        write_history_day(conn, *type_id, region, day)?;
        written = written.checked_add(1).ok_or(StoreError::TooLarge)?;
    }
    Ok(written)
}

/// Rolls back a transaction that is still open. A failed rollback cannot hide the first error.
fn rollback_if_open(conn: &Connection) {
    if !conn.is_autocommit() {
        drop(conn.execute_batch("ROLLBACK"));
    }
}

/// The newest day the market has a reading for, if it has any.
fn newest_day(conn: &Connection, market: i64) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MAX(day) FROM price_history WHERE market = ?1",
        params![market],
        |row| row.get(0),
    )?)
}

fn held_days(conn: &Connection, market: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT DISTINCT day FROM price_history WHERE market = ?1")?;
    let days = stmt
        .query_map(params![market], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(days)
}

/// Drops the readings the market's retention no longer keeps, counted back from `today`, and
/// returns how many days went.
fn thin(conn: &Connection, market: i64, today: i64, retention: &Retention) -> Result<u64> {
    let days = held_days(conn, market)?;
    let dropped = days_to_drop(&days, today, retention);
    for day in &dropped {
        conn.execute(
            "DELETE FROM price_history WHERE market = ?1 AND day = ?2",
            params![market, day],
        )?;
    }
    u64::try_from(dropped.len())
        .ok()
        .ok_or(StoreError::TooLarge)
}

fn write_reading(
    conn: &Connection,
    market: i64,
    day: i64,
    type_id: TypeId,
    side: Side,
    row: &SummaryRow,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO price_history \
         (market, type_id, side, day, min, max, weighted_average, median, five_percent, volume, orders) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            market,
            i64::from(type_id),
            side_code(side),
            day,
            row.min.ten_thousandths(),
            row.max.ten_thousandths(),
            row.weighted_average.ten_thousandths(),
            row.median.ten_thousandths(),
            row.five_percent.ten_thousandths(),
            to_stored_u64(row.volume)?,
            i64::from(row.orders),
        ],
    )?;
    Ok(())
}

/// One market's readings, oldest day first: the days with how many rows each holds.
struct Held {
    market: i64,
    rows: u64,
    days: VecDeque<(i64, u64)>,
}

fn load_held(conn: &Connection) -> Result<Vec<Held>> {
    let mut stmt = conn.prepare("SELECT id FROM history_markets ORDER BY id")?;
    let ids = stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut held = Vec::new();
    for market in ids {
        let mut stmt = conn.prepare(
            "SELECT day, COUNT(*) FROM price_history WHERE market = ?1 GROUP BY day ORDER BY day",
        )?;
        let counts = stmt
            .query_map(params![market], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?;
        let mut rows: u64 = 0;
        let mut days = VecDeque::new();
        for (day, count) in counts {
            let count = u64::try_from(count).ok().ok_or(StoreError::TooLarge)?;
            rows = rows.checked_add(count).ok_or(StoreError::TooLarge)?;
            days.push_back((day, count));
        }
        held.push(Held { market, rows, days });
    }
    Ok(held)
}

/// Which regions a prune of the daily sales history touches.
#[derive(Clone, Copy)]
enum PruneArea<'a> {
    Every,
    Only(u32),
    Except(&'a [u32]),
}

/// The rows a prune drops, for the delete and for the count a question names: the days the player
/// is told are the days that go.
const DROPPED: &str = "day < ?1
    AND (?2 IS NULL OR region = ?2)
    AND region NOT IN (SELECT region FROM spared_region)
    AND day < COALESCE(
        (SELECT first_day FROM kept_longer
         WHERE kept_longer.type_id = market_history.type_id
           AND kept_longer.region = market_history.region), ?1)";

/// Fills the tables [`DROPPED`] reads and returns the one region it is for, if any.
fn prepare_prune(
    conn: &Connection,
    area: PruneArea<'_>,
    before_day: i64,
    longer: &BTreeMap<(u32, TypeId), i64>,
) -> Result<Option<i64>> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS kept_longer (
             type_id INTEGER NOT NULL, region INTEGER NOT NULL, first_day INTEGER NOT NULL,
             PRIMARY KEY (type_id, region)) WITHOUT ROWID;
         CREATE TEMP TABLE IF NOT EXISTS spared_region (region INTEGER PRIMARY KEY);
         DELETE FROM kept_longer;
         DELETE FROM spared_region;",
    )?;
    let mut keep =
        conn.prepare("INSERT INTO kept_longer (type_id, region, first_day) VALUES (?1, ?2, ?3)")?;
    for ((region, type_id), first_day) in longer {
        if *first_day < before_day {
            keep.execute(params![i64::from(*type_id), i64::from(*region), first_day])?;
        }
    }
    match area {
        PruneArea::Every => Ok(None),
        PruneArea::Only(region) => Ok(Some(i64::from(region))),
        PruneArea::Except(regions) => {
            for region in regions {
                conn.execute(
                    "INSERT OR IGNORE INTO spared_region (region) VALUES (?1)",
                    params![i64::from(*region)],
                )?;
            }
            Ok(None)
        }
    }
}

impl Store {
    /// Runs `work` inside one write transaction that starts at once, and commits it when `work`
    /// returns `Ok`. A failure in `work` or in the commit rolls the transaction back. Methods that
    /// open a transaction of their own cannot be used inside. Those that open none or only a
    /// savepoint can: the settings, forgetting a region's history, dropping old days, saving an
    /// order book, a day history or a hub read, and reading a hub and its sales.
    pub fn in_one_save<T, E>(
        &mut self,
        work: impl FnOnce(&mut Store) -> std::result::Result<T, E>,
    ) -> Result<std::result::Result<T, E>> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match work(self) {
            Ok(value) => match self.conn.execute_batch("COMMIT") {
                Ok(()) => Ok(Ok(value)),
                Err(commit) => {
                    rollback_if_open(&self.conn);
                    Err(commit.into())
                }
            },
            Err(error) => {
                rollback_if_open(&self.conn);
                Ok(Err(error))
            }
        }
    }

    /// Raises [`Store::revision`] by one without writing to the database, for days another
    /// connection saved.
    pub fn note_outside_saves(&mut self) {
        // A run notes its saves a handful of times, so this cannot saturate.
        self.outside_saves = self.outside_saves.saturating_add(1);
    }

    /// Every market in the price history, by id.
    pub fn history_markets(&self) -> Result<Vec<HistoryMarket>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {MARKET_COLUMNS} FROM history_markets ORDER BY id"
        ))?;
        let raws = stmt
            .query_map([], raw_market)?
            .collect::<rusqlite::Result<Vec<RawMarket>>>()?;
        raws.into_iter().map(market_from_stored).collect()
    }

    /// Adds a market with its retention. The market starts enabled. A market already added for
    /// the same kind and place is `Duplicate`.
    pub fn add_history_market(
        &mut self,
        kind: MarketKind,
        place: u64,
        retention: Retention,
    ) -> Result<i64> {
        let retention = checked_retention(retention)?;
        let place = to_stored_u64(place)?;
        let tx = self.conn.transaction()?;
        let taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM history_markets WHERE kind = ?1 AND place = ?2)",
            params![kind_code(kind), place],
            |row| row.get(0),
        )?;
        if taken {
            return Err(StoreError::Duplicate);
        }
        tx.execute(
            "INSERT INTO history_markets (kind, place, daily_days, total_days, enabled) \
             VALUES (?1, ?2, ?3, ?4, 1)",
            params![
                kind_code(kind),
                place,
                i64::from(retention.daily_days),
                retention.total_days.map(i64::from),
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    /// Saves a market's retention, then drops the readings it no longer keeps, counted back from
    /// the market's newest day.
    pub fn set_retention(&mut self, market: i64, retention: Retention) -> Result<ThinOutcome> {
        let retention = checked_retention(retention)?;
        let tx = self.conn.transaction()?;
        market_row(&tx, market)?;
        tx.execute(
            "UPDATE history_markets SET daily_days = ?2, total_days = ?3 WHERE id = ?1",
            params![
                market,
                i64::from(retention.daily_days),
                retention.total_days.map(i64::from),
            ],
        )?;
        let days_dropped = match newest_day(&tx, market)? {
            Some(today) => thin(&tx, market, today, &retention)?,
            None => 0,
        };
        tx.commit()?;
        Ok(RecordOutcome {
            rows_written: 0,
            days_dropped,
        })
    }

    /// How many days' readings [`Store::set_retention`] would drop, counted on the days the market
    /// really holds. Changes nothing.
    pub fn retention_drops(&self, market: i64, retention: Retention) -> Result<u64> {
        let retention = checked_retention(retention)?;
        let Some(today) = newest_day(&self.conn, market)? else {
            return Ok(0);
        };
        let dropped = days_to_drop(&held_days(&self.conn, market)?, today, &retention);
        u64::try_from(dropped.len())
            .ok()
            .ok_or(StoreError::TooLarge)
    }

    /// Turns a market's recording on or off. A market that is off records nothing.
    pub fn set_history_enabled(&mut self, market: i64, enabled: bool) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE history_markets SET enabled = ?2 WHERE id = ?1",
            params![market, i64::from(enabled)],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Saves one day's readings of a market, then drops the readings its retention no longer
    /// keeps, counted back from `day`. A reading already saved for that day and type is replaced.
    /// A disabled market writes nothing.
    pub fn record(
        &mut self,
        market: i64,
        day: i64,
        rows: &[(TypeId, Side, SummaryRow)],
    ) -> Result<RecordOutcome> {
        let tx = self.conn.transaction()?;
        let found = market_row(&tx, market)?;
        if !found.enabled {
            return Ok(RecordOutcome {
                rows_written: 0,
                days_dropped: 0,
            });
        }
        let mut rows_written: u64 = 0;
        for (type_id, side, row) in rows {
            write_reading(&tx, market, day, *type_id, *side, row)?;
            rows_written = rows_written.checked_add(1).ok_or(StoreError::TooLarge)?;
        }
        let days_dropped = thin(&tx, market, day, &found.retention)?;
        tx.commit()?;
        Ok(RecordOutcome {
            rows_written,
            days_dropped,
        })
    }

    /// The readings of one type on one side, oldest day first.
    pub fn series(
        &self,
        market: i64,
        type_id: TypeId,
        side: Side,
    ) -> Result<Vec<(i64, SummaryRow)>> {
        market_row(&self.conn, market)?;
        let mut stmt = self.conn.prepare(
            "SELECT day, side, min, max, weighted_average, median, five_percent, volume, orders \
             FROM price_history WHERE market = ?1 AND type_id = ?2 ORDER BY day",
        )?;
        let raws = stmt
            .query_map(params![market, i64::from(type_id)], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<RawReading>>>()?;
        let mut readings = Vec::new();
        for (day, side_value, min, max, weighted, median, five, volume, orders) in raws {
            let row_side =
                side_from_code(side_value).ok_or_else(|| reading_error(day, "side", side_value))?;
            if row_side != side {
                continue;
            }
            let row = SummaryRow {
                min: Money::from_ten_thousandths(min),
                max: Money::from_ten_thousandths(max),
                weighted_average: Money::from_ten_thousandths(weighted),
                median: Money::from_ten_thousandths(median),
                five_percent: Money::from_ten_thousandths(five),
                volume: u64::try_from(volume)
                    .ok()
                    .ok_or_else(|| reading_error(day, "volume", volume))?,
                orders: u32::try_from(orders)
                    .ok()
                    .ok_or_else(|| reading_error(day, "orders", orders))?,
            };
            readings.push((day, row));
        }
        Ok(readings)
    }

    /// How much each market's history holds, in market order. A market with no readings is listed
    /// with zeros.
    pub fn history_usage(&self) -> Result<Vec<MarketUsage>> {
        let mut stmt = self.conn.prepare(
            "SELECT m.id, COUNT(DISTINCT p.day), MIN(p.day), MAX(p.day), COUNT(p.day) \
             FROM history_markets m LEFT JOIN price_history p ON p.market = m.id \
             GROUP BY m.id ORDER BY m.id",
        )?;
        let raws = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        raws.into_iter()
            .map(|(market, days, first_day, last_day, rows)| {
                let rows = u64::try_from(rows).ok().ok_or(StoreError::TooLarge)?;
                Ok(MarketUsage {
                    market,
                    days: u32::try_from(days).ok().ok_or(StoreError::TooLarge)?,
                    first_day,
                    last_day,
                    rows,
                    estimated_bytes: rows.checked_mul(ROW_BYTES).ok_or(StoreError::TooLarge)?,
                })
            })
            .collect()
    }

    /// The size of the database file, from its pages.
    pub fn database_bytes(&self) -> Result<u64> {
        let pages: i64 = self
            .conn
            .pragma_query_value(None, "page_count", |row| row.get(0))?;
        let page_size: i64 = self
            .conn
            .pragma_query_value(None, "page_size", |row| row.get(0))?;
        let bytes = pages.checked_mul(page_size).ok_or(StoreError::TooLarge)?;
        u64::try_from(bytes).ok().ok_or(StoreError::TooLarge)
    }

    /// The saved price history settings.
    pub fn history_settings(&self) -> Result<HistorySettings> {
        let (limit, auto_refresh): (Option<i64>, i64) = self.conn.query_row(
            "SELECT limit_bytes, auto_refresh FROM history_settings WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(HistorySettings {
            limit_bytes: limit
                .map(|value| from_stored(value, SETTINGS, 1, "limit_bytes"))
                .transpose()?,
            auto_refresh: flag_from_stored(auto_refresh, SETTINGS, 1, "auto_refresh")?,
        })
    }

    pub fn save_history_settings(&mut self, settings: &HistorySettings) -> Result<()> {
        let limit = settings.limit_bytes.map(to_stored_u64).transpose()?;
        let changed = self.conn.execute(
            "UPDATE history_settings SET limit_bytes = ?1, auto_refresh = ?2 WHERE id = 1",
            params![limit, i64::from(settings.auto_refresh)],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Drops the oldest day of the market with the most rows, one day at a time, until the
    /// history fits `limit_bytes`. A market's newest day is never dropped. Returns the days
    /// dropped; when every market is down to its newest day, that can be more than the limit.
    pub fn enforce_limit(&mut self, limit_bytes: u64) -> Result<u64> {
        let tx = self.conn.transaction()?;
        let mut held = load_held(&tx)?;
        let mut total_rows = held.iter().try_fold(0u64, |sum, market| {
            sum.checked_add(market.rows).ok_or(StoreError::TooLarge)
        })?;
        let mut dropped: u64 = 0;
        loop {
            let total_bytes = total_rows
                .checked_mul(ROW_BYTES)
                .ok_or(StoreError::TooLarge)?;
            if total_bytes <= limit_bytes {
                break;
            }
            // Ties go to the lower id, so the order is the same on every run.
            let Some(market) = held
                .iter_mut()
                .filter(|market| market.days.len() > 1)
                .max_by_key(|market| (market.rows, Reverse(market.market)))
            else {
                break;
            };
            let Some((day, rows)) = market.days.pop_front() else {
                break;
            };
            tx.execute(
                "DELETE FROM price_history WHERE market = ?1 AND day = ?2",
                params![market.market, day],
            )?;
            // `rows` is one of the day counts that make up `market.rows` and `total_rows`, so
            // subtracting it cannot underflow.
            market.rows = market.rows.saturating_sub(rows);
            total_rows = total_rows.saturating_sub(rows);
            dropped = dropped.checked_add(1).ok_or(StoreError::TooLarge)?;
        }
        tx.commit()?;
        Ok(dropped)
    }

    /// Stops the price history of a market and deletes its readings. The Forge may be removed too.
    pub fn forget_market(&mut self, market: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        market_row(&tx, market)?;
        tx.execute(
            "DELETE FROM price_history WHERE market = ?1",
            params![market],
        )?;
        tx.execute("DELETE FROM history_markets WHERE id = ?1", params![market])?;
        tx.commit()?;
        Ok(())
    }

    /// Saves the newest 30 of an item's ESI sales days in one region, all or nothing. A day
    /// already stored is replaced; every older day stays. An empty list writes nothing. Can run
    /// inside [`Store::in_one_save`].
    pub fn save_day_history(
        &mut self,
        type_id: TypeId,
        region: u32,
        days: &[HistoryDay],
    ) -> Result<u64> {
        let tx = self.conn.savepoint()?;
        let keep = usize::try_from(HISTORY_DAYS)
            .ok()
            .ok_or(StoreError::TooLarge)?;
        let mut by_day = BTreeMap::new();
        for day in days {
            by_day.insert(day.day, day);
        }
        let kept = by_day.values().rev().take(keep).collect::<Vec<_>>();
        let mut rows_written: u64 = 0;
        for day in kept.into_iter().rev() {
            write_history_day(&tx, type_id, region, day)?;
            rows_written = rows_written.checked_add(1).ok_or(StoreError::TooLarge)?;
        }
        tx.commit()?;
        Ok(rows_written)
    }

    /// Writes one day's sales history rows, replacing any row with the same type, region and day,
    /// without a transaction of its own. Other days and regions stay. Returns the rows written.
    pub fn write_day_rows(&mut self, region: u32, rows: &[(TypeId, HistoryDay)]) -> Result<u64> {
        write_day_rows_in(&self.conn, region, rows)
    }

    /// Saves one day's sales history rows, replacing any row with the same type, region and day.
    /// Other days and regions stay. Returns the rows written.
    pub fn add_day_history(&mut self, region: u32, rows: &[(TypeId, HistoryDay)]) -> Result<u64> {
        let tx = self.conn.transaction()?;
        let written = write_day_rows_in(&tx, region, rows)?;
        tx.commit()?;
        Ok(written)
    }

    /// Drops every saved day before `before_day`, in all regions. An item in `longer` keeps its days
    /// from its own first day on, when that day is the earlier one. Only the items in `types` are
    /// touched, so a long history can go in steps. Returns the rows removed.
    pub fn prune_day_history(
        &mut self,
        before_day: i64,
        longer: &BTreeMap<(u32, TypeId), i64>,
        types: RangeInclusive<TypeId>,
    ) -> Result<u64> {
        self.prune_days(PruneArea::Every, before_day, longer, types)
    }

    /// Drops one region's saved days before `before_day`, as [`Self::prune_day_history`] does.
    /// Every other region stays.
    pub fn prune_region_history(
        &mut self,
        region: u32,
        before_day: i64,
        longer: &BTreeMap<(u32, TypeId), i64>,
        types: RangeInclusive<TypeId>,
    ) -> Result<u64> {
        self.prune_days(PruneArea::Only(region), before_day, longer, types)
    }

    /// Drops the saved days before `before_day` of every region not in `regions`, as
    /// [`Self::prune_day_history`] does.
    pub fn prune_other_regions(
        &mut self,
        regions: &[u32],
        before_day: i64,
        longer: &BTreeMap<(u32, TypeId), i64>,
        types: RangeInclusive<TypeId>,
    ) -> Result<u64> {
        self.prune_days(PruneArea::Except(regions), before_day, longer, types)
    }

    /// The lowest item with a saved day from `from` up.
    pub fn next_history_type(&self, from: TypeId) -> Result<Option<TypeId>> {
        let found: Option<i64> = self.conn.query_row(
            "SELECT MIN(type_id) FROM market_history WHERE type_id >= ?1",
            params![i64::from(from)],
            |row| row.get(0),
        )?;
        found
            .map(|type_id| TypeId::try_from(type_id).map_err(|_outside| StoreError::TooLarge))
            .transpose()
    }

    /// How many different days a prune of one region, or of every region, would drop rows from, and
    /// how many are saved. Days before `from_day` are on their way out already and count for neither.
    /// Nothing is dropped.
    pub fn days_to_prune(
        &mut self,
        region: Option<u32>,
        from_day: i64,
        before_day: i64,
        longer: &BTreeMap<(u32, TypeId), i64>,
    ) -> Result<(u64, u64)> {
        let area = region.map_or(PruneArea::Every, PruneArea::Only);
        let changes = self.conn.total_changes();
        let tx = self.conn.transaction()?;
        let only = prepare_prune(&tx, area, before_day, longer)?;
        let (dropped, saved): (i64, i64) = tx.query_row(
            &format!(
                "SELECT COUNT(DISTINCT CASE WHEN {DROPPED} THEN day END), COUNT(DISTINCT day)
                 FROM market_history WHERE day >= ?3 AND (?2 IS NULL OR region = ?2)"
            ),
            params![before_day, only, from_day],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        tx.commit()?;
        self.leave_out_since(changes)?;
        let count = |days: i64| u64::try_from(days).ok().ok_or(StoreError::TooLarge);
        Ok((count(dropped)?, count(saved)?))
    }

    /// Leaves the changes made since the total was `changes` out of the revision.
    fn leave_out_since(&mut self, changes: u64) -> Result<()> {
        self.quiet_changes = self
            .conn
            .total_changes()
            .checked_sub(changes)
            .and_then(|made| self.quiet_changes.checked_add(made))
            .ok_or(StoreError::TooLarge)?;
        Ok(())
    }

    /// The regions with any saved day.
    pub fn regions_with_history(&self) -> Result<Vec<u32>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT region FROM market_history ORDER BY region")?;
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|region| u32::try_from(region).map_err(|_outside| StoreError::TooLarge))
            .collect()
    }

    /// The days from the oldest saved day to the newest, both counted; zero without any.
    pub fn history_span(&self) -> Result<i64> {
        let ends: (Option<i64>, Option<i64>) =
            self.conn
                .query_row("SELECT MIN(day), MAX(day) FROM market_history", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
        let (Some(first), Some(last)) = ends else {
            return Ok(0);
        };
        last.checked_sub(first)
            .and_then(|days| days.checked_add(1))
            .ok_or(StoreError::TooLarge)
    }

    fn prune_days(
        &mut self,
        area: PruneArea<'_>,
        before_day: i64,
        longer: &BTreeMap<(u32, TypeId), i64>,
        types: RangeInclusive<TypeId>,
    ) -> Result<u64> {
        let changes = self.conn.total_changes();
        let tx = self.conn.savepoint()?;
        let only = prepare_prune(&tx, area, before_day, longer)?;
        let removed = tx.execute(
            &format!("DELETE FROM market_history WHERE type_id BETWEEN ?3 AND ?4 AND {DROPPED}"),
            params![
                before_day,
                only,
                i64::from(*types.start()),
                i64::from(*types.end())
            ],
        )?;
        tx.commit()?;
        self.leave_out_since(changes)?;
        u64::try_from(removed).ok().ok_or(StoreError::TooLarge)
    }

    /// Drops every saved day of one region. Returns the rows removed.
    pub fn forget_region_history(&mut self, region: u32) -> Result<u64> {
        let removed = self.conn.execute(
            "DELETE FROM market_history WHERE region = ?1",
            params![i64::from(region)],
        )?;
        u64::try_from(removed).ok().ok_or(StoreError::TooLarge)
    }

    /// How many sales history rows each region has on one day. A region with none is left out.
    pub fn day_rows_by_region(&self, day: i64) -> Result<BTreeMap<u32, u64>> {
        let mut stmt = self.conn.prepare(
            "SELECT region, COUNT(*) FROM market_history WHERE day = ?1 GROUP BY region",
        )?;
        let rows = stmt
            .query_map(params![day], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(region, count)| {
                Ok((
                    u32::try_from(region).map_err(|_outside| StoreError::TooLarge)?,
                    u64::try_from(count).map_err(|_outside| StoreError::TooLarge)?,
                ))
            })
            .collect()
    }

    /// How many sales history rows are stored, across every type and region.
    pub fn day_history_rows(&self) -> Result<u64> {
        let rows: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM market_history", [], |row| row.get(0))?;
        u64::try_from(rows).ok().ok_or(StoreError::TooLarge)
    }

    /// The units each type sold in one region from day `first` to day `last`, both included. A type
    /// with no saved day in the range is left out.
    pub fn units_sold(&self, region: u32, first: i64, last: i64) -> Result<BTreeMap<TypeId, u64>> {
        let short = last
            .checked_sub(first)
            .and_then(|days| days.checked_add(1))
            .is_some_and(|days| days <= 31);
        let query = if short {
            "WITH RECURSIVE item(id) AS ( \
                 SELECT MIN(type_id) FROM market_history \
                 UNION ALL \
                 SELECT (SELECT MIN(type_id) FROM market_history WHERE type_id > item.id) \
                 FROM item WHERE item.id IS NOT NULL) \
             SELECT m.type_id, SUM(m.volume) FROM item CROSS JOIN market_history m \
             ON m.type_id = item.id AND m.region = ?1 AND m.day BETWEEN ?2 AND ?3 \
             GROUP BY m.type_id"
        } else {
            "SELECT type_id, SUM(volume) FROM market_history \
             WHERE region = ?1 AND day BETWEEN ?2 AND ?3 GROUP BY type_id"
        };
        let mut stmt = self.conn.prepare(query)?;
        let rows = stmt
            .query_map(params![i64::from(region), first, last], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(type_id, units)| {
                Ok((
                    TypeId::try_from(type_id).map_err(|_outside| StoreError::TooLarge)?,
                    u64::try_from(units).map_err(|_outside| StoreError::TooLarge)?,
                ))
            })
            .collect()
    }

    /// One type's saved sales history in one region, oldest day first.
    pub fn day_history(&self, type_id: TypeId, region: u32) -> Result<Vec<HistoryDay>> {
        let mut stmt = self.conn.prepare(
            "SELECT day, average, highest, lowest, volume, orders FROM market_history \
             WHERE type_id = ?1 AND region = ?2 ORDER BY day",
        )?;
        let raws = stmt
            .query_map(
                params![i64::from(type_id), i64::from(region)],
                raw_history_day,
            )?
            .collect::<rusqlite::Result<Vec<RawHistoryDay>>>()?;
        raws.into_iter()
            .map(|raw| history_day_from_stored(type_id, raw))
            .collect()
    }

    /// The units sold a day and 30-day middle of one type in one region, when it has a saved
    /// history.
    pub fn day_stat(&self, type_id: TypeId, region: u32) -> Result<Option<DayStat>> {
        Ok(summarise(&self.day_history(type_id, region)?))
    }

    /// The units sold a day and 30-day middle of every type that has a saved history in one
    /// region, by type.
    pub fn day_stats(&self, region: u32) -> Result<BTreeMap<TypeId, DayStat>> {
        let mut stmt = self.conn.prepare(
            "SELECT type_id, day, average, highest, lowest, volume, orders FROM market_history \
             WHERE region = ?1 ORDER BY type_id, day",
        )?;
        let raws = stmt
            .query_map(params![i64::from(region)], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Value>(1)?,
                    row.get::<_, Value>(2)?,
                    row.get::<_, Value>(3)?,
                    row.get::<_, Value>(4)?,
                    row.get::<_, Value>(5)?,
                    row.get::<_, Value>(6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut grouped: BTreeMap<TypeId, Vec<HistoryDay>> = BTreeMap::new();
        for (type_value, day, average, highest, lowest, volume, orders) in raws {
            let type_id: TypeId = from_stored(type_value, DAY_HISTORY, type_value, "type_id")?;
            let raw = (day, average, highest, lowest, volume, orders);
            let history_day = history_day_from_stored(type_id, raw)?;
            grouped.entry(type_id).or_default().push(history_day);
        }
        let mut stats = BTreeMap::new();
        for (type_id, days) in grouped {
            if let Some(stat) = summarise(&days) {
                stats.insert(type_id, stat);
            }
        }
        Ok(stats)
    }

    /// Saves the market prices of one net worth point. Only the rows that differ from the state
    /// just before `at` are stored; keys that disappear get a gone mark. A copy already saved at
    /// the same time is replaced whole, and the first copy after it is rewritten so it still reads
    /// back unchanged. A failed row writes nothing.
    pub fn save_point_prices(&mut self, prices: &PointPrices) -> Result<()> {
        let at = prices.at;
        let tx = self.conn.transaction()?;
        let mut base = BTreeMap::new();
        for delta in point_deltas(&tx, PointBound::Before(at))? {
            apply_delta(&mut base, &delta);
        }
        // The copy that was at `at` before this save, if any. A later copy was stored against it,
        // so its state is needed before the copy is replaced.
        let mut old_state = base.clone();
        for delta in point_deltas(&tx, PointBound::At(at))? {
            apply_delta(&mut old_state, &delta);
        }
        let next = next_head(&tx, at)?;
        let old_next = match next {
            Some(next_at) => {
                let mut state = old_state.clone();
                for delta in point_deltas(&tx, PointBound::At(next_at))? {
                    apply_delta(&mut state, &delta);
                }
                Some((next_at, state))
            }
            None => None,
        };

        tx.execute("DELETE FROM point_price_gone WHERE at = ?1", params![at])?;
        tx.execute("DELETE FROM point_price_rows WHERE at = ?1", params![at])?;
        tx.execute("DELETE FROM point_prices WHERE at = ?1", params![at])?;
        tx.execute(
            "INSERT INTO point_prices (at, published_at) VALUES (?1, ?2)",
            params![at, prices.published_at],
        )?;
        for ((type_id, side), row) in &prices.rows {
            if base.get(&(*type_id, *side)) != Some(row) {
                write_point_row(&tx, at, *type_id, *side, row)?;
            }
        }
        for (type_id, side) in base.keys() {
            if !prices.rows.contains_key(&(*type_id, *side)) {
                write_gone_mark(&tx, at, *type_id, *side)?;
            }
        }

        if let Some((next_at, old_next_state)) = old_next {
            tx.execute(
                "DELETE FROM point_price_gone WHERE at = ?1",
                params![next_at],
            )?;
            tx.execute(
                "DELETE FROM point_price_rows WHERE at = ?1",
                params![next_at],
            )?;
            for ((type_id, side), row) in &old_next_state {
                if prices.rows.get(&(*type_id, *side)) != Some(row) {
                    write_point_row(&tx, next_at, *type_id, *side, row)?;
                }
            }
            for (type_id, side) in prices.rows.keys() {
                if !old_next_state.contains_key(&(*type_id, *side)) {
                    write_gone_mark(&tx, next_at, *type_id, *side)?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The saved copies whose time is from `from` to `to`, both included, oldest first. Each copy
    /// holds every key present at its moment; entries before `from` count.
    pub fn point_prices(&self, from: i64, to: i64) -> Result<Vec<PointPrices>> {
        let mut heads = self.conn.prepare(
            "SELECT at, published_at FROM point_prices WHERE at BETWEEN ?1 AND ?2 ORDER BY at",
        )?;
        let heads = heads
            .query_map(params![from, to], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<(i64, Option<i64>)>>>()?;
        let deltas = point_deltas(&self.conn, PointBound::Through(to))?;
        let mut deltas = deltas.into_iter().peekable();
        let mut state = BTreeMap::new();
        let mut copies = Vec::with_capacity(heads.len());
        for (at, published_at) in heads {
            while let Some(delta) = deltas.next_if(|delta| delta.at <= at) {
                apply_delta(&mut state, &delta);
            }
            copies.push(PointPrices {
                at,
                published_at,
                rows: state.clone(),
            });
        }
        Ok(copies)
    }

    /// How many copies and how many price rows are saved, in that order.
    pub fn point_prices_size(&self) -> Result<(u64, u64)> {
        let copies: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM point_prices", [], |row| row.get(0))?;
        let rows: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM point_price_rows", [], |row| {
                    row.get(0)
                })?;
        Ok((
            from_stored(copies, "point_prices", 0, "at")?,
            from_stored(rows, "point_price_rows", 0, "at")?,
        ))
    }
}

/// The market prices of every type and side at the moment a net worth point was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointPrices {
    /// When the point was recorded.
    pub at: i64,
    /// When the market published the prices, if it was known.
    pub published_at: Option<i64>,
    /// One row for each type and side that had a price.
    pub rows: BTreeMap<(TypeId, Side), SummaryRow>,
}

/// One saved price row: the time, type, side code, then the five prices, volume and orders.
type RawPointRow = (i64, i64, i64, i64, i64, i64, i64, i64, i64, i64);

/// A change to the state of one type and side at one time: a row, or a gone mark when `row` is
/// `None`.
struct PointDelta {
    at: i64,
    type_id: TypeId,
    side: Side,
    row: Option<SummaryRow>,
}

/// Which saved times a query of the state's changes covers.
#[derive(Clone, Copy)]
enum PointBound {
    Before(i64),
    At(i64),
    Through(i64),
}

impl PointBound {
    fn compare(self) -> (&'static str, i64) {
        match self {
            PointBound::Before(at) => ("<", at),
            PointBound::At(at) => ("=", at),
            PointBound::Through(at) => ("<=", at),
        }
    }
}

fn write_point_row(
    conn: &Connection,
    at: i64,
    type_id: TypeId,
    side: Side,
    row: &SummaryRow,
) -> Result<()> {
    conn.execute(
        "INSERT INTO point_price_rows \
         (at, type_id, side, min, max, weighted_average, median, five_percent, volume, orders) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            at,
            i64::from(type_id),
            side_code(side),
            row.min.ten_thousandths(),
            row.max.ten_thousandths(),
            row.weighted_average.ten_thousandths(),
            row.median.ten_thousandths(),
            row.five_percent.ten_thousandths(),
            to_stored_u64(row.volume)?,
            i64::from(row.orders),
        ],
    )?;
    Ok(())
}

fn write_gone_mark(conn: &Connection, at: i64, type_id: TypeId, side: Side) -> Result<()> {
    conn.execute(
        "INSERT INTO point_price_gone (at, type_id, side) VALUES (?1, ?2, ?3)",
        params![at, i64::from(type_id), side_code(side)],
    )?;
    Ok(())
}

/// The saved changes at the times `bound` covers, oldest first. Within one time, rows come before
/// gone marks; a writer never puts both on the same key.
fn point_deltas(conn: &Connection, bound: PointBound) -> Result<Vec<PointDelta>> {
    let (op, at) = bound.compare();
    let mut deltas = Vec::new();
    let mut rows = conn.prepare(&format!(
        "SELECT at, type_id, side, min, max, weighted_average, median, five_percent, volume, orders \
         FROM point_price_rows WHERE at {op} ?1 ORDER BY at"
    ))?;
    let raws = rows
        .query_map(params![at], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, i64>(9)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<RawPointRow>>>()?;
    for (at, type_value, side_value, min, max, weighted, median, five, volume, orders) in raws {
        let type_id: TypeId = from_stored(type_value, "point_price_rows", at, "type_id")?;
        let side = side_from_code(side_value)
            .ok_or_else(|| bad_code("point_price_rows", at, "side", side_value))?;
        deltas.push(PointDelta {
            at,
            type_id,
            side,
            row: Some(SummaryRow {
                min: Money::from_ten_thousandths(min),
                max: Money::from_ten_thousandths(max),
                weighted_average: Money::from_ten_thousandths(weighted),
                median: Money::from_ten_thousandths(median),
                five_percent: Money::from_ten_thousandths(five),
                volume: from_stored(volume, "point_price_rows", at, "volume")?,
                orders: from_stored(orders, "point_price_rows", at, "orders")?,
            }),
        });
    }
    let mut gone = conn.prepare(&format!(
        "SELECT at, type_id, side FROM point_price_gone WHERE at {op} ?1 ORDER BY at"
    ))?;
    let marks = gone
        .query_map(params![at], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<(i64, i64, i64)>>>()?;
    for (at, type_value, side_value) in marks {
        let type_id: TypeId = from_stored(type_value, "point_price_gone", at, "type_id")?;
        let side = side_from_code(side_value)
            .ok_or_else(|| bad_code("point_price_gone", at, "side", side_value))?;
        deltas.push(PointDelta {
            at,
            type_id,
            side,
            row: None,
        });
    }
    deltas.sort_by_key(|delta| (delta.at, delta.row.is_none()));
    Ok(deltas)
}

/// Applies one change to a state: a row sets the key, a gone mark removes it.
fn apply_delta(state: &mut BTreeMap<(TypeId, Side), SummaryRow>, delta: &PointDelta) {
    let key = (delta.type_id, delta.side);
    match &delta.row {
        Some(row) => {
            state.insert(key, row.clone());
        }
        None => {
            state.remove(&key);
        }
    }
}

/// The time of the first copy after `at`, if there is one.
fn next_head(conn: &Connection, at: i64) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MIN(at) FROM point_prices WHERE at > ?1",
        params![at],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::{Arc, Mutex, PoisonError};

    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::layer::Layer;
    use mop_market::book::{Order, Range};
    use mop_market::history::History;

    use super::*;

    const FORGE_PLACE: u64 = 10_000_002;
    const FORGE_REGION: u32 = 10_000_002;
    const DOMAIN_REGION: u32 = 10_000_043;
    const TRITANIUM: TypeId = 34;
    const PAU: TypeId = 11_688;
    const PLEX: TypeId = 44_992;
    const T1: i64 = 1_000_000_000;
    const T2: i64 = T1 + 3_600;
    const T3: i64 = T1 + 7_200;

    fn isk(whole: i64) -> Money {
        Money::from_ten_thousandths(whole * 10_000)
    }

    fn row(prices: [i64; 5], volume: u64, orders: u32) -> SummaryRow {
        let [min, max, weighted_average, median, five_percent] = prices;
        SummaryRow {
            min: isk(min),
            max: isk(max),
            weighted_average: isk(weighted_average),
            median: isk(median),
            five_percent: isk(five_percent),
            volume,
            orders,
        }
    }

    fn pau_sell() -> SummaryRow {
        row([61_000, 75_000, 63_100, 66_000, 61_200], 1_200, 14)
    }

    fn pau_buy() -> SummaryRow {
        row([50_000, 55_500, 53_000, 51_000, 55_010], 800, 9)
    }

    fn pau_copy(at: i64, published_at: Option<i64>) -> PointPrices {
        PointPrices {
            at,
            published_at,
            rows: BTreeMap::from([
                ((PAU, Side::Sell), pau_sell()),
                ((PAU, Side::Buy), pau_buy()),
            ]),
        }
    }

    fn open_temp() -> (tempfile::TempDir, std::path::PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, 1_000).expect("open").store;
        (dir, path, store)
    }

    #[test]
    fn a_copy_comes_back_whole_after_reopening() {
        let (_dir, path, mut store) = open_temp();
        let copy = pau_copy(1_000_000_000, Some(999_999_000));
        store.save_point_prices(&copy).expect("save");
        drop(store);

        let reopened = Store::open(&path, 2_000).expect("reopen").store;

        assert_eq!(
            reopened
                .point_prices(999_999_999, 1_000_000_000)
                .expect("read"),
            vec![copy]
        );
        assert!(
            reopened
                .point_prices(0, 999_999_999)
                .expect("read")
                .is_empty()
        );
    }

    #[test]
    fn saving_again_at_the_same_time_replaces_the_copy() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_point_prices(&pau_copy(1_000_000_000, Some(999_999_000)))
            .expect("first");
        let tritanium = PointPrices {
            at: 1_000_000_000,
            published_at: None,
            rows: BTreeMap::from([((TRITANIUM, Side::Sell), pau_sell())]),
        };
        store.save_point_prices(&tritanium).expect("replace");
        store
            .save_point_prices(&pau_copy(1_000_086_400, None))
            .expect("second");

        let copies = store.point_prices(0, i64::MAX).expect("read");

        assert_eq!(copies.len(), 2);
        assert_eq!(copies.first(), Some(&tritanium));
        assert_eq!(store.point_prices_size().expect("size"), (2, 3));
    }

    #[test]
    fn a_negative_price_writes_nothing_and_keeps_the_earlier_copies() {
        let (_dir, _path, mut store) = open_temp();
        let good = pau_copy(1_000_000_000, Some(999_999_000));
        store.save_point_prices(&good).expect("first");
        let mut bad = pau_copy(1_000_086_400, None);
        bad.rows.insert(
            (PAU, Side::Sell),
            SummaryRow {
                five_percent: Money::from_ten_thousandths(-1),
                ..pau_sell()
            },
        );

        let result = store.save_point_prices(&bad);
        assert!(matches!(result, Err(StoreError::Sqlite(_))), "{result:?}");
        let mut replacing = bad.clone();
        replacing.at = good.at;
        assert!(store.save_point_prices(&replacing).is_err());

        assert_eq!(store.point_prices(0, i64::MAX).expect("read"), vec![good]);
        assert_eq!(store.point_prices_size().expect("size"), (1, 2));
    }

    #[test]
    fn forgetting_a_market_keeps_every_copy() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_point_prices(&pau_copy(1_000_000_000, None))
            .expect("save");
        let forge = store
            .history_markets()
            .expect("markets")
            .into_iter()
            .find(|market| market.place == FORGE_PLACE)
            .expect("the Forge");

        store.forget_market(forge.id).expect("forget");

        assert_eq!(store.point_prices(0, i64::MAX).expect("read").len(), 1);
        assert_eq!(store.point_prices_size().expect("size"), (1, 2));
    }

    /// The three copies of the acceptance case: three keys at t1, PAU sell at t2, and PAU sell
    /// and buy at t3. Every row repeats one of t1's rows.
    fn three_copies() -> (PointPrices, PointPrices, PointPrices) {
        let first = PointPrices {
            at: T1,
            published_at: None,
            rows: BTreeMap::from([
                ((PAU, Side::Sell), pau_sell()),
                ((PAU, Side::Buy), pau_buy()),
                ((TRITANIUM, Side::Sell), pau_sell()),
            ]),
        };
        let second = PointPrices {
            at: T2,
            published_at: None,
            rows: BTreeMap::from([((PAU, Side::Sell), pau_sell())]),
        };
        let third = PointPrices {
            at: T3,
            published_at: None,
            rows: BTreeMap::from([
                ((PAU, Side::Sell), pau_sell()),
                ((PAU, Side::Buy), pau_buy()),
            ]),
        };
        (first, second, third)
    }

    #[test]
    fn a_copy_keeps_only_the_rows_that_changed() {
        let (_dir, _path, mut store) = open_temp();
        let first = pau_copy(T1, Some(T1 - 600));
        let second = pau_copy(T2, Some(T2 - 600));
        store.save_point_prices(&first).expect("first");
        store.save_point_prices(&second).expect("second");

        assert_eq!(
            store.point_prices(0, i64::MAX).expect("read"),
            vec![first.clone(), second.clone()]
        );
        assert_eq!(store.point_prices_size().expect("size"), (2, 2));

        let third = PointPrices {
            at: T3,
            published_at: None,
            rows: BTreeMap::from([
                (
                    (PAU, Side::Sell),
                    SummaryRow {
                        min: isk(60_900),
                        ..pau_sell()
                    },
                ),
                ((PAU, Side::Buy), pau_buy()),
            ]),
        };
        store.save_point_prices(&third).expect("third");

        assert_eq!(
            store.point_prices(0, i64::MAX).expect("read"),
            vec![first, second, third]
        );
        assert_eq!(store.point_prices_size().expect("size"), (3, 3));
    }

    #[test]
    fn a_copy_that_drops_a_key_marks_it_gone() {
        let (_dir, _path, mut store) = open_temp();
        let (first, second, third) = three_copies();
        store.save_point_prices(&first).expect("first");
        store.save_point_prices(&second).expect("second");
        store.save_point_prices(&third).expect("third");

        assert_eq!(
            store.point_prices(0, i64::MAX).expect("read"),
            vec![first, second, third]
        );
        assert_eq!(store.point_prices_size().expect("size"), (3, 4));
    }

    #[test]
    fn a_copy_with_only_plex_reads_back_with_only_plex() {
        let (_dir, _path, mut store) = open_temp();
        let first = PointPrices {
            at: T1,
            published_at: None,
            rows: BTreeMap::from([
                ((PAU, Side::Sell), pau_sell()),
                ((PAU, Side::Buy), pau_buy()),
                ((TRITANIUM, Side::Sell), pau_sell()),
            ]),
        };
        let plex = PointPrices {
            at: T2,
            published_at: None,
            rows: BTreeMap::from([((PLEX, Side::Sell), pau_sell())]),
        };
        store.save_point_prices(&first).expect("first");
        store.save_point_prices(&plex).expect("plex");

        assert_eq!(
            store.point_prices(0, i64::MAX).expect("read"),
            vec![first, plex]
        );
    }

    #[test]
    fn a_range_returns_rows_saved_before_it() {
        let (_dir, _path, mut store) = open_temp();
        let (first, second, third) = three_copies();
        store.save_point_prices(&first).expect("first");
        store.save_point_prices(&second).expect("second");
        store.save_point_prices(&third).expect("third");

        assert_eq!(
            store.point_prices(T2, T3).expect("read"),
            vec![second, third]
        );
    }

    #[test]
    fn rewriting_an_earlier_copy_keeps_the_copies_after_it() {
        let (_dir, _path, mut store) = open_temp();
        let (first, second, third) = three_copies();
        for copy in [&first, &second, &third] {
            store.save_point_prices(copy).expect("save");
        }

        let later = PointPrices {
            at: T1 + 1_800,
            published_at: None,
            rows: BTreeMap::from([((TRITANIUM, Side::Sell), pau_sell())]),
        };
        store.save_point_prices(&later).expect("later");

        let replaced = PointPrices {
            at: T2,
            published_at: None,
            rows: BTreeMap::from([((PAU, Side::Buy), pau_buy())]),
        };
        store.save_point_prices(&replaced).expect("replaced");

        assert_eq!(
            store.point_prices(0, i64::MAX).expect("read"),
            vec![first, later, replaced, third]
        );
    }

    fn history_day(day: i64, average: i64, volume: u64) -> HistoryDay {
        HistoryDay {
            day,
            average: Money::from_ten_thousandths(average),
            highest: Money::from_ten_thousandths(average),
            lowest: Money::from_ten_thousandths(average),
            volume,
            orders: 1,
        }
    }

    #[test]
    fn retention_drops_counts_the_days_a_new_rule_would_drop() {
        let (_dir, _path, mut store) = open_temp();
        let market = store.history_markets().expect("markets")[0].id;
        for day in 100..=110 {
            store
                .record(market, day, &[(PAU, Side::Sell, pau_sell())])
                .expect("record");
        }
        let rule = Retention::new(1, Some(1)).expect("rule");
        assert_eq!(store.retention_drops(market, rule).expect("drops"), 10);
        assert_eq!(store.history_usage().expect("usage")[0].days, 11);
    }

    #[test]
    fn write_day_rows_writes_each_row_and_returns_the_count() {
        let (_dir, _path, mut store) = open_temp();
        let written = store
            .write_day_rows(
                FORGE_REGION,
                &[
                    (34, history_day(100, 100_000, 30)),
                    (35, history_day(101, 200_000, 40)),
                ],
            )
            .expect("write");
        assert_eq!(written, 2);
        assert_eq!(days_of(&store, 34, FORGE_REGION), [100]);
        assert_eq!(days_of(&store, 35, FORGE_REGION), [101]);
    }

    #[test]
    fn units_sold_adds_up_one_region_between_both_days() {
        let (_dir, _path, mut store) = open_temp();
        let days = [
            history_day(20_455, 100_000, 1_000),
            history_day(20_456, 100_000, 10),
            history_day(20_458, 100_000, 5),
            history_day(20_459, 100_000, 2_000),
        ];
        store
            .save_day_history(34, FORGE_REGION, &days)
            .expect("one type");
        store
            .save_day_history(35, FORGE_REGION, &[history_day(20_459, 100_000, 7)])
            .expect("a type outside the days");
        store
            .save_day_history(34, FORGE_REGION + 1, &[history_day(20_456, 100_000, 99)])
            .expect("another region");

        assert_eq!(
            store
                .units_sold(FORGE_REGION, 20_456, 20_458)
                .expect("the sum"),
            BTreeMap::from([(34, 15)])
        );
    }

    fn long_units_sold(store: &Store, region: u32, first: i64, last: i64) -> BTreeMap<TypeId, u64> {
        let mut stmt = store
            .conn
            .prepare(
                "SELECT type_id, SUM(volume) FROM market_history \
                 WHERE region = ?1 AND day BETWEEN ?2 AND ?3 GROUP BY type_id",
            )
            .expect("long query");
        let rows = stmt
            .query_map(params![i64::from(region), first, last], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .expect("long rows");
        rows.map(|row| {
            let (type_id, units) = row.expect("row");
            (
                TypeId::try_from(type_id).expect("type id"),
                u64::try_from(units).expect("units"),
            )
        })
        .collect()
    }

    #[test]
    fn units_sold_agrees_with_the_long_query_for_short_and_long_ranges() {
        let (_dir, _path, mut store) = open_temp();
        let ranges = [
            (100, 104),
            (100, 130),
            (100, 131),
            (104, 104),
            (104, 100),
            (0, 1_000),
        ];
        let regions = [FORGE_REGION, DOMAIN_REGION, 10_000_032, 10_000_050];
        for region in regions {
            for (first, last) in ranges {
                assert_eq!(
                    store.units_sold(region, first, last).expect("empty"),
                    long_units_sold(&store, region, first, last),
                    "empty table, region {region}, {first}..{last}"
                );
            }
        }

        three_regions(&mut store);
        store
            .add_day_history(FORGE_REGION, &[(36, history_day(102, 100_000, 77))])
            .expect("one region's item");
        store
            .add_day_history(FORGE_REGION, &[(34, history_day(131, 100_000, 5))])
            .expect("beyond the short range");
        for region in regions {
            for (first, last) in ranges {
                assert_eq!(
                    store.units_sold(region, first, last).expect("sum"),
                    long_units_sold(&store, region, first, last),
                    "region {region}, {first}..{last}"
                );
            }
        }
        assert_eq!(
            store.units_sold(DOMAIN_REGION, 100, 104).expect("sum"),
            BTreeMap::from([(34, 150), (35, 150)])
        );
        assert!(
            !store
                .units_sold(DOMAIN_REGION, 100, 104)
                .expect("sum")
                .contains_key(&36),
            "an item only in another region is left out"
        );
        assert!(
            store
                .units_sold(FORGE_REGION, 104, 100)
                .expect("sum")
                .is_empty()
        );
    }

    #[test]
    fn saving_day_history_keeps_older_days_too() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_455, 100_000, 100)])
            .expect("an older day");
        let days = (20_456..=20_486)
            .map(|day| history_day(day, 100_000, 100))
            .collect::<Vec<_>>();

        assert_eq!(
            store
                .save_day_history(34, FORGE_REGION, &days)
                .expect("save"),
            30
        );
        let saved = store.day_history(34, FORGE_REGION).expect("days");
        assert_eq!(saved.len(), 31, "the older day stays");
        assert_eq!(saved.first().map(|day| day.day), Some(20_455));
        assert_eq!(saved.last().map(|day| day.day), Some(20_486));
        assert_eq!(
            store.day_stat(34, FORGE_REGION).expect("stat"),
            Some(DayStat {
                last_day: 20_486,
                units_day: 100,
                middle: Money::from_ten_thousandths(100_000),
                days: 30,
            })
        );
    }

    #[test]
    fn saving_day_history_replaces_one_day_and_keeps_older_days() {
        let (_dir, _path, mut store) = open_temp();
        let first = (20_455..=20_485)
            .map(|day| history_day(day, 100_000, 100))
            .collect::<Vec<_>>();
        store
            .save_day_history(34, FORGE_REGION, &first)
            .expect("first");

        let changed = [
            history_day(20_485, 200_000, 30),
            history_day(20_486, 400_000, 60),
        ];
        assert_eq!(
            store
                .save_day_history(34, FORGE_REGION, &changed)
                .expect("replace"),
            2
        );
        let saved = store.day_history(34, FORGE_REGION).expect("days");
        assert_eq!(saved.len(), 31, "the earlier days stay");
        assert_eq!(saved[0].day, 20_456);
        let replaced = saved
            .iter()
            .find(|day| day.day == 20_485)
            .expect("the replaced day");
        assert_eq!(replaced.average, Money::from_ten_thousandths(200_000));
        assert_eq!(saved.last().map(|day| day.day), Some(20_486));
        assert_eq!(
            store.day_stat(34, FORGE_REGION).expect("stat"),
            Some(DayStat {
                last_day: 20_486,
                units_day: 96,
                middle: Money::from_ten_thousandths(100_000),
                days: 30,
            })
        );
    }

    #[test]
    fn an_empty_day_history_writes_nothing() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("save");

        assert_eq!(
            store
                .save_day_history(34, FORGE_REGION, &[])
                .expect("empty"),
            0
        );
        let saved = store.day_history(34, FORGE_REGION).expect("days");
        assert_eq!(saved.len(), 1, "the earlier day stays");
        assert_eq!(saved[0].day, 20_484);
        assert_eq!(
            store.day_stat(34, FORGE_REGION).expect("stat"),
            Some(DayStat {
                last_day: 20_484,
                units_day: 1,
                middle: Money::from_ten_thousandths(100_000),
                days: 1,
            })
        );
    }

    #[test]
    fn day_history_rows_counts_every_stored_row() {
        let (_dir, _path, mut store) = open_temp();
        assert_eq!(store.day_history_rows().expect("count"), 0);

        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("the Forge");
        store
            .save_day_history(
                35,
                FORGE_REGION,
                &[
                    history_day(20_484, 100_000, 30),
                    history_day(20_485, 100_000, 30),
                ],
            )
            .expect("two days");
        store
            .save_day_history(34, DOMAIN_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("Domain");

        assert_eq!(store.day_history_rows().expect("count"), 4);
    }

    #[test]
    fn an_update_keeps_all_earlier_days_and_takes_the_newer_value() {
        let (_dir, _path, mut store) = open_temp();
        let earlier = (20_000..20_365)
            .map(|day| (TRITANIUM, history_day(day, 100_000, 100)))
            .collect::<Vec<_>>();
        store
            .add_day_history(DOMAIN_REGION, &earlier)
            .expect("the earlier days");
        assert_eq!(store.day_history_rows().expect("rows"), 365);

        let mut newer = (20_365..20_395)
            .map(|day| history_day(day, 200_000, 50))
            .collect::<Vec<_>>();
        newer.push(history_day(20_394, 400_000, 60));

        assert_eq!(
            store
                .save_day_history(TRITANIUM, DOMAIN_REGION, &newer)
                .expect("the newer days"),
            30
        );
        assert_eq!(store.day_history_rows().expect("rows"), 395);
        let saved = store.day_history(TRITANIUM, DOMAIN_REGION).expect("days");
        assert_eq!(saved.len(), 395);
        assert_eq!(saved.first().map(|day| day.day), Some(20_000));
        let last = saved.last().expect("the newest day");
        assert_eq!(last.day, 20_394);
        assert_eq!(last.average, Money::from_ten_thousandths(400_000));
    }

    #[test]
    fn day_stats_holds_every_type() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("34");
        store
            .save_day_history(35, FORGE_REGION, &[history_day(20_484, 50_000, 30)])
            .expect("35");

        let stats = store.day_stats(FORGE_REGION).expect("stats");
        assert_eq!(
            stats.get(&34),
            Some(&DayStat {
                last_day: 20_484,
                units_day: 1,
                middle: Money::from_ten_thousandths(100_000),
                days: 1,
            })
        );
        assert_eq!(
            stats.get(&35),
            Some(&DayStat {
                last_day: 20_484,
                units_day: 1,
                middle: Money::from_ten_thousandths(50_000),
                days: 1,
            })
        );
    }

    #[test]
    fn one_items_history_in_two_regions_is_kept_apart() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("the Forge");
        store
            .save_day_history(34, DOMAIN_REGION, &[history_day(20_484, 50_000, 30)])
            .expect("Domain");

        let forge = store.day_history(34, FORGE_REGION).expect("forge days");
        let domain = store.day_history(34, DOMAIN_REGION).expect("domain days");
        assert_eq!(forge.len(), 1);
        assert_eq!(domain.len(), 1);
        assert_eq!(forge[0].average, Money::from_ten_thousandths(100_000));
        assert_eq!(domain[0].average, Money::from_ten_thousandths(50_000));

        let forge_stat = store.day_stat(34, FORGE_REGION).expect("forge stat");
        let domain_stat = store.day_stat(34, DOMAIN_REGION).expect("domain stat");
        assert_eq!(
            forge_stat.map(|stat| stat.middle),
            Some(Money::from_ten_thousandths(100_000))
        );
        assert_eq!(
            domain_stat.map(|stat| stat.middle),
            Some(Money::from_ten_thousandths(50_000))
        );
        assert_eq!(store.day_stats(FORGE_REGION).expect("forge stats").len(), 1);
        assert_eq!(
            store.day_stats(DOMAIN_REGION).expect("domain stats").len(),
            1
        );
    }

    #[test]
    fn a_stored_type_that_does_not_fit_is_bad_data() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("save");
        store
            .conn
            .execute(
                "UPDATE market_history SET type_id = ?1",
                params![i64::from(u32::MAX) + 1],
            )
            .expect("raw update");

        let err = store.day_stats(FORGE_REGION).expect_err("bad data");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {err:?}");
        };
        assert!(what.contains("market_history"), "{what}");
        assert!(what.contains("type_id"), "{what}");
    }

    #[test]
    fn a_stored_value_of_the_wrong_kind_is_bad_data_naming_the_column() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("save");
        store
            .conn
            .execute("UPDATE market_history SET average = 'x'", [])
            .expect("raw update");

        let err = store.day_history(34, FORGE_REGION).expect_err("bad data");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {err:?}");
        };
        assert!(what.contains("market_history"), "{what}");
        assert!(what.contains("average"), "{what}");
    }

    struct DayHistoryFake {
        replies: Arc<Mutex<VecDeque<HttpResponse>>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl DayHistoryFake {
        fn new(replies: Vec<HttpResponse>) -> (Self, Arc<Mutex<Vec<String>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    replies: Arc::new(Mutex::new(replies.into())),
                    calls: Arc::clone(&calls),
                },
                calls,
            )
        }
    }

    impl Http for DayHistoryFake {
        fn send(&self, request: &HttpRequest) -> std::result::Result<HttpResponse, EsiError> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(request.url.clone());
            self.replies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .ok_or_else(|| EsiError::Network("no answer in the test".to_owned()))
        }
    }

    /// A 200 answer holding `body`.
    fn history_reply(body: &str) -> HttpResponse {
        HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn history_json(average: &str, volume: u64) -> String {
        format!(
            r#"[{{"average":{average},"date":"2026-01-01","highest":{average},"lowest":{average},"order_count":1,"volume":{volume}}}]"#
        )
    }

    #[test]
    fn the_refresh_loop_fetches_and_saves_every_type() {
        let (fake, calls) = DayHistoryFake::new(vec![
            history_reply(&history_json("10.0", 300)),
            history_reply(&history_json("5.0", 150)),
            history_reply(&history_json("10.0", 300)),
        ]);
        let http_dir = tempfile::tempdir().expect("dir");
        let mut layer = Layer::open(http_dir.path(), &fake).expect("open");
        let history = History::forge();

        let (_dir, _path, mut store) = open_temp();
        for type_id in [34, 35] {
            let days = history.fetch(&mut layer, T1, type_id).expect("fetch");
            store
                .save_day_history(type_id, FORGE_REGION, &days)
                .expect("save");
        }
        assert_eq!(store.day_stats(FORGE_REGION).expect("stats").len(), 2);

        // A second fetch of 34 still has the one day; no duplicate row.
        let days = history.fetch(&mut layer, T1, 34).expect("refetch");
        store
            .save_day_history(34, FORGE_REGION, &days)
            .expect("replace");
        assert_eq!(store.day_history(34, FORGE_REGION).expect("days").len(), 1);
        assert_eq!(
            calls.lock().unwrap_or_else(PoisonError::into_inner).len(),
            3
        );
    }

    #[test]
    fn a_zero_day_amount_reads_but_a_negative_one_is_bad_data() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 0, 30)])
            .expect("save");

        let days = store.day_history(34, FORGE_REGION).expect("zero reads");
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].average, Money::ZERO);

        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("save");
        store
            .conn
            .execute_batch(
                "PRAGMA ignore_check_constraints = ON; \
                 UPDATE market_history SET average = -1;",
            )
            .expect("raw update");

        let err = store.day_history(34, FORGE_REGION).expect_err("bad data");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {err:?}");
        };
        assert!(what.contains("average"), "{what}");
    }

    #[test]
    fn adding_a_day_keeps_other_days_and_regions() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_day_history(34, FORGE_REGION, &[history_day(20_484, 100_000, 30)])
            .expect("forge old");
        store
            .save_day_history(34, DOMAIN_REGION, &[history_day(20_484, 50_000, 30)])
            .expect("domain old");
        store
            .save_day_history(35, FORGE_REGION, &[history_day(20_484, 70_000, 30)])
            .expect("other type");

        assert_eq!(
            store
                .add_day_history(FORGE_REGION, &[(34, history_day(20_485, 200_000, 60))])
                .expect("add"),
            1
        );

        let forge = store.day_history(34, FORGE_REGION).expect("forge days");
        assert_eq!(forge.len(), 2);
        assert_eq!(forge[0].day, 20_484);
        assert_eq!(forge[0].average, Money::from_ten_thousandths(100_000));
        assert_eq!(forge[1].day, 20_485);
        assert_eq!(forge[1].average, Money::from_ten_thousandths(200_000));
        assert_eq!(forge[1].volume, 60);
        let domain = store.day_history(34, DOMAIN_REGION).expect("domain days");
        assert_eq!(domain.len(), 1);
        assert_eq!(domain[0].average, Money::from_ten_thousandths(50_000));
        let other = store.day_history(35, FORGE_REGION).expect("other days");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].average, Money::from_ten_thousandths(70_000));
    }

    #[test]
    fn adding_the_same_day_again_replaces_its_values() {
        let (_dir, _path, mut store) = open_temp();
        assert_eq!(
            store
                .add_day_history(FORGE_REGION, &[(34, history_day(20_485, 100_000, 30))])
                .expect("first"),
            1
        );
        assert_eq!(
            store
                .add_day_history(FORGE_REGION, &[(34, history_day(20_485, 200_000, 60))])
                .expect("replace"),
            1
        );

        let days = store.day_history(34, FORGE_REGION).expect("days");
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].day, 20_485);
        assert_eq!(days[0].average, Money::from_ten_thousandths(200_000));
        assert_eq!(days[0].volume, 60);
    }

    #[test]
    fn pruning_removes_only_days_before_the_cut_and_counts_them() {
        let (_dir, _path, mut store) = open_temp();
        store
            .add_day_history(
                FORGE_REGION,
                &[
                    (34, history_day(20_483, 100_000, 30)),
                    (34, history_day(20_484, 100_000, 30)),
                    (34, history_day(20_485, 100_000, 30)),
                ],
            )
            .expect("forge");
        store
            .add_day_history(
                DOMAIN_REGION,
                &[
                    (34, history_day(20_483, 100_000, 30)),
                    (35, history_day(20_485, 100_000, 30)),
                ],
            )
            .expect("domain");

        assert_eq!(
            store
                .prune_day_history(20_485, &BTreeMap::new(), 0..=TypeId::MAX)
                .expect("prune"),
            3
        );

        let forge = store.day_history(34, FORGE_REGION).expect("forge days");
        assert_eq!(forge.len(), 1);
        assert_eq!(forge[0].day, 20_485);
        let domain_34 = store.day_history(34, DOMAIN_REGION).expect("domain 34");
        assert!(domain_34.is_empty());
        let domain_35 = store.day_history(35, DOMAIN_REGION).expect("domain 35");
        assert_eq!(domain_35.len(), 1);
        assert_eq!(domain_35[0].day, 20_485);
    }

    fn days_of(store: &Store, type_id: TypeId, region: u32) -> Vec<i64> {
        store
            .day_history(type_id, region)
            .expect("days")
            .iter()
            .map(|day| day.day)
            .collect()
    }

    /// Items 34 and 35 on days 100 to 104 in The Forge, Domain and Sinq Laison.
    fn three_regions(store: &mut Store) {
        for region in [FORGE_REGION, DOMAIN_REGION, 10_000_032] {
            let rows: Vec<(TypeId, HistoryDay)> = (100..=104)
                .flat_map(|day| [34, 35].map(|id| (id, history_day(day, 100_000, 30))))
                .collect();
            store.add_day_history(region, &rows).expect("rows");
        }
    }

    #[test]
    fn pruning_one_region_leaves_the_others_and_the_items_kept_longer() {
        let (_dir, _path, mut store) = open_temp();
        three_regions(&mut store);
        let longer = BTreeMap::from([
            ((FORGE_REGION, 35), 101),
            // A first day after the cut keeps nothing more.
            ((FORGE_REGION, 34), 104),
            // Another region's item does not count here.
            ((DOMAIN_REGION, 34), 100),
        ]);

        let counted = store
            .days_to_prune(Some(FORGE_REGION), 0, 103, &longer)
            .expect("count");
        assert_eq!(counted, (3, 5), "100, 101 and 102, each once, of five");
        assert_eq!(
            store.days_to_prune(None, 0, 104, &longer).expect("count"),
            (4, 5),
            "a day of several regions counts once"
        );
        let revision = store.revision();
        assert_eq!(
            store
                .days_to_prune(Some(FORGE_REGION), 102, 104, &BTreeMap::new())
                .expect("count"),
            (2, 3),
            "100 and 101 are leaving already"
        );
        assert_eq!(store.revision(), revision, "counting changes nothing");
        assert_eq!(store.day_history_rows().expect("rows"), 30, "none dropped");
        assert_eq!(store.history_span().expect("span"), 5);
        assert_eq!(
            store.regions_with_history().expect("regions"),
            [FORGE_REGION, 10_000_032, DOMAIN_REGION]
        );

        let removed = store
            .prune_region_history(FORGE_REGION, 103, &longer, 0..=TypeId::MAX)
            .expect("prune");

        assert_eq!(store.revision(), revision, "no page shows what left");
        assert_eq!(removed, 4, "34 loses 100 to 102, 35 only 100");
        assert_eq!(days_of(&store, 34, FORGE_REGION), [103, 104]);
        assert_eq!(days_of(&store, 35, FORGE_REGION), [101, 102, 103, 104]);
        assert_eq!(days_of(&store, 34, DOMAIN_REGION).len(), 5);
        assert_eq!(days_of(&store, 34, 10_000_032).len(), 5);
        // Nothing of the earlier list is left for the next prune.
        let removed = store
            .prune_region_history(FORGE_REGION, 103, &BTreeMap::new(), 0..=TypeId::MAX)
            .expect("prune");
        assert_eq!(removed, 2);
    }

    #[test]
    fn pruning_the_other_regions_spares_the_ones_named() {
        let (_dir, _path, mut store) = open_temp();
        three_regions(&mut store);

        let removed = store
            .prune_other_regions(
                &[FORGE_REGION, DOMAIN_REGION],
                104,
                &BTreeMap::new(),
                0..=TypeId::MAX,
            )
            .expect("prune");

        assert_eq!(removed, 8);
        assert_eq!(days_of(&store, 34, 10_000_032), [104]);
        assert_eq!(days_of(&store, 34, FORGE_REGION).len(), 5);
        assert_eq!(days_of(&store, 34, DOMAIN_REGION).len(), 5);
    }

    #[test]
    fn a_forgotten_region_loses_every_day_and_the_rows_count_by_region() {
        let (_dir, _path, mut store) = open_temp();
        three_regions(&mut store);
        assert_eq!(
            store.forget_region_history(DOMAIN_REGION).expect("rows"),
            10
        );
        assert_eq!(
            store.day_rows_by_region(104).expect("rows"),
            BTreeMap::from([(FORGE_REGION, 2), (10_000_032, 2)])
        );
        assert!(store.day_rows_by_region(99).expect("rows").is_empty());
    }

    #[test]
    fn a_prune_in_steps_touches_only_its_items() {
        let (_dir, _path, mut store) = open_temp();
        three_regions(&mut store);
        assert_eq!(store.next_history_type(0).expect("type"), Some(34));
        assert_eq!(store.next_history_type(35).expect("type"), Some(35));
        assert_eq!(store.next_history_type(36).expect("type"), None);
        let removed = store
            .prune_region_history(FORGE_REGION, 104, &BTreeMap::new(), 0..=34)
            .expect("prune");
        assert_eq!(removed, 4);
        assert_eq!(days_of(&store, 34, FORGE_REGION), [104]);
        assert_eq!(days_of(&store, 35, FORGE_REGION).len(), 5);
    }

    #[test]
    fn prunes_in_one_save_go_together_or_not_at_all() {
        let (_dir, _path, mut store) = open_temp();
        three_regions(&mut store);
        let prune = |store: &mut Store| -> Result<u64> {
            let none = BTreeMap::new();
            let one = store.prune_region_history(FORGE_REGION, 103, &none, 0..=TypeId::MAX)?;
            let others = store.prune_other_regions(&[FORGE_REGION], 104, &none, 0..=TypeId::MAX)?;
            Ok(one + others)
        };
        let revision = store.revision();

        let failed = store.in_one_save(|store| {
            prune(store)?;
            Err::<(), _>(StoreError::NotFound)
        });
        assert!(matches!(failed, Ok(Err(StoreError::NotFound))));
        assert_eq!(store.day_history_rows().expect("rows"), 30);

        let removed = store.in_one_save(prune).expect("commit").expect("prune");
        assert_eq!(removed, 6 + 16);
        assert_eq!(store.day_history_rows().expect("rows"), 8);
        assert_eq!(store.revision(), revision, "no page shows what left");
    }

    #[test]
    fn in_one_save_keeps_the_work_error_when_work_rolls_back_itself() {
        let (_dir, _path, mut store) = open_temp();
        let outcome = store
            .in_one_save(|store| -> std::result::Result<(), &'static str> {
                store
                    .conn
                    .execute_batch("ROLLBACK")
                    .expect("the work ends the transaction itself");
                Err("first")
            })
            .expect("the transaction started");
        assert_eq!(outcome, Err("first"));
        store
            .set_setting("test.after_rollback", "saved")
            .expect("the store saves again");
        assert_eq!(
            store
                .setting("test.after_rollback")
                .expect("read")
                .as_deref(),
            Some("saved")
        );
    }

    #[test]
    fn in_one_save_commits_and_rolls_back() {
        let (_dir, _path, mut store) = open_temp();
        let outcome = store
            .in_one_save(|store| -> std::result::Result<(), &'static str> {
                store
                    .set_setting("test.in_one_save", "rolled back")
                    .expect("a write inside the transaction");
                Err("stopped")
            })
            .expect("rolls back");
        assert_eq!(outcome, Err("stopped"));
        assert_eq!(store.setting("test.in_one_save").expect("read"), None);

        let outcome = store
            .in_one_save(|store| -> std::result::Result<(), StoreError> {
                store.set_setting("test.in_one_save", "kept")?;
                Ok(())
            })
            .expect("commits");
        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(
            store.setting("test.in_one_save").expect("read").as_deref(),
            Some("kept")
        );
    }

    #[test]
    fn book_and_day_history_saves_work_inside_one_save_and_roll_back_with_it() {
        let (_dir, _path, mut store) = open_temp();
        let order = Order {
            order_id: 1,
            type_id: TRITANIUM,
            location_id: 60_003_760,
            system_id: 30_000_142,
            is_buy: false,
            price: isk(5),
            volume_remain: 1_000,
            range: Range::Station,
        };
        let day = HistoryDay {
            day: 20_000,
            average: isk(5),
            highest: isk(5),
            lowest: isk(5),
            volume: 700,
            orders: 1,
        };
        let refused = HistoryDay {
            volume: u64::MAX,
            ..day
        };

        let outcome = store
            .in_one_save(|store| -> std::result::Result<(), StoreError> {
                store.save_order_book(FORGE_REGION, TRITANIUM, T1, std::slice::from_ref(&order))?;
                store.save_day_history(TRITANIUM, FORGE_REGION, std::slice::from_ref(&day))?;
                store.save_day_history(PAU, FORGE_REGION, &[refused])?;
                Ok(())
            })
            .expect("the transaction started");
        assert!(matches!(outcome, Err(StoreError::TooLarge)), "{outcome:?}");
        assert_eq!(
            store.order_book(FORGE_REGION, TRITANIUM).expect("read"),
            None
        );
        assert_eq!(
            store.day_history(TRITANIUM, FORGE_REGION).expect("read"),
            Vec::new()
        );

        let outcome = store
            .in_one_save(|store| -> std::result::Result<(), StoreError> {
                store.save_order_book(FORGE_REGION, TRITANIUM, T1, std::slice::from_ref(&order))?;
                store.save_day_history(TRITANIUM, FORGE_REGION, std::slice::from_ref(&day))?;
                Ok(())
            })
            .expect("commits");
        assert!(outcome.is_ok(), "{outcome:?}");
        let book = store
            .order_book(FORGE_REGION, TRITANIUM)
            .expect("read")
            .expect("the book");
        assert_eq!(book.fetched_at, T1);
        assert_eq!(book.orders, vec![order]);
        assert_eq!(
            store.day_history(TRITANIUM, FORGE_REGION).expect("read"),
            vec![day]
        );
    }

    #[test]
    fn noting_outside_saves_raises_revision_and_writes_nothing() {
        let (_dir, path, mut store) = open_temp();
        let other = Store::open(&path, 1_000).expect("second connection").store;
        let before = store.revision();
        let other_version = other.data_version();

        store.note_outside_saves();

        assert_eq!(store.revision(), before + 1);
        assert_eq!(
            other.data_version(),
            other_version,
            "nothing was written to the database"
        );
        store.note_outside_saves();
        assert_eq!(store.revision(), before + 2);
    }

    #[test]
    fn holding_the_data_version_hides_another_connections_commit() {
        let (_dir, path, mut store) = open_temp();
        let mut other = Store::open(&path, 1_000).expect("second connection").store;
        let before = store.data_version();
        store.hold_data_version(true);

        other
            .set_setting("test.held_version", "one")
            .expect("the other connection writes");
        assert_eq!(store.data_version(), before, "held at its starting value");
        store.hold_data_version(false);
        let released = store.data_version();
        assert_ne!(released, before, "released, it follows SQLite's value");

        store.hold_data_version(true);
        other
            .set_setting("test.held_version", "two")
            .expect("the other connection writes again");
        assert_eq!(
            store.data_version(),
            released,
            "held again at the new value"
        );
        store.hold_data_version(false);
        assert_ne!(store.data_version(), released);
    }
}
