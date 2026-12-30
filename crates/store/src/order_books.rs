//! The latest order book of each region and item, with the time it was fetched.

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_market::book::{Order, Range};
use rusqlite::{OptionalExtension, Row, params};

use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::price_history::flag_from_stored;
use crate::{from_stored, to_stored_u64};

const BOOKS: &str = "order_books";
const ORDERS: &str = "order_book_orders";

/// The latest order book of one region and item: when it was fetched and every order in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderBook {
    pub region: u32,
    pub type_id: TypeId,
    pub fetched_at: i64,
    pub orders: Vec<Order>,
}

/// ESI's text for how far an order reaches, the same text [`Range::parse`] reads back.
fn range_text(range: Range) -> String {
    match range {
        Range::Station => "station".to_owned(),
        Range::SolarSystem => "solarsystem".to_owned(),
        Range::Region => "region".to_owned(),
        Range::Jumps(jumps) => jumps.to_string(),
    }
}

/// The stored columns of one order: id, location, system, side, price, remaining volume and range.
type RawOrder = (i64, i64, i64, i64, i64, i64, String);

fn raw_order(row: &Row<'_>) -> rusqlite::Result<RawOrder> {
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

fn order_from_stored(region: u32, type_id: TypeId, raw: RawOrder) -> Result<Order> {
    let (order_id, location_id, system_id, is_buy, price, volume_remain, range) = raw;
    let range = Range::parse(&range).ok_or_else(|| {
        StoreError::BadData(format!(
            "{ORDERS} row {region}/{type_id}/{order_id}, column range: \"{range}\" is not a range"
        ))
    })?;
    Ok(Order {
        order_id: from_stored(order_id, ORDERS, order_id, "order_id")?,
        type_id,
        location_id: from_stored(location_id, ORDERS, order_id, "location_id")?,
        system_id: from_stored(system_id, ORDERS, order_id, "system_id")?,
        is_buy: flag_from_stored(is_buy, ORDERS, order_id, "is_buy")?,
        price: Money::from_ten_thousandths(price),
        volume_remain: from_stored(volume_remain, ORDERS, order_id, "volume_remain")?,
        range,
    })
}

fn write_order(
    conn: &rusqlite::Connection,
    region: u32,
    type_id: TypeId,
    order: &Order,
) -> Result<()> {
    conn.execute(
        "INSERT INTO order_book_orders \
         (region, type_id, order_id, location_id, system_id, is_buy, price, volume_remain, range) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            i64::from(region),
            i64::from(type_id),
            to_stored_u64(order.order_id)?,
            to_stored_u64(order.location_id)?,
            i64::from(order.system_id),
            i64::from(order.is_buy),
            order.price.ten_thousandths(),
            to_stored_u64(order.volume_remain)?,
            range_text(order.range),
        ],
    )?;
    Ok(())
}

