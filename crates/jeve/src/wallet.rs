//! Reads jEveAssets' wallet journal and market transactions per character. The profile is opened
//! read-only and never changed; no login column is selected.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mop_core::industry::TypeId;
use mop_core::money::Money;
use rusqlite::{Connection, ErrorCode, OpenFlags, Row};

use crate::JeveError;
use crate::read::ReadOptions;

/// The owners columns this reader needs. Anything else, tokens included, is never selected.
const OWNER_COLUMNS: [&str; 3] = ["accountid", "ownerid", "scopes"];
const JOURNAL_COLUMNS: [&str; 14] = [
    "accountid",
    "refid",
    "date",
    "reftypestring",
    "amount",
    "balance",
    "ownerid1",
    "ownerid2",
    "reason",
    "taxamount",
    "taxreceiverid",
    "contextid",
    "contexttypestring",
    "description",
];
const TRADE_COLUMNS: [&str; 10] = [
    "accountid",
    "transactionid",
    "transactiondatetime",
    "quantity",
    "typeid",
    "price",
    "clientid",
    "stationid",
    "transactiontype",
    "transactionfor",
];

// Only the listed columns are named. The scope check reads the scopes text inside the expression;
// the text itself never leaves the database.
const OWNERS_SQL: &str = "SELECT accountid, ownerid, \
    instr(scopes, 'esi-characters.read_corporation_roles.v1') > 0 FROM owners";
// The amounts are read as text: a float never becomes a number in this app.
const JOURNAL_SQL: &str = "SELECT accountid, refid, date, reftypestring, CAST(amount AS TEXT), \
    CAST(balance AS TEXT), ownerid1, ownerid2, reason, CAST(taxamount AS TEXT), taxreceiverid, \
    contextid, contexttypestring, description FROM journals";
const TRADE_SQL: &str = "SELECT accountid, transactionid, transactiondatetime, quantity, typeid, \
    CAST(price AS TEXT), clientid, stationid, transactiontype, transactionfor FROM transactions";

/// One row of the wallet journal, in the app's fields with ESI's ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletLine {
    pub id: i64,
    /// When the entry was written, Unix seconds.
    pub at: i64,
    pub ref_type: String,
    pub first_party_id: Option<i64>,
    pub second_party_id: Option<i64>,
    pub amount: Option<Money>,
    pub balance: Option<Money>,
    pub reason: Option<String>,
    pub tax: Option<Money>,
    pub tax_receiver_id: Option<i64>,
    pub context_id: Option<i64>,
    pub context_id_type: Option<String>,
    pub description: String,
}

/// One market transaction, in the app's fields with ESI's ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletTrade {
    pub transaction_id: i64,
    /// When the trade happened, Unix seconds.
    pub at: i64,
    pub client_id: i64,
    pub is_buy: bool,
    pub is_personal: bool,
    /// The journal line the trade settles; `-1` when the profile has none.
    pub journal_ref_id: i64,
    pub location_id: i64,
    pub quantity: u32,
    pub type_id: TypeId,
    pub unit_price: Money,
}

/// The wallet of one character: both account rows of the same owner are merged here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterWallet {
    pub character_id: u64,
    pub lines: Vec<WalletLine>,
    pub trades: Vec<WalletTrade>,
}

/// The wallet data of a profile, by character id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JeveWallet {
    pub characters: Vec<CharacterWallet>,
    /// Journal and transaction rows of corporation owners and of account ids the profile does not
    /// list.
    pub skipped_rows: u32,
}

/// Reads the wallet at `path`. The file is opened read-only and never changed.
pub fn read_wallet(path: &Path, options: &ReadOptions) -> Result<JeveWallet, JeveError> {
    std::fs::metadata(path).map_err(|source| JeveError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    open(path, options)
        .and_then(|mut connection| read_all(&mut connection))
        .map_err(|error| classify(path, error))
}

fn open(path: &Path, options: &ReadOptions) -> Result<Connection, JeveError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(options.busy_timeout)?;
    Ok(connection)
}

