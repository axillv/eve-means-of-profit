//! Keeps the pages fast, on made-up data large enough to show a cost: three characters with
//! 6,000 assets each.
//!
//! Frames are drawn with [`egui::Context::run_ui`] and tessellated, as the window draws them. The
//! harness is only used to start the app and to click: its own frames also build the
//! accessibility tree, which costs more than the page.

use std::time::Instant;

use mop_core::contracts::{Availability, Contract, ContractItems, ContractKind, ContractStatus};
use mop_core::net_worth::ItemPrices;
use mop_core::stockpile::{Characters, Filter, Place, Source, Target};
use mop_store::wallet::{JournalRow, TransactionRow};

use super::*;

const CHARS: [u64; 3] = [KESSA, TAMO, ORIN];
const FIRST_TYPE: u32 = 100_000;
const TYPES: u32 = 7_000;
/// Items 0 to `PRODUCTS` have a blueprint each; item 0 also has running jobs.
const PRODUCTS: u32 = 600;
const ASSETS: u32 = 6_000;
const SIZE: egui::Vec2 = vec2(1280.0, 800.0);
const FRAMES: u16 = 200;
/// A page's frame may cost this many times the fixed work of [`Yardstick`]. A time in
/// milliseconds would not hold: a shared test machine is several times slower than a fast PC. On
/// an M4 this is about 15 ms. The slowest page takes 3 times the fixed work, and an Item window
/// that adds up the stock on every frame takes over 35 times.
const TIMES: f64 = 12.0;

/// The pages that still run statements in a steady frame: the page, whether the Item window is
/// open, and the statements one frame may run. Every other page may run none. Lower a number, or
/// remove its line, when the page stops; never raise one.
const KNOWN: [(Page, bool, u64); 6] = [
    // The list of plans, read twice.
    (Page::Today, false, 6),
    // The store's data version and the game data's build. The Item window adds a station's name
    // and the list of plans.
    (Page::Build, false, 2),
    (Page::Build, true, 6),
    (Page::Stockpiles, false, 3),
    (Page::Stockpiles, true, 7),
    // A station's name and the list of plans, for the Item window.
    (Page::Assets, true, 4),
];

fn money(value: i64) -> Money {
    Money::from_ten_thousandths(value)
}

fn places() -> Vec<i64> {
    let mut all = vec![JITA_4_4];
    all.extend((0..29).map(|i| 60_100_000 + i));
    all
}

fn typ(i: u32) -> u32 {
    FIRST_TYPE + i % TYPES
}

