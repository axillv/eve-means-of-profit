//! Trade hubs, their settings and the characters they cover.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::freight::RateCard;
use mop_core::industry::TypeId;
use mop_core::money::{Money, Rate};
use mop_core::stock::CharacterId;
use mop_core::trade_route::DEFAULT_CARGO;
use mop_core::volume::Volume;
use rusqlite::{OptionalExtension, Row, Transaction, params};

use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::plans::SellMode;
use crate::settings::{bad_value, clear_setting_in, read_setting, write_setting};
use crate::trade_routes::{DEFAULT_FROM_STATION, DEFAULT_TO_STATION};
use crate::{
    bad_code, clean_name, ensure_free, from_stored, id_names, missing_reference, to_stored_u64,
};

const TABLE: &str = "hubs";
const STOCK: &str = "hub_stock_items";
const HIDDEN: &str = "hub_hidden";
const ITEM_STYLES: &str = "hub_item_styles";
const ITEM_SELLS: &str = "hub_item_sells";

/// The margin of a hub that never saved one.
const DEFAULT_MARGIN: Rate = Rate::from_ppm(0);
/// The largest margin that can be saved: all of the sale price.
const MAX_MARGIN_PPM: u32 = 1_000_000;
/// The saved text of a hub that sets no margin limit.
const NO_MARGIN: &str = "none";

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

/// Which market a hub compares its prices with: the whole market, or its region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reach {
    #[default]
    Market,
    Region,
}

/// How a hub's hauling is treated when working out profit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hauling {
    #[default]
    NotCounted,
    Service,
    OwnRates,
    Myself,
}

/// What one hub is set to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hub {
    pub id: i64,
    pub name: String,
    /// The character whose fees the hub uses; `None` means Best skilled.
    pub seller: Option<u64>,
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
    pub outbid: Reach,
    pub undercut: Reach,
    pub hauling: Hauling,
    /// The freight service a hub hauls with. Deleting that service sets this to `None` while
    /// `hauling` stays [`Hauling::Service`]; callers treat that as not counted.
    pub service: Option<i64>,
    pub own_rates: RateCard,
}

impl Default for Hub {
    /// Jita IV-4 to Amarr VIII with a freighter's hold, no budget, buying from sell orders and
    /// selling into buy orders, seven stock days up to 200M ISK per item, five sold a day, the
    /// region's sales rate, selling now, the top 50 items, both price limits at the market, and
    /// hauling not counted.
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            seller: None,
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
            outbid: Reach::Market,
            undercut: Reach::Market,
            hauling: Hauling::NotCounted,
            service: None,
            own_rates: RateCard::default(),
        }
    }
}

fn reach_code(reach: Reach) -> i64 {
    match reach {
        Reach::Market => 0,
        Reach::Region => 1,
    }
}

fn reach_from_code(code: i64) -> Option<Reach> {
    match code {
        0 => Some(Reach::Market),
        1 => Some(Reach::Region),
        _ => None,
    }
}

fn hauling_code(hauling: Hauling) -> i64 {
    match hauling {
        Hauling::NotCounted => 0,
        Hauling::Service => 1,
        Hauling::OwnRates => 2,
        Hauling::Myself => 3,
    }
}

fn hauling_from_code(code: i64) -> Option<Hauling> {
    match code {
        0 => Some(Hauling::NotCounted),
        1 => Some(Hauling::Service),
        2 => Some(Hauling::OwnRates),
        3 => Some(Hauling::Myself),
        _ => None,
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
    outbid: i64,
    undercut: i64,
    hauling: i64,
    service: Option<i64>,
    own_per_m3: Option<i64>,
    own_per_jump: Option<i64>,
    own_per_contract: Option<i64>,
    own_collateral_ppm: Option<i64>,
    own_minimum: Option<i64>,
    own_max_m3: Option<i64>,
    own_max_collateral: Option<i64>,
    seller: Option<i64>,
}

const HUB_COLUMNS: &str = "id, name, from_station, to_station, buy_style, sell_style, fill_days, \
    buy_structure_fee, sell_structure_fee, stock_days, max_per_item, min_sold_day, rate_mode, \
    price_mode, top_n, cargo_m3, budget, outbid, undercut, hauling, service, own_per_m3, \
    own_per_jump, own_per_contract, own_collateral_ppm, own_minimum, own_max_m3, \
    own_max_collateral, seller";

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
        outbid: row.get(17)?,
        undercut: row.get(18)?,
        hauling: row.get(19)?,
        service: row.get(20)?,
        own_per_m3: row.get(21)?,
        own_per_jump: row.get(22)?,
        own_per_contract: row.get(23)?,
        own_collateral_ppm: row.get(24)?,
        own_minimum: row.get(25)?,
        own_max_m3: row.get(26)?,
        own_max_collateral: row.get(27)?,
        seller: row.get(28)?,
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
        let outbid = reach_from_code(self.outbid)
            .ok_or_else(|| bad_code(TABLE, id, "outbid", self.outbid))?;
        let undercut = reach_from_code(self.undercut)
            .ok_or_else(|| bad_code(TABLE, id, "undercut", self.undercut))?;
        let hauling = hauling_from_code(self.hauling)
            .ok_or_else(|| bad_code(TABLE, id, "hauling", self.hauling))?;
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
        let own_collateral = self
            .own_collateral_ppm
            .map(|value| {
                from_stored::<u32>(value, TABLE, id, "own_collateral_ppm").map(Rate::from_ppm)
            })
            .transpose()?;
        let seller = self
            .seller
            .map(|value| from_stored::<u64>(value, TABLE, id, "seller"))
            .transpose()?;
        Ok(Hub {
            id,
            name: self.name,
            seller,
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
            outbid,
            undercut,
            hauling,
            service: self.service,
            own_rates: RateCard {
                per_m3: self.own_per_m3.map(Money::from_ten_thousandths),
                per_jump: self.own_per_jump.map(Money::from_ten_thousandths),
                per_contract: self.own_per_contract.map(Money::from_ten_thousandths),
                collateral: own_collateral,
                minimum: self.own_minimum.map(Money::from_ten_thousandths),
                max_m3: self.own_max_m3.map(Volume::from_ten_thousandths),
                max_collateral: self.own_max_collateral.map(Money::from_ten_thousandths),
            },
        })
    }
}

