use super::*;

use std::io::Write;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use bzip2::Compression as BzCompression;
use bzip2::write::BzEncoder;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use eve_means_of_profit::markets::{history_import, hub_update};
use flate2::Compression;
use flate2::write::GzEncoder;
use mop_core::fees::Standing;
use mop_core::freight::RateCard;
use mop_core::money::Rate;
use mop_core::volume::Volume;
use mop_esi::error::EsiError;
use mop_esi::http::{Http, HttpRequest, HttpResponse};
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_sde::RouteKind;
use mop_store::RouteEnd;
use mop_store::changes::OrderRow;
use mop_store::hubs::Hauling;
use mop_store::plans::SellMode;
use mop_store::wallet::{JournalRow, TransactionRow};
use mop_store::{CharacterStanding, StandingKind, Store};
use rusqlite::{Connection, params};

const JITA: i64 = 60_003_760;
const AMARR: i64 = 60_008_494;
const JITA_SYSTEM: u32 = 30_000_142;
const AMARR_SYSTEM: u32 = 30_002_187;
const FORGE: u32 = 10_000_002;
const DOMAIN: u32 = 10_000_043;
const PERIMETER_STATION: i64 = 60_010_003;
const PERIMETER_SYSTEM: u32 = 30_000_144;
/// Day 51 of 1970, so the histories below reach back more than the 30 days Markets compares.
const NOW: i64 = 1_000_000 + 40 * 86_400;
const AT_NOW: &str = "Sat, 21 Feb 1970 13:46:40 GMT";

/// One item of the fixed Markets data set: the same prices, volumes and stock at both stations.
struct MarketItem {
    type_id: u32,
    name: &'static str,
    /// The cheapest sell order at Jita 4-4.
    jita_sell: &'static str,
    /// The highest buy order at Jita 4-4.
    jita_buy: &'static str,
    /// How many units Jita lists on its cheapest sell order.
    jita_listed: u64,
    /// The highest buy order at Amarr VIII.
    amarr_bid: &'static str,
    /// The cheapest sell order at Amarr VIII.
    amarr_ask: &'static str,
    /// The player's own sell orders at Amarr VIII.
    own_listed: u64,
    /// Units the destination region sells on an ordinary day.
    sold_day: u64,
}

/// Seven real items the test game data holds, with believable highsec mineral and industrial prices.
/// Tritanium is capped by Max per item on Restock; Nocxium is sold out at Amarr; Tritanium's Jita
/// supply also caps its Explore quantity.
const ITEMS: &[MarketItem] = &[
    MarketItem {
        type_id: 34,
        name: "Tritanium",
        jita_sell: "4.00",
        jita_buy: "3.60",
        jita_listed: 1_200_000,
        amarr_bid: "5.60",
        amarr_ask: "6.10",
        own_listed: 900_000,
        sold_day: 450_000,
    },
    MarketItem {
        type_id: 35,
        name: "Pyerite",
        jita_sell: "8.50",
        jita_buy: "7.90",
        jita_listed: 4_000_000,
        amarr_bid: "11.20",
        amarr_ask: "12.40",
        own_listed: 60_000,
        sold_day: 80_000,
    },
    MarketItem {
        type_id: 36,
        name: "Mexallon",
        jita_sell: "34.00",
        jita_buy: "31.50",
        jita_listed: 800_000,
        amarr_bid: "42.00",
        amarr_ask: "46.00",
        own_listed: 20_000,
        sold_day: 9_000,
    },
    MarketItem {
        type_id: 37,
        name: "Isogen",
        jita_sell: "135.00",
        jita_buy: "126.00",
        jita_listed: 120_000,
        amarr_bid: "168.00",
        amarr_ask: "182.00",
        own_listed: 800,
        sold_day: 1_800,
    },
    MarketItem {
        type_id: 38,
        name: "Nocxium",
        jita_sell: "540.00",
        jita_buy: "505.00",
        jita_listed: 18_000,
        amarr_bid: "660.00",
        amarr_ask: "715.00",
        own_listed: 0,
        sold_day: 260,
    },
    MarketItem {
        type_id: 39,
        name: "Zydrine",
        jita_sell: "2150.00",
        jita_buy: "2020.00",
        jita_listed: 2_500,
        amarr_bid: "2650.00",
        amarr_ask: "2920.00",
        own_listed: 300,
        sold_day: 70,
    },
    MarketItem {
        type_id: 3689,
        name: "Mechanical Parts",
        jita_sell: "720.00",
        jita_buy: "675.00",
        jita_listed: 8_000,
        amarr_bid: "890.00",
        amarr_ask: "965.00",
        own_listed: 1_200,
        sold_day: 600,
    },
];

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
        "INSERT INTO stations (id, name, system_id, owner_id, faction_id) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            60008494_i64,
            "Amarr VIII (FromOris) - Emperor Family Academy",
            30_002_187_i64,
            1_000_061_i64,
            500_003_i64
        ],
    )
    .expect("the station is named");
    drop(db);
    env
}

#[test]
fn clicking_markets_shows_the_any_pair_page() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");

    assert_eq!(
        harness.query_all_by_label("Markets").count(),
        2,
        "the rail label and the page title are shown"
    );
    assert!(shown(&harness, "Any pair"), "the Any pair tab is shown");
    assert!(shown(&harness, "Update"), "the Update button is shown");
}

#[test]
fn a_saved_hub_opens_on_its_tab() {
    let env = env_with_amarr();
    Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .add_hub("Jita to Amarr")
        .expect("the hub is saved");
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");

    assert!(shown(&harness, "Any pair"), "Any pair stays a tab");
    assert!(
        shown(&harness, "Jita to Amarr"),
        "the saved hub's tab is shown"
    );
    assert!(
        shown(&harness, "Hub settings"),
        "the saved hub's card is open"
    );
}

