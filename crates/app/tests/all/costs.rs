//! Acceptance tests for the job cost, the make-or-buy numbers and the EVE industry data the
//! Build page loads and refreshes. The game data is the build 3607705 fixture. Prices come from
//! a fake of Fuzzwork's summary file, the industry data from a saved `industry.json` or a fake
//! `EveAccess`. The clock is fixed at 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::Duration;

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use eve_means_of_profit::session::eve::save_fetched;
    use eve_means_of_profit::session::{EveAccess, NoEve, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::money::{Money, Rate};
    use mop_esi::character_data::{CharacterData, Fetched, Kind, Refreshed};
    use mop_esi::characters::Character;
    use mop_esi::error::EsiError;
    use mop_esi::industry::{
        CostIndices, IndustryData, IndustryKind, MarketPrice, load_industry, save_industry,
    };
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_market::book::PriceRule;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Facility, Fetch, FetchError, Security, import};
    use mop_store::{FacilityCosts, PlanRecord, Store};
    use tempfile::TempDir;

    use crate::build_ui::{self, Card};

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const JITA: u32 = 30_000_142;
    const HEADER: &str =
        "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet";
    const HOBGOBLIN_II: u32 = 2456;
    const RAM_ROBOTICS: u32 = 11_481;
    const MEXALLON: u32 = 36;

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

    /// The sell side prices of the fake market file, one row per type.
    const SELL_PRICES: [(u32, &str); 10] = [
        (2454, "27500.00"),
        (9834, "10450.00"),
        (9848, "39990.00"),
        (11399, "2150.00"),
        (11481, "478.60"),
        (11688, "30900.00"),
        (34, "4.00"),
        (35, "10.00"),
        (37, "50.00"),
        (38, "800.00"),
    ];

    /// The fake of Fuzzwork's summary file of The Forge, with `more` prices of a test's own, each
    /// in place of the usual one of its type.
    struct FakeForge {
        more: Vec<(u32, &'static str)>,
    }

    impl BytesHttp for FakeForge {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            let mut text = format!("{HEADER}\n");
            let usual = SELL_PRICES
                .into_iter()
                .filter(|(type_id, _)| self.more.iter().all(|(other, _)| other != type_id));
            for (type_id, price) in usual.chain(self.more.iter().copied()) {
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

    /// The adjusted prices of the spec, as the fake industry answers hold them.
    const ADJUSTED: [(u32, i64); 10] = [
        (11399, 17_000),
        (11688, 30_000),
        (9834, 10_000),
        (2454, 30_000),
        (9848, 40_000),
        (11481, 500),
        (34, 4),
        (35, 10),
        (37, 50),
        (38, 800),
    ];

    /// Industry data fetched at the test clock, good for an hour more: Jita with its manufacturing
    /// and reaction indices, and the adjusted prices, except those of the types in `without`.
    fn industry(without: &[u32], expires: i64) -> IndustryData {
        let mut systems = BTreeMap::new();
        systems.insert(
            JITA,
            CostIndices {
                manufacturing: Some(Rate::from_ppm(50_000)),
                reaction: Some(Rate::from_ppm(1_400)),
                ..CostIndices::default()
            },
        );
        let prices: BTreeMap<u32, MarketPrice> = ADJUSTED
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
            systems: Some(Fetched {
                data: systems,
                fetched_at: NOW,
                last_modified: None,
                expires: Some(expires),
            }),
            prices: Some(Fetched {
                data: prices,
                fetched_at: NOW,
                last_modified: None,
                expires: Some(expires),
            }),
        }
    }

    /// A data folder with the game data installed, the facility `Raitaru Jita`, and the plan.
    struct Env {
        _dir: TempDir,
        data: PathBuf,
        cache: PathBuf,
    }

    /// How a test sets up the folder.
    struct Setup {
        costs: FacilityCosts,
        /// Plan Manufacturing: the saved facility, or the built-in NPC station.
        saved_facility: bool,
        /// The saved industry data, if any.
        industry: Option<IndustryData>,
        /// The parts the plan builds.
        build: std::collections::BTreeSet<u32>,
        /// What the plan makes, and how many.
        product: u32,
        quantity: u64,
    }

    impl Setup {
        fn standard() -> Self {
            Self {
                costs: FacilityCosts {
                    system: Some(JITA),
                    tax: Some(Rate::from_ppm(10_000)),
                },
                saved_facility: true,
                industry: Some(industry(&[], NOW + 3_600)),
                build: std::collections::BTreeSet::new(),
                product: HOBGOBLIN_II,
                quantity: 10,
            }
        }
    }

    fn make_env(setup: &Setup) -> Env {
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
        let facility = store
            .add_facility(
                "Raitaru Jita",
                &Facility {
                    structure: Some(35825),
                    security: Security::High,
                    rigs: Vec::new(),
                },
            )
            .expect("the facility is saved");
        store
            .set_facility_costs(facility, &setup.costs)
            .expect("the costs are saved");
        store
            .create_plan(
                &PlanRecord {
                    id: 0,
                    name: "Costs".to_owned(),
                    product: setup.product,
                    quantity: setup.quantity,
                    build: setup.build.clone(),
                    me: BTreeMap::new(),
                    manufacturing: setup.saved_facility.then_some(facility),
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
        drop(store);
        if let Some(data_to_save) = &setup.industry {
            save_industry(&data.join("esi"), data_to_save).expect("industry data saved");
        }
        Env {
            _dir: dir,
            data,
            cache,
        }
    }

    fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
        state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the fake `EveAccess` does when the app asks for industry data.
    struct IndustryState {
        /// The kinds asked for, in order.
        calls: Vec<IndustryKind>,
        /// Requests block until this is false.
        hold: bool,
        /// The error every request answers instead of data.
        fault: Option<EsiError>,
        /// The data a request fetches.
        answer: IndustryData,
        /// Where fetched data is saved.
        dir: PathBuf,
    }

    /// A login-less `EveAccess` whose industry answers come from the test.
    struct FakeEve {
        state: Arc<Mutex<IndustryState>>,
    }

    impl EveAccess for FakeEve {
        fn characters(&self) -> Vec<Character> {
            NoEve.characters()
        }

        fn begin_login(&mut self) -> Result<PendingLogin, String> {
            NoEve.begin_login()
        }

        fn finish_login(&mut self, code: &str) -> Result<Character, EsiError> {
            NoEve.finish_login(code)
        }

        fn refresh_all(
            &mut self,
            _data: &mut CharacterData,
            _now: i64,
        ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
            Vec::new()
        }

        fn refresh_industry(
            &mut self,
            data: &mut IndustryData,
            kind: IndustryKind,
            _now: i64,
        ) -> Result<Refreshed, EsiError> {
            loop {
                if !lock(&self.state).hold {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            let mut state = lock(&self.state);
            state.calls.push(kind);
            if let Some(EsiError::RateLimited {
                retry_after_seconds,
            }) = &state.fault
            {
                return Err(EsiError::RateLimited {
                    retry_after_seconds: *retry_after_seconds,
                });
            }
            match kind {
                IndustryKind::Systems => data.systems.clone_from(&state.answer.systems),
                IndustryKind::Prices => data.prices.clone_from(&state.answer.prices),
            }
            // Saved the way the live method saves.
            save_fetched(&state.dir, data, kind)?;
            Ok(Refreshed::Fetched)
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

    fn fake_state(env: &Env) -> Arc<Mutex<IndustryState>> {
        Arc::new(Mutex::new(IndustryState {
            calls: Vec::new(),
            hold: false,
            fault: None,
            answer: industry(&[], NOW + 3_600),
            dir: env.data.join("esi"),
        }))
    }

    fn start(env: &Env) -> Harness<'static, App> {
        start_with(env, Box::new(NoEve), vec2(3600.0, 800.0))
    }

    fn start_with(env: &Env, eve: Box<dyn EveAccess>, size: egui::Vec2) -> Harness<'static, App> {
        let mut harness = start_unread(env, eve, size);
        crate::ui::wait_for_app(&mut harness);
        harness
    }

    /// The app on the Build page before what the page asked for is read, for a test that holds
    /// that read back.
    fn start_unread(env: &Env, eve: Box<dyn EveAccess>, size: egui::Vec2) -> Harness<'static, App> {
        start_priced(env, eve, size, Vec::new())
    }

    /// As [`start_unread`], with the market holding `more` prices of the test's own.
    fn start_priced(
        env: &Env,
        eve: Box<dyn EveAccess>,
        size: egui::Vec2,
        more: Vec<(u32, &'static str)>,
    ) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve,
            market: Box::new(FakeForge { more }),
        };
        let mut harness = crate::ui::start_app(size, config);
        crate::ui::no_images(&mut harness);
        harness
            .state_mut()
            .show_page(eve_means_of_profit::rail::Page::Build);
        harness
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

    fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
        harness.query_all_by_label(text).next().is_some()
    }

    fn shown_containing(harness: &Harness<'_, App>, text: &str) -> bool {
        harness.query_all_by_label_contains(text).next().is_some()
    }

    fn footer_value(harness: &Harness<'_, App>, label: &str) -> Option<String> {
        build_ui::beside(harness, label).into_iter().next()
    }

    fn job_cost(harness: &Harness<'_, App>) -> Option<String> {
        footer_value(harness, "Job cost")
    }

    fn open(harness: &mut Harness<'_, App>) {
        harness.run();
        wait_for(harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II")
        });
    }

    fn open_with(harness: &mut Harness<'_, App>, cost: &str) {
        harness.run();
        wait_for(harness, "the plan rows", |harness| {
            shown(harness, "Hobgoblin II")
        });
        wait_for(harness, "the job cost", |harness| {
            job_cost(harness).as_deref() == Some(cost)
        });
    }

    fn has_all(lines: &[String], expected: &[&str]) {
        for wanted in expected {
            assert!(
                lines.iter().any(|line| line == wanted),
                "{wanted:?} is not in {lines:?}"
            );
        }
    }

    /// Checks the hover shows `meaning` directly above the receipt's first line `first`.
    fn meaning_above(harness: &Harness<'_, App>, meaning: &str, first: &str) {
        let meaning = harness
            .query_all_by_label(meaning)
            .map(|node| node.rect())
            .next()
            .unwrap_or_else(|| panic!("no hover line {meaning:?}"));
        let directly_above = harness
            .query_all_by_label(first)
            .map(|node| node.rect())
            .any(|rect| {
                rect.min.y >= meaning.max.y - 0.5
                    && rect.min.y - meaning.max.y < 24.0
                    && rect.min.x <= meaning.max.x
                    && rect.max.x >= meaning.min.x
            });
        assert!(
            directly_above,
            "{meaning:?} is not directly above {first:?}"
        );
    }

    const II_COST: &str = "125,587";

    #[test]
    fn a_built_row_shows_its_job_cost_and_the_breakdown_on_hover() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open_with(&mut harness, II_COST);
        assert_eq!(job_cost(&harness).as_deref(), Some(II_COST));
        assert_eq!(footer_value(&harness, "Invention").as_deref(), Some("–"));
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin II"),
            ["Hobgoblin II", "Build", "Not on market", "10"]
        );
        has_all(
            &build_ui::hover(&mut harness, Card::Parts, "Hobgoblin II", "Need"),
            &["Need", "10", "ME 2", "1 × 10 runs", "To build"],
        );
    }

    /// Checks the Make and Reason hovers and the mineral need amounts after Reset choices.
    fn check_reset_choices(harness: &mut Harness<'_, App>) {
        let make = build_ui::hover(harness, Card::Parts, "Hobgoblin I", "Make");
        has_all(
            &make,
            &[
                "Whether to build this part or buy it. Click to switch, if it can be built. Right-click for the menu.",
                "Materials/unit",
                "3,886.00",
                "Job cost/unit",
                "384.70",
                "4,270.70",
                "27,500.00",
                "Buy instead",
                "Build saves/unit",
                "23,229.30",
            ],
        );
        meaning_above(
            harness,
            "Whether to build this part or buy it. Click to switch, if it can be built. Right-click for the menu.",
            "Materials/unit",
        );
        let reason = build_ui::hover(harness, Card::Parts, "Hobgoblin I", "Reason");
        has_all(
            &reason,
            &[
                "The cheaper one wins, job fees and spare units included, unless it was set by hand.",
                "Materials/unit",
                "3,886.00",
                "Job cost/unit",
                "384.70",
                "4,270.70",
                "27,500.00",
                "Buy instead",
                "Build saves/unit",
                "23,229.30",
            ],
        );
        meaning_above(
            harness,
            "The cheaper one wins, job fees and spare units included, unless it was set by hand.",
            "Materials/unit",
        );
        harness.remove_cursor();
        harness.run_steps(3);
        for (name, need) in [
            ("Tritanium", "5,040"),
            ("Pyerite", "70"),
            ("Isogen", "40"),
            ("Nocxium", "20"),
        ] {
            let cells = build_ui::row(harness, Card::Parts, name);
            assert_eq!(
                cells.last().map(String::as_str),
                Some(need),
                "{name}: {cells:?}"
            );
        }
    }

    #[test]
    fn a_bought_part_suggests_building_it_and_reset_choices_takes_the_cheaper_way() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open_with(&mut harness, II_COST);
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin I"),
            ["Hobgoblin I", "Buy", "543% dearer", "10"]
        );
        assert!(!shown_containing(&harness, "129,434"));
        // The Make hover names the two ways and what building saves.
        let make = build_ui::hover(&mut harness, Card::Parts, "Hobgoblin I", "Make");
        has_all(
            &make,
            &[
                "Whether to build this part or buy it. Click to switch, if it can be built. Right-click for the menu.",
                "Build",
                "Forge sell 5%",
                "4,270.70",
                "27,500.00",
                "Click",
                "Build instead",
                "Build saves/unit",
                "23,229.30",
            ],
        );
        meaning_above(
            &harness,
            "Whether to build this part or buy it. Click to switch, if it can be built. Right-click for the menu.",
            "Materials/unit",
        );
        build_ui::click(&mut harness, "Reset choices");
        harness.run_steps(4);
        wait_for(&mut harness, "the reset job cost", |harness| {
            job_cost(harness).as_deref() == Some("129,434")
        });
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin I"),
            ["Hobgoblin I", "Build", "84% cheaper", "10"]
        );
        let need = build_ui::hover(&mut harness, Card::Parts, "Hobgoblin I", "Need");
        has_all(
            &need,
            &[
                "Need",
                "10",
                "ME 0",
                "1 × 10 runs",
                "To build",
                "Build, 84% cheaper",
            ],
        );
        check_reset_choices(&mut harness);
        let id = harness.state().build_plan().expect("a plan on screen");
        let record = harness
            .state_mut()
            .shared_mut()
            .store
            .plan(id)
            .expect("the plan reads")
            .expect("the plan exists");
        assert!(record.build.contains(&2454), "{:?}", record.build);
    }

    #[test]
    fn a_left_click_on_the_make_cell_switches_the_part_and_a_second_click_sets_it_back() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open_with(&mut harness, II_COST);
        build_ui::click_cell(&mut harness, Card::Parts, "Hobgoblin I", "Make");
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin I"),
            ["Hobgoblin I", "Build", "84% cheaper", "10"]
        );
        wait_for(&mut harness, "the job cost of the built part", |harness| {
            job_cost(harness).as_deref() == Some("129,434")
        });
        let id = harness.state().build_plan().expect("a plan on screen");
        let record = harness
            .state_mut()
            .shared_mut()
            .store
            .plan(id)
            .expect("the plan reads")
            .expect("the plan exists");
        assert!(record.build.contains(&2454), "{:?}", record.build);
        // The click switches the part and opens no item panel.
        assert_eq!(harness.state_mut().shared_mut().selection.item, None);
        // The Make hover names the switch and what building saves.
        let make = build_ui::hover(&mut harness, Card::Parts, "Hobgoblin I", "Make");
        has_all(
            &make,
            &["Click", "Buy instead", "Build saves", "232,293.00"],
        );
        build_ui::click_cell(&mut harness, Card::Parts, "Hobgoblin I", "Make");
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin I"),
            ["Hobgoblin I", "Buy", "Set by you", "10"]
        );
    }

    #[test]
    fn a_left_click_on_the_product_make_cell_switches_nothing() {
        let env = make_env(&Setup::standard());
        let mut harness = start(&env);
        open_with(&mut harness, II_COST);
        let id = harness.state().build_plan().expect("a plan on screen");
        let saved = |harness: &mut Harness<'_, App>| {
            harness
                .state_mut()
                .shared_mut()
                .store
                .plan(id)
                .expect("the plan reads")
                .expect("the plan exists")
                .build
        };
        let before = saved(&mut harness);
        build_ui::click_cell(&mut harness, Card::Parts, "Hobgoblin II", "Make");
        assert_eq!(saved(&mut harness), before);
        // The cell keeps what a click on a row does: the item panel opens.
        assert_eq!(harness.state_mut().shared_mut().selection.item, Some(2456));
    }

    /// The Build page of `env` in a 1280x720 window, with `more` market prices, once the rows of
    /// the plan's product show.
    fn pictured(env: &Env, more: Vec<(u32, &'static str)>, product: &str) -> Harness<'static, App> {
        let mut harness = start_priced(env, Box::new(NoEve), vec2(1280.0, 720.0), more);
        crate::ui::wait_for_app(&mut harness);
        harness.run();
        wait_for(&mut harness, "the plan rows", |harness| {
            build_ui::has_row(harness, Card::Parts, product)
        });
        harness.run_steps(6);
        harness
    }

    /// The lines of the hover of the plan's Cost in the setup card. The hover is on the amount,
    /// right of the topmost `Cost` on the page.
    fn cost_hover(harness: &mut Harness<'_, App>) -> Vec<String> {
        harness.remove_cursor();
        harness.run_steps(3);
        let label = harness
            .query_all_by_label("Cost")
            .map(|node| node.rect())
            .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
            .expect("the plan's Cost");
        let at = label.right_center() + vec2(16.0, 0.0);
        crate::ui::hover_at(harness, at)
            .iter()
            .flat_map(|text| text.lines().map(str::to_owned))
            .collect()
    }

    /// The market with the two datacores Hobgoblin II's invention takes, so its cost counts,
    /// and Hobgoblin II itself at `price`.
    fn priced_drone(price: &'static str) -> Vec<(u32, &'static str)> {
        vec![
            (20_418, "100000.00"),
            (20_419, "90000.00"),
            (HOBGOBLIN_II, price),
        ]
    }

    /// Industry data with an invention cost index in Jita too, so that every part of an
    /// invention's cost counts.
    fn with_invention_index() -> IndustryData {
        let mut data = industry(&[], NOW + 3_600);
        let systems = data.systems.as_mut().map(|systems| &mut systems.data);
        if let Some(indices) = systems.and_then(|systems| systems.get_mut(&JITA)) {
            indices.invention = Some(Rate::from_ppm(50_000));
        }
        data
    }

    fn invention_env() -> Env {
        make_env(&Setup {
            industry: Some(with_invention_index()),
            ..Setup::standard()
        })
    }

    #[test]
    fn a_product_whose_invention_cannot_be_counted_is_not_compared() {
        let env = make_env(&Setup::standard());
        let price = vec![(HOBGOBLIN_II, "762300.00")];
        let mut harness = pictured(&env, price, "Hobgoblin I");
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin II"),
            ["Hobgoblin II", "Build", "No invention", "10"]
        );
        let make = build_ui::hover(&mut harness, Card::Parts, "Hobgoblin II", "Make");
        has_all(&make, &["Forge sell 5%", "762,300.00", "Always Build"]);
        for absent in ["Build/unit", "Build saves", "Buying saves"] {
            assert!(!make.iter().any(|line| line == absent), "{make:?}");
        }
    }

    #[test]
    fn the_pictures_of_choosing_build_or_buy_are_taken() {
        // Each window holds what its pictures found; all are reported together at the end.
        let mut results = egui_kittest::SnapshotResults::new();
        let env = invention_env();
        let mut harness = pictured(&env, priced_drone("762300.00"), "Hobgoblin I");
        let make = build_ui::hover(&mut harness, Card::Parts, "Hobgoblin I", "Make");
        has_all(
            &make,
            &["Click", "Build instead", "Build saves", "232,293.00"],
        );
        crate::ui::picture(&mut harness, "build-choose-a");
        build_ui::click_cell(&mut harness, Card::Parts, "Hobgoblin I", "Make");
        wait_for(&mut harness, "the job cost of the built part", |harness| {
            job_cost(harness).as_deref() == Some("129,434")
        });
        crate::ui::snapshot(&mut harness, "build-choose-b");

        results.extend(harness.take_snapshot_results());
        let env = invention_env();
        let mut harness = pictured(&env, priced_drone("762300.00"), "Hobgoblin I");
        build_ui::hover(&mut harness, Card::Parts, "Hobgoblin II", "Make");
        crate::ui::picture(&mut harness, "build-choose-c");

        results.extend(harness.take_snapshot_results());
        let env = invention_env();
        let mut harness = pictured(&env, priced_drone("100000.00"), "Hobgoblin I");
        let make = build_ui::hover(&mut harness, Card::Parts, "Hobgoblin II", "Make");
        // The lines add up: 111,468.60 + 12,558.70 + 57,075.60 is the build cost of one.
        has_all(
            &make,
            &[
                "111,468.60",
                "12,558.70",
                "Invention/unit",
                "57,075.60",
                "181,102.90",
                "Plan product",
                "Always Build",
                "Buying saves",
            ],
        );
        crate::ui::picture(&mut harness, "build-choose-c2");

        results.extend(harness.take_snapshot_results());

        // 150 R.A.M.- Robotics take two runs of 100, so 50 are spare.
        let mut data = industry(&[], NOW + 3_600);
        if let Some(prices) = data.prices.as_mut() {
            let price = MarketPrice {
                adjusted: Some(isk(90)),
                average: None,
            };
            prices.data.insert(MEXALLON, price);
        }
        let env = make_env(&Setup {
            industry: Some(data),
            product: RAM_ROBOTICS,
            quantity: 150,
            ..Setup::standard()
        });
        let prices = vec![(MEXALLON, "90.00"), (RAM_ROBOTICS, "900.00")];
        let mut harness = pictured(&env, prices, "R.A.M.- Robotics");
        let make = build_ui::hover(&mut harness, Card::Parts, "R.A.M.- Robotics", "Make");
        has_all(&make, &["Spare", "50", "Spare value", "45,000.00"]);
        crate::ui::picture(&mut harness, "build-choose-d");
        let cost = cost_hover(&mut harness);
        assert!(
            cost.iter()
                .any(|line| line.contains("Leftover \u{2212}45,000.00")),
            "{cost:?}"
        );
        crate::ui::picture(&mut harness, "build-choose-e");
        results.extend(harness.take_snapshot_results());
    }

    #[test]
    fn a_missing_adjusted_price_marks_the_cost_incomplete() {
        let env = make_env(&Setup {
            industry: Some(industry(&[RAM_ROBOTICS], NOW + 3_600)),
            ..Setup::standard()
        });
        let mut harness = start(&env);
        open_with(&mut harness, "125,095");
        let hover = build_ui::hover_text(&mut harness, "125,095");
        has_all(&hover, &["Hobgoblin II: job cost incomplete"]);
    }

    #[test]
    fn a_facility_without_a_system_or_tax_says_so() {
        for (costs, message) in [
            (
                FacilityCosts {
                    system: None,
                    tax: Some(Rate::from_ppm(10_000)),
                },
                "No system on Raitaru Jita.",
            ),
            (
                FacilityCosts {
                    system: Some(JITA),
                    tax: None,
                },
                "No tax on Raitaru Jita.",
            ),
        ] {
            let env = make_env(&Setup {
                costs,
                ..Setup::standard()
            });
            let mut harness = start(&env);
            open(&mut harness);
            wait_for(&mut harness, message, |harness| {
                build_ui::hover(harness, Card::Parts, "Hobgoblin I", "Make")
                    .iter()
                    .any(|line| line == message)
            });
            assert_eq!(job_cost(&harness).as_deref(), Some("–"));
            assert_eq!(
                build_ui::row(&harness, Card::Parts, "Hobgoblin I"),
                ["Hobgoblin I", "Buy", "No job cost", "10"]
            );
        }
    }

    #[test]
    fn an_npc_station_asks_for_a_facility_under_build_at() {
        let env = make_env(&Setup {
            saved_facility: false,
            ..Setup::standard()
        });
        let mut harness = start(&env);
        let message = "Pick a facility under Build at.";
        open(&mut harness);
        wait_for(&mut harness, message, |harness| {
            build_ui::hover(harness, Card::Parts, "Hobgoblin I", "Make")
                .iter()
                .any(|line| line == message)
        });
        assert_eq!(build_ui::chip_value(&harness, "Build at"), "NPC station");
        assert_eq!(job_cost(&harness).as_deref(), Some("–"));
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin I"),
            ["Hobgoblin I", "Buy", "No job cost", "10"]
        );
    }

    #[test]
    fn a_reaction_needs_a_reactions_facility() {
        let env = make_env(&Setup {
            build: [11688].into_iter().collect(),
            ..Setup::standard()
        });
        let mut harness = start(&env);
        open(&mut harness);
        wait_for(&mut harness, "the built unit", |harness| {
            build_ui::has_row(harness, Card::Parts, "Particle Accelerator Unit")
        });
        build_ui::unfold(
            &mut harness,
            "Particle Accelerator Unit",
            "Crystalline Carbonide",
        );
        let make = build_ui::hover(&mut harness, Card::Parts, "Crystalline Carbonide", "Make");
        has_all(&make, &["Reactions facility", "Not set"]);
    }

    #[test]
    fn the_app_refreshes_industry_data_once_and_saves_it_for_the_next_start() {
        let env = make_env(&Setup {
            industry: None,
            ..Setup::standard()
        });
        let state = fake_state(&env);
        let mut harness = start_with(
            &env,
            Box::new(FakeEve {
                state: Arc::clone(&state),
            }),
            vec2(3600.0, 800.0),
        );
        open_with(&mut harness, II_COST);
        for _ in 0..10 {
            harness.run();
        }
        let calls = lock(&state).calls.clone();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls.contains(&IndustryKind::Systems));
        assert!(calls.contains(&IndustryKind::Prices));
        drop(harness);
        let saved = load_industry(&env.data.join("esi")).expect("the saved industry data");
        assert!(saved.systems.is_some() && saved.prices.is_some());
        // The second app has no EVE access, so the cost can only come from the saved file. The
        // `open_with` call below waits until the cost shows, which is when the worker has read it.
        let mut second = start(&env);
        open_with(&mut second, II_COST);
    }

    #[test]
    fn a_corrupt_saved_file_is_replaced_by_the_fetched_data() {
        let env = make_env(&Setup {
            industry: None,
            ..Setup::standard()
        });
        let file = env.data.join("esi").join("industry.json");
        fs::write(&file, "not json").expect("the corrupt file is written");
        let state = fake_state(&env);
        let mut harness = start_with(
            &env,
            Box::new(FakeEve {
                state: Arc::clone(&state),
            }),
            vec2(3600.0, 800.0),
        );
        open_with(&mut harness, II_COST);
        wait_for(&mut harness, "both kinds saved", |_| {
            load_industry(&env.data.join("esi"))
                .is_ok_and(|saved| saved.systems.is_some() && saved.prices.is_some())
        });
        // The card shows the newest error (the replacement) with the start-up read error below it.
        wait_for(&mut harness, "the replacement notice", |harness| {
            shown_containing(
                harness,
                "could not be read and was replaced with fresh data",
            )
        });
        assert!(shown_containing(&harness, "1 more"));
        build_ui::click(&mut harness, "Dismiss");
        wait_for(&mut harness, "the start-up read error", |harness| {
            shown_containing(harness, "Could not read the saved industry data")
        });
        let calls = lock(&state).calls.clone();
        assert_eq!(calls.len(), 2, "{calls:?}");
    }

    #[test]
    fn fresh_industry_data_is_not_fetched_again() {
        let env = make_env(&Setup::standard());
        let state = fake_state(&env);
        let mut harness = start_with(
            &env,
            Box::new(FakeEve {
                state: Arc::clone(&state),
            }),
            vec2(3600.0, 800.0),
        );
        open_with(&mut harness, II_COST);
        for _ in 0..40 {
            harness.run();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(lock(&state).calls.is_empty());
    }

    #[test]
    fn a_rate_limited_refresh_is_reported_and_keeps_the_costs() {
        let env = make_env(&Setup {
            industry: Some(industry(&[], NOW - 1)),
            ..Setup::standard()
        });
        let state = fake_state(&env);
        lock(&state).fault = Some(EsiError::RateLimited {
            retry_after_seconds: 30,
        });
        let mut harness = start_with(
            &env,
            Box::new(FakeEve {
                state: Arc::clone(&state),
            }),
            vec2(3600.0, 800.0),
        );
        open_with(&mut harness, II_COST);
        wait_for(&mut harness, "the rate limit message", |harness| {
            shown_containing(
                harness,
                "EVE industry data paused for 30 s (ESI rate limit).",
            )
        });
        assert_eq!(job_cost(&harness).as_deref(), Some(II_COST));
    }

    #[test]
    fn a_slow_refresh_does_not_block_the_page() {
        let env = make_env(&Setup {
            industry: None,
            ..Setup::standard()
        });
        let state = fake_state(&env);
        lock(&state).hold = true;
        let mut harness = start_unread(
            &env,
            Box::new(FakeEve {
                state: Arc::clone(&state),
            }),
            vec2(3600.0, 800.0),
        );
        open(&mut harness);
        wait_for(&mut harness, "the waiting row", |harness| {
            build_ui::row(harness, Card::Parts, "Hobgoblin I")
                .iter()
                .any(|cell| cell == "…")
        });
        for _ in 0..20 {
            harness.run();
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin I")
                .last()
                .map(String::as_str),
            Some("10")
        );
        assert!(
            build_ui::row(&harness, Card::Parts, "Hobgoblin I")
                .iter()
                .any(|cell| cell == "…")
        );
        assert!(lock(&state).calls.is_empty());
        lock(&state).hold = false;
        wait_for(&mut harness, "the job cost", |harness| {
            job_cost(harness).as_deref() == Some(II_COST)
        });
    }
}
