use super::*;

use std::sync::Arc;

use eve_means_of_profit::images::{self, Fetch, Picture};
use flate2::Compression;
use flate2::write::GzEncoder;
use mop_core::money::Rate;
use mop_market::book::{Order as BookOrder, Range};
use mop_store::FeeSettings;
use mop_store::hubs::Reach;
use mop_store::wallet::JournalRow;
use rusqlite::params;

use super::wallet::{assert_all_shown, assert_footer};

/// 2026-12-25 19:52 UTC, the time of the Order pictures.
const NOW: i64 = 1_798_228_320;
/// When the saved orders and wallet journal were read: four minutes before the clock.
const FETCHED: i64 = NOW - 240;
/// Seconds in one day.
const DAY: i64 = 86_400;

const KESSA: u64 = 2_112_000_011;
const TAMO: u64 = 2_112_000_012;

const JITA: i64 = 60_003_760;
const AMAMAKE: i64 = 60_010_001;
const RENS: i64 = 60_010_002;
const PERIMETER_STATION: i64 = 60_010_003;

const JITA_SYSTEM: u32 = 30_000_142;
const PERIMETER_SYSTEM: u32 = 30_000_144;
const REGION: u32 = 10_000_002;

const HOBGOBLIN: u32 = 70_001;
const CAP_BOOSTER: u32 = 70_002;
const LIQUID_OZONE: u32 = 70_003;
const DAMAGE_CONTROL: u32 = 70_004;
const HAMMERHEAD: u32 = 70_005;
const BARRAGE: u32 = 70_006;
const MEDIUM_SHIELD: u32 = 70_007;
const AFTERBURNER: u32 = 70_008;
const WARRIOR: u32 = 70_009;
const STABBER: u32 = 70_010;
const STRONTIUM: u32 = 70_011;
const GYRO: u32 = 70_012;
const REPUBLIC_EMP: u32 = 70_013;
const NANITE: u32 = 70_014;
/// The two SKIN items of the fixture game data, in category 91 with a skin material icon.
const VULTURE_SKIN: u32 = 78_784;
const PROPHECY_SKIN: u32 = 55_309;

const ITEMS: &[(u32, &str)] = &[
    (HOBGOBLIN, "Hobgoblin II"),
    (CAP_BOOSTER, "Cap Booster 800"),
    (LIQUID_OZONE, "Liquid Ozone"),
    (DAMAGE_CONTROL, "Damage Control II"),
    (HAMMERHEAD, "Hammerhead II"),
    (BARRAGE, "Barrage M"),
    (MEDIUM_SHIELD, "Medium Shield Extender II"),
    (AFTERBURNER, "10MN Afterburner II"),
    (WARRIOR, "Warrior II"),
    (STABBER, "Stabber Fleet Issue"),
    (STRONTIUM, "Strontium Clathrates"),
    (GYRO, "Gyrostabilizer II"),
    (REPUBLIC_EMP, "Republic Fleet EMP M"),
    (NANITE, "Nanite Repair Paste"),
];

const STATIONS: &[(i64, &str)] = &[
    (AMAMAKE, "Amamake VIII - Moon 2 - Amarr Factory Outpost"),
    (RENS, "Rens VI - Moon 8 - Brutor Tribe Treasury"),
];

/// One open order of the picture: its side, item, price, units left and total, days to expiry,
/// station and character.
struct Spec {
    id: i64,
    sell: bool,
    type_id: u32,
    price: &'static str,
    left: u64,
    total: u64,
    days: i64,
    place: i64,
    character: u64,
}