impl Store {
    /// Replaces the region's book for the item with this fetch, all or nothing: the earlier book
    /// and its orders go, then the head and one row per order are written. An empty slice leaves a
    /// book with no orders. A row the store will refuse leaves the earlier book untouched. Can run
    /// inside [`Store::in_one_save`].
    pub fn save_order_book(
        &mut self,
        region: u32,
        type_id: TypeId,
        fetched_at: i64,
        orders: &[Order],
    ) -> Result<()> {
        let tx = self.conn.savepoint()?;
        tx.execute(
            "DELETE FROM order_book_orders WHERE region = ?1 AND type_id = ?2",
            params![i64::from(region), i64::from(type_id)],
        )?;
        tx.execute(
            "DELETE FROM order_books WHERE region = ?1 AND type_id = ?2",
            params![i64::from(region), i64::from(type_id)],
        )?;
        tx.execute(
            "INSERT INTO order_books (region, type_id, fetched_at) VALUES (?1, ?2, ?3)",
            params![i64::from(region), i64::from(type_id), fetched_at],
        )?;
        for order in orders {
            write_order(&tx, region, type_id, order)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The region's book for the item, or `None` when it was never saved.
    pub fn order_book(&self, region: u32, type_id: TypeId) -> Result<Option<OrderBook>> {
        let fetched_at: Option<i64> = self
            .conn
            .query_row(
                "SELECT fetched_at FROM order_books WHERE region = ?1 AND type_id = ?2",
                params![i64::from(region), i64::from(type_id)],
                |row| row.get(0),
            )
            .optional()?;
        let Some(fetched_at) = fetched_at else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare(
            "SELECT order_id, location_id, system_id, is_buy, price, volume_remain, range \
             FROM order_book_orders WHERE region = ?1 AND type_id = ?2 ORDER BY order_id",
        )?;
        let raws = stmt
            .query_map(params![i64::from(region), i64::from(type_id)], raw_order)?
            .collect::<rusqlite::Result<Vec<RawOrder>>>()?;
        let orders = raws
            .into_iter()
            .map(|raw| order_from_stored(region, type_id, raw))
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(OrderBook {
            region,
            type_id,
            fetched_at,
            orders,
        }))
    }

    /// Every book the region holds, by type.
    pub fn order_books(&self, region: u32) -> Result<Vec<OrderBook>> {
        let mut stmt = self
            .conn
            .prepare("SELECT type_id FROM order_books WHERE region = ?1 ORDER BY type_id")?;
        let types = stmt
            .query_map(params![i64::from(region)], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        let mut books = Vec::new();
        for type_value in types {
            let type_id: TypeId = from_stored(type_value, BOOKS, i64::from(region), "type_id")?;
            let Some(book) = self.order_book(region, type_id)? else {
                continue;
            };
            books.push(book);
        }
        Ok(books)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mop_market::history::HistoryDay;

    use super::*;

    const FORGE: u32 = 10_000_002;
    const DOMAIN: u32 = 10_000_043;
    const TRITANIUM: TypeId = 34;
    const PYERITE: TypeId = 35;
    const AMARR_VIII: u64 = 60_008_494;
    const AMARR_SYSTEM: u32 = 30_002_187;

    /// 750.25 ISK in ten-thousandths.
    const PRICE: i64 = 7_502_500;

    fn open_temp() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, 1_000).expect("open").store;
        (dir, path, store)
    }

    fn order(
        order_id: u64,
        location_id: u64,
        system_id: u32,
        is_buy: bool,
        price: Money,
        range: Range,
    ) -> Order {
        Order {
            order_id,
            type_id: TRITANIUM,
            location_id,
            system_id,
            is_buy,
            price,
            volume_remain: 1_000,
            range,
        }
    }

    /// An Amarr VIII sell order at 750.25 ISK, good in its solar system.
    fn amarr_order(order_id: u64) -> Order {
        order(
            order_id,
            AMARR_VIII,
            AMARR_SYSTEM,
            false,
            Money::from_ten_thousandths(PRICE),
            Range::SolarSystem,
        )
    }

    fn stored_order_rows(store: &Store) -> i64 {
        store
            .conn
            .query_row("SELECT COUNT(*) FROM order_book_orders", [], |row| {
                row.get(0)
            })
            .expect("count")
    }

    #[test]
    fn a_second_save_replaces_the_book_and_its_time() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_order_book(FORGE, TRITANIUM, 1_000, &[amarr_order(1)])
            .expect("first");
        store
            .save_order_book(FORGE, TRITANIUM, 2_000, &[amarr_order(2)])
            .expect("second");

        let books = store.order_books(FORGE).expect("books");
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].fetched_at, 2_000);
        assert_eq!(books[0].orders.len(), 1);
        let book = store
            .order_book(FORGE, TRITANIUM)
            .expect("book")
            .expect("the book");
        assert_eq!(book.fetched_at, 2_000);
        assert_eq!(stored_order_rows(&store), 1);
    }

    #[test]
    fn every_order_field_survives_a_round_trip() {
        let (_dir, _path, mut store) = open_temp();
        let orders = vec![
            order(
                1,
                AMARR_VIII,
                AMARR_SYSTEM,
                true,
                Money::from_ten_thousandths(PRICE),
                Range::SolarSystem,
            ),
            order(
                2,
                60_003_760,
                30_000_142,
                false,
                Money::from_ten_thousandths(123_456),
                Range::Station,
            ),
            order(
                3,
                60_008_494,
                AMARR_SYSTEM,
                true,
                Money::from_ten_thousandths(99_000),
                Range::Jumps(5),
            ),
        ];
        store
            .save_order_book(FORGE, TRITANIUM, 1_000, &orders)
            .expect("save");

        let book = store
            .order_book(FORGE, TRITANIUM)
            .expect("book")
            .expect("the book");
        assert_eq!(book.orders, orders);
        assert_eq!(book.orders[0].system_id, AMARR_SYSTEM);
        assert!(book.orders[0].is_buy);
        assert_eq!(book.orders[0].price, Money::from_ten_thousandths(PRICE));
        assert_eq!(book.orders[0].volume_remain, 1_000);
        assert_eq!(book.orders[0].range, Range::SolarSystem);
        assert_eq!(book.orders[1].range, Range::Station);
        assert_eq!(book.orders[2].range, Range::Jumps(5));
    }

    #[test]
    fn the_books_of_a_region_come_back_by_type() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_order_book(DOMAIN, TRITANIUM, 2_000, &[amarr_order(3)])
            .expect("domain");
        store
            .save_order_book(FORGE, PYERITE, 1_500, &[amarr_order(2)])
            .expect("pyerite");
        store
            .save_order_book(FORGE, TRITANIUM, 1_000, &[amarr_order(1)])
            .expect("tritanium");

        let forge = store.order_books(FORGE).expect("forge books");
        assert_eq!(
            forge.iter().map(|book| book.type_id).collect::<Vec<_>>(),
            vec![TRITANIUM, PYERITE]
        );
        assert_eq!(forge[0].fetched_at, 1_000);
        assert_eq!(forge[1].fetched_at, 1_500);
        let domain = store.order_books(DOMAIN).expect("domain books");
        assert_eq!(domain.len(), 1);
        assert_eq!(domain[0].type_id, TRITANIUM);
        assert_eq!(domain[0].region, DOMAIN);
    }

    #[test]
    fn an_empty_book_is_kept() {
        let (_dir, _path, mut store) = open_temp();
        assert_eq!(store.order_book(FORGE, TRITANIUM).expect("missing"), None);
        store
            .save_order_book(FORGE, TRITANIUM, 1_000, &[])
            .expect("save");

        let book = store
            .order_book(FORGE, TRITANIUM)
            .expect("book")
            .expect("the empty book");
        assert_eq!(book.fetched_at, 1_000);
        assert!(book.orders.is_empty());
        assert_eq!(store.order_books(FORGE).expect("books").len(), 1);
    }

    #[test]
    fn a_negative_price_writes_nothing_and_keeps_the_earlier_book() {
        let (_dir, _path, mut store) = open_temp();
        let good = amarr_order(1);
        store
            .save_order_book(FORGE, TRITANIUM, 1_000, std::slice::from_ref(&good))
            .expect("save");

        let mut bad = good.clone();
        bad.order_id = 2;
        bad.price = Money::from_ten_thousandths(-1);
        let result = store.save_order_book(FORGE, TRITANIUM, 2_000, &[bad]);

        assert!(matches!(result, Err(StoreError::Sqlite(_))), "{result:?}");
        let book = store
            .order_book(FORGE, TRITANIUM)
            .expect("book")
            .expect("the earlier book");
        assert_eq!(book.fetched_at, 1_000);
        assert_eq!(book.orders, vec![good]);
        assert_eq!(stored_order_rows(&store), 1);
    }

    /// Holds the file's write lock from a second connection for 200 ms.
    fn write_elsewhere(path: &std::path::Path) -> std::thread::JoinHandle<()> {
        let other = rusqlite::Connection::open(path).expect("second connection");
        other
            .execute_batch("BEGIN IMMEDIATE")
            .expect("the other write starts");
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            other.execute_batch("COMMIT").expect("the other write ends");
        })
    }

    #[test]
    fn a_save_on_its_own_waits_for_another_connections_write() {
        let (_dir, path, mut store) = open_temp();
        let day = HistoryDay {
            day: 20_000,
            average: Money::from_ten_thousandths(PRICE),
            highest: Money::from_ten_thousandths(PRICE),
            lowest: Money::from_ten_thousandths(PRICE),
            volume: 700,
            orders: 1,
        };

        let other = write_elsewhere(&path);
        store
            .save_order_book(FORGE, TRITANIUM, 1_000, &[amarr_order(1)])
            .expect("the book save waits");
        other.join().expect("the other writer");
        let other = write_elsewhere(&path);
        let written = store
            .save_day_history(TRITANIUM, FORGE, &[day])
            .expect("the history save waits");
        other.join().expect("the other writer");

        assert_eq!(written, 1);
        assert_eq!(stored_order_rows(&store), 1);
    }

    #[test]
    fn a_stored_range_that_is_not_a_range_is_bad_data() {
        let (_dir, _path, mut store) = open_temp();
        store
            .save_order_book(FORGE, TRITANIUM, 1_000, &[amarr_order(1)])
            .expect("save");
        store
            .conn
            .execute("UPDATE order_book_orders SET range = 'nowhere'", [])
            .expect("raw update");

        let err = store.order_book(FORGE, TRITANIUM).expect_err("bad data");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {err:?}");
        };
        assert!(what.contains("order_book_orders"), "{what}");
        assert!(what.contains("range"), "{what}");
        assert!(what.contains("nowhere"), "{what}");
    }
}
