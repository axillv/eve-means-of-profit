use super::*;

use std::sync::PoisonError;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver};

use egui::Key;
use eve_means_of_profit::markets::books::Book;
use eve_means_of_profit::markets::menu;
use eve_means_of_profit::markets::{books, buy_style, header_age, picks, update};
use flate2::{Compression, write::GzEncoder};
use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::trade_route::Order;
use mop_core::volume::Volume;
use mop_esi::error::EsiError;
use mop_esi::http::{Http, HttpRequest, HttpResponse};
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_sde::RouteKind;
use mop_store::FeeSettings;
use mop_store::Store;
use mop_store::plans::SellMode;
use mop_store::trade_routes::TradeRouteSetup;
use rusqlite::{Connection, params};

const TRITANIUM: u32 = 34;
const PYERITE: u32 = 35;
const FORGE_REGION: u32 = 10_000_002;
const DOMAIN_REGION: u32 = 10_000_043;
const JITA_4_4: &str = "Jita IV - Moon 4 - Caldari Navy Assembly Plant";
const AMARR_VIII: &str = "Amarr VIII (FromOris) - Emperor Family Academy";
const DODIXIE_IX: &str = "Dodixie IX - Moon 20 - Federation Navy Assembly Plant";
const DODIXIE_VIII: &str = "Dodixie VIII - Moon 3 - Roden Shipyards Factory";
const DODIXIE_I: &str = "Dodixie I - Moon 1 - Duvolle Laboratories Factory";
const DODIXIE_IX_ID: i64 = 60_001_216;

/// The test game data names Jita; name the run's other station in the imported database too.
pub(super) fn env_with_amarr() -> Env {
    let env = env();
    let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    db.execute(
        "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
        params![10_000_043_i64, "Domain"],
    )
    .expect("the region is named");
    db.execute(
        "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            30_002_187_i64,
            "Amarr",
            "amarr",
            10_000_043_i64,
            1_000_000_i32
        ],
    )
    .expect("the system is named");
    db.execute(
        "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
        params![60008494_i64, AMARR_VIII, 30_002_187_i64],
    )
    .expect("the station is named");
    drop(db);
    env
}

/// Names three Dodixie stations in the imported game data, as the Amarr helper names its station.
fn env_with_dodixie() -> Env {
    let env = env_with_amarr();
    let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    db.execute(
        "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
        params![10_000_032_i64, "Sinq Laison"],
    )
    .expect("the region is named");
    db.execute(
        "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            30_002_659_i64,
            "Dodixie",
            "dodixie",
            10_000_032_i64,
            1_000_000_i32
        ],
    )
    .expect("the system is named");
    for (id, name) in [
        (DODIXIE_IX_ID, DODIXIE_IX),
        (60_001_214_i64, DODIXIE_VIII),
        (60_001_212_i64, DODIXIE_I),
    ] {
        db.execute(
            "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
            params![id, name, 30_002_659_i64],
        )
        .expect("the station is named");
    }
    drop(db);
    env
}

fn order(price: &str, units: u64) -> Order {
    Order {
        price: Money::parse_isk(price).expect("a price"),
        units,
    }
}

/// One raw order as ESI and the store keep it, for the saved-book tests.
fn raw_order(
    type_id: u32,
    order_id: u64,
    location_id: u64,
    system_id: u32,
    is_buy: bool,
    price: &str,
) -> mop_market::book::Order {
    mop_market::book::Order {
        order_id,
        type_id,
        location_id,
        system_id,
        is_buy,
        price: Money::parse_isk(price).expect("a price"),
        volume_remain: 100_000,
        range: mop_market::book::Range::Station,
    }
}

fn book(type_id: u32, sell: Vec<Order>, buy: Vec<Order>) -> Book {
    Book {
        type_id,
        fetched_at: NOW,
        unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
        sold_a_day: Some(12_000),
        source_sold_a_day: Some(12_000),
        best_bid: None,
        history_at: None,
        middle: None,
        out_of_reach: None,
        sell,
        buy,
        best_ask: None,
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

fn label_has(harness: &Harness<'_, App>, part: &str) -> bool {
    harness.query_all_by_label_contains(part).next().is_some()
}

fn footer_text(harness: &Harness<'_, App>) -> String {
    harness
        .query_all_by_label_contains("Fill the hold from the top")
        .next()
        .and_then(|node| node.accesskit_node().label().or_else(|| node.value()))
        .unwrap_or_default()
}

fn click_chip(harness: &mut Harness<'_, App>, label: &str) {
    crate::ui::click(harness, label);
}

fn type_field(harness: &mut Harness<'_, App>, label: &str, text: &str) {
    let field = harness.get_by_label(label);
    field.click();
    harness.run_steps(2);
    harness.get_by_label(label).type_text(text);
    harness.run_steps(2);
}

fn press_enter(harness: &mut Harness<'_, App>) {
    harness.key_press(Key::Enter);
    harness.run_steps(2);
}

/// Empties the text field with this caption: selects all of it and deletes it.
fn clear_field(harness: &mut Harness<'_, App>, label: &str) {
    harness
        .query_all_by_label(label)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .unwrap_or_else(|| panic!("no text field captioned {label}"))
        .click();
    harness.run_steps(2);
    harness.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    harness.key_press(Key::Backspace);
    harness.run_steps(2);
}

/// Crops the rendered frame to the open menu, so the picture shows only the popup.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a positive menu rect in points maps to a pixel crop in a small harness"
)]
fn menu_picture(harness: &mut Harness<'_, App>, name: &str) {
    crate::ui::no_images(harness);
    harness.remove_cursor();
    harness.run();
    let rect = menu::rect(&harness.ctx).expect("the menu is open");
    let scale = harness.ctx.pixels_per_point();
    let x = (rect.min.x * scale).round() as u32;
    let y = (rect.min.y * scale).round() as u32;
    let width = (rect.width() * scale).round() as u32;
    let height = (rect.height() * scale).round() as u32;
    let mut frame = harness.render().expect("a rendered frame");
    let cropped = image::imageops::crop(&mut frame, x, y, width, height).to_image();
    egui_kittest::image_snapshot(&cropped, name);
}

/// Saves the buy style before the page reads it.
fn save_buy_style(harness: &mut Harness<'_, App>, style: &str, days: &str) {
    let store = &mut harness.state_mut().shared_mut().store;
    store
        .set_setting(buy_style::STYLE_KEY, style)
        .expect("the buy style is saved");
    store
        .set_setting(buy_style::FILL_DAYS_KEY, days)
        .expect("the fill limit is saved");
}

/// A book whose source has a best bid and a day of sales, as a buy-order route sees it.
fn buy_order_book(best_bid: &str, sold_a_day: u64, destination_units: u64) -> Book {
    let mut book = book(
        TRITANIUM,
        vec![order("4.50", 100_000)],
        vec![order("63,000.00", destination_units)],
    );
    book.unit_volume = Volume::parse_decimal("0.1").expect("a volume");
    book.best_bid = Some(Money::parse_isk(best_bid).expect("a bid"));
    book.source_sold_a_day = Some(sold_a_day);
    book
}

