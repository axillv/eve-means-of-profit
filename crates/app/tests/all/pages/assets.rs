use super::*;

use std::io::Write;
use std::sync::Arc;

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use eve_means_of_profit::build::prices::Prices;
use flate2::Compression;
use flate2::write::GzEncoder;
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_store::Store;

use crate::ui::click;

/// The structure the Assets pictures hold at Amamake.
const AMAMAKE: i64 = 1_035_466_617_950;
/// Amamake and Rens stations, Rens standing for Rens VI in the pictures.
const RENS: i64 = 60_010_002;
const JITA: i64 = JITA_4_4;
/// Heimatar and its two systems in the test game data.
const HEIMATAR: i64 = 10_000_042;
const AMAMAKE_SYSTEM: i64 = 30_002_537;
const RENS_SYSTEM: i64 = 30_002_510;
/// The container named "Muninn parts" and its item and type ids.
const CONTAINER_ITEM: i64 = 900_000;
const CONTAINER_TYPE: u32 = 79_000;
/// The base type id and item id of the made-up stock.
const STOCK_TYPE: u32 = 70_000;
const STOCK_ITEM: i64 = 800_000;

/// One row of the approved Assets stock: item, m³ a unit, units, Forge sell 5% price, character,
/// place and container. It is the STACKS table of the approved pictures.
struct StockItem {
    name: &'static str,
    volume: &'static str,
    units: u64,
    price: Option<&'static str>,
    character: &'static str,
    place: &'static str,
    container: &'static str,
}

