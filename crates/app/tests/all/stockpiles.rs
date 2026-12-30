//! Acceptance tests for the Stockpiles page: the rail entry, the groups, the setup card, the
//! contents table with its hovers, the footer and its buttons, the jEve import and the pictures.
//! The clock is fixed at 1,000,000 and the game data is the build 3607705 fixture.
#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    use crate::build_ui::{self, Card};
    use crate::ui::{click, hover, on_row, picture, shown, snapshot, top, until};
    use egui::vec2;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::{Harness, SnapshotOptions};
    use eve_means_of_profit::session::{EveAccess, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::freight::Packing;
    use mop_core::money::Money;
    use mop_core::stock::{Asset, CharacterAssets, Places, StockScope};
    use mop_core::stockpile::{
        Characters, DEFAULT_WARN_UNDER, Filter, Place, Source, Stockpile, Target,
    };
    use mop_esi::character_data::{
        CharacterData, Fetched, Job, JobStatus, Kind, Order, OwnedAssets, Refreshed,
    };
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_esi::saved;
    use mop_market::book::PriceRule;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::changes::OrderRow;
    use mop_store::hub_reads::HubRead;
    use mop_store::hubs::RateMode;
    use mop_store::reservations::PlanStock;
    use mop_store::{PlanRecord, Store};
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const MAIN: u64 = 2_112_000_001;
    const JITA_4_4: i64 = 60_003_760;
    const HOME_FORT: i64 = 1_035_466_617_946;
    const TRITANIUM: u32 = 34;
    const PYERITE: u32 = 35;
    const MEXALLON: u32 = 36;
    const ISOGEN: u32 = 37;
    const NOCXIUM: u32 = 38;
    const RIFTER: u32 = 587;
    const HOBGOBLIN_I: u32 = 2_454;
    const HOBGOBLIN_II: u32 = 2_456;
    const MORPHITE: u32 = 11_399;
    const RAM: u32 = 11_481;
    const PARTICLE_ACCELERATOR: u32 = 11_688;
    const FULLERIDES: u32 = 16_679;
    const HYPER: u32 = 16_682;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
    }

    /// The game data is installed by the test, so the app never asks the network for anything.
    struct NoNetwork;

    impl Fetch for NoNetwork {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    /// A market file made of the given rows, each `type_id` with one five-percent price.
    struct Priced {
        rows: Vec<(u32, &'static str)>,
    }

    impl BytesHttp for Priced {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            let mut text = String::from(
                "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n",
            );
            for (type_id, price) in &self.rows {
                text.push_str(&format!(
                    "10000002|{type_id}|false,{price},{price},{price},0.0,{price},1000000000,10,{price},175414\n"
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
                etag: Some("\"stockpiles\"".to_owned()),
                last_modified: Some("Mon, 12 Jan 1970 13:46:40 GMT".to_owned()),
                retry_after: None,
                body,
            })
        }
    }

    /// The Forge summary file: Tritanium's five-percent sell price is 5.00, and no other type
    /// is listed.
    fn tritanium_only() -> Box<dyn BytesHttp + Send + Sync> {
        Box::new(Priced {
            rows: vec![(TRITANIUM, "5.00")],
        })
    }

    /// The Forge summary file with a price for each type the picture stockpile holds.
    fn all_prices() -> Box<dyn BytesHttp + Send + Sync> {
        Box::new(Priced {
            rows: vec![
                (TRITANIUM, "5.00"),
                (PYERITE, "12.40"),
                (MEXALLON, "40.00"),
                (ISOGEN, "120.00"),
                (NOCXIUM, "900.00"),
                (RIFTER, "450000.00"),
                (HOBGOBLIN_I, "450.00"),
                (HOBGOBLIN_II, "810.00"),
                (MORPHITE, "2150.00"),
                (RAM, "31.20"),
                (FULLERIDES, "61.20"),
                (HYPER, "366.80"),
                (9_834, "123.00"),
                (9_848, "456.00"),
                (PARTICLE_ACCELERATOR, "30900.00"),
            ],
        })
    }

    /// A data folder with the game data imported and the user's store. The place list names the
    /// Home Fort structure Amamake Keepstar for the pictures.
    struct Env {
        _dir: TempDir,
        data: PathBuf,
        cache: PathBuf,
    }

    fn env() -> Env {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(data.join("esi")).expect("the data folder");
        import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
        let mut store = Store::open(&data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let mut settings = store.settings().expect("settings");
        settings.last_sde_check = Some(NOW);
        store.save_settings(&settings).expect("settings saved");
        let places = format!(
            "{{\"version\":1,\"structures\":{{\"{HOME_FORT}\":{{\"name\":\"Amamake Keepstar\",\"system_id\":null,\"refused\":false,\"checked_at\":900000}}}}}}"
        );
        fs::write(data.join("esi").join("places.json"), places).expect("places written");
        Env {
            _dir: dir,
            data,
            cache,
        }
    }

    fn esi_dir(env: &Env) -> PathBuf {
        env.data.join("esi")
    }

    /// A login with the characters given. Nothing here refreshes or logs in.
    #[derive(Clone)]
    struct FakeEve {
        characters: Vec<Character>,
    }

    impl EveAccess for FakeEve {
        fn characters(&self) -> Vec<Character> {
            self.characters.clone()
        }

        fn begin_login(&mut self) -> Result<PendingLogin, String> {
            Err("Logins are not started in these tests.".to_owned())
        }

        fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
            Err(EsiError::Cancelled)
        }

        fn refresh_all(
            &mut self,
            _data: &mut CharacterData,
            _now: i64,
        ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
            Vec::new()
        }

        fn name_structures(
            &mut self,
            _names: &mut StructureNames,
            _ids: &[i64],
            _now: i64,
        ) -> Result<NamingReport, EsiError> {
            Ok(NamingReport {
                asked: 0,
                failed: Vec::new(),
            })
        }

        fn save_character(&mut self, _data: &CharacterData) -> Result<(), EsiError> {
            Ok(())
        }

        fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
            Err(EsiError::UnknownCharacter(character_id))
        }

        fn keychain_warning(&self) -> Option<String> {
            None
        }

        fn jeve_folder(&self) -> Option<PathBuf> {
            None
        }
    }

    fn character(id: u64, name: &str) -> Character {
        Character {
            id,
            name: name.to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn asset(item_id: i64, type_id: u32, place: i64, quantity: u64) -> Asset {
        Asset {
            item_id,
            type_id,
            location_id: place,
            flag: Some("Hangar".to_owned()),
            quantity,
            singleton: false,
        }
    }

    /// Saves Main's assets, orders and jobs, all fetched at `fetched`.
    fn save_main_data(
        env: &Env,
        fetched: i64,
        assets: Vec<Asset>,
        orders: Vec<Order>,
        jobs: Vec<Job>,
    ) {
        let owned = CharacterAssets {
            character_id: i64::try_from(MAIN).expect("an id that fits"),
            updated: Some(fetched),
            assets,
        };
        let data = CharacterData {
            character_id: MAIN,
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets: owned,
                    names: BTreeMap::new(),
                },
                fetched_at: fetched,
                last_modified: None,
                expires: None,
            }),
            orders: Some(Fetched {
                data: orders,
                fetched_at: fetched,
                last_modified: None,
                expires: None,
            }),
            jobs: Some(Fetched {
                data: jobs,
                fetched_at: fetched,
                last_modified: None,
                expires: None,
            }),
            wallet: None,
            contracts: None,
        };
        saved::save_character(&esi_dir(env), &data).expect("Main's data saved");
    }

    /// Main's assets: Tritanium 25 and Hobgoblin I 7 in Jita, saved at the clock.
    fn save_main(env: &Env) {
        save_main_data(
            env,
            NOW,
            vec![
                asset(1, TRITANIUM, JITA_4_4, 25),
                asset(2, HOBGOBLIN_I, JITA_4_4, 7),
            ],
            Vec::new(),
            Vec::new(),
        );
    }

    fn store(env: &Env) -> Store {
        Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store
    }

    fn filter() -> Filter {
        Filter {
            characters: Characters::All,
            place: Place::Location(JITA_4_4),
            sources: BTreeSet::from([Source::Assets]),
        }
    }

    fn place_filter(place: i64) -> Filter {
        Filter {
            characters: Characters::All,
            place: Place::Location(place),
            sources: BTreeSet::from([Source::Assets]),
        }
    }

    fn jobs_filter() -> Filter {
        Filter {
            characters: Characters::All,
            place: Place::Everywhere,
            sources: BTreeSet::from([Source::Jobs]),
        }
    }

    fn main_only(source: Source) -> Filter {
        Filter {
            characters: Characters::Only(
                [i64::try_from(MAIN).expect("an id that fits")]
                    .into_iter()
                    .collect(),
            ),
            place: Place::Everywhere,
            sources: BTreeSet::from([source]),
        }
    }

    fn orders_filter() -> Filter {
        Filter {
            characters: Characters::All,
            place: Place::Everywhere,
            sources: BTreeSet::from([Source::SellOrders, Source::BuyOrders]),
        }
    }

    fn target(type_id: u32, units: u64, follows: Option<i64>, build: bool) -> Target {
        Target {
            type_id,
            units,
            ignore_multiplier: false,
            follows,
            build,
        }
    }

    fn add_stockpile(
        env: &Env,
        name: &str,
        group: Option<&str>,
        multiplier: u32,
        targets: Vec<Target>,
        filters: Vec<Filter>,
        materials_at: Place,
    ) -> i64 {
        let id = store(env)
            .create_stockpile(name, group)
            .expect("the stockpile is made");
        store(env)
            .save_stockpile(&Stockpile {
                id,
                name: name.to_owned(),
                group: group.map(str::to_owned),
                multiplier,
                targets,
                includes: Vec::new(),
                filters,
                warn_under: DEFAULT_WARN_UNDER,
                freight: None,
                materials_at,
            })
            .expect("the stockpile is saved");
        id
    }

    /// Kit with targets Tritanium 60 and Hobgoblin I 10, counting every character's assets in
    /// Jita.
    fn kit(env: &Env) -> i64 {
        add_stockpile(
            env,
            "Kit",
            None,
            1,
            vec![
                target(TRITANIUM, 60, None, false),
                target(HOBGOBLIN_I, 10, None, false),
            ],
            vec![filter()],
            Place::Everywhere,
        )
    }

    /// A hub named Amamake at Jita with 7 stock days, 14 sold a week and 5 listed of `type_id`.
    fn hub_with_read(env: &Env, type_id: u32, read_at: i64) -> i64 {
        let hub_id = store(env).add_hub("Amamake").expect("the hub is made");
        let mut hub = store(env).hub(hub_id).expect("the hub reads");
        hub.to_station = JITA_4_4;
        hub.rate_mode = RateMode::Region;
        hub.stock_days = 7;
        store(env).save_hub(&hub).expect("the hub is saved");
        store(env)
            .record_orders(
                MAIN,
                NOW,
                &[OrderRow {
                    order_id: 1,
                    type_id,
                    location_id: JITA_4_4,
                    is_buy: false,
                    price: Money::from_ten_thousandths(50_000),
                    volume_remain: 5,
                }],
            )
            .expect("the orders are saved");
        store(env)
            .save_hub_read(&HubRead {
                hub: u64::try_from(hub_id).expect("a positive hub id"),
                type_id,
                at: read_at,
                listed_units: 5,
                seller_count: 1,
                your_7d_units: 0,
                region_7d_units: 14,
            })
            .expect("the read is saved");
        hub_id
    }

    /// A saved plan of `quantity` of `product`, taking Main's stock everywhere and reserving.
    fn plan(env: &Env, name: &str, product: u32, quantity: u64) -> i64 {
        let record = PlanRecord {
            id: 0,
            name: name.to_owned(),
            product,
            quantity,
            build: BTreeSet::from([HOBGOBLIN_I]),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: PriceRule::WalkSell,
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: NOW,
            updated_at: NOW,
        };
        let id = store(env)
            .create_plan(&record, NOW)
            .expect("the plan is saved");
        let scope = StockScope {
            characters: [i64::try_from(MAIN).expect("an id that fits")]
                .into_iter()
                .collect(),
            places: Places::All,
        };
        store(env)
            .set_plan_stock(id, &PlanStock::Characters(scope))
            .expect("the plan's stock is saved");
        store(env).set_reserve(id, true).expect("the plan reserves");
        id
    }

    fn job(id: i64, product: u32, runs: u32, status: JobStatus) -> Job {
        Job {
            job_id: id,
            activity_id: 1,
            blueprint_type_id: 2455,
            product_type_id: Some(product),
            runs,
            status,
            start: NOW - 60,
            end: NOW + 60,
            completed: None,
            facility_id: JITA_4_4,
            station_id: JITA_4_4,
            output_location_id: JITA_4_4,
            installer_id: i64::try_from(MAIN).expect("an id that fits"),
            cost: None,
            licensed_runs: None,
        }
    }

    fn order(id: i64, type_id: u32, buy: bool, remaining: u64) -> Order {
        Order {
            order_id: id,
            type_id,
            location_id: JITA_4_4,
            region_id: 10_000_002,
            is_buy: buy,
            price: Money::from_ten_thousandths(500),
            volume_remain: remaining,
            volume_total: remaining,
            issued: NOW,
            expires: NOW + 86_400,
            range: "station".to_owned(),
            escrow: None,
            min_volume: None,
            is_corporation: false,
        }
    }

    fn fetch_market(harness: &mut Harness<'static, App>) {
        {
            let shared = harness.state_mut().shared_mut();
            let market = Arc::clone(&shared.market);
            market.refresh(&shared.worker, NOW, true);
        }
        for _ in 0..500 {
            harness.run();
            if harness
                .state_mut()
                .shared_mut()
                .market
                .held()
                .published_at
                .is_some()
            {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the market file did not arrive");
    }

    fn start_with(
        env: &Env,
        market: Box<dyn BytesHttp + Send + Sync>,
        size: egui::Vec2,
    ) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(FakeEve {
                characters: vec![character(MAIN, "Main")],
            }),
            market,
        };
        let mut harness = crate::ui::start_app(size, config);
        harness
            .state_mut()
            .show_page(eve_means_of_profit::rail::Page::Stockpiles);
        crate::ui::wait_for_app(&mut harness);
        harness
    }

    fn start(env: &Env) -> Harness<'static, App> {
        start_with(env, Box::new(crate::offline::Offline), vec2(1280.0, 720.0))
    }

    fn loaded(harness: &mut Harness<'_, App>) {
        until(harness, "the saved data", |h| {
            !shown(h, "Loading character data…")
                && !shown(h, "Loading game data.")
                && shown(h, "Groups")
        });
    }

    fn copied_text(harness: &Harness<'_, App>) -> Option<String> {
        harness
            .output()
            .platform_output
            .commands
            .iter()
            .find_map(|command| {
                if let egui::OutputCommand::CopyText(text) = command {
                    Some(text.clone())
                } else {
                    None
                }
            })
    }

    #[test]
    fn the_page_shows_its_header_groups_and_contents() {
        let env = env();
        save_main(&env);
        kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        for text in [
            "Stockpiles",
            "Updated just now",
            "Import from jEve",
            "Update",
            "Groups",
            "+ Stockpile",
            "Contents",
            "Kit",
        ] {
            assert!(shown(&harness, text), "{text} is shown");
        }
    }

    #[test]
    fn kit_counts_the_holdings_and_groups_show_the_full_percent() {
        let env = env();
        save_main(&env);
        kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);

        assert!(shown(&harness, "Kit"));
        assert!(shown(&harness, "41%"));
        assert!(shown(&harness, "All 2"));
        assert!(shown(&harness, "To buy 2"));
        assert!(shown(&harness, "Low 1"));
        assert!(on_row(&harness, "Tritanium", &["60", "25", "41%", "35"]));
        assert!(on_row(&harness, "Hobgoblin I", &["10", "7", "70%", "3"]));
        assert!(shown(&harness, "Items"));
    }

    #[test]
    fn the_short_mode_is_saved_and_survives_a_restart() {
        let env = env();
        save_main(&env);
        kit(&env);
        plan(&env, "Widget A", HOBGOBLIN_II, 8);
        let mut harness = start(&env);
        loaded(&mut harness);

        // After plans: the plan holds all 25 Tritanium, so nothing counts yet.
        assert!(shown(&harness, "Missing"));
        click(&mut harness, "Edit");
        assert!(shown(&harness, "Edit stockpile"));
        click(&mut harness, "Reserved Left out");
        click(&mut harness, "Counted");
        click(&mut harness, "Save");
        until(&mut harness, "the editor to close", |h| {
            !shown(h, "Edit stockpile")
        });
        assert!(on_row(&harness, "Tritanium", &["60", "25", "41%", "35"]));

        drop(harness);
        let mut again = start(&env);
        loaded(&mut again);
        assert!(on_row(&again, "Tritanium", &["60", "25", "41%", "35"]));
    }

    #[test]
    fn the_claims_take_the_stock_and_the_footer_copies_the_multibuy() {
        let env = env();
        save_main(&env);
        kit(&env);
        let a = plan(&env, "Widget A", HOBGOBLIN_II, 8);
        let b = plan(&env, "Widget B", HOBGOBLIN_II, 1);
        assert!(a > 0 && b > a);

        let mut harness = start_with(&env, tritanium_only(), vec2(1280.0, 720.0));
        loaded(&mut harness);
        fetch_market(&mut harness);
        click(&mut harness, "Kit");

        assert!(on_row(
            &harness,
            "Tritanium",
            &["60", "Missing", "0%", "60"]
        ));
        assert!(on_row(
            &harness,
            "Hobgoblin I",
            &["10", "Missing", "0%", "10"]
        ));
        let receipt = hover(&mut harness, "60");
        for line in [
            "Tritanium",
            "Target",
            "60",
            "In assets",
            "25",
            "Reserved",
            "−25",
            "Widget A",
            "Short",
        ] {
            assert!(
                receipt.iter().any(|text| text == line),
                "{line}: {receipt:?}"
            );
        }
        harness.get_by_label("Copy multibuy").click();
        harness.step();
        let copied = copied_text(&harness).expect("the multibuy text is copied");
        assert!(copied.contains("Tritanium\t60"), "{copied:?}");
        assert!(copied.contains("Hobgoblin I\t10"), "{copied:?}");
        harness.step();
        assert!(shown(&harness, "Copied 2 lines for multibuy."));
    }

    #[test]
    fn the_have_count_adds_orders_and_only_the_unassigned_jobs() {
        let env = env();
        save_main_data(
            &env,
            NOW,
            vec![
                asset(1, TRITANIUM, JITA_4_4, 25),
                asset(2, HOBGOBLIN_I, JITA_4_4, 7),
            ],
            vec![
                order(1, HOBGOBLIN_I, false, 4),
                order(2, TRITANIUM, true, 6),
            ],
            vec![
                job(501, HOBGOBLIN_I, 1, JobStatus::Active),
                job(503, HOBGOBLIN_I, 5, JobStatus::Ready),
            ],
        );
        add_stockpile(
            &env,
            "Kit",
            None,
            1,
            vec![
                target(TRITANIUM, 60, None, false),
                target(HOBGOBLIN_I, 10, None, false),
            ],
            vec![filter(), main_only(Source::Jobs)],
            Place::Everywhere,
        );
        let a = plan(&env, "Widget A", HOBGOBLIN_II, 8);
        let b = plan(&env, "Widget B", HOBGOBLIN_II, 1);
        assert!(a > 0 && b > a);
        store(&env)
            .assign_job(501, b, NOW)
            .expect("job 501 is assigned to B");
        add_stockpile(
            &env,
            "Order pile",
            None,
            1,
            vec![
                target(HOBGOBLIN_I, 99, None, false),
                target(TRITANIUM, 88, None, false),
            ],
            vec![orders_filter()],
            Place::Everywhere,
        );

        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        assert!(on_row(&harness, "Hobgoblin I", &["10", "5", "50%", "5"]));
        let job_hover = hover(&mut harness, "5");
        assert!(
            job_hover.iter().any(|line| line == "In assets")
                && job_hover.iter().any(|line| line == "In jobs"),
            "{job_hover:?}"
        );
        assert!(job_hover.iter().any(|line| line == "7"), "{job_hover:?}");

        click(&mut harness, "Order pile");
        harness.run_steps(4);
        assert!(on_row(&harness, "Hobgoblin I", &["99", "4"]));
        assert!(on_row(&harness, "Tritanium", &["88", "6"]));
        let sell_hover = hover(&mut harness, "4");
        assert!(
            sell_hover.iter().any(|line| line == "In sell orders")
                && sell_hover.iter().any(|line| line == "4"),
            "{sell_hover:?}"
        );
        harness.hover_at(egui::pos2(10.0, 10.0));
        harness.run_steps(2);
        let buy_hover = hover(&mut harness, "6");
        assert!(
            buy_hover.iter().any(|line| line == "In buy orders"),
            "{buy_hover:?}"
        );
    }

    #[test]
    fn j_eve_import_brings_in_the_file_and_renames_a_taken_stockpile() {
        let env = env();
        save_main(&env);
        kit(&env);
        let file = env.data.join("sample.xml");
        fs::write(
            &file,
            r#"<?xml version="1.0"?>
<settings>
<stockpiles>
<stockpile name="Kit" multiplier="1.0" stockpilegroup="Drones">
<item typeid="34" minimum="10.0" runs="false" ignoremultiplier="false"/>
</stockpile>
<stockpile name="Weekly" multiplier="2.0">
<subpile name="Kit" minimum="3.0"/>
</stockpile>
<stockpile name="Half" multiplier="1.5">
<item typeid="34" minimum="100.0" runs="false" ignoremultiplier="false"/>
</stockpile>
</stockpiles>
</settings>"#,
        )
        .expect("the sample is written");

        let mut harness = start(&env);
        loaded(&mut harness);
        assert!(eve_means_of_profit::stockpiles::import_file(
            &file,
            harness.state_mut().shared_mut()
        ));
        harness.run_steps(3);
        for name in ["Drones", "Kit (2)", "No group", "Weekly", "Half"] {
            assert!(shown(&harness, name), "{name} is shown");
        }
        let mut store = store(&env);
        let weekly = store
            .stockpiles()
            .expect("the stockpiles")
            .into_iter()
            .find(|stockpile| stockpile.name == "Weekly")
            .expect("Weekly came in");
        assert_eq!(weekly.includes.len(), 1);
        assert_eq!(weekly.includes[0].count, 3);
        snapshot(&mut harness, "stockpiles_import");
    }

    fn following_stockpile(env: &Env) -> i64 {
        let hub_id = hub_with_read(env, TRITANIUM, NOW - 240);
        add_stockpile(
            env,
            "Amamake builds",
            Some("Amamake"),
            1,
            vec![target(TRITANIUM, 1, Some(hub_id), false)],
            vec![jobs_filter()],
            Place::Everywhere,
        )
    }

    #[test]
    fn a_followed_row_shows_its_shortfall_and_its_receipt() {
        let env = env();
        save_main_data(&env, NOW - 240, Vec::new(), Vec::new(), Vec::new());
        following_stockpile(&env);
        let mut harness = start(&env);
        loaded(&mut harness);

        assert!(shown(&harness, "Amamake builds"));
        assert!(shown(&harness, "Amamake"));
        assert!(shown(&harness, "All 1"));
        assert!(shown(&harness, "Short 1"));
        assert!(shown(&harness, "Low 1"));
        assert!(on_row(
            &harness,
            "Tritanium",
            &["Amamake", "9", "–", "0%", "9"]
        ));
        let receipt = hover(&mut harness, "9");
        for line in [
            "Tritanium",
            "Target",
            "Sold/day at Amamake",
            "2.0",
            "Stock",
            "7 days",
            "Wanted",
            "14",
            "Listed",
            "−5",
            "9",
            "In jobs",
            "0",
            "Short",
            "Amamake hub, 4 min ago",
        ] {
            assert!(
                receipt.iter().any(|text| text == line),
                "{line}: {receipt:?}"
            );
        }
    }

    #[test]
    fn a_ticked_row_opens_to_its_materials_and_the_footer_holds_them() {
        let env = env();
        save_main_data(&env, NOW, Vec::new(), Vec::new(), Vec::new());
        add_stockpile(
            &env,
            "Kit",
            None,
            1,
            vec![target(RIFTER, 1, None, true)],
            vec![jobs_filter()],
            Place::Everywhere,
        );
        let mut harness = start(&env);
        loaded(&mut harness);

        assert!(!shown(&harness, "Pyerite"));
        assert!(shown(&harness, "Build"));
        assert!(shown(&harness, "To buy"));
        click(&mut harness, "Rifter");
        for name in ["Tritanium", "Pyerite", "Mexallon", "Isogen"] {
            assert!(shown(&harness, name), "{name} is shown");
        }
        harness.get_by_label("Copy multibuy").click();
        harness.step();
        let copied = copied_text(&harness).expect("the multibuy text is copied");
        for line in [
            "Tritanium\t32000",
            "Pyerite\t6000",
            "Mexallon\t2500",
            "Isogen\t500",
        ] {
            assert!(copied.contains(line), "{copied:?}");
        }
        harness.step();
        assert!(shown(&harness, "Copied 4 lines for multibuy."));
    }

    #[test]
    fn the_page_does_not_load_again_while_nothing_changes() {
        let env = env();
        save_main(&env);
        kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        harness.run_steps(4);
        crate::ui::wait_for_worker(harness.state_mut().shared_mut());
        harness.run_steps(4);
        let loads = harness.state().stockpiles_loads();
        for _ in 0..6 {
            harness.run_steps(2);
        }
        assert_eq!(harness.state().stockpiles_loads(), loads);
    }

    #[test]
    fn build_what_is_short_plans_the_ticked_row_and_links_the_stockpile() {
        let env = env();
        save_main(&env);
        let stockpile_id = add_stockpile(
            &env,
            "Kit",
            None,
            1,
            vec![
                target(HOBGOBLIN_II, 1, None, true),
                target(TRITANIUM, 60, None, false),
            ],
            vec![place_filter(HOME_FORT)],
            Place::Location(JITA_4_4),
        );
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Build what is short");
        let mut db = store(&env);
        let plans = db.plans().expect("the plans list");
        assert_eq!(plans.len(), 1);
        let plan_id = plans.first().expect("one plan").id;
        assert_eq!(
            db.plan_products(plan_id).expect("the products read"),
            vec![mop_core::plan::PlanProduct {
                type_id: HOBGOBLIN_II,
                quantity: 1
            }]
        );
        let record = db
            .plan(plan_id)
            .expect("the plan reads")
            .expect("the plan exists");
        assert_eq!(
            record.build,
            BTreeSet::from([PARTICLE_ACCELERATOR]),
            "a new plan starts with the construction parts ticked"
        );
        assert_eq!(
            db.stockpile_plans().expect("the links read"),
            BTreeMap::from([(plan_id, stockpile_id)])
        );
        assert_eq!(
            db.plan_stock(plan_id).expect("the stock reads"),
            PlanStock::Characters(StockScope {
                characters: BTreeSet::from([i64::try_from(MAIN).expect("an id that fits")]),
                places: Places::Only(BTreeSet::from([JITA_4_4])),
            })
        );
        assert_eq!(db.reserving_plans().expect("the plans read"), vec![plan_id]);

        // The click opened the plan on Build; come back and press it again.
        harness
            .state_mut()
            .show_page(eve_means_of_profit::rail::Page::Stockpiles);
        loaded(&mut harness);
        click(&mut harness, "Build what is short");
        let mut store = store(&env);
        assert_eq!(store.plans().expect("the plans list").len(), 1);
        assert_eq!(
            store.stockpile_plans().expect("the links read"),
            BTreeMap::from([(plan_id, stockpile_id)])
        );
    }

    /// The stockpile wants 9 Rifters. Presses Build what is short, links job 501 to the plan on the
    /// Jobs page, and goes back to Build. Returns the Tritanium to buy before and after the link:
    /// a Rifter takes 32,000, so nine take 288,000 and four take 128,000.
    fn link_after_the_plan(env: &Env, place: Place, sources: BTreeSet<Source>) -> (String, String) {
        use eve_means_of_profit::rail::Page;
        add_stockpile(
            env,
            "Amamake builds",
            None,
            1,
            vec![target(RIFTER, 9, None, true)],
            vec![Filter {
                characters: Characters::All,
                place,
                sources,
            }],
            Place::Everywhere,
        );
        let mut harness = start(env);
        loaded(&mut harness);
        click(&mut harness, "Build what is short");
        let plan = harness.state().build_plan().expect("a plan on screen");
        let tritanium = |harness: &Harness<'_, App>| {
            build_ui::row(harness, Card::Buy, "Tritanium")
                .get(1)
                .cloned()
                .unwrap_or_default()
        };
        let before = tritanium(&harness);

        harness.state_mut().show_page(Page::Jobs);
        harness.run_steps(4);
        if !shown(&harness, "Plan of Rifter: None") {
            click(&mut harness, "Finished 1");
        }
        click(&mut harness, "Plan of Rifter: None");
        click(&mut harness, "Amamake builds (short)");
        assert_eq!(
            store(env).job_assignments().expect("the links read"),
            BTreeMap::from([(501, plan)])
        );
        harness.state_mut().show_page(Page::Build);
        harness.run_steps(6);
        assert_eq!(harness.state().build_plan(), Some(plan));
        (before, tritanium(&harness))
    }

    #[test]
    fn a_running_job_the_stockpile_did_not_count_comes_off_the_plan() {
        let env = env();
        let jobs = vec![job(501, RIFTER, 5, JobStatus::Active)];
        save_main_data(&env, NOW, Vec::new(), Vec::new(), jobs);
        let assets = BTreeSet::from([Source::Assets]);
        assert_eq!(
            link_after_the_plan(&env, Place::Everywhere, assets),
            ("288,000".to_owned(), "128,000".to_owned())
        );
    }

    #[test]
    fn a_running_job_the_stockpile_counted_is_not_taken_off_again() {
        let env = env();
        let jobs = vec![job(501, RIFTER, 5, JobStatus::Active)];
        save_main_data(&env, NOW, Vec::new(), Vec::new(), jobs);
        let both = BTreeSet::from([Source::Assets, Source::Jobs]);
        assert_eq!(
            link_after_the_plan(&env, Place::Everywhere, both),
            ("128,000".to_owned(), "128,000".to_owned())
        );
    }

    #[test]
    fn a_delivered_job_already_in_the_hangar_is_not_taken_off_again() {
        // The job was linked to nothing when the stockpile counted its 5 Rifters in the hangar.
        let env = env();
        let mut done = job(501, RIFTER, 5, JobStatus::Delivered);
        done.end = NOW - 7_200;
        done.completed = Some(NOW - 3_600);
        let hangar = vec![asset(1, RIFTER, JITA_4_4, 5)];
        save_main_data(&env, NOW, hangar, Vec::new(), vec![done]);
        let assets = BTreeSet::from([Source::Assets]);
        assert_eq!(
            link_after_the_plan(&env, Place::Everywhere, assets),
            ("128,000".to_owned(), "128,000".to_owned())
        );
    }

    /// Five Rifters delivered in Amamake and now lying at `now_at`, for a stockpile that counts Jita.
    fn delivered_in_amamake(now_at: i64) -> (String, String) {
        let env = env();
        let mut done = job(501, RIFTER, 5, JobStatus::Delivered);
        done.output_location_id = HOME_FORT;
        done.end = NOW - 7_200;
        done.completed = Some(NOW - 3_600);
        let hangar = vec![asset(1, RIFTER, now_at, 5)];
        save_main_data(&env, NOW, hangar, Vec::new(), vec![done]);
        let assets = BTreeSet::from([Source::Assets]);
        link_after_the_plan(&env, Place::Location(JITA_4_4), assets)
    }

    #[test]
    fn a_delivered_job_hauled_to_the_stockpile_is_not_taken_off_again() {
        assert_eq!(
            delivered_in_amamake(JITA_4_4),
            ("128,000".to_owned(), "128,000".to_owned())
        );
    }

    #[test]
    fn a_delivered_job_still_lying_elsewhere_comes_off_the_plan() {
        assert_eq!(
            delivered_in_amamake(HOME_FORT),
            ("288,000".to_owned(), "128,000".to_owned())
        );
    }

    #[test]
    fn what_a_hub_is_short_of_becomes_a_plan_on_build() {
        // The hub sells 14 Rifters a week, wants 7 days of them and lists 5: it is 9 short.
        let env = env();
        save_main(&env);
        let hub_id = hub_with_read(&env, RIFTER, NOW - 240);
        add_stockpile(
            &env,
            "Amamake builds",
            None,
            1,
            vec![target(RIFTER, 0, Some(hub_id), true)],
            vec![place_filter(JITA_4_4)],
            Place::Location(JITA_4_4),
        );
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Build what is short");

        assert!(shown(&harness, "Amamake builds (short)"));
        assert_eq!(build_ui::chip_value(&harness, "Products"), "× 9");
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Rifter"),
            ["Rifter", "Build", "Product", "9"]
        );
        // Nine Rifters take 32,000 Tritanium each, less the units Main holds at Jita.
        let tritanium = build_ui::row(&harness, Card::Buy, "Tritanium");
        assert_eq!(tritanium.get(1).map(String::as_str), Some("288,000"));
        let id = harness.state().build_plan().expect("a plan on screen");
        assert_eq!(
            store(&env).stockpile_plans().expect("the links read").len(),
            1
        );
        assert_eq!(
            store(&env).plan_products(id).expect("the products read"),
            [mop_core::plan::PlanProduct {
                type_id: RIFTER,
                quantity: 9
            }]
        );
    }

    #[test]
    fn the_groups_fold_and_the_typed_columns_sort_by_full_lowest_first() {
        let env = env();
        save_main(&env);
        kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        let rows = harness.query_all_by_label("Kit").count();
        assert!(rows >= 2, "the list row and the setup card name");
        click(&mut harness, "No group");
        assert_eq!(harness.query_all_by_label("Kit").count(), rows - 1);
        click(&mut harness, "No group");
        assert_eq!(harness.query_all_by_label("Kit").count(), rows);
        assert!(top(&harness, "Tritanium") < top(&harness, "Hobgoblin I"));
    }

    /// Adds the other stockpiles the approved pictures show around the picked one.
    fn other_stockpiles(env: &Env, picked: &str) {
        let place = place_filter(HOME_FORT);
        let entries: Vec<(&str, Option<&str>, u32, u32, u64)> = vec![
            ("Amamake builds", Some("Amamake"), 1, TRITANIUM, 1),
            ("Muninn fleet", Some("Amamake"), 10, PYERITE, 5),
            ("Stabber fleet", Some("Amamake"), 5, MEXALLON, 6),
            ("Keepstar fuel", Some("Amamake"), 1, ISOGEN, 7),
            ("Hauling reserve", Some("Jita"), 1, NOCXIUM, 35_000),
            ("Skill injectors", Some("Jita"), 1, MORPHITE, 100),
            ("Boosters", None, 1, HOBGOBLIN_I, 26),
        ];
        for (name, group, multiplier, type_id, units) in entries {
            if name == picked {
                continue;
            }
            if store(env)
                .stockpiles()
                .expect("the stockpiles")
                .iter()
                .any(|stockpile| stockpile.name == name)
            {
                continue;
            }
            add_stockpile(
                env,
                name,
                group,
                multiplier,
                vec![target(type_id, units, None, false)],
                vec![place.clone()],
                Place::Everywhere,
            );
        }
    }

    /// Main's assets for the picture pages, all at Amamake Keepstar.
    fn picture_assets(typed: bool) -> Vec<Asset> {
        if typed {
            vec![
                asset(1, PYERITE, HOME_FORT, 3),
                asset(2, MEXALLON, HOME_FORT, 6),
                asset(3, ISOGEN, HOME_FORT, 7),
                asset(4, NOCXIUM, HOME_FORT, 14_000),
                asset(5, MORPHITE, HOME_FORT, 41),
                asset(6, FULLERIDES, HOME_FORT, 12_000),
                asset(7, HYPER, HOME_FORT, 20),
                asset(8, RAM, HOME_FORT, 850),
                asset(9, HOBGOBLIN_I, HOME_FORT, 26),
                asset(10, HOBGOBLIN_II, HOME_FORT, 10),
            ]
        } else {
            vec![
                asset(1, TRITANIUM, HOME_FORT, 25),
                asset(2, HOBGOBLIN_I, HOME_FORT, 7),
                asset(3, MORPHITE, HOME_FORT, 100),
                asset(4, FULLERIDES, HOME_FORT, 80),
                asset(5, HYPER, HOME_FORT, 50),
                asset(6, RAM, HOME_FORT, 40),
                asset(7, PYERITE, HOME_FORT, 3),
                asset(8, MEXALLON, HOME_FORT, 6),
                asset(9, ISOGEN, HOME_FORT, 7),
                asset(10, NOCXIUM, HOME_FORT, 14_000),
            ]
        }
    }

    fn follow_picture_env() -> Env {
        let env = env();
        save_main_data(
            &env,
            NOW - 240,
            picture_assets(false),
            Vec::new(),
            Vec::new(),
        );
        let hub_id = hub_with_read(&env, RIFTER, NOW - 240);
        add_stockpile(
            &env,
            "Amamake builds",
            Some("Amamake"),
            1,
            vec![
                target(RIFTER, 1, Some(hub_id), true),
                target(HOBGOBLIN_II, 10, None, true),
                target(MORPHITE, 50, None, false),
            ],
            vec![jobs_filter()],
            Place::Everywhere,
        );
        other_stockpiles(&env, "Amamake builds");
        env
    }

    fn typed_picture_env() -> Env {
        let env = env();
        save_main_data(
            &env,
            NOW - 240,
            picture_assets(true),
            Vec::new(),
            Vec::new(),
        );
        add_stockpile(
            &env,
            "Muninn fleet",
            Some("Amamake"),
            10,
            vec![
                target(TRITANIUM, 1_000, None, false),
                target(PYERITE, 1, None, false),
                target(MEXALLON, 1, None, false),
                target(ISOGEN, 1, None, false),
                target(NOCXIUM, 2_000, None, false),
                target(MORPHITE, 5, None, false),
                target(FULLERIDES, 1_000, None, false),
                target(HYPER, 2, None, false),
                target(RAM, 80, None, false),
                target(HOBGOBLIN_I, 2, None, false),
                target(HOBGOBLIN_II, 1, None, false),
            ],
            vec![place_filter(HOME_FORT)],
            Place::Everywhere,
        );
        other_stockpiles(&env, "Muninn fleet");
        env
    }

    #[test]
    fn stockpiles_follow_open_picture() {
        let env = follow_picture_env();
        let mut harness = start_with(&env, all_prices(), vec2(1280.0, 720.0));
        loaded(&mut harness);
        fetch_market(&mut harness);
        click(&mut harness, "Rifter");
        assert!(shown(&harness, "Pyerite"));
        snapshot(&mut harness, "stockpiles_follow_open");
    }

    #[test]
    fn stockpiles_typed_picture() {
        let env = typed_picture_env();
        let mut harness = start_with(&env, all_prices(), vec2(1280.0, 720.0));
        loaded(&mut harness);
        fetch_market(&mut harness);
        click(&mut harness, "Muninn fleet");
        harness.run_steps(4);
        assert!(shown(&harness, "All 11"));
        assert!(shown(&harness, "To buy 6"));
        assert!(shown(&harness, "Low 2"));
        assert!(shown(&harness, "Forge sell 5%"));
        assert!(top(&harness, "Tritanium") < top(&harness, "Pyerite"));
        snapshot(&mut harness, "stockpiles_typed");
    }

    #[test]
    fn stockpiles_target_hover_picture() {
        let env = env();
        save_main_data(&env, NOW - 240, Vec::new(), Vec::new(), Vec::new());
        let hub_id = hub_with_read(&env, RIFTER, NOW - 240);
        add_stockpile(
            &env,
            "Amamake builds",
            Some("Amamake"),
            1,
            vec![target(RIFTER, 1, Some(hub_id), true)],
            vec![jobs_filter()],
            Place::Everywhere,
        );
        other_stockpiles(&env, "Amamake builds");
        let mut harness = start_with(&env, all_prices(), vec2(1280.0, 720.0));
        loaded(&mut harness);
        fetch_market(&mut harness);
        crate::ui::no_images(&mut harness);
        // Prices that arrive late are marked in the table until it is sorted again.
        eve_means_of_profit::table::resort_all(&harness.ctx);
        harness.run_steps(2);
        let receipt = hover(&mut harness, "9");
        assert!(
            receipt.iter().any(|line| line == "Sold/day at Amamake"),
            "{receipt:?}"
        );
        picture(&mut harness, "stockpiles_target_hover");
    }

    #[test]
    fn a_hub_picked_in_the_editor_shows_its_shortfall_before_saving() {
        let env = env();
        save_main_data(&env, NOW - 240, Vec::new(), Vec::new(), Vec::new());
        hub_with_read(&env, TRITANIUM, NOW - 240);
        add_stockpile(
            &env,
            "Kit",
            None,
            1,
            vec![target(TRITANIUM, 60, None, false)],
            vec![jobs_filter()],
            Place::Everywhere,
        );
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Edit");
        assert!(!shown(&harness, "9"));
        click(&mut harness, "Target Tritanium Typed");
        click(&mut harness, "Amamake");
        harness.run_steps(2);
        assert!(shown(&harness, "9"), "14 wanted, 5 listed");
    }

    #[test]
    fn an_opened_row_stays_open_when_the_page_loads_again() {
        let env = follow_picture_env();
        let mut harness = start_with(&env, all_prices(), vec2(1280.0, 720.0));
        loaded(&mut harness);
        click(&mut harness, "Rifter");
        assert!(harness.query_by_label("Pyerite").is_some());
        let loads = harness.state().stockpiles_loads();
        add_stockpile(
            &env,
            "Spare",
            None,
            1,
            Vec::new(),
            Vec::new(),
            Place::Everywhere,
        );
        harness.run_steps(4);
        assert!(harness.state().stockpiles_loads() > loads);
        assert!(harness.query_by_label("Pyerite").is_some());
    }

    #[test]
    fn stockpiles_zoomed_picture() {
        let env = follow_picture_env();
        let mut harness = start_with(&env, all_prices(), vec2(840.0, 509.0));
        loaded(&mut harness);
        fetch_market(&mut harness);
        click(&mut harness, "Rifter");
        for label in ["Update", "Copy multibuy"] {
            let rect = harness.get_by_label(label).rect();
            assert!(rect.right() <= 840.0, "{label} {rect:?}");
        }
        for label in ["Volume", "Not counted"] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.right() <= 792.0 && rect.bottom() <= 509.0,
                "{label} {rect:?}"
            );
        }
        // The digits under the table's faded edge blend a little differently on each system. A changed
        // digit still differs by far more.
        crate::ui::no_images(&mut harness);
        harness.remove_cursor();
        harness.run();
        crate::ui::hide_database_size(&harness);
        crate::ui::settle_images(&mut harness);
        harness.snapshot_options(
            "stockpiles_zoomed",
            &SnapshotOptions::default().threshold(3.0),
        );
    }
}