#[test]
fn a_one_day_fill_limit_caps_the_run_at_the_source_sales() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    save_buy_style(&mut harness, "buy_order", "1");
    rail(&mut harness, "Markets");
    books::seed(&harness.ctx, &[buy_order_book("51,010.00", 1_840, 1_995)]);
    harness.run_steps(2);

    assert!(
        shown(&harness, "Bid at Jita 4-4"),
        "the column names the bid"
    );
    assert!(
        shown(&harness, "buy order · within 1 day"),
        "the chip reads the saved limit"
    );
    assert!(
        label_has(&harness, "1,840 ·"),
        "the run is capped at a day of source sales"
    );
    assert!(
        !label_has(&harness, "1,995 ·"),
        "the destination's depth alone is not the run"
    );

    drop(harness);
    Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .set_setting(buy_style::FILL_DAYS_KEY, "")
        .expect("the empty limit is saved");
    let mut fresh = rail::markets_harness(&env);
    loaded(&mut fresh);
    rail(&mut fresh, "Markets");
    books::seed(&fresh.ctx, &[buy_order_book("51,010.00", 1_840, 1_995)]);
    fresh.run_steps(2);
    assert!(
        shown(&fresh, "buy order · no limit"),
        "an empty limit reads as no limit"
    );
    assert!(
        shown(&fresh, "Bid at Jita 4-4"),
        "the fresh column is the bid"
    );
    assert!(
        label_has(&fresh, "1,995 ·"),
        "no limit lets the destination take the run"
    );
}

#[test]
fn the_bid_copy_button_copies_the_bid() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    save_buy_style(&mut harness, "buy_order", "1");
    rail(&mut harness, "Markets");
    books::seed(&harness.ctx, &[buy_order_book("51,010.00", 1_840, 1_995)]);
    harness.run_steps(2);

    hover_row(&mut harness, "Tritanium");
    let tip = crate::ui::hover(&mut harness, "Copy bid");
    assert!(
        tip.iter().any(|text| text.contains("Copy 51,020.00")),
        "the hover quotes the placed bid: {tip:?}"
    );
    harness.get_by_label("Copy bid").click();
    harness.step();
    assert_eq!(copied_text(&harness).as_deref(), Some("51020.00"));
    assert!(
        notices(&mut harness)
            .iter()
            .any(|text| text == "Copied 51,020.00 for the buy window.")
    );
}

#[test]
fn a_buy_menu_matches_its_picture() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    save_buy_style(&mut harness, "buy_order", "1");
    rail(&mut harness, "Markets");
    click_chip(&mut harness, "Buy");
    harness.run_steps(2);
    menu_picture(&mut harness, "markets-buy-menu");
}

#[test]
fn a_structure_buy_order_saves_its_own_broker_rate() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    save_buy_style(&mut harness, "buy_order", "1");
    rail(&mut harness, "Markets");

    click_chip(&mut harness, "Buy");
    crate::ui::click(&mut harness, "A player structure");
    harness.run_steps(2);
    clear_field(&mut harness, "Broker %");
    type_field(&mut harness, "Broker %", "1.00");
    press_enter(&mut harness);
    harness.key_press(Key::Escape);
    harness.run_steps(2);

    let store = &mut harness.state_mut().shared_mut().store;
    assert_eq!(
        store
            .setting(buy_style::STRUCTURE_FEE_KEY)
            .expect("the setting reads"),
        Some("10000".to_owned()),
        "the structure's 1.00% is saved"
    );
    assert!(
        shown(&harness, "buy order · within 1 day · structure 1.00%"),
        "the chip names the structure rate"
    );
}

#[test]
fn a_buy_order_table_matches_its_picture() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    save_buy_style(&mut harness, "buy_order", "1");
    rail(&mut harness, "Markets");
    books::seed(&harness.ctx, &[buy_order_book("51,010.00", 1_840, 1_995)]);
    harness.run_steps(2);
    hover_row(&mut harness, "Tritanium");
    crate::ui::picture(&mut harness, "markets-bid");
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
        "sorted by profit per m³ · the 50 best items checked against live order books",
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
        9,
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
        "Buy",
        "from sell orders",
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

/// A page whose books have no profitable row, so the sheet has rows but nothing fits.
fn page_with_no_profit(env: &Env) -> Harness<'static, App> {
    let mut harness = rail::markets_harness(env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    books::seed(
        &harness.ctx,
        &[book(
            TRITANIUM,
            vec![order("5.00", 10_000)],
            vec![order("4.00", 10_000)],
        )],
    );
    harness.run_steps(2);
    harness
}

#[test]
fn the_footer_fills_the_hold_and_copies_exactly_that_fill() {
    let env = env_with_amarr();
    let mut harness = page_with_books(&env);
    let footer = "Fill the hold from the top: 2 items · 2,400 m³ · cost 1.04 M · profit 0.02 M";
    assert!(shown(&harness, footer), "{footer:?} is the footer");
    assert!(
        !harness
            .query_all_by_label_contains("freight")
            .next()
            .is_some(),
        "a hold the player flies has no freight line"
    );

    harness.get_by_label("Copy multibuy").click();
    harness.step();
    assert_eq!(
        copied_text(&harness).as_deref(),
        Some("Tritanium\t140000\nPyerite\t100000")
    );
    assert!(
        notices(&mut harness)
            .iter()
            .any(|text| text == "Copied 2 lines for multibuy.")
    );
}

#[test]
fn the_fill_follows_a_resorted_table() {
    let env = env_with_amarr();
    let mut harness = page_with_books(&env);
    // Item ascending puts Pyerite above Tritanium, so it is filled and copied first.
    harness.get_by_label("Item").click();
    harness.run_steps(2);
    harness.get_by_label("Copy multibuy").click();
    harness.step();
    assert_eq!(
        copied_text(&harness).as_deref(),
        Some("Pyerite\t100000\nTritanium\t140000")
    );
}

#[test]
fn copy_multibuy_is_disabled_when_nothing_fits() {
    let env = env_with_amarr();
    let harness = page_with_no_profit(&env);
    assert!(shown(&harness, "Nothing fits the hold yet."));
    assert!(
        harness
            .get_by_label("Copy multibuy")
            .accesskit_node()
            .is_disabled()
    );
}

#[test]
fn an_empty_page_has_no_footer() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    assert_eq!(
        harness.query_all_by_label_contains("Fill the hold").count(),
        0
    );
    assert_eq!(
        harness
            .query_all_by_label_contains("Nothing fits the hold")
            .count(),
        0
    );
    assert_eq!(harness.query_all_by_label("Copy multibuy").count(), 0);
}

#[test]
fn the_page_with_rows_matches_its_snapshot() {
    let env = env_with_amarr();
    let mut harness = page_with_books(&env);
    crate::ui::snapshot(&mut harness, "markets-routes");
}

/// The publish time of a file made at the harness clock.
const AT_NOW: &str = "Mon, 12 Jan 1970 13:46:40 GMT";
/// The same file 31 minutes earlier, old enough for the header's amber price age.
const AT_31_MIN: &str = "Mon, 12 Jan 1970 13:15:40 GMT";

