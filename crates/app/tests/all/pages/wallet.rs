use super::*;

use std::sync::Arc;

use crate::ui::on_row;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use eve_means_of_profit::session::{EveAccess, PendingLogin};
use mop_esi::names::{PartyName, PartyNames};
use mop_store::hub_sales::Placement;
use mop_store::wallet::{JournalRow, TransactionRow};
use rusqlite::params;

/// 2026-12-25 20:00 UTC.
pub(super) const W_NOW: i64 = 1_798_228_800;
/// The wallet fetch time: four minutes before the clock.
const W_FETCHED: i64 = W_NOW - 240;
/// 2026-12-25 00:00 UTC, the day of the 24-hour pictures.
const DAY_START: i64 = 1_798_156_800;
/// 2026-12-10 12:00 UTC: inside the 30-day window, outside the 24-hour one.
const EXTRA_AT: i64 = 1_796_904_000;
/// 2026-11-25 12:00 UTC: inside the prior 30-day window.
const PRIOR_AT: i64 = 1_795_608_000;
/// 2024-11-28 12:00 UTC: the oldest kept line, before both windows.
const OLD_AT: i64 = 1_732_795_200;

pub(super) const KESSA: u64 = 2_112_000_011;
pub(super) const TAMO: u64 = 2_112_000_012;
const ORIN: u64 = 2_112_000_013;

pub(super) const JITA: i64 = 60_003_760;
pub(super) const AMAMAKE: i64 = 60_010_001;
const RENS: i64 = 60_010_002;

const TRITANIUM: u32 = 34;
const HOBGOBLIN: u32 = 50_001;
const NANITE: u32 = 50_002;
const CAP_BOOSTER: u32 = 50_003;
const WARRIOR: u32 = 50_004;
const BARRAGE: u32 = 50_005;
const HAMMERHEAD: u32 = 50_006;
const STRONTIUM: u32 = 50_007;
const DAMAGE_CONTROL: u32 = 50_008;

const ITEMS: &[(u32, &str)] = &[
    (HOBGOBLIN, "Hobgoblin II"),
    (NANITE, "Nanite Repair Paste"),
    (CAP_BOOSTER, "Cap Booster 800"),
    (WARRIOR, "Warrior II"),
    (BARRAGE, "Barrage M"),
    (HAMMERHEAD, "Hammerhead II"),
    (STRONTIUM, "Strontium Clathrates"),
    (DAMAGE_CONTROL, "Damage Control II"),
];

const STATIONS: &[(i64, &str)] = &[
    (AMAMAKE, "Amamake VIII - Moon 2 - Amarr Factory Outpost"),
    (RENS, "Rens VI - Moon 8 - Brutor Tribe Treasury"),
];

pub(super) const VARR: i64 = 5_001;
pub(super) const ILSE: i64 = 5_002;
pub(super) const DACE: i64 = 5_003;
pub(super) const NIM: i64 = 5_004;
const ORU: i64 = 5_005;
pub(super) const LYRA: i64 = 5_006;
pub(super) const PELL: i64 = 5_007;
const JORY: i64 = 5_008;
const SCC: i64 = 1_000_012;

const PARTIES: &[(i64, &str)] = &[
    (VARR, "Varr Oksaen"),
    (ILSE, "Ilse Marn"),
    (DACE, "Dace Tolmar"),
    (NIM, "Nim Harkon"),
    (ORU, "Oru Sentek"),
    (LYRA, "Lyra Voss"),
    (PELL, "Pell Arcun"),
    (JORY, "Jory Kess"),
    (SCC, "the SCC"),
];

fn at(hour: i64, minute: i64) -> i64 {
    DAY_START + hour * 3_600 + minute * 60
}

pub(super) fn isk(text: &str) -> Money {
    Money::parse_isk(text).expect("a test amount")
}

pub(super) fn character_id(id: u64) -> i64 {
    i64::try_from(id).expect("a character id that fits")
}

/// The fake login: two characters, the names of the trade parties, and optional jEve folder.
#[derive(Clone)]
pub(super) struct WalletEve {
    characters: Vec<Character>,
    jeve: Option<PathBuf>,
    parties: BTreeMap<i64, String>,
}

impl WalletEve {
    pub(super) fn new(jeve: Option<PathBuf>) -> Self {
        Self {
            characters: vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            jeve,
            parties: PARTIES
                .iter()
                .map(|(id, name)| (*id, (*name).to_owned()))
                .collect(),
        }
    }
}

impl EveAccess for WalletEve {
    fn characters(&self) -> Vec<Character> {
        self.characters.clone()
    }

    fn begin_login(&mut self) -> Result<PendingLogin, String> {
        Err("Logins are not started in these tests.".to_owned())
    }

    fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
        Err(EsiError::Cancelled)
    }

    fn refresh_all(
        &mut self,
        _data: &mut CharacterData,
        _now: i64,
    ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
        Vec::new()
    }

    fn name_structures(
        &mut self,
        _names: &mut StructureNames,
        _ids: &[i64],
        _now: i64,
    ) -> Result<NamingReport, EsiError> {
        Ok(NamingReport {
            asked: 0,
            failed: Vec::new(),
        })
    }

    fn name_parties(&mut self, ids: &BTreeSet<i64>, now: i64) -> Result<PartyNames, EsiError> {
        Ok(ids
            .iter()
            .filter_map(|id| {
                self.parties.get(id).map(|name| {
                    (
                        *id,
                        PartyName {
                            name: Some(name.clone()),
                            checked_at: now,
                        },
                    )
                })
            })
            .collect())
    }

    fn save_character(&mut self, _data: &CharacterData) -> Result<(), EsiError> {
        Ok(())
    }

    fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
        Err(EsiError::UnknownCharacter(character_id))
    }

    fn keychain_warning(&self) -> Option<String> {
        None
    }

    fn jeve_folder(&self) -> Option<PathBuf> {
        self.jeve.clone()
    }
}

/// Adds the items and stations the Wallet pictures name to the test game data.
fn seed_game_data(env: &Env) {
    let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    let group: i64 = db
        .query_row(
            "SELECT group_id FROM groups ORDER BY group_id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("a group in the test game data");
    for (type_id, name) in ITEMS {
        let lower = name.to_lowercase();
        db.execute(
            "INSERT INTO types (type_id, name, name_lower, group_id, published, volume, \
             packaged_volume, portion_size) VALUES (?1, ?2, ?3, ?4, 1, 0, NULL, 1)",
            params![i64::from(*type_id), *name, lower, group],
        )
        .expect("the item is added to the game data");
    }
    for (id, name) in STATIONS {
        db.execute(
            "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
            params![*id, *name, 30_000_142_i64],
        )
        .expect("the station is added to the game data");
    }
}

/// A jEve profile folder holding Orin Vask, whose assets the All characters total counts.
fn seed_jeve(env: &Env) -> PathBuf {
    let folder = env.data.join("jeve");
    fs::create_dir_all(&folder).expect("the jEve folder");
    let db = Connection::open(folder.join("#Default.db")).expect("the jEve profile");
    let sql = format!(
        "CREATE TABLE owners (accountid TEXT, ownerid INTEGER, name TEXT, corp TEXT, show NUMERIC, \
         invalid NUMERIC, assetslastupdate INTEGER, assetsnextupdate INTEGER, scopes TEXT, \
         UNIQUE(accountid));
         CREATE TABLE assets (accountid TEXT, count INTEGER, flagid INTEGER, flagstring TEXT, \
         itemid INTEGER, typeid INTEGER, locationid INTEGER, singleton NUMERIC, rawquantity INTEGER, \
         UNIQUE(accountid, itemid));
         CREATE TABLE blueprints (accountid TEXT, itemid INTEGER, locationid INTEGER, typeid INTEGER, \
         flagid INTEGER, flagstring TEXT, quantity INTEGER, timeefficiency INTEGER, \
         materialefficiency INTEGER, runs NUMERIC, UNIQUE(accountid, itemid));
         INSERT INTO owners (accountid, ownerid, name, show, invalid, assetslastupdate, scopes) \
         VALUES ('j4', {ORIN}, 'Orin Vask', 1, 0, 700000000, 'esi-assets.read_assets.v1');"
    );
    db.execute_batch(&sql).expect("the jEve profile builds");
    drop(db);
    folder
}

/// One character's saved login data with only a wallet fetched four minutes before the clock.
fn wallet_data(id: u64, balance: &str) -> CharacterData {
    CharacterData {
        character_id: id,
        assets: None,
        orders: None,
        jobs: None,
        wallet: Some(Fetched {
            data: isk(balance),
            fetched_at: W_FETCHED,
            last_modified: None,
            expires: None,
        }),
        contracts: None,
    }
}

fn journal(
    id: i64,
    at: i64,
    ref_type: &str,
    amount: Option<&str>,
    balance: Option<&str>,
    description: &str,
) -> JournalRow {
    JournalRow {
        id,
        at,
        ref_type: ref_type.to_owned(),
        ref_id: None,
        first_party_id: None,
        second_party_id: None,
        amount: amount.map(isk),
        balance: balance.map(isk),
        reason: None,
        tax: None,
        tax_receiver_id: None,
        context_id: None,
        context_id_type: None,
        description: description.to_owned(),
    }
}

fn market_line(j: JournalRow, trade_id: i64) -> JournalRow {
    JournalRow {
        context_id: Some(trade_id),
        context_id_type: Some("market_transaction_id".to_owned()),
        ..j
    }
}

fn taxed(j: JournalRow, second: i64) -> JournalRow {
    JournalRow {
        second_party_id: Some(second),
        ..j
    }
}

fn own_transfer(id: i64, at: i64, amount: &str, first: u64, second: u64) -> JournalRow {
    JournalRow {
        first_party_id: Some(character_id(first)),
        second_party_id: Some(character_id(second)),
        ..journal(id, at, "player_donation", Some(amount), None, "")
    }
}

#[expect(clippy::too_many_arguments, reason = "one market trade row")]
fn trade(
    transaction_id: i64,
    at: i64,
    client_id: i64,
    is_buy: bool,
    journal_ref_id: i64,
    location_id: i64,
    quantity: u32,
    type_id: u32,
    unit_price: &str,
) -> TransactionRow {
    TransactionRow {
        transaction_id,
        at,
        client_id,
        is_buy,
        is_personal: true,
        journal_ref_id,
        location_id,
        quantity,
        type_id,
        unit_price: isk(unit_price),
    }
}

#[expect(clippy::too_many_lines, reason = "one fixed wallet data set")]
fn kessa_rows(old_anchor: bool) -> (Vec<JournalRow>, Vec<TransactionRow>, Vec<Placement>) {
    let sale = |id, at, amount: &str, balance: &str, trade_id| {
        market_line(
            journal(
                id,
                at,
                "market_transaction",
                Some(amount),
                Some(balance),
                "",
            ),
            trade_id,
        )
    };
    let buy = |id, at, amount: &str, balance: &str, trade_id| {
        market_line(
            journal(id, at, "market_escrow", Some(amount), Some(balance), ""),
            trade_id,
        )
    };
    let tax = |id, at, amount: &str, balance: &str| {
        taxed(
            journal(id, at, "transaction_tax", Some(amount), Some(balance), ""),
            SCC,
        )
    };
    let mut rows = vec![
        journal(
            1017,
            at(19, 33),
            "brokers_fee",
            Some("-58,806.00"),
            Some("1,412,806,551.27"),
            "",
        ),
        tax(1016, at(19, 31), "-183,496.50", "1,412,865,357.27"),
        sale(1015, at(19, 31), "5,445,000.00", "1,413,048,853.77", 7001),
        tax(1014, at(18, 52), "-43,001.20", "1,407,603,853.77"),
        sale(1013, at(18, 52), "1,276,000.00", "1,407,646,854.97", 7002),
        tax(1012, at(17, 8), "-28,975.26", "1,406,370,854.97"),
        sale(1011, at(17, 8), "859,800.00", "1,406,399,830.23", 7003),
        journal(
            1010,
            at(15, 41),
            "contract_reward",
            Some("-5,220,000.00"),
            Some("1,405,540,030.23"),
            "Reward, Jita to Amamake",
        ),
        buy(1009, at(15, 20), "-703,998.00", "1,410,760,030.23", 7005),
        tax(1008, at(13, 57), "-109,188.00", "1,411,464,028.23"),
        sale(1007, at(13, 57), "3,240,000.00", "1,411,573,216.23", 7006),
        tax(1006, at(11, 2), "-39,766.00", "1,408,333,216.23"),
        sale(1005, at(11, 2), "1,180,000.00", "1,408,372,982.23", 7008),
        tax(1004, at(9, 36), "-23,253.00", "1,407,192,982.23"),
        sale(1003, at(9, 36), "690,000.00", "1,407,216,235.23", 7009),
        tax(1002, at(1, 44), "-110,097.90", "1,406,526,235.23"),
        sale(1001, at(1, 44), "3,267,000.00", "1,406,636,333.13", 7011),
    ];
    rows.extend([
        journal(
            1018,
            EXTRA_AT,
            "market_transaction",
            Some("796,646,318.40"),
            None,
            "Market sales",
        ),
        market_line(
            journal(
                1020,
                EXTRA_AT,
                "market_escrow",
                Some("-701,714,332.50"),
                None,
                "Market purchase",
            ),
            7201,
        ),
        journal(
            1021,
            EXTRA_AT,
            "brokers_fee",
            Some("-9,782,400.18"),
            None,
            "Market order",
        ),
        taxed(
            journal(
                1022,
                EXTRA_AT,
                "transaction_tax",
                Some("-26,846,980.93"),
                None,
                "Sales tax",
            ),
            SCC,
        ),
        journal(
            1023,
            EXTRA_AT,
            "contract_reward",
            Some("-13,200,000.00"),
            None,
            "Courier reward",
        ),
        journal(
            1024,
            EXTRA_AT,
            "market_escrow",
            Some("-4,180,200.00"),
            None,
            "Buy order escrow",
        ),
        journal(
            1025,
            EXTRA_AT,
            "industry_job_tax",
            Some("-6,204,115.00"),
            None,
            "Industry job tax",
        ),
        own_transfer(1026, EXTRA_AT, "-150,000,000.00", KESSA, TAMO),
        journal(
            1027,
            EXTRA_AT,
            "insurance",
            Some("-1,250,000.00"),
            None,
            "Insurance",
        ),
    ]);
    rows.extend([
        journal(
            1030,
            PRIOR_AT,
            "market_transaction",
            Some("731,208,400.00"),
            None,
            "Market sales",
        ),
        journal(
            1031,
            PRIOR_AT,
            "market_transaction",
            Some("-688,410,500.00"),
            None,
            "Market purchase",
        ),
        journal(
            1032,
            PRIOR_AT,
            "brokers_fee",
            Some("-10,672,180.40"),
            None,
            "Market order",
        ),
        taxed(
            journal(
                1033,
                PRIOR_AT,
                "transaction_tax",
                Some("-24,641,723.08"),
                None,
                "Sales tax",
            ),
            SCC,
        ),
        journal(
            1034,
            PRIOR_AT,
            "contract_reward",
            Some("-15,100,000.00"),
            None,
            "Courier reward",
        ),
        journal(
            1035,
            PRIOR_AT,
            "market_escrow",
            Some("2,650,000.00"),
            None,
            "Buy order escrow",
        ),
        journal(
            1036,
            PRIOR_AT,
            "insurance",
            Some("-600,000.00"),
            None,
            "Insurance",
        ),
    ]);
    if old_anchor {
        rows.push(journal(
            1040,
            OLD_AT,
            "insurance",
            None,
            None,
            "Earlier history",
        ));
    }
    let trades = vec![
        trade(
            7001,
            at(19, 31),
            VARR,
            false,
            1015,
            AMAMAKE,
            5,
            HOBGOBLIN,
            "1,089,000.00",
        ),
        trade(
            7002,
            at(18, 52),
            ILSE,
            false,
            1013,
            AMAMAKE,
            40,
            NANITE,
            "31,900.00",
        ),
        trade(
            7003,
            at(17, 8),
            DACE,
            false,
            1011,
            AMAMAKE,
            20,
            CAP_BOOSTER,
            "42,990.00",
        ),
        trade(
            7005,
            at(15, 20),
            ORU,
            true,
            1009,
            JITA,
            1_800,
            BARRAGE,
            "391.11",
        ),
        trade(
            7006,
            at(13, 57),
            VARR,
            false,
            1007,
            AMAMAKE,
            2,
            HAMMERHEAD,
            "1,620,000.00",
        ),
        trade(
            7008,
            at(11, 2),
            PELL,
            false,
            1005,
            AMAMAKE,
            400,
            STRONTIUM,
            "2,950.00",
        ),
        trade(
            7009,
            at(9, 36),
            JORY,
            false,
            1003,
            AMAMAKE,
            1,
            DAMAGE_CONTROL,
            "690,000.00",
        ),
        trade(
            7011,
            at(1, 44),
            ILSE,
            false,
            1001,
            AMAMAKE,
            3,
            HOBGOBLIN,
            "1,089,000.00",
        ),
        trade(
            7201,
            EXTRA_AT,
            VARR,
            true,
            1020,
            AMAMAKE,
            10,
            TRITANIUM,
            "70,171,433.25",
        ),
    ];
    let placements = vec![Placement {
        order_id: 1,
        location_id: AMAMAKE,
        issued: at(19, 33),
    }];
    (rows, trades, placements)
}

#[expect(clippy::too_many_lines, reason = "one fixed wallet data set")]
fn tamo_rows(old_anchor: bool) -> (Vec<JournalRow>, Vec<TransactionRow>, Vec<Placement>) {
    let sale = |id, at, amount: &str, balance: &str, trade_id| {
        market_line(
            journal(
                id,
                at,
                "market_transaction",
                Some(amount),
                Some(balance),
                "",
            ),
            trade_id,
        )
    };
    let buy = |id, at, amount: &str, balance: &str, trade_id| {
        market_line(
            journal(id, at, "market_escrow", Some(amount), Some(balance), ""),
            trade_id,
        )
    };
    let mut rows = vec![
        taxed(
            journal(
                2004,
                at(16, 44),
                "transaction_tax",
                Some("-88,294.00"),
                Some("428,190,344.60"),
                "",
            ),
            SCC,
        ),
        sale(2003, at(16, 44), "2,620,000.00", "428,278,638.60", 7004),
        buy(2002, at(12, 15), "-6,444,000.00", "425,658,638.60", 7007),
        buy(2001, at(8, 11), "-45,740,000.00", "432,102,638.60", 7010),
    ];
    rows.extend([
        journal(
            2018,
            EXTRA_AT,
            "market_transaction",
            Some("304,298,540.00"),
            None,
            "Market sales",
        ),
        market_line(
            journal(
                2019,
                EXTRA_AT,
                "market_escrow",
                Some("-195,922,900.00"),
                None,
                "Market purchase",
            ),
            7202,
        ),
        journal(
            2020,
            EXTRA_AT,
            "brokers_fee",
            Some("-3,612,440.50"),
            None,
            "Market order",
        ),
        taxed(
            journal(
                2021,
                EXTRA_AT,
                "transaction_tax",
                Some("-10,254,860.80"),
                None,
                "Sales tax",
            ),
            SCC,
        ),
        journal(
            2022,
            EXTRA_AT,
            "bounty_prizes",
            Some("24,318,400.00"),
            None,
            "Bounty",
        ),
        own_transfer(2023, EXTRA_AT, "150,000,000.00", KESSA, TAMO),
        journal(
            2024,
            EXTRA_AT,
            "insurance",
            Some("-350,000.00"),
            None,
            "Insurance",
        ),
    ]);
    rows.extend([
        journal(
            2030,
            PRIOR_AT,
            "market_transaction",
            Some("256,131,810.00"),
            None,
            "Market sales",
        ),
        journal(
            2031,
            PRIOR_AT,
            "bounty_prizes",
            Some("31,077,250.00"),
            None,
            "Bounty",
        ),
        journal(
            2032,
            PRIOR_AT,
            "market_transaction",
            Some("-233,253,580.00"),
            None,
            "Market purchase",
        ),
        journal(
            2033,
            PRIOR_AT,
            "brokers_fee",
            Some("-4,233,129.80"),
            None,
            "Market order",
        ),
        taxed(
            journal(
                2034,
                PRIOR_AT,
                "transaction_tax",
                Some("-8,631,642.00"),
                None,
                "Sales tax",
            ),
            SCC,
        ),
        journal(
            2035,
            PRIOR_AT,
            "insurance",
            Some("-300,000.00"),
            None,
            "Insurance",
        ),
    ]);
    if old_anchor {
        rows.push(journal(
            2040,
            OLD_AT,
            "insurance",
            None,
            None,
            "Earlier history",
        ));
    }
    let trades = vec![
        trade(
            7004,
            at(16, 44),
            NIM,
            false,
            2003,
            RENS,
            10,
            WARRIOR,
            "262,000.00",
        ),
        trade(
            7007,
            at(12, 15),
            LYRA,
            true,
            2002,
            JITA,
            300,
            NANITE,
            "21,480.00",
        ),
        trade(
            7010,
            at(8, 11),
            LYRA,
            true,
            2001,
            JITA,
            200,
            WARRIOR,
            "228,700.00",
        ),
        trade(
            7202,
            EXTRA_AT,
            LYRA,
            true,
            2019,
            JITA,
            100,
            TRITANIUM,
            "1,959,229.00",
        ),
    ];
    (rows, trades, Vec::new())
}

fn price_row(price: &str) -> SummaryRow {
    let price = isk(price);
    SummaryRow {
        min: price,
        max: price,
        weighted_average: price,
        median: price,
        five_percent: price,
        volume: 1_000,
        orders: 4,
    }
}

pub(super) fn add_hub(store: &mut Store, name: &str, station: i64) {
    let id = store.add_hub(name).expect("the hub is saved");
    let mut hub = store.hub(id).expect("the hub reads");
    hub.from_station = JITA;
    hub.to_station = station;
    store.save_hub(&hub).expect("the hub saves");
}

fn seed_store(env: &Env, old_anchor: bool, imported: bool, jeve: &Path) {
    let mut store = Store::open(&env.data.join("user.sqlite"), W_NOW)
        .expect("the store opens")
        .store;
    add_hub(&mut store, "Amamake", AMAMAKE);
    add_hub(&mut store, "Rens", RENS);
    let (kessa_journal, kessa_trades, kessa_placements) = kessa_rows(old_anchor);
    store
        .save_journal(KESSA, W_NOW, &kessa_journal)
        .expect("Kessa's journal saves");
    store
        .save_transactions(KESSA, W_NOW, &kessa_trades)
        .expect("Kessa's transactions save");
    store
        .record_placements(KESSA, &kessa_placements)
        .expect("Kessa's placements save");
    let (tamo_journal, tamo_trades, _tamo_placements) = tamo_rows(old_anchor);
    store
        .save_journal(TAMO, W_NOW, &tamo_journal)
        .expect("Tamo's journal saves");
    store
        .save_transactions(TAMO, W_NOW, &tamo_trades)
        .expect("Tamo's transactions save");
    for (id, units) in [
        (KESSA, 3_601_373_540_u64),
        (TAMO, 1_222_921_000_u64),
        (ORIN, 554_463_000_u64),
    ] {
        store
            .add_record(&Record {
                character: CharacterKey::Id(id),
                at: W_NOW,
                snapshot: Snapshot::Seen(Holdings {
                    wallet: None,
                    assets: Some(BTreeMap::from([(TRITANIUM, units)])),
                    sell_orders: None,
                    buy_escrow: None,
                    jobs_output: None,
                    contracts: None,
                }),
            })
            .expect("the net worth point is written");
    }
    store
        .save_point_prices(&PointPrices {
            at: W_NOW,
            published_at: Some(W_NOW - 60),
            rows: BTreeMap::from([((TRITANIUM, Side::Sell), price_row("1.00"))]),
        })
        .expect("the price copy is saved");
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(W_NOW);
    store.save_settings(&settings).expect("settings are saved");
    if imported {
        let file = jeve.join("#Default.db");
        let metadata = fs::metadata(&file).expect("the jEve file metadata");
        let modified = metadata
            .modified()
            .expect("the jEve file time")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos();
        let text = format!("{} {} {}", metadata.len(), modified, file.display());
        store
            .set_setting("jeve.wallet_imported", &text)
            .expect("the imported jEve file is saved");
    }
}

/// The fixed Wallet data set: game data, two login characters, Orin in jEve's profile, the kept
/// wallet rows and the net worth point that gives the setup card its asset values.
fn wallet_env(old_anchor: bool, imported: bool) -> (Env, PathBuf) {
    let env = env();
    seed_game_data(&env);
    let jeve = seed_jeve(&env);
    saved::save_character(
        &env.data.join("esi"),
        &wallet_data(KESSA, "1,412,806,551.27"),
    )
    .expect("Kessa's login data is saved");
    saved::save_character(&env.data.join("esi"), &wallet_data(TAMO, "428,190,344.60"))
        .expect("Tamo's login data is saved");
    seed_store(&env, old_anchor, imported, &jeve);
    (env, jeve)
}

fn wallet_start(env: &Env, jeve: Option<PathBuf>) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| W_NOW),
        eve: Box::new(WalletEve::new(jeve)),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 720.0))
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| {
            let mut app = App::new(&cc.egui_ctx, config).expect("the app starts");
            crate::ui::wait_for_worker(app.shared_mut());
            app
        });
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness
}

