//! The order-book reads of each trade hub over time.

use mop_core::industry::TypeId;
use rusqlite::{Row, params};

use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::{from_stored, to_stored_u64};

const HUB_READS: &str = "hub_reads";

/// The reads a hub and item needs before Dry and Flooded speak.
pub const NORMAL_READS: usize = 7;

/// One saved order-book read at a hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubRead {
    pub hub: u64,
    pub type_id: TypeId,
    /// Unix seconds of the read.
    pub at: i64,
    /// Units of the type listed for sale at the hub.
    pub listed_units: u64,
    /// How many sell orders made up `listed_units`.
    pub seller_count: u64,
    /// The player's units of the type sold at the hub in the last 7 days.
    pub your_7d_units: u64,
    /// The region's units of the type sold in the last 7 days.
    pub region_7d_units: u64,
}

/// The stored columns of one read: hub, type, time, listed units, sellers, the player's 7-day
/// units and the region's 7-day units.
type RawHubRead = (i64, i64, i64, i64, i64, i64, i64);

fn raw_hub_read(row: &Row<'_>) -> rusqlite::Result<RawHubRead> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
    ))
}

/// Turns a stored number back into its type, naming the whole key row when it does not fit.
fn read_stored<T: TryFrom<i64>>(value: i64, row: &str, column: &str) -> Result<T> {
    match from_stored::<T>(value, HUB_READS, 0, column) {
        Ok(parsed) => Ok(parsed),
        Err(_) => Err(StoreError::BadData(format!(
            "{HUB_READS} row {row}, column {column}: {value} is out of range"
        ))),
    }
}

fn hub_read_from_stored(raw: RawHubRead) -> Result<HubRead> {
    let (hub, type_id, at, listed_units, seller_count, your_7d_units, region_7d_units) = raw;
    let row = format!("{hub}/{type_id}/{at}");
    let hub: u64 = read_stored(hub, &row, "hub")?;
    let type_id: TypeId = read_stored(type_id, &row, "type_id")?;
    let at: i64 = read_stored(at, &row, "at")?;
    Ok(HubRead {
        hub,
        type_id,
        at,
        listed_units: read_stored(listed_units, &row, "listed_units")?,
        seller_count: read_stored(seller_count, &row, "seller_count")?,
        your_7d_units: read_stored(your_7d_units, &row, "your_7d_units")?,
        region_7d_units: read_stored(region_7d_units, &row, "region_7d_units")?,
    })
}

impl Store {
    /// Saves one read; a read already saved for this hub, item and time is ignored.
    pub fn save_hub_read(&mut self, read: &HubRead) -> Result<()> {
        let hub = to_stored_u64(read.hub)?;
        let type_id = i64::from(read.type_id);
        let at = read.at;
        let listed_units = to_stored_u64(read.listed_units)?;
        let seller_count = to_stored_u64(read.seller_count)?;
        let your_7d_units = to_stored_u64(read.your_7d_units)?;
        let region_7d_units = to_stored_u64(read.region_7d_units)?;
        self.conn.execute(
            "INSERT INTO hub_reads \
             (hub, type_id, at, listed_units, seller_count, your_7d_units, region_7d_units) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 \
             WHERE NOT EXISTS ( \
                 SELECT 1 FROM hub_reads WHERE hub = ?1 AND type_id = ?2 AND at = ?3 \
             )",
            params![
                hub,
                type_id,
                at,
                listed_units,
                seller_count,
                your_7d_units,
                region_7d_units,
            ],
        )?;
        Ok(())
    }