/// Fuzzwork's summary file: three minerals with a sell row in The Forge and a buy row in the
/// Domain, so the first pass has to rank them.
fn summary() -> Vec<u8> {
    let text = "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n\
        10000002|34|false,4.60,4.80,4.50,0.0,4.60,100000,3,4.50,1\n\
        10000043|34|true,5.10,5.20,5.00,0.0,5.10,200000,2,5.05,1\n\
        10000002|35|false,4.10,4.20,4.00,0.0,4.10,100000,3,4.00,1\n\
        10000043|35|true,4.40,4.50,4.30,0.0,4.40,100000,2,4.35,1\n\
        10000002|36|false,1.10,1.20,1.00,0.0,1.10,100000,3,1.00,1\n\
        10000043|36|true,1.10,1.20,1.00,0.0,1.10,100000,2,1.05,1\n";
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(text.as_bytes())
        .expect("the summary is written");
    encoder.finish().expect("the summary is zipped")
}

/// A Fuzzwork file server that counts requests and can hold the first one open.
#[derive(Clone)]
struct Feed {
    published: &'static str,
    calls: Arc<Mutex<usize>>,
    gate: Option<Arc<Mutex<Receiver<()>>>>,
}

impl Feed {
    fn new(published: &'static str) -> Self {
        Self {
            published,
            calls: Arc::new(Mutex::new(0)),
            gate: None,
        }
    }

    fn calls(&self) -> usize {
        *self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl BytesHttp for Feed {
    fn get_bytes(&self, _url: &str, _etag: Option<&str>) -> Result<BytesResponse, MarketError> {
        *self.calls.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        if let Some(gate) = &self.gate {
            gate.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .recv()
                .map_err(|error| MarketError::Network(error.to_string()))?;
        }
        Ok(BytesResponse {
            status: 200,
            etag: Some("\"1\"".to_owned()),
            last_modified: Some(self.published.to_owned()),
            retry_after: None,
            body: summary(),
        })
    }
}

/// An ESI server that records every book and history request, can fail one item's book, and can
/// write an order id too large for the store into every book.
#[derive(Clone, Default)]
struct EsiFeed {
    calls: Arc<Mutex<Vec<String>>>,
    broken: Arc<Mutex<Option<u32>>>,
    oversized: Arc<Mutex<bool>>,
}

impl EsiFeed {
    fn urls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Http for EsiFeed {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.url.clone());
        let type_id = request
            .url
            .split("type_id=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .and_then(|text| text.parse::<u32>().ok())
            .unwrap_or(0);
        if self
            .broken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|broken| broken == type_id)
        {
            return Err(EsiError::Network("the book is unavailable".to_owned()));
        }
        let body = if request.url.contains("/history/") {
            r#"[{"average":5.0,"date":"2026-01-01","highest":5.5,"lowest":4.5,"order_count":3,"volume":12000}]"#.to_owned()
        } else {
            let oversized = *self
                .oversized
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let order_id = |small: u64| {
                if oversized {
                    9_223_372_036_854_775_808
                } else {
                    small
                }
            };
            if request.url.contains("10000002") {
                let id = order_id(1);
                format!(
                    r#"[{{"order_id":{id},"type_id":{type_id},"location_id":60003760,"system_id":30000142,"is_buy_order":false,"price":4.50,"volume_remain":100000,"range":"station"}}]"#
                )
            } else {
                let bid = order_id(2);
                let other = order_id(3);
                format!(
                    r#"[{{"order_id":{bid},"type_id":{type_id},"location_id":60008494,"system_id":30002187,"is_buy_order":true,"price":5.05,"volume_remain":200000,"range":"station"}},{{"order_id":{other},"type_id":{type_id},"location_id":60008495,"system_id":30002187,"is_buy_order":true,"price":6.00,"volume_remain":50000,"range":"station"}}]"#
                )
            }
        };
        Ok(HttpResponse {
            status: 200,
            headers: vec![("last-modified".to_owned(), AT_NOW.to_owned())],
            body: body.into_bytes(),
        })
    }
}

/// A Markets page whose update reads the two replayed feeds. The clock can be moved afterwards.
fn update_harness_at(
    env: &Env,
    cap: usize,
    feed: Feed,
    esi: EsiFeed,
    clock: &Arc<AtomicI64>,
) -> Harness<'static, App> {
    let at = Arc::clone(clock);
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(move || at.load(Ordering::SeqCst)),
        eve: Box::new(FakeEve::new(Vec::new(), None)),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 720.0))
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| App::new(&cc.egui_ctx, config).expect("the app starts"));
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness.state_mut().shared_mut().plex_http = Arc::new(esi.clone());
    update::set_clients(&harness.ctx, Arc::new(feed), Arc::new(esi));
    update::set_cap(&harness.ctx, cap);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    harness
}

fn update_harness(env: &Env, cap: usize, feed: Feed, esi: EsiFeed) -> Harness<'static, App> {
    let clock = Arc::new(AtomicI64::new(NOW));
    update_harness_at(env, cap, feed, esi, &clock)
}

/// Presses Update prices and waits for the worker to answer.
fn press_update(harness: &mut Harness<'_, App>) {
    harness.get_by_label("Update prices").click();
    until(harness, "the update", |h| !update::running(&h.ctx));
}

#[test]
fn a_first_pass_keeps_the_top_two_by_profit_per_m3() {
    let env = env_with_amarr();
    let feed = Feed::new(AT_NOW);
    let esi = EsiFeed::default();
    let requests = esi.clone();
    let mut harness = update_harness(&env, 2, feed, esi);
    press_update(&mut harness);

    let held = books::held(&harness.ctx);
    assert_eq!(held.len(), 2, "only the top two were fetched");
    assert_eq!(held[0].type_id, TRITANIUM);
    assert_eq!(held[1].type_id, PYERITE);
    assert_eq!(held[0].sold_a_day, Some(400));
    assert_eq!(held[0].source_sold_a_day, Some(400));
    assert_eq!(held[0].best_bid, None);
    assert_eq!(held[0].history_at, Some(20_454));
    let urls = requests.urls();
    assert_eq!(urls.len(), 8, "two books and two histories for each item");
    assert!(
        urls.iter().all(|url| !url.contains("type_id=36")),
        "the third item was never asked of ESI: {urls:?}"
    );
    for text in ["Tritanium", "Pyerite"] {
        assert!(shown(&harness, text), "{text:?} is a row");
    }
}

#[test]
fn a_station_buy_at_another_amarr_station_is_left_out() {
    let env = env_with_amarr();
    let mut harness = update_harness(&env, 2, Feed::new(AT_NOW), EsiFeed::default());
    press_update(&mut harness);

    let held = books::held(&harness.ctx);
    let tritanium = held
        .iter()
        .find(|book| book.type_id == TRITANIUM)
        .expect("the source's best item");
    assert_eq!(tritanium.buy.len(), 1, "one buy order serves the station");
    assert_eq!(
        tritanium.buy[0].price,
        Money::parse_isk("5.05").expect("the bid")
    );
    assert_eq!(tritanium.sell.len(), 1);
}

