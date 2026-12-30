//! A hub's 7-day sales, fees, net and purchases from kept wallet rows, with per-character and
//! per-item splits and each item's region volume for share.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_market::history::HistoryDay;
use rusqlite::params;

use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::to_stored_u64;
use crate::wallet::JournalRow;

/// Seven days in seconds.
const WINDOW: i64 = 604_800;

/// One character's sales, fees and purchases over the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterSales {
    pub sales: Option<Money>,
    pub fees: Option<Money>,
    pub unmatched_fees: Option<Money>,
    pub purchases: Option<Money>,
}

/// One item's units sold at the hub and, when known, the region's volume over the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSales {
    pub units: u64,
    pub region_units: Option<u64>,
}

/// A hub's totals and splits over the window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sales {
    pub sales: Option<Money>,
    pub fees: Option<Money>,
    pub unmatched_fees: Option<Money>,
    pub net: Option<Money>,
    pub purchases: Option<Money>,
    pub characters: BTreeMap<u64, CharacterSales>,
    pub items: BTreeMap<TypeId, ItemSales>,
}

/// When and where one of a character's orders was placed or repriced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub order_id: i64,
    pub location_id: i64,
    pub issued: i64,
}

impl Store {
    /// Keeps these placements; one already kept is left as it is.
    pub fn record_placements(&mut self, character_id: u64, rows: &[Placement]) -> Result<()> {
        let character = to_stored_u64(character_id)?;
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO order_placements (character_id, order_id, issued, location_id) \
                 VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
            )?;
            for row in rows {
                stmt.execute(params![
                    character,
                    row.order_id,
                    row.issued,
                    row.location_id
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The character's placements issued inside `from..=now`.
    fn placements_in_window(
        &self,
        character_id: u64,
        from: i64,
        now: i64,
    ) -> Result<Vec<Placement>> {
        let character = to_stored_u64(character_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT order_id, location_id, issued FROM order_placements \
             WHERE character_id = ?1 AND issued >= ?2 AND issued <= ?3",
        )?;
        let rows = stmt.query_map(params![character, from, now], |row| {
            Ok(Placement {
                order_id: row.get(0)?,
                location_id: row.get(1)?,
                issued: row.get(2)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(StoreError::from)
    }

    /// Every placement kept for the character, by issued time then order id.
    pub fn placements(&mut self, character_id: u64) -> Result<Vec<Placement>> {
        let character = to_stored_u64(character_id)?;
        let tx = self.read_tx()?;
        let rows = {
            let mut stmt = tx.prepare(
                "SELECT order_id, location_id, issued FROM order_placements \
                 WHERE character_id = ?1 ORDER BY issued, order_id",
            )?;
            let rows = stmt.query_map(params![character], |row| {
                Ok(Placement {
                    order_id: row.get(0)?,
                    location_id: row.get(1)?,
                    issued: row.get(2)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(rows)
    }

    /// A hub's 7-day sales, fees, net and purchases from the kept wallet rows of the selected
    /// characters, with per-character and per-item splits and 7-day region volume per item.
    pub fn hub_sales(
        &mut self,
        to_station: i64,
        source_station: i64,
        characters: &[u64],
        region: u32,
        now: i64,
    ) -> Result<Sales> {
        let from = now.checked_sub(WINDOW).ok_or(StoreError::TooLarge)?;
        let selected: BTreeSet<u64> = characters.iter().copied().collect();
        if selected.is_empty() {
            return Ok(Sales::default());
        }
        let mut per_character = BTreeMap::new();
        let mut item_units: BTreeMap<TypeId, u64> = BTreeMap::new();
        for &character in &selected {
            if let Some(sales) = self.character_hub_sales(
                character,
                to_station,
                source_station,
                from,
                now,
                &mut item_units,
            )? {
                per_character.insert(character, sales);
            }
        }
        let ids: Vec<u64> = selected.into_iter().collect();
        let sales = total(&ids, &per_character, |c| c.sales)?;
        let fees = total(&ids, &per_character, |c| c.fees)?;
        let unmatched_fees = total(&ids, &per_character, |c| c.unmatched_fees)?;
        let purchases = total(&ids, &per_character, |c| c.purchases)?;
        let net = match (sales, fees) {
            (Some(sales), Some(fees)) => Some(sales.checked_sub(fees).ok_or(StoreError::TooLarge)?),
            _ => None,
        };
        let mut items = BTreeMap::new();
        for (type_id, units) in item_units {
            let days = self.day_history(type_id, region)?;
            items.insert(
                type_id,
                ItemSales {
                    units,
                    region_units: region_units(&days)?,
                },
            );
        }
        Ok(Sales {
            sales,
            fees,
            unmatched_fees,
            net,
            purchases,
            characters: per_character,
            items,
        })
    }

    /// One character's sales, fees and purchases over the window; `None` when neither wallet side
    /// has rows.
    fn character_hub_sales(
        &mut self,
        character: u64,
        to_station: i64,
        source_station: i64,
        from: i64,
        now: i64,
        item_units: &mut BTreeMap<TypeId, u64>,
    ) -> Result<Option<CharacterSales>> {
        let transactions = self.kept_transactions(character)?;
        let journal = self.kept_journal(character)?;
        let placements = self.placements_in_window(character, from, now)?;
        let has_transactions = !transactions.is_empty();
        let has_journal = !journal.is_empty();
        if !has_transactions && !has_journal {
            return Ok(None);
        }
        let mut sales = Money::ZERO;
        let mut purchases = Money::ZERO;
        let mut sell_stations: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        for row in &transactions {
            if row.at < from || row.at > now {
                continue;
            }
            if !row.is_buy {
                add_station(&mut sell_stations, row.at, row.location_id);
            }
            if !row.is_buy && row.location_id == to_station {
                let amount = row
                    .unit_price
                    .checked_mul_qty(u64::from(row.quantity))
                    .ok_or(StoreError::TooLarge)?;
                sales = sales.checked_add(amount).ok_or(StoreError::TooLarge)?;
                let units = item_units.entry(row.type_id).or_insert(0);
                *units = units
                    .checked_add(u64::from(row.quantity))
                    .ok_or(StoreError::TooLarge)?;
            } else if row.is_buy && row.location_id == source_station {
                let amount = row
                    .unit_price
                    .checked_mul_qty(u64::from(row.quantity))
                    .ok_or(StoreError::TooLarge)?;
                purchases = purchases.checked_add(amount).ok_or(StoreError::TooLarge)?;
            }
        }
        let mut placement_stations: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        for placement in &placements {
            add_station(
                &mut placement_stations,
                placement.issued,
                placement.location_id,
            );
        }
        let (fees, unmatched_fees) = fee_totals(
            &journal,
            &sell_stations,
            &placement_stations,
            to_station,
            from,
            now,
        )?;
        Ok(Some(CharacterSales {
            sales: has_transactions.then_some(sales),
            fees: has_journal.then_some(fees),
            unmatched_fees: has_journal.then_some(unmatched_fees),
            purchases: has_transactions.then_some(purchases),
        }))
    }
}

/// Notes that something happened at `location_id` in the second `at`.
fn add_station(stations: &mut BTreeMap<i64, BTreeSet<i64>>, at: i64, location_id: i64) {
    stations.entry(at).or_default().insert(location_id);
}

/// The fees paid at `to_station` and the fees that cannot be tied to one station, over the window.
fn fee_totals(
    journal: &[JournalRow],
    sell_stations: &BTreeMap<i64, BTreeSet<i64>>,
    placement_stations: &BTreeMap<i64, BTreeSet<i64>>,
    to_station: i64,
    from: i64,
    now: i64,
) -> Result<(Money, Money)> {
    let mut fees = Money::ZERO;
    let mut unmatched_fees = Money::ZERO;
    for row in journal {
        if row.at < from || row.at > now {
            continue;
        }
        if !is_fee(&row.ref_type) {
            continue;
        }
        let amount = row.amount.ok_or_else(|| {
            StoreError::BadData(format!("wallet journal id {}: fee has no amount", row.id))
        })?;
        let fee = Money::ZERO
            .checked_sub(amount)
            .ok_or(StoreError::TooLarge)?;
        let stations = if row.ref_type == "transaction_tax" {
            sell_stations.get(&row.at)
        } else {
            placement_stations.get(&row.at)
        };
        let station = stations
            .filter(|stations| stations.len() == 1)
            .and_then(|stations| stations.first().copied());
        match station {
            Some(station) if station == to_station => {
                fees = fees.checked_add(fee).ok_or(StoreError::TooLarge)?;
            }
            Some(_) => {}
            None => {
                unmatched_fees = unmatched_fees
                    .checked_add(fee)
                    .ok_or(StoreError::TooLarge)?;
            }
        }
    }
    Ok((fees, unmatched_fees))
}

/// True for the journal reference types that count once as a fee or tax.
fn is_fee(ref_type: &str) -> bool {
    matches!(
        ref_type,
        "broker_fee" | "brokers_fee" | "relist_fee" | "transaction_tax"
    )
}

/// The sum of one side over the selected characters, only when every one has that side present.
fn total(
    ids: &[u64],
    characters: &BTreeMap<u64, CharacterSales>,
    pick: impl Fn(&CharacterSales) -> Option<Money>,
) -> Result<Option<Money>> {
    let mut sum = Money::ZERO;
    for id in ids {
        let Some(side) = characters.get(id).and_then(&pick) else {
            return Ok(None);
        };
        sum = sum.checked_add(side).ok_or(StoreError::TooLarge)?;
    }
    Ok(Some(sum))
}

/// The region's volume over the 7 days ending at the newest saved day; `None` when empty.
fn region_units(days: &[HistoryDay]) -> Result<Option<u64>> {
    let Some(max_day) = days.iter().map(|day| day.day).max() else {
        return Ok(None);
    };
    let first = max_day.checked_sub(6).ok_or(StoreError::TooLarge)?;
    let mut units: u64 = 0;
    for day in days {
        if day.day >= first && day.day <= max_day {
            units = units.checked_add(day.volume).ok_or(StoreError::TooLarge)?;
        }
    }
    Ok(Some(units))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::wallet::{JournalRow, TransactionRow};

    const NOW: i64 = 1_800_000_000;
    const TO_STATION: i64 = 60_008_494;
    const SOURCE_STATION: i64 = 60_003_760;
    const REGION: u32 = 10_000_002;

    fn open_temp() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, 1_000).expect("open").store;
        (dir, path, store)
    }

    fn transaction(
        id: i64,
        at: i64,
        is_buy: bool,
        location_id: i64,
        quantity: u32,
        type_id: TypeId,
        unit_price: i64,
    ) -> TransactionRow {
        TransactionRow {
            transaction_id: id,
            at,
            client_id: 1,
            is_buy,
            is_personal: false,
            journal_ref_id: 1,
            location_id,
            quantity,
            type_id,
            unit_price: Money::from_ten_thousandths(unit_price),
        }
    }

    fn placement(order_id: i64, location_id: i64, issued: i64) -> Placement {
        Placement {
            order_id,
            location_id,
            issued,
        }
    }

    fn journal(
        id: i64,
        at: i64,
        ref_type: &str,
        amount: Option<i64>,
        tax: Option<i64>,
    ) -> JournalRow {
        JournalRow {
            id,
            at,
            ref_type: ref_type.to_owned(),
            ref_id: None,
            first_party_id: None,
            second_party_id: None,
            amount: amount.map(Money::from_ten_thousandths),
            balance: None,
            reason: None,
            tax: tax.map(Money::from_ten_thousandths),
            tax_receiver_id: None,
            context_id: None,
            context_id_type: None,
            description: String::new(),
        }
    }

    fn history_day(day: i64, volume: u64) -> HistoryDay {
        HistoryDay {
            day,
            average: Money::ZERO,
            highest: Money::ZERO,
            lowest: Money::ZERO,
            volume,
            orders: 1,
        }
    }

    #[test]
    fn placements_are_read_back_by_issued_then_order_id() {
        let (_dir, _path, mut store) = open_temp();
        store
            .record_placements(
                9001,
                &[
                    placement(20, 300, 50),
                    placement(10, 200, 40),
                    placement(15, 100, 40),
                ],
            )
            .expect("record 9001");
        store
            .record_placements(9002, &[placement(30, 400, 30)])
            .expect("record 9002");
        assert_eq!(
            store.placements(9001).expect("read 9001"),
            vec![
                placement(10, 200, 40),
                placement(15, 100, 40),
                placement(20, 300, 50),
            ]
        );
        assert!(store.placements(9003).expect("read 9003").is_empty());
    }

    #[test]
    fn the_window_includes_both_ends() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_transactions(
                9001,
                1_000,
                &[
                    transaction(1, NOW - 604_801, false, TO_STATION, 5, 34, 100_000),
                    transaction(2, NOW - 604_800, false, TO_STATION, 2, 34, 100_000),
                    transaction(3, NOW, false, TO_STATION, 3, 35, 200_000),
                    transaction(4, NOW + 1, false, TO_STATION, 7, 34, 100_000),
                ],
            )
            .expect("save");
        let sales = store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001], REGION, NOW)
            .expect("sales");
        assert_eq!(sales.sales, Some(Money::from_ten_thousandths(800_000)));
        let units: Vec<(TypeId, u64)> = sales
            .items
            .iter()
            .map(|(type_id, item)| (*type_id, item.units))
            .collect();
        assert_eq!(units, [(34, 2), (35, 3)]);
    }

    #[test]
    fn the_journal_window_includes_both_ends() {
        let from = NOW - 604_800;
        let journal_rows = vec![
            journal(1, from - 1, "transaction_tax", Some(-100_000), None),
            journal(2, from, "transaction_tax", Some(-200_000), None),
            journal(3, NOW, "transaction_tax", Some(-300_000), None),
            journal(4, NOW + 1, "transaction_tax", Some(-400_000), None),
        ];
        let sell_stations = BTreeMap::from([
            (from - 1, BTreeSet::from([TO_STATION])),
            (from, BTreeSet::from([TO_STATION])),
            (NOW, BTreeSet::from([TO_STATION])),
            (NOW + 1, BTreeSet::from([TO_STATION])),
        ]);
        let (fees, unmatched) = fee_totals(
            &journal_rows,
            &sell_stations,
            &BTreeMap::new(),
            TO_STATION,
            from,
            NOW,
        )
        .expect("fee totals");
        assert_eq!(fees, Money::from_ten_thousandths(500_000));
        assert_eq!(unmatched, Money::ZERO);
    }

    #[test]
    fn character_and_item_splits_add_up_to_the_totals() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_transactions(
                9001,
                1_000,
                &[
                    transaction(1, NOW - 10, false, TO_STATION, 10, 34, 100_000),
                    transaction(2, NOW - 5, true, SOURCE_STATION, 4, 34, 50_000),
                ],
            )
            .expect("save 9001");
        store
            .save_transactions(
                9002,
                1_000,
                &[
                    transaction(3, NOW - 9, false, TO_STATION, 5, 34, 100_000),
                    transaction(4, NOW - 8, false, TO_STATION, 2, 35, 200_000),
                    transaction(5, NOW - 4, true, TO_STATION, 9, 35, 10_000),
                ],
            )
            .expect("save 9002");
        let sales = store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001, 9002], REGION, NOW)
            .expect("sales");
        assert_eq!(sales.sales, Some(Money::from_ten_thousandths(1_900_000)));
        assert_eq!(sales.purchases, Some(Money::from_ten_thousandths(200_000)));
        assert_eq!(
            sales.characters.get(&9001).map(|c| c.sales),
            Some(Some(Money::from_ten_thousandths(1_000_000)))
        );
        assert_eq!(
            sales.characters.get(&9002).map(|c| c.sales),
            Some(Some(Money::from_ten_thousandths(900_000)))
        );
        let units: Vec<(TypeId, u64)> = sales
            .items
            .iter()
            .map(|(type_id, item)| (*type_id, item.units))
            .collect();
        assert_eq!(units, [(34, 15), (35, 2)]);
    }

    #[test]
    fn fees_are_counted_once_for_unique_characters() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_transactions(
                9001,
                1_000,
                &[transaction(1, NOW - 10, false, TO_STATION, 10, 34, 100_000)],
            )
            .expect("save 9001 sales");
        store
            .save_transactions(
                9002,
                1_000,
                &[transaction(2, NOW - 10, false, TO_STATION, 10, 34, 100_000)],
            )
            .expect("save 9002 sales");
        store
            .save_journal(
                9001,
                1_000,
                &[
                    journal(1, NOW - 10, "brokers_fee", Some(-1_000_000), None),
                    journal(2, NOW - 10, "transaction_tax", Some(-300_000), None),
                    journal(3, NOW - 10, "relist_fee", Some(-200_000), None),
                    journal(
                        4,
                        NOW - 10,
                        "market_transaction",
                        Some(-2_000_000),
                        Some(500_000),
                    ),
                ],
            )
            .expect("save 9001 journal");
        store
            .save_journal(
                9002,
                1_000,
                &[journal(5, NOW - 10, "broker_fee", Some(-400_000), None)],
            )
            .expect("save 9002 journal");
        store
            .save_journal(
                9003,
                1_000,
                &[journal(6, NOW - 10, "brokers_fee", Some(-9_000_000), None)],
            )
            .expect("save 9003 journal");
        store
            .record_placements(9001, &[placement(55, TO_STATION, NOW - 10)])
            .expect("placements 9001");
        store
            .record_placements(9002, &[placement(56, TO_STATION, NOW - 10)])
            .expect("placements 9002");
        let sales = store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001, 9002, 9001], REGION, NOW)
            .expect("sales");
        assert_eq!(
            sales.characters.get(&9001).map(|c| c.fees),
            Some(Some(Money::from_ten_thousandths(1_500_000)))
        );
        assert_eq!(
            sales.characters.get(&9002).map(|c| c.fees),
            Some(Some(Money::from_ten_thousandths(400_000)))
        );
        assert_eq!(sales.fees, Some(Money::from_ten_thousandths(1_900_000)));
        assert_eq!(sales.net, Some(Money::from_ten_thousandths(100_000)));
        assert!(!sales.characters.contains_key(&9003));
    }

    #[test]
    fn a_hub_counts_only_the_fees_paid_at_its_station() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_transactions(
                9001,
                1_000,
                &[
                    transaction(1, NOW - 100, false, TO_STATION, 1, 34, 5_000_000_000_000),
                    transaction(
                        2,
                        NOW - 200,
                        false,
                        SOURCE_STATION,
                        1,
                        34,
                        20_000_000_000_000,
                    ),
                ],
            )
            .expect("save transactions");
        store
            .save_journal(
                9001,
                1_000,
                &[
                    journal(
                        1,
                        NOW - 100,
                        "transaction_tax",
                        Some(-168_750_000_000),
                        None,
                    ),
                    journal(
                        2,
                        NOW - 200,
                        "transaction_tax",
                        Some(-675_000_000_000),
                        None,
                    ),
                    journal(3, NOW - 300, "brokers_fee", Some(-50_000_000_000), None),
                    journal(4, NOW - 400, "brokers_fee", Some(-10_000_000_000), None),
                ],
            )
            .expect("save journal");
        store
            .record_placements(9001, &[placement(55, TO_STATION, NOW - 300)])
            .expect("placements");

        let sales = store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001], REGION, NOW)
            .expect("sales");
        assert_eq!(
            sales.sales,
            Some(Money::from_ten_thousandths(5_000_000_000_000))
        );
        assert_eq!(
            sales.fees,
            Some(Money::from_ten_thousandths(218_750_000_000))
        );
        assert_eq!(
            sales.unmatched_fees,
            Some(Money::from_ten_thousandths(10_000_000_000))
        );
        assert_eq!(
            sales.net,
            Some(Money::from_ten_thousandths(4_781_250_000_000))
        );
        assert_eq!(
            sales
                .characters
                .get(&9001)
                .map(|c| (c.fees, c.unmatched_fees)),
            Some((
                Some(Money::from_ten_thousandths(218_750_000_000)),
                Some(Money::from_ten_thousandths(10_000_000_000)),
            ))
        );

        let swapped = store
            .hub_sales(SOURCE_STATION, TO_STATION, &[9001], REGION, NOW)
            .expect("sales");
        assert_eq!(
            swapped.sales,
            Some(Money::from_ten_thousandths(20_000_000_000_000))
        );
        assert_eq!(
            swapped.fees,
            Some(Money::from_ten_thousandths(675_000_000_000))
        );
        assert_eq!(
            swapped.unmatched_fees,
            Some(Money::from_ten_thousandths(10_000_000_000))
        );
        assert_eq!(
            swapped.net,
            Some(Money::from_ten_thousandths(19_325_000_000_000))
        );
    }

    #[test]
    fn a_tax_at_a_time_with_two_sell_stations_is_unmatched() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_transactions(
                9001,
                1_000,
                &[
                    transaction(1, NOW - 100, false, TO_STATION, 1, 34, 100_000),
                    transaction(2, NOW - 100, false, SOURCE_STATION, 1, 34, 200_000),
                ],
            )
            .expect("save transactions");
        store
            .save_journal(
                9001,
                1_000,
                &[journal(
                    1,
                    NOW - 100,
                    "transaction_tax",
                    Some(-300_000),
                    None,
                )],
            )
            .expect("save journal");
        let sales = store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001], REGION, NOW)
            .expect("sales");
        assert_eq!(sales.fees, Some(Money::ZERO));
        assert_eq!(
            sales.unmatched_fees,
            Some(Money::from_ten_thousandths(300_000))
        );
        assert_eq!(sales.net, Some(Money::from_ten_thousandths(100_000)));
    }

    #[test]
    fn another_characters_sale_or_placement_in_the_same_second_never_matches() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_transactions(
                9002,
                1_000,
                &[transaction(1, NOW - 100, false, TO_STATION, 1, 34, 100_000)],
            )
            .expect("save other transactions");
        store
            .record_placements(9002, &[placement(55, TO_STATION, NOW - 200)])
            .expect("placements other");
        store
            .save_transactions(
                9001,
                1_000,
                &[transaction(
                    2,
                    NOW - 300,
                    false,
                    SOURCE_STATION,
                    1,
                    34,
                    100_000,
                )],
            )
            .expect("save transactions");
        store
            .save_journal(
                9001,
                1_000,
                &[
                    journal(1, NOW - 100, "transaction_tax", Some(-300_000), None),
                    journal(2, NOW - 200, "brokers_fee", Some(-400_000), None),
                ],
            )
            .expect("save journal");
        let sales = store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001], REGION, NOW)
            .expect("sales");
        assert_eq!(sales.fees, Some(Money::ZERO));
        assert_eq!(
            sales.unmatched_fees,
            Some(Money::from_ten_thousandths(700_000))
        );
    }

    #[test]
    fn an_order_repriced_at_two_times_matches_both_fees_and_repeats_change_nothing() {
        let (_dir, _path, mut store) = open_temp();
        let placements = [
            placement(55, TO_STATION, NOW - 300),
            placement(55, TO_STATION, NOW - 200),
        ];
        store
            .record_placements(9001, &placements)
            .expect("record placements");
        let revision = store.revision();
        store
            .record_placements(9001, &placements)
            .expect("record placements again");
        assert_eq!(store.revision(), revision);
        store
            .save_journal(
                9001,
                1_000,
                &[
                    journal(1, NOW - 300, "brokers_fee", Some(-50_000_000_000), None),
                    journal(2, NOW - 200, "brokers_fee", Some(-20_000_000_000), None),
                ],
            )
            .expect("save journal");
        let sales = store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001], REGION, NOW)
            .expect("sales");
        assert_eq!(
            sales.characters.get(&9001).map(|c| c.fees),
            Some(Some(Money::from_ten_thousandths(70_000_000_000)))
        );
        assert_eq!(
            sales.fees,
            Some(Money::from_ten_thousandths(70_000_000_000))
        );
        assert_eq!(sales.unmatched_fees, Some(Money::ZERO));
    }

    #[test]
    fn region_volume_sums_the_newest_seven_days() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_transactions(
                9001,
                1_000,
                &[
                    transaction(1, NOW - 10, false, TO_STATION, 15, 34, 100_000),
                    transaction(2, NOW - 9, false, TO_STATION, 2, 35, 200_000),
                ],
            )
            .expect("save");
        let volumes = [1000, 10, 20, 30, 40, 50, 60, 70];
        let rows: Vec<(TypeId, HistoryDay)> = (0..volumes.len())
            .map(|i| {
                let day = 20_477 + i64::try_from(i).expect("index");
                let volume = volumes.get(i).copied().expect("volume");
                (34, history_day(day, volume))
            })
            .collect();
        store.add_day_history(REGION, &rows).expect("history");
        store
            .add_day_history(REGION + 1, &[(34, history_day(20_484, 99_999))])
            .expect("other region");
        let sales = store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001], REGION, NOW)
            .expect("sales");
        assert_eq!(
            sales.items.get(&34),
            Some(&ItemSales {
                units: 15,
                region_units: Some(280),
            })
        );
        assert_eq!(
            sales.items.get(&35),
            Some(&ItemSales {
                units: 2,
                region_units: None,
            })
        );
    }

    #[test]
    fn reading_sales_writes_nothing() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_transactions(
                9001,
                1_000,
                &[transaction(1, NOW - 10, false, TO_STATION, 10, 34, 100_000)],
            )
            .expect("save transactions");
        store
            .save_journal(
                9001,
                1_000,
                &[journal(1, NOW - 10, "brokers_fee", Some(-100_000), None)],
            )
            .expect("save journal");
        store
            .add_day_history(REGION, &[(34, history_day(20_484, 70))])
            .expect("history");
        let revision = store.revision();
        let journal_before = store.kept_journal(9001).expect("read journal");
        let transactions_before = store.kept_transactions(9001).expect("read transactions");
        store
            .hub_sales(TO_STATION, SOURCE_STATION, &[9001], REGION, NOW)
            .expect("sales");
        assert_eq!(store.revision(), revision);
        assert_eq!(
            store.kept_journal(9001).expect("read journal"),
            journal_before
        );
        assert_eq!(
            store.kept_transactions(9001).expect("read transactions"),
            transactions_before
        );
    }
}