const SPECS: &[Spec] = &[
    Spec {
        id: 1,
        sell: true,
        type_id: HOBGOBLIN,
        price: "1,089,000.00",
        left: 22,
        total: 300,
        days: 61,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 2,
        sell: true,
        type_id: CAP_BOOSTER,
        price: "42,990.00",
        left: 180,
        total: 400,
        days: 74,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 3,
        sell: true,
        type_id: LIQUID_OZONE,
        price: "124.30",
        left: 52_000,
        total: 60_000,
        days: 52,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 4,
        sell: false,
        type_id: DAMAGE_CONTROL,
        price: "440,000.01",
        left: 5,
        total: 5,
        days: 88,
        place: JITA,
        character: KESSA,
    },
    Spec {
        id: 5,
        sell: true,
        type_id: DAMAGE_CONTROL,
        price: "690,000.00",
        left: 14,
        total: 20,
        days: 40,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 6,
        sell: true,
        type_id: HAMMERHEAD,
        price: "1,620,000.00",
        left: 31,
        total: 50,
        days: 77,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 7,
        sell: true,
        type_id: BARRAGE,
        price: "615.00",
        left: 11_500,
        total: 20_000,
        days: 33,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 8,
        sell: true,
        type_id: MEDIUM_SHIELD,
        price: "1,249,000.00",
        left: 25,
        total: 40,
        days: 66,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 9,
        sell: true,
        type_id: AFTERBURNER,
        price: "1,890,000.00",
        left: 20,
        total: 25,
        days: 45,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 10,
        sell: true,
        type_id: WARRIOR,
        price: "349,000.00",
        left: 260,
        total: 300,
        days: 81,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 11,
        sell: true,
        type_id: STABBER,
        price: "112,500,000.00",
        left: 5,
        total: 6,
        days: 58,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 12,
        sell: true,
        type_id: STRONTIUM,
        price: "2,950.00",
        left: 16_000,
        total: 25_000,
        days: 70,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 13,
        sell: true,
        type_id: GYRO,
        price: "545,000.00",
        left: 72,
        total: 80,
        days: 29,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 14,
        sell: true,
        type_id: REPUBLIC_EMP,
        price: "410.00",
        left: 21_000,
        total: 25_000,
        days: 64,
        place: AMAMAKE,
        character: KESSA,
    },
    Spec {
        id: 15,
        sell: true,
        type_id: WARRIOR,
        price: "262,000.00",
        left: 120,
        total: 150,
        days: 83,
        place: RENS,
        character: TAMO,
    },
    Spec {
        id: 16,
        sell: true,
        type_id: NANITE,
        price: "27,490.00",
        left: 900,
        total: 1_000,
        days: 85,
        place: RENS,
        character: TAMO,
    },
    Spec {
        id: 17,
        sell: false,
        type_id: BARRAGE,
        price: "391.11",
        left: 1_800,
        total: 3_600,
        days: 86,
        place: JITA,
        character: KESSA,
    },
    Spec {
        id: 18,
        sell: false,
        type_id: HAMMERHEAD,
        price: "1,050,000.01",
        left: 13,
        total: 13,
        days: 89,
        place: JITA,
        character: KESSA,
    },
    Spec {
        id: 19,
        sell: true,
        type_id: VULTURE_SKIN,
        price: "38,900,000.00",
        left: 2,
        total: 3,
        days: 71,
        place: JITA,
        character: KESSA,
    },
    Spec {
        id: 20,
        sell: true,
        type_id: PROPHECY_SKIN,
        price: "12,400,000.00",
        left: 1,
        total: 1,
        days: 63,
        place: JITA,
        character: TAMO,
    },
];

fn isk(text: &str) -> Money {
    Money::parse_isk(text).expect("an ISK amount")
}

