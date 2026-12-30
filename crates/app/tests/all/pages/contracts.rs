use super::wallet::{AMAMAKE, JITA, character_id, count, isk};
use super::*;

use crate::ui::on_row;
use mop_core::contracts::{
    Availability, Bid, Contract, ContractItem, ContractItems, ContractKind, ContractStatus,
};
use mop_core::volume::Volume;
use rusqlite::params;

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
const AMARR: i64 = 60_010_003;
/// A second station in Jita's own system.
const PERIMETER_DOCK: i64 = 60_010_004;
/// A structure EVE gives no system for.
const FORT: i64 = 1_045_667_241_057;
/// A structure the player named, with no solar system known for it.
const NAMED_FORT: i64 = 1_045_667_241_099;

const TRITANIUM: u32 = 34;
const GILA: u32 = 17_715;
const DRAKE: u32 = 24_698;
const TORNADO: u32 = 4_310;
const PLEX: u32 = 44_992;
/// The Drake's fit on the auction: type, name, units, and the price of one.
const FIT: &[(u32, &str, u64, &str)] = &[
    (2_410, "Heavy Missile Launcher II", 6, "963,200.00"),
    (2_281, "Multispectrum Shield Hardener II", 2, "1,710,500.00"),
    (22_291, "Ballistic Control System II", 3, "719,000.00"),
    (3_841, "Large Shield Extender II", 2, "900,350.00"),
    (2_629, "Scourge Fury Heavy Missile", 2_000, "436.70"),
    (2_048, "Damage Control II", 1, "335,500.00"),
];
/// The ships and goods beside the fit, with the price of one.
const GOODS: &[(u32, &str, &str)] = &[
    (GILA, "Gila", "203,300,000.00"),
    (DRAKE, "Drake", "47,820,000.00"),
    (TORNADO, "Tornado", "65,250,000.00"),
    (PLEX, "PLEX", "5,251,500.00"),
];

/// The Forge file with the 5% sell price of every item the pictures show.
struct Prices5;