fn game_data(env: &Env) {
    for i in 0..29 {
        seed_station(
            env,
            60_100_000 + i,
            &format!("Made-up Station {i}"),
            30_000_142,
        );
    }
    let mut db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    let group: i64 = db
        .query_row(
            "SELECT group_id FROM groups WHERE category_id = 4 ORDER BY group_id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("a material group");
    let tx = db.transaction().expect("a transaction");
    let add_type = |type_id: u32, name: String| {
        tx.execute(
            "INSERT INTO types (type_id, name, name_lower, group_id, published, volume, \
             packaged_volume, portion_size) VALUES (?1, ?2, ?3, ?4, 1, 100, NULL, 1)",
            params![type_id, name, name.to_lowercase(), group],
        )
        .expect("an item");
    };
    for i in 0..TYPES {
        add_type(FIRST_TYPE + i, format!("Made-up Item {i:05}"));
    }
    for i in 0..PRODUCTS {
        let (product, blueprint) = (FIRST_TYPE + i, 200_000 + i);
        add_type(blueprint, format!("Made-up Item {i:05} Blueprint"));
        tx.execute(
            "INSERT INTO recipes (product_id, blueprint_id, activity, output_per_run, \
             max_runs_per_job, made_by_invention) VALUES (?1, ?2, 'manufacturing', 1, 100, 0)",
            params![product, blueprint],
        )
        .expect("a recipe");
        for position in 0..6_u32 {
            // The first 100 products use other products, so their trees are several deep.
            let material = if i < 100 && position < 3 {
                FIRST_TYPE + 100 + (i * 3 + position) % (PRODUCTS - 100)
            } else {
                FIRST_TYPE + PRODUCTS + (i * 7 + position * 131) % 200
            };
            tx.execute(
                "INSERT INTO recipe_materials (product_id, position, type_id, quantity) \
                 VALUES (?1, ?2, ?3, ?4)",
                params![product, position, material, 10 + i % 90],
            )
            .expect("a material");
        }
    }
    tx.commit().expect("the game data is saved");
}

fn fetched<T>(data: T) -> Fetched<T> {
    Fetched {
        data,
        fetched_at: W_FETCHED,
        last_modified: None,
        expires: None,
    }
}

fn owned(c: u32, base: i64) -> Vec<Asset> {
    let places = places();
    (0..ASSETS)
        .zip(places.iter().cycle())
        .map(|(i, place)| Asset {
            item_id: base + 10_000 + i64::from(i),
            type_id: typ(i + c * 500),
            location_id: *place,
            flag: Some("Hangar".to_owned()),
            quantity: u64::from(1 + i % 4_000),
            singleton: false,
        })
        .collect()
}

fn orders(c: u32, base: i64) -> Vec<Order> {
    (0..300_u32)
        .map(|i| {
            let price = money(1_000_000 + i64::from(i) * 100);
            let mut row = order(
                base + i64::from(i) + 1,
                typ(i * 11 + c),
                i % 3 == 0,
                price,
                (50, 100),
                W_NOW + 5_000_000,
            );
            row.issued = W_NOW - 500_000;
            row
        })
        .collect()
}

fn jobs(base: i64) -> Vec<Job> {
    (0..60_u32)
        .map(|i| {
            let product = FIRST_TYPE + i * 7;
            job(
                base + i64::from(i) + 1,
                1,
                Some(product),
                200_000 + i * 7,
                10,
                JobStatus::Active,
                W_NOW + 600 + i64::from(i) * 3_600,
            )
        })
        .collect()
}

fn contracts(issuer: i64, base: i64) -> Vec<Contract> {
    (0..200_i64)
        .map(|i| Contract {
            contract_id: base + i + 1,
            kind: ContractKind::ItemExchange,
            status: ContractStatus::Outstanding,
            availability: Availability::Public,
            issuer_id: issuer,
            issuer_corporation_id: 98_000_001,
            assignee_id: 0,
            acceptor_id: 0,
            for_corporation: false,
            title: Some(format!("Contract {i}")),
            price: Some(money(10_000_000_000)),
            reward: None,
            collateral: None,
            buyout: None,
            volume: None,
            days_to_complete: None,
            start_location_id: Some(JITA_4_4),
            end_location_id: Some(JITA_4_4),
            issued: W_NOW - 172_800,
            expires: W_NOW + 864_000,
            accepted: None,
            completed: None,
            last_open: Some(W_NOW),
            items: ContractItems::NotGiven,
            bids: Vec::new(),
            bids_final: false,
        })
        .collect()
}

fn character_data(env: &Env) {
    for (c, id) in (0_u32..).zip(CHARS) {
        let base = i64::from(c) * 1_000_000;
        let issuer = i64::try_from(id).expect("an id that fits");
        let data = CharacterData {
            character_id: id,
            assets: Some(fetched(OwnedAssets {
                assets: CharacterAssets {
                    character_id: issuer,
                    updated: Some(W_FETCHED),
                    assets: owned(c, base),
                },
                names: BTreeMap::new(),
            })),
            orders: Some(fetched(orders(c, base))),
            jobs: Some(fetched(jobs(base))),
            wallet: Some(fetched(money(36_013_735_400_000))),
            contracts: Some(fetched(contracts(issuer, base))),
        };
        saved::save_character(&esi_dir(env), &data).expect("the character is saved");
    }
}

fn wallet_lines(store: &mut Store) {
    for (c, id) in (0_i64..).zip(CHARS) {
        let journal: Vec<JournalRow> = (0..3_000_i64)
            .map(|i| JournalRow {
                id: c * 100_000 + i + 1,
                at: W_NOW - i * 3_900,
                ref_type: "market_transaction".to_owned(),
                ref_id: None,
                first_party_id: None,
                second_party_id: None,
                amount: Some(money(50_000_000)),
                balance: None,
                reason: None,
                tax: None,
                tax_receiver_id: None,
                context_id: None,
                context_id_type: None,
                description: format!("line {i}"),
            })
            .collect();
        store
            .save_journal(id, W_NOW, &journal)
            .expect("the journal");
        let trades: Vec<TransactionRow> = (0..3_000_i64)
            .map(|i| TransactionRow {
                transaction_id: c * 100_000 + i + 1,
                at: W_NOW - i * 3_900,
                client_id: 90_000_001,
                is_buy: i % 2 == 0,
                is_personal: true,
                journal_ref_id: c * 100_000 + i + 1,
                location_id: JITA_4_4,
                quantity: 100,
                type_id: typ(u32::try_from(i % 900).expect("a small number")),
                unit_price: money(1_000_000 + i),
            })
            .collect();
        store
            .save_transactions(id, W_NOW, &trades)
            .expect("the trades");
    }
}

fn net_worth_history(store: &mut Store) {
    for day in 0..60_i64 {
        let at = W_NOW - (60 - day) * 86_400;
        for (c, id) in (0_u32..).zip(CHARS) {
            let assets = (0..400_u32)
                .map(|i| (typ(i * 3 + c), 100 + u64::from(i)))
                .collect();
            store
                .add_record(&Record {
                    character: CharacterKey::Id(id),
                    at,
                    snapshot: Snapshot::Seen(Holdings {
                        wallet: Some(money(30_000_000_000_000 + day * 1_000_000_000)),
                        assets: Some(assets),
                        sell_orders: Some(money(5_000_000_000_000)),
                        buy_escrow: Some(money(1_000_000_000_000)),
                        jobs_output: Some(BTreeMap::new()),
                        contracts: Some(ContractHoldings::default()),
                    }),
                })
                .expect("a net worth record");
        }
        let prices: Vec<(u32, ItemPrices)> = (0..1_200_u32)
            .map(|i| {
                let price = Some(money(1_000_000 + i64::from(i) * 10 + day));
                let prices = ItemPrices {
                    lowest_sell: price,
                    highest_buy: price,
                    average: price,
                };
                (typ(i), prices)
            })
            .collect();
        store.save_prices(at / 86_400, &prices).expect("the prices");
    }
}

fn user_data(env: &Env) {
    let mut store = Store::open(&env.data.join("user.sqlite"), W_NOW)
        .expect("the store opens")
        .store;
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(W_NOW);
    store.save_settings(&settings).expect("settings saved");
    add_hub(&mut store, "Jita 4-4", JITA_4_4);
    for hub in store.hubs().expect("the hubs") {
        for i in 0..300_u32 {
            store
                .set_stock_item(hub.id, typ(i * 3))
                .expect("a stock item");
        }
    }
    for s in 0..20_u32 {
        let id = store
            .create_stockpile(&format!("Stockpile {s}"), None)
            .expect("a stockpile");
        let mut pile = store.stockpile(id).expect("the stockpile reads");
        let pile = pile.as_mut().expect("the stockpile is there");
        pile.targets = (0..100_u32)
            .map(|i| Target {
                type_id: typ(s * 97 + i * 13),
                units: 1_000,
                ..Default::default()
            })
            .collect();
        pile.filters = vec![Filter {
            characters: Characters::All,
            place: Place::Everywhere,
            sources: BTreeSet::from([Source::Assets, Source::SellOrders, Source::Jobs]),
        }];
        store.save_stockpile(pile).expect("the stockpile saves");
    }
    for p in 0..20_u32 {
        let products: Vec<mop_core::plan::PlanProduct> = (0..5_u32)
            .map(|i| mop_core::plan::PlanProduct {
                type_id: FIRST_TYPE + (p * 5 + i) % 100,
                quantity: 10,
            })
            .collect();
        let record = PlanRecord {
            id: 0,
            name: format!("Plan {p:02}"),
            product: FIRST_TYPE + (p * 5) % 100,
            quantity: 10,
            build: products.iter().map(|product| product.type_id).collect(),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: PriceRule::WalkSell,
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: W_NOW,
            updated_at: W_NOW,
        };
        let id = store.create_plan(&record, W_NOW).expect("a plan");
        store
            .set_plan_products(id, &products, W_NOW)
            .expect("the plan's products");
    }
    for (c, id) in (0_i64..).zip(CHARS) {
        let issuer = i64::try_from(id).expect("an id that fits");
        store
            .record_contracts(id, W_NOW, &contracts(issuer, c * 1_000_000))
            .expect("the contracts");
    }
    wallet_lines(&mut store);
    net_worth_history(&mut store);
}

/// The pages that draw the Item window.
const WITH_WINDOW: [Page; 3] = [Page::Build, Page::Assets, Page::Stockpiles];

/// A text `page` shows only once its data is on screen, so an empty or other screen cannot pass.
fn shown_by(page: Page) -> &'static str {
    match page {
        Page::Today => "0 ready to deliver",
        Page::Markets => "Restock",
        Page::WhatToBuild => "What could I build?",
        Page::Build => "Plan 00",
        Page::Stockpiles => "Stockpile 0",
        Page::Jobs => "Active 180",
        Page::Orders => "All 900",
        Page::Contracts => "Open 600",
        Page::Wallet => "Ledger",
        Page::Assets => "Search places",
        Page::NetWorth => "Net worth chart",
        Page::Characters => "jEve data",
        Page::Setup => "Sales history",
    }
}