#[test]
fn the_header_colours_the_prices_age_and_not_the_books_age() {
    let env = env_with_amarr();
    let mut harness = update_harness(&env, 2, Feed::new(AT_31_MIN), EsiFeed::default());
    press_update(&mut harness);
    let mut held = books::held(&harness.ctx);
    for book in &mut held {
        book.fetched_at = NOW - 120;
    }
    books::seed(&harness.ctx, &held);
    harness.run_steps(2);

    assert!(
        shown(&harness, "Prices 31 min old · order books 2 min old"),
        "the ages share the header line"
    );
    assert_eq!(
        header_age(1_860, 1_800),
        ("31 min old".to_owned(), true),
        "the prices age is amber"
    );
    assert_eq!(
        header_age(120, 900),
        ("2 min old".to_owned(), false),
        "the books age stays muted"
    );
}

#[test]
fn an_age_reads_just_now_and_turns_amber_past_its_limit() {
    assert_eq!(header_age(0, 900), ("just now".to_owned(), false));
    assert_eq!(header_age(59, 900), ("just now".to_owned(), false));
    assert_eq!(header_age(60, 900), ("1 min old".to_owned(), false));
    assert_eq!(header_age(901, 900), ("15 min old".to_owned(), true));
    assert_eq!(header_age(7_200, 900), ("2 h old".to_owned(), true));
}

#[test]
fn a_saved_price_limit_moves_the_amber_line() {
    let env = env_with_amarr();
    Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .set_setting("market_data.price_limit_min", "45")
        .expect("the limit saves");
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = update_harness_at(&env, 2, Feed::new(AT_NOW), EsiFeed::default(), &clock);
    press_update(&mut harness);

    let at = |harness: &mut Harness<'_, App>, minutes: i64| {
        clock.store(NOW + minutes * 60, Ordering::SeqCst);
        let mut held = books::held(&harness.ctx);
        for book in &mut held {
            book.fetched_at = NOW + minutes * 60;
        }
        books::seed(&harness.ctx, &held);
        harness.run_steps(2);
        let text = format!("Prices {minutes} min old · order books just now");
        assert!(shown(harness, &text), "{text:?} is the header line");
        let area = harness.get_by_label(&text).rect();
        crate::ui::coloured(harness, area)
    };

    assert!(
        !at(&mut harness, 40),
        "40 minutes is under the saved 45-minute limit, so the header stays mute"
    );
    assert!(
        at(&mut harness, 50),
        "50 minutes is past the saved 45-minute limit, so the header turns amber"
    );
}

#[test]
fn both_header_buttons_are_disabled_while_the_job_runs() {
    let env = env_with_amarr();
    let feed = Feed::new(AT_NOW);
    let (open, gate) = mpsc::channel();
    let mut blocked = feed.clone();
    blocked.gate = Some(Arc::new(Mutex::new(gate)));
    let mut harness = update_harness(&env, 2, blocked, EsiFeed::default());

    harness.get_by_label("Update prices").click();
    until(&mut harness, "the running job", |h| update::running(&h.ctx));
    assert!(
        harness
            .get_by_label("Update prices")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        harness
            .get_by_label("Refresh everything")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        books::held(&harness.ctx).is_empty(),
        "no books landed before the answer"
    );
    harness.get_by_label("Refresh everything").click();
    harness.run_steps(2);
    assert!(
        !notices(&mut harness)
            .iter()
            .any(|text| text == "No character is logged in. Asking for the prices."),
        "the disabled button did not refresh the characters"
    );

    // One market per end of the route: both ask the same feed.
    open.send(()).expect("the source gate opens");
    open.send(()).expect("the destination gate opens");
    until(&mut harness, "the answer", |h| !update::running(&h.ctx));
    harness.get_by_label("Refresh everything").click();
    harness.run_steps(2);
    assert!(
        notices(&mut harness)
            .iter()
            .any(|text| text == "No character is logged in. Asking for the prices."),
        "the enabled button asked for the prices explicitly"
    );
    assert_eq!(feed.calls(), 2, "both markets waited on the feed");
}

#[test]
fn a_failed_book_keeps_the_old_table_and_shows_a_notice() {
    let env = env_with_amarr();
    let esi = EsiFeed::default();
    let broken = Arc::clone(&esi.broken);
    let mut harness = update_harness(&env, 2, Feed::new(AT_NOW), esi);
    press_update(&mut harness);
    let before = books::held(&harness.ctx);
    let prices_at = update::prices_at(&harness.ctx);
    harness.run_steps(2);

    *broken.lock().expect("the broken item") = Some(TRITANIUM);
    press_update(&mut harness);

    assert_eq!(books::held(&harness.ctx), before, "the old rows stay");
    assert_eq!(
        update::prices_at(&harness.ctx),
        prices_at,
        "the old time stays"
    );
    let texts = notices(&mut harness);
    assert_eq!(texts.len(), 1, "one notice: {texts:?}");
    assert!(
        texts[0].starts_with("Could not read the source order book"),
        "the notice says what failed: {}",
        texts[0]
    );
}

#[test]
fn a_second_press_within_15_minutes_keeps_prices_and_refreshes_books() {
    let env = env_with_amarr();
    let feed = Feed::new(AT_NOW);
    let feed_calls = Arc::clone(&feed.calls);
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = update_harness_at(&env, 2, feed, EsiFeed::default(), &clock);
    press_update(&mut harness);
    let prices_at = update::prices_at(&harness.ctx);
    assert_eq!(prices_at, Some(NOW));
    assert_eq!(
        *feed_calls.lock().expect("the count"),
        2,
        "one answer for each summarised region"
    );

    clock.store(NOW + 60, Ordering::SeqCst);
    harness.run_steps(2);
    press_update(&mut harness);

    assert_eq!(
        *feed_calls.lock().expect("the count"),
        2,
        "no second Fuzzwork request"
    );
    assert_eq!(
        update::prices_at(&harness.ctx),
        prices_at,
        "prices are held"
    );
    let held = books::held(&harness.ctx);
    assert!(
        held.iter().all(|book| book.fetched_at == NOW + 60),
        "the books were fetched again"
    );
    assert!(
        notices(&mut harness)
            .iter()
            .any(|text| text == "Prices are 1m old; next refresh in 14m"),
        "the held prices' age is shown"
    );
}

#[test]
fn a_restart_shows_the_saved_rows_and_older_ages() {
    let env = env_with_amarr();
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = update_harness_at(&env, 2, Feed::new(AT_NOW), EsiFeed::default(), &clock);
    press_update(&mut harness);
    let held = books::held(&harness.ctx);
    assert!(
        held.iter().all(|book| book.fetched_at == NOW),
        "the update saved its fetch time"
    );
    drop(harness);

    let clock = Arc::new(AtomicI64::new(NOW + 600));
    let feed = Feed::new(AT_NOW);
    let calls = feed.clone();
    let esi = EsiFeed::default();
    let requests = esi.clone();
    let harness = update_harness_at(&env, 2, feed, esi, &clock);

    let held = books::held(&harness.ctx);
    assert!(!held.is_empty(), "the saved books load");
    assert!(
        held.iter().all(|book| book.fetched_at == NOW),
        "the loaded books keep the saved fetch time"
    );
    assert!(shown(&harness, "Tritanium"), "the saved row is drawn");
    assert!(
        shown(&harness, "Prices 10 min old · order books 10 min old"),
        "the ages are ten minutes older"
    );
    assert_eq!(calls.calls(), 0, "the restart asked for no prices");
    assert!(requests.urls().is_empty(), "the restart asked for no books");
}

