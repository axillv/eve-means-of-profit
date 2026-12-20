//! A hub's 7-day sales, fees, net and purchases from kept wallet rows, with per-character and
//! per-item splits and each item's region volume for share.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_market::history::HistoryDay;

use crate::error::{Result, StoreError};
use crate::migrate::Store;

/// Seven days in seconds.
const WINDOW: i64 = 604_800;

/// One character's sales, fees and purchases over the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterSales {
    pub sales: Option<Money>,
    pub fees: Option<Money>,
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
    pub net: Option<Money>,
    pub purchases: Option<Money>,
    pub characters: BTreeMap<u64, CharacterSales>,
    pub items: BTreeMap<TypeId, ItemSales>,
}

impl Store {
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
            let transactions = self.kept_transactions(character)?;
            let journal = self.kept_journal(character)?;
            let has_transactions = !transactions.is_empty();
            let has_journal = !journal.is_empty();
            if !has_transactions && !has_journal {
                continue;
            }
            let mut sales = Money::ZERO;
            let mut purchases = Money::ZERO;
            for row in &transactions {
                if row.at < from || row.at > now {
                    continue;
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
            let mut fees = Money::ZERO;
            for row in &journal {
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
                fees = fees.checked_add(fee).ok_or(StoreError::TooLarge)?;
            }
            per_character.insert(
                character,
                CharacterSales {
                    sales: has_transactions.then_some(sales),
                    fees: has_journal.then_some(fees),
                    purchases: has_transactions.then_some(purchases),
                },
            );
        }
        let ids: Vec<u64> = selected.into_iter().collect();
        let sales = total(&ids, &per_character, |c| c.sales)?;
        let fees = total(&ids, &per_character, |c| c.fees)?;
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
            net,
            purchases,
            characters: per_character,
            items,
        })
    }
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
