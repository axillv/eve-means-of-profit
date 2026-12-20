//! Trade hubs, their settings and the characters they cover.

use std::collections::BTreeSet;

use mop_core::money::{Money, Rate};
use mop_core::stock::CharacterId;
use mop_core::trade_route::DEFAULT_CARGO;
use mop_core::volume::Volume;
use rusqlite::{OptionalExtension, Row, params};

use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::plans::SellMode;
use crate::trade_routes::{DEFAULT_FROM_STATION, DEFAULT_TO_STATION};
use crate::{bad_code, clean_name, ensure_free, from_stored, id_names};

const TABLE: &str = "hubs";

/// How a hub buys its stock: from sell orders, or by placing buy orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuyStyle {
    #[default]
    SellOrders,
    BuyOrder,
}

/// Whose sales rate a hub uses: the region's, or the player's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RateMode {
    #[default]
    Region,
    Yours,
}

/// How a hub prices what it sells: at the sell price now, or as a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PriceMode {
    #[default]
    SellNow,
    List,
}

/// What one hub is set to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hub {
    pub id: i64,
    pub name: String,
    pub from_station: i64,
    pub to_station: i64,
    pub buy_style: BuyStyle,
    pub sell_style: SellMode,
    pub fill_days: Option<u32>,
    pub buy_structure_fee: Option<Rate>,
    pub sell_structure_fee: Option<Rate>,
    pub stock_days: u32,
    pub max_per_item: Money,
    pub min_sold_per_day: u32,
    pub rate_mode: RateMode,
    pub price_mode: PriceMode,
    pub top_n: u32,
    pub cargo: Volume,
    pub budget: Option<Money>,
}

impl Default for Hub {
    /// Jita IV-4 to Amarr VIII with a freighter's hold, no budget, buying from sell orders and
    /// selling into buy orders, seven stock days up to 200M ISK per item, five sold a day, the
    /// region's sales rate, selling now, the top 50 items.
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            from_station: DEFAULT_FROM_STATION,
            to_station: DEFAULT_TO_STATION,
            buy_style: BuyStyle::SellOrders,
            sell_style: SellMode::BuyOrders,
            fill_days: None,
            buy_structure_fee: None,
            sell_structure_fee: None,
            stock_days: 7,
            max_per_item: Money::from_ten_thousandths(2_000_000_000_000),
            min_sold_per_day: 5,
            rate_mode: RateMode::Region,
            price_mode: PriceMode::SellNow,
            top_n: 50,
            cargo: DEFAULT_CARGO,
            budget: None,
        }
    }
}

fn buy_style_code(style: BuyStyle) -> i64 {
    match style {
        BuyStyle::SellOrders => 0,
        BuyStyle::BuyOrder => 1,
    }
}

fn buy_style_from_code(code: i64) -> Option<BuyStyle> {
    match code {
        0 => Some(BuyStyle::SellOrders),
        1 => Some(BuyStyle::BuyOrder),
        _ => None,
    }
}

fn sell_style_code(style: SellMode) -> i64 {
    match style {
        SellMode::SellOrder => 0,
        SellMode::BuyOrders => 1,
    }
}

fn sell_style_from_code(code: i64) -> Option<SellMode> {
    match code {
        0 => Some(SellMode::SellOrder),
        1 => Some(SellMode::BuyOrders),
        _ => None,
    }
}

fn rate_mode_code(mode: RateMode) -> i64 {
    match mode {
        RateMode::Region => 0,
        RateMode::Yours => 1,
    }
}

fn rate_mode_from_code(code: i64) -> Option<RateMode> {
    match code {
        0 => Some(RateMode::Region),
        1 => Some(RateMode::Yours),
        _ => None,
    }
}

fn price_mode_code(mode: PriceMode) -> i64 {
    match mode {
        PriceMode::SellNow => 0,
        PriceMode::List => 1,
    }
}

