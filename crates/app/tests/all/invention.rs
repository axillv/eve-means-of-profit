//! Acceptance tests for the invention numbers of the Parts hovers and the right-click menu: the
//! chance, copies, attempts, fee, cost per copy and the words that say why there are none. The
//! game data is the build 3607705 fixture. Prices come from a fake of Fuzzwork's summary file, the
//! industry data from a saved `industry.json`. The clock is fixed at 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::thread;
    use std::time::Duration;

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use eve_means_of_profit::session::{EveAccess, NoEve, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::industry::TypeId;
    use mop_core::invention::AttemptRule;
    use mop_core::money::{Money, Rate};
    use mop_core::plan::PlanProduct;
    use mop_esi::character_data::{CharacterData, Kind, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::industry::{CostIndices, IndustryData, MarketPrice, save_industry};
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_market::book::PriceRule;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Facility, Fetch, FetchError, Security, import};
    use mop_store::{
        CharacterStanding, DefaultInventor, FacilityCosts, InventionChoice, PlanInventor,
        PlanRecord, Store,
    };
    use rusqlite::Connection;
    use tempfile::TempDir;

    use crate::build_ui::{self, Card, close, open_chip};

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const JITA: u32 = 30_000_142;
    const HEADER: &str =
        "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet";
    const HOBGOBLIN_I: u32 = 2454;
    const HOBGOBLIN_II: u32 = 2456;
    const ATTAINMENT: u32 = 34_202;
    const HAMMERHEAD_II: u32 = 900_002;
    const KESSA: u64 = 90_000_011;
    const TAMO: u64 = 90_000_012;
    const PLAN: &str = "Invention";
    const HINT: &str =
        "Invention skills not set: type them in Settings or read them from a character.";
    /// The contract of the acceptance: the three invention skills, saved at 4.
    const SKILLS: [(u32, u8); 3] = [(11_453, 4), (11_446, 4), (23_121, 4)];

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

    /// The sell side prices of the fake market file, one row per type. The datacores are the
    /// prices the acceptance names.
    fn sell_prices() -> Vec<(u32, &'static str)> {
        vec![
            (HOBGOBLIN_I, "27500.00"),
            (9834, "10450.00"),
            (9848, "39990.00"),
            (11399, "2150.00"),
            (11481, "478.60"),
            (11688, "30900.00"),
            (34, "4.00"),
            (35, "10.00"),
            (37, "50.00"),
            (38, "800.00"),
            (20_418, "50000.00"),
            (20_419, "43750.00"),
            (ATTAINMENT, "1200000.00"),
        ]
    }

    /// The fake of Fuzzwork's summary file of The Forge.
    struct FakeForge {
        lines: Vec<(u32, &'static str)>,
    }

    impl BytesHttp for FakeForge {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            let mut text = format!("{HEADER}\n");
            for (type_id, price) in &self.lines {
                text.push_str(&format!(
                    "10000002|{type_id}|false,{price},{price},{price},0.0,{price},1000000,30,{price},175414\n"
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
                etag: Some("\"1\"".to_owned()),
                last_modified: Some("Mon, 12 Jan 1970 13:46:40 GMT".to_owned()),
                retry_after: None,
                body,
            })
        }
    }

    fn isk(amount: i64) -> Money {
        Money::from_ten_thousandths(amount * 10_000)
    }

    /// The adjusted prices of the costs tests, except Robotics at the acceptance's 14,286.00.
    fn adjusted() -> [(u32, i64); 10] {
        [
            (11_399, 17_000),
            (11_688, 30_000),
            (9834, 10_000),
            (HOBGOBLIN_I, 30_000),
            (9848, 14_286),
            (11_481, 500),
            (34, 4),
            (35, 10),
            (37, 50),
            (38, 800),
        ]
    }

    /// Industry data fetched at the test clock, good for an hour more: Jita with its manufacturing
    /// and invention indices, and the adjusted prices, except those of the types in `without`.
    fn industry(without: &[u32], expires: i64) -> IndustryData {
        let mut systems = BTreeMap::new();
        systems.insert(
            JITA,
            CostIndices {
                manufacturing: Some(Rate::from_ppm(50_000)),
                reaction: Some(Rate::from_ppm(1_400)),
                invention: Some(Rate::from_ppm(1_400)),
                ..CostIndices::default()
            },
        );
        let prices: BTreeMap<u32, MarketPrice> = adjusted()
            .iter()
            .filter(|(type_id, _)| !without.contains(type_id))
            .map(|(type_id, price)| {
                (
                    *type_id,
                    MarketPrice {
                        adjusted: Some(isk(*price)),
                        average: None,
                    },
                )
            })
            .collect();
        IndustryData {
            systems: Some(mop_esi::character_data::Fetched {
                data: systems,
                fetched_at: NOW,
                last_modified: None,
                expires: Some(expires),
            }),
            prices: Some(mop_esi::character_data::Fetched {
                data: prices,
                fetched_at: NOW,
                last_modified: None,
                expires: Some(expires),
            }),
        }
    }

    /// A data folder with the game data installed and the saved facility `NPC Jita`.
    struct Env {
        _dir: TempDir,
        data: PathBuf,
        cache: PathBuf,
        sell: Vec<(u32, &'static str)>,
    }

    /// How a test sets up the folder.
    struct Setup {
        /// The plan's product and quantity.
        product: u32,
        quantity: u64,
        costs: FacilityCosts,
        /// The saved industry data, if any.
        industry: Option<IndustryData>,
        /// Save the invention skills of the acceptance.
        skills: bool,
        /// Remove these types from the fake market file.
        no_sell: Vec<u32>,
        /// Use a fixture with a second T2 item, Hammerhead II, and a plan of both.
        two_items: bool,
    }

    impl Setup {
        fn standard() -> Self {
            Self {
                product: HOBGOBLIN_II,
                quantity: 8,
                costs: FacilityCosts {
                    system: Some(JITA),
                    tax: Some(Rate::from_ppm(2_500)),
                },
                industry: Some(industry(&[], NOW + 3_600)),
                skills: true,
                no_sell: Vec::new(),
                two_items: false,
            }
        }
    }

    /// A copy of the game data fixture with Hammerhead II and its blueprints added, so a plan can
    /// have two T2 items.
    fn two_item_fixture(data: &Path) -> PathBuf {
        let source = data.join("sde-source");
        fs::create_dir_all(&source).expect("the fixture source folder");
        for entry in fs::read_dir(fixture()).expect("the fixture folder") {
            let entry = entry.expect("a fixture file");
            let path = entry.path();
            if path.is_file() {
                fs::copy(&path, source.join(entry.file_name())).expect("the fixture file copies");
            }
        }
        let mut types = fs::OpenOptions::new()
            .append(true)
            .open(source.join("types.jsonl"))
            .expect("types file opens");
        for line in [
            r#"{"_key":900001,"basePrice":250000.0,"graphicID":1099,"groupID":176,"name":{"en":"Hammerhead I Blueprint"},"packagedVolume":0.01,"portionSize":1,"published":true,"volume":0.01}"#,
            r#"{"_key":900002,"basePrice":36184.0,"graphicID":1100,"groupID":100,"isRepackable":true,"mass":3000.0,"metaGroupID":2,"metaLevel":5,"name":{"en":"Hammerhead II"},"packagedVolume":5.0,"portionSize":1,"published":true,"raceID":8,"radius":15.0,"techLevel":2,"volume":5.0}"#,
            r#"{"_key":900003,"basePrice":20000000000.0,"graphicID":1100,"groupID":176,"metaGroupID":2,"name":{"en":"Hammerhead II Blueprint"},"packagedVolume":0.01,"portionSize":1,"published":true,"techLevel":2,"volume":0.01}"#,
        ] {
            writeln!(types, "{line}").expect("the type writes");
        }
        let mut blueprints = fs::OpenOptions::new()
            .append(true)
            .open(source.join("blueprints.jsonl"))
            .expect("blueprints file opens");
        let t1 = r#"{"_key":900001,"activities":{"invention":{"materials":[{"quantity":1,"typeID":20419},{"quantity":1,"typeID":20418}],"products":[{"probability":0.34,"quantity":10,"typeID":900003}],"skills":[{"level":1,"typeID":11453},{"level":1,"typeID":11446},{"level":1,"typeID":23121}]}},"blueprintTypeID":900001,"maxProductionLimit":600}"#;
        let t2 = r#"{"_key":900003,"activities":{"manufacturing":{"materials":[{"quantity":1,"typeID":11399},{"quantity":1,"typeID":11688},{"quantity":1,"typeID":9834},{"quantity":1,"typeID":2454},{"quantity":1,"typeID":9848},{"quantity":1,"typeID":11481}],"products":[{"quantity":1,"typeID":900002}]}},"blueprintTypeID":900003,"maxProductionLimit":10}"#;
        for line in [t1, t2] {
            writeln!(blueprints, "{line}").expect("the blueprint writes");
        }
        source
    }

    fn login_character(id: u64, name: &str) -> Character {
        Character {
            id,
            name: name.to_owned(),
            scopes: std::collections::BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    /// A login with the characters given; its reads answer nothing, and seeded skills carry fresh
    /// read times so the start-up refresh skips them.
    #[derive(Clone)]
    struct FakeEve {
        characters: Vec<Character>,
    }

    impl FakeEve {
        fn new(characters: Vec<Character>) -> Self {
            Self { characters }
        }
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

        fn remove(&mut self, _character_id: u64) -> Result<(), EsiError> {
            Err(EsiError::Cancelled)
        }

        fn keychain_warning(&self) -> Option<String> {
            None
        }

        fn jeve_folder(&self) -> Option<PathBuf> {
            None
        }
    }

    fn seed_skills(store: &mut Store, id: u64, name: &str, levels: &[(u32, u8)]) {
        let skills: BTreeMap<TypeId, u8> = levels.iter().copied().collect();
        store.save_character_skills(id, name, &skills, NOW).unwrap();
        let none: Vec<CharacterStanding> = Vec::new();
        store
            .save_character_standings(id, name, &none, NOW)
            .unwrap();
    }

    fn make_env(setup: &Setup) -> Env {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(data.join("esi")).expect("the data folder");
        let source = if setup.two_items {
            two_item_fixture(&data)
        } else {
            fixture()
        };
        import(&source, &data.join("sde.sqlite")).expect("the fixture imports");
        let mut store = Store::open(&data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let mut settings = store.settings().expect("settings");
        settings.last_sde_check = Some(NOW);
        store.save_settings(&settings).expect("settings saved");
        let facility = store
            .add_facility(
                "NPC Jita",
                &Facility {
                    structure: None,
                    security: Security::High,
                    rigs: Vec::new(),
                },
            )
            .expect("the facility is saved");
        store
            .set_facility_costs(facility, &setup.costs)
            .expect("the costs are saved");
        if setup.skills {
            for (type_id, level) in SKILLS {
                store
                    .set_invention_skill(type_id, level)
                    .expect("the skill is saved");
            }
        }
        let id = store
            .create_plan(
                &PlanRecord {
                    id: 0,
                    name: PLAN.to_owned(),
                    product: setup.product,
                    quantity: setup.quantity,
                    build: std::collections::BTreeSet::new(),
                    me: BTreeMap::new(),
                    manufacturing: Some(facility),
                    reactions: None,
                    price_rule: PriceRule::SellFivePercent,
                    route: None,
                    service: None,
                    packing: mop_core::freight::Packing::TopUp,
                    pasted_stock: String::new(),
                    created_at: NOW,
                    updated_at: NOW,
                },
                NOW,
            )
            .expect("the plan is saved");
        if setup.two_items {
            let products = vec![
                PlanProduct {
                    type_id: HOBGOBLIN_II,
                    quantity: setup.quantity,
                },
                PlanProduct {
                    type_id: HAMMERHEAD_II,
                    quantity: 10,
                },
            ];
            store
                .set_plan_products(id, &products, NOW)
                .expect("the two products are saved");
        }
        drop(store);
        if let Some(data_to_save) = &setup.industry {
            save_industry(&data.join("esi"), data_to_save).expect("industry data saved");
        }
        let mut sell: Vec<(u32, &'static str)> = sell_prices()
            .into_iter()
            .filter(|(type_id, _)| !setup.no_sell.contains(type_id))
            .collect();
        if setup.two_items {
            sell.push((HAMMERHEAD_II, "400000.00"));
        }
        Env {
            _dir: dir,
            data,
            cache,
            sell,
        }
    }

    fn start(env: &Env) -> Harness<'static, App> {
        start_with_eve(env, vec2(3600.0, 800.0), Box::new(NoEve))
    }

    fn start_with_characters(env: &Env, characters: Vec<Character>) -> Harness<'static, App> {
        start_with_eve(env, vec2(3600.0, 800.0), Box::new(FakeEve::new(characters)))
    }

    fn start_with_eve(
        env: &Env,
        size: egui::Vec2,
        eve: Box<dyn EveAccess>,
    ) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve,
            market: Box::new(FakeForge {
                lines: env.sell.clone(),
            }),
        };
        let mut harness = crate::ui::start_app(size, config);
        crate::ui::no_images(&mut harness);
        harness
            .state_mut()
            .show_page(eve_means_of_profit::rail::Page::Build);
        crate::ui::wait_for_app(&mut harness);
        harness
    }

    fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
        harness.query_all_by_label(text).next().is_some()
    }

    /// Runs frames until `done` holds, since the data arrives from the worker thread.
    fn wait_for(
        harness: &mut Harness<'_, App>,
        what: &str,
        mut done: impl FnMut(&mut Harness<'_, App>) -> bool,
    ) {
        for _ in 0..600 {
            harness.run();
            if done(harness) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("{what} never happened");
    }

    /// The Need hover lines of `row`.
    fn need_hover(harness: &mut Harness<'_, App>, row: &str) -> Vec<String> {
        build_ui::hover(harness, Card::Parts, row, "Need")
    }

    /// Opens the plan and waits until the Hobgoblin II hover shows `chance`.
    fn open(harness: &mut Harness<'_, App>, chance: &str) {
        harness.run();
        wait_for(harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II")
        });
        wait_for(harness, "the invention numbers", |harness| {
            need_hover(harness, "Hobgoblin II")
                .iter()
                .any(|line| line == chance)
        });
    }

    /// Opens a plan whose rows have no invention.
    fn open_plain(harness: &mut Harness<'_, App>, row: &str) {
        harness.run();
        wait_for(harness, "the plan rows", |harness| shown(harness, row));
    }

    /// Checks that every text of `expected` is a line of `lines`.
    fn has_all(lines: &[String], expected: &[&str]) {
        for wanted in expected {
            assert!(
                lines.iter().any(|line| line == wanted),
                "{wanted:?} is not in {lines:?}"
            );
        }
    }

    /// Picks `name` in the Decryptor menu of the row.
    fn pick_decryptor(harness: &mut Harness<'_, App>, row: &str, name: &str) {
        build_ui::menu(harness, Card::Parts, row, &["Decryptor", name]);
    }

    /// Ticks or unticks the Invent box of the row's menu.
    fn click_invent(harness: &mut Harness<'_, App>, row: &str) {
        build_ui::menu(harness, Card::Parts, row, &["Invent"]);
    }

    /// The id of the plan the test saves.
    fn plan_id(harness: &mut Harness<'_, App>) -> i64 {
        harness
            .state_mut()
            .shared_mut()
            .store
            .plans()
            .expect("the plans read")
            .first()
            .expect("a saved plan")
            .id
    }

    /// The stored invention choice of `part`, or `None` while it is the default.
    fn saved_choice(harness: &mut Harness<'_, App>, part: u32) -> Option<InventionChoice> {
        let id = plan_id(harness);
        harness
            .state_mut()
            .shared_mut()
            .store
            .plan_invention(id)
            .expect("the invention choices read")
            .get(&part)
            .copied()
    }

    #[test]
    fn a_built_t2_part_shows_its_invention_numbers() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open(&mut harness, "46.47%");
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(
            &lines,
            &[
                "Decryptor",
                "None",
                "Chance",
                "46.47%",
                "Copies",
                "1 × 10 runs",
                "Attempts",
                "3",
                "Fee/attempt",
                "89.00",
                "Cost/copy",
                "201,949.07",
            ],
        );
        assert!(!shown(&harness, HINT));
        assert_eq!(build_ui::chip_value(&harness, "Skills"), "Typed");
    }

    #[test]
    fn the_build_skills_headings_show_their_hover_tooltips() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open(&mut harness, "46.47%");
        open_chip(&mut harness, "Skills");
        let lines = build_ui::hover_text(&mut harness, "Inventor");
        has_line(&lines, "Who makes each item, from their skill levels.");
        let lines = build_ui::hover_text(&mut harness, "Chance");
        has_line(
            &lines,
            "Odds one attempt gives a blueprint copy, from the inventor's skill levels.",
        );
    }

    #[test]
    fn without_saved_skills_the_hint_shows_and_the_chance_counts_them_as_zero() {
        let env = make_env(&Setup {
            skills: false,
            ..Setup::standard()
        });
        let mut harness = start(&env);
        open(&mut harness, "34.00%");
        assert!(!shown(&harness, HINT));
        assert_eq!(build_ui::chip_value(&harness, "Skills"), "Typed");
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(
            &lines,
            &[
                "Chance",
                "34.00%",
                "Copies",
                "1 × 10 runs",
                "Attempts",
                "3",
                "Fee/attempt",
                "89.00",
                "Cost/copy",
                "275,997.06",
            ],
        );
    }

    #[test]
    fn a_fee_that_cannot_be_worked_out_is_shown_with_its_reason() {
        let env = make_env(&Setup {
            costs: FacilityCosts {
                system: None,
                tax: Some(Rate::from_ppm(2_500)),
            },
            ..Setup::standard()
        });
        let mut harness = start(&env);
        open(&mut harness, "46.47%");
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(
            &lines,
            &[
                "Chance",
                "46.47%",
                "Attempts",
                "3",
                "Fee/attempt",
                "0.00",
                "Cost/copy",
                "201,757.53",
                "fee not counted: no system on NPC Jita",
            ],
        );
    }

    #[test]
    fn a_datacore_without_a_price_says_so_instead_of_the_numbers() {
        let env = make_env(&Setup {
            no_sell: vec![20_419],
            ..Setup::standard()
        });
        let mut harness = start(&env);
        open(
            &mut harness,
            "Invention: no price for Datacore - Graviton Physics.",
        );
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(
            &lines,
            &["Invention: no price for Datacore - Graviton Physics."],
        );
        for absent in ["Chance", "Attempts", "Cost/copy", "89.00"] {
            assert!(
                !lines.iter().any(|line| line == absent),
                "{absent:?} is not in {lines:?}"
            );
        }
    }

    #[test]
    fn a_t1_plan_has_no_invention_cells_and_no_hint() {
        let env = make_env(&Setup {
            product: HOBGOBLIN_I,
            ..Setup::standard()
        });
        let mut harness = start(&env);
        open_plain(&mut harness, "Tritanium");
        assert!(!shown(&harness, HINT));
        assert!(!shown(&harness, "Skills"));
        for row in ["Hobgoblin I", "Tritanium"] {
            let lines = need_hover(&mut harness, row);
            for absent in [
                "Invention",
                "Chance",
                "Copies",
                "Attempts",
                "Fee/attempt",
                "Cost/copy",
            ] {
                assert!(
                    !lines.iter().any(|line| line == absent),
                    "{row}: {absent:?} is in {lines:?}"
                );
            }
        }
    }

    #[test]
    fn picking_the_attainment_decryptor_changes_the_row_and_is_saved() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open(&mut harness, "46.47%");
        pick_decryptor(&mut harness, "Hobgoblin II", "Attainment Decryptor");
        wait_for(&mut harness, "the decryptor numbers", |harness| {
            need_hover(harness, "Hobgoblin II")
                .iter()
                .any(|line| line == "83.64%")
        });
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(
            &lines,
            &[
                "Decryptor",
                "Attainment Decryptor",
                "Chance",
                "83.64%",
                "Copies",
                "1 × 14 runs",
                "Attempts",
                "2",
                "Fee/attempt",
                "89.00",
                "Cost/copy",
                "1,546,914.16",
                "ME 1",
            ],
        );
        assert_eq!(build_ui::chip_value(&harness, "Blueprints"), "ME 1");
        assert!(
            harness
                .query_all_by_label_contains("(unsaved)")
                .next()
                .is_none()
        );
        assert_eq!(
            saved_choice(&mut harness, HOBGOBLIN_II),
            Some(InventionChoice {
                invent: true,
                decryptor: Some(ATTAINMENT),
            })
        );

        // A second app on the same data folder shows the same choice and numbers.
        let mut second = start(&env);
        open(&mut second, "83.64%");
        let lines = need_hover(&mut second, "Hobgoblin II");
        has_all(&lines, &["Attainment Decryptor", "Chance", "83.64%"]);
        let id = plan_id(&mut second);
        assert_eq!(
            second
                .state_mut()
                .shared_mut()
                .store
                .plan_invention(id)
                .expect("the invention choices read")
                .get(&HOBGOBLIN_II)
                .copied(),
            Some(InventionChoice {
                invent: true,
                decryptor: Some(ATTAINMENT),
            })
        );
    }

    #[test]
    fn unticking_invent_stores_not_invented_and_clears_the_decryptor() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open(&mut harness, "46.47%");
        pick_decryptor(&mut harness, "Hobgoblin II", "Attainment Decryptor");
        wait_for(&mut harness, "the decryptor numbers", |harness| {
            need_hover(harness, "Hobgoblin II")
                .iter()
                .any(|line| line == "83.64%")
        });

        click_invent(&mut harness, "Hobgoblin II");
        wait_for(&mut harness, "the not invented lines", |harness| {
            need_hover(harness, "Hobgoblin II")
                .iter()
                .any(|line| line == "Not needed")
        });
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(&lines, &["Invention", "Not needed"]);
        for absent in ["Chance", "Attempts", "83.64%", "1,546,914.16"] {
            assert!(
                !lines.iter().any(|line| line == absent),
                "{absent:?} is in {lines:?}"
            );
        }
        assert_eq!(build_ui::chip_value(&harness, "Blueprints"), "ME 2");
        assert_eq!(
            saved_choice(&mut harness, HOBGOBLIN_II),
            Some(InventionChoice {
                invent: false,
                decryptor: None,
            })
        );

        click_invent(&mut harness, "Hobgoblin II");
        wait_for(&mut harness, "the default numbers", |harness| {
            need_hover(harness, "Hobgoblin II")
                .iter()
                .any(|line| line == "46.47%")
        });
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(&lines, &["Decryptor", "None", "Chance", "46.47%"]);
        assert_eq!(saved_choice(&mut harness, HOBGOBLIN_II), None);
    }

    #[test]
    fn the_attempt_rule_changes_the_attempts() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open(&mut harness, "46.47%");
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(&lines, &["Attempts", "3", "Cost/copy", "201,949.07"]);

        harness
            .state_mut()
            .shared_mut()
            .store
            .set_attempt_rule(AttemptRule::Confidence(Rate::from_ppm(900_000)))
            .expect("the attempts rule saves");
        wait_for(&mut harness, "the 90% numbers", |harness| {
            need_hover(harness, "Hobgoblin II")
                .iter()
                .any(|line| line == "4")
        });
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(&lines, &["Attempts", "4", "Cost/copy", "201,949.07"]);
    }

    #[test]
    fn a_refused_invention_save_says_why_and_keeps_the_numbers() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open(&mut harness, "46.47%");
        let id = plan_id(&mut harness);
        Connection::open(env.data.join("user.sqlite"))
            .expect("the database opens")
            .execute_batch(
                "CREATE TRIGGER refuse_invention BEFORE INSERT ON plan_invention \
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .expect("the trigger is made");
        harness.run();

        click_invent(&mut harness, "Hobgoblin II");
        wait_for(&mut harness, "the save error", |harness| {
            harness
                .query_all_by_label_contains("Could not save the plan")
                .next()
                .is_some()
        });
        let lines = need_hover(&mut harness, "Hobgoblin II");
        has_all(&lines, &["Chance", "46.47%", "Copies", "1 × 10 runs"]);
        assert_eq!(build_ui::chip_value(&harness, "Blueprints"), "ME 2");
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan_invention(id)
                .expect("the invention choices read"),
            BTreeMap::new()
        );
    }
    const SKILLS_444: [(u32, u8); 3] = [(11_453, 4), (11_446, 4), (23_121, 4)];
    const SKILLS_000: [(u32, u8); 3] = [(11_453, 0), (11_446, 0), (23_121, 0)];

    fn two_items_setup() -> Setup {
        Setup {
            quantity: 10,
            two_items: true,
            ..Setup::standard()
        }
    }

    /// The product's Make hover, the side build or buy compares with the market, when `character`
    /// invents and has trained `levels`.
    fn make_hover_invented_by(
        character: u64,
        name: &str,
        levels: &[(u32, u8)],
        chance: &str,
    ) -> Vec<String> {
        // Ten copies, so the chance changes the attempts and with them the cost per unit.
        let env = make_env(&Setup {
            quantity: 100,
            ..two_items_setup()
        });
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, character, name, levels);
            let id = store.plans().expect("the plans")[0].id;
            store
                .set_plan_inventor(id, HOBGOBLIN_II, Some(PlanInventor::Character(character)))
                .expect("the inventor saves");
        }
        let mut harness = start_with_characters(&env, vec![login_character(character, name)]);
        open(&mut harness, chance);
        build_ui::hover(&mut harness, Card::Parts, "Hobgoblin II", "Make")
    }

    #[test]
    fn build_or_buy_counts_the_invention_at_the_inventors_own_skills() {
        // An attempt costs 93,839.00 ISK. At skills 4/4/4 the chance is 46.47% and 100 units take
        // 22 attempts: 2,064,458.00 ISK, so 20,644.58 a unit on top of 111,468.60 materials and
        // 9,415.20 job cost.
        let trained = make_hover_invented_by(TAMO, "Tamo Rhul", &SKILLS_444, "46.47%");
        has_all(
            &trained,
            &[
                "Invention/unit",
                "20,644.58",
                "Build/unit",
                "141,528.38",
                "Attempts",
                "22",
            ],
        );
        // At skills 0/0/0 the chance is 34.00% and the same 100 units take 30 attempts.
        let untrained = make_hover_invented_by(KESSA, "Kessa Dorn", &SKILLS_000, "34.00%");
        has_all(
            &untrained,
            &[
                "Invention/unit",
                "28,151.70",
                "Build/unit",
                "149,035.50",
                "Attempts",
                "30",
            ],
        );
    }

    /// Waits for the plan's rows and for the Skills chip to have a value other than empty.
    fn wait_for_skills(harness: &mut Harness<'_, App>, value: &str) {
        wait_for(harness, "the Skills chip", |harness| {
            build_ui::chip_value(harness, "Skills") == value
        });
    }

    /// A receipt line is present in `lines`.
    fn has_line(lines: &[String], wanted: &str) {
        assert!(
            lines.iter().any(|line| line == wanted),
            "{wanted:?} is not in {lines:?}"
        );
    }

    #[test]
    fn two_t2_items_use_their_own_inventors_and_show_their_chances_and_attempts() {
        let env = make_env(&two_items_setup());
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, TAMO, "Tamo Rhul", &SKILLS_444);
            seed_skills(&mut store, KESSA, "Kessa Dorn", &SKILLS_000);
            let id = store.plans().expect("the plans")[0].id;
            store
                .set_plan_inventor(id, HOBGOBLIN_II, Some(PlanInventor::Character(TAMO)))
                .expect("the first inventor saves");
            store
                .set_plan_inventor(id, HAMMERHEAD_II, Some(PlanInventor::Character(KESSA)))
                .expect("the second inventor saves");
        }
        let mut harness = start_with_characters(
            &env,
            vec![
                login_character(KESSA, "Kessa Dorn"),
                login_character(TAMO, "Tamo Rhul"),
            ],
        );
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II") && shown(harness, "Hammerhead II")
        });
        wait_for_skills(&mut harness, "Mixed");

        let hobgoblin = need_hover(&mut harness, "Hobgoblin II");
        has_all(
            &hobgoblin,
            &[
                "Chance",
                "46.47%",
                "Attempts",
                "3",
                "Cost/copy",
                "201,949.07",
            ],
        );
        let hammerhead = need_hover(&mut harness, "Hammerhead II");
        has_all(
            &hammerhead,
            &[
                "Chance",
                "34.00%",
                "Attempts",
                "3",
                "Cost/copy",
                "275,997.06",
            ],
        );

        open_chip(&mut harness, "Skills");
        assert!(shown(&harness, "T2 items"));
        assert!(shown(&harness, "Inventor"));
        assert!(shown(&harness, "Chance"));
        assert!(shown(&harness, "Hobgoblin II ×10"));
        assert!(shown(&harness, "Hammerhead II ×10"));
        assert!(shown(&harness, "46.47%"));
        assert!(shown(&harness, "34.00%"));
        assert!(shown(&harness, "Inventor Hobgoblin II Tamo Rhul"));
        assert!(shown(&harness, "Inventor Hammerhead II Kessa Dorn"));
    }

    #[test]
    fn hovering_a_chance_shows_the_inventor_source_and_skill_levels_receipt() {
        let env = make_env(&two_items_setup());
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, TAMO, "Tamo Rhul", &SKILLS_444);
            seed_skills(&mut store, KESSA, "Kessa Dorn", &SKILLS_000);
            let id = store.plans().expect("the plans")[0].id;
            store
                .set_plan_inventor(id, HOBGOBLIN_II, Some(PlanInventor::Character(KESSA)))
                .expect("the first inventor saves");
        }
        let mut harness = start_with_characters(
            &env,
            vec![
                login_character(KESSA, "Kessa Dorn"),
                login_character(TAMO, "Tamo Rhul"),
            ],
        );
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II") && shown(harness, "Hammerhead II")
        });
        wait_for_skills(&mut harness, "Mixed");
        open_chip(&mut harness, "Skills");

        let lines = build_ui::hover_text(&mut harness, "34.00%");
        for wanted in [
            "Hobgoblin II ×10",
            "34.00%",
            "Chance per attempt",
            "Inventor",
            "Kessa Dorn",
            "Source",
            "Item choice",
            "Electronic Engineering",
            "Graviton Physics",
            "Gallente Encryption Methods",
            "0",
        ] {
            has_line(&lines, wanted);
        }
        assert!(shown(&harness, "46.47%"));
    }

    #[test]
    fn changing_one_items_inventor_updates_only_that_item() {
        let env = make_env(&two_items_setup());
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, TAMO, "Tamo Rhul", &SKILLS_444);
            seed_skills(&mut store, KESSA, "Kessa Dorn", &SKILLS_000);
            let id = store.plans().expect("the plans")[0].id;
            store
                .set_plan_inventor(id, HOBGOBLIN_II, Some(PlanInventor::Character(TAMO)))
                .expect("the first inventor saves");
            store
                .set_plan_inventor(id, HAMMERHEAD_II, Some(PlanInventor::Character(KESSA)))
                .expect("the second inventor saves");
        }
        let mut harness = start_with_characters(
            &env,
            vec![
                login_character(KESSA, "Kessa Dorn"),
                login_character(TAMO, "Tamo Rhul"),
            ],
        );
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II") && shown(harness, "Hammerhead II")
        });
        wait_for_skills(&mut harness, "Mixed");
        open_chip(&mut harness, "Skills");

        crate::ui::pick(&mut harness, "Inventor Hammerhead II", "Tamo Rhul");
        wait_for(&mut harness, "the changed field", |harness| {
            shown(harness, "Inventor Hammerhead II Tamo Rhul")
        });
        wait_for(&mut harness, "one chance now", |harness| {
            !shown(harness, "34.00%")
        });
        assert!(shown(&harness, "Inventor Hobgoblin II Tamo Rhul"));
        assert!(shown(&harness, "46.47%"));
        assert_eq!(build_ui::chip_value(&harness, "Skills"), "Tamo Rhul");
        let id = plan_id(&mut harness);
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan_inventors(id)
                .expect("the plan inventors read"),
            BTreeMap::from([
                (HOBGOBLIN_II, PlanInventor::Character(TAMO)),
                (HAMMERHEAD_II, PlanInventor::Character(TAMO)),
            ])
        );
        let hammerhead = need_hover(&mut harness, "Hammerhead II");
        has_all(
            &hammerhead,
            &[
                "Chance",
                "46.47%",
                "Attempts",
                "3",
                "Cost/copy",
                "201,949.07",
            ],
        );
    }

    #[test]
    fn the_picker_offers_best_skilled_the_current_default_and_named_characters() {
        let env = make_env(&two_items_setup());
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, TAMO, "Tamo Rhul", &SKILLS_444);
            seed_skills(&mut store, KESSA, "Kessa Dorn", &SKILLS_000);
            store
                .set_default_inventor(DefaultInventor::Character(KESSA))
                .expect("the default saves");
        }
        let mut harness = start_with_characters(
            &env,
            vec![
                login_character(KESSA, "Kessa Dorn"),
                login_character(TAMO, "Tamo Rhul"),
            ],
        );
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II") && shown(harness, "Hammerhead II")
        });
        wait_for_skills(&mut harness, "Kessa Dorn");
        open_chip(&mut harness, "Skills");
        crate::ui::click(&mut harness, "Inventor Hobgoblin II Kessa Dorn");
        assert!(shown(&harness, "Best skilled"));
        assert!(shown(&harness, "Default inventor"));
        assert!(shown(&harness, "Kessa Dorn"));
        assert!(shown(&harness, "Tamo Rhul"));
        crate::ui::click(&mut harness, "Tamo Rhul");
        wait_for(&mut harness, "the named row", |harness| {
            shown(harness, "Inventor Hobgoblin II Tamo Rhul")
        });
        // Choosing Default inventor clears the item row and follows the app default.
        crate::ui::click(&mut harness, "Inventor Hobgoblin II Tamo Rhul");
        crate::ui::click(&mut harness, "Default inventor");
        wait_for(&mut harness, "the default fills in", |harness| {
            shown(harness, "Inventor Hobgoblin II Kessa Dorn")
        });
        let id = plan_id(&mut harness);
        assert!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan_inventors(id)
                .expect("the plan inventors read")
                .is_empty()
        );
    }

    #[test]
    fn best_skilled_named_default_and_item_choice_pick_the_right_inventor() {
        let env = make_env(&Setup {
            quantity: 10,
            ..Setup::standard()
        });
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, TAMO, "Tamo Rhul", &SKILLS_444);
            seed_skills(&mut store, KESSA, "Kessa Dorn", &SKILLS_000);
        }
        let mut harness = start_with_characters(
            &env,
            vec![
                login_character(KESSA, "Kessa Dorn"),
                login_character(TAMO, "Tamo Rhul"),
            ],
        );
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II")
        });
        wait_for_skills(&mut harness, "Tamo Rhul");

        open_chip(&mut harness, "Skills");
        let lines = build_ui::hover_text(&mut harness, "46.47%");
        for wanted in [
            "Hobgoblin II ×10",
            "46.47%",
            "Chance per attempt",
            "Inventor",
            "Tamo Rhul",
            "Source",
            "Best skilled",
            "Electronic Engineering",
            "Graviton Physics",
            "Gallente Encryption Methods",
            "4",
        ] {
            has_line(&lines, wanted);
        }
        close(&mut harness);

        let id = plan_id(&mut harness);
        {
            let shared = harness.state_mut().shared_mut();
            shared
                .store
                .set_default_inventor(DefaultInventor::Character(KESSA))
                .expect("the default saves");
        }
        harness.run();
        wait_for_skills(&mut harness, "Kessa Dorn");
        open_chip(&mut harness, "Skills");
        let lines = build_ui::hover_text(&mut harness, "34.00%");
        for wanted in [
            "Kessa Dorn",
            "Source",
            "Default inventor",
            "Electronic Engineering",
            "0",
        ] {
            has_line(&lines, wanted);
        }
        close(&mut harness);

        {
            let shared = harness.state_mut().shared_mut();
            shared
                .store
                .set_plan_inventor(id, HOBGOBLIN_II, Some(PlanInventor::Character(TAMO)))
                .expect("the item row saves");
        }
        harness.run();
        wait_for_skills(&mut harness, "Tamo Rhul");
        open_chip(&mut harness, "Skills");
        let lines = build_ui::hover_text(&mut harness, "46.47%");
        for wanted in ["Tamo Rhul", "Source", "Item choice", "4"] {
            has_line(&lines, wanted);
        }
        close(&mut harness);

        {
            let shared = harness.state_mut().shared_mut();
            shared
                .store
                .set_plan_inventor(id, HOBGOBLIN_II, Some(PlanInventor::BestSkilled))
                .expect("the best skilled row saves");
        }
        harness.run();
        wait_for_skills(&mut harness, "Tamo Rhul");
        open_chip(&mut harness, "Skills");
        let lines = build_ui::hover_text(&mut harness, "46.47%");
        for wanted in ["Tamo Rhul", "Source", "Best skilled", "4"] {
            has_line(&lines, wanted);
        }
    }

    #[test]
    fn no_characters_and_missing_characters_fall_back_to_the_typed_skills() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open(&mut harness, "46.47%");
        wait_for_skills(&mut harness, "Typed");
        open_chip(&mut harness, "Skills");
        assert!(shown(&harness, "Inventor Hobgoblin II Typed"));
        let lines = build_ui::hover_text(&mut harness, "46.47%");
        for wanted in [
            "Hobgoblin II ×8",
            "46.47%",
            "Chance per attempt",
            "Inventor",
            "Typed",
            "Source",
            "Typed",
            "Electronic Engineering",
            "Graviton Physics",
            "Gallente Encryption Methods",
            "4",
        ] {
            has_line(&lines, wanted);
        }
    }

    #[test]
    fn a_removed_character_keeps_its_stored_skills_and_shows_not_logged_in() {
        let env = make_env(&Setup::standard());
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, TAMO, "Tamo Rhul", &SKILLS_000);
            store
                .set_default_inventor(DefaultInventor::Character(TAMO))
                .expect("the default saves");
        }
        let mut harness = start_with_characters(&env, vec![login_character(KESSA, "Kessa Dorn")]);
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II")
        });
        wait_for_skills(&mut harness, "Tamo Rhul");
        open_chip(&mut harness, "Skills");
        let lines = build_ui::hover_text(&mut harness, "34.00%");
        for wanted in ["Inventor", "Tamo Rhul", "Source", "Default inventor", "0"] {
            has_line(&lines, wanted);
        }
        crate::ui::click(&mut harness, "Inventor Hobgoblin II Tamo Rhul");
        assert!(shown(&harness, "Tamo Rhul (not logged in)"));
    }

    #[test]
    fn changing_a_characters_skills_updates_every_plan_without_rewriting_it() {
        let env = make_env(&Setup::standard());
        let before_updated;
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, KESSA, "Kessa Dorn", &SKILLS_000);
            store
                .set_default_inventor(DefaultInventor::Character(KESSA))
                .expect("the default saves");
            let id = store.plans().expect("the plans")[0].id;
            store.duplicate_plan(id, NOW).expect("the plan copies");
            before_updated = store
                .plan(id)
                .expect("the plan reads")
                .expect("the plan exists")
                .updated_at;
        }
        let mut harness = start_with_characters(&env, vec![login_character(KESSA, "Kessa Dorn")]);
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II")
        });
        wait_for_skills(&mut harness, "Kessa Dorn");
        open_chip(&mut harness, "Skills");
        assert!(shown(&harness, "34.00%"));
        close(&mut harness);

        {
            let shared = harness.state_mut().shared_mut();
            seed_skills(&mut shared.store, KESSA, "Kessa Dorn", &SKILLS_444);
        }
        wait_for(&mut harness, "the new chance", |harness| {
            build_ui::chip_value(harness, "Skills") == "Kessa Dorn"
                && need_hover(harness, "Hobgoblin II")
                    .iter()
                    .any(|line| line == "46.47%")
        });
        let id = plan_id(&mut harness);
        let record = harness
            .state_mut()
            .shared_mut()
            .store
            .plan(id)
            .expect("the plan reads")
            .expect("the plan exists");
        assert_eq!(record.updated_at, before_updated);
        assert!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan_inventors(id)
                .expect("the plan inventors read")
                .is_empty()
        );

        build_ui::open_plan(&mut harness, "Invention (copy)");
        harness.run();
        wait_for(&mut harness, "the copy rows", |harness| {
            shown(harness, "Hobgoblin II")
        });
        wait_for(&mut harness, "the copy's new chance", |harness| {
            need_hover(harness, "Hobgoblin II")
                .iter()
                .any(|line| line == "46.47%")
        });
    }

    #[test]
    fn copying_a_plan_keeps_its_item_inventors() {
        let env = make_env(&two_items_setup());
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, TAMO, "Tamo Rhul", &SKILLS_444);
            seed_skills(&mut store, KESSA, "Kessa Dorn", &SKILLS_000);
            let id = store.plans().expect("the plans")[0].id;
            store
                .set_plan_inventor(id, HOBGOBLIN_II, Some(PlanInventor::Character(TAMO)))
                .expect("the first inventor saves");
            store
                .set_plan_inventor(id, HAMMERHEAD_II, Some(PlanInventor::Character(KESSA)))
                .expect("the second inventor saves");
        }
        let mut harness = start_with_characters(
            &env,
            vec![
                login_character(KESSA, "Kessa Dorn"),
                login_character(TAMO, "Tamo Rhul"),
            ],
        );
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II") && shown(harness, "Hammerhead II")
        });
        wait_for_skills(&mut harness, "Mixed");
        let original = plan_id(&mut harness);
        open_chip(&mut harness, "Plans");
        build_ui::click(&mut harness, "Duplicate");
        wait_for(&mut harness, "the copy", |harness| {
            shown(harness, "Invention (copy)")
        });
        let copy = harness.state().build_plan().expect("a plan is shown");
        assert_ne!(copy, original);
        let expected = BTreeMap::from([
            (HOBGOBLIN_II, PlanInventor::Character(TAMO)),
            (HAMMERHEAD_II, PlanInventor::Character(KESSA)),
        ]);
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan_inventors(copy)
                .expect("the copy's inventors read"),
            expected
        );
        wait_for_skills(&mut harness, "Mixed");
        open_chip(&mut harness, "Skills");
        assert!(shown(&harness, "Inventor Hobgoblin II Tamo Rhul"));
        assert!(shown(&harness, "Inventor Hammerhead II Kessa Dorn"));

        // Changing the copy leaves the original plan's rows alone.
        crate::ui::click(&mut harness, "Inventor Hammerhead II Kessa Dorn");
        crate::ui::click(&mut harness, "Best skilled");
        wait_for(&mut harness, "the copy's new row", |harness| {
            shown(harness, "Inventor Hammerhead II Tamo Rhul")
                && build_ui::chip_value(harness, "Skills") == "Tamo Rhul"
        });
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan_inventors(copy)
                .expect("the copy's inventors read"),
            BTreeMap::from([
                (HOBGOBLIN_II, PlanInventor::Character(TAMO)),
                (HAMMERHEAD_II, PlanInventor::BestSkilled),
            ])
        );
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan_inventors(original)
                .expect("the original's inventors read"),
            expected
        );
    }

    #[test]
    fn the_two_item_skills_picture_is_taken_for_the_owner() {
        let env = make_env(&two_items_setup());
        {
            let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store;
            seed_skills(&mut store, TAMO, "Tamo Rhul", &SKILLS_444);
            seed_skills(&mut store, KESSA, "Kessa Dorn", &SKILLS_000);
            let id = store.plans().expect("the plans")[0].id;
            store
                .set_plan_inventor(id, HOBGOBLIN_II, Some(PlanInventor::Character(TAMO)))
                .expect("the first inventor saves");
            store
                .set_plan_inventor(id, HAMMERHEAD_II, Some(PlanInventor::Character(KESSA)))
                .expect("the second inventor saves");
        }
        let mut harness = start_with_eve(
            &env,
            vec2(1280.0, 720.0),
            Box::new(FakeEve::new(vec![
                login_character(KESSA, "Kessa Dorn"),
                login_character(TAMO, "Tamo Rhul"),
            ])),
        );
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II") && shown(harness, "Hammerhead II")
        });
        wait_for_skills(&mut harness, "Mixed");
        open_chip(&mut harness, "Skills");
        crate::ui::snapshot(&mut harness, "build-skills");

        let lines = build_ui::hover_text(&mut harness, "34.00%");
        for wanted in [
            "Hammerhead II ×10",
            "34.00%",
            "Chance per attempt",
            "Inventor",
            "Kessa Dorn",
            "Source",
            "Item choice",
            "Electronic Engineering",
            "Graviton Physics",
            "Gallente Encryption Methods",
        ] {
            has_line(&lines, wanted);
        }
        crate::ui::picture(&mut harness, "build-skills-chance");
    }
}