fn seller_value(seller: Option<u64>) -> Result<Option<i64>> {
    match seller {
        None => Ok(None),
        Some(0) => Err(StoreError::BadData(
            "hub: seller 0 is not a character".to_owned(),
        )),
        Some(id) => Ok(Some(to_stored_u64(id)?)),
    }
}

fn ensure_hub(tx: &Transaction<'_>, hub: i64) -> Result<()> {
    let exists = tx
        .query_row("SELECT 1 FROM hubs WHERE id = ?1", params![hub], |_| Ok(()))
        .optional()?
        .is_some();
    if !exists {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

/// The name a hub's margin is saved under among the settings.
fn margin_key(hub: i64) -> String {
    format!("markets.margin.{hub}")
}

/// The margin a saved text names: `none`, or parts per million up to the whole price.
fn margin_from_stored(key: &str, text: &str) -> Result<Option<Rate>> {
    if text == NO_MARGIN {
        return Ok(None);
    }
    text.parse::<u32>()
        .ok()
        .filter(|ppm| *ppm <= MAX_MARGIN_PPM)
        .map(|ppm| Some(Rate::from_ppm(ppm)))
        .ok_or_else(|| bad_value(key, text))
}

fn read_hub_types(tx: &Transaction<'_>, hub: i64, table: &str) -> Result<Vec<TypeId>> {
    let sql = format!("SELECT type_id FROM {table} WHERE hub = ?1 ORDER BY type_id");
    let mut stmt = tx.prepare(&sql)?;
    let raw = stmt
        .query_map(params![hub], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    raw.into_iter()
        .map(|value| from_stored::<TypeId>(value, table, hub, "type_id"))
        .collect()
}

impl Store {
    /// Every hub, ordered by name and then id.
    pub fn hubs(&mut self) -> Result<Vec<Hub>> {
        let tx = self.read_tx()?;
        let mut stmt = tx.prepare(&format!("SELECT {HUB_COLUMNS} FROM hubs ORDER BY name, id"))?;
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
        let tx = self.conn.savepoint()?;
        let raw = tx
            .query_row(
                &format!("SELECT {HUB_COLUMNS} FROM hubs WHERE id = ?1"),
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
        let seller = seller_value(hub.seller)?;
        tx.execute(
            "INSERT INTO hubs \
                (name, from_station, to_station, buy_style, sell_style, fill_days, \
                    buy_structure_fee, sell_structure_fee, stock_days, max_per_item, \
                    min_sold_day, rate_mode, price_mode, top_n, cargo_m3, budget, outbid, \
                    undercut, hauling, service, own_per_m3, own_per_jump, own_per_contract, \
                    own_collateral_ppm, own_minimum, own_max_m3, own_max_collateral, seller) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                    ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)",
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
                reach_code(hub.outbid),
                reach_code(hub.undercut),
                hauling_code(hub.hauling),
                hub.service,
                hub.own_rates.per_m3.map(Money::ten_thousandths),
                hub.own_rates.per_jump.map(Money::ten_thousandths),
                hub.own_rates.per_contract.map(Money::ten_thousandths),
                hub.own_rates.collateral.map(|rate| i64::from(rate.ppm())),
                hub.own_rates.minimum.map(Money::ten_thousandths),
                hub.own_rates.max_m3.map(Volume::ten_thousandths),
                hub.own_rates.max_collateral.map(Money::ten_thousandths),
                seller,
            ],
        )
        .map_err(missing_reference)?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    /// Saves every setting of an existing hub.
    pub fn save_hub(&mut self, hub: &Hub) -> Result<()> {
        let name = clean_name(&hub.name)?;
        let seller = seller_value(hub.seller)?;
        let tx = self.conn.transaction()?;
        let taken = id_names(&tx, "SELECT id, name FROM hubs", [])?;
        ensure_free(&taken, &name, Some(hub.id))?;
        let changed = tx
            .execute(
                "UPDATE hubs SET name = ?1, from_station = ?2, to_station = ?3, buy_style = ?4, \
                    sell_style = ?5, fill_days = ?6, buy_structure_fee = ?7, \
                    sell_structure_fee = ?8, stock_days = ?9, max_per_item = ?10, \
                    min_sold_day = ?11, rate_mode = ?12, price_mode = ?13, top_n = ?14, \
                    cargo_m3 = ?15, budget = ?16, outbid = ?17, undercut = ?18, hauling = ?19, \
                    service = ?20, own_per_m3 = ?21, own_per_jump = ?22, \
                    own_per_contract = ?23, own_collateral_ppm = ?24, own_minimum = ?25, \
                    own_max_m3 = ?26, own_max_collateral = ?27, seller = ?28 \
                 WHERE id = ?29",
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
                    reach_code(hub.outbid),
                    reach_code(hub.undercut),
                    hauling_code(hub.hauling),
                    hub.service,
                    hub.own_rates.per_m3.map(Money::ten_thousandths),
                    hub.own_rates.per_jump.map(Money::ten_thousandths),
                    hub.own_rates.per_contract.map(Money::ten_thousandths),
                    hub.own_rates.collateral.map(|rate| i64::from(rate.ppm())),
                    hub.own_rates.minimum.map(Money::ten_thousandths),
                    hub.own_rates.max_m3.map(Volume::ten_thousandths),
                    hub.own_rates.max_collateral.map(Money::ten_thousandths),
                    seller,
                    hub.id,
                ],
            )
            .map_err(missing_reference)?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a hub and everything that belongs to it.
    pub fn delete_hub(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        // A followed amount is never multiplied, so it stays as it is once it is a typed one.
        tx.execute(
            "UPDATE stockpile_targets SET ignore_multiplier = 1 WHERE follows = ?1",
            params![id],
        )?;
        let changed = tx.execute("DELETE FROM hubs WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        // A later hub can take this id, and must not take its margin.
        clear_setting_in(&tx, &margin_key(id))?;
        tx.commit()?;
        Ok(())
    }

    /// The least share of the sale price a unit must earn at this hub, or `None` for no limit.
    /// A hub that never saved one takes 0%.
    pub fn hub_margin(&mut self, hub: i64) -> Result<Option<Rate>> {
        let tx = self.read_tx()?;
        ensure_hub(&tx, hub)?;
        let key = margin_key(hub);
        let margin = match read_setting(&tx, &key)? {
            Some(text) => margin_from_stored(&key, &text)?,
            None => Some(DEFAULT_MARGIN),
        };
        tx.commit()?;
        Ok(margin)
    }

    /// Saves a hub's margin; `None` sets no limit.
    pub fn set_hub_margin(&mut self, hub: i64, margin: Option<Rate>) -> Result<()> {
        if margin.is_some_and(|rate| rate.ppm() > MAX_MARGIN_PPM) {
            return Err(StoreError::TooLarge);
        }
        let text = margin.map_or_else(|| NO_MARGIN.to_owned(), |rate| rate.ppm().to_string());
        let tx = self.conn.transaction()?;
        ensure_hub(&tx, hub)?;
        write_setting(&tx, &margin_key(hub), &text)?;
        tx.commit()?;
        Ok(())
    }

    /// The characters a hub covers; an empty set means all characters.
    pub fn hub_characters(&mut self, hub: i64) -> Result<BTreeSet<CharacterId>> {
        let tx = self.read_tx()?;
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

    /// The items on a hub's stock list, ascending by type; empty when the hub is missing.
    pub fn hub_stock(&mut self, hub: i64) -> Result<Vec<TypeId>> {
        let tx = self.read_tx()?;
        let types = read_hub_types(&tx, hub, STOCK)?;
        tx.commit()?;
        Ok(types)
    }

    /// Adds an item to a hub's stock list, taking it off the hidden list.
    pub fn set_stock_item(&mut self, hub: i64, type_id: TypeId) -> Result<()> {
        let tx = self.conn.transaction()?;
        ensure_hub(&tx, hub)?;
        let type_id = i64::from(type_id);
        tx.execute(
            "DELETE FROM hub_hidden WHERE hub = ?1 AND type_id = ?2",
            params![hub, type_id],
        )?;
        tx.execute(
            "INSERT INTO hub_stock_items (hub, type_id) VALUES (?1, ?2) \
             ON CONFLICT (hub, type_id) DO NOTHING",
            params![hub, type_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Removes an item from a hub's stock list; removing an absent item succeeds.
    pub fn remove_stock_item(&mut self, hub: i64, type_id: TypeId) -> Result<()> {
        let tx = self.conn.transaction()?;
        ensure_hub(&tx, hub)?;
        tx.execute(
            "DELETE FROM hub_stock_items WHERE hub = ?1 AND type_id = ?2",
            params![hub, i64::from(type_id)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The items hidden from Explore for a hub, ascending by type; empty when the hub is missing.
    pub fn hub_hidden(&mut self, hub: i64) -> Result<Vec<TypeId>> {
        let tx = self.read_tx()?;
        let types = read_hub_types(&tx, hub, HIDDEN)?;
        tx.commit()?;
        Ok(types)
    }

    /// Hides or shows an item for a hub; hiding takes the item off the stock list.
    pub fn set_hidden(&mut self, hub: i64, type_id: TypeId, hidden: bool) -> Result<()> {
        let tx = self.conn.transaction()?;
        ensure_hub(&tx, hub)?;
        let type_id = i64::from(type_id);
        if hidden {
            tx.execute(
                "DELETE FROM hub_stock_items WHERE hub = ?1 AND type_id = ?2",
                params![hub, type_id],
            )?;
            tx.execute(
                "INSERT INTO hub_hidden (hub, type_id) VALUES (?1, ?2) \
                 ON CONFLICT (hub, type_id) DO NOTHING",
                params![hub, type_id],
            )?;
        } else {
            tx.execute(
                "DELETE FROM hub_hidden WHERE hub = ?1 AND type_id = ?2",
                params![hub, type_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The buy style a hub uses for an item: its override, or the hub's own style when unset.
    pub fn hub_item_style(&mut self, hub: i64, type_id: TypeId) -> Result<BuyStyle> {
        let tx = self.read_tx()?;
        let hub_code: Option<i64> = tx
            .query_row(
                "SELECT buy_style FROM hubs WHERE id = ?1",
                params![hub],
                |row| row.get(0),
            )
            .optional()?;
        let Some(hub_code) = hub_code else {
            return Err(StoreError::NotFound);
        };
        let override_code: Option<i64> = tx
            .query_row(
                "SELECT buy_style FROM hub_item_styles WHERE hub = ?1 AND type_id = ?2",
                params![hub, i64::from(type_id)],
                |row| row.get(0),
            )
            .optional()?;
        let style = match override_code {
            Some(code) => buy_style_from_code(code).ok_or_else(|| {
                StoreError::BadData(format!(
                    "{ITEM_STYLES} row {hub}/{type_id}, column buy_style: unknown code {code}"
                ))
            })?,
            None => buy_style_from_code(hub_code)
                .ok_or_else(|| bad_code(TABLE, hub, "buy_style", hub_code))?,
        };
        tx.commit()?;
        Ok(style)
    }

    /// Every buy style override of a hub, ascending by item; not found when the hub is missing.
    pub fn hub_item_styles(&mut self, hub: i64) -> Result<BTreeMap<TypeId, BuyStyle>> {
        let tx = self.read_tx()?;
        ensure_hub(&tx, hub)?;
        let mut stmt = tx.prepare(
            "SELECT type_id, buy_style FROM hub_item_styles WHERE hub = ?1 ORDER BY type_id",
        )?;
        let rows = stmt
            .query_map(params![hub], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut styles = BTreeMap::new();
        for (raw_type_id, code) in rows {
            let type_id: TypeId = from_stored(raw_type_id, ITEM_STYLES, hub, "type_id")?;
            let style = buy_style_from_code(code).ok_or_else(|| {
                StoreError::BadData(format!(
                    "{ITEM_STYLES} row {hub}/{type_id}, column buy_style: unknown code {code}"
                ))
            })?;
            styles.insert(type_id, style);
        }
        tx.commit()?;
        Ok(styles)
    }

    /// Sets or clears an item's buy style override for a hub; `None` falls back to the hub's style.
    pub fn set_item_style(
        &mut self,
        hub: i64,
        type_id: TypeId,
        style: Option<BuyStyle>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        ensure_hub(&tx, hub)?;
        let type_id = i64::from(type_id);
        match style {
            Some(style) => {
                tx.execute(
                    "INSERT INTO hub_item_styles (hub, type_id, buy_style) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (hub, type_id) DO UPDATE SET buy_style = excluded.buy_style",
                    params![hub, type_id, buy_style_code(style)],
                )?;
            }
            None => {
                tx.execute(
                    "DELETE FROM hub_item_styles WHERE hub = ?1 AND type_id = ?2",
                    params![hub, type_id],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Every sell style choice of a hub, ascending by item; not found when the hub is missing.
    pub fn hub_item_sells(&mut self, hub: i64) -> Result<BTreeMap<TypeId, SellMode>> {
        let tx = self.read_tx()?;
        ensure_hub(&tx, hub)?;
        let mut stmt = tx.prepare(
            "SELECT type_id, sell_style FROM hub_item_sells WHERE hub = ?1 ORDER BY type_id",
        )?;
        let rows = stmt
            .query_map(params![hub], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut styles = BTreeMap::new();
        for (raw_type_id, code) in rows {
            let type_id: TypeId = from_stored(raw_type_id, ITEM_SELLS, hub, "type_id")?;
            let style = sell_style_from_code(code).ok_or_else(|| {
                StoreError::BadData(format!(
                    "{ITEM_SELLS} row {hub}/{type_id}, column sell_style: unknown code {code}"
                ))
            })?;
            styles.insert(type_id, style);
        }
        tx.commit()?;
        Ok(styles)
    }

    /// Saves an item's sell style choice for a hub.
    pub fn set_item_sell(&mut self, hub: i64, type_id: TypeId, style: SellMode) -> Result<()> {
        let tx = self.conn.transaction()?;
        ensure_hub(&tx, hub)?;
        tx.execute(
            "INSERT INTO hub_item_sells (hub, type_id, sell_style) VALUES (?1, ?2, ?3) \
             ON CONFLICT (hub, type_id) DO UPDATE SET sell_style = excluded.sell_style",
            params![hub, i64::from(type_id), sell_style_code(style)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Clears an item's sell style choice for a hub; clearing an absent choice succeeds.
    pub fn clear_item_sell(&mut self, hub: i64, type_id: TypeId) -> Result<()> {
        let tx = self.conn.transaction()?;
        ensure_hub(&tx, hub)?;
        tx.execute(
            "DELETE FROM hub_item_sells WHERE hub = ?1 AND type_id = ?2",
            params![hub, i64::from(type_id)],
        )?;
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
        let read = store.hub(id).expect("read");
        assert_eq!(read.outbid, Reach::Market);
        assert_eq!(read.undercut, Reach::Market);
        assert_eq!(read.hauling, Hauling::NotCounted);
        assert_eq!(read.service, None);
        assert_eq!(read.seller, None);
        assert_eq!(read.own_rates, RateCard::default());
        assert!(matches!(
            store.add_hub(" jita to amarr "),
            Err(StoreError::NameTaken(_))
        ));
        assert!(matches!(store.add_hub("  "), Err(StoreError::EmptyName)));
        assert!(matches!(store.hub(id + 1), Err(StoreError::NotFound)));
    }

    #[test]
    fn every_field_round_trips_and_survives_reopen() {
        use mop_sde::RouteKind;

        let (_dir, path, mut store) = open_temp();
        let route = store.add_route(60_003_760, 60_008_494).expect("add route");
        let service = store
            .add_service(
                route,
                "Alliance",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("add service");
        let id = store.add_hub("Main").expect("add");
        let hub = Hub {
            id,
            name: "Main".to_owned(),
            seller: Some(90_000_001),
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
            outbid: Reach::Region,
            undercut: Reach::Region,
            hauling: Hauling::OwnRates,
            service: Some(service),
            own_rates: RateCard {
                per_m3: Some(Money::from_ten_thousandths(8_500_000)),
                per_jump: Some(Money::from_ten_thousandths(1_200_000)),
                per_contract: Some(Money::from_ten_thousandths(50_000_000_000)),
                collateral: Some(Rate::from_ppm(12_500)),
                minimum: Some(Money::from_ten_thousandths(3_000_000)),
                max_m3: Some(Volume::from_ten_thousandths(60_000_000)),
                max_collateral: Some(Money::from_ten_thousandths(9_000_000_000_000)),
            },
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
                ..hub.clone()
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
    fn the_seller_defaults_none_saves_and_clears() {
        let (_dir, _path, mut store) = open_temp();
        let id = store.add_hub("Main").expect("add");
        let mut hub = store.hub(id).expect("read");
        assert_eq!(hub.seller, None);

        hub.seller = Some(90_000_001);
        store.save_hub(&hub).expect("save seller");
        assert_eq!(store.hub(id).expect("read").seller, Some(90_000_001));
        assert_eq!(store.hubs().expect("list")[0].seller, Some(90_000_001));

        hub.seller = None;
        store.save_hub(&hub).expect("clear seller");
        assert_eq!(store.hub(id).expect("read").seller, None);

        hub.seller = Some(0);
        assert!(matches!(store.save_hub(&hub), Err(StoreError::BadData(_))));
        assert_eq!(store.hub(id).expect("read").seller, None);
    }

    #[test]
    fn own_rates_stay_saved_while_another_hauling_choice_is_active() {
        let (_dir, _path, mut store) = open_temp();
        let id = store.add_hub("Main").expect("add");
        let rates = RateCard {
            per_m3: Some(Money::from_ten_thousandths(8_500_000)),
            per_jump: Some(Money::from_ten_thousandths(1_200_000)),
            per_contract: Some(Money::from_ten_thousandths(50_000_000_000)),
            collateral: Some(Rate::from_ppm(12_500)),
            minimum: Some(Money::from_ten_thousandths(3_000_000)),
            max_m3: Some(Volume::from_ten_thousandths(60_000_000)),
            max_collateral: Some(Money::from_ten_thousandths(9_000_000_000_000)),
        };
        let mut hub = store.hub(id).expect("read");
        hub.hauling = Hauling::OwnRates;
        hub.own_rates = rates.clone();
        store.save_hub(&hub).expect("save own rates");

        for hauling in [Hauling::Myself, Hauling::NotCounted, Hauling::Service] {
            hub.hauling = hauling;
            store.save_hub(&hub).expect("save other hauling");
            let read = store.hub(id).expect("read");
            assert_eq!(read.hauling, hauling);
            assert_eq!(read.own_rates, rates);
        }
    }

    #[test]
    fn deleting_a_service_in_use_clears_the_hub_service_and_keeps_hauling() {
        use mop_sde::RouteKind;

        let (_dir, _path, mut store) = open_temp();
        let route = store.add_route(60_003_760, 60_008_494).expect("add route");
        let service = store
            .add_service(
                route,
                "Alliance",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("add service");
        let id = store.add_hub("Main").expect("add");
        let mut hub = store.hub(id).expect("read");
        hub.hauling = Hauling::Service;
        hub.service = Some(service);
        store.save_hub(&hub).expect("save");

        store.delete_service(service).expect("delete service");
        let read = store.hub(id).expect("read");
        assert_eq!(read.service, None);
        assert_eq!(read.hauling, Hauling::Service);
    }

    #[test]
    fn a_missing_service_is_refused_and_an_unknown_code_is_bad_data() {
        let (_dir, _path, mut store) = open_temp();
        let id = store.add_hub("Main").expect("add");
        let saved = store.hub(id).expect("read");
        assert!(matches!(
            store.save_hub(&Hub {
                hauling: Hauling::Service,
                service: Some(999),
                ..saved.clone()
            }),
            Err(StoreError::NotFound)
        ));
        assert_eq!(store.hub(id).expect("read"), saved);

        store
            .conn
            .execute("PRAGMA ignore_check_constraints = ON", [])
            .expect("ignore checks");
        for (column, code) in [("outbid", 2), ("undercut", 2), ("hauling", 4)] {
            store
                .conn
                .execute(
                    &format!("UPDATE hubs SET {column} = {code} WHERE id = ?1"),
                    params![id],
                )
                .expect("break code");
            let err = store.hub(id).expect_err("bad code");
            let StoreError::BadData(what) = err else {
                panic!("expected BadData, got {err:?}");
            };
            assert!(what.contains(column), "{what}");
            assert!(what.contains(&code.to_string()), "{what}");
            store
                .conn
                .execute(
                    &format!("UPDATE hubs SET {column} = 0 WHERE id = ?1"),
                    params![id],
                )
                .expect("restore code");
        }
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
            Hub {
                own_rates: RateCard {
                    per_m3: Some(Money::from_ten_thousandths(-1)),
                    ..RateCard::default()
                },
                ..saved.clone()
            },
            Hub {
                own_rates: RateCard {
                    per_jump: Some(Money::from_ten_thousandths(-1)),
                    per_contract: Some(Money::from_ten_thousandths(-1)),
                    minimum: Some(Money::from_ten_thousandths(-1)),
                    max_m3: Some(Volume::from_ten_thousandths(-1)),
                    max_collateral: Some(Money::from_ten_thousandths(-1)),
                    ..RateCard::default()
                },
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

    #[test]
    fn stock_and_hidden_round_trip() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store.set_stock_item(hub, 36).expect("stock 36");
        store.set_stock_item(hub, 34).expect("stock 34");
        store.set_hidden(hub, 35, true).expect("hide 35");
        assert_eq!(store.hub_stock(hub).expect("stock"), vec![34, 36]);
        assert_eq!(store.hub_hidden(hub).expect("hidden"), vec![35]);
        store.remove_stock_item(hub, 34).expect("remove 34");
        assert_eq!(store.hub_stock(hub).expect("stock"), vec![36]);
        store.remove_stock_item(hub, 34).expect("remove absent");
        store.set_hidden(hub, 35, false).expect("show 35");
        assert_eq!(store.hub_hidden(hub).expect("hidden"), Vec::<TypeId>::new());
    }

    #[test]
    fn stock_and_hidden_exclude_each_other() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store.set_stock_item(hub, 34).expect("stock 34");
        store.set_hidden(hub, 34, true).expect("hide 34");
        assert!(store.hub_stock(hub).expect("stock").is_empty());
        assert_eq!(store.hub_hidden(hub).expect("hidden"), vec![34]);
        store.set_stock_item(hub, 34).expect("stock 34 again");
        assert_eq!(store.hub_stock(hub).expect("stock"), vec![34]);
        assert!(store.hub_hidden(hub).expect("hidden").is_empty());
    }

    #[test]
    fn item_style_falls_back_to_the_hub_style() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        let mut saved = store.hub(hub).expect("read");
        saved.buy_style = BuyStyle::BuyOrder;
        store.save_hub(&saved).expect("save");
        assert_eq!(
            store.hub_item_style(hub, 34).expect("style"),
            BuyStyle::BuyOrder
        );
        store
            .set_item_style(hub, 34, Some(BuyStyle::SellOrders))
            .expect("override");
        assert_eq!(
            store.hub_item_style(hub, 34).expect("style"),
            BuyStyle::SellOrders
        );
        store.set_item_style(hub, 34, None).expect("clear");
        assert_eq!(
            store.hub_item_style(hub, 34).expect("style"),
            BuyStyle::BuyOrder
        );
        store.set_item_style(hub, 34, None).expect("clear absent");
        assert_eq!(
            store.hub_item_style(hub, 35).expect("style"),
            BuyStyle::BuyOrder
        );
    }

    #[test]
    fn every_item_style_override_is_listed_and_a_missing_hub_is_not_found() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store
            .set_item_style(hub, 35, Some(BuyStyle::BuyOrder))
            .expect("override 35");
        store
            .set_item_style(hub, 34, Some(BuyStyle::SellOrders))
            .expect("override 34");
        assert_eq!(
            store.hub_item_styles(hub).expect("styles"),
            BTreeMap::from([(34, BuyStyle::SellOrders), (35, BuyStyle::BuyOrder),])
        );
        assert!(matches!(
            store.hub_item_styles(hub + 1),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn duplicate_stock_hidden_and_style_writes_are_idempotent() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store.set_stock_item(hub, 34).expect("stock once");
        store.set_stock_item(hub, 34).expect("stock twice");
        store.set_hidden(hub, 35, true).expect("hide once");
        store.set_hidden(hub, 35, true).expect("hide twice");
        store
            .set_item_style(hub, 34, Some(BuyStyle::BuyOrder))
            .expect("style once");
        store
            .set_item_style(hub, 34, Some(BuyStyle::BuyOrder))
            .expect("style twice");
        assert_eq!(store.hub_stock(hub).expect("stock"), vec![34]);
        assert_eq!(store.hub_hidden(hub).expect("hidden"), vec![35]);
        assert_eq!(
            store.hub_item_style(hub, 34).expect("style"),
            BuyStyle::BuyOrder
        );
    }

    #[test]
    fn deleting_a_hub_removes_its_stock_hidden_and_styles() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store.set_stock_item(hub, 34).expect("stock");
        store.set_hidden(hub, 35, true).expect("hidden");
        store
            .set_item_style(hub, 34, Some(BuyStyle::BuyOrder))
            .expect("style");
        store.delete_hub(hub).expect("delete");
        for table in ["hub_stock_items", "hub_hidden", "hub_item_styles"] {
            let rows: i64 = store
                .conn
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("count");
            assert_eq!(rows, 0, "{table}");
        }
        assert!(matches!(
            store.hub_item_style(hub, 34),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn a_missing_hub_fails_writes_and_has_empty_lists() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store.set_stock_item(hub, 34).expect("stock");
        store.set_hidden(hub, 35, true).expect("hidden");
        assert!(store.hub_stock(hub + 1).expect("stock").is_empty());
        assert!(store.hub_hidden(hub + 1).expect("hidden").is_empty());
        assert!(matches!(
            store.set_stock_item(hub + 1, 34),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.remove_stock_item(hub + 1, 34),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.set_hidden(hub + 1, 34, true),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.set_hidden(hub + 1, 34, false),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.set_item_style(hub + 1, 34, Some(BuyStyle::BuyOrder)),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.hub_item_style(hub + 1, 34),
            Err(StoreError::NotFound)
        ));
        assert_eq!(store.hub_stock(hub).expect("stock"), vec![34]);
        assert_eq!(store.hub_hidden(hub).expect("hidden"), vec![35]);
    }

    #[test]
    fn stored_item_style_and_type_ids_are_checked() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store.set_stock_item(hub, 34).expect("stock");
        store
            .set_item_style(hub, 34, Some(BuyStyle::BuyOrder))
            .expect("style");
        store
            .conn
            .execute("PRAGMA ignore_check_constraints = ON", [])
            .expect("ignore checks");
        store
            .conn
            .execute(
                "UPDATE hub_item_styles SET buy_style = 5 WHERE hub = ?1 AND type_id = 34",
                params![hub],
            )
            .expect("break style");
        let err = store.hub_item_style(hub, 34).expect_err("bad style");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {err:?}");
        };
        assert!(what.contains("hub_item_styles"), "{what}");
        assert!(what.contains("buy_style"), "{what}");
        assert!(what.contains('5'), "{what}");

        store
            .conn
            .execute(
                "UPDATE hub_stock_items SET type_id = -1 WHERE hub = ?1",
                params![hub],
            )
            .expect("break type");
        let err = store.hub_stock(hub).expect_err("bad type");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {err:?}");
        };
        assert!(what.contains("hub_stock_items"), "{what}");
        assert!(what.contains("type_id"), "{what}");
    }

    #[test]
    fn item_sell_choices_save_change_clear_and_survive_reopen() {
        let (_dir, path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        let other = store.add_hub("Amarr").expect("add");
        assert_eq!(store.hub_item_sells(hub).expect("sells"), BTreeMap::new());
        store
            .set_item_sell(hub, 35, SellMode::SellOrder)
            .expect("save 35");
        store
            .set_item_sell(hub, 34, SellMode::BuyOrders)
            .expect("save 34");
        store
            .set_item_sell(other, 34, SellMode::SellOrder)
            .expect("save other");
        assert_eq!(
            store.hub_item_sells(hub).expect("sells"),
            BTreeMap::from([(34, SellMode::BuyOrders), (35, SellMode::SellOrder)])
        );
        assert_eq!(
            store.hub_item_sells(other).expect("other sells"),
            BTreeMap::from([(34, SellMode::SellOrder)])
        );
        store
            .set_item_sell(hub, 34, SellMode::SellOrder)
            .expect("change 34");
        assert_eq!(
            store.hub_item_sells(hub).expect("sells"),
            BTreeMap::from([(34, SellMode::SellOrder), (35, SellMode::SellOrder)])
        );
        drop(store);

        let mut store = Store::open(&path, NOW + 1).expect("reopen").store;
        assert_eq!(
            store.hub_item_sells(hub).expect("sells"),
            BTreeMap::from([(34, SellMode::SellOrder), (35, SellMode::SellOrder)])
        );
        assert_eq!(
            store.hub_item_sells(other).expect("other sells"),
            BTreeMap::from([(34, SellMode::SellOrder)])
        );
        store.clear_item_sell(hub, 34).expect("clear 34");
        store.clear_item_sell(hub, 34).expect("clear absent");
        assert_eq!(
            store.hub_item_sells(hub).expect("sells"),
            BTreeMap::from([(35, SellMode::SellOrder)])
        );
    }

    #[test]
    fn a_missing_hub_has_no_item_sells_and_refuses_item_sell_writes() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store
            .set_item_sell(hub, 34, SellMode::SellOrder)
            .expect("sell");
        assert!(matches!(
            store.hub_item_sells(hub + 1),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.set_item_sell(hub + 1, 34, SellMode::BuyOrders),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.clear_item_sell(hub + 1, 34),
            Err(StoreError::NotFound)
        ));
        assert_eq!(
            store.hub_item_sells(hub).expect("sells"),
            BTreeMap::from([(34, SellMode::SellOrder)])
        );
    }

    #[test]
    fn deleting_a_hub_removes_its_item_sells() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store
            .set_item_sell(hub, 34, SellMode::SellOrder)
            .expect("sell");
        store.delete_hub(hub).expect("delete");
        let rows: i64 = store
            .conn
            .query_row("SELECT count(*) FROM hub_item_sells", [], |row| row.get(0))
            .expect("count");
        assert_eq!(rows, 0);
        assert!(matches!(
            store.hub_item_sells(hub),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn a_stored_item_sell_with_an_unknown_code_is_bad_data() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Jita").expect("add");
        store
            .set_item_sell(hub, 34, SellMode::BuyOrders)
            .expect("sell");
        store
            .conn
            .execute("PRAGMA ignore_check_constraints = ON", [])
            .expect("ignore checks");
        store
            .conn
            .execute(
                "UPDATE hub_item_sells SET sell_style = 5 WHERE hub = ?1 AND type_id = 34",
                params![hub],
            )
            .expect("break style");
        let err = store.hub_item_sells(hub).expect_err("bad style");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {err:?}");
        };
        assert!(what.contains("hub_item_sells"), "{what}");
        assert!(what.contains("sell_style"), "{what}");
        assert!(what.contains('5'), "{what}");
    }

    #[test]
    fn a_hub_starts_at_zero_margin_and_keeps_what_is_saved_across_a_reopen() {
        let (_dir, path, mut store) = open_temp();
        let first = store.add_hub("Amarr").expect("add");
        let second = store.add_hub("Dodixie").expect("add");
        assert_eq!(
            store.hub_margin(first).expect("read"),
            Some(Rate::from_ppm(0))
        );
        store.set_hub_margin(first, None).expect("none");
        assert_eq!(store.hub_margin(first).expect("read"), None);
        assert_eq!(
            store.hub_margin(second).expect("read"),
            Some(Rate::from_ppm(0))
        );
        store
            .set_hub_margin(second, Some(Rate::from_ppm(50_000)))
            .expect("five percent");
        drop(store);
        let mut store = Store::open(&path, NOW).expect("reopen").store;
        assert_eq!(store.hub_margin(first).expect("read"), None);
        assert_eq!(
            store.hub_margin(second).expect("read"),
            Some(Rate::from_ppm(50_000))
        );
    }

    #[test]
    fn a_new_hub_with_a_reused_id_starts_at_zero_margin() {
        let (_dir, _path, mut store) = open_temp();
        let kept = store.add_hub("Amarr").expect("add");
        store
            .set_hub_margin(kept, Some(Rate::from_ppm(100_000)))
            .expect("ten percent");
        let gone = store.add_hub("Dodixie").expect("add");
        store
            .set_hub_margin(gone, Some(Rate::from_ppm(300_000)))
            .expect("thirty percent");
        store.delete_hub(gone).expect("delete");
        let next = store.add_hub("Rens").expect("add");
        assert_eq!(next, gone);
        assert_eq!(
            store.hub_margin(next).expect("read"),
            Some(Rate::from_ppm(0))
        );
        assert_eq!(
            store.hub_margin(kept).expect("read"),
            Some(Rate::from_ppm(100_000))
        );
    }

    #[test]
    fn a_margin_needs_a_hub_and_a_stored_value_that_is_valid() {
        let (_dir, _path, mut store) = open_temp();
        let hub = store.add_hub("Amarr").expect("add");
        assert!(matches!(
            store.hub_margin(hub + 1),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.set_hub_margin(hub + 1, None),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.set_hub_margin(hub, Some(Rate::from_ppm(1_000_001))),
            Err(StoreError::TooLarge)
        ));
        for text in ["", "-1", "5%", "1000001"] {
            store
                .conn
                .execute(
                    "INSERT OR REPLACE INTO app_settings (key, value) VALUES (?1, ?2)",
                    params![format!("markets.margin.{hub}"), text],
                )
                .expect("break the margin");
            let err = store.hub_margin(hub).expect_err("bad margin");
            let StoreError::BadData(what) = err else {
                panic!("expected BadData, got {err:?}");
            };
            assert!(what.contains("markets.margin."), "{what}");
        }
    }
}