/// A summary file holding both regions and both sides of every item of the fixed data set.
fn summary_text() -> String {
    let mut text =
        "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet"
            .to_owned();
    for item in ITEMS {
        push_summary_row(
            &mut text,
            FORGE,
            item.type_id,
            false,
            item.jita_sell,
            item.jita_listed,
        );
        push_summary_row(
            &mut text,
            FORGE,
            item.type_id,
            true,
            item.jita_buy,
            5_000_000,
        );
        push_summary_row(
            &mut text,
            DOMAIN,
            item.type_id,
            true,
            item.amarr_bid,
            10_000_000,
        );
        push_summary_row(
            &mut text,
            DOMAIN,
            item.type_id,
            false,
            item.amarr_ask,
            500_000,
        );
    }
    text
}

fn push_summary_row(
    text: &mut String,
    region: u32,
    type_id: u32,
    is_buy: bool,
    price: &str,
    volume: u64,
) {
    let side = if is_buy { "true" } else { "false" };
    text.push_str(&format!(
        "\n{region}|{type_id}|{side},{price},{price},{price},0.0,{price},{volume},3,{price},1"
    ));
}

fn esi_order(
    order_id: u64,
    type_id: u32,
    location: i64,
    system: u32,
    is_buy: bool,
    price: &str,
    units: u64,
) -> String {
    format!(
        r#"{{"order_id":{order_id},"type_id":{type_id},"location_id":{location},"system_id":{system},"is_buy_order":{is_buy},"price":{price},"volume_remain":{units},"range":"station"}}"#
    )
}

fn json_list(orders: &[String]) -> String {
    format!("[{}]", orders.join(","))
}

/// Twelve ordinary days ending at the fixed clock's day, all at one price and volume.
/// The 51 days up to yesterday. The last 7 have this price and volume, the ones before `older`.
fn history_json(price: &str, volume: u64, older: (&str, u64)) -> String {
    let mut rows = Vec::new();
    for day in 0..=50 {
        let (month, date) = if day < 31 {
            (1, day + 1)
        } else {
            (2, day - 30)
        };
        let (price, volume) = if day < 44 { older } else { (price, volume) };
        rows.push(format!(
            r#"{{"average":{price},"date":"1970-{month:02}-{date:02}","highest":{price},"lowest":{price},"order_count":3,"volume":{volume}}}"#
        ));
    }
    format!("[{}]", rows.join(","))
}

#[derive(Clone)]
struct Feed {
    body: Arc<Vec<u8>>,
}

impl Feed {
    fn new(text: &str) -> Self {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(text.as_bytes())
            .expect("the summary is written");
        let body = encoder.finish().expect("the summary is zipped");
        Self {
            body: Arc::new(body),
        }
    }
}

impl BytesHttp for Feed {
    fn get_bytes(
        &self,
        _url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        Ok(BytesResponse {
            status: 200,
            etag: Some("\"1\"".to_owned()),
            last_modified: Some(AT_NOW.to_owned()),
            retry_after: None,
            body: self.body.as_ref().clone(),
        })
    }
}

#[derive(Clone)]
struct EsiFake {
    orders: Arc<BTreeMap<(u32, u32), String>>,
    histories: Arc<BTreeMap<(u32, u32), String>>,
}

impl EsiFake {
    fn new() -> Self {
        Self::with_perimeter_orders(false)
    }

    /// The same answers with orders at a Perimeter 2-1 station for a hub inside The Forge.
    fn with_forge_pair() -> Self {
        Self::with_perimeter_orders(true)
    }

    fn with_perimeter_orders(add_perimeter: bool) -> Self {
        let mut orders = BTreeMap::new();
        let mut histories = BTreeMap::new();
        let base = u64::from(JITA_SYSTEM);
        for item in ITEMS {
            let id = u64::from(item.type_id);
            let mut forge_orders = vec![
                esi_order(
                    base + id * 10 + 1,
                    item.type_id,
                    JITA,
                    JITA_SYSTEM,
                    false,
                    item.jita_sell,
                    item.jita_listed,
                ),
                esi_order(
                    base + id * 10 + 2,
                    item.type_id,
                    JITA,
                    JITA_SYSTEM,
                    true,
                    item.jita_buy,
                    5_000_000,
                ),
            ];
            if add_perimeter {
                forge_orders.push(esi_order(
                    base + id * 10 + 5,
                    item.type_id,
                    PERIMETER_STATION,
                    PERIMETER_SYSTEM,
                    false,
                    item.jita_sell,
                    item.jita_listed,
                ));
                forge_orders.push(esi_order(
                    base + id * 10 + 6,
                    item.type_id,
                    PERIMETER_STATION,
                    PERIMETER_SYSTEM,
                    true,
                    item.jita_buy,
                    5_000_000,
                ));
            }
            orders.insert((FORGE, item.type_id), json_list(&forge_orders));
            orders.insert(
                (DOMAIN, item.type_id),
                json_list(&[
                    esi_order(
                        base + id * 10 + 3,
                        item.type_id,
                        AMARR,
                        AMARR_SYSTEM,
                        true,
                        item.amarr_bid,
                        10_000_000,
                    ),
                    esi_order(
                        base + id * 10 + 4,
                        item.type_id,
                        AMARR,
                        AMARR_SYSTEM,
                        false,
                        item.amarr_ask,
                        500_000,
                    ),
                ]),
            );
            histories.insert(
                (FORGE, item.type_id),
                history_json(
                    item.jita_sell,
                    item.sold_day,
                    (item.jita_sell, item.sold_day),
                ),
            );
            // Zydrine sold less before this week, and Mexallon cost more.
            let older = match item.type_id {
                39 => (item.amarr_bid, 40),
                36 => ("70.00", item.sold_day),
                _ => (item.amarr_bid, item.sold_day),
            };
            histories.insert(
                (DOMAIN, item.type_id),
                history_json(item.amarr_bid, item.sold_day, older),
            );
        }
        Self {
            orders: Arc::new(orders),
            histories: Arc::new(histories),
        }
    }
}