#[test]
fn a_failed_update_saves_nothing_and_the_saved_books_load() {
    let env = env_with_amarr();
    let clock = Arc::new(AtomicI64::new(NOW));
    let esi = EsiFeed::default();
    let broken = Arc::clone(&esi.broken);
    let mut harness = update_harness_at(&env, 2, Feed::new(AT_NOW), esi, &clock);
    press_update(&mut harness);
    assert!(
        !books::held(&harness.ctx).is_empty(),
        "the first update saves"
    );

    *broken.lock().unwrap_or_else(PoisonError::into_inner) = Some(TRITANIUM);
    press_update(&mut harness);
    assert!(
        notices(&mut harness)
            .iter()
            .any(|text| text.starts_with("Could not read the source order book")),
        "the failed update says what went wrong"
    );
    drop(harness);

    let clock = Arc::new(AtomicI64::new(NOW + 120));
    let harness = update_harness_at(&env, 2, Feed::new(AT_NOW), EsiFeed::default(), &clock);
    let held = books::held(&harness.ctx);
    assert_eq!(
        held.iter().map(|book| book.type_id).collect::<Vec<_>>(),
        vec![TRITANIUM, PYERITE],
        "the first update's books load"
    );
    assert!(
        held.iter().all(|book| book.fetched_at == NOW),
        "the failed update saved nothing"
    );
    assert!(shown(&harness, "Tritanium"), "the saved rows are drawn");
}

#[test]
fn a_dropped_out_item_from_an_older_job_is_not_loaded() {
    let env = env_with_amarr();
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut harness = update_harness_at(&env, 2, Feed::new(AT_NOW), EsiFeed::default(), &clock);
    press_update(&mut harness);
    {
        let store = &mut harness.state_mut().shared_mut().store;
        store
            .save_order_book(
                FORGE_REGION,
                36,
                NOW - 60,
                &[raw_order(36, 10, 60_003_760, 30_000_142, false, "1.00")],
            )
            .expect("the older source book");
        store
            .save_order_book(
                DOMAIN_REGION,
                36,
                NOW - 60,
                &[raw_order(36, 11, 60_008_494, 30_002_187, true, "1.05")],
            )
            .expect("the older destination book");
    }
    drop(harness);

    let clock = Arc::new(AtomicI64::new(NOW + 120));
    let harness = update_harness_at(&env, 2, Feed::new(AT_NOW), EsiFeed::default(), &clock);
    let held = books::held(&harness.ctx);
    assert_eq!(
        held.iter().map(|book| book.type_id).collect::<Vec<_>>(),
        vec![TRITANIUM, PYERITE],
        "only the newest saved time loads"
    );
    assert!(
        held.iter().all(|book| book.fetched_at == NOW),
        "the older job's book is left out"
    );
}

#[test]
fn a_store_error_shows_one_notice_and_keeps_the_rows() {
    let env = env_with_amarr();
    let esi = EsiFeed::default();
    *esi.oversized.lock().unwrap_or_else(PoisonError::into_inner) = true;
    let mut harness = update_harness(&env, 2, Feed::new(AT_NOW), esi);
    press_update(&mut harness);

    assert!(
        shown(&harness, "Tritanium"),
        "the new rows stay on the page"
    );
    let texts = notices(&mut harness);
    assert_eq!(
        texts
            .iter()
            .filter(|text| text.starts_with("Could not save the market data"))
            .count(),
        1,
        "one save notice: {texts:?}"
    );
    let store = &harness.state_mut().shared_mut().store;
    assert!(
        store
            .order_books(FORGE_REGION)
            .expect("the saved books")
            .is_empty(),
        "no source book was saved"
    );
    assert!(
        store
            .order_books(DOMAIN_REGION)
            .expect("the saved books")
            .is_empty(),
        "no destination book was saved"
    );
    assert_eq!(
        store.setting("markets.prices_at").expect("the setting"),
        None,
        "the price time was not saved either"
    );
}

#[test]
fn a_cargo_preset_saves_and_reads_back() {
    let env = env_with_amarr();
    let mut harness = page_with_books(&env);
    books::seed(
        &harness.ctx,
        &[book(
            TRITANIUM,
            vec![order("4.60", 6_500_000)],
            vec![order("5.05", 6_500_000)],
        )],
    );
    harness.run_steps(2);
    assert!(footer_text(&harness).contains("62,500 m³"));

    click_chip(&mut harness, "Cargo");
    crate::ui::click(&mut harness, "12,500 m³");
    harness.run_steps(2);
    assert_eq!(
        harness.query_all_by_label("assumed").count(),
        8,
        "the cargo chip is no longer assumed"
    );
    assert!(
        footer_text(&harness).contains("12,500 m³"),
        "the hold refits"
    );
    let setup = harness
        .state_mut()
        .shared_mut()
        .store
        .trade_route_setup("Main run")
        .expect("a saved setup");
    assert_eq!(setup.cargo.ten_thousandths(), 125_000_000);

    drop(harness);
    let mut fresh = rail::markets_harness(&env);
    loaded(&mut fresh);
    rail(&mut fresh, "Markets");
    assert!(shown(&fresh, "12,500 m³"), "a fresh context reads it back");
    assert_eq!(fresh.query_all_by_label("assumed").count(), 8);
}

#[test]
fn a_courier_card_charges_the_filled_hold() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    let route = {
        let store = &mut harness.state_mut().shared_mut().store;
        let route = store.add_route(30_000_142, 30_002_187).expect("a route");
        let service = store
            .add_service(
                route,
                "Courier",
                &RateCard::default(),
                RouteKind::Shortest,
                Some(11),
            )
            .expect("a service");
        store
            .save_trade_route_setup(
                "Main run",
                &TradeRouteSetup {
                    service: Some(service),
                    ..TradeRouteSetup::default()
                },
            )
            .expect("the setup is saved");
        route
    };
    rail(&mut harness, "Markets");
    books::seed(
        &harness.ctx,
        &[book(
            TRITANIUM,
            vec![order("49.1024", 6_250_000)],
            vec![order("60.00", 6_250_000)],
        )],
    );
    harness.run_steps(2);

    click_chip(&mut harness, "Freight");
    type_field(&mut harness, "Per m³", "300.00");
    press_enter(&mut harness);
    type_field(&mut harness, "Collateral", "1.0");
    press_enter(&mut harness);
    type_field(&mut harness, "Minimum", "5,000,000.00");
    press_enter(&mut harness);
    harness.key_press(Key::Escape);
    harness.run_steps(2);

    assert!(footer_text(&harness).contains("freight 21.82 M"));
    click_chip(&mut harness, "Freight");
    assert!(
        label_has(
            &harness,
            "18,750,000.00 + 1% of 306.89 M = 21,818,900.00 ISK"
        ),
        "the menu line quotes the whole hold"
    );

    crate::ui::click(&mut harness, "I fly it myself");
    harness.run_steps(2);
    assert!(shown(&harness, "I fly it myself"));
    let store = &mut harness.state_mut().shared_mut().store;
    assert_eq!(
        store
            .trade_route_setup("Main run")
            .expect("a setup")
            .service,
        None
    );
    let services = store.services(route).expect("the services are kept");
    assert_eq!(services.len(), 1);
    assert_eq!(
        services[0].card.per_m3,
        Some(Money::parse_isk("300.00").expect("the rate"))
    );
    assert_eq!(services[0].jumps_override, Some(11));

    harness.key_press(Key::Escape);
    harness.run_steps(2);
    click_chip(&mut harness, "Freight");
    harness.key_press(Key::Escape);
    harness.run_steps(2);
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .trade_route_setup("Main run")
            .expect("a setup")
            .service,
        None,
        "closing an untouched menu keeps flying myself"
    );
}