fn open_wallet(harness: &mut Harness<'_, App>, ready: &str) {
    loaded(harness);
    rail(harness, "Wallet");
    until(harness, "the wallet history", |h| shown(h, ready));
    harness.run_steps(2);
}

fn click_tab(harness: &mut Harness<'_, App>, tab: &str) {
    harness.get_by_label(tab).click();
    harness.run_steps(3);
}

fn choose_period(harness: &mut Harness<'_, App>, label: &str) {
    harness.get_by_label("Period 30 days").click();
    harness.run_steps(2);
    harness.get_by_label(label).click();
    harness.run_steps(3);
    assert!(shown(harness, &format!("Period {label}")));
}

pub(super) fn count(harness: &Harness<'_, App>, label: &str) -> usize {
    harness.query_all_by_label(label).count()
}

fn assert_all_shown(harness: &Harness<'_, App>, texts: &[&str]) {
    for text in texts {
        assert!(shown(harness, text), "{text:?} is shown");
    }
}

fn assert_footer(harness: &Harness<'_, App>, pairs: &[(&str, &str)]) {
    for (label, value) in pairs {
        assert!(shown(harness, label), "the footer label {label:?} shows");
        assert_eq!(
            count(harness, value),
            1,
            "the footer value {value:?} shows once"
        );
    }
}