/// Turns the SQLite failures that mean "not a profile" or "file busy" into their own errors.
fn classify(path: &Path, error: JeveError) -> JeveError {
    if let JeveError::Sqlite(rusqlite::Error::SqliteFailure(failure, _)) = &error {
        if failure.code == ErrorCode::NotADatabase {
            return JeveError::NotJeve {
                path: path.to_path_buf(),
            };
        }
        if matches!(
            failure.code,
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
        ) {
            return JeveError::Busy;
        }
    }
    error
}

/// Reads all three tables inside one read transaction, so they come from the same moment even
/// while jEveAssets is writing the file.
fn read_all(connection: &mut Connection) -> Result<JeveWallet, JeveError> {
    let transaction = connection.transaction()?;
    let wallet = read_tables(&transaction)?;
    transaction.commit()?;
    Ok(wallet)
}

fn read_tables(connection: &Connection) -> Result<JeveWallet, JeveError> {
    let mut reading = Reading::new(read_owners(connection)?);
    if check_layout(connection, "journals", &JOURNAL_COLUMNS, false)? {
        read_journals(connection, &mut reading)?;
    }
    if check_layout(connection, "transactions", &TRADE_COLUMNS, false)? {
        read_trades(connection, &mut reading)?;
    }
    Ok(reading.finish())
}

fn table_columns(connection: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = statement.query_map([], |row| row.get::<_, String>(1))?;
    names.collect()
}

/// Checks a table's columns. A table that is not there is a layout error when `required`, and no
/// rows otherwise. `true` when the table is present and can be read.
fn check_layout(
    connection: &Connection,
    table: &'static str,
    columns: &[&'static str],
    required: bool,
) -> Result<bool, JeveError> {
    let present = table_columns(connection, table)?;
    if present.is_empty() {
        return if required {
            Err(JeveError::Layout {
                table,
                column: None,
            })
        } else {
            Ok(false)
        };
    }
    let missing = columns
        .iter()
        .copied()
        .find(|column| !present.iter().any(|name| name == column));
    match missing {
        Some(column) => Err(JeveError::Layout {
            table,
            column: Some(column),
        }),
        None => Ok(true),
    }
}

/// The character each account id belongs to; `None` marks a corporation owner.
type Owners = BTreeMap<String, Option<u64>>;

struct OwnerRow {
    accountid: Option<String>,
    ownerid: Option<i64>,
    corporation: Option<i64>,
}

impl OwnerRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            accountid: row.get(0)?,
            ownerid: row.get(1)?,
            corporation: row.get(2)?,
        })
    }
}

fn read_owners(connection: &Connection) -> Result<Owners, JeveError> {
    check_layout(connection, "owners", &OWNER_COLUMNS, true)?;
    let mut owners = Owners::new();
    let mut statement = connection.prepare(OWNERS_SQL)?;
    let rows = statement.query_map([], OwnerRow::read)?;
    for row in rows {
        let row = row?;
        let (Some(account), Some(id)) = (row.accountid, row.ownerid) else {
            continue;
        };
        let Some(character_id) = u64::try_from(id).ok() else {
            continue;
        };
        let corporation = row.corporation.is_some_and(|flag| flag > 0);
        owners.insert(account, (!corporation).then_some(character_id));
    }
    Ok(owners)
}

/// The rows read so far, with what is needed to merge repeated rows.
struct Reading {
    owners: Owners,
    characters: BTreeMap<u64, CharacterWallet>,
    seen_lines: BTreeMap<u64, BTreeSet<i64>>,
    seen_trades: BTreeMap<u64, BTreeSet<i64>>,
    skipped_rows: u32,
}

impl Reading {
    fn new(owners: Owners) -> Self {
        Self {
            owners,
            characters: BTreeMap::new(),
            seen_lines: BTreeMap::new(),
            seen_trades: BTreeMap::new(),
            skipped_rows: 0,
        }
    }