fn market_key(url: &str) -> (u32, u32) {
    let region = url
        .split("/markets/")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .and_then(|text| text.parse::<u32>().ok())
        .expect("a region in the URL");
    let type_id = url
        .split("type_id=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .and_then(|text| text.parse::<u32>().ok())
        .expect("a type id in the URL");
    (region, type_id)
}

impl Http for EsiFake {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
        let key = market_key(&request.url);
        let source = if request.url.contains("/history/") {
            &self.histories
        } else {
            &self.orders
        };
        let body = source
            .get(&key)
            .ok_or_else(|| EsiError::Network(format!("unexpected request {}", request.url)))?
            .clone();
        Ok(HttpResponse {
            status: 200,
            headers: vec![("last-modified".to_owned(), AT_NOW.to_owned())],
            body: body.into_bytes(),
        })
    }
}

/// The fixed data set on disk: hub "Amarr", its stock list, Main's own sell orders and one week's
/// Tritanium sale.
fn seeded_env() -> Env {
    let env = env_with_amarr();
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let hub = store.add_hub("Amarr").expect("the hub is saved");
        let mut settings = store.hub(hub).expect("the hub reads");
        settings.from_station = JITA;
        settings.to_station = AMARR;
        settings.max_per_item = Money::parse_isk("8,000,000.00").expect("a max per item");
        store.save_hub(&settings).expect("the hub saves");
        let character_id = i64::try_from(MAIN).expect("a character id that fits");
        store
            .set_hub_characters(hub, &BTreeSet::from([character_id]))
            .expect("the hub's character is saved");
        for item in ITEMS {
            store
                .set_stock_item(hub, item.type_id)
                .expect("the stock item is saved");
        }
        let mut orders = Vec::new();
        for item in ITEMS.iter().filter(|item| item.own_listed > 0) {
            orders.push(OrderRow {
                order_id: 7_000_000 + i64::from(item.type_id),
                type_id: item.type_id,
                location_id: AMARR,
                is_buy: false,
                price: Money::parse_isk(item.amarr_ask).expect("an own order price"),
                volume_remain: item.own_listed,
            });
        }
        store
            .record_orders(MAIN, NOW, &orders)
            .expect("the own orders are recorded");

        let sold_at = NOW - 1_000;
        store
            .save_transactions(
                MAIN,
                NOW,
                &[TransactionRow {
                    transaction_id: 8_000_001,
                    at: sold_at,
                    client_id: 90_000_001,
                    is_buy: false,
                    is_personal: false,
                    journal_ref_id: 8_000_001,
                    location_id: AMARR,
                    quantity: 300_000,
                    type_id: 34,
                    unit_price: Money::parse_isk("5.60").expect("a sale price"),
                }],
            )
            .expect("the week's sale is saved");
        let tax = Money::parse_isk("126,000.00").expect("the sales tax");
        store
            .save_journal(
                MAIN,
                NOW,
                &[JournalRow {
                    id: 8_000_001,
                    at: sold_at,
                    ref_type: "transaction_tax".to_owned(),
                    ref_id: None,
                    first_party_id: None,
                    second_party_id: None,
                    amount: Some(Money::ZERO.checked_sub(tax).expect("a negative fee")),
                    balance: None,
                    reason: None,
                    tax: None,
                    tax_receiver_id: None,
                    context_id: None,
                    context_id_type: None,
                    description: String::new(),
                }],
            )
            .expect("the sales tax is saved");
    }
    env
}

/// A 1280x720 App harness with Main logged in, the clock fixed at NOW and no network.
fn markets_harness(env: &Env) -> Harness<'static, App> {
    let clock = Arc::new(AtomicI64::new(NOW));
    let at = Arc::clone(&clock);
    markets_harness_with_clock(env, Box::new(move || at.load(Ordering::SeqCst)))
}

fn markets_harness_with_clock(
    env: &Env,
    clock: Box<dyn Fn() -> i64 + Send>,
) -> Harness<'static, App> {
    markets_harness_for(env, clock, vec![character(MAIN, "Main")])
}

fn markets_harness_for(
    env: &Env,
    clock: Box<dyn Fn() -> i64 + Send>,
    characters: Vec<Character>,
) -> Harness<'static, App> {
    // The game data was checked just now, so no check runs against the test's missing network.
    Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .set_setting("last_sde_check", &NOW.to_string())
        .expect("the check time saves");
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock,
        eve: Box::new(FakeEve::new(characters, None)),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 720.0))
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| {
            let mut app = crate::ui::start_on_today(&cc.egui_ctx, config);
            crate::ui::wait_for_worker(app.shared_mut());
            app
        });
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness
}

fn click_update(harness: &mut Harness<'_, App>) {
    let node = harness
        .query_all_by_label("Update")
        .filter(|node| node.accesskit_node().role() == Role::Button)
        .min_by(|left, right| {
            left.rect()
                .top()
                .partial_cmp(&right.rect().top())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .expect("an Update button");
    node.click();
    harness.run_steps(1);
}

fn wait_update(harness: &mut Harness<'_, App>) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while hub_update::running(&harness.ctx) {
        harness.run_steps(1);
        assert!(Instant::now() < deadline, "the update did not finish");
        thread::sleep(Duration::from_millis(5));
    }
    harness.run_steps(2);
}

/// The App on the Markets page with the fixed hub, stock and (through the fake network) prices.
/// Keep the folder it returns: the app reads its game data and writes its database there.
fn market_harness() -> (Env, Harness<'static, App>) {
    let env = seeded_env();
    let harness = market_harness_on(&env);
    (env, harness)
}

fn market_harness_on(env: &Env) -> Harness<'static, App> {
    market_harness_with(env, EsiFake::new())
}

fn market_harness_with(env: &Env, esi: EsiFake) -> Harness<'static, App> {
    let mut harness = markets_harness(env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    hub_update::set_clients(
        &harness.ctx,
        Arc::new(Feed::new(&summary_text())),
        Arc::new(esi),
    );
    harness.run_steps(2);
    click_update(&mut harness);
    wait_update(&mut harness);
    until(&mut harness, "the restock rows", |h| shown(h, "Tritanium"));
    harness.run_steps(2);
    harness
}