#[test]
fn an_invalid_cargo_field_saves_nothing() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");

    click_chip(&mut harness, "Cargo");
    type_field(&mut harness, "Other", "0");
    press_enter(&mut harness);
    let message = "Cargo must be more than 0 m³.";
    assert!(shown(&harness, message), "the error is shown");
    let areas: Vec<_> = harness
        .query_all_by_label(message)
        .map(|node| node.rect())
        .collect();
    assert!(
        areas
            .iter()
            .any(|area| crate::ui::coloured(&mut harness, *area)),
        "the error is drawn in red: {areas:?}"
    );
    assert_eq!(
        notices(&mut harness)
            .iter()
            .filter(|text| *text == message)
            .count(),
        1,
        "one notice for the change"
    );
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .trade_route_setup("Main run")
            .expect("a setup")
            .cargo,
        TradeRouteSetup::default().cargo
    );
}

#[test]
fn a_negative_card_rate_saves_nothing() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    let route = {
        let store = &mut harness.state_mut().shared_mut().store;
        let route = store.add_route(30_000_142, 30_002_187).expect("a route");
        let service = store
            .add_service(
                route,
                "Courier",
                &RateCard::default(),
                RouteKind::Shortest,
                Some(11),
            )
            .expect("a service");
        store
            .save_trade_route_setup(
                "Main run",
                &TradeRouteSetup {
                    service: Some(service),
                    ..TradeRouteSetup::default()
                },
            )
            .expect("the setup is saved");
        route
    };
    rail(&mut harness, "Markets");

    click_chip(&mut harness, "Freight");
    type_field(&mut harness, "Per m³", "-300.00");
    press_enter(&mut harness);
    assert!(
        shown(&harness, "ISK/m³ cannot be negative."),
        "the negative rate is refused"
    );
    harness.key_press(Key::Escape);
    harness.run_steps(2);

    let services = harness
        .state_mut()
        .shared_mut()
        .store
        .services(route)
        .expect("the services are kept");
    assert_eq!(
        services[0].card.per_m3, None,
        "the negative rate is not saved"
    );
}

#[test]
fn clearing_a_saved_value_saves_it() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    let route = {
        let store = &mut harness.state_mut().shared_mut().store;
        let route = store.add_route(30_000_142, 30_002_187).expect("a route");
        let card = RateCard {
            per_m3: Some(Money::parse_isk("300.00").expect("a rate")),
            ..RateCard::default()
        };
        let service = store
            .add_service(route, "Courier", &card, RouteKind::Shortest, Some(11))
            .expect("a service");
        store
            .save_trade_route_setup(
                "Main run",
                &TradeRouteSetup {
                    service: Some(service),
                    budget: Some(Money::parse_isk("1,000,000.00").expect("a budget")),
                    ..TradeRouteSetup::default()
                },
            )
            .expect("the setup is saved");
        route
    };
    rail(&mut harness, "Markets");

    click_chip(&mut harness, "Budget");
    clear_field(&mut harness, "Budget");
    press_enter(&mut harness);
    harness.key_press(Key::Escape);
    harness.run_steps(2);
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .trade_route_setup("Main run")
            .expect("a setup")
            .budget,
        None,
        "clearing the budget removes the limit"
    );

    click_chip(&mut harness, "Freight");
    clear_field(&mut harness, "Per m³");
    press_enter(&mut harness);
    harness.key_press(Key::Escape);
    harness.run_steps(2);
    let services = harness
        .state_mut()
        .shared_mut()
        .store
        .services(route)
        .expect("the services are kept");
    assert_eq!(
        services[0].card.per_m3, None,
        "clearing the rate removes it"
    );
}

#[test]
fn picking_another_to_station_drops_the_books() {
    let env = env_with_dodixie();
    let mut harness = page_with_books(&env);
    assert!(!books::held(&harness.ctx).is_empty());

    click_chip(&mut harness, "To");
    type_field(&mut harness, "Station name", "Dodixie");
    crate::ui::click(&mut harness, DODIXIE_IX);
    harness.run_steps(2);

    assert!(
        books::held(&harness.ctx).is_empty(),
        "the old books are gone"
    );
    assert!(label_has(&harness, "Prices are not loaded yet."));
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .trade_route_setup("Main run")
            .expect("a setup")
            .to_station,
        DODIXIE_IX_ID
    );
}

#[test]
fn a_cargo_menu_matches_its_picture() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    click_chip(&mut harness, "Cargo");
    harness.run_steps(2);
    menu_picture(&mut harness, "markets-cargo-menu");
}

#[test]
fn a_freight_menu_matches_its_picture() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    {
        let store = &mut harness.state_mut().shared_mut().store;
        let route = store.add_route(30_000_142, 30_002_187).expect("a route");
        let card = RateCard {
            per_m3: Some(Money::parse_isk("300.00").expect("a rate")),
            collateral: Some(Rate::from_ppm(10_000)),
            minimum: Some(Money::from_ten_thousandths(50_000_000_000)),
            ..RateCard::default()
        };
        let service = store
            .add_service(route, "Courier", &card, RouteKind::Shortest, Some(11))
            .expect("a service");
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
    click_chip(&mut harness, "Freight");
    harness.run_steps(2);
    menu_picture(&mut harness, "markets-freight-menu");
}

#[test]
fn a_station_search_menu_matches_its_picture() {
    let env = env_with_dodixie();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    click_chip(&mut harness, "To");
    type_field(&mut harness, "Station name", "Dodixie");
    menu_picture(&mut harness, "markets-station-search");
}

/// Points the pointer at a row's item name, so its pin, hide and copy buttons show.
fn hover_row(harness: &mut Harness<'_, App>, name: &str) {
    crate::ui::hover(harness, name);
    harness.run_steps(2);
}

/// Clicks a button on the hovered row.
fn click_row_button(harness: &mut Harness<'_, App>, label: &str) {
    crate::ui::click(harness, label);
    harness.run_steps(2);
}

/// The saved pick text.
fn saved_picks(harness: &mut Harness<'_, App>) -> Option<String> {
    harness
        .state_mut()
        .shared_mut()
        .store
        .setting(picks::KEY)
        .expect("the pick setting reads")
}

/// Saves the sell mode and the picks before the page reads them.
fn save_market_setup(harness: &mut Harness<'_, App>, sell: SellMode, picks_text: &str) {
    let store = &mut harness.state_mut().shared_mut().store;
    store
        .save_trade_route_setup(
            "Main run",
            &TradeRouteSetup {
                sell_mode: sell,
                ..TradeRouteSetup::default()
            },
        )
        .expect("the setup is saved");
    store
        .set_setting(picks::KEY, picks_text)
        .expect("the picks are saved");
}