/// The items and the stations the Orders pictures name, added to the test game data.
fn seed_game_data(env: &Env) {
    let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    let group: i64 = db
        .query_row(
            "SELECT group_id FROM groups ORDER BY group_id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("a group in the test game data");
    for (type_id, name) in ITEMS {
        let lower = name.to_lowercase();
        db.execute(
            "INSERT INTO types (type_id, name, name_lower, group_id, published, volume, \
             packaged_volume, portion_size) VALUES (?1, ?2, ?3, ?4, 1, 0, NULL, 1)",
            params![i64::from(*type_id), *name, lower, group],
        )
        .expect("the item is added to the game data");
    }
    for (id, name) in STATIONS {
        db.execute(
            "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
            params![*id, *name, JITA_SYSTEM],
        )
        .expect("the station is added to the game data");
    }
}

/// One order as the player placed it, saved with the character.
fn own_order(spec: &Spec) -> Order {
    let price = isk(spec.price);
    Order {
        order_id: spec.id,
        type_id: spec.type_id,
        location_id: spec.place,
        region_id: REGION,
        is_buy: !spec.sell,
        price,
        volume_remain: spec.left,
        volume_total: spec.total,
        issued: NOW - 10 * DAY,
        expires: NOW + spec.days * DAY,
        range: "station".to_owned(),
        escrow: (!spec.sell).then(|| {
            price
                .checked_mul_qty(spec.left)
                .expect("the buy escrow fits")
        }),
        min_volume: None,
        is_corporation: false,
    }
}

fn book_order(
    order_id: u64,
    type_id: u32,
    location_id: i64,
    system_id: u32,
    is_buy: bool,
    price: &str,
    units: u64,
) -> BookOrder {
    BookOrder {
        order_id,
        type_id,
        location_id: u64::try_from(location_id).expect("a positive location"),
        system_id,
        is_buy,
        price: isk(price),
        volume_remain: units,
        range: Range::Station,
    }
}

/// The saved book row of one of the player's own orders.
fn own_book_order(order: &Order) -> BookOrder {
    BookOrder {
        order_id: u64::try_from(order.order_id).expect("a positive order id"),
        type_id: order.type_id,
        location_id: u64::try_from(order.location_id).expect("a positive location"),
        system_id: JITA_SYSTEM,
        is_buy: order.is_buy,
        price: order.price,
        volume_remain: order.volume_remain,
        range: Range::Station,
    }
}

/// The rivals in the saved books: two sells ahead of the Hobgoblin II, the undercut prices of the
/// next two sells, the higher Jita bid under the Damage Control II buy, and the Perimeter bid one
/// jump from Jita.
fn rival_orders() -> Vec<BookOrder> {
    vec![
        book_order(
            901,
            HOBGOBLIN,
            AMAMAKE,
            JITA_SYSTEM,
            false,
            "1,079,000.00",
            100,
        ),
        book_order(
            902,
            HOBGOBLIN,
            AMAMAKE,
            JITA_SYSTEM,
            false,
            "1,085,000.00",
            40,
        ),
        book_order(
            903,
            CAP_BOOSTER,
            AMAMAKE,
            JITA_SYSTEM,
            false,
            "41,850.00",
            50,
        ),
        book_order(
            904,
            LIQUID_OZONE,
            AMAMAKE,
            JITA_SYSTEM,
            false,
            "118.90",
            500,
        ),
        book_order(
            905,
            DAMAGE_CONTROL,
            JITA,
            JITA_SYSTEM,
            true,
            "441,200.00",
            10,
        ),
        book_order(
            906,
            BARRAGE,
            PERIMETER_STATION,
            PERIMETER_SYSTEM,
            true,
            "396.20",
            100,
        ),
        book_order(
            907,
            VULTURE_SKIN,
            JITA,
            JITA_SYSTEM,
            false,
            "38,450,000.00",
            1,
        ),
        book_order(
            908,
            PROPHECY_SKIN,
            JITA,
            JITA_SYSTEM,
            false,
            "11,950,000.00",
            1,
        ),
    ]
}

fn journal(id: i64, at: i64, ref_type: &str, amount: &str) -> JournalRow {
    JournalRow {
        id,
        at,
        ref_type: ref_type.to_owned(),
        ref_id: None,
        first_party_id: None,
        second_party_id: None,
        amount: Some(isk(amount)),
        balance: None,
        reason: None,
        tax: None,
        tax_receiver_id: None,
        context_id: None,
        context_id_type: None,
        description: format!("line {id}"),
    }
}

/// Kessa's wallet journal: 640M in sales, 9,841,206.18 broker and 27,384,758.79 tax over 30 days,
/// and the prior 30 days' fees behind it.
fn kessa_journal() -> Vec<JournalRow> {
    let old_at = NOW - 65 * DAY;
    let prior_at = NOW - 35 * DAY;
    let current_at = NOW - 3_600;
    vec![
        journal(1, old_at, "bounty_prizes", "0.00"),
        journal(2, current_at, "market_transaction", "640,000,000.00"),
        journal(3, current_at, "brokers_fee", "-9,841,206.18"),
        journal(4, current_at, "transaction_tax", "-27,384,758.79"),
        journal(5, prior_at, "brokers_fee", "-20,000,000.00"),
        journal(6, prior_at, "transaction_tax", "-8,000,000.00"),
    ]
}

/// Tamo's wallet journal: 480M in sales, 3,612,440.50 broker and 10,343,154.80 tax over 30 days,
/// and the rest of the prior 30 days' 48,178,675.28 fees.
fn tamo_journal() -> Vec<JournalRow> {
    let old_at = NOW - 65 * DAY;
    let prior_at = NOW - 35 * DAY;
    let current_at = NOW - 3_600;
    vec![
        journal(1, old_at, "bounty_prizes", "0.00"),
        journal(2, current_at, "market_transaction", "480,000,000.00"),
        journal(3, current_at, "brokers_fee", "-3,612,440.50"),
        journal(4, current_at, "transaction_tax", "-10,343,154.80"),
        journal(5, prior_at, "brokers_fee", "-15,000,000.00"),
        journal(6, prior_at, "transaction_tax", "-5,178,675.28"),
    ]
}

/// The two hubs, the 1% broker fee, Kessa's relist level, the journals and every order book.
fn seed_store(env: &Env) {
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;

    let amamake = store.add_hub("Amamake").expect("the Amamake hub is added");
    let mut hub = store.hub(amamake).expect("the Amamake hub reads");
    hub.from_station = AMAMAKE;
    hub.to_station = AMAMAKE;
    hub.undercut = Reach::Market;
    store.save_hub(&hub).expect("the Amamake hub saves");

    let jita = store.add_hub("Jita 4-4").expect("the Jita hub is added");
    let mut hub = store.hub(jita).expect("the Jita hub reads");
    hub.from_station = JITA;
    hub.to_station = JITA;
    hub.outbid = Reach::Region;
    store.save_hub(&hub).expect("the Jita hub saves");

    let fees = FeeSettings {
        broker_override: Some(Rate::from_ppm(10_000)),
        ..FeeSettings::default()
    };
    store
        .save_fee_settings(&fees)
        .expect("the 1% broker fee saves");
    store
        .set_setting("orders.relist_levels", &format!("{KESSA}:5"))
        .expect("Kessa's relist level saves");

    store
        .save_journal(KESSA, FETCHED, &kessa_journal())
        .expect("Kessa's journal saves");
    store
        .save_journal(TAMO, FETCHED, &tamo_journal())
        .expect("Tamo's journal saves");

    let mut by_type: BTreeMap<u32, Vec<BookOrder>> = BTreeMap::new();
    for spec in SPECS {
        let order = own_order(spec);
        by_type
            .entry(order.type_id)
            .or_default()
            .push(own_book_order(&order));
    }
    for rival in rival_orders() {
        by_type.entry(rival.type_id).or_default().push(rival);
    }
    for (type_id, rows) in by_type {
        store
            .save_order_book(REGION, type_id, FETCHED, &rows)
            .expect("the order book saves");
    }

    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(NOW);
    store.save_settings(&settings).expect("settings are saved");
}

fn orders_data(id: u64, orders: Vec<Order>, balance: &str) -> CharacterData {
    CharacterData {
        character_id: id,
        assets: None,
        orders: Some(Fetched {
            data: orders,
            fetched_at: FETCHED,
            last_modified: None,
            expires: None,
        }),
        jobs: None,
        wallet: Some(Fetched {
            data: isk(balance),
            fetched_at: FETCHED,
            last_modified: None,
            expires: None,
        }),
        contracts: None,
    }
}

/// The Orders picture data set: game data, two login characters whose orders and wallet were read
/// four minutes before the clock, hubs, fee settings, journals and order books.
fn orders_env() -> Env {
    let env = env();
    seed_game_data(&env);
    let kessa: Vec<Order> = SPECS
        .iter()
        .filter(|spec| spec.character == KESSA)
        .map(own_order)
        .collect();
    let tamo: Vec<Order> = SPECS
        .iter()
        .filter(|spec| spec.character == TAMO)
        .map(own_order)
        .collect();
    saved::save_character(
        &env.data.join("esi"),
        &orders_data(KESSA, kessa, "1,412,806,551.27"),
    )
    .expect("Kessa's login data is saved");
    saved::save_character(
        &env.data.join("esi"),
        &orders_data(TAMO, tamo, "428,190,344.60"),
    )
    .expect("Tamo's login data is saved");
    seed_store(&env);
    env
}

/// Gzip-wrapped bytes, as the client resource server serves the SKIN icons.
fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("gzip writes");
    encoder.finish().expect("gzip finishes")
}