/// Jita's prices for every made-up item.
struct AllPrices;

impl BytesHttp for AllPrices {
    fn get_bytes(&self, _url: &str, _etag: Option<&str>) -> Result<BytesResponse, MarketError> {
        let mut text = String::from(
            "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n",
        );
        for i in 0..TYPES {
            let (id, p) = (FIRST_TYPE + i, 100 + i % 900);
            text.push_str(&format!(
                "{FORGE}|{id}|false,{p}.00,{p}.00,{p}.00,0,{p}.00,1000,4,{p}.00,1\n\
                 {FORGE}|{id}|true,90.00,90.00,90.00,0,90.00,1000,4,90.00,1\n"
            ));
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        let body = encoder
            .write_all(text.as_bytes())
            .and_then(|()| encoder.finish())
            .map_err(|error| MarketError::Network(error.to_string()))?;
        Ok(BytesResponse {
            status: 200,
            etag: None,
            last_modified: Some("Fri, 25 Dec 2026 19:56:00 GMT".to_owned()),
            retry_after: None,
            body,
        })
    }
}

/// A fixed piece of plain work, timed after every frame. A slow or busy machine slows it and the
/// frames together.
struct Yardstick(Vec<String>);

impl Yardstick {
    fn new() -> Self {
        Self(
            (0..4_000_u32)
                .map(|i| format!("Made-up Item {:05}", i * 7_919 % 4_000))
                .collect(),
        )
    }