#[test]
fn hiding_a_row_removes_it_at_once_and_the_next_update_skips_it() {
    let env = env_with_amarr();
    let mut harness = update_harness(&env, 2, Feed::new(AT_NOW), EsiFeed::default());
    press_update(&mut harness);
    assert!(shown(&harness, "Tritanium"), "the row is there first");

    hover_row(&mut harness, "Tritanium");
    click_row_button(&mut harness, "Hide this item");
    assert!(!shown(&harness, "Tritanium"), "the row leaves at once");
    assert!(label_has(&harness, " · 1 hidden"), "the header counts it");

    // A fresh context reads the hidden item from the store and leaves it out.
    drop(harness);
    let esi = EsiFeed::default();
    let requests = esi.clone();
    let mut fresh = update_harness(&env, 2, Feed::new(AT_NOW), esi);
    assert!(
        !shown(&fresh, "Tritanium"),
        "a fresh context still hides it"
    );
    assert!(shown(&fresh, "Pyerite"), "the other row stays");

    press_update(&mut fresh);
    let urls = requests.urls();
    assert!(
        urls.iter().all(|url| !url.contains("type_id=34")),
        "the next update asks for no hidden item: {urls:?}"
    );
}

#[test]
fn show_hidden_brings_the_row_back_and_its_hide_button_unhides_it() {
    let env = env_with_amarr();
    let mut harness = page_with_books(&env);

    hover_row(&mut harness, "Pyerite");
    click_row_button(&mut harness, "Hide this item");
    assert!(!shown(&harness, "Pyerite"), "the row is hidden");
    assert_eq!(
        saved_picks(&mut harness).as_deref(),
        Some("pinned:;hidden:35")
    );

    crate::ui::click(&mut harness, "Show hidden");
    harness.run_steps(2);
    assert!(shown(&harness, "Pyerite"), "the hidden row comes back");
    assert!(label_has(&harness, " · 1 hidden"), "it is still counted");

    hover_row(&mut harness, "Pyerite");
    click_row_button(&mut harness, "Show this item again");
    assert!(
        saved_picks(&mut harness).as_deref() == Some("pinned:;hidden:"),
        "the hide is cleared"
    );
    assert!(!label_has(&harness, " · 1 hidden"), "the header forgets it");
}

#[test]
fn a_pinned_item_outside_the_cap_is_fetched_and_drawn_with_the_pin() {
    let env = env_with_amarr();
    let esi = EsiFeed::default();
    let requests = esi.clone();
    let mut harness = update_harness(&env, 1, Feed::new(AT_NOW), esi);
    harness
        .state_mut()
        .shared_mut()
        .store
        .set_setting(picks::KEY, "pinned:36;hidden:")
        .expect("the pin is saved");
    press_update(&mut harness);

    assert!(
        requests.urls().iter().any(|url| url.contains("type_id=36")),
        "the pinned item was fetched: {:?}",
        requests.urls()
    );
    assert!(shown(&harness, "Mexallon"), "the pinned row is drawn");
    assert!(shown(&harness, "Pinned: always checked"), "its pin shows");
    assert!(label_has(&harness, " and 1 pinned"), "the header counts it");
}

#[test]
fn a_pinned_row_without_profit_keeps_its_row_and_leaves_the_footer() {
    let env = env_with_amarr();
    let mut harness = page_with_books(&env);
    let footer = footer_text(&harness);
    assert!(!footer.is_empty(), "the footer is drawn");

    harness
        .state_mut()
        .shared_mut()
        .store
        .set_setting(picks::KEY, "pinned:36;hidden:")
        .expect("the pin is saved");
    picks::reload(&harness.ctx);
    books::seed(
        &harness.ctx,
        &[
            book(
                TRITANIUM,
                vec![order("4.60", 100_000), order("4.50", 40_000)],
                vec![order("5.05", 200_000)],
            ),
            book(
                PYERITE,
                vec![order("4.00", 100_000)],
                vec![order("4.35", 100_000)],
            ),
            book(36, vec![order("5.00", 10_000)], vec![order("4.00", 10_000)]),
        ],
    );
    harness.run_steps(2);

    assert!(shown(&harness, "Mexallon"), "the pinned row stays");
    assert!(shown(&harness, "Pinned: always checked"), "its pin shows");
    assert_eq!(footer_text(&harness), footer, "the footer is unchanged");
    assert!(
        shown(&harness, "2 items make a profit"),
        "a pinned row without profit does not count"
    );
}

#[test]
fn pinning_a_hidden_item_unhides_it() {
    let env = env_with_amarr();
    let mut harness = page_with_books(&env);

    hover_row(&mut harness, "Pyerite");
    click_row_button(&mut harness, "Hide this item");
    crate::ui::click(&mut harness, "Show hidden");
    harness.run_steps(2);

    hover_row(&mut harness, "Pyerite");
    click_row_button(&mut harness, "Pin: always check this item");

    assert_eq!(
        saved_picks(&mut harness).as_deref(),
        Some("pinned:35;hidden:"),
        "the pin replaces the hide"
    );
    assert!(shown(&harness, "Pinned: always checked"), "the pin shows");
    assert!(!label_has(&harness, " · 1 hidden"), "nothing is hidden now");
}

#[test]
fn a_broken_saved_pick_list_notices_once_and_counts_as_empty() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    harness
        .state_mut()
        .shared_mut()
        .store
        .set_setting(picks::KEY, "pinned:oops;hidden:")
        .expect("the broken text is saved");
    books::seed(&harness.ctx, &example_books());
    rail(&mut harness, "Markets");
    harness.run_steps(2);

    let texts = notices(&mut harness);
    assert_eq!(
        texts
            .iter()
            .filter(|text| text.contains("pins and hides"))
            .count(),
        1,
        "one notice: {texts:?}"
    );
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .setting(picks::KEY)
            .expect("the setting reads"),
        None,
        "the broken key is cleared"
    );
    assert!(shown(&harness, "Tritanium"), "both rows count as visible");
    assert!(shown(&harness, "Pyerite"));
}

#[test]
fn the_copy_button_copies_one_step_under_the_best_sell_order() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    save_market_setup(&mut harness, SellMode::SellOrder, "pinned:;hidden:");
    rail(&mut harness, "Markets");
    let mut tritanium = book(
        TRITANIUM,
        vec![order("4.00", 100_000)],
        vec![order("5.05", 200_000)],
    );
    tritanium.best_ask = Some(Money::parse_isk("63,000.00").expect("a sell order"));
    books::seed(&harness.ctx, &[tritanium]);
    harness.run_steps(2);

    hover_row(&mut harness, "Tritanium");
    let tip = crate::ui::hover(&mut harness, "Copy price");
    assert!(
        tip.iter().any(|text| text.contains("Copy 62,990.00")),
        "the hover quotes the stepped price: {tip:?}"
    );
    harness.get_by_label("Copy price").click();
    harness.step();
    assert_eq!(copied_text(&harness).as_deref(), Some("62990"));
    let mut buy_orders = page_with_books(&env_with_amarr());
    hover_row(&mut buy_orders, "Tritanium");
    assert!(
        !shown(&buy_orders, "Copy price"),
        "selling into buy orders has no copy button"
    );
}