    /// The character an account id belongs to. `None` means a corporation or an account the
    /// profile does not list, whose rows are skipped.
    fn owner(&self, account: Option<&str>) -> Option<u64> {
        self.owners.get(account?).copied().flatten()
    }

    fn character(&mut self, character_id: u64) -> &mut CharacterWallet {
        self.characters
            .entry(character_id)
            .or_insert_with(|| CharacterWallet {
                character_id,
                lines: Vec::new(),
                trades: Vec::new(),
            })
    }

    fn finish(self) -> JeveWallet {
        let mut characters: Vec<CharacterWallet> = self.characters.into_values().collect();
        characters.sort_by_key(|character| character.character_id);
        JeveWallet {
            characters,
            skipped_rows: self.skipped_rows,
        }
    }
}

struct JournalRow {
    accountid: Option<String>,
    refid: Option<i64>,
    date: Option<i64>,
    reftypestring: Option<String>,
    amount: Option<String>,
    balance: Option<String>,
    ownerid1: Option<i64>,
    ownerid2: Option<i64>,
    reason: Option<String>,
    taxamount: Option<String>,
    taxreceiverid: Option<i64>,
    contextid: Option<i64>,
    contexttypestring: Option<String>,
    description: Option<String>,
}

impl JournalRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            accountid: row.get(0)?,
            refid: row.get(1)?,
            date: row.get(2)?,
            reftypestring: row.get(3)?,
            amount: row.get(4)?,
            balance: row.get(5)?,
            ownerid1: row.get(6)?,
            ownerid2: row.get(7)?,
            reason: row.get(8)?,
            taxamount: row.get(9)?,
            taxreceiverid: row.get(10)?,
            contextid: row.get(11)?,
            contexttypestring: row.get(12)?,
            description: row.get(13)?,
        })
    }
}

fn read_journals(connection: &Connection, reading: &mut Reading) -> Result<(), JeveError> {
    let mut statement = connection.prepare(JOURNAL_SQL)?;
    let rows = statement.query_map([], JournalRow::read)?;
    for row in rows {
        let row = row?;
        let Some(character_id) = reading.owner(row.accountid.as_deref()) else {
            bump(&mut reading.skipped_rows, "journals")?;
            continue;
        };
        let id = cell(row.refid, "journals", "refid", 0)?;
        if !reading
            .seen_lines
            .entry(character_id)
            .or_default()
            .insert(id)
        {
            continue;
        }
        let ref_type = row
            .reftypestring
            .filter(|text| !text.is_empty())
            .ok_or_else(|| bad_value("journals", "reftypestring", id))?;
        let line = WalletLine {
            id,
            at: cell(row.date, "journals", "date", id)?.div_euclid(1000),
            ref_type,
            first_party_id: row.ownerid1,
            second_party_id: row.ownerid2,
            amount: money(row.amount.as_deref(), "journals", "amount", id)?,
            balance: money(row.balance.as_deref(), "journals", "balance", id)?,
            reason: row.reason,
            tax: money(row.taxamount.as_deref(), "journals", "taxamount", id)?,
            tax_receiver_id: row.taxreceiverid,
            context_id: row.contextid,
            context_id_type: row.contexttypestring,
            description: row.description.unwrap_or_default(),
        };
        reading.character(character_id).lines.push(line);
    }
    Ok(())
}

struct TradeRow {
    accountid: Option<String>,
    transactionid: Option<i64>,
    transactiondatetime: Option<i64>,
    quantity: Option<i64>,
    typeid: Option<i64>,
    price: Option<String>,
    clientid: Option<i64>,
    stationid: Option<i64>,
    transactiontype: Option<String>,
    transactionfor: Option<String>,
}

impl TradeRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            accountid: row.get(0)?,
            transactionid: row.get(1)?,
            transactiondatetime: row.get(2)?,
            quantity: row.get(3)?,
            typeid: row.get(4)?,
            price: row.get(5)?,
            clientid: row.get(6)?,
            stationid: row.get(7)?,
            transactiontype: row.get(8)?,
            transactionfor: row.get(9)?,
        })
    }
}