/// The image server answers the client build, resource index and the two SKIN material icons.
struct SkinIcons;

impl Fetch for SkinIcons {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        match url {
            "https://binaries.eveonline.com/eveclient_TQ.json" => {
                Ok(br#"{"build": "3857798"}"#.to_vec())
            }
            "https://binaries.eveonline.com/eveonline_3857798.txt" => {
                Ok(b"app:/resfileindex.txt,1d/1d34143a37d4b739_test,11,100,120\n".to_vec())
            }
            "https://binaries.eveonline.com/1d/1d34143a37d4b739_test" => {
                let index = "res:/ui/texture/classes/skins/icons/2555.png,e1/e1e464c2b1af4998_test,088e,3471,3544\n\
                             res:/ui/texture/classes/skins/icons/2515.png,a7/a7a588e2802690ec_test,2f2d,4053,4126\n\
                             res:/ui/texture/icons/skin-icon-16.png,ff/ff00000000000000_grey,00,200,220\n";
                Ok(gzip(index.as_bytes()))
            }
            "https://resources.eveonline.com/e1/e1e464c2b1af4998_test" => {
                Ok(gzip(include_bytes!("../../fixtures/skins/2555.png")))
            }
            "https://resources.eveonline.com/a7/a7a588e2802690ec_test" => {
                Ok(gzip(include_bytes!("../../fixtures/skins/2515.png")))
            }
            _ => Err("offline".to_owned()),
        }
    }
}