/// Every text the last frame painted, including text drawn without a widget label.
fn drawn_texts(harness: &Harness<'_, App>) -> Vec<String> {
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

/// The six ledger amounts of each kind, in the picture's order.
const LEDGER_ROWS: &[(&str, &[&str])] = &[
    (
        "Sales",
        &["+1,119,522,658.40", "+987,340,210.00", "+132,182,448.40"],
    ),
    (
        "Bounties",
        &["+24,318,400.00", "+31,077,250.00", "−6,758,850.00"],
    ),
    (
        "Purchases",
        &["−950,525,230.50", "−921,664,080.00", "−28,861,150.50"],
    ),
    (
        "Broker and relist",
        &["−13,453,646.68", "−14,905,310.20", "+1,451,663.52"],
    ),
    (
        "Sales tax",
        &["−37,727,913.59", "−33,273,365.08", "−4,454,548.51"],
    ),
    (
        "Courier contracts",
        &["−18,420,000.00", "−15,100,000.00", "−3,320,000.00"],
    ),
    (
        "Buy escrow",
        &["−4,180,200.00", "+2,650,000.00", "−6,830,200.00"],
    ),
    ("Industry jobs", &["−6,204,115.00"]),
    ("Own transfers", &[]),
    ("Other", &["−1,600,000.00", "−900,000.00", "−700,000.00"]),
];

/// Kessa's ledger amounts alone, in the picture's order.
const KESSA_ROWS: &[(&str, &[&str])] = &[
    (
        "Sales",
        &["+812,604,118.40", "+731,208,400.00", "+81,395,718.40"],
    ),
    ("Bounties", &[]),
    (
        "Purchases",
        &["−702,418,330.50", "−688,410,500.00", "−14,007,830.50"],
    ),
    (
        "Broker and relist",
        &["−9,841,206.18", "−10,672,180.40", "+830,974.22"],
    ),
    (
        "Sales tax",
        &["−27,384,758.79", "−24,641,723.08", "−2,743,035.71"],
    ),
    (
        "Courier contracts",
        &["−18,420,000.00", "−15,100,000.00", "−3,320,000.00"],
    ),
    (
        "Buy escrow",
        &["−4,180,200.00", "+2,650,000.00", "−6,830,200.00"],
    ),
    ("Industry jobs", &["−6,204,115.00"]),
    ("Own transfers", &["−150,000,000.00", "−150,000,000.00"]),
    ("Other", &["−1,250,000.00", "−600,000.00", "−650,000.00"]),
];

const TRADES_ROWS: [(&str, [&str; 8]); 11] = [
    (
        "2026-12-25 19:31",
        [
            "Hobgoblin II",
            "Sold",
            "5",
            "1,089,000.00",
            "+5,445,000.00",
            "Varr Oksaen",
            "Amamake",
            "Kessa Dorn",
        ],
    ),
    (
        "2026-12-25 18:52",
        [
            "Nanite Repair Paste",
            "Sold",
            "40",
            "31,900.00",
            "+1,276,000.00",
            "Ilse Marn",
            "Amamake",
            "Kessa Dorn",
        ],
    ),
    (
        "2026-12-25 17:08",
        [
            "Cap Booster 800",
            "Sold",
            "20",
            "42,990.00",
            "+859,800.00",
            "Dace Tolmar",
            "Amamake",
            "Kessa Dorn",
        ],
    ),
    (
        "2026-12-25 16:44",
        [
            "Warrior II",
            "Sold",
            "10",
            "262,000.00",
            "+2,620,000.00",
            "Nim Harkon",
            "Rens",
            "Tamo Rhul",
        ],
    ),
    (
        "2026-12-25 15:20",
        [
            "Barrage M",
            "Bought",
            "1,800",
            "391.11",
            "−703,998.00",
            "Oru Sentek",
            "Jita 4-4",
            "Kessa Dorn",
        ],
    ),
    (
        "2026-12-25 12:15",
        [
            "Nanite Repair Paste",
            "Bought",
            "300",
            "21,480.00",
            "−6,444,000.00",
            "Lyra Voss",
            "Jita 4-4",
            "Tamo Rhul",
        ],
    ),
    (
        "2026-12-25 11:02",
        [
            "Strontium Clathrates",
            "Sold",
            "400",
            "2,950.00",
            "+1,180,000.00",
            "Pell Arcun",
            "Amamake",
            "Kessa Dorn",
        ],
    ),
    (
        "2026-12-25 09:36",
        [
            "Damage Control II",
            "Sold",
            "1",
            "690,000.00",
            "+690,000.00",
            "Jory Kess",
            "Amamake",
            "Kessa Dorn",
        ],
    ),
    (
        "2026-12-25 08:11",
        [
            "Warrior II",
            "Bought",
            "200",
            "228,700.00",
            "−45,740,000.00",
            "Lyra Voss",
            "Jita 4-4",
            "Tamo Rhul",
        ],
    ),
    (
        "2026-12-25 01:44",
        [
            "Hobgoblin II",
            "Sold",
            "3",
            "1,089,000.00",
            "+3,267,000.00",
            "Ilse Marn",
            "Amamake",
            "Kessa Dorn",
        ],
    ),
    (
        "2026-12-25 13:57",
        [
            "Hammerhead II",
            "Sold",
            "2",
            "1,620,000.00",
            "+3,240,000.00",
            "Varr Oksaen",
            "Amamake",
            "Kessa Dorn",
        ],
    ),
];

#[test]
fn ledger_picture_shows_the_thirty_day_sums() {
    let (env, jeve) = wallet_env(true, true);
    let mut harness = wallet_start(&env, Some(jeve));
    open_wallet(&mut harness, "+111,729,952.63");

    assert_all_shown(
        &harness,
        &[
            "All characters",
            "since 2024-11-28",
            "Updated 4 min ago",
            "Balance",
            "1.84B",
            "Assets at Forge sell 5%",
            "5.38B",
            "Characters All",
            "Period 30 days",
            "Ledger",
            "Transactions",
            "Journal",
            "Type",
            "Entries",
            "30 days",
            "Prior 30 days",
            "Change",
        ],
    );
    for (kind, amounts) in LEDGER_ROWS {
        assert!(shown(&harness, kind), "the {kind} row shows");
        for amount in *amounts {
            assert!(
                on_row(&harness, kind, &[amount]),
                "{amount} is on the {kind} row"
            );
        }
    }
    for amount in ["+111,729,952.63", "+35,224,704.72", "+76,505,247.91"] {
        assert!(
            on_row(&harness, "Net change", &[amount]),
            "{amount} is on the net change row"
        );
    }
    assert_eq!(count(&harness, "Net change"), 2, "the row and the footer");
    assert_footer(
        &harness,
        &[
            ("Net change", "111.7M"),
            ("Net/day", "3.7M"),
            ("Fees and tax", "51.2M"),
            ("Of sales", "4.6%"),
        ],
    );
    crate::ui::snapshot(&mut harness, "wallet-ledger");
}

#[test]
fn transactions_picture_shows_the_day_trades() {
    let (env, jeve) = wallet_env(true, true);
    let mut harness = wallet_start(&env, Some(jeve));
    open_wallet(&mut harness, "+111,729,952.63");
    choose_period(&mut harness, "24 hours");
    assert_all_shown(
        &harness,
        &[
            "All characters",
            "since 2024-11-28",
            "Updated 4 min ago",
            "Balance",
            "1.84B",
            "Assets at Forge sell 5%",
            "5.38B",
            "Characters All",
            "Period 24 hours",
        ],
    );
    click_tab(&mut harness, "Transactions");

    assert_all_shown(
        &harness,
        &[
            "All 11",
            "Sold 8",
            "Bought 3",
            "Date",
            "Item",
            "Side",
            "Qty",
            "Price",
            "Total",
            "Client",
            "Station",
            "Character",
        ],
    );
    for (date, cells) in TRADES_ROWS {
        assert!(
            on_row(&harness, date, &cells),
            "the {date} trade shows its cells"
        );
    }
    assert_footer(&harness, &[("Sold", "18.6M"), ("Bought", "52.9M")]);
    crate::ui::snapshot(&mut harness, "wallet-transactions");
}

const JOURNAL_LINES: [(&str, &[&str]); 13] = [
    (
        "Order at Amamake",
        &[
            "2026-12-25 19:33",
            "Broker fee",
            "−58,806.00",
            "1,412,806,551.27",
            "Kessa Dorn",
        ],
    ),
    (
        "1,412,865,357.27",
        &[
            "2026-12-25 19:31",
            "Sales tax",
            "−183,496.50",
            "Kessa Dorn",
            "Paid to the SCC",
        ],
    ),
    (
        "5 Hobgoblin II to Varr Oksaen",
        &[
            "2026-12-25 19:31",
            "Sale",
            "+5,445,000.00",
            "1,413,048,853.77",
            "Kessa Dorn",
        ],
    ),
    (
        "1,407,603,853.77",
        &[
            "2026-12-25 18:52",
            "Sales tax",
            "−43,001.20",
            "Kessa Dorn",
            "Paid to the SCC",
        ],
    ),
    (
        "40 Nanite Repair Paste to Ilse Marn",
        &[
            "2026-12-25 18:52",
            "Sale",
            "+1,276,000.00",
            "1,407,646,854.97",
            "Kessa Dorn",
        ],
    ),
    (
        "1,406,370,854.97",
        &[
            "2026-12-25 17:08",
            "Sales tax",
            "−28,975.26",
            "Kessa Dorn",
            "Paid to the SCC",
        ],
    ),
    (
        "20 Cap Booster 800 to Dace Tolmar",
        &[
            "2026-12-25 17:08",
            "Sale",
            "+859,800.00",
            "1,406,399,830.23",
            "Kessa Dorn",
        ],
    ),
    (
        "428,190,344.60",
        &[
            "2026-12-25 16:44",
            "Sales tax",
            "−88,294.00",
            "Tamo Rhul",
            "Paid to the SCC",
        ],
    ),
    (
        "10 Warrior II to Nim Harkon",
        &[
            "2026-12-25 16:44",
            "Sale",
            "+2,620,000.00",
            "428,278,638.60",
            "Tamo Rhul",
        ],
    ),
    (
        "Reward, Jita to Amamake",
        &[
            "2026-12-25 15:41",
            "Courier contract",
            "−5,220,000.00",
            "1,405,540,030.23",
            "Kessa Dorn",
        ],
    ),
    (
        "1,800 Barrage M from Oru Sentek",
        &[
            "2026-12-25 15:20",
            "Purchase",
            "−703,998.00",
            "1,410,760,030.23",
            "Kessa Dorn",
        ],
    ),
    (
        "1,411,464,028.23",
        &[
            "2026-12-25 13:57",
            "Sales tax",
            "−109,188.00",
            "Kessa Dorn",
            "Paid to the SCC",
        ],
    ),
    (
        "2 Hammerhead II to Varr Oksaen",
        &[
            "2026-12-25 13:57",
            "Sale",
            "+3,240,000.00",
            "1,411,573,216.23",
            "Kessa Dorn",
        ],
    ),
];

#[test]
fn journal_picture_shows_the_day_lines_and_the_import_button() {
    let (env, jeve) = wallet_env(false, false);
    let mut harness = wallet_start(&env, Some(jeve));
    open_wallet(&mut harness, "111.7M");
    choose_period(&mut harness, "24 hours");
    assert_all_shown(
        &harness,
        &[
            "All characters",
            "since 2026-11-25",
            "Updated 4 min ago",
            "Balance",
            "1.84B",
            "Assets at Forge sell 5%",
            "5.38B",
            "Characters All",
            "Period 24 hours",
            "Import jEve history",
        ],
    );
    click_tab(&mut harness, "Journal");

    assert_all_shown(
        &harness,
        &[
            "All 21",
            "Income 8",
            "Expense 13",
            "Type All",
            "Date",
            "Type",
            "Amount",
            "Balance",
            "Character",
            "Description",
        ],
    );
    for (anchor, cells) in JOURNAL_LINES {
        assert!(
            on_row(&harness, anchor, cells),
            "the {anchor} line shows its cells"
        );
    }
    assert_footer(
        &harness,
        &[
            ("Income", "18.6M"),
            ("Expense", "58.8M"),
            ("Net change", "−40.2M"),
        ],
    );
    crate::ui::snapshot(&mut harness, "wallet-journal");
}

#[test]
fn characters_picture_shows_kessas_ledger_with_the_open_filter() {
    let (env, jeve) = wallet_env(true, true);
    let mut harness = wallet_start(&env, Some(jeve));
    open_wallet(&mut harness, "+111,729,952.63");
    harness.get_by_label("Characters All").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(Role::CheckBox, "Tamo Rhul")
        .click();
    harness.run_steps(3);
    until(&mut harness, "Kessa's ledger", |h| {
        shown(h, "−107,094,492.07")
    });

    assert_all_shown(
        &harness,
        &[
            "Kessa Dorn",
            "since 2024-11-28",
            "Updated 4 min ago",
            "Balance",
            "1.41B",
            "Assets at Forge sell 5%",
            "3.6B",
            "Characters 1/2",
            "Period 30 days",
            "All characters",
            "Tamo Rhul",
        ],
    );
    // The popup's values are painted text, not accessibility labels.
    let drawn = drawn_texts(&harness);
    for value in ["1.84B", "1.41B", "428.2M"] {
        assert!(
            drawn.iter().any(|text| text == value),
            "the popup draws {value}: {drawn:?}"
        );
    }
    assert!(shown(&harness, "Ledger"));
    assert!(shown(&harness, "Prior 30 days"));
    for (kind, amounts) in KESSA_ROWS {
        assert!(shown(&harness, kind), "the {kind} row shows");
        for amount in *amounts {
            assert!(
                on_row(&harness, kind, &[amount]),
                "{amount} is on the {kind} row"
            );
        }
    }
    for amount in ["−107,094,492.07", "−5,566,003.48", "−101,528,488.59"] {
        assert!(
            on_row(&harness, "Net change", &[amount]),
            "{amount} is on the net change row"
        );
    }
    assert_footer(
        &harness,
        &[
            ("Net change", "−107.1M"),
            ("Net/day", "−3.6M"),
            ("Fees and tax", "37.2M"),
            ("Of sales", "4.6%"),
        ],
    );
    crate::ui::snapshot(&mut harness, "wallet-characters");
}