impl BytesHttp for Prices5 {
    fn get_bytes(
        &self,
        _url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        let mut text = String::from(
            "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n",
        );
        let fit = FIT.iter().map(|(id, _, _, price)| (*id, *price));
        let goods = GOODS.iter().map(|(id, _, price)| (*id, *price));
        for (id, price) in fit.chain(goods).chain([(TRITANIUM, "3.62")]) {
            let price = price.replace(',', "");
            text.push_str(&format!(
                "10000002|{id}|false,{price},{price},{price},0.0,{price},5000000,3,{price},175414\n"
            ));
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(text.as_bytes())
            .map_err(|error| MarketError::Network(error.to_string()))?;
        let body = encoder
            .finish()
            .map_err(|error| MarketError::Network(error.to_string()))?;
        Ok(BytesResponse {
            status: 200,
            etag: Some("\"5\"".to_owned()),
            last_modified: Some("Fri, 25 Dec 2026 19:48:00 GMT".to_owned()),
            retry_after: None,
            body,
        })
    }
}

fn blank(id: i64, kind: ContractKind, status: ContractStatus, left: i64) -> Contract {
    Contract {
        contract_id: id,
        kind,
        status,
        availability: Availability::Public,
        issuer_id: character_id(KESSA),
        issuer_corporation_id: 98_000_001,
        assignee_id: 0,
        acceptor_id: 0,
        for_corporation: false,
        title: None,
        price: None,
        reward: None,
        collateral: None,
        buyout: None,
        volume: None,
        days_to_complete: None,
        start_location_id: Some(JITA),
        end_location_id: Some(JITA),
        issued: W_NOW - 2 * DAY,
        expires: W_NOW + left,
        accepted: None,
        completed: None,
        last_open: None,
        items: ContractItems::NotGiven,
        bids: Vec::new(),
        bids_final: false,
    }
}

fn items(list: &[(u32, u64, bool)]) -> ContractItems {
    ContractItems::Read(
        (1..)
            .zip(list)
            .map(|(record_id, (type_id, quantity, included))| ContractItem {
                record_id,
                type_id: *type_id,
                quantity: *quantity,
                raw_quantity: None,
                singleton: false,
                included: *included,
            })
            .collect(),
    )
}

fn trade(id: i64, status: ContractStatus, left: i64, goods: (u32, u64), price: &str) -> Contract {
    Contract {
        price: Some(isk(price)),
        items: items(&[(goods.0, goods.1, true)]),
        ..blank(id, ContractKind::ItemExchange, status, left)
    }
}

fn courier(id: i64, status: ContractStatus, volume: i64, reward: &str, lock: &str) -> Contract {
    Contract {
        reward: Some(isk(reward)),
        collateral: Some(isk(lock)),
        volume: Some(Volume::from_ten_thousandths(volume * 10_000)),
        days_to_complete: Some(3),
        end_location_id: Some(AMAMAKE),
        ..blank(id, ContractKind::Courier, status, 3 * DAY - HOUR)
    }
}

/// Kessa's contracts of the pictures.
#[expect(clippy::too_many_lines, reason = "one fixed list of contracts")]
fn kessa() -> Vec<Contract> {
    let fit: Vec<(u32, u64, bool)> = std::iter::once((DRAKE, 1, true))
        .chain(FIT.iter().map(|(id, _, units, _)| (*id, *units, true)))
        .collect();
    let under_way = W_NOW - 3 * DAY + DAY + 9 * HOUR;
    vec![
        trade(
            1,
            ContractStatus::Outstanding,
            12 * DAY + 4 * HOUR,
            (GILA, 1),
            "240,000,000.00",
        ),
        Contract {
            items: items(&fit),
            price: Some(isk("50,000,000.00")),
            start_location_id: Some(AMAMAKE),
            bids: vec![Bid {
                bid_id: 1,
                bidder_id: VARR,
                amount: isk("58,000,000.00"),
                at: W_NOW - HOUR,
            }],
            ..blank(
                2,
                ContractKind::Auction,
                ContractStatus::Outstanding,
                DAY + 20 * HOUR,
            )
        },
        Contract {
            assignee_id: character_id(TAMO),
            availability: Availability::Personal,
            ..trade(
                3,
                ContractStatus::Outstanding,
                13 * DAY + 2 * HOUR,
                (DRAKE, 1),
                "0.00",
            )
        },
        Contract {
            reward: Some(isk("3,800,000.00")),
            items: items(&[(TRITANIUM, 1_000_000, false)]),
            ..blank(
                4,
                ContractKind::ItemExchange,
                ContractStatus::Outstanding,
                6 * DAY + 11 * HOUR,
            )
        },
        courier(
            5,
            ContractStatus::Outstanding,
            9_800,
            "4,500,000.00",
            "150,000,000.00",
        ),
        Contract {
            issuer_id: VARR,
            assignee_id: character_id(KESSA),
            start_location_id: Some(AMAMAKE),
            ..trade(
                6,
                ContractStatus::Outstanding,
                2 * DAY + 7 * HOUR,
                (TORNADO, 1),
                "66,000,000.00",
            )
        },
        Contract {
            acceptor_id: DACE,
            accepted: Some(under_way),
            ..courier(
                7,
                ContractStatus::InProgress,
                10_100,
                "5,000,000.00",
                "210,000,000.00",
            )
        },
        Contract {
            acceptor_id: NIM,
            completed: Some(W_NOW - DAY),
            ..trade(
                10,
                ContractStatus::Finished,
                DAY,
                (GILA, 1),
                "236,000,000.00",
            )
        },
        Contract {
            acceptor_id: DACE,
            completed: Some(W_NOW - 3 * DAY),
            ..courier(
                12,
                ContractStatus::Finished,
                11_200,
                "4,200,000.00",
                "180,000,000.00",
            )
        },
        Contract {
            acceptor_id: PELL,
            completed: Some(W_NOW - 4 * DAY),
            ..courier(
                13,
                ContractStatus::Failed,
                8_000,
                "4,000,000.00",
                "95,000,000.00",
            )
        },
    ]
}

/// Tamo's contracts of the pictures.
fn tamo() -> Vec<Contract> {
    vec![
        Contract {
            issuer_id: ILSE,
            acceptor_id: character_id(TAMO),
            accepted: Some(W_NOW - 3 * DAY + 22 * HOUR),
            start_location_id: Some(AMARR),
            end_location_id: Some(JITA),
            ..courier(
                8,
                ContractStatus::InProgress,
                62_500,
                "18,000,000.00",
                "900,000,000.00",
            )
        },
        Contract {
            issuer_id: character_id(TAMO),
            ..trade(
                9,
                ContractStatus::Outstanding,
                -HOUR,
                (MORPHITE, 5_000),
                "89,000,000.00",
            )
        },
        Contract {
            issuer_id: LYRA,
            acceptor_id: character_id(TAMO),
            completed: Some(W_NOW - 2 * DAY),
            ..trade(
                11,
                ContractStatus::Finished,
                DAY,
                (PLEX, 100),
                "522,000,000.00",
            )
        },
    ]
}

/// Game data, two login characters and their kept contracts.
fn contracts_env() -> Env {
    contracts_env_with(kessa(), tamo())
}

/// The same, with these contracts for Kessa and Tamo instead of the pictures'.
fn contracts_env_with(kessa: Vec<Contract>, tamo: Vec<Contract>) -> Env {
    let env = env();
    let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    let group: i64 = db
        .query_row(
            "SELECT group_id FROM groups ORDER BY group_id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("a group");
    let fit = FIT.iter().map(|(id, name, _, _)| (*id, *name));
    let goods = GOODS.iter().map(|(id, name, _)| (*id, *name));
    for (id, name) in fit.chain(goods) {
        db.execute(
            "INSERT OR REPLACE INTO types (type_id, name, name_lower, group_id, published, volume, \
             packaged_volume, portion_size) VALUES (?1, ?2, ?3, ?4, 1, 0, NULL, 1)",
            params![i64::from(id), name, name.to_lowercase(), group],
        )
        .expect("the item is added");
    }
    // Systems of the fixture map with known routes from Jita: Obe has none through high
    // security, Kiainti has one that is longer than the shortest.
    for (id, name, system) in [
        (
            AMAMAKE,
            "Amamake VIII - Moon 2 - Amarr Factory Outpost",
            30_000_205,
        ),
        (
            AMARR,
            "Amarr VIII (Oris) - Emperor Family Academy",
            30_000_189,
        ),
        (PERIMETER_DOCK, "Jita IV - Moon 6 - Test Depot", 30_000_142),
    ] {
        db.execute(
            "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
            params![id, name, system],
        )
        .expect("the station is added");
    }
    let mut store = Store::open(&env.data.join("user.sqlite"), W_NOW)
        .expect("the store opens")
        .store;
    add_hub(&mut store, "Amamake", AMAMAKE);
    add_hub(&mut store, "Amarr", AMARR);
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(W_NOW);
    store.save_settings(&settings).expect("settings are saved");
    for (id, contracts) in [(KESSA, kessa), (TAMO, tamo)] {
        store
            .record_contracts(id, W_NOW - 240, &contracts)
            .expect("the contracts are kept");
        let mut data = CharacterData::new(id);
        data.contracts = Some(Fetched {
            data: contracts,
            fetched_at: W_NOW - 240,
            last_modified: None,
            expires: None,
        });
        saved::save_character(&esi_dir(&env), &data).expect("the login data is saved");
    }
    env
}

/// Gives one character this list of contracts in place of the one it had.
fn keep(env: &Env, character: u64, contracts: Vec<Contract>) {
    let mut store = Store::open(&env.data.join("user.sqlite"), W_NOW)
        .expect("the store opens")
        .store;
    store
        .record_contracts(character, W_NOW - 240, &contracts)
        .expect("the contracts are kept");
    let mut data = CharacterData::new(character);
    data.contracts = Some(Fetched {
        data: contracts,
        fetched_at: W_NOW - 240,
        last_modified: None,
        expires: None,
    });
    saved::save_character(&esi_dir(env), &data).expect("the login data is saved");
}

/// Shows the Couriers view and waits for its jumps.
fn couriers(harness: &mut Harness<'static, App>) {
    harness.get_by_label_contains("Couriers").click();
    until(harness, "the jumps", |h| shown(h, "16"));
    harness.run_steps(2);
}

fn open_contracts(env: &Env, size: egui::Vec2) -> Harness<'static, App> {
    let mut harness = open_contracts_until(env, size, "240M ISK");
    if size.x >= 1_000.0 {
        until(&mut harness, "the names", |h| shown(h, "Lyra Voss"));
        harness.run_steps(2);
    }
    harness
}

/// Opens the page and waits for `text`.
fn open_contracts_until(env: &Env, size: egui::Vec2, text: &str) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| W_NOW),
        eve: Box::new(PagesEve::new(None)),
        market: Box::new(Prices5),
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| {
            let mut app = App::new(&cc.egui_ctx, config).expect("the app starts");
            crate::ui::wait_for_worker(app.shared_mut());
            app
        });
    crate::ui::no_images(&mut harness);
    loaded(&mut harness);
    harness.state_mut().show_page(Page::Contracts);
    until(&mut harness, "the names and prices", |h| shown(h, text));
    // The names arrive on their own, and a small window has no column to wait for.
    crate::ui::wait_for_app(&mut harness);
    harness.run_steps(2);
    harness
}