fn market_harness_with_traders(env: &Env) -> Harness<'static, App> {
    let clock = Arc::new(AtomicI64::new(NOW));
    let at = Arc::clone(&clock);
    let mut harness = markets_harness_for(
        env,
        Box::new(move || at.load(Ordering::SeqCst)),
        vec![character(MAIN, "Kessa Dorn"), character(ALT, "Tamo Rhul")],
    );
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    let esi = EsiFake::new();
    hub_update::set_clients(
        &harness.ctx,
        Arc::new(Feed::new(&summary_text())),
        Arc::new(esi),
    );
    harness.run_steps(2);
    click_update(&mut harness);
    wait_update(&mut harness);
    until(&mut harness, "the restock rows", |h| shown(h, "Tritanium"));
    harness.run_steps(2);
    harness
}

#[test]
fn restock_picture_shows_sold_out_and_capped_rows() {
    let (_env, mut harness) = market_harness();

    assert!(shown(&harness, "Amarr"), "the hub tab and card say Amarr");
    assert!(shown(&harness, "Sold out"), "Nocxium is sold out at Amarr");
    assert!(
        harness
            .query_all_by_label_contains("Capped")
            .next()
            .is_some(),
        "Tritanium's To buy is capped"
    );
    assert!(shown(&harness, "Tritanium"));
    assert!(shown(&harness, "Mechanical Parts"));
    assert!(shown(&harness, ITEMS[0].name));
    assert!(shown(&harness, ITEMS[6].name));
    crate::ui::snapshot(&mut harness, "markets-restock");
}

/// Hovers the first label on screen that reads `text` and returns every tip line shown.
fn tips(harness: &mut Harness<'_, App>, text: &str) -> Vec<String> {
    crate::ui::hover(harness, text)
}

#[test]
fn the_period_switch_changes_the_sales_and_not_the_tags() {
    let (env, mut harness) = market_harness();
    // 70 a day this week against (23 x 40 + 7 x 70) / 30 = 47 a day over 30 days.
    assert!(
        shown(&harness, "\u{25b2} 49% 70"),
        "the arrow says how far this week is from the 30 days"
    );
    assert!(shown(&harness, "Dip"));
    let dip = tips(&mut harness, "Dip");
    // Mexallon lists at 46.00: 70.00 was the middle of 30 days, 42.00 of the last 7.
    assert!(
        dip.iter()
            .any(|tip| tip.contains("Hub: 34% under 30d median, 10% over 7d median")),
        "the tag names both medians: {dip:?}"
    );
    crate::ui::picture(&mut harness, "markets-dip-hover");
    harness.remove_cursor();
    harness.run_steps(2);

    crate::ui::click(&mut harness, "30d");
    harness.run_steps(3);
    assert!(
        shown(&harness, "\u{25b2} 49% 47"),
        "the number changes and the arrow stays"
    );
    assert!(shown(&harness, "Dip"), "the tag does not follow the switch");
    // 1,410 in 30 days is 47 a day: 7 days are 329, and 300 are listed.
    assert!(shown(&harness, "29"), "To buy follows the switch");
    crate::ui::snapshot(&mut harness, "markets-restock-30d");

    let greyed = tips(&mut harness, "90d");
    assert!(
        greyed
            .iter()
            .any(|tip| tip == "30 days kept. Raise Keep in Market data"),
        "{greyed:?}"
    );
    crate::ui::click(&mut harness, "90d");
    harness.run_steps(3);
    assert!(
        shown(&harness, "\u{25b2} 49% 47"),
        "the greyed period cannot be picked"
    );
    let saved = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .setting("markets.period")
        .expect("the setting reads");
    assert_eq!(saved.as_deref(), Some("30"), "the period is remembered");
}

/// The messages of the window's bottom line, over a page with its table filled.
#[test]
fn bottom_line_pictures_show_a_notice_an_error_and_all_messages() {
    use eve_means_of_profit::status::{Action, Notice};
    const REFUSED: &str = "Could not log in: EVE's login server answered 400: \
        {\"error\":\"invalid_grant\",\"error_description\":\"The authorization code is expired, \
        was already used, or was issued to another application.\"}";
    let game_data = Notice::info("Game data build 3142455 is available.")
        .with_action(Action::Update { build: 3_142_455 });

    let (_env, mut harness) = market_harness();
    harness.set_size(vec2(1280.0, 720.0));
    harness.state_mut().shared_mut().notices = vec![game_data];
    harness.run_steps(3);
    crate::ui::snapshot(&mut harness, "bottom-line-notice");

    rail(&mut harness, "Characters");
    // The page looks for jEve data on the worker: wait for its answer, which the picture shows.
    until(&mut harness, "the jEve answer", |h| {
        shown(h, "No jEve data file.")
    });
    let notices = &mut harness.state_mut().shared_mut().notices;
    notices.push(Notice::info(
        "Character data is 2d old. Refresh it on the Characters page.",
    ));
    notices.push(Notice::error(REFUSED));
    notices.push(Notice::error(REFUSED));
    harness.run_steps(3);
    assert!(shown(&harness, REFUSED));
    assert!(shown(&harness, "2 more"));
    crate::ui::snapshot(&mut harness, "bottom-line-error");

    rail(&mut harness, "Markets");
    crate::ui::click(&mut harness, "Hide");
    assert!(shown(&harness, "3 messages"));
    crate::ui::snapshot(&mut harness, "bottom-line-hidden");

    crate::ui::click(&mut harness, "3 messages");
    assert!(!shown(&harness, "3 messages"));
    crate::ui::snapshot(&mut harness, "bottom-line-open");

    harness.set_size(vec2(1024.0, 640.0));
    harness.run_steps(3);
    crate::ui::snapshot(&mut harness, "bottom-line-smallest");
}