fn orders_start(env: &Env) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| NOW),
        eve: Box::new(PagesEve::new(None)),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = crate::ui::start_app(vec2(1280.0, 720.0), config);
    images::init(&harness.ctx, env.data.join("images"), Arc::new(SkinIcons));
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness
}

fn open_orders(harness: &mut Harness<'_, App>) {
    loaded(harness);
    rail(harness, "Orders");
    until(harness, "the open orders page", |h| {
        shown(h, "Hobgoblin II")
            && shown(h, "1,079,000.00")
            && shown(h, "Outbid 1j")
            && shown(h, "1.12B")
            && shown(h, "51.2M")
            && shown(h, "4.6%")
            && shown(h, "1.07B")
            && shown(h, "16.6M")
            && shown(h, "Behind 7")
            && shown(h, "Updated 4 min ago")
            && shown(h, "Vulture Deathglow Remnant SKIN")
            && shown(h, "Prophecy Biosecurity Responders SKIN")
    });
    until(harness, "the SKIN icons", |h| {
        images::is_loaded(&h.ctx, Picture::Type(VULTURE_SKIN))
            && images::is_loaded(&h.ctx, Picture::Type(PROPHECY_SKIN))
    });
    harness.run_steps(2);
}

fn assert_tip(tip: &[String], expected: &[&str]) {
    for text in expected {
        assert!(
            tip.iter().any(|found| found == text),
            "the hover receipt misses {text:?}: {tip:?}"
        );
    }
}

fn hover_tip(harness: &mut Harness<'_, App>, label: &str) -> Vec<String> {
    harness.remove_cursor();
    harness.run_steps(2);
    crate::ui::hover(harness, label)
}

/// The numbers a player reads on every Orders picture: the segments, footer and fee bill card.
fn assert_page_numbers(harness: &mut Harness<'_, App>) {
    assert_all_shown(
        harness,
        &[
            "Orders",
            "Updated 4 min ago",
            "Fee bill",
            "Characters All",
            "Period 30 days",
            "Open orders",
            "All 20",
            "Sell 17",
            "Buy 3",
            "Behind 7",
        ],
    );
    assert_footer(
        harness,
        &[("Orders", "20"), ("Sell", "1.07B"), ("Escrow", "16.6M")],
    );
    for (label, value) in [
        ("Sales", "1.12B"),
        ("Broker and relist", "13.5M"),
        ("Sales tax", "37.7M"),
        ("Total", "51.2M"),
        ("Of sales", "4.6%"),
    ] {
        assert!(shown(harness, label), "the fee bill shows {label:?}");
        assert!(
            crate::ui::on_row(harness, label, &[value]),
            "the fee bill shows {label} {value}"
        );
    }
    assert_receipts(harness);
}