fn wide(env: &Env) -> Harness<'static, App> {
    open_contracts(env, vec2(1280.0, 720.0))
}

#[expect(
    clippy::too_many_lines,
    reason = "the fixed list of contract rows the picture shows"
)]
#[test]
fn contracts_picture_lists_the_item_contracts() {
    let env = contracts_env();
    let mut harness = wide(&env);
    for text in [
        "All characters",
        "Updated 4 min ago",
        "On contract",
        "443.1M",
        "1.26B",
        "Characters All",
        "Period 30 days",
        "Items 8",
        "Couriers 5",
        "You give",
        "You get",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    for (anchor, row) in [
        (
            "240M ISK",
            vec![
                "Gila",
                "Sell",
                "Open",
                "Public",
                "Jita 4-4",
                "12d 4h",
                "Kessa Dorn",
            ],
        ),
        (
            "58M ISK",
            vec![
                "Drake",
                "+6 items",
                "Auction",
                "Open",
                "Public",
                "Amamake",
                "1d 20h",
                "Kessa Dorn",
            ],
        ),
        (
            "nothing",
            vec![
                "Drake",
                "Sell",
                "Open",
                "Tamo Rhul",
                "Jita 4-4",
                "13d 2h",
                "Kessa Dorn",
            ],
        ),
        (
            "3.8M ISK",
            vec![
                "Tritanium",
                "1,000,000",
                "Buy",
                "Open",
                "Public",
                "Jita 4-4",
                "6d 11h",
                "Kessa Dorn",
            ],
        ),
        (
            "66M ISK",
            vec![
                "Tornado",
                "Buy",
                "Offered",
                "Varr Oksaen",
                "Amamake",
                "2d 7h",
                "Kessa Dorn",
            ],
        ),
        (
            "89M ISK",
            vec![
                "Morphite",
                "5,000",
                "Sell",
                "Expired",
                "Public",
                "Jita 4-4",
                "Tamo Rhul",
            ],
        ),
        (
            "236M ISK",
            vec![
                "Gila",
                "Sell",
                "Finished",
                "Nim Harkon",
                "Jita 4-4",
                "Kessa Dorn",
            ],
        ),
        (
            "522M ISK",
            vec![
                "PLEX",
                "100",
                "Buy",
                "Finished",
                "Lyra Voss",
                "Jita 4-4",
                "Tamo Rhul",
            ],
        ),
    ] {
        assert!(on_row(&harness, anchor, &row), "{anchor}: {row:?}");
    }
    for (label, value) in [("Sold", "236M"), ("Bought", "522M")] {
        assert!(
            shown(&harness, label) && shown(&harness, value),
            "{label} {value}"
        );
    }
    assert!(!shown(&harness, "Paid") && !shown(&harness, "Haul 9,800 m³"));
    crate::ui::snapshot(&mut harness, "contracts");
}

#[test]
fn contracts_open_picture_shows_the_items_of_the_auction() {
    let env = contracts_env();
    let mut harness = wide(&env);
    assert_eq!(count(&harness, "Damage Control II"), 0);
    harness.get_by_label("Items of Drake").click();
    harness.run_steps(3);
    for (item, units, worth) in [
        ("Heavy Missile Launcher II", "6", "5.8M"),
        ("Multispectrum Shield Hardener II", "2", "3.4M"),
        ("Ballistic Control System II", "3", "2.2M"),
        ("Large Shield Extender II", "2", "1.8M"),
        ("Scourge Fury Heavy Missile", "2,000", "873,400"),
        ("Damage Control II", "1", "335,500"),
        ("Drake", "1", "47.8M"),
    ] {
        assert!(
            on_row(&harness, item, &[units, worth]),
            "{item} shows {units} units and {worth}"
        );
    }
    let tip = crate::ui::hover(&mut harness, "5.8M");
    assert!(
        tip.iter().any(|text| text == "5,779,200.00"),
        "the short worth shows its full ISK on hover: {tip:?}"
    );
    assert!(!shown(&harness, "Wanted"), "the Wanted word is gone");
    crate::ui::snapshot(&mut harness, "contracts-open");
    let contract = harness.get_by_label("+6 items").rect();
    let item = harness.get_by_label("Damage Control II").rect();
    let name = harness
        .query_all_by_label("Drake")
        .map(|node| node.rect())
        .find(|rect| (rect.center().y - contract.center().y).abs() < 2.0)
        .expect("the auction's name");
    assert!(
        (item.left() - name.left() - 14.0).abs() < 1.0,
        "the items sit 14 points in: {} and {}",
        name.left(),
        item.left()
    );
    // A click anywhere on the row closes it again.
    crate::ui::click(&mut harness, "58M ISK");
    assert_eq!(count(&harness, "Damage Control II"), 0);
}

#[test]
fn the_filters_narrow_the_contracts_of_each_view() {
    let env = contracts_env();
    let mut harness = wide(&env);
    assert!(shown(&harness, "All 8") && shown(&harness, "Ended 3"));
    couriers(&mut harness);
    assert!(shown(&harness, "All 5") && shown(&harness, "Ended 2"));
    harness.get_by_label("Under way 2").click();
    harness.run_steps(3);
    assert!(shown(&harness, "18M") && shown(&harness, "5M"));
    assert!(!shown(&harness, "4.5M"));
    // The filter stays when the view changes.
    harness.get_by_label("Items 8").click();
    harness.run_steps(3);
    assert!(shown(&harness, "Nothing in this period."));
    harness.get_by_label("Characters All").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(Role::CheckBox, "Kessa Dorn")
        .click();
    harness.run_steps(3);
    assert!(shown(&harness, "Items 2") && shown(&harness, "Couriers 1"));
    harness.get_by_label("All 2").click();
    harness.run_steps(3);
    assert!(shown(&harness, "89M ISK"), "Tamo's expired sale shows");
}

#[test]
fn a_contract_says_on_hover_what_it_adds_to_net_worth() {
    let env = contracts_env();
    let mut harness = wide(&env);
    harness.get_by_label("+6 items").hover();
    harness.run_steps(30);
    for text in [
        "58,000,000.00 ISK",
        "Items at Forge sell 5%",
        "62,186,800.00",
        "Net worth",
        "Prices from 2026-12-25 19:48",
    ] {
        assert!(shown(&harness, text), "{text:?} is on the hover");
    }
}

#[test]
fn a_failed_courier_receipt_shows_its_reward() {
    let env = contracts_env();
    let mut harness = wide(&env);
    couriers(&mut harness);
    let tip = crate::ui::hover(&mut harness, "4M");
    for text in ["You give", "4,000,000.00 ISK", "You get", "Haul 8,000 m³"] {
        assert!(
            tip.iter().any(|line| line == text),
            "{text:?} is in the failed courier's receipt: {tip:?}"
        );
    }
}

#[test]
fn a_sale_receipt_shows_both_sides_in_full() {
    let env = contracts_env();
    let mut harness = wide(&env);
    let tip = crate::ui::hover(&mut harness, "240M ISK");
    for text in ["You give", "Gila", "You get", "240,000,000.00 ISK"] {
        assert!(
            tip.iter().any(|line| line == text),
            "{text:?} is in the sale's receipt: {tip:?}"
        );
    }
}

#[test]
fn clicking_you_get_orders_by_its_isk_biggest_first_and_no_isk_last() {
    let env = contracts_env();
    let mut harness = wide(&env);
    crate::ui::click(&mut harness, "You get");
    let top = |label: &str| {
        harness
            .query_all_by_label(label)
            .next()
            .unwrap_or_else(|| panic!("{label:?} is shown"))
            .rect()
            .center()
            .y
    };
    let order = ["240M ISK", "236M ISK", "89M ISK", "58M ISK"];
    for pair in order.windows(2) {
        assert!(
            top(pair[0]) < top(pair[1]),
            "{} is above {}: {} and {}",
            pair[0],
            pair[1],
            top(pair[0]),
            top(pair[1])
        );
    }
    assert!(
        top("58M ISK") < top("nothing"),
        "rows with no ISK on You get go last"
    );
    assert!(
        top("58M ISK") < top("Tornado"),
        "rows with no ISK on You get go last"
    );
}

#[test]
fn an_unnamed_structure_says_why_on_hover() {
    let refused: i64 = 1_045_667_241_057;
    let unnamed: i64 = 1_045_667_241_058;
    let env = contracts_env();
    let mut contracts = kessa();
    for contract in &mut contracts {
        match contract.contract_id {
            1 => contract.start_location_id = Some(unnamed),
            4 => contract.start_location_id = Some(refused),
            _ => {}
        }
    }
    keep(&env, KESSA, contracts);
    let places = format!(
        r#"{{"version":1,"structures":{{"{refused}":{{"name":null,"system_id":null,"refused":true,"checked_at":{W_NOW}}}}}}}"#
    );
    fs::write(esi_dir(&env).join("places.json"), places).expect("places written");
    let mut harness = wide(&env);
    let tip = crate::ui::hover(&mut harness, &format!("Structure {refused}"));
    assert_eq!(
        tip,
        vec![
            format!("Structure {refused}"),
            "No docking access, so EVE gives no name.".to_owned(),
            "Name it in Settings > Structures.".to_owned(),
        ]
    );
    harness.remove_cursor();
    harness.run_steps(2);
    let tip = crate::ui::hover(&mut harness, &format!("Structure {unnamed}"));
    assert_eq!(
        tip,
        vec![
            format!("Structure {unnamed}"),
            "EVE has given no name yet.".to_owned(),
            "Name it in Settings > Structures.".to_owned(),
        ]
    );
}

/// Kessa's contracts, with a courier from a structure with no system and one carried to the end.
fn with_more_couriers() -> Vec<Contract> {
    let mut contracts = kessa();
    contracts.push(Contract {
        start_location_id: Some(FORT),
        end_location_id: Some(JITA),
        ..courier(
            14,
            ContractStatus::Outstanding,
            45_000,
            "12,000,000.00",
            "400,000,000.00",
        )
    });
    contracts.push(Contract {
        issuer_id: ILSE,
        acceptor_id: character_id(KESSA),
        completed: Some(W_NOW - 2 * DAY),
        start_location_id: Some(AMARR),
        end_location_id: Some(JITA),
        ..courier(
            15,
            ContractStatus::Finished,
            8_000,
            "4,000,000.00",
            "95,000,000.00",
        )
    });
    contracts
}

#[test]
fn couriers_picture_lists_every_courier() {
    let env = contracts_env();
    keep(&env, KESSA, with_more_couriers());
    let mut harness = wide(&env);
    couriers(&mut harness);
    for text in [
        "Items 8",
        "Couriers 7",
        "From",
        "To",
        "Jumps",
        "m³",
        "Collateral",
        "Reward",
        "ISK/jump",
        "Type",
        "State",
        "With",
        "Time left",
        "Character",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    for (anchor, row) in [
        (
            "9,800",
            vec![
                "Jita 4-4",
                "Amamake",
                "16",
                "150M",
                "4.5M",
                "281,250",
                "Sent",
                "Open",
                "Public",
                "2d 23h",
                "Kessa Dorn",
            ],
        ),
        (
            "10,100",
            vec![
                "Jita 4-4",
                "Amamake",
                "16",
                "210M",
                "5M",
                "312,500",
                "Sent",
                "Under way",
                "Dace Tolmar",
                "1d 9h",
            ],
        ),
        (
            "62,500",
            vec![
                "Amarr",
                "Jita 4-4",
                "12",
                "900M",
                "18M",
                "1.5M",
                "Hauling",
                "Under way",
                "Ilse Marn",
                "22h",
                "Tamo Rhul",
            ],
        ),
        (
            "45,000",
            vec!["Jita 4-4", "400M", "12M", "Sent", "Open", "Kessa Dorn"],
        ),
        ("11,200", vec!["16", "4.2M", "262,500", "Sent", "Finished"]),
    ] {
        assert!(on_row(&harness, anchor, &row), "{anchor}: {row:?}");
    }
    assert!(
        on_row(&harness, "45,000", &["–", "–"]),
        "a place with no system has no jumps"
    );
    for (label, value) in [("Paid", "4.2M"), ("Earned", "4M")] {
        assert!(
            shown(&harness, label) && shown(&harness, value),
            "{label} {value}"
        );
    }
    assert!(!shown(&harness, "Sold") && !shown(&harness, "You give"));
    crate::ui::snapshot(&mut harness, "contracts-couriers");
}

#[test]
fn jumps_and_isk_per_jump_say_on_hover_what_they_come_from() {
    let env = contracts_env();
    let mut harness = wide(&env);
    couriers(&mut harness);
    // Amarr to Jita: both routes, the one through high security the longer. The cell's own
    // number shows again in the hover, so compare the lines as a set.
    let lines = |tip: Vec<String>| {
        assert!(
            !tip.iter().any(String::is_empty),
            "no empty line at the bottom: {tip:?}"
        );
        let mut lines = tip;
        lines.sort();
        lines.dedup();
        lines
    };
    let tip = crate::ui::hover(&mut harness, "12");
    assert_eq!(
        lines(tip),
        ["11", "12", "Amarr to Jita 4-4", "High security", "Shortest"]
    );
    harness.remove_cursor();
    harness.run_steps(2);
    let tip = crate::ui::hover(&mut harness, "1.5M");
    assert_eq!(
        lines(tip),
        [
            "1,500,000.00 ISK",
            "12",
            "18,000,000.00 ISK",
            "Amarr to Jita 4-4",
            "Jumps",
            "Per jump",
            "Reward",
        ]
    );
}

#[test]
fn couriers_hover_pictures_show_the_routes_and_the_reward_per_jump() {
    let env = contracts_env();
    let mut harness = wide(&env);
    couriers(&mut harness);
    drop(crate::ui::hover(&mut harness, "12"));
    crate::ui::picture(&mut harness, "contracts-couriers-jumps-hover");
    drop(crate::ui::hover(&mut harness, "1.5M"));
    crate::ui::picture(&mut harness, "contracts-couriers-per-jump-hover");
}

#[test]
fn jumps_count_by_high_security_else_the_shortest_route() {
    let env = contracts_env();
    let mut contracts: Vec<Contract> = [
        (1, AMAMAKE, 1_000),
        (2, AMARR, 2_000),
        (3, PERIMETER_DOCK, 3_000),
        (4, FORT, 4_000),
    ]
    .into_iter()
    .map(|(id, end, volume)| Contract {
        end_location_id: Some(end),
        ..courier(
            id,
            ContractStatus::Outstanding,
            volume,
            "6,000,000.00",
            "1.00",
        )
    })
    .collect();
    contracts.push(trade(
        5,
        ContractStatus::Outstanding,
        DAY,
        (GILA, 1),
        "240,000,000.00",
    ));
    keep(&env, KESSA, contracts);
    keep(&env, TAMO, Vec::new());
    let mut harness = open_contracts_until(&env, vec2(1280.0, 720.0), "240M ISK");
    couriers(&mut harness);
    for (anchor, row) in [
        ("1,000", ["16", "375,000"]),
        ("2,000", ["12", "500,000"]),
        ("3,000", ["0", "–"]),
        ("4,000", ["–", "–"]),
    ] {
        assert!(on_row(&harness, anchor, &row), "{anchor}: {row:?}");
    }
    let tip = crate::ui::hover(&mut harness, "16");
    assert!(
        !tip.iter().any(String::is_empty),
        "no empty line at the bottom: {tip:?}"
    );
    let mut lines: Vec<String> = tip.into_iter().filter(|line| !line.is_empty()).collect();
    lines.sort();
    lines.dedup();
    assert_eq!(
        lines,
        [
            "16",
            "High security",
            "Jita 4-4 to Amamake",
            "Shortest",
            "none"
        ]
    );
}

#[test]
fn jumps_on_a_named_structure_without_a_system_say_why() {
    let env = contracts_env_with(
        vec![Contract {
            start_location_id: Some(NAMED_FORT),
            end_location_id: Some(JITA),
            ..courier(
                20,
                ContractStatus::Outstanding,
                1_000,
                "12,000,000.00",
                "1.00",
            )
        }],
        Vec::new(),
    );
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), W_NOW)
            .expect("the store opens")
            .store;
        store
            .set_structure_name(NAMED_FORT, "My Fort", W_NOW)
            .expect("the typed name is saved");
    }
    let mut harness = open_contracts_until(&env, vec2(1280.0, 720.0), "Couriers 1");
    crate::ui::click(&mut harness, "Couriers 1");
    until(&mut harness, "the named place", |h| shown(h, "My Fort"));
    harness.run_steps(2);
    let column = crate::ui::find(&harness, "Jumps")
        .expect("the Jumps column")
        .rect()
        .center()
        .x;
    let row = crate::ui::find(&harness, "My Fort")
        .expect("the From cell")
        .rect()
        .center()
        .y;
    let tip = crate::ui::hover_at(&mut harness, egui::pos2(column, row));
    assert_eq!(tip, vec!["EVE gives no solar system for this place."]);
}