/// Answers the first 11 days with an empty published file, then waits on the gate for the 12th.
#[derive(Clone)]
struct BlockingHistory {
    calls: Arc<Mutex<Vec<String>>>,
    body: Arc<Vec<u8>>,
    gate: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl BlockingHistory {
    fn new(gate: mpsc::Receiver<()>) -> Self {
        let mut encoder = BzEncoder::new(Vec::new(), BzCompression::default());
        encoder
            .write_all(
                b"average,date,highest,lowest,order_count,volume,http_last_modified,region_id,type_id\r\n",
            )
            .expect("the empty day compresses");
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            body: Arc::new(encoder.finish().expect("the empty day compresses")),
            gate: Arc::new(Mutex::new(gate)),
        }
    }

    fn calls(&self) -> usize {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

impl BytesHttp for BlockingHistory {
    fn get_bytes(
        &self,
        url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        let date = url
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_prefix("market-history-"))
            .and_then(|name| name.strip_suffix(".csv.bz2"))
            .unwrap_or_default()
            .to_owned();
        let count = {
            let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
            calls.push(date);
            calls.len()
        };
        if count >= 12 {
            let released = self
                .gate
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .recv()
                .is_ok();
            if !released {
                return Err(MarketError::Network("the gate is closed".to_owned()));
            }
            return Ok(BytesResponse {
                status: 500,
                etag: None,
                last_modified: None,
                retry_after: None,
                body: Vec::new(),
            });
        }
        Ok(BytesResponse {
            status: 200,
            etag: None,
            last_modified: None,
            retry_after: None,
            body: (*self.body).clone(),
        })
    }
}

#[test]
fn bottom_line_history_picture_shows_the_days_saved() {
    let env = seeded_env();
    let clock = Arc::new(AtomicI64::new(NOW));
    let at = Arc::clone(&clock);
    let mut harness = markets_harness_with_clock(&env, Box::new(move || at.load(Ordering::SeqCst)));
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    let esi = EsiFake::new();
    hub_update::set_clients(
        &harness.ctx,
        Arc::new(Feed::new(&summary_text())),
        Arc::new(esi),
    );
    harness.run_steps(2);
    click_update(&mut harness);
    wait_update(&mut harness);
    until(&mut harness, "the restock rows", |h| shown(h, "Tritanium"));
    harness.run_steps(2);

    let (release, wait) = mpsc::channel();
    let fake = BlockingHistory::new(wait);
    harness
        .state_mut()
        .import_sales_history_at_start(Arc::new(fake.clone()));
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut reached = false;
    while Instant::now() < deadline {
        clock.fetch_add(2, Ordering::SeqCst);
        harness.run_steps(1);
        if history_import::progress(&harness.ctx) == Some((12, 30)) && fake.calls() >= 12 {
            reached = true;
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(reached, "the run reached 12 of 30 days");
    clock.store(NOW, Ordering::SeqCst);
    harness.state_mut().shared_mut().notices.clear();
    harness.run_steps(1);
    assert!(shown(&harness, "Market history: 12 of 30 days"));
    assert!(
        harness.state_mut().shared_mut().notices.is_empty(),
        "no message covers the progress"
    );
    crate::ui::snapshot(&mut harness, "bottom-line-history");

    release.send(()).expect("the day is released");
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        clock.fetch_add(2, Ordering::SeqCst);
        harness.run_steps(1);
        if !history_import::running(&harness.ctx) {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!history_import::running(&harness.ctx));
}

#[test]
fn explore_picture_shows_the_hub_rows() {
    let (_env, mut harness) = market_harness();
    crate::ui::click(&mut harness, "Explore");
    harness.run_steps(2);

    assert!(
        shown(&harness, "Sell now"),
        "Explore shows the sell now column"
    );
    assert!(shown(&harness, "List"), "Explore shows the list column");
    assert!(shown(&harness, "Tritanium"));
    assert!(shown(&harness, "Zydrine"));
    assert!(shown(&harness, ITEMS[0].name));
    assert!(shown(&harness, ITEMS[5].name));
    crate::ui::snapshot(&mut harness, "markets-explore");
}

#[test]
fn any_pair_picture_shows_jita_to_amarr_rows() {
    let (_env, mut harness) = market_harness();
    crate::ui::click(&mut harness, "Any pair");
    harness.run_steps(2);
    // The pair has its own list of items, apart from the hub's on the same route.
    click_update(&mut harness);
    wait_update(&mut harness);

    assert!(shown(&harness, "Any pair"));
    assert!(shown(&harness, "Not saved"));
    assert!(shown(&harness, "Tritanium"));
    assert!(shown(&harness, "Sell now"));
    assert!(shown(&harness, "List"));
    assert!(shown(&harness, ITEMS[0].name));
    crate::ui::snapshot(&mut harness, "markets-any-pair");
}

#[test]
fn empty_picture_shows_no_hub_and_no_prices_yet() {
    let env = env_with_amarr();
    let mut harness = markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");
    harness.run_steps(2);

    assert!(shown(&harness, "Not saved"), "no hub is open");
    assert!(shown(&harness, "Save as hub"));
    assert!(shown(&harness, "No prices yet."));
    crate::ui::snapshot(&mut harness, "markets-empty");
}

#[test]
fn hover_receipt_lines_add_up_to_the_exact_to_buy_total() {
    let (_env, mut harness) = market_harness();
    crate::ui::hover(&mut harness, "Pyerite");

    // Pyerite: Sold/day 80,000, Stock 7 days, Listed 60,000 -> To buy 500,000.
    let sold: u64 = 80_000;
    let stock: u64 = 7;
    let listed: u64 = 60_000;
    let total = 500_000;
    assert_eq!(sold * stock - listed, total);
    assert!(shown(&harness, "Sold/day"));
    assert!(shown(&harness, "80,000"));
    assert!(shown(&harness, "7 days"));
    assert!(shown(&harness, "60,000"));
    assert!(shown(&harness, "Capped by"));
    assert_eq!(
        harness.query_all_by_label("To buy").count(),
        2,
        "the column header and the receipt's total"
    );
    assert!(shown(&harness, "500,000"), "the receipt's exact total");
    crate::ui::picture(&mut harness, "markets-hover");
}

/// The fixed data set with a freight service on the hub's route, used by the hub.
/// Keep the folder it returns: the app writes its database there.
fn freight_harness() -> (Env, Harness<'static, App>) {
    let env = seeded_env();
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let route = store
            .add_route(JITA_SYSTEM, AMARR_SYSTEM)
            .expect("the route is saved");
        let card = RateCard {
            per_m3: Some(Money::parse_isk("50.00").expect("a rate")),
            collateral: Some(Rate::parse_percent("0.5").expect("a share")),
            minimum: Some(Money::parse_isk("1,000,000.00").expect("a minimum")),
            max_m3: Some(Volume::parse_decimal("360000").expect("a volume")),
            max_collateral: Some(Money::parse_isk("3,000,000,000.00").expect("a value")),
            ..RateCard::default()
        };
        let service = store
            .add_service(route, "Alliance courier", &card, RouteKind::Shortest, None)
            .expect("the service is saved");
        let mut hub = store
            .hubs()
            .expect("the hubs read")
            .pop()
            .expect("the saved hub");
        hub.hauling = Hauling::Service;
        hub.service = Some(service);
        hub.own_rates = card;
        store.save_hub(&hub).expect("the hub saves");
    }
    let harness = market_harness_on(&env);
    (env, harness)
}

#[test]
fn profit_hover_picture_adds_up_after_freight() {
    let (_env, mut harness) = freight_harness();
    // Mechanical Parts, 0.75 m³: sold at 890.00 less 7.5% tax 66.75, bought at 720.00, freight
    // 0.75 x 50.00 = 37.50 plus 0.5% of 720.00 = 3.60: 890.00 - 66.75 - 720.00 - 41.10 = 62.15.
    crate::ui::hover(&mut harness, "965.00");
    for text in [
        "Freight, Alliance courier",
        "62.15",
        "\u{2212}66.75",
        "\u{2212}720.00",
        "\u{2212}41.10",
        "\u{2212}37.50",
        "\u{2212}3.60",
    ] {
        assert!(shown(&harness, text), "the receipt shows {text}");
    }
    crate::ui::picture(&mut harness, "markets-freight-hover");
}

#[test]
fn freight_menu_picture_lists_every_choice() {
    let (_env, mut harness) = freight_harness();
    crate::ui::click(&mut harness, "Freight Alliance courier");
    harness.run_steps(2);
    for text in ["Not counted", "Self", "Own rates", "Edit services"] {
        assert!(shown(&harness, text), "the menu shows {text}");
    }
    crate::ui::click(&mut harness, "Own rates");
    harness.run_steps(3);
    assert!(shown(&harness, "ISK/m³"), "the own rates can be typed");
    assert!(shown(&harness, "Save as service"));
    crate::ui::picture(&mut harness, "markets-freight-menu");
}

/// Joins Jita to Amarr with a high-sec gate chain of `jumps` jumps through made-up systems.
fn lay_high_sec_gates(env: &Env, jumps: u32) {
    let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    let between = (1..jumps).map(|step| 30_900_000 + step);
    let chain: Vec<u32> = std::iter::once(JITA_SYSTEM)
        .chain(between.clone())
        .chain([AMARR_SYSTEM])
        .collect();
    for system in between {
        db.execute(
            "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
             VALUES (?1, ?2, ?2, ?3, 1000000)",
            params![system, format!("step {system}"), FORGE],
        )
        .expect("a system on the way");
    }
    for (at, next) in chain.iter().zip(chain.iter().skip(1)) {
        for (from, to) in [(at, next), (next, at)] {
            db.execute(
                "INSERT INTO stargates (from_system, to_system) VALUES (?1, ?2)",
                params![from, to],
            )
            .expect("a gate");
        }
    }
}

#[test]
fn a_preset_in_the_freight_menu_adds_its_service_and_picks_it() {
    let (env, mut harness) = freight_harness();
    lay_high_sec_gates(&env, 42);
    crate::ui::click(&mut harness, "Freight Alliance courier");
    harness.run_steps(2);
    assert!(shown(&harness, "Presets"));
    crate::ui::click(&mut harness, "PushX 1.5M/warp");
    harness.run_steps(3);
    assert!(
        shown(&harness, "Freight PushX"),
        "the chip names the preset"
    );
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let route = store.routes().expect("the routes")[0].id;
    let added = store
        .services(route)
        .expect("the services")
        .into_iter()
        .find(|service| service.name == "PushX")
        .expect("the preset is saved");
    assert_eq!(added.route_kind, RouteKind::HighSecOnly);
    assert_eq!(
        added.card.per_jump,
        Some(Money::parse_isk("1,500,000.00").expect("a rate"))
    );
    let hub = store.hubs().expect("the hubs").pop().expect("the hub");
    assert_eq!(hub.service, Some(added.id));
    drop(store);
    crate::ui::click(&mut harness, "Markets");
    harness.run_steps(3);
    crate::ui::picture(&mut harness, "markets-freight-preset");

    // The same preset again: the route has that name already, so nothing is added.
    crate::ui::click(&mut harness, "Freight PushX");
    harness.run_steps(2);
    crate::ui::click(&mut harness, "PushX 1.5M/warp");
    harness.run_steps(3);
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    assert_eq!(store.services(route).expect("the services").len(), 2);
    assert!(shown(&harness, "the name \"PushX\" is already used"));
}

#[test]
fn a_region_route_prices_the_hub_by_the_jumps_between_its_stations() {
    let env = seeded_env();
    lay_high_sec_gates(&env, 42);
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let route = store
            .add_route_between(RouteEnd::Region(FORGE), RouteEnd::Region(DOMAIN))
            .expect("the route is saved");
        let flat = RateCard {
            per_contract: Some(Money::parse_isk("5,000,000.00").expect("a rate")),
            ..RateCard::default()
        };
        let service = store
            .add_service(route, "Forge Local", &flat, RouteKind::Shortest, None)
            .expect("the flat service is saved");
        let per_warp = RateCard {
            per_jump: Some(Money::parse_isk("1,500,000.00").expect("a rate")),
            per_contract: Some(Money::parse_isk("1,500,000.00").expect("a rate")),
            ..RateCard::default()
        };
        store
            .add_service(
                route,
                "Warp courier",
                &per_warp,
                RouteKind::HighSecOnly,
                None,
            )
            .expect("the jump service is saved");
        let mut hub = store
            .hubs()
            .expect("the hubs read")
            .pop()
            .expect("the saved hub");
        hub.hauling = Hauling::Service;
        hub.service = Some(service);
        store.save_hub(&hub).expect("the hub saves");
    }
    let mut harness = market_harness_on(&env);
    assert!(shown(&harness, "Freight Forge Local"));
    crate::ui::click(&mut harness, "Freight Forge Local");
    harness.run_steps(3);
    assert!(shown(&harness, "Forge Local 5M"), "the flat price");
    assert!(shown(&harness, "Warp courier 64.5M"), "42 jumps, 43 warps");
    crate::ui::picture(&mut harness, "markets-freight-region");
}

#[test]
fn a_forge_route_prices_a_pair_inside_the_forge() {
    let env = seeded_env();
    {
        let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
        db.execute(
            "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
            params![PERIMETER_STATION, "Perimeter 2-1", PERIMETER_SYSTEM],
        )
        .expect("the station is named");
    }
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let forge = RouteEnd::Region(FORGE);
        let route = store
            .add_route_between(forge, forge)
            .expect("the route is saved");
        let flat = RateCard {
            per_contract: Some(Money::parse_isk("5,000,000.00").expect("a rate")),
            ..RateCard::default()
        };
        let service = store
            .add_service(route, "Forge Local", &flat, RouteKind::Shortest, None)
            .expect("the flat service is saved");
        let mut hub = store
            .hubs()
            .expect("the hubs read")
            .pop()
            .expect("the saved hub");
        hub.name = "Perimeter".to_owned();
        hub.from_station = JITA;
        hub.to_station = PERIMETER_STATION;
        hub.hauling = Hauling::Service;
        hub.service = Some(service);
        store.save_hub(&hub).expect("the hub saves");
    }
    let mut harness = market_harness_with(&env, EsiFake::with_forge_pair());
    assert!(shown(&harness, "Freight Forge Local"));
    crate::ui::click(&mut harness, "Freight Forge Local");
    harness.run_steps(3);
    assert!(shown(&harness, "Forge Local 5M"));
    crate::ui::picture(&mut harness, "markets-forge-route");
}