/// Every line of the three open receipts the Orders pictures show on hover.
fn assert_receipts(harness: &mut Harness<'_, App>) {
    let tip = hover_tip(harness, "Hobgoblin II");
    assert_tip(
        &tip,
        &[
            "Hobgoblin II",
            "Undercut",
            "Price",
            "1,089,000.00",
            "Market best",
            "1,079,000.00",
            "Position",
            "3rd",
            "Units ahead",
            "140",
            "First place",
            "1,078,000.00",
            "Broker fee",
            "1.00%",
            "Relist fee",
            "47,432.00",
            "Undercut by",
            "10,000.00",
            "Amamake sell orders, ESI, 4 min ago",
        ],
    );

    let tip = hover_tip(harness, "Outbid 1j");
    assert_tip(
        &tip,
        &[
            "Barrage M",
            "Outbid 1j",
            "Price",
            "391.11",
            "Market best",
            "391.11",
            "Position",
            "1st",
            "Region best",
            "396.20",
            "System",
            "Perimeter, 1 jump",
            "Outbid by",
            "5.09",
            "The Forge buy orders, ESI, 4 min ago",
        ],
    );

    let tip = hover_tip(harness, "51.2M");
    assert_tip(
        &tip,
        &[
            "Fee bill",
            "30 days",
            "Broker and relist",
            "13,453,646.68",
            "Kessa Dorn",
            "9,841,206.18",
            "Tamo Rhul",
            "3,612,440.50",
            "Sales tax",
            "37,727,913.59",
            "27,384,758.79",
            "10,343,154.80",
            "Total",
            "51,181,560.27",
            "Prior 30 days 48,178,675.28\nWallet journal, ESI, 4 min ago",
        ],
    );
    harness.remove_cursor();
    harness.run_steps(2);
}

#[test]
fn orders_list_picture_shows_the_open_orders_and_fee_bill() {
    let env = orders_env();
    let mut harness = orders_start(&env);
    open_orders(&mut harness);
    assert_page_numbers(&mut harness);
    harness.remove_cursor();
    harness.run();
    crate::ui::picture(&mut harness, "orders-list");
}

#[test]
fn orders_undercut_picture_shows_the_hobgoblin_receipt() {
    let env = orders_env();
    let mut harness = orders_start(&env);
    open_orders(&mut harness);
    assert_page_numbers(&mut harness);
    let tip = hover_tip(&mut harness, "Hobgoblin II");
    assert_tip(
        &tip,
        &[
            "First place",
            "1,078,000.00",
            "Broker fee",
            "1.00%",
            "Relist fee",
            "47,432.00",
            "Undercut by",
            "10,000.00",
        ],
    );
    crate::ui::picture(&mut harness, "orders-undercut");
}

#[test]
fn orders_fees_picture_shows_the_fee_bill_receipt() {
    let env = orders_env();
    let mut harness = orders_start(&env);
    open_orders(&mut harness);
    assert_page_numbers(&mut harness);
    let tip = hover_tip(&mut harness, "51.2M");
    assert_tip(
        &tip,
        &[
            "Fee bill",
            "Broker and relist",
            "13,453,646.68",
            "Sales tax",
            "37,727,913.59",
            "Total",
            "51,181,560.27",
            "Prior 30 days 48,178,675.28\nWallet journal, ESI, 4 min ago",
        ],
    );
    crate::ui::picture(&mut harness, "orders-fees");
}

#[test]
fn orders_region_picture_shows_the_barrage_region_receipt() {
    let env = orders_env();
    let mut harness = orders_start(&env);
    open_orders(&mut harness);
    assert_page_numbers(&mut harness);
    let tip = hover_tip(&mut harness, "Barrage M");
    assert_tip(
        &tip,
        &[
            "Barrage M",
            "Outbid 1j",
            "Region best",
            "396.20",
            "System",
            "Perimeter, 1 jump",
            "Outbid by",
            "5.09",
        ],
    );
    crate::ui::picture(&mut harness, "orders-region");
}