fn read_trades(connection: &Connection, reading: &mut Reading) -> Result<(), JeveError> {
    let mut statement = connection.prepare(TRADE_SQL)?;
    let rows = statement.query_map([], TradeRow::read)?;
    for row in rows {
        let row = row?;
        let Some(character_id) = reading.owner(row.accountid.as_deref()) else {
            bump(&mut reading.skipped_rows, "transactions")?;
            continue;
        };
        let transaction_id = cell(row.transactionid, "transactions", "transactionid", 0)?;
        if !reading
            .seen_trades
            .entry(character_id)
            .or_default()
            .insert(transaction_id)
        {
            continue;
        }
        let quantity = cell(
            row.quantity
                .and_then(|quantity| u32::try_from(quantity).ok())
                .filter(|quantity| *quantity >= 1),
            "transactions",
            "quantity",
            transaction_id,
        )?;
        let type_id = cell(
            row.typeid
                .and_then(|type_id| TypeId::try_from(type_id).ok()),
            "transactions",
            "typeid",
            transaction_id,
        )?;
        let journal_ref_id = reading
            .characters
            .get(&character_id)
            .map_or(-1, |character| journal_ref(character, transaction_id));
        let trade = WalletTrade {
            transaction_id,
            at: cell(
                row.transactiondatetime,
                "transactions",
                "transactiondatetime",
                transaction_id,
            )?
            .div_euclid(1000),
            client_id: cell(row.clientid, "transactions", "clientid", transaction_id)?,
            is_buy: row.transactiontype.as_deref() == Some("buy"),
            is_personal: row.transactionfor.as_deref() == Some("personal"),
            journal_ref_id,
            location_id: cell(row.stationid, "transactions", "stationid", transaction_id)?,
            quantity,
            type_id,
            unit_price: cell(
                money(
                    row.price.as_deref(),
                    "transactions",
                    "price",
                    transaction_id,
                )?,
                "transactions",
                "price",
                transaction_id,
            )?,
        };
        reading.character(character_id).trades.push(trade);
    }
    Ok(())
}

/// The journal line a transaction settles: the first `market_transaction` line on its context
/// (the smallest id), else the first `market_escrow` line, else `-1`.
fn journal_ref(character: &CharacterWallet, transaction_id: i64) -> i64 {
    let mut market: Option<i64> = None;
    let mut escrow: Option<i64> = None;
    for line in &character.lines {
        if line.context_id != Some(transaction_id) {
            continue;
        }
        let best = match line.ref_type.as_str() {
            "market_transaction" => &mut market,
            "market_escrow" => &mut escrow,
            _ => continue,
        };
        *best = Some(match *best {
            Some(current) => current.min(line.id),
            None => line.id,
        });
    }
    market.or(escrow).unwrap_or(-1)
}

/// Adds one to a row count, failing rather than wrapping when the count no longer fits.
fn bump(counter: &mut u32, table: &'static str) -> Result<(), JeveError> {
    *counter = counter
        .checked_add(1)
        .ok_or(JeveError::TooManyRows { table })?;
    Ok(())
}

fn bad_value(table: &'static str, column: &'static str, item_id: i64) -> JeveError {
    JeveError::BadValue {
        table,
        column,
        item_id,
    }
}

/// A value that must be present; an empty one is a bad value of the row.
fn cell<T>(
    value: Option<T>,
    table: &'static str,
    column: &'static str,
    item_id: i64,
) -> Result<T, JeveError> {
    value.ok_or_else(|| bad_value(table, column, item_id))
}

