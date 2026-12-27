//! The file that keeps the markets read for the Orders page.
//!
//! It is not part of the player's own data: everything in it can be read again, so a missing or
//! damaged file is an empty one, and the next update writes it anew.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_market::book::{Order, Range};
use mop_store::OrderBook;
use serde_json::{Value, json};

/// The file's name in the data folder.
pub const FILE: &str = "order-books.json";
/// The form of the file. A file in another form is read as an empty one.
const VERSION: u64 = 1;

/// The books read for the page, and which of their orders are the player's own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    pub books: BTreeMap<(u32, TypeId), OrderBook>,
    /// The player's own orders at the time of the reads, also those of a corporation. One that has
    /// sold out since is still in its book.
    pub own: BTreeSet<u64>,
}

impl Kept {
    /// Reads the file; a missing or damaged one gives no books.
    pub fn read(path: &Path) -> Kept {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| parse(&value))
            .unwrap_or_default()
    }

    /// Writes the file beside its old one and then puts it in place, so a write that is cut short
    /// leaves the old file.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let fresh = path.with_extension("json.new");
        std::fs::write(&fresh, self.to_value().to_string())?;
        std::fs::rename(&fresh, path)
    }

    /// Drops the books of markets no open order needs, and then the own orders in no kept book.
    pub fn keep_only(&mut self, wanted: &[(u32, TypeId)]) {
        self.books.retain(|key, _| wanted.contains(key));
        let held: BTreeSet<u64> = self
            .books
            .values()
            .flat_map(|book| book.orders.iter().map(|order| order.order_id))
            .collect();
        self.own.retain(|id| held.contains(id));
    }

    fn to_value(&self) -> Value {
        let books: Vec<Value> = self
            .books
            .values()
            .map(|book| {
                let orders: Vec<Value> = book.orders.iter().map(order_value).collect();
                json!({
                    "region": book.region,
                    "item": book.type_id,
                    "at": book.fetched_at,
                    "orders": orders,
                })
            })
            .collect();
        json!({ "version": VERSION, "own": self.own, "books": books })
    }
}

/// One order as a short list: a player with many orders keeps tens of thousands of them.
fn order_value(order: &Order) -> Value {
    json!([
        order.order_id,
        order.location_id,
        order.system_id,
        order.is_buy,
        order.price.ten_thousandths(),
        order.volume_remain,
        range_text(order.range),
    ])
}

/// EVE's own word for how far an order reaches, which [`Range::parse`] reads back.
fn range_text(range: Range) -> String {
    match range {
        Range::Station => "station".to_owned(),
        Range::SolarSystem => "solarsystem".to_owned(),
        Range::Region => "region".to_owned(),
        Range::Jumps(jumps) => jumps.to_string(),
    }
}

fn parse(value: &Value) -> Option<Kept> {
    if value.get("version")?.as_u64()? != VERSION {
        return None;
    }
    let own = value
        .get("own")?
        .as_array()?
        .iter()
        .map(Value::as_u64)
        .collect::<Option<_>>()?;
    let mut books = BTreeMap::new();
    for book in value.get("books")?.as_array()? {
        let region = u32::try_from(book.get("region")?.as_u64()?).ok()?;
        let type_id = TypeId::try_from(book.get("item")?.as_u64()?).ok()?;
        let orders = book
            .get("orders")?
            .as_array()?
            .iter()
            .map(|order| parse_order(type_id, order))
            .collect::<Option<Vec<Order>>>()?;
        books.insert(
            (region, type_id),
            OrderBook {
                region,
                type_id,
                fetched_at: book.get("at")?.as_i64()?,
                orders,
            },
        );
    }
    Some(Kept { books, own })
}

fn parse_order(type_id: TypeId, value: &Value) -> Option<Order> {
    Some(Order {
        order_id: value.get(0)?.as_u64()?,
        type_id,
        location_id: value.get(1)?.as_u64()?,
        system_id: u32::try_from(value.get(2)?.as_u64()?).ok()?,
        is_buy: value.get(3)?.as_bool()?,
        price: Money::from_ten_thousandths(value.get(4)?.as_i64()?),
        volume_remain: value.get(5)?.as_u64()?,
        range: Range::parse(value.get(6)?.as_str()?)?,
    })
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const KEY: (u32, TypeId) = (10_000_002, 34);

    fn order(order_id: u64, range: Range) -> Order {
        Order {
            order_id,
            type_id: KEY.1,
            location_id: 1_035_466_617_946,
            system_id: 30_000_142,
            is_buy: range != Range::Station,
            price: Money::from_ten_thousandths(9_007_199_254_740_993),
            volume_remain: 52_000,
            range,
        }
    }

    fn kept() -> Kept {
        let ranges = [
            Range::Station,
            Range::SolarSystem,
            Range::Region,
            Range::Jumps(5),
        ];
        let orders = (1..).zip(ranges).map(|(id, range)| order(id, range));
        Kept {
            books: BTreeMap::from([(
                KEY,
                OrderBook {
                    region: KEY.0,
                    type_id: KEY.1,
                    fetched_at: 1_800_000_000,
                    orders: orders.collect(),
                },
            )]),
            own: BTreeSet::from([2, 4]),
        }
    }

    #[test]
    fn what_is_written_reads_back_the_same() {
        let dir = TempDir::new().expect("a temp folder");
        let path = dir.path().join(FILE);
        kept().write(&path).expect("the file writes");
        assert_eq!(Kept::read(&path), kept());
        kept().write(&path).expect("it is written over");
        let names: Vec<_> = std::fs::read_dir(dir.path()).expect("the folder").collect();
        assert_eq!(names.len(), 1, "nothing else is left in the folder");
    }

    #[test]
    fn a_missing_damaged_or_other_file_is_an_empty_one() {
        let dir = TempDir::new().expect("a temp folder");
        let path = dir.path().join(FILE);
        assert_eq!(Kept::read(&path), Kept::default());
        kept().write(&path).expect("the file writes");
        let good = std::fs::read_to_string(&path).expect("the text");
        for bad in [
            String::new(),
            good.chars().take(good.len() / 2).collect(),
            good.replace("\"version\":1", "\"version\":2"),
            good.replace("solarsystem", "galaxy"),
        ] {
            std::fs::write(&path, bad).expect("the bad file writes");
            assert_eq!(Kept::read(&path), Kept::default());
        }
    }

    #[test]
    fn only_wanted_books_and_their_own_orders_stay() {
        let mut held = kept();
        held.own.insert(99);
        held.keep_only(&[KEY]);
        assert_eq!(held, kept(), "an own order in no book goes");
        held.keep_only(&[]);
        assert_eq!(held, Kept::default());
    }
}