/// The picture's books: a run that sells 1,995 units and stops at the margin on the next slice.
fn picture_books() -> Vec<Book> {
    vec![Book {
        type_id: TRITANIUM,
        fetched_at: NOW - 120,
        unit_volume: Volume::parse_decimal("0.1").expect("a volume"),
        sold_a_day: Some(12_000),
        history_at: Some(-26),
        middle: None,
        out_of_reach: None,
        sell: vec![
            order("56,900.00", 1_200),
            order("57,070.00", 795),
            order("58,250.00", 1_008),
        ],
        buy: vec![order("63,010.00", 1_500), order("62,970.00", 1_503)],
        best_ask: None,
        source_sold_a_day: None,
        best_bid: None,
    }]
}

#[test]
fn hovering_a_number_cell_shows_the_receipt_and_the_item_cell_does_not() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    books::seed(&harness.ctx, &picture_books());
    harness.run_steps(2);

    let item = harness.get_by_label("Tritanium").rect();
    let tip = crate::ui::hover_at(&mut harness, item.center());
    assert!(
        !tip.iter().any(|text| text.contains("Stops at")),
        "the Item cell shows no receipt: {tip:?}"
    );

    let run = harness.get_by_label("1,995 · 2,608,113.75").rect();
    let tip = crate::ui::hover_at(&mut harness, run.center());
    assert!(
        tip.iter()
            .any(|text| text.contains("Stops at 1,995 units:")),
        "the Run cell shows the receipt: {tip:?}"
    );
    for text in [
        "Tritanium · 1,995 units",
        "Buy at Jita 4-4 · cheapest first",
        "Sell at Amarr VIII · highest bid first",
        "Paid",
        "Received",
        "Sales tax 7.5%",
        "Broker fee · none when you sell into buy orders",
        "Freight · I fly it myself",
        "Profit",
        "Order books 2 min old · sales history to 6 Dec.",
    ] {
        assert!(
            crate::ui::shown(&harness, text),
            "{text:?} is in the receipt"
        );
    }
    crate::ui::picture(&mut harness, "markets-receipt");
}

/// The warning picture's books: a row with two warnings, then one with a single warning. Both sell
/// 918 units at 32 a day; the first rests on its one large buy order, the second is spread across
/// ten orders on each side.
fn warning_books() -> Vec<Book> {
    let mut two = book(
        TRITANIUM,
        vec![order("662.00", 918)],
        vec![order("4,414.00", 1_000), order("1,085.00", 1_085)],
    );
    two.sold_a_day = Some(32);
    // One m³ a unit, as in the picture, so the ISK/m³ cell holds a four-digit value.
    two.unit_volume = Volume::parse_decimal("1").expect("a volume");
    let mut one_sell: Vec<Order> = (0..9).map(|_| order("662.00", 100)).collect();
    one_sell.push(order("662.00", 18));
    let mut one_buy: Vec<Order> = (0..9).map(|_| order("4,414.00", 100)).collect();
    one_buy.push(order("4,414.00", 18));
    let mut one = book(PYERITE, one_sell, one_buy);
    one.sold_a_day = Some(32);
    one.unit_volume = Volume::parse_decimal("1").expect("a volume");
    vec![two, one]
}

#[test]
fn warning_picture() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    books::seed(&harness.ctx, &warning_books());
    harness.run_steps(2);

    assert!(
        label_has(&harness, "29 days of trade"),
        "both slow rows carry the first tag"
    );
    assert!(
        label_has(&harness, "+1"),
        "the two-warning row counts the other"
    );
    let run = harness
        .query_all_by_label_contains("918 ·")
        .next()
        .expect("the two-warning row's run cell")
        .rect();
    // The first hover shows the row's pin and hide buttons; the next rests on the receipt.
    crate::ui::hover_at(&mut harness, run.center());
    let tip = crate::ui::hover_at(&mut harness, run.center());
    for text in [
        "29 days of trade: 918 units is 29 days of sales at 32 a day.",
        "Rests on one order: without the best buy order (1,000 units at 4,414.00) this run makes 0.31 M, not 3.14 M.",
    ] {
        assert!(
            tip.iter().any(|line| line.contains(text)),
            "{text:?} is in the receipt: {tip:?}"
        );
    }
    crate::ui::picture(&mut harness, "markets-warnings");
}

#[test]
fn no_warning_row() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    let spread = book(
        TRITANIUM,
        (0..5).map(|_| order("4.00", 100)).collect(),
        (0..5).map(|_| order("5.00", 100)).collect(),
    );
    books::seed(&harness.ctx, &[spread]);
    harness.run_steps(2);

    for tag in [
        "better bid out of reach",
        "days of trade",
        "rests on one order",
        "over 30-day price",
        "pays more",
        "courier contracts",
    ] {
        assert!(!label_has(&harness, tag), "no {tag:?} tag is drawn");
    }
    let run = harness
        .query_all_by_label_contains("500 ·")
        .next()
        .expect("the run cell")
        .rect();
    crate::ui::hover_at(&mut harness, run.center());
    let tip = crate::ui::hover_at(&mut harness, run.center());
    assert!(
        tip.iter().any(|line| line.contains("Stops at 500 units:")),
        "the receipt still shows: {tip:?}"
    );
    for text in [
        "days of trade:",
        "Rests on one order:",
        "over 30-day price:",
    ] {
        assert!(
            !tip.iter().any(|line| line.contains(text)),
            "no warning sentence: {tip:?}"
        );
    }
}

#[test]
fn buy_order_receipt_adds_up() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    save_buy_style(&mut harness, "buy_order", "1");
    rail(&mut harness, "Markets");
    books::seed(&harness.ctx, &[buy_order_book("51,010.00", 1_840, 1_995)]);
    harness.run_steps(2);

    let run = harness
        .query_all_by_label_contains("1,840 ·")
        .next()
        .expect("the run cell")
        .rect();
    crate::ui::hover_at(&mut harness, run.center());
    let tip = crate::ui::hover_at(&mut harness, run.center());
    for text in [
        "Your buy order at Jita 4-4",
        "that is 1 day of sales at 1,840 a day.",
        "Broker fee 3% on your buy order",
        "Stops at 1,840 units: your buy order's days of sales are used up.",
    ] {
        assert!(
            tip.iter().any(|line| line.contains(text)),
            "{text:?} is in the receipt: {tip:?}"
        );
    }
}

#[test]
fn a_pinned_row_and_hidden_link_match_their_picture() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    save_market_setup(&mut harness, SellMode::SellOrder, "pinned:36;hidden:35");
    rail(&mut harness, "Markets");
    let mut tritanium = book(
        TRITANIUM,
        vec![order("4.00", 100_000)],
        vec![order("5.05", 200_000)],
    );
    tritanium.best_ask = Some(Money::parse_isk("4.70").expect("a sell order"));
    books::seed(
        &harness.ctx,
        &[
            tritanium,
            book(
                PYERITE,
                vec![order("4.00", 100_000)],
                vec![order("4.35", 100_000)],
            ),
            book(
                36,
                vec![order("10.00", 100_000)],
                vec![order("12.00", 200_000)],
            ),
        ],
    );
    harness.run_steps(2);
    hover_row(&mut harness, "Tritanium");
    crate::ui::picture(&mut harness, "markets-pins");
}
