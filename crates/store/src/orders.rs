//! The player's own live market orders at one station, grouped by item and side.

use std::collections::BTreeMap;

use mop_core::industry::TypeId;
use mop_core::money::Money;
use rusqlite::params;

use crate::error::Result;
use crate::migrate::Store;
use crate::{bad_code, from_stored};

const ORDERS: &str = "order_state";

/// One of the player's live market orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnOrder {
    pub order_id: i64,
    pub character_id: u64,
    pub price: Money,
    pub volume_remain: u64,
}

/// The player's live sell and buy orders at one station, by item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StationOrders {
    pub sells: BTreeMap<TypeId, Vec<OwnOrder>>,
    pub buys: BTreeMap<TypeId, Vec<OwnOrder>>,
}

impl Store {
    /// The player's sell and buy orders at one station for the selected characters.
    /// An empty character list selects nothing.
    pub fn station_orders(&self, station: i64, characters: &[u64]) -> Result<StationOrders> {
        let mut orders = StationOrders::default();
        if characters.is_empty() {
            return Ok(orders);
        }
        let mut stmt = self.conn.prepare(
            "SELECT order_id, type_id, character_id, is_buy, price, volume_remain \
             FROM order_state WHERE location_id = ?1 ORDER BY type_id, order_id",
        )?;
        let rows = stmt.query_map(params![station], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
            ))
        })?;
        for row in rows {
            let (order_id, type_id, character_id, is_buy, price, volume_remain) = row?;
            let character_id: u64 = from_stored(character_id, ORDERS, order_id, "character_id")?;
            if !characters.contains(&character_id) {
                continue;
            }
            let type_id: TypeId = from_stored(type_id, ORDERS, order_id, "type_id")?;
            let price = Money::from_ten_thousandths(price);
            let volume_remain: u64 = from_stored(volume_remain, ORDERS, order_id, "volume_remain")?;
            let order = OwnOrder {
                order_id,
                character_id,
                price,
                volume_remain,
            };
            match is_buy {
                0 => orders.sells.entry(type_id).or_default().push(order),
                1 => orders.buys.entry(type_id).or_default().push(order),
                code => return Err(bad_code(ORDERS, order_id, "is_buy", code)),
            }
        }
        Ok(orders)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::changes::OrderRow;

    const CHARACTER: u64 = 90_000_001;
    const OTHER: u64 = 90_000_002;
    const STATION: i64 = 60_003_760;
    const OTHER_STATION: i64 = 60_008_494;

    fn open_temp() -> (TempDir, Store) {
        let dir = TempDir::new().expect("a temp folder");
        let store = Store::open(&dir.path().join("eve.db"), 1_000)
            .expect("the store opens")
            .store;
        (dir, store)
    }

    fn money(count: i64) -> Money {
        Money::from_ten_thousandths(count)
    }

    fn order(
        order_id: i64,
        type_id: TypeId,
        place: i64,
        is_buy: bool,
        price: i64,
        volume_remain: u64,
    ) -> OrderRow {
        OrderRow {
            order_id,
            type_id,
            location_id: place,
            is_buy,
            price: money(price),
            volume_remain,
        }
    }

    fn ids(orders: &[OwnOrder]) -> Vec<i64> {
        orders.iter().map(|order| order.order_id).collect()
    }

    #[test]
    fn splits_sides_and_groups_by_type() {
        let (_dir, mut store) = open_temp();
        store
            .record_orders(
                CHARACTER,
                1_000,
                &[
                    order(11, 34, STATION, false, 57_500, 1_000),
                    order(13, 34, STATION, false, 60_000, 250),
                    order(14, 35, STATION, false, 43_000, 100),
                    order(12, 35, STATION, true, 41_000, 500),
                ],
            )
            .expect("orders are recorded");
        let orders = store
            .station_orders(STATION, &[CHARACTER])
            .expect("orders are read");
        assert_eq!(ids(&orders.sells[&34]), vec![11, 13]);
        assert_eq!(ids(&orders.sells[&35]), vec![14]);
        assert_eq!(ids(&orders.buys[&35]), vec![12]);
        assert!(!orders.buys.contains_key(&34));
        assert_eq!(orders.sells.len(), 2);
        assert_eq!(orders.buys.len(), 1);
    }

    #[test]
    fn reads_fields_and_price() {
        let (_dir, mut store) = open_temp();
        store
            .record_orders(
                CHARACTER,
                1_000,
                &[order(31, 34, STATION, false, 4_786_000, 700)],
            )
            .expect("the order is recorded");
        let orders = store
            .station_orders(STATION, &[CHARACTER])
            .expect("orders are read");
        let read = orders.sells[&34][0];
        assert_eq!(
            read,
            OwnOrder {
                order_id: 31,
                character_id: CHARACTER,
                price: Money::from_ten_thousandths(4_786_000),
                volume_remain: 700,
            }
        );
        assert_eq!(read.price.ten_thousandths(), 4_786_000);
        assert_eq!(read.price.to_plain(), "478.6");
    }

    #[test]
    fn filters_by_station_and_characters() {
        let (_dir, mut store) = open_temp();
        store
            .record_orders(
                CHARACTER,
                1_000,
                &[
                    order(21, 34, STATION, false, 57_500, 1_000),
                    order(22, 34, OTHER_STATION, false, 57_500, 1_000),
                ],
            )
            .expect("the first character's orders are recorded");
        store
            .record_orders(
                OTHER,
                1_000,
                &[order(23, 34, STATION, false, 57_500, 1_000)],
            )
            .expect("the second character's orders are recorded");
        let one = store
            .station_orders(STATION, &[CHARACTER])
            .expect("orders are read");
        assert_eq!(ids(&one.sells[&34]), vec![21]);
        let both = store
            .station_orders(STATION, &[CHARACTER, OTHER])
            .expect("orders are read");
        assert_eq!(ids(&both.sells[&34]), vec![21, 23]);
    }

    #[test]
    fn empty_characters_select_nothing() {
        let (_dir, mut store) = open_temp();
        store
            .record_orders(
                CHARACTER,
                1_000,
                &[order(41, 34, STATION, false, 57_500, 1_000)],
            )
            .expect("an order is recorded");
        let orders = store.station_orders(STATION, &[]).expect("nothing is read");
        assert_eq!(orders, StationOrders::default());
    }

    #[test]
    fn reading_does_not_change_the_revision() {
        let (_dir, mut store) = open_temp();
        store
            .record_orders(
                CHARACTER,
                1_000,
                &[order(51, 34, STATION, false, 57_500, 1_000)],
            )
            .expect("an order is recorded");
        let before = store.revision();
        let orders = store
            .station_orders(STATION, &[CHARACTER])
            .expect("orders are read");
        assert_eq!(ids(&orders.sells[&34]), vec![51]);
        assert_eq!(store.revision(), before);
    }
}
