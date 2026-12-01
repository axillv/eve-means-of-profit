use super::*;

use eve_means_of_profit::markets::books::{self, Book};
use mop_core::money::Money;
use mop_core::trade_route::Order;
use mop_core::volume::Volume;

const TRITANIUM: u32 = 34;
const PYERITE: u32 = 35;

fn order(price: &str, units: u64) -> Order {
    Order {
        price: Money::parse_isk(price).expect("a price"),
        units,
    }
}

fn book(type_id: u32, sell: Vec<Order>, buy: Vec<Order>) -> Book {
    Book {
        type_id,
        fetched_at: NOW,
        unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
        sold_a_day: Some(12_000),
        sell,
        buy,
    }
}

/// The owner's Tritanium run and a thinner, less profitable one.
fn example_books() -> Vec<Book> {
    vec![
        book(
            TRITANIUM,
            vec![
                order("4.60", 100_000),
                order("4.50", 40_000),
                order("4.80", 300_000),
            ],
            vec![order("5.05", 200_000)],
        ),
        book(
            PYERITE,
            vec![order("4.00", 100_000)],
            vec![order("4.35", 100_000)],
        ),
    ]
}

/// A Markets page with the books handed to it after the start-up read.
fn page_with_books(env: &Env) -> Harness<'static, App> {
    let mut harness = rail::markets_harness(env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    books::seed(&harness.ctx, &example_books());
    harness.run_steps(2);
    harness
}

#[test]
fn the_owner_example_and_a_second_item_are_sorted() {
    let env = env();
    let harness = page_with_books(&env);
    for text in [
        "Tritanium",
        "Pyerite",
        "140,000 · 13,975.00",
        "Item",
        "Buy at",
        "Sell at",
        "Net/unit",
        "ISK/m³",
        "Run",
        "Risk",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    let tritanium = harness.get_by_label("Tritanium").rect();
    let pyerite = harness.get_by_label("Pyerite").rect();
    assert!(
        tritanium.top() < pyerite.top(),
        "the higher profit per m³ row comes first"
    );
}

#[test]
fn the_empty_state_needs_no_books() {
    let env = env();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    assert!(shown(&harness, eve_means_of_profit::markets::EMPTY_ROUTES));
    assert!(
        !shown(&harness, "140,000 · 13,975.00"),
        "no rows without books"
    );
}

#[test]
fn default_chips_are_dashed() {
    let env = env();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    assert!(shown(&harness, "assumed, click to set"));
    for chip in [
        "no budget limit",
        "into buy orders",
        "any profit",
        "I fly it myself",
    ] {
        assert!(shown(&harness, chip), "{chip:?} is a chip");
    }
}

#[test]
fn the_page_with_rows_matches_its_snapshot() {
    let env = env();
    let mut harness = page_with_books(&env);
    crate::ui::snapshot(&mut harness, "markets-routes");
}