    /// The newest `limit` reads for a hub and item, oldest first.
    pub fn hub_reads(&self, hub: u64, type_id: TypeId, limit: u32) -> Result<Vec<HubRead>> {
        let hub_value = to_stored_u64(hub)?;
        let mut stmt = self.conn.prepare(
            "SELECT hub, type_id, at, listed_units, seller_count, your_7d_units, region_7d_units \
             FROM hub_reads WHERE hub = ?1 AND type_id = ?2 ORDER BY at DESC LIMIT ?3",
        )?;
        let raws = stmt
            .query_map(
                params![hub_value, i64::from(type_id), i64::from(limit)],
                raw_hub_read,
            )?
            .collect::<rusqlite::Result<Vec<RawHubRead>>>()?;
        let mut reads = raws
            .into_iter()
            .map(hub_read_from_stored)
            .collect::<Result<Vec<_>>>()?;
        reads.reverse();
        Ok(reads)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const TRITANIUM: TypeId = 34;
    const PYERITE: TypeId = 35;

    fn open_temp() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, 1_000).expect("open").store;
        (dir, path, store)
    }

    fn add_hub(store: &Store, id: i64, name: &str) {
        store
            .conn
            .execute(
                "INSERT INTO hubs (id, name, cargo_m3) VALUES (?1, ?2, 0)",
                params![id, name],
            )
            .expect("hub");
    }

    fn read(hub: u64, at: i64) -> HubRead {
        HubRead {
            hub,
            type_id: TRITANIUM,
            at,
            listed_units: 500,
            seller_count: 3,
            your_7d_units: 40,
            region_7d_units: 400,
        }
    }

    #[test]
    fn one_read_comes_back_as_saved() {
        let (_dir, _path, mut store) = open_temp();
        add_hub(&store, 1, "Jita");
        let saved = read(1, 1_000);
        store.save_hub_read(&saved).expect("save");

        let reads = store.hub_reads(1, TRITANIUM, 10).expect("reads");
        assert_eq!(reads, vec![saved]);
    }

    #[test]
    fn reads_come_back_oldest_first_and_normal_is_seven() {
        let (_dir, _path, mut store) = open_temp();
        add_hub(&store, 1, "Jita");
        for at in [1_000, 2_000, 3_000] {
            store.save_hub_read(&read(1, at)).expect("save");
        }

        let reads = store.hub_reads(1, TRITANIUM, 10).expect("reads");
        assert_eq!(
            reads.iter().map(|r| r.at).collect::<Vec<_>>(),
            vec![1_000, 2_000, 3_000]
        );
        assert_eq!(NORMAL_READS, 7);
        assert!(reads.len() < NORMAL_READS);

        let newest_two = store.hub_reads(1, TRITANIUM, 2).expect("newest two");
        assert_eq!(
            newest_two.iter().map(|r| r.at).collect::<Vec<_>>(),
            vec![2_000, 3_000]
        );
        assert!(store.hub_reads(1, TRITANIUM, 0).expect("zero").is_empty());
    }

    #[test]
    fn a_second_save_at_the_same_time_keeps_the_first_values() {
        let (_dir, _path, mut store) = open_temp();
        add_hub(&store, 1, "Jita");
        let first = read(1, 1_000);
        store.save_hub_read(&first).expect("first");
        let mut second = first;
        second.listed_units = 999;
        second.seller_count = 9;
        second.your_7d_units = 99;
        second.region_7d_units = 999;
        store.save_hub_read(&second).expect("second");

        let reads = store.hub_reads(1, TRITANIUM, 10).expect("reads");
        assert_eq!(reads, vec![first]);
    }

    #[test]
    fn a_read_with_zero_counts_is_kept() {
        let (_dir, _path, mut store) = open_temp();
        add_hub(&store, 1, "Jita");
        let zero = HubRead {
            hub: 1,
            type_id: TRITANIUM,
            at: 1_000,
            listed_units: 0,
            seller_count: 0,
            your_7d_units: 0,
            region_7d_units: 0,
        };
        store.save_hub_read(&zero).expect("save");

        assert_eq!(
            store.hub_reads(1, TRITANIUM, 10).expect("reads"),
            vec![zero]
        );
    }

    #[test]
    fn another_hub_or_item_sees_none_of_the_reads() {
        let (_dir, _path, mut store) = open_temp();
        add_hub(&store, 1, "Jita");
        add_hub(&store, 2, "Amarr");
        store.save_hub_read(&read(1, 1_000)).expect("save");
        let mut other_item = read(1, 1_000);
        other_item.type_id = PYERITE;
        store.save_hub_read(&other_item).expect("save other item");

        let hub_one = store.hub_reads(1, TRITANIUM, 10).expect("hub one");
        assert_eq!(hub_one, vec![read(1, 1_000)]);
        assert!(
            store
                .hub_reads(2, TRITANIUM, 10)
                .expect("hub two")
                .is_empty()
        );
        assert!(store.hub_reads(1, PYERITE, 10).expect("pyerite").len() == 1);
    }

    #[test]
    fn deleting_a_hub_removes_its_reads_and_leaves_the_others() {
        let (_dir, _path, mut store) = open_temp();
        add_hub(&store, 1, "Jita");
        add_hub(&store, 2, "Amarr");
        store.save_hub_read(&read(1, 1_000)).expect("save hub one");
        store.save_hub_read(&read(2, 1_000)).expect("save hub two");
        store
            .conn
            .execute("DELETE FROM hubs WHERE id = 1", [])
            .expect("delete hub");

        assert!(store.hub_reads(1, TRITANIUM, 10).expect("gone").is_empty());
        assert_eq!(
            store.hub_reads(2, TRITANIUM, 10).expect("left"),
            vec![read(2, 1_000)]
        );
    }

    #[test]
    fn a_value_above_the_largest_stored_integer_writes_nothing() {
        let (_dir, _path, mut store) = open_temp();
        add_hub(&store, 1, "Jita");
        let over = u64::try_from(i64::MAX).expect("max") + 1;
        let mut too_big = read(1, 1_000);
        too_big.listed_units = over;
        let err = store.save_hub_read(&too_big).expect_err("too large");
        assert!(matches!(err, StoreError::TooLarge), "{err:?}");
        assert!(store.hub_reads(1, TRITANIUM, 10).expect("reads").is_empty());

        let mut big_hub = read(1, 1_000);
        big_hub.hub = over;
        let err = store.save_hub_read(&big_hub).expect_err("too large hub");
        assert!(matches!(err, StoreError::TooLarge), "{err:?}");
    }

    #[test]
    fn a_negative_stored_count_is_bad_data_naming_the_row_and_column() {
        let (_dir, _path, mut store) = open_temp();
        add_hub(&store, 1, "Jita");
        store.save_hub_read(&read(1, 1_000)).expect("save");
        store
            .conn
            .execute("PRAGMA ignore_check_constraints = ON", [])
            .expect("ignore checks");
        store
            .conn
            .execute(
                "UPDATE hub_reads SET listed_units = -1 WHERE hub = 1 AND type_id = 34",
                [],
            )
            .expect("raw update");

        let err = store.hub_reads(1, TRITANIUM, 10).expect_err("bad data");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {err:?}");
        };
        assert!(what.contains("hub_reads"), "{what}");
        assert!(what.contains("1/34/1000"), "{what}");
        assert!(what.contains("listed_units"), "{what}");
    }
}