#[test]
fn each_view_keeps_its_own_order_and_columns() {
    let env = contracts_env();
    let mut harness = wide(&env);
    couriers(&mut harness);
    let top = |h: &Harness<'static, App>, label: &str| {
        h.query_all_by_label(label)
            .next()
            .unwrap_or_else(|| panic!("{label:?} is shown"))
            .rect()
            .center()
            .y
    };
    crate::ui::click(&mut harness, "Reward");
    assert!(top(&harness, "18M") < top(&harness, "5M"));
    assert!(top(&harness, "5M") < top(&harness, "4.5M"));
    assert!(
        shown(&harness, "With"),
        "Couriers shows With before hiding it"
    );
    crate::ui::click(&mut harness, "Columns");
    harness
        .get_by_role_and_label(Role::CheckBox, "With")
        .click();
    harness.run_steps(3);
    crate::ui::click(&mut harness, "Items 8");
    harness.run_steps(3);
    assert!(shown(&harness, "You give") && shown(&harness, "Station"));
    assert!(
        !shown(&harness, "Reset columns"),
        "the Columns menu closed on switching views"
    );
    assert!(
        shown(&harness, "With"),
        "Items keeps its own With column when Couriers hides it"
    );
    // The Items view still opens in its own order: the open sale above the finished one.
    assert!(top(&harness, "240M ISK") < top(&harness, "236M ISK"));
    crate::ui::click(&mut harness, "Couriers 5");
    harness.run_steps(3);
    assert!(!shown(&harness, "With"), "the hidden column stays hidden");
    assert!(top(&harness, "18M") < top(&harness, "5M"), "the sort stays");
    crate::ui::click(&mut harness, "Columns");
    crate::ui::click(&mut harness, "Reset columns");
    harness.run_steps(3);
    assert!(shown(&harness, "With"));
}