fn price_mode_from_code(code: i64) -> Option<PriceMode> {
    match code {
        0 => Some(PriceMode::SellNow),
        1 => Some(PriceMode::List),
        _ => None,
    }
}

/// The stored columns of one hub, before they are turned back into Rust types.
struct RawHub {
    id: i64,
    name: String,
    from_station: i64,
    to_station: i64,
    buy_style: i64,
    sell_style: i64,
    fill_days: Option<i64>,
    buy_structure_fee: Option<i64>,
    sell_structure_fee: Option<i64>,
    stock_days: i64,
    max_per_item: i64,
    min_sold_day: i64,
    rate_mode: i64,
    price_mode: i64,
    top_n: i64,
    cargo_m3: i64,
    budget: Option<i64>,
}

fn raw_hub(row: &Row<'_>) -> rusqlite::Result<RawHub> {
    Ok(RawHub {
        id: row.get(0)?,
        name: row.get(1)?,
        from_station: row.get(2)?,
        to_station: row.get(3)?,
        buy_style: row.get(4)?,
        sell_style: row.get(5)?,
        fill_days: row.get(6)?,
        buy_structure_fee: row.get(7)?,
        sell_structure_fee: row.get(8)?,
        stock_days: row.get(9)?,
        max_per_item: row.get(10)?,
        min_sold_day: row.get(11)?,
        rate_mode: row.get(12)?,
        price_mode: row.get(13)?,
        top_n: row.get(14)?,
        cargo_m3: row.get(15)?,
        budget: row.get(16)?,
    })
}

impl RawHub {
    fn into_hub(self) -> Result<Hub> {
        let id = self.id;
        let buy_style = buy_style_from_code(self.buy_style)
            .ok_or_else(|| bad_code(TABLE, id, "buy_style", self.buy_style))?;
        let sell_style = sell_style_from_code(self.sell_style)
            .ok_or_else(|| bad_code(TABLE, id, "sell_style", self.sell_style))?;
        let rate_mode = rate_mode_from_code(self.rate_mode)
            .ok_or_else(|| bad_code(TABLE, id, "rate_mode", self.rate_mode))?;
        let price_mode = price_mode_from_code(self.price_mode)
            .ok_or_else(|| bad_code(TABLE, id, "price_mode", self.price_mode))?;
        let fill_days = self
            .fill_days
            .map(|value| from_stored::<u32>(value, TABLE, id, "fill_days"))
            .transpose()?;
        let buy_structure_fee = self
            .buy_structure_fee
            .map(|value| {
                from_stored::<u32>(value, TABLE, id, "buy_structure_fee").map(Rate::from_ppm)
            })
            .transpose()?;
        let sell_structure_fee = self
            .sell_structure_fee
            .map(|value| {
                from_stored::<u32>(value, TABLE, id, "sell_structure_fee").map(Rate::from_ppm)
            })
            .transpose()?;
        Ok(Hub {
            id,
            name: self.name,
            from_station: self.from_station,
            to_station: self.to_station,
            buy_style,
            sell_style,
            fill_days,
            buy_structure_fee,
            sell_structure_fee,
            stock_days: from_stored::<u32>(self.stock_days, TABLE, id, "stock_days")?,
            max_per_item: Money::from_ten_thousandths(self.max_per_item),
            min_sold_per_day: from_stored::<u32>(self.min_sold_day, TABLE, id, "min_sold_day")?,
            rate_mode,
            price_mode,
            top_n: from_stored::<u32>(self.top_n, TABLE, id, "top_n")?,
            cargo: Volume::from_ten_thousandths(self.cargo_m3),
            budget: self.budget.map(Money::from_ten_thousandths),
        })
    }
}