const STACKS: &[StockItem] = &[
    StockItem {
        name: "Muninn",
        volume: "10000",
        units: 7,
        price: Some("268400000.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Hangar",
    },
    StockItem {
        name: "Stabber Fleet Issue",
        volume: "10000",
        units: 4,
        price: Some("86400000.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Hangar",
    },
    StockItem {
        name: "Prowler",
        volume: "20000",
        units: 1,
        price: Some("214900000.00"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Occator",
        volume: "20000",
        units: 1,
        price: Some("246300000.00"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "720mm Howitzer Artillery II",
        volume: "10",
        units: 41,
        price: Some("2914000.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Muninn parts",
    },
    StockItem {
        name: "Tremor M",
        volume: "0.0125",
        units: 14_000,
        price: Some("412.60"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Muninn parts",
    },
    StockItem {
        name: "Gyrostabilizer II",
        volume: "5",
        units: 26,
        price: Some("380000.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Muninn parts",
    },
    StockItem {
        name: "Large Shield Extender II",
        volume: "20",
        units: 20,
        price: Some("1210000.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Muninn parts",
    },
    StockItem {
        name: "Tracking Enhancer II",
        volume: "5",
        units: 6,
        price: Some("1048000.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Muninn parts",
    },
    StockItem {
        name: "50MN Microwarpdrive II",
        volume: "10",
        units: 12,
        price: Some("4185000.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Muninn parts",
    },
    StockItem {
        name: "Multispectrum Shield Hardener II",
        volume: "5",
        units: 3,
        price: Some("1396000.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Muninn parts",
    },
    StockItem {
        name: "Damage Control II",
        volume: "5",
        units: 10,
        price: Some("471900.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Muninn parts",
    },
    StockItem {
        name: "Nanite Repair Paste",
        volume: "0.01",
        units: 850,
        price: Some("21480.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Hangar",
    },
    StockItem {
        name: "Nitrogen Fuel Block",
        volume: "5",
        units: 5_200,
        price: Some("19840.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Hangar",
    },
    StockItem {
        name: "Liquid Ozone",
        volume: "0.4",
        units: 118_000,
        price: Some("81.83"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Hangar",
    },
    StockItem {
        name: "Strontium Clathrates",
        volume: "3",
        units: 9_000,
        price: Some("2121.00"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Hangar",
    },
    StockItem {
        name: "50MN Abyssal Microwarpdrive",
        volume: "10",
        units: 1,
        price: None,
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Stabber Fleet Issue",
    },
    StockItem {
        name: "Abyssal Warp Scrambler",
        volume: "5",
        units: 1,
        price: None,
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Stabber Fleet Issue",
    },
    StockItem {
        name: "Republic Fleet Phased Plasma M",
        volume: "0.0125",
        units: 8_000,
        price: Some("331.40"),
        character: "Kessa Dorn",
        place: "Amamake Keepstar",
        container: "Stabber Fleet Issue",
    },
    StockItem {
        name: "Hobgoblin II",
        volume: "5",
        units: 640,
        price: Some("762300.00"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Hammerhead II",
        volume: "10",
        units: 96,
        price: Some("1148000.00"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Ogre II",
        volume: "25",
        units: 40,
        price: Some("1890000.00"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Barrage M",
        volume: "0.0125",
        units: 60_000,
        price: Some("422.50"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Prowler",
    },
    StockItem {
        name: "Cap Booster 800",
        volume: "32",
        units: 300,
        price: Some("30150.00"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Occator",
    },
    StockItem {
        name: "Sisters Core Scanner Probe",
        volume: "0.1",
        units: 400,
        price: Some("31200.00"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Large Skill Injector",
        volume: "0.01",
        units: 1,
        price: Some("871500000.00"),
        character: "Kessa Dorn",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Hobgoblin II Blueprint",
        volume: "0.01",
        units: 2,
        price: Some("0"),
        character: "Kessa Dorn",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Morphite",
        volume: "0.01",
        units: 3_100,
        price: Some("41260.00"),
        character: "Kessa Dorn",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Warrior II",
        volume: "5",
        units: 180,
        price: Some("228700.00"),
        character: "Tamo Rhul",
        place: "Jita 4-4",
        container: "Hangar",
    },
    StockItem {
        name: "Vagabond",
        volume: "10000",
        units: 1,
        price: Some("231700000.00"),
        character: "Orin Vask",
        place: "Rens Treasury",
        container: "Hangar",
    },
    StockItem {
        name: "Scimitar",
        volume: "10000",
        units: 1,
        price: Some("239200000.00"),
        character: "Orin Vask",
        place: "Rens Treasury",
        container: "Hangar",
    },
    StockItem {
        name: "Tritanium",
        volume: "0.01",
        units: 9_400_000,
        price: Some("4.12"),
        character: "Orin Vask",
        place: "Rens Treasury",
        container: "Hangar",
    },
    StockItem {
        name: "Pyerite",
        volume: "0.01",
        units: 2_100_000,
        price: Some("21.35"),
        character: "Orin Vask",
        place: "Rens Treasury",
        container: "Hangar",
    },
];

const SHIP_NAMES: &[&str] = &[
    "Muninn",
    "Stabber Fleet Issue",
    "Prowler",
    "Occator",
    "Vagabond",
    "Scimitar",
];

fn stock_index(name: &str) -> usize {
    STACKS
        .iter()
        .position(|item| item.name == name)
        .unwrap_or_else(|| panic!("no stock item named {name}"))
}

fn stock_type(index: usize) -> u32 {
    STOCK_TYPE + u32::try_from(index).expect("a stock index that fits")
}

fn stock_item(index: usize) -> i64 {
    STOCK_ITEM + 100 * i64::try_from(index).expect("a stock index that fits")
}

fn place_of(name: &str) -> i64 {
    match name {
        "Amamake Keepstar" => AMAMAKE,
        "Jita 4-4" => JITA,
        "Rens Treasury" => RENS,
        _ => panic!("no stock place named {name}"),
    }
}

fn character_of(name: &str) -> u64 {
    match name {
        "Kessa Dorn" => KESSA,
        "Tamo Rhul" => TAMO,
        "Orin Vask" => ORIN,
        _ => panic!("no stock character named {name}"),
    }
}

/// The Forge summary rows of the stock: every priced item sells at its STACKS price and buys at
/// 1.00, the container itself at 100,000.00, and the two unpriced items and the blueprint have no
/// rows.
fn market_rows() -> String {
    let mut body = String::from(
        "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n",
    );
    for (index, item) in STACKS.iter().enumerate() {
        let type_id = stock_type(index);
        if let Some(price) = item.price
            && price != "0"
        {
            body.push_str(&format!(
                "10000002|{type_id}|false,{price},{price},{price},0,{price},1000,4,{price},1\n"
            ));
            body.push_str(&format!(
                "10000002|{type_id}|true,1.00,1.00,1.00,0,1.00,1000,4,1.00,1\n"
            ));
        }
    }
    body.push_str(&format!(
        "10000002|{CONTAINER_TYPE}|false,100000.00,100000.00,100000.00,0,100000.00,1000,4,100000.00,1\n"
    ));
    body.push_str(&format!(
        "10000002|{CONTAINER_TYPE}|true,1.00,1.00,1.00,0,1.00,1000,4,1.00,1\n"
    ));
    body
}

#[derive(Clone)]
struct MarketForge {
    body: Arc<String>,
}

impl BytesHttp for MarketForge {
    fn get_bytes(
        &self,
        _url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(self.body.as_bytes())
            .map_err(|error| MarketError::Network(error.to_string()))?;
        let body = encoder
            .finish()
            .map_err(|error| MarketError::Network(error.to_string()))?;
        Ok(BytesResponse {
            status: 200,
            etag: Some("\"0\"".to_owned()),
            last_modified: Some("Fri, 25 Dec 2026 19:56:00 GMT".to_owned()),
            retry_after: None,
            body,
        })
    }
}

fn stock_data(
    character_id: u64,
    assets: Vec<Asset>,
    names: BTreeMap<i64, String>,
) -> CharacterData {
    CharacterData {
        character_id,
        assets: Some(Fetched {
            data: OwnedAssets {
                assets: CharacterAssets {
                    character_id: i64::try_from(character_id).expect("an id that fits"),
                    updated: Some(W_FETCHED),
                    assets,
                },
                names,
            },
            fetched_at: W_FETCHED,
            last_modified: None,
            expires: None,
        }),
        orders: None,
        jobs: None,
        wallet: None,
        contracts: None,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one fixed stock: game data, login data, jEve profile, hub and places"
)]
fn assets_env() -> (Env, PathBuf) {
    let env = env();
    seed_region(&env, HEIMATAR, "Heimatar");
    seed_system(&env, AMAMAKE_SYSTEM, "Amamake", HEIMATAR);
    seed_system(&env, RENS_SYSTEM, "Rens", HEIMATAR);
    seed_station(&env, RENS, "Rens VI - Brutor Tribe Treasury", RENS_SYSTEM);
    for (index, item) in STACKS.iter().enumerate() {
        let category = if item.name == "Hobgoblin II Blueprint" {
            9
        } else if SHIP_NAMES.contains(&item.name) {
            6
        } else {
            4
        };
        seed_type(
            &env,
            stock_type(index),
            item.name,
            category,
            item.volume,
            Some(item.volume),
        );
    }
    seed_type(
        &env,
        CONTAINER_TYPE,
        "Station Container",
        4,
        "5000",
        Some("5000"),
    );

    let mut kessa_assets = Vec::new();
    let mut tamo_assets = Vec::new();
    let mut jeve_assets = Vec::new();
    for (index, item) in STACKS.iter().enumerate() {
        let item_id = stock_item(index);
        let type_id = stock_type(index);
        let place = place_of(item.place);
        let (location_id, flag) = match item.container {
            "Hangar" => (place, "Hangar"),
            "Muninn parts" => (CONTAINER_ITEM, "Hangar"),
            holder => (
                stock_item(stock_index(holder)),
                if holder == "Stabber Fleet Issue" {
                    "DroneBay"
                } else {
                    "Cargo"
                },
            ),
        };
        let character = character_of(item.character);
        if character == ORIN {
            jeve_assets.push(JeveAsset {
                item_id,
                type_id,
                location_id: place,
                units: item.units,
            });
        } else {
            let row = Asset {
                item_id,
                type_id,
                location_id,
                flag: Some(flag.to_owned()),
                quantity: item.units,
                singleton: false,
            };
            if character == KESSA {
                kessa_assets.push(row);
            } else {
                tamo_assets.push(row);
            }
        }
    }
    kessa_assets.push(Asset {
        item_id: CONTAINER_ITEM,
        type_id: CONTAINER_TYPE,
        location_id: AMAMAKE,
        flag: Some("HangarAll".to_owned()),
        quantity: 1,
        singleton: true,
    });
    let names = BTreeMap::from([(CONTAINER_ITEM, "Muninn parts".to_owned())]);
    saved::save_character(
        &env.data.join("esi"),
        &stock_data(KESSA, kessa_assets, names),
    )
    .expect("Kessa's login data is saved");
    saved::save_character(
        &env.data.join("esi"),
        &stock_data(TAMO, tamo_assets, BTreeMap::new()),
    )
    .expect("Tamo's login data is saved");
    let jeve = seed_jeve(&env, &jeve_assets);

    let mut store = Store::open(&env.data.join("user.sqlite"), W_NOW)
        .expect("the store opens")
        .store;
    add_hub(&mut store, "Amamake Keepstar", AMAMAKE);
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(W_NOW);
    store.save_settings(&settings).expect("settings are saved");
    let places = format!(
        "{{\"version\":1,\"structures\":{{\"{AMAMAKE}\":{{\"name\":\"Amamake Keepstar\",\
         \"system_id\":{AMAMAKE_SYSTEM},\"refused\":false,\"checked_at\":{W_NOW}}}}}}}"
    );
    fs::write(env.data.join("esi").join("places.json"), places).expect("places written");
    (env, jeve)
}

fn assets_eve(jeve: &Path) -> (PagesEve, Arc<Mutex<usize>>) {
    let eve = PagesEve::new(Some(jeve.to_path_buf()));
    let refreshes = eve.refreshes();
    (eve, refreshes)
}

fn start_assets(env: &Env, jeve: &Path, size: egui::Vec2) -> Harness<'static, App> {
    let (eve, _) = assets_eve(jeve);
    start_assets_with_eve(env, eve, size)
}

fn start_assets_with_eve(env: &Env, eve: PagesEve, size: egui::Vec2) -> Harness<'static, App> {
    let market = Arc::new(Prices::new(Box::new(MarketForge {
        body: Arc::new(market_rows()),
    })));
    start_window(env, eve, market, W_NOW, size)
}

fn open_assets(harness: &mut Harness<'_, App>) {
    loaded(harness);
    hold_forge(harness);
    rail(harness, "Assets");
    until(harness, "the assets page", |h| shown(h, "All places"));
    harness.run_steps(2);
}

/// The x where the Items card begins: everything left of it is in the Places card.
fn places_split(harness: &Harness<'_, App>) -> f32 {
    crate::ui::find(harness, "Items")
        .expect("the Items title")
        .rect()
        .min
        .x
        - 10.0
}

/// The bottom of the Places title, so a Places row is below it and not the setup card's name.
fn places_top(harness: &Harness<'_, App>) -> f32 {
    crate::ui::find(harness, "Places")
        .expect("the Places title")
        .rect()
        .max
        .y
}

/// The node of a Places row labelled `label`, ignoring the same text in the setup card or Items.
fn place_rect(harness: &Harness<'_, App>, label: &str) -> Rect {
    let split = places_split(harness);
    let top = places_top(harness);
    harness
        .query_all_by_label(label)
        .map(|node| node.rect())
        .find(|rect| rect.center().x < split && rect.center().y > top)
        .unwrap_or_else(|| panic!("no Places row labelled {label}"))
}

fn click_at(harness: &mut Harness<'_, App>, pos: egui::Pos2) {
    harness.hover_at(pos);
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    harness.run();
}

fn click_place(harness: &mut Harness<'_, App>, label: &str) {
    let rect = place_rect(harness, label);
    click_at(harness, rect.center());
    harness.run_steps(2);
}

fn right_click_place(harness: &mut Harness<'_, App>, label: &str) {
    let split = places_split(harness);
    let top = places_top(harness);
    harness
        .query_all_by_label(label)
        .find(|node| {
            let rect = node.rect();
            rect.center().x < split && rect.center().y > top
        })
        .unwrap_or_else(|| panic!("no Places row labelled {label}"))
        .click_secondary();
    harness.run_steps(3);
}

/// The texts to the right of an anchor on the same line, between `left` and `right`.
fn line_cells(harness: &Harness<'_, App>, anchor: Rect, left: f32, right: f32) -> Vec<String> {
    let mut cells: Vec<(f32, String)> = harness
        .query_all_by(|node| node.label().is_some() || node.value().is_some())
        .filter_map(|node| {
            let rect = node.rect();
            let text = node.accesskit_node().label().or_else(|| node.value())?;
            if text.is_empty() {
                return None;
            }
            let same_line = (rect.center().y - anchor.center().y).abs() < 4.0;
            (same_line
                && rect.min.x > anchor.min.x
                && rect.center().x > left
                && rect.center().x < right)
                .then_some((rect.min.x, text))
        })
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    cells.into_iter().map(|(_, text)| text).collect()
}

/// The Places row labelled `label`: its anchor and the texts to its right.
fn place_row(harness: &Harness<'_, App>, label: &str) -> (Rect, Vec<String>) {
    let split = places_split(harness);
    let anchor = place_rect(harness, label);
    let cells = line_cells(harness, anchor, 0.0, split);
    (anchor, cells)
}

/// The Items rows labelled `label`, top to bottom, each with its cells to the right.
fn items_rows(harness: &Harness<'_, App>, label: &str) -> Vec<(Rect, Vec<String>)> {
    let split = places_split(harness);
    let top = crate::ui::find(harness, "Items")
        .expect("the Items title")
        .rect()
        .max
        .y;
    let mut anchors: Vec<Rect> = harness
        .query_all_by_label(label)
        .map(|node| node.rect())
        .filter(|rect| rect.center().x > split && rect.center().y > top)
        .collect();
    anchors.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
    let width = harness.ctx.viewport_rect().max.x;
    anchors
        .into_iter()
        .map(|anchor| {
            let cells = line_cells(harness, anchor, split, width);
            (anchor, cells)
        })
        .collect()
}

fn item_row(harness: &Harness<'_, App>, label: &str) -> (Rect, Vec<String>) {
    items_rows(harness, label)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no Items row labelled {label}"))
}

fn assert_item_rows(harness: &Harness<'_, App>, expected: &[(&str, &[&str])]) {
    let mut last = f32::MIN;
    for (label, cells) in expected {
        let (rect, row) = item_row(harness, label);
        assert!(rect.center().y > last, "{label} is below the row before it");
        last = rect.center().y;
        assert_eq!(
            row,
            cells
                .iter()
                .map(|cell| (*cell).to_owned())
                .collect::<Vec<_>>(),
            "{label} shows its exact cells"
        );
    }
}

fn assert_places(harness: &Harness<'_, App>, expected: &[(&str, &str)]) {
    let mut last = f32::MIN;
    for (label, value) in expected {
        let (rect, cells) = place_row(harness, label);
        assert!(
            rect.center().y > last,
            "{label} is below the Places row before it"
        );
        last = rect.center().y;
        assert_eq!(cells.first().map(String::as_str), Some(*value), "{label}");
    }
}

fn click_role_label(harness: &mut Harness<'_, App>, role: Role, label: &str) {
    let rect = harness.get_by_role_and_label(role, label).rect();
    harness
        .query_all_by_label(label)
        .find(|node| node.rect() == rect && node.accesskit_node().role() == role)
        .unwrap_or_else(|| panic!("no {role:?} labelled {label}"))
        .hover();
    harness.run_steps(2);
    harness
        .query_all_by_label(label)
        .find(|node| node.rect() == rect && node.accesskit_node().role() == role)
        .unwrap_or_else(|| panic!("no {role:?} labelled {label}"))
        .click();
    harness.run_steps(3);
}

fn type_into(harness: &mut Harness<'_, App>, label: &str, text: &str) {
    harness
        .get_by_role_and_label(Role::TextInput, label)
        .click();
    harness.run_steps(1);
    harness.event(Event::Text(text.to_owned()));
    harness.run_steps(3);
}

/// The position of the value beside the setup card's `label`.
fn pair_value_pos(harness: &Harness<'_, App>, label: &str) -> egui::Pos2 {
    let label_rect = harness
        .query_all_by_label(label)
        .map(|node| node.rect())
        .min_by(|a, b| a.center().y.total_cmp(&b.center().y))
        .unwrap_or_else(|| panic!("no setup label {label}"));
    harness
        .query_all_by(|node| node.label().is_some() || node.value().is_some())
        .filter_map(|node| {
            let rect = node.rect();
            let text = node.accesskit_node().label().or_else(|| node.value())?;
            ((rect.center().y - label_rect.center().y).abs() < 4.0
                && rect.min.x > label_rect.max.x
                && !text.is_empty())
            .then_some((rect.min.x, rect.center()))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, at)| at)
        .unwrap_or_else(|| panic!("no value beside {label}"))
}

const PLACES_ALL: &[(&str, &str)] = &[
    ("All places", "5.38B"),
    ("Heimatar", "3.16B"),
    ("The Forge", "2.22B"),
];

const ROWS_ALL: &[(&str, &[&str])] = &[
    (
        "Muninn",
        &["Kessa Dorn", "Amamake Keepstar", "7", "70,000", "1.88B"],
    ),
    (
        "Large Skill Injector",
        &["Kessa Dorn", "Jita 4-4", "1", "0.01", "871.5M"],
    ),
    (
        "Hobgoblin II",
        &["Tamo Rhul", "Jita 4-4", "640", "3,200", "487.9M"],
    ),
    (
        "Stabber Fleet Issue",
        &["Kessa Dorn", "Amamake Keepstar", "4", "40,000", "345.6M"],
    ),
    (
        "Occator",
        &["Tamo Rhul", "Jita 4-4", "1", "20,000", "246.3M"],
    ),
    (
        "Scimitar",
        &["Orin Vask", "Rens VI", "1", "10,000", "239.2M"],
    ),
    (
        "Vagabond",
        &["Orin Vask", "Rens VI", "1", "10,000", "231.7M"],
    ),
    (
        "Prowler",
        &["Tamo Rhul", "Jita 4-4", "1", "20,000", "214.9M"],
    ),
    (
        "Morphite",
        &["Kessa Dorn", "Jita 4-4", "3,100", "31", "127.9M"],
    ),
    (
        "720mm Howitzer Artillery II",
        &["Kessa Dorn", "Amamake Keepstar", "41", "410", "119.5M"],
    ),
    (
        "Hammerhead II",
        &["Tamo Rhul", "Jita 4-4", "96", "960", "110.2M"],
    ),
    (
        "Nitrogen Fuel Block",
        &[
            "Kessa Dorn",
            "Amamake Keepstar",
            "5,200",
            "26,000",
            "103.2M",
        ],
    ),
    (
        "Ogre II",
        &["Tamo Rhul", "Jita 4-4", "40", "1,000", "75.6M"],
    ),
    (
        "50MN Microwarpdrive II",
        &["Kessa Dorn", "Amamake Keepstar", "12", "120", "50.2M"],
    ),
    (
        "Pyerite",
        &["Orin Vask", "Rens VI", "2,100,000", "21,000", "44.8M"],
    ),
];

const PLACES_AMA: &[(&str, &str)] = &[
    ("All places", "5.38B"),
    ("Heimatar", "3.16B"),
    ("Amamake", "2.6B"),
    ("Amamake Keepstar", "2.6B"),
    ("Hangar", "2.37B"),
    ("Muninn parts", "224.7M"),
    ("Stabber Fleet Issue", "2.7M"),
    ("Rens", "554.5M"),
];

const ROWS_AMA: &[(&str, &[&str])] = &[
    ("Muninn", &["Kessa Dorn", "Hangar", "7", "70,000", "1.88B"]),
    (
        "Stabber Fleet Issue",
        &["Kessa Dorn", "Hangar", "4", "40,000", "345.6M"],
    ),
    (
        "720mm Howitzer Artillery II",
        &["Kessa Dorn", "Muninn parts", "41", "410", "119.5M"],
    ),
    (
        "Nitrogen Fuel Block",
        &["Kessa Dorn", "Hangar", "5,200", "26,000", "103.2M"],
    ),
    (
        "50MN Microwarpdrive II",
        &["Kessa Dorn", "Muninn parts", "12", "120", "50.2M"],
    ),
    (
        "Large Shield Extender II",
        &["Kessa Dorn", "Muninn parts", "20", "400", "24.2M"],
    ),
    (
        "Strontium Clathrates",
        &["Kessa Dorn", "Hangar", "9,000", "27,000", "19.1M"],
    ),
    (
        "Nanite Repair Paste",
        &["Kessa Dorn", "Hangar", "850", "8.5", "18.3M"],
    ),
    (
        "Gyrostabilizer II",
        &["Kessa Dorn", "Muninn parts", "26", "130", "9.9M"],
    ),
    (
        "Liquid Ozone",
        &["Kessa Dorn", "Hangar", "118,000", "47,200", "9.7M"],
    ),
    (
        "Tracking Enhancer II",
        &["Kessa Dorn", "Muninn parts", "6", "30", "6.3M"],
    ),
    (
        "Tremor M",
        &["Kessa Dorn", "Muninn parts", "14,000", "175", "5.8M"],
    ),
    (
        "Damage Control II",
        &["Kessa Dorn", "Muninn parts", "10", "50", "4.7M"],
    ),
    (
        "Multispectrum Shield Hardener II",
        &["Kessa Dorn", "Muninn parts", "3", "15", "4.2M"],
    ),
    (
        "Republic Fleet Phased Plasma M",
        &["Kessa Dorn", "Stabber Fleet Issue", "8,000", "100", "2.7M"],
    ),
];

const ROWS_HOB: &[(&str, &[&str])] = &[
    (
        "Hobgoblin II",
        &["Tamo Rhul", "Jita 4-4", "640", "3,200", "487.9M"],
    ),
    (
        "Hobgoblin II Blueprint",
        &["Kessa Dorn", "Jita 4-4", "2", "0.02", "–"],
    ),
];

#[test]
fn assets_all_picture_shows_every_total_place_and_visible_row() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);

    for text in [
        "Assets",
        "Updated 4 min ago",
        "Update",
        "All places",
        "Stacks",
        "34",
        "Volume",
        "408,135 m³",
        "Value",
        "5.38B",
        "Unpriced",
        "2",
        "Characters All",
        "Prices Forge sell 5%",
        "Places",
        "Search places",
        "Items",
        "Search items",
        "Group None",
        "Columns Standard",
        "Item",
        "Character",
        "Place",
        "Units",
        "m³",
        "Value",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    assert_places(&harness, PLACES_ALL);
    assert_item_rows(&harness, ROWS_ALL);
    crate::ui::snapshot(&mut harness, "assets-all");
}

#[test]
fn assets_place_picture_shows_the_keepstar_and_the_unpriced_hover() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    click_place(&mut harness, "Heimatar");
    click_place(&mut harness, "Amamake");
    click_place(&mut harness, "Amamake Keepstar");

    for text in [
        "Amamake Keepstar",
        "Amamake, Heimatar",
        "Stacks",
        "18",
        "Volume",
        "216,654 m³",
        "Value",
        "2.6B",
        "Unpriced",
        "2",
        "Characters All",
        "Prices Forge sell 5%",
        "In",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    assert!(!shown(&harness, "Place"), "the In column replaces Place");
    assert_places(&harness, PLACES_AMA);
    assert_item_rows(&harness, ROWS_AMA);

    let at = pair_value_pos(&harness, "Unpriced");
    let tip = crate::ui::hover_at(&mut harness, at);
    assert!(
        !tip.iter().any(String::is_empty),
        "no empty line in the hover: {tip:?}"
    );
    for line in [
        "Unpriced",
        "50MN Abyssal Microwarpdrive",
        "Abyssal Warp Scrambler",
        "1",
        "No Forge sell orders",
    ] {
        assert!(tip.iter().any(|text| text == line), "{line:?} in {tip:?}");
    }
    // The picture keeps the pointer over the value so the hover stays open.
    crate::ui::picture(&mut harness, "assets-place");
}

#[test]
fn assets_search_picture_follows_the_totals_but_not_places() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    type_into(&mut harness, "Search items", "hob");

    for text in ["Stacks", "2", "Volume", "3,200 m³", "Value", "487.9M"] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    assert_eq!(
        harness
            .get_by_role_and_label(Role::TextInput, "Search items")
            .accesskit_node()
            .value()
            .as_deref(),
        Some("hob"),
        "the search holds hob"
    );
    assert!(!shown(&harness, "Unpriced"), "no shown item is unpriced");
    assert_places(&harness, PLACES_ALL);
    assert_item_rows(&harness, ROWS_HOB);
    crate::ui::snapshot(&mut harness, "assets-search");
}

#[test]
fn a_container_that_holds_items_is_counted_as_an_item_too() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    type_into(&mut harness, "Search items", "station container");
    assert_item_rows(
        &harness,
        &[(
            "Station Container",
            &["Kessa Dorn", "Amamake Keepstar", "1", "5,000", "100,000"],
        )],
    );
}

#[test]
fn assets_grouped_picture_groups_by_character_with_forge_sell() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);

    click(&mut harness, "Group None");
    click_role_label(&mut harness, Role::Button, "Character");
    harness.run_steps(2);
    click(&mut harness, "Columns Standard");
    click_role_label(&mut harness, Role::CheckBox, "Forge sell min");
    harness.key_press(Key::Escape);
    harness.run_steps(2);

    for text in [
        "Group Character",
        "Columns Standard +1",
        "Forge sell min",
        "Kessa Dorn",
        "3.6B",
        "216,685",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    let (_, kessa) = item_row(&harness, "Kessa Dorn");
    assert!(kessa.iter().any(|cell| cell == "216,685"), "{kessa:?}");
    assert!(kessa.iter().any(|cell| cell == "3.6B"), "{kessa:?}");
    let (_, muninn) = item_row(&harness, "Muninn");
    assert_eq!(
        muninn,
        vec![
            "Kessa Dorn".to_owned(),
            "Amamake Keepstar".to_owned(),
            "7".to_owned(),
            "70,000".to_owned(),
            "1.88B".to_owned(),
            "268.4M".to_owned(),
        ]
    );
    let (_, injector) = item_row(&harness, "Large Skill Injector");
    assert_eq!(
        injector.last().map(String::as_str),
        Some("871.5M"),
        "{injector:?}"
    );
    crate::ui::snapshot(&mut harness, "assets-grouped");
}

#[test]
fn assets_zoomed_keeps_the_page_rows_and_both_searches_usable() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(840.0, 509.0));
    open_assets(&mut harness);

    let update = harness.get_by_label("Update").rect();
    assert!(update.right() <= 840.0, "Update at {update:?}");
    let split = places_split(&harness);
    let places_title = crate::ui::find(&harness, "Places")
        .expect("the Places title")
        .rect();
    let items_title = crate::ui::find(&harness, "Items")
        .expect("the Items title")
        .rect();
    assert!(
        places_title.max.x < items_title.min.x,
        "the Places and Items cards do not overlap: {places_title:?} {items_title:?}"
    );
    let places_search = harness
        .get_by_role_and_label(Role::TextInput, "Search places")
        .rect();
    let items_search = harness
        .get_by_role_and_label(Role::TextInput, "Search items")
        .rect();
    assert!(
        places_search.right() <= split && items_search.right() <= 840.0,
        "the search fields fit their cards: {places_search:?} {items_search:?}"
    );
    assert!(
        !places_search.intersects(items_search),
        "the search fields do not overlap"
    );
    for label in [
        "Characters All",
        "Prices Forge sell 5%",
        "Group None",
        "Columns Standard",
    ] {
        let rect = harness.get_by_label(label).rect();
        assert!(
            rect.right() <= 840.0 && rect.bottom() <= 509.0,
            "{label} stays on the page: {rect:?}"
        );
    }
    let row = place_rect(&harness, "All places");
    assert!(
        row.center().x < split,
        "the Places row stays in its card: {row:?}"
    );
    let (_, muninn) = item_row(&harness, "Muninn");
    assert_eq!(
        muninn.last().map(String::as_str),
        Some("1.88B"),
        "{muninn:?}"
    );
    let value = harness
        .query_all_by_label("1.88B")
        .map(|node| node.rect())
        .next()
        .expect("the Muninn value");
    assert!(value.right() <= 824.0, "Value is in sight: {value:?}");

    click_place(&mut harness, "Heimatar");
    click_place(&mut harness, "Amamake");
    click_place(&mut harness, "Amamake Keepstar");
    assert!(shown(&harness, "18"), "picking the Keepstar still works");
    click_place(&mut harness, "All places");
    crate::ui::snapshot(&mut harness, "assets-zoomed");
    type_into(&mut harness, "Search items", "hob");
    assert!(shown(&harness, "487.9M"), "the search still follows");
    assert!(shown(&harness, "Hobgoblin II"), "the matching row shows");
    type_into(&mut harness, "Search places", "jita");
    assert!(
        place_rect(&harness, "Jita 4-4").center().x > 0.0,
        "the Places search still works"
    );
}

#[test]
fn collapsed_and_opened_places_come_back_after_a_restart() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);

    click(&mut harness, "Expand all");
    assert!(
        shown_in_places(&harness, "Jita 4-4"),
        "Expand all opens the deeper rows"
    );
    click(&mut harness, "Collapse all");
    assert_places(&harness, PLACES_ALL);

    click_place(&mut harness, "Heimatar");
    click_place(&mut harness, "Amamake");
    click_place(&mut harness, "Amamake Keepstar");
    assert_places(&harness, PLACES_AMA);
    drop(harness);

    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    assert_places(&harness, PLACES_AMA);
}

#[test]
fn the_characters_filter_changes_everything_and_survives_a_restart() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    click(&mut harness, "Expand all");

    click(&mut harness, "Characters All");
    click_role_label(&mut harness, Role::CheckBox, "Tamo Rhul");
    harness.key_press(Key::Escape);
    harness.run_steps(2);

    for text in [
        "Characters 2/3",
        "25",
        "351,685 m³",
        "4.16B",
        "Heimatar",
        "3.16B",
        "The Forge",
        "999.4M",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    assert!(!shown(&harness, "Hobgoblin II"), "Tamo's stack is gone");
    assert!(shown(&harness, "Muninn"), "Kessa's stack is still in Items");
    let (_, all_places) = place_row(&harness, "All places");
    assert_eq!(all_places.first().map(String::as_str), Some("4.16B"));
    let (_, jita) = place_row(&harness, "Jita 4-4");
    assert_eq!(jita.first().map(String::as_str), Some("999.4M"));

    drop(harness);
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    assert!(shown(&harness, "Characters 2/3"), "the filter is saved");
    assert!(shown(&harness, "25"), "the totals are still filtered");
    assert!(shown(&harness, "4.16B"));
    assert!(!shown(&harness, "Hobgoblin II"));
}

#[test]
fn the_prices_chip_changes_the_values_and_saves_the_rule() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    click(&mut harness, "Expand all");

    click(&mut harness, "Prices Forge sell 5%");
    click_role_label(&mut harness, Role::Button, "Forge buy max");
    crate::ui::wait_for_reads(&mut harness);

    for text in [
        "Prices Forge buy max",
        "11.7M",
        "155,180",
        "11.5M",
        "64,759",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    let (_, all_places) = place_row(&harness, "All places");
    assert_eq!(all_places.first().map(String::as_str), Some("11.7M"));
    let (_, keepstar) = place_row(&harness, "Amamake Keepstar");
    assert_eq!(keepstar.first().map(String::as_str), Some("155,180"));
    let store = Store::open(&env.data.join("user.sqlite"), W_NOW)
        .expect("the store opens")
        .store;
    assert_eq!(
        store.value_price().expect("the value price reads"),
        PriceRule::HighestBuy
    );
    let at = pair_value_pos(&harness, "Unpriced");
    let tip = crate::ui::hover_at(&mut harness, at);
    assert!(
        tip.iter().any(|text| text == "No Forge buy orders"),
        "the hover names the buy side: {tip:?}"
    );
}

#[test]
fn naming_the_structure_from_its_menu_changes_its_row_and_saves_it() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    click(&mut harness, "Expand all");

    right_click_place(&mut harness, "Amamake Keepstar");
    click(&mut harness, "Name this structure…");
    assert!(shown(&harness, "Name this structure"));
    assert!(shown(&harness, "EVE's name: Amamake Keepstar"));
    let field = harness.get_by_role_and_label(Role::TextInput, "Name");
    field.click();
    harness.event(Event::Text("Amamake Fort".to_owned()));
    harness.run_steps(2);
    click(&mut harness, "Save");
    until(&mut harness, "the renamed structure", |h| {
        shown_in_places(h, "Amamake Fort")
    });
    let mut store = Store::open(&env.data.join("user.sqlite"), W_NOW)
        .expect("the store opens")
        .store;
    assert_eq!(
        store
            .structure_name(AMAMAKE)
            .expect("the structure name reads"),
        Some("Amamake Fort".to_owned())
    );
    assert_places(&harness, &[("Amamake Fort", "2.6B")]);
}

fn shown_in_places(harness: &Harness<'_, App>, label: &str) -> bool {
    let split = places_split(harness);
    let top = places_top(harness);
    harness.query_all_by_label(label).any(|node| {
        let rect = node.rect();
        rect.center().x < split && rect.center().y > top
    })
}

#[test]
fn update_starts_a_refresh() {
    let (env, jeve) = assets_env();
    let (eve, refreshes) = assets_eve(&jeve);
    let mut harness = start_assets_with_eve(&env, eve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    let before = *refreshes.lock().unwrap_or_else(PoisonError::into_inner);
    click(&mut harness, "Update");
    until(&mut harness, "the refresh", |_| {
        *refreshes.lock().unwrap_or_else(PoisonError::into_inner) > before
    });
}

#[test]
fn with_the_stock_no_empty_state_is_drawn() {
    let (env, jeve) = assets_env();
    let mut harness = start_assets(&env, &jeve, vec2(1280.0, 720.0));
    open_assets(&mut harness);
    for text in [
        "No characters yet.",
        "No assets yet.",
        "Game data not loaded yet.",
        "No characters ticked.",
        "No items match.",
        "No items here.",
        "Add character",
        "Refresh a character",
    ] {
        assert!(!shown(&harness, text), "{text:?} is not drawn");
    }

    click(&mut harness, "Characters All");
    click_role_label(&mut harness, Role::CheckBox, "All characters");
    harness.key_press(Key::Escape);
    harness.run_steps(2);
    assert!(shown(&harness, "No characters ticked."));
    type_into(&mut harness, "Search items", "zzz");
    click(&mut harness, "Characters 0/3");
    click_role_label(&mut harness, Role::CheckBox, "All characters");
    harness.key_press(Key::Escape);
    harness.run_steps(2);
    type_into(&mut harness, "Search items", "zzz");
    assert!(shown(&harness, "No items match."));
}

#[test]
fn the_assets_page_with_no_characters_says_why_and_offers_add_character() {
    let env = env();
    let mut harness = start(&env, FakeEve::new(Vec::new(), None), NOW);
    loaded(&mut harness);
    rail(&mut harness, "Assets");
    harness.run();

    assert_eq!(harness.query_all_by_label("No characters yet.").count(), 1);
    assert!(!shown(&harness, "No assets yet."));
    assert!(!shown(&harness, "Game data not loaded yet."));
    click_nth(&mut harness, "Add character", 0);
    assert!(
        shown(&harness, "jEve data"),
        "Add character shows the Characters page"
    );
}

#[test]
fn a_character_without_saved_assets_offers_update() {
    let env = env();
    let eve = FakeEve::new(vec![character(MAIN, "Main")], None);
    let refreshes = eve.refreshes();
    let mut harness = start(&env, eve, NOW);
    loaded(&mut harness);
    rail(&mut harness, "Assets");
    harness.run();

    assert!(shown(&harness, "No assets yet."));
    assert!(!shown(&harness, "No characters yet."));
    assert!(!shown(&harness, "Game data not loaded yet."));
    assert!(!shown(&harness, "Refresh a character"));
    // The header says "Updating…" until the refresh at start has ended.
    until(&mut harness, "the refresh at start to end", |h| {
        h.query_all_by_label("Update").count() == 2
    });
    let before = *refreshes.lock().unwrap_or_else(PoisonError::into_inner);
    click_nth(&mut harness, "Update", 1);
    until(&mut harness, "the refresh", |_| {
        *refreshes.lock().unwrap_or_else(PoisonError::into_inner) > before
    });
}

#[test]
fn j_eve_stock_without_game_data_says_so() {
    let env = env();
    let jeve = jeve_profile();
    let mut harness = start(
        &env,
        FakeEve::new(Vec::new(), Some(jeve.path().to_path_buf())),
        NOW,
    );
    harness.state_mut().shared_mut().sde = None;
    loaded(&mut harness);
    rail(&mut harness, "Assets");
    harness.run();

    assert!(shown(&harness, "Game data not loaded yet."));
    assert!(!shown(&harness, "Add character"));
    assert!(!shown(&harness, "Refresh a character"));
    assert!(!shown(&harness, "No assets yet."));
    assert!(!shown(&harness, "No characters yet."));
}