#[test]
fn hub_settings_picture_shows_the_service_and_its_cost() {
    let (_env, mut harness) = freight_harness();
    crate::ui::click(&mut harness, "Hub settings");
    harness.run_steps(3);
    for text in ["Hauling", "Outbid", "Undercut", "50.00 ISK/m³", "0.5%"] {
        assert!(shown(&harness, text), "the window shows {text}");
    }
    crate::ui::picture(&mut harness, "markets-hub-settings");
    crate::ui::click(&mut harness, "Own rates");
    harness.run_steps(3);
    assert!(shown(&harness, "Save as service"));
    crate::ui::picture(&mut harness, "markets-hub-settings-own");
}

#[test]
fn sell_way_hover_shows_the_comparison_card() {
    let (_env, mut harness) = market_harness();
    crate::ui::click(&mut harness, "Explore");
    harness.run_steps(2);
    crate::ui::hover(&mut harness, "462.51");
    for text in [
        "Zydrine",
        "Sell now",
        "List",
        "Price",
        "Tax and fees",
        "Jita 4-4 sell",
        "Freight",
        "Profit/unit (excl. freight)",
        "Units",
        "Profit",
        "Time",
        "At once",
        "190 wanted",
        "190 to buy",
        "300 listed, 70 sold/day. Click a profit to switch.",
    ] {
        assert!(shown(&harness, text), "the comparison card shows {text}");
    }
}