impl Store {
    /// Every hub, ordered by name and then id.
    pub fn hubs(&mut self) -> Result<Vec<Hub>> {
        let tx = self.conn.transaction()?;
        let mut stmt = tx.prepare(
            "SELECT id, name, from_station, to_station, buy_style, sell_style, fill_days, \
                buy_structure_fee, sell_structure_fee, stock_days, max_per_item, min_sold_day, \
                rate_mode, price_mode, top_n, cargo_m3, budget \
             FROM hubs ORDER BY name, id",
        )?;
        let raws = stmt
            .query_map([], raw_hub)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let hubs = raws
            .into_iter()
            .map(RawHub::into_hub)
            .collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(hubs)
    }

    /// The hub with this id, or not found when it is missing.
    pub fn hub(&mut self, id: i64) -> Result<Hub> {
        let tx = self.conn.transaction()?;
        let raw = tx
            .query_row(
                "SELECT id, name, from_station, to_station, buy_style, sell_style, fill_days, \
                    buy_structure_fee, sell_structure_fee, stock_days, max_per_item, \
                    min_sold_day, rate_mode, price_mode, top_n, cargo_m3, budget \
                 FROM hubs WHERE id = ?1",
                params![id],
                raw_hub,
            )
            .optional()?;
        let hub = match raw {
            Some(raw) => raw.into_hub()?,
            None => return Err(StoreError::NotFound),
        };
        tx.commit()?;
        Ok(hub)
    }