const HEADER_PAD: f32 = 8.0;

fn header_cell(harness: &Harness<'_, App>, label: &str) -> Rect {
    let rect = harness
        .query_all_by(|node| node.role() == Role::Label && node.value().as_deref() == Some(label))
        .next()
        .unwrap_or_else(|| panic!("no header {label:?}"))
        .rect();
    Rect::from_min_max(
        egui::pos2(rect.min.x - HEADER_PAD, rect.min.y),
        egui::pos2(rect.max.x + HEADER_PAD, rect.max.y),
    )
}

fn header_shown(harness: &Harness<'_, App>, label: &str) -> bool {
    harness
        .query_all_by(|node| node.role() == Role::Label && node.value().as_deref() == Some(label))
        .next()
        .is_some()
}

fn press_at(harness: &mut Harness<'_, App>, at: egui::Pos2) {
    harness.hover_at(at);
    harness.run_steps(1);
    harness.event(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run_steps(1);
}

fn move_pointer_at(harness: &mut Harness<'_, App>, at: egui::Pos2) {
    harness.event(egui::Event::PointerMoved(at));
    harness.run_steps(1);
}

#[test]
fn orders_columns_edge_drag_picture_widens_location() {
    let env = orders_env();
    let mut harness = orders_start(&env);
    open_orders(&mut harness);
    let cell = header_cell(&harness, "Location");
    let edge = egui::pos2(cell.max.x, cell.center().y);
    press_at(&mut harness, edge);
    move_pointer_at(&mut harness, edge + vec2(60.0, 0.0));
    harness.run_steps(2);
    let width = eve_means_of_profit::table::column_layout(&harness.ctx, egui::Id::new("Orders"))
        .widths
        .get("location")
        .copied();
    assert!(
        width.is_some_and(|width| width > 960),
        "Location was widened: {width:?}"
    );
    crate::ui::settle_images(&mut harness);
    harness.snapshot("orders-columns-edge-drag");
}

#[test]
fn orders_columns_heading_drag_picture_moves_character() {
    let env = orders_env();
    let mut harness = orders_start(&env);
    open_orders(&mut harness);
    let character = header_cell(&harness, "Character");
    let side = header_cell(&harness, "Side");
    let start = character.center();
    press_at(&mut harness, start);
    move_pointer_at(&mut harness, egui::pos2(side.min.x, start.y));
    harness.run_steps(2);
    crate::ui::settle_images(&mut harness);
    harness.snapshot("orders-columns-heading-drag");
    harness.event(egui::Event::PointerButton {
        pos: egui::pos2(side.min.x, start.y),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run_steps(2);
    let order =
        eve_means_of_profit::table::column_layout(&harness.ctx, egui::Id::new("Orders")).order;
    assert_eq!(
        order.iter().take(3).map(String::as_str).collect::<Vec<_>>(),
        vec!["item", "character", "side"],
        "Character moved before Side: {order:?}"
    );
}

#[test]
fn orders_columns_menu_picture_shows_side_hidden() {
    let env = orders_env();
    let mut harness = orders_start(&env);
    open_orders(&mut harness);
    crate::ui::click(&mut harness, "Columns");
    harness
        .get_by_role_and_label(Role::CheckBox, "Side")
        .click();
    harness.run_steps(3);
    assert!(!header_shown(&harness, "Side"));
    crate::ui::snapshot(&mut harness, "orders-columns-menu");
}

#[test]
fn orders_columns_reset_picture_restores_the_defaults() {
    let env = orders_env();
    let mut harness = orders_start(&env);
    open_orders(&mut harness);
    crate::ui::click(&mut harness, "Columns");
    harness
        .get_by_role_and_label(Role::CheckBox, "Side")
        .click();
    harness.run_steps(2);
    assert!(!header_shown(&harness, "Side"));
    crate::ui::click(&mut harness, "Reset columns");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    assert!(header_shown(&harness, "Side"));
    crate::ui::snapshot(&mut harness, "orders-columns-reset");
}