/// An amount that jEve wrote as a float, read from its text so no float is ever made.
fn money(
    text: Option<&str>,
    table: &'static str,
    column: &'static str,
    item_id: i64,
) -> Result<Option<Money>, JeveError> {
    text.map(|text| {
        Money::parse_decimal_rounded(text).map_err(|_error| bad_value(table, column, item_id))
    })
    .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNERS: &str = "CREATE TABLE owners (accountid TEXT, ownerid INTEGER, scopes TEXT, \
        refreshtoken TEXT);";
    const JOURNALS: &str = "CREATE TABLE journals (accountid TEXT, amount REAL, balance REAL, \
        contextid INTEGER, contexttype TEXT, contexttypestring TEXT, date INTEGER, \
        description TEXT, ownerid1 INTEGER, ownerid2 INTEGER, reason TEXT, refid INTEGER, \
        reftypeid INTEGER, reftypestring TEXT, taxamount REAL, taxreceiverid INTEGER, \
        accountkey INTEGER, UNIQUE(accountid, refid, amount));";
    const TRANSACTIONS: &str = "CREATE TABLE transactions (accountid TEXT, \
        transactiondatetime INTEGER, transactionid INTEGER, quantity INTEGER, typeid INTEGER, \
        price REAL, clientid INTEGER, stationid INTEGER, transactiontype TEXT, \
        transactionfor TEXT, journaltransactionid INTEGER, clienttypeid INTEGER, \
        accountkey INTEGER, UNIQUE(accountid, transactionid, price));";
    const CORPORATION_SCOPE: &str = "esi-characters.read_corporation_roles.v1";

    fn profile(tables: &str, rows: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().expect("temp dir");
        let path = root.path().join("profile.db");
        let connection = Connection::open(&path).expect("create database");
        connection.execute_batch(tables).expect("create tables");
        connection.execute_batch(rows).expect("insert rows");
        (root, path)
    }

    fn read(path: &Path) -> Result<JeveWallet, JeveError> {
        read_wallet(path, &ReadOptions::default())
    }

    #[test]
    fn a_journal_row_maps_to_the_app_fields() {
        let tables = format!("{OWNERS}{JOURNALS}{TRANSACTIONS}");
        let (_root, path) = profile(
            &tables,
            "INSERT INTO owners VALUES ('acc-1', 90000001, '', 'secret');
             INSERT INTO journals (accountid, amount, balance, contextid, contexttype,
                 contexttypestring, date, description, ownerid1, ownerid2, reason, refid,
                 reftypeid, reftypestring, taxamount, taxreceiverid, accountkey)
             VALUES ('acc-1', -1234.5678, 500.0, 42, 'market', 'station', 1732796518000,
                 'broker fee', 90000001, 90000002, 'fee', 23560937953, 0, 'brokers_fee',
                 0.0, 90000003, 0);",
        );

        let wallet = read(&path).expect("read wallet");
        let character = wallet.characters.first().expect("one character");
        assert_eq!(character.character_id, 90000001);
        let line = character.lines.first().expect("one line");
        assert_eq!(line.id, 23_560_937_953);
        assert_eq!(line.at, 1_732_796_518);
        assert_eq!(line.ref_type, "brokers_fee");
        assert_eq!(line.amount, Some(Money::from_ten_thousandths(-12_345_678)));
        assert_eq!(line.balance, Some(Money::from_ten_thousandths(5_000_000)));
        assert_eq!(line.first_party_id, Some(90000001));
        assert_eq!(line.second_party_id, Some(90000002));
        assert_eq!(line.context_id, Some(42));
        assert_eq!(line.context_id_type.as_deref(), Some("station"));
        assert_eq!(line.tax, Some(Money::ZERO));
        assert_eq!(line.tax_receiver_id, Some(90000003));
        assert_eq!(line.reason.as_deref(), Some("fee"));
        assert_eq!(line.description, "broker fee");
        assert_eq!(wallet.skipped_rows, 0);
    }

    #[test]
    fn a_trade_finds_its_market_line_then_its_escrow_line() {
        let tables = format!("{OWNERS}{JOURNALS}{TRANSACTIONS}");
        let (_root, path) = profile(
            &tables,
            "INSERT INTO owners VALUES ('acc-1', 90000001, '', 'secret');
             INSERT INTO journals (accountid, refid, contextid, reftypestring, date)
             VALUES ('acc-1', 111, 6439771315, 'market_transaction', 1732796518000);
             INSERT INTO journals (accountid, refid, contextid, reftypestring, date)
             VALUES ('acc-1', 110, 6439771315, 'market_transaction', 1732796518000);
             INSERT INTO journals (accountid, refid, contextid, reftypestring, date)
             VALUES ('acc-1', 222, 700, 'market_escrow', 1732796518000);
             INSERT INTO journals (accountid, refid, contextid, reftypestring, date)
             VALUES ('acc-1', 223, 700, 'market_escrow', 1732796518000);
             INSERT INTO transactions (accountid, transactiondatetime, transactionid, quantity,
                 typeid, price, clientid, stationid, transactiontype, transactionfor)
             VALUES ('acc-1', 1732796518000, 6439771315, 10, 34, 100.5, 90000002, 60003760,
                 'sell', 'personal');
             INSERT INTO transactions (accountid, transactiondatetime, transactionid, quantity,
                 typeid, price, clientid, stationid, transactiontype, transactionfor)
             VALUES ('acc-1', 1732796518000, 700, 5, 35, 2.0, 90000002, 60003760, 'buy',
                 'corporation');
             INSERT INTO transactions (accountid, transactiondatetime, transactionid, quantity,
                 typeid, price, clientid, stationid, transactiontype, transactionfor)
             VALUES ('acc-1', 1732796518000, 800, 1, 36, 1.0, 90000002, 60003760, 'sell',
                 'personal');",
        );

        let wallet = read(&path).expect("read wallet");
        let character = wallet.characters.first().expect("one character");
        let trade = |id: i64| {
            character
                .trades
                .iter()
                .find(|trade| trade.transaction_id == id)
                .expect("trade")
        };
        let sell = trade(6_439_771_315);
        assert_eq!(sell.journal_ref_id, 110);
        assert!(!sell.is_buy);
        assert!(sell.is_personal);
        assert_eq!(sell.quantity, 10);
        assert_eq!(sell.type_id, 34);
        assert_eq!(sell.unit_price, Money::from_ten_thousandths(1_005_000));
        let buy = trade(700);
        assert_eq!(buy.journal_ref_id, 222);
        assert!(buy.is_buy);
        assert!(!buy.is_personal);
        assert_eq!(trade(800).journal_ref_id, -1);
    }

    #[test]
    fn corporations_and_unknown_accounts_are_skipped_and_accounts_merge() {
        let tables = format!("{OWNERS}{JOURNALS}{TRANSACTIONS}");
        let _root = tempfile::tempdir().expect("temp dir");
        let path = _root.path().join("profile.db");
        let connection = Connection::open(&path).expect("create database");
        connection.execute_batch(&tables).expect("create tables");
        connection
            .execute(
                "INSERT INTO owners VALUES (?1, ?2, ?3, 'secret')",
                rusqlite::params!["corp-1", 90000002, CORPORATION_SCOPE],
            )
            .expect("corporation owner");
        connection
            .execute(
                "INSERT INTO owners VALUES (?1, ?2, '', 'secret')",
                rusqlite::params!["acc-1", 90000001],
            )
            .expect("first account");
        connection
            .execute(
                "INSERT INTO owners VALUES (?1, ?2, '', 'secret')",
                rusqlite::params!["acc-2", 90000001],
            )
            .expect("second account");
        connection
            .execute_batch(
                "INSERT INTO journals (accountid, refid, reftypestring, date)
                 VALUES ('acc-1', 1, 'brokers_fee', 1732796518000);
                 INSERT INTO journals (accountid, refid, reftypestring, date)
                 VALUES ('acc-2', 1, 'brokers_fee', 1732796518000);
                 INSERT INTO journals (accountid, refid, reftypestring, date)
                 VALUES ('corp-1', 2, 'brokers_fee', 1732796518000);
                 INSERT INTO journals (accountid, refid, reftypestring, date)
                 VALUES ('unknown', 3, 'brokers_fee', 1732796518000);
                 INSERT INTO transactions (accountid, transactionid, transactiondatetime, quantity,
                     typeid, price, clientid, stationid, transactiontype, transactionfor)
                 VALUES ('acc-1', 10, 1732796518000, 1, 34, 1.0, 90000003, 60003760, 'sell',
                     'personal');",
            )
            .expect("rows");

        let wallet = read(&path).expect("read wallet");
        assert_eq!(wallet.characters.len(), 1);
        let character = wallet.characters.first().expect("one character");
        assert_eq!(character.character_id, 90000001);
        assert_eq!(character.lines.len(), 1);
        assert_eq!(character.lines.first().expect("line").id, 1);
        assert_eq!(character.trades.len(), 1);
        assert_eq!(wallet.skipped_rows, 2);
    }

    #[test]
    fn an_out_of_range_amount_is_a_bad_value() {
        let tables = format!("{OWNERS}{JOURNALS}{TRANSACTIONS}");
        let (_root, path) = profile(
            &tables,
            "INSERT INTO owners VALUES ('acc-1', 90000001, '', 'secret');
             INSERT INTO journals (accountid, refid, reftypestring, amount, date)
             VALUES ('acc-1', 7, 'brokers_fee', 1e300, 1732796518000);",
        );

        let error = read(&path).expect_err("an amount that does not fit");
        assert!(matches!(
            error,
            JeveError::BadValue {
                table: "journals",
                column: "amount",
                item_id: 7
            }
        ));
    }

    #[test]
    fn a_profile_with_only_owners_has_no_characters() {
        let (_root, path) = profile(OWNERS, "INSERT INTO owners VALUES ('acc-1', 1, '', 'x');");

        let wallet = read(&path).expect("read wallet");
        assert!(wallet.characters.is_empty());
        assert_eq!(wallet.skipped_rows, 0);
    }

    #[test]
    fn a_file_that_is_not_a_database_is_not_jeve() {
        let root = tempfile::tempdir().expect("temp dir");
        let path = root.path().join("notes.db");
        std::fs::write(&path, b"not a database").expect("write file");

        let error = read(&path).expect_err("not a database");
        assert!(matches!(error, JeveError::NotJeve { .. }));
    }

    #[test]
    fn a_table_missing_a_required_column_is_a_layout_error() {
        let tables = format!("{OWNERS}CREATE TABLE journals (accountid TEXT, refid INTEGER);");
        let (_root, path) = profile(&tables, "");

        let error = read(&path).expect_err("a missing column");
        assert!(
            matches!(
                error,
                JeveError::Layout {
                    table: "journals",
                    column: Some("date")
                }
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_trade_read_before_any_journal_row_has_no_journal_line() {
        let tables = format!("{OWNERS}{JOURNALS}{TRANSACTIONS}");
        let (_root, path) = profile(
            &tables,
            "INSERT INTO owners VALUES ('acc-1', 90000001, '', 'secret');
             INSERT INTO transactions (accountid, transactiondatetime, transactionid, quantity,
                 typeid, price, clientid, stationid, transactiontype, transactionfor)
             VALUES ('acc-1', 1732796518000, 900, 1, 34, 1.0, 90000002, 60003760, 'sell',
                 'personal');",
        );

        let wallet = read(&path).expect("read wallet");
        let character = wallet.characters.first().expect("one character");
        let trade = character.trades.first().expect("one trade");
        assert_eq!(trade.journal_ref_id, -1);
    }

    #[test]
    fn reading_leaves_the_profile_bytes_unchanged() {
        let tables = format!("{OWNERS}{JOURNALS}{TRANSACTIONS}");
        let (_root, path) = profile(
            &tables,
            "INSERT INTO owners VALUES ('acc-1', 90000001, '', 'secret');
             INSERT INTO journals (accountid, refid, reftypestring, date)
             VALUES ('acc-1', 1, 'brokers_fee', 1732796518000);",
        );
        let before = std::fs::read(&path).expect("read bytes");

        read(&path).expect("read wallet");

        assert_eq!(std::fs::read(&path).expect("read bytes"), before);
    }
}