    /// Adds a hub with the default settings under `name` and returns its id.
    pub fn add_hub(&mut self, name: &str) -> Result<i64> {
        let name = clean_name(name)?;
        let tx = self.conn.transaction()?;
        let taken = id_names(&tx, "SELECT id, name FROM hubs", [])?;
        ensure_free(&taken, &name, None)?;
        let hub = Hub {
            name,
            ..Hub::default()
        };
        tx.execute(
            "INSERT INTO hubs \
                (name, from_station, to_station, buy_style, sell_style, fill_days, \
                    buy_structure_fee, sell_structure_fee, stock_days, max_per_item, \
                    min_sold_day, rate_mode, price_mode, top_n, cargo_m3, budget) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                hub.name,
                hub.from_station,
                hub.to_station,
                buy_style_code(hub.buy_style),
                sell_style_code(hub.sell_style),
                hub.fill_days.map(i64::from),
                hub.buy_structure_fee.map(|fee| i64::from(fee.ppm())),
                hub.sell_structure_fee.map(|fee| i64::from(fee.ppm())),
                i64::from(hub.stock_days),
                hub.max_per_item.ten_thousandths(),
                i64::from(hub.min_sold_per_day),
                rate_mode_code(hub.rate_mode),
                price_mode_code(hub.price_mode),
                i64::from(hub.top_n),
                hub.cargo.ten_thousandths(),
                hub.budget.map(Money::ten_thousandths),
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    /// Saves every setting of an existing hub.
    pub fn save_hub(&mut self, hub: &Hub) -> Result<()> {
        let name = clean_name(&hub.name)?;
        let tx = self.conn.transaction()?;
        let taken = id_names(&tx, "SELECT id, name FROM hubs", [])?;
        ensure_free(&taken, &name, Some(hub.id))?;
        let changed = tx.execute(
            "UPDATE hubs SET name = ?1, from_station = ?2, to_station = ?3, buy_style = ?4, \
                sell_style = ?5, fill_days = ?6, buy_structure_fee = ?7, \
                sell_structure_fee = ?8, stock_days = ?9, max_per_item = ?10, \
                min_sold_day = ?11, rate_mode = ?12, price_mode = ?13, top_n = ?14, \
                cargo_m3 = ?15, budget = ?16 \
             WHERE id = ?17",
            params![
                name,
                hub.from_station,
                hub.to_station,
                buy_style_code(hub.buy_style),
                sell_style_code(hub.sell_style),
                hub.fill_days.map(i64::from),
                hub.buy_structure_fee.map(|fee| i64::from(fee.ppm())),
                hub.sell_structure_fee.map(|fee| i64::from(fee.ppm())),
                i64::from(hub.stock_days),
                hub.max_per_item.ten_thousandths(),
                i64::from(hub.min_sold_per_day),
                rate_mode_code(hub.rate_mode),
                price_mode_code(hub.price_mode),
                i64::from(hub.top_n),
                hub.cargo.ten_thousandths(),
                hub.budget.map(Money::ten_thousandths),
                hub.id,
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a hub and everything that belongs to it.
    pub fn delete_hub(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute("DELETE FROM hubs WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        tx.commit()?;
        Ok(())
    }

    /// The characters a hub covers; an empty set means all characters.
    pub fn hub_characters(&mut self, hub: i64) -> Result<BTreeSet<CharacterId>> {
        let tx = self.conn.transaction()?;
        let exists = tx
            .query_row("SELECT 1 FROM hubs WHERE id = ?1", params![hub], |_| Ok(()))
            .optional()?
            .is_some();
        if !exists {
            return Err(StoreError::NotFound);
        }
        let mut stmt = tx.prepare(
            "SELECT character_id FROM hub_characters WHERE hub = ?1 ORDER BY character_id",
        )?;
        let characters = stmt
            .query_map(params![hub], |row| row.get(0))?
            .collect::<rusqlite::Result<BTreeSet<CharacterId>>>()?;
        drop(stmt);
        tx.commit()?;
        Ok(characters)
    }

    /// Replaces the characters a hub covers.
    pub fn set_hub_characters(
        &mut self,
        hub: i64,
        characters: &BTreeSet<CharacterId>,
    ) -> Result<()> {
        for &id in characters {
            if id <= 0 {
                return Err(StoreError::BadData(format!(
                    "hub {hub}: character id {id} is not a character"
                )));
            }
        }
        let tx = self.conn.transaction()?;
        let exists = tx
            .query_row("SELECT 1 FROM hubs WHERE id = ?1", params![hub], |_| Ok(()))
            .optional()?
            .is_some();
        if !exists {
            return Err(StoreError::NotFound);
        }
        tx.execute("DELETE FROM hub_characters WHERE hub = ?1", params![hub])?;
        {
            let mut insert =
                tx.prepare("INSERT INTO hub_characters (hub, character_id) VALUES (?1, ?2)")?;
            for &id in characters {
                insert.execute(params![hub, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const NOW: i64 = 1_000;

    fn open_temp() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, NOW).expect("open").store;
        (dir, path, store)
    }

    #[test]
    fn a_new_hub_has_the_defaults_and_a_free_name() {
        let (_dir, _path, mut store) = open_temp();
        let id = store.add_hub("Jita to Amarr").expect("add");
        let expected = Hub {
            id,
            name: "Jita to Amarr".to_owned(),
            ..Hub::default()
        };
        assert_eq!(store.hub(id).expect("read"), expected);
        assert_eq!(store.hubs().expect("list"), vec![expected]);
        assert!(matches!(
            store.add_hub(" jita to amarr "),
            Err(StoreError::NameTaken(_))
        ));
        assert!(matches!(store.add_hub("  "), Err(StoreError::EmptyName)));
        assert!(matches!(store.hub(id + 1), Err(StoreError::NotFound)));
    }

    #[test]
    fn every_field_round_trips_and_survives_reopen() {
        let (_dir, path, mut store) = open_temp();
        let id = store.add_hub("Main").expect("add");
        let hub = Hub {
            id,
            name: "Main".to_owned(),
            from_station: DEFAULT_TO_STATION,
            to_station: DEFAULT_FROM_STATION,
            buy_style: BuyStyle::BuyOrder,
            sell_style: SellMode::SellOrder,
            fill_days: Some(14),
            buy_structure_fee: Some(Rate::from_ppm(25_000)),
            sell_structure_fee: Some(Rate::from_ppm(50_000)),
            stock_days: 3,
            max_per_item: Money::from_ten_thousandths(1_500_000_000_000),
            min_sold_per_day: 9,
            rate_mode: RateMode::Yours,
            price_mode: PriceMode::List,
            top_n: 10,
            cargo: Volume::from_ten_thousandths(950_000_000),
            budget: Some(Money::from_ten_thousandths(5_000_000_000_000)),
        };
        store.save_hub(&hub).expect("save");
        assert_eq!(store.hub(id).expect("read"), hub);
        drop(store);

        let mut store = Store::open(&path, NOW + 1).expect("reopen").store;
        assert_eq!(store.hub(id).expect("read"), hub);
        let other = store.add_hub("Second").expect("add second");
        assert_eq!(store.hubs().expect("list").len(), 2);
        let renamed = Hub {
            name: "Renamed".to_owned(),
            ..hub.clone()
        };
        store.save_hub(&renamed).expect("rename");
        assert_eq!(store.hub(id).expect("read").name, "Renamed");
        assert_eq!(store.hub(other).expect("read").name, "Second");
        assert!(matches!(
            store.save_hub(&Hub {
                name: "Second".to_owned(),
                ..hub
            }),
            Err(StoreError::NameTaken(_))
        ));
        assert!(matches!(
            store.save_hub(&Hub {
                id: id + 100,
                ..hub
            }),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn characters_are_kept_and_cleared() {
        let (_dir, _path, mut store) = open_temp();
        let id = store.add_hub("Main").expect("add");
        assert_eq!(store.hub_characters(id).expect("read"), BTreeSet::new());
        let picked = BTreeSet::from([9002, 9001]);
        store.set_hub_characters(id, &picked).expect("set");
        assert_eq!(store.hub_characters(id).expect("read"), picked);
        store
            .set_hub_characters(id, &BTreeSet::new())
            .expect("clear");
        assert_eq!(store.hub_characters(id).expect("read"), BTreeSet::new());
        assert!(matches!(
            store.hub_characters(id + 1),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.set_hub_characters(id + 1, &BTreeSet::new()),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn bad_character_ids_leave_the_old_picks_alone() {
        let (_dir, _path, mut store) = open_temp();
        let id = store.add_hub("Main").expect("add");
        let old = BTreeSet::from([9001]);
        store.set_hub_characters(id, &old).expect("set");
        assert!(matches!(
            store.set_hub_characters(id, &BTreeSet::from([9001, 0])),
            Err(StoreError::BadData(message)) if message.contains("character")
        ));
        assert!(matches!(
            store.set_hub_characters(id, &BTreeSet::from([-5])),
            Err(StoreError::BadData(_))
        ));
        assert_eq!(store.hub_characters(id).expect("read"), old);
    }

    #[test]
    fn deleting_a_hub_removes_its_characters() {
        let (_dir, _path, mut store) = open_temp();
        let id = store.add_hub("Main").expect("add");
        store
            .set_hub_characters(id, &BTreeSet::from([9001]))
            .expect("set");
        store.delete_hub(id).expect("delete");
        let rows: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM hub_characters WHERE hub = ?1",
                params![id],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(rows, 0);
        assert!(matches!(store.delete_hub(id), Err(StoreError::NotFound)));
    }

    #[test]
    fn stored_codes_and_limits_are_checked() {
        let (_dir, _path, mut store) = open_temp();
        let id = store.add_hub("Main").expect("add");
        let saved = store.hub(id).expect("read");
        for broken in [
            Hub {
                fill_days: Some(0),
                ..saved.clone()
            },
            Hub {
                buy_structure_fee: Some(Rate::from_ppm(500_001)),
                ..saved.clone()
            },
            Hub {
                cargo: Volume::from_ten_thousandths(-1),
                ..saved.clone()
            },
            Hub {
                budget: Some(Money::from_ten_thousandths(-1)),
                ..saved.clone()
            },
        ] {
            assert!(matches!(
                store.save_hub(&broken),
                Err(StoreError::Sqlite(_))
            ));
        }
        assert_eq!(store.hub(id).expect("read"), saved);
    }
}