    /// Copies and sorts the list. Returns the milliseconds it took.
    fn time(&self) -> f64 {
        let began = Instant::now();
        let mut names = self.0.clone();
        names.sort();
        std::hint::black_box(names);
        began.elapsed().as_secs_f64() * 1000.0
    }
}

fn median(mut times: Vec<f64>) -> f64 {
    times.sort_by(f64::total_cmp);
    times
        .get(times.len() / 2)
        .copied()
        .expect("something was timed")
}

/// Statements this thread, the window's thread in these tests, has run so far.
fn statements() -> u64 {
    mop_store::statements::run_on_this_thread() + mop_sde::statements::run_on_this_thread()
}

struct Window {
    harness: Harness<'static, App>,
    frame: eframe::Frame,
    time: f64,
    drawn: usize,
}

impl Window {
    fn open(env: &Env) -> Self {
        let mut eve = PagesEve::new(None);
        eve.characters.push(character(ORIN, "Orin Vask"));
        let market = Arc::new(Prices::new(Box::new(AllPrices)));
        let mut harness = start_window(env, eve, Arc::clone(&market), W_NOW, SIZE);
        market.refresh(&harness.state_mut().shared_mut().worker, W_NOW, true);
        until(&mut harness, "the prices", |_| {
            market.published_at().is_some()
        });
        let time = harness.ctx.input(|input| input.time) + 1.0;
        Self {
            harness,
            frame: eframe::Frame::_new_kittest(),
            time,
            drawn: 0,
        }
    }