#[test]
fn both_ways_to_sell_picture_compares_them_on_hover() {
    let (_env, mut harness) = freight_harness();
    // Mechanical Parts: selling now earns 62.15 a unit after freight (see the price hover).
    crate::ui::hover(&mut harness, "62.15");
    for text in ["At once", "3,000 to buy", "Tax and fees", "Freight"] {
        assert!(shown(&harness, text), "the comparison shows {text}");
    }
    crate::ui::picture(&mut harness, "markets-sell-ways");
}

/// A seeded route with two logged-in traders: Main (Kessa Dorn) Accounting V with standings
/// at Jita and Amarr, and Alt (Tamo Rhul) Accounting 0. The hub sells by listing an order.
fn trader_env() -> Env {
    let env = seeded_env();
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let mut hub = store.hubs().expect("the hubs read").pop().expect("the hub");
        hub.sell_style = SellMode::SellOrder;
        store.save_hub(&hub).expect("the hub saves");
        let kessa_skills = BTreeMap::from([(16_622_u32, 5_u8), (3_446_u32, 5_u8)]);
        store
            .save_character_skills(MAIN, "Kessa Dorn", &kessa_skills, NOW)
            .expect("main skills");
        let kessa_standings = [
            CharacterStanding {
                from: StandingKind::Faction,
                from_id: 500_001,
                standing: Standing::from_hundredths(523).expect("standing"),
            },
            CharacterStanding {
                from: StandingKind::NpcCorp,
                from_id: 1_000_035,
                standing: Standing::from_hundredths(610).expect("standing"),
            },
            CharacterStanding {
                from: StandingKind::Faction,
                from_id: 500_003,
                standing: Standing::from_hundredths(200).expect("standing"),
            },
            CharacterStanding {
                from: StandingKind::NpcCorp,
                from_id: 1_000_061,
                standing: Standing::from_hundredths(0).expect("standing"),
            },
        ];
        store
            .save_character_standings(MAIN, "Kessa Dorn", &kessa_standings, NOW)
            .expect("main standings");
        let alt_skills = BTreeMap::from([(16_622_u32, 0_u8), (3_446_u32, 0_u8)]);
        store
            .save_character_skills(ALT, "Tamo Rhul", &alt_skills, NOW)
            .expect("alt skills");
        store
            .save_character_standings(ALT, "Tamo Rhul", &[], NOW)
            .expect("alt standings");
    }
    env
}