#[test]
fn a_view_without_contracts_says_so() {
    let only = |contracts: Vec<Contract>, couriers: bool| -> Vec<Contract> {
        contracts
            .into_iter()
            .filter(|contract| (contract.kind == ContractKind::Courier) == couriers)
            .collect()
    };
    let env = contracts_env_with(only(kessa(), false), only(tamo(), false));
    let mut harness = open_contracts_until(&env, vec2(1280.0, 720.0), "240M ISK");
    crate::ui::click(&mut harness, "Couriers 0");
    harness.run_steps(3);
    assert!(shown(&harness, "No courier contracts."));
    let env = contracts_env_with(only(kessa(), true), only(tamo(), true));
    let mut harness = open_contracts_until(&env, vec2(1280.0, 720.0), "Items 0");
    harness.run_steps(3);
    assert!(shown(&harness, "No item contracts."));
}

#[test]
fn contracts_fit_a_zoomed_screen() {
    let env = contracts_env();
    let mut harness = open_contracts(&env, vec2(840.0, 509.0));
    assert!(shown(&harness, "All 8") && shown(&harness, "Ended 3"));
    zoomed_picture(&mut harness, "contracts-zoomed");
    couriers(&mut harness);
    assert!(shown(&harness, "All 5") && shown(&harness, "Ended 2"));
    zoomed_picture(&mut harness, "contracts-couriers-zoomed");
}

/// The table's faded edges blend a little differently on each system. A changed digit still
/// differs by far more.
fn zoomed_picture(harness: &mut Harness<'static, App>, name: &str) {
    harness.remove_cursor();
    harness.run();
    crate::ui::settle_images(&mut harness);
    harness.snapshot_options(
        name,
        &egui_kittest::SnapshotOptions::default().threshold(3.0),
    );
}
