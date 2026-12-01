use super::*;

use eve_means_of_profit::markets::books::{self, Book};
use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::trade_route::Order;
use mop_core::volume::Volume;
use mop_sde::RouteKind;
use mop_store::FeeSettings;
use mop_store::plans::SellMode;
use mop_store::trade_routes::TradeRouteSetup;
use rusqlite::{Connection, params};

const TRITANIUM: u32 = 34;
const PYERITE: u32 = 35;
const JITA_4_4: &str = "Jita IV - Moon 4 - Caldari Navy Assembly Plant";
const AMARR_VIII: &str = "Amarr VIII (FromOris) - Emperor Family Academy";

/// The test game data names Jita; name the run's other station in the imported database too.
pub(super) fn env_with_amarr() -> Env {
    let env = env();
    let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    db.execute(
        "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
        params![60008494_i64, AMARR_VIII, 30_002_187_i64],
    )
    .expect("the station is named");
    drop(db);
    env
}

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

/// A thinner book first, so the row order has to be worked out rather than come from the seed.
fn example_books() -> Vec<Book> {
    vec![
        Book {
            sold_a_day: None,
            ..book(
                PYERITE,
                vec![order("4.00", 100_000)],
                vec![order("4.35", 100_000)],
            )
        },
        book(
            TRITANIUM,
            vec![
                order("4.60", 100_000),
                order("4.50", 40_000),
                order("4.80", 300_000),
            ],
            vec![order("5.05", 150_000), order("5.05", 50_000)],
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

/// A page listing one item, with the saved broker fee when one was given.
fn page_with_listed_order(env: &Env, broker: Option<Rate>) -> Harness<'static, App> {
    let mut harness = rail::markets_harness(env);
    loaded(&mut harness);
    {
        let store = &mut harness.state_mut().shared_mut().store;
        if let Some(rate) = broker {
            store
                .save_fee_settings(&FeeSettings {
                    broker_override: Some(rate),
                    ..FeeSettings::default()
                })
                .expect("the fees are saved");
        }
        store
            .save_trade_route_setup(
                "Main run",
                &TradeRouteSetup {
                    sell_mode: SellMode::SellOrder,
                    ..TradeRouteSetup::default()
                },
            )
            .expect("the setup is saved");
    }
    rail(&mut harness, "Markets");
    books::seed(
        &harness.ctx,
        &[book(
            TRITANIUM,
            vec![order("4.00", 100_000)],
            vec![order("5.05", 200_000)],
        )],
    );
    harness.run_steps(2);
    harness
}

#[test]
fn the_owner_example_and_a_second_item_are_sorted() {
    let env = env_with_amarr();
    let harness = page_with_books(&env);
    for note in ["440.0 k", "12.0 k/day", "—/day"] {
        assert!(
            harness.query_all_by_label_contains(note).next().is_some(),
            "{note:?} is a cell note"
        );
    }
    for text in [
        "Tritanium",
        "Pyerite",
        "140,000 · 13,975.00",
        "2 bids · 0s",
        "1 bid · 0s",
        "2 items make a profit",
        "Item",
        "Buy at Jita 4-4",
        "Sell at Amarr VIII",
        "Net/unit",
        "ISK/m³",
        "Run: units · ISK",
        "Risk",
        "sorted by profit per m³",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    let tritanium = harness.get_by_label("Tritanium").rect();
    let pyerite = harness.get_by_label("Pyerite").rect();
    assert!(
        tritanium.top() < pyerite.top(),
        "the higher profit per m³ row comes first"
    );
    let risk = harness
        .query_all_by_label("2 bids · 0s")
        .next()
        .expect("the risk cell")
        .rect();
    let header = harness.get_by_label("Risk").rect();
    assert!(
        risk.right() <= header.right() + 1.0,
        "the whole risk cell fits in its column"
    );
}

#[test]
fn the_empty_state_needs_no_books() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    assert!(shown(
        &harness,
        "Prices are not loaded yet. Update prices will fill the table."
    ));
    assert!(
        !shown(&harness, "140,000 · 13,975.00"),
        "no rows without books"
    );
}

#[test]
fn default_chips_are_dashed() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    assert!(!shown(&harness, "assumed, click to set"));
    assert_eq!(
        harness.query_all_by_label("assumed").count(),
        8,
        "every chip still on its default says so"
    );
    let tip = crate::ui::hover(&mut harness, "Jita 4-4");
    assert!(
        tip.iter().any(|text| text == JITA_4_4),
        "the chip's hover shows the full station name: {tip:?}"
    );
    for chip in [
        "From",
        "Jita 4-4",
        "To",
        "Amarr VIII",
        "Cargo",
        "62,500 m³",
        "Budget",
        "no limit",
        "Sell",
        "into buy orders",
        "Margin",
        "any profit",
        "Taxes",
        "7.5% sales · 3% broker",
        "Freight",
        "I fly it myself",
    ] {
        assert!(shown(&harness, chip), "{chip:?} is a chip");
    }
}

#[test]
fn a_saved_broker_fee_charges_the_listed_run() {
    let npc_fixture = env();
    let env = env_with_amarr();
    let saved = page_with_listed_order(&env, Some(Rate::from_ppm(15_000)));
    for text in ["7.5% sales · 1.5% broker", "100,000 · 59,550.00"] {
        assert!(shown(&saved, text), "{text:?} is shown");
    }
    assert!(
        !shown(&saved, "100,000 · 51,975.00"),
        "the table does not charge 3%"
    );

    let npc = page_with_listed_order(&npc_fixture, None);
    for text in ["7.5% sales · 3% broker", "100,000 · 51,975.00"] {
        assert!(shown(&npc, text), "{text:?} is shown");
    }
}

#[test]
fn a_service_without_jumps_stays_named_and_noticed() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    {
        let store = &mut harness.state_mut().shared_mut().store;
        let route = store
            .add_route(30_000_142, 30_002_187)
            .expect("the route is saved");
        let service = store
            .add_service(
                route,
                "Courier",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("the service is saved");
        store
            .save_trade_route_setup(
                "Main run",
                &TradeRouteSetup {
                    service: Some(service),
                    ..TradeRouteSetup::default()
                },
            )
            .expect("the setup is saved");
    }
    rail(&mut harness, "Markets");
    harness.run_steps(2);
    assert!(shown(&harness, "Courier"));
    assert_eq!(
        notices(&mut harness)
            .iter()
            .filter(|text| *text == "Could not work out the jumps for Courier freight.")
            .count(),
        1,
        "the notice is shown once"
    );
}

#[test]
fn the_page_with_rows_matches_its_snapshot() {
    let env = env_with_amarr();
    let mut harness = page_with_books(&env);
    crate::ui::snapshot(&mut harness, "markets-routes");
}