fn set_hub_seller(harness: &mut Harness<'_, App>, seller: Option<u64>) {
    let mut hub = harness
        .state_mut()
        .shared_mut()
        .store
        .hubs()
        .expect("the hubs read")
        .pop()
        .expect("the hub");
    hub.seller = seller;
    harness
        .state_mut()
        .shared_mut()
        .store
        .save_hub(&hub)
        .expect("the hub saves");
    harness.run_steps(3);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one hub seller change checks the card, Restock and Explore receipts"
)]
fn seller_skills_and_fees_follow_the_hub_card_restock_and_explore() {
    let env = trader_env();
    let mut harness = market_harness_with_traders(&env);

    let card = tips(&mut harness, "7d fees");
    assert!(
        card.iter()
            .any(|tip| tip.contains("Skills: Kessa Dorn (Best skilled)")),
        "{card:?}"
    );
    assert!(
        card.iter()
            .any(|tip| tip.contains("Accounting V, Broker Relations V")),
        "{card:?}"
    );
    assert!(
        card.iter()
            .any(|tip| tip.contains("Amarr Empire 2.00, Emperor Family 0.00")),
        "{card:?}"
    );

    let receipt = tips(&mut harness, "6.10");
    for wanted in [
        "Sales tax 3.375%",
        "−0.21",
        "Broker fee 1.44%",
        "−0.09",
        "1.79",
    ] {
        assert!(
            receipt.iter().any(|tip| tip == wanted),
            "the Best skilled receipt shows {wanted:?}: {receipt:?}"
        );
    }
    assert!(
        receipt.iter().any(|tip| tip.contains(
            "Kessa Dorn: Accounting V, Broker Relations V, Amarr Empire 2.00, Emperor Family 0.00"
        ) && tip.contains("Best skilled")),
        "{receipt:?}"
    );

    crate::ui::click(&mut harness, "Explore");
    harness.run_steps(2);
    let explore = tips(&mut harness, "2.2M");
    assert!(
        explore.iter().any(|tip| tip == "Sales tax 3.375%"),
        "{explore:?}"
    );
    assert!(
        explore.iter().any(|tip| tip == "Broker fee 1.44%"),
        "{explore:?}"
    );
    assert!(
        explore.iter().any(|tip| tip.contains(
            "Kessa Dorn: Accounting V, Broker Relations V, Amarr Empire 2.00, Emperor Family 0.00"
        ) && tip.contains("Best skilled")),
        "{explore:?}"
    );

    set_hub_seller(&mut harness, Some(ALT));
    crate::ui::click(&mut harness, "Restock");
    harness.run_steps(2);

    let card = tips(&mut harness, "7d fees");
    assert!(
        card.iter().any(|tip| tip.contains("Skills: Tamo Rhul")),
        "{card:?}"
    );
    assert!(
        card.iter()
            .any(|tip| tip.contains("Accounting 0, Broker Relations 0")),
        "{card:?}"
    );

    let receipt = tips(&mut harness, "6.10");
    for wanted in ["Sales tax 7.5%", "−0.46", "Broker fee 3%", "−0.18", "1.45"] {
        assert!(
            receipt
                .iter()
                .any(|tip| tip == wanted || tip.contains(wanted)),
            "the named receipt shows {wanted:?}: {receipt:?}"
        );
    }
    assert!(
        receipt.iter().any(|tip| tip.contains(
            "Tamo Rhul: Accounting 0, Broker Relations 0, Amarr Empire 0.00, Emperor Family 0.00"
        ) && tip.contains("Named seller")),
        "{receipt:?}"
    );

    crate::ui::click(&mut harness, "Explore");
    harness.run_steps(2);
    let at = {
        let cell = harness
            .query_all_by_label("1.7M")
            .find(|node| node.rect().top() > 250.0)
            .expect("the Explore profit cell");
        cell.rect().center()
    };
    let explore = crate::ui::hover_at(&mut harness, at);
    assert!(
        explore.iter().any(|tip| tip == "Sales tax 7.5%"),
        "{explore:?}"
    );
    assert!(
        explore.iter().any(|tip| tip == "Broker fee 3%"),
        "{explore:?}"
    );
    assert!(
        explore.iter().any(|tip| tip.contains(
            "Tamo Rhul: Accounting 0, Broker Relations 0, Amarr Empire 0.00, Emperor Family 0.00"
        ) && tip.contains("Named seller")),
        "{explore:?}"
    );
}

/// A 1470x891 screen at 175% interface size has 840x509 points: the chips and the filters take a
/// second line instead of running off the page.
#[test]
fn a_zoomed_screen_keeps_every_control_on_the_page() {
    let (_env, mut harness) = market_harness();
    harness.set_size(vec2(840.0, 509.0));
    harness.run_steps(4);
    for label in [
        "Hub settings",
        "Update",
        "Flagged 1",
        "90d",
        "Copy multibuy",
    ] {
        let rect = harness.get_by_label(label).rect();
        assert!(rect.right() <= 840.0, "{label} {rect:?}");
    }
    // The table's faded edges blend a little differently on each system. A changed digit still
    // differs by far more.
    crate::ui::hide_database_size(&harness);
    crate::ui::settle_images(&mut harness);
    harness.snapshot_options(
        "markets-zoomed",
        &egui_kittest::SnapshotOptions::default().threshold(3.0),
    );
}