    /// One frame without the harness's work. Returns the milliseconds it took.
    fn draw(&mut self, events: Vec<egui::Event>) -> f64 {
        self.time += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            time: Some(self.time),
            predicted_dt: 1.0 / 60.0,
            focused: true,
            events,
            ..Default::default()
        };
        let ctx = self.harness.ctx.clone();
        let (app, frame) = (self.harness.state_mut(), &mut self.frame);
        let began = Instant::now();
        let mut output = ctx.run_ui(input, |ui| {
            eframe::App::logic(app, ui.ctx(), frame);
            eframe::App::ui(app, ui, frame);
        });
        let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        // Nothing here reaches a graphics card, so the new textures have nowhere to go.
        output.textures_delta.clear();
        assert!(!meshes.is_empty(), "the frame drew something");
        ms
    }

    /// The pointer moves back and forth across the page, slowly down and up.
    fn hover(&mut self) -> f64 {
        let step = self.drawn % 400;
        self.drawn += 1;
        let x = f32::from(u16::try_from(step * 9 % 2280).expect("below 2280"));
        let y = f32::from(u16::try_from(step * 3 % 1280).expect("below 1280"));
        let x = 90.0 + x.min(2280.0 - x);
        let y = 100.0 + y.min(1280.0 - y);
        self.draw(vec![egui::Event::PointerMoved(egui::pos2(x, y))])
    }

    /// Looks at what is on show: the statements run over [`FRAMES`] steady frames with the
    /// pointer moving, the median time of those frames, and the median time of the yardstick
    /// between them.
    fn measure(&mut self, yardstick: &Yardstick) -> (u64, f64, f64) {
        // Loads, and the frames that take their answers in, come first.
        crate::ui::wait_for_app(&mut self.harness);
        self.harness.ctx.disable_accesskit();
        self.time = self.time.max(self.harness.ctx.input(|input| input.time)) + 1.0;
        for _ in 0..30 {
            self.hover();
        }
        crate::ui::wait_for_worker(self.harness.state_mut().shared_mut());
        for _ in 0..5 {
            self.hover();
        }
        let before = statements();
        let (times, fixed): (Vec<f64>, Vec<f64>) = (0..FRAMES)
            .map(|_| (self.hover(), yardstick.time()))
            .unzip();
        let run = statements() - before;
        self.draw(vec![egui::Event::PointerGone]);
        self.harness.ctx.enable_accesskit();
        self.harness.run_steps(2);
        (run, median(times), median(fixed))
    }
}

#[test]
fn every_page_stays_fast() {
    let env = env();
    game_data(&env);
    character_data(&env);
    user_data(&env);
    let mut window = Window::open(&env);

    let yardstick = Yardstick::new();
    let mut slow = Vec::new();
    let plain = Page::ALL.into_iter().map(|page| (page, None));
    let opened = WITH_WINDOW.into_iter().map(|page| (page, Some(FIRST_TYPE)));
    for (page, item) in plain.chain(opened) {
        window.harness.state_mut().show_page(page);
        window.harness.run_steps(4);
        if page == Page::Build {
            crate::build_ui::open_plan(&mut window.harness, "Plan 00");
        }
        window.harness.state_mut().shared_mut().selection.item = item;
        let (run, frame, fixed) = window.measure(&yardstick);
        let shows = |text: &str| window.harness.query_all_by_label(text).next().is_some();
        assert!(shows(shown_by(page)), "{} is not on show", page.label());
        assert_eq!(
            shows("Pin"),
            item.is_some(),
            "{}: the Item window",
            page.label()
        );
        let allowed = KNOWN
            .iter()
            .find(|(known, open, _)| *known == page && *open == item.is_some())
            .map_or(0, |(_, _, each)| each * u64::from(FRAMES));
        let with = if item.is_some() {
            " with the Item window"
        } else {
            ""
        };
        if run > allowed {
            slow.push(format!(
                "{}{with}: {run} database statements in {FRAMES} frames, {allowed} allowed",
                page.label()
            ));
        }
        if frame >= TIMES * fixed {
            slow.push(format!(
                "{}{with}: a frame takes {frame:.1} ms, allowed {TIMES} times {fixed:.1} ms",
                page.label()
            ));
        }
    }
    assert!(slow.is_empty(), "\n{}", slow.join("\n"));
    // A counter that stopped counting would pass every page.
    assert!(mop_store::statements::run_on_this_thread() > 0);
    assert!(mop_sde::statements::run_on_this_thread() > 0);
}
