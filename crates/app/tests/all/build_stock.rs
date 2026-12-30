//! Acceptance tests for the Build page's stock from characters: the Stock row, the ticks for
//! characters and places, what they save, and the pasted stock panel. The login is a fake, and
//! jEve's profile is a made-up file in a temp folder. The clock is fixed at 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use crate::build_ui::{self, Card};
    use egui::accesskit::{Role, Toggled};
    use egui::{PointerButton, Rect, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable, by};
    use eve_means_of_profit::build::prices::Prices;
    use eve_means_of_profit::session::{EveAccess, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::stock::{Asset, CharacterAssets, Places, StockScope};
    use mop_esi::character_data::{CharacterData, Fetched, Kind, OwnedAssets, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_esi::saved;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::Store;
    use mop_store::reservations::PlanStock;
    use rusqlite::Connection;
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const MAIN: i64 = 2_112_000_001;
    const ALT: i64 = 2_112_000_002;
    const HAULER: i64 = 2_112_000_003;
    const UNKNOWN: i64 = 2_112_000_099;
    const JITA_4_4: i64 = 60_003_760;
    const HOME_FORT: i64 = 1_035_466_617_946;
    const RAM: u32 = 11_481;
    const JITA_LABEL: &str = "Jita IV - Moon 4 - Caldari Navy Assembly Plant";
    const NO_CHARACTERS: &str = "No character data yet.";
    const PLAN_NAME: &str = "Hobgoblin II × 300";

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

    /// A market file with no rows, so the Buy list never reaches the network in these tests.
    struct EmptyForge;

    impl BytesHttp for EmptyForge {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            let header = "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n";
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(header.as_bytes())
                .map_err(|error| MarketError::Network(error.to_string()))?;
            let body = encoder
                .finish()
                .map_err(|error| MarketError::Network(error.to_string()))?;
            Ok(BytesResponse {
                status: 200,
                etag: Some("\"0\"".to_owned()),
                last_modified: Some("Mon, 12 Jan 1970 13:46:40 GMT".to_owned()),
                retry_after: None,
                body,
            })
        }
    }

    /// A data folder with the game data imported and the user's store.
    struct Env {
        _dir: TempDir,
        data: PathBuf,
        cache: PathBuf,
    }

    fn make_env() -> Env {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
        let mut store = Store::open(&data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let mut settings = store.settings().expect("settings");
        settings.last_sde_check = Some(NOW);
        store.save_settings(&settings).expect("settings saved");
        // The background price refresh stays off: the test asks for each download itself.
        let mut history = store.history_settings().expect("history settings");
        history.auto_refresh = false;
        store
            .save_history_settings(&history)
            .expect("history settings saved");
        store
            .set_structure_name(HOME_FORT, "Home Fort", NOW)
            .expect("the name is saved");
        Env {
            _dir: dir,
            data,
            cache,
        }
    }

    fn esi_dir(env: &Env) -> PathBuf {
        env.data.join("esi")
    }

    /// The login with the characters given, and a jEve folder when there is one.
    #[derive(Clone)]
    struct FakeEve {
        characters: Vec<Character>,
        jeve: Option<PathBuf>,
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
            self.jeve.clone()
        }
    }

    fn character(id: i64, name: &str) -> Character {
        Character {
            id: u64::try_from(id).expect("an id that fits"),
            name: name.to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn asset(item_id: i64, location_id: i64, quantity: u64) -> Asset {
        Asset {
            item_id,
            type_id: RAM,
            location_id,
            flag: Some("Hangar".to_owned()),
            quantity,
            singleton: false,
        }
    }

    /// Main's login data: 40 in Jita 4-4 and 120 in Home Fort.
    fn save_main(env: &Env) {
        let stock = CharacterAssets {
            character_id: MAIN,
            updated: Some(990_000),
            assets: vec![asset(1, JITA_4_4, 40), asset(2, HOME_FORT, 120)],
        };
        let data = CharacterData {
            character_id: u64::try_from(MAIN).expect("an id that fits"),
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets: stock,
                    names: BTreeMap::new(),
                },
                fetched_at: 990_000,
                last_modified: None,
                expires: None,
            }),
            orders: None,
            jobs: None,
            wallet: None,
            contracts: None,
        };
        saved::save_character(&esi_dir(env), &data).expect("Main's data saved");
    }

    /// A jEve profile folder: Alt with 60 in Jita 4-4 and Hauler with 5 there.
    fn jeve_profile() -> TempDir {
        let folder = TempDir::new().expect("a temp folder");
        let connection = Connection::open(folder.path().join("#Default.db")).expect("database");
        connection
            .execute_batch(
                "CREATE TABLE owners (accountid TEXT, ownerid INTEGER, name TEXT, corp TEXT, show NUMERIC, \
                 invalid NUMERIC, assetslastupdate INTEGER, assetsnextupdate INTEGER, scopes TEXT, \
                 UNIQUE(accountid));
                 CREATE TABLE assets (accountid TEXT, count INTEGER, flagid INTEGER, flagstring TEXT, \
                 itemid INTEGER, typeid INTEGER, locationid INTEGER, singleton NUMERIC, rawquantity INTEGER, \
                 UNIQUE(accountid, itemid));
                 CREATE TABLE blueprints (accountid TEXT, itemid INTEGER, locationid INTEGER, typeid INTEGER, \
                 flagid INTEGER, flagstring TEXT, quantity INTEGER, timeefficiency INTEGER, \
                 materialefficiency INTEGER, runs NUMERIC, UNIQUE(accountid, itemid));
                 INSERT INTO owners (accountid, ownerid, name, show, invalid, assetslastupdate, scopes) VALUES
                  ('j2', 2112000002, 'Alt', 1, 0, 700000000, 'esi-assets.read_assets.v1'),
                  ('j3', 2112000003, 'Hauler', 1, 0, NULL, 'esi-assets.read_assets.v1');
                 INSERT INTO assets (accountid, itemid, typeid, locationid, flagid, flagstring, count, singleton, rawquantity) VALUES
                  ('j2', 5001, 11481, 60003760, 4, 'Hangar', 60, 0, NULL),
                  ('j3', 6001, 11481, 60003760, 4, 'Hangar', 5, 0, NULL);",
            )
            .expect("the profile builds");
        drop(connection);
        folder
    }

    fn start(env: &Env, eve: FakeEve) -> Harness<'static, App> {
        start_sized(env, eve, 800.0)
    }

    /// `start` in a window `height` points tall: the Plan panel needs the room at 14 px text.
    fn start_sized(env: &Env, eve: FakeEve, height: f32) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(eve),
            market: Box::new(crate::offline::Offline),
        };
        let mut harness = crate::ui::start_app(vec2(1900.0, height), config);
        crate::ui::no_images(&mut harness);
        harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
        harness
            .state_mut()
            .show_page(eve_means_of_profit::rail::Page::Build);
        harness.run();
        crate::ui::wait_for_app(&mut harness);
        harness
    }

    fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
        harness.query_all_by_label(text).next().is_some()
    }

    /// Clicks the tick labelled `label`.
    fn click_box(harness: &mut Harness<'_, App>, role: Role, label: &str) {
        {
            let node = harness
                .get_all_by_role(role)
                .find(|node| node.accesskit_node().label().as_deref() == Some(label))
                .unwrap_or_else(|| panic!("no {label:?} box"));
            node.scroll_to_me();
        }
        harness.run_steps(2);
        {
            let node = harness
                .get_all_by_role(role)
                .find(|node| node.accesskit_node().label().as_deref() == Some(label))
                .unwrap_or_else(|| panic!("no {label:?} box"));
            node.click();
        }
        harness.run_steps(4);
    }

    /// Whether the tick labelled `label` is on.
    fn ticked(harness: &Harness<'_, App>, label: &str) -> bool {
        harness
            .get_all_by_role(Role::CheckBox)
            .find(|node| node.accesskit_node().label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label:?} tick"))
            .accesskit_node()
            .toggled()
            == Some(Toggled::True)
    }

    /// Whether the tick labelled `label` is disabled.
    fn disabled(harness: &Harness<'_, App>, label: &str) -> bool {
        harness
            .get_all_by_role(Role::CheckBox)
            .find(|node| node.accesskit_node().label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label:?} tick"))
            .accesskit_node()
            .is_disabled()
    }

    /// Clicks the button labelled `label`, the one in the open popover when the page has one too.
    fn click_button(harness: &mut Harness<'_, App>, label: &str) {
        let node = harness
            .query_all(by().role(Role::Button).label(label))
            .last()
            .or_else(|| harness.query_all_by_label(label).last())
            .unwrap_or_else(|| panic!("no button {label:?}"));
        build_ui::press(harness, node.rect().center(), PointerButton::Primary);
        harness.run_steps(4);
    }

    /// Clicks the `All` or `Clear` link on the popover heading `heading`.
    fn click_heading_link(harness: &mut Harness<'_, App>, heading: &str, link: &str) {
        let mut rects: Vec<Rect> = harness
            .query_all_by_label(link)
            .map(|node| node.rect())
            .collect();
        rects.sort_by(|a, b| {
            a.center()
                .y
                .total_cmp(&b.center().y)
                .then_with(|| a.center().x.total_cmp(&b.center().x))
        });
        rects.dedup_by(|a, b| a.center().distance(b.center()) < 1.0);
        let index = if heading == "Characters" { 0 } else { 1 };
        let rect = rects
            .get(index)
            .unwrap_or_else(|| panic!("no {link:?} link on {heading:?} in {rects:?}"));
        build_ui::press(harness, rect.center(), PointerButton::Primary);
        harness.run_steps(4);
    }

    /// Whether the Stock popover is open.
    fn stock_open(harness: &Harness<'_, App>) -> bool {
        harness
            .query_all(by().role(Role::Button).label("Pasted"))
            .next()
            .is_some()
    }

    /// Opens the Stock popover when it is closed, then picks `option`: Characters or Pasted.
    fn pick_stock(harness: &mut Harness<'_, App>, option: &str) {
        if !stock_open(harness) {
            build_ui::open_chip(harness, "Stock");
        }
        click_button(harness, option);
    }

    fn multiline_count(harness: &Harness<'_, App>) -> usize {
        harness
            .query_all(by().predicate(|node| {
                matches!(node.role(), Role::TextInput | Role::MultilineTextInput)
                    && node.label().as_deref() == Some("Paste what you own")
            }))
            .count()
    }

    /// Whether any label drawn has a line equal to `words`.
    fn screen_has(harness: &Harness<'_, App>, words: &str) -> bool {
        harness
            .query_all(by().predicate(|node| node.bounding_box().is_some()))
            .filter_map(|node| {
                let inner = node.accesskit_node();
                inner.label().or_else(|| inner.value())
            })
            .any(|text| text.lines().any(|line| line == words))
    }

    /// The Own and Buy cells of the R.A.M.- Robotics row of the Buy list; the need is 300.
    fn own_and_buy(harness: &Harness<'_, App>) -> (String, String) {
        let row = build_ui::row(harness, Card::Buy, "R.A.M.- Robotics");
        assert_eq!(row.first().map(String::as_str), Some("R.A.M.- Robotics"));
        assert_eq!(row.get(1).map(String::as_str), Some("300"));
        (row[2].clone(), row[3].clone())
    }

    /// The labels of the place ticks drawn, in the order they are drawn.
    fn place_ticks_in_order(harness: &Harness<'_, App>) -> Vec<String> {
        let places = [JITA_LABEL, "Home Fort"];
        harness
            .get_all_by_role(Role::CheckBox)
            .filter_map(|node| node.accesskit_node().label())
            .filter(|label| places.contains(&label.as_str()))
            .collect()
    }

    fn assert_own_buy(harness: &Harness<'_, App>, own: &str, buy: &str) {
        assert_eq!(own_and_buy(harness), (own.to_owned(), buy.to_owned()));
    }

    /// Makes the plan Hobgoblin II × 300 from the first step, pasted with R.A.M.- Robotics × 3.
    fn make_plan(harness: &mut Harness<'_, App>) {
        build_ui::type_in(harness, "Search items", "hobgoblin");
        build_ui::click(harness, "Hobgoblin II");
        build_ui::type_in(harness, "Quantity", "300");
        build_ui::click(harness, "Plan");
        build_ui::open_chip(harness, "Stock");
        click_button(harness, "Pasted");
        build_ui::paste_into(harness, "Paste what you own", "R.A.M.- Robotics\t3");
        build_ui::close(harness);
        harness.run_steps(2);
    }

    /// The stock the store holds for the plan `Hobgoblin II × 300`.
    fn stored_stock(env: &Env) -> PlanStock {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let id = store
            .plans()
            .expect("the plans")
            .iter()
            .find(|plan| plan.name == PLAN_NAME)
            .expect("the plan")
            .id;
        store.plan_stock(id).expect("the stock")
    }

    fn scope_of(stock: &PlanStock) -> &StockScope {
        match stock {
            PlanStock::Characters(scope) => scope,
            PlanStock::Pasted => panic!("the plan holds pasted stock"),
        }
    }

    #[test]
    fn pasted_stock_counts_the_paste() {
        let env = make_env();
        let mut harness = start(
            &env,
            FakeEve {
                characters: vec![],
                jeve: None,
            },
        );
        make_plan(&mut harness);
        assert_own_buy(&harness, "3", "297");
    }

    #[test]
    fn the_pasted_stock_box_shows_in_the_stock_popover_and_closes() {
        let env = make_env();
        let mut harness = start(
            &env,
            FakeEve {
                characters: vec![],
                jeve: None,
            },
        );
        make_plan(&mut harness);
        assert_eq!(multiline_count(&harness), 0, "the popover is closed");

        build_ui::open_chip(&mut harness, "Stock");
        assert_eq!(build_ui::chip_value(&harness, "Stock"), "Pasted");
        assert_eq!(multiline_count(&harness), 1, "the popover holds one box");
        assert_eq!(
            build_ui::field_text(&harness, "Paste what you own"),
            "R.A.M.- Robotics\t3"
        );

        build_ui::close(&mut harness);
        assert_eq!(
            multiline_count(&harness),
            0,
            "the box goes with the popover"
        );
    }

    #[test]
    fn from_characters_counts_the_ticks_and_saves_each_change() {
        let env = make_env();
        save_main(&env);
        let jeve = jeve_profile();
        let eve = FakeEve {
            characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
            jeve: Some(jeve.path().to_path_buf()),
        };
        let mut harness = start_sized(&env, eve, 1100.0);
        make_plan(&mut harness);

        pick_stock(&mut harness, "Characters");
        assert!(ticked(&harness, "Main"));
        assert!(ticked(&harness, "Alt (jEve)"));
        assert!(ticked(&harness, "Hauler (jEve)"));
        assert_own_buy(&harness, "225", "75");
        assert!(shown(&harness, PLAN_NAME));
        let stock = stored_stock(&env);
        assert_eq!(
            scope_of(&stock).characters,
            BTreeSet::from([MAIN, ALT, HAULER])
        );
        assert!(matches!(scope_of(&stock).places, Places::All));

        click_box(&mut harness, Role::CheckBox, "Hauler (jEve)");
        assert_own_buy(&harness, "220", "80");
        assert_eq!(
            scope_of(&stored_stock(&env)).characters,
            BTreeSet::from([MAIN, ALT])
        );

        assert!(shown(&harness, "Home Fort"));
        assert!(shown(&harness, JITA_LABEL));
        assert_eq!(
            place_ticks_in_order(&harness),
            vec!["Home Fort".to_owned(), JITA_LABEL.to_owned()]
        );
        assert_own_buy(&harness, "220", "80");

        click_box(&mut harness, Role::CheckBox, "Home Fort");
        assert_own_buy(&harness, "120", "180");
        assert_eq!(
            scope_of(&stored_stock(&env)).places,
            Places::Only(BTreeSet::from([HOME_FORT]))
        );

        click_box(&mut harness, Role::CheckBox, JITA_LABEL);
        assert_own_buy(&harness, "220", "80");
        click_box(&mut harness, Role::CheckBox, "Home Fort");
        assert_own_buy(&harness, "100", "200");
        assert_eq!(
            scope_of(&stored_stock(&env)).places,
            Places::Only(BTreeSet::from([JITA_4_4]))
        );

        assert!(!disabled(&harness, JITA_LABEL));
        click_box(&mut harness, Role::CheckBox, JITA_LABEL);
        assert!(!ticked(&harness, JITA_LABEL));
        assert!(!ticked(&harness, "All places"));
        assert_own_buy(&harness, "–", "300");
        assert_eq!(build_ui::chip_value(&harness, "Stock"), "None");
        assert_eq!(
            scope_of(&stored_stock(&env)).places,
            Places::Only(BTreeSet::new())
        );
        click_box(&mut harness, Role::CheckBox, JITA_LABEL);
        assert!(ticked(&harness, JITA_LABEL));
        assert_own_buy(&harness, "100", "200");
        assert_eq!(
            scope_of(&stored_stock(&env)).places,
            Places::Only(BTreeSet::from([JITA_4_4]))
        );

        click_box(&mut harness, Role::CheckBox, "Main");
        assert!(ticked(&harness, "Alt (jEve)"));
        assert_eq!(
            scope_of(&stored_stock(&env)).characters,
            BTreeSet::from([ALT])
        );
        assert_own_buy(&harness, "60", "240");
        assert!(!disabled(&harness, "Alt (jEve)"));
        click_box(&mut harness, Role::CheckBox, "Alt (jEve)");
        assert!(!ticked(&harness, "Alt (jEve)"));
        assert_own_buy(&harness, "–", "300");
        assert_eq!(build_ui::chip_value(&harness, "Stock"), "None");
        assert_eq!(scope_of(&stored_stock(&env)).characters, BTreeSet::new());
        click_box(&mut harness, Role::CheckBox, "Alt (jEve)");
        assert!(ticked(&harness, "Alt (jEve)"));
        assert_own_buy(&harness, "60", "240");
        assert_eq!(
            scope_of(&stored_stock(&env)).characters,
            BTreeSet::from([ALT])
        );
    }

    fn three_characters_env() -> (Env, TempDir, FakeEve) {
        let env = make_env();
        save_main(&env);
        let jeve = jeve_profile();
        let eve = FakeEve {
            characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
            jeve: Some(jeve.path().to_path_buf()),
        };
        (env, jeve, eve)
    }

    #[test]
    fn all_and_clear_links_set_every_entry_or_none() {
        let (env, _jeve, eve) = three_characters_env();
        let mut harness = start_sized(&env, eve, 1100.0);
        make_plan(&mut harness);
        pick_stock(&mut harness, "Characters");
        assert_own_buy(&harness, "225", "75");

        click_heading_link(&mut harness, "Characters", "Clear");
        for name in ["Main", "Alt (jEve)", "Hauler (jEve)"] {
            assert!(!ticked(&harness, name), "{name} is unticked");
        }
        assert!(ticked(&harness, "All places"));
        assert_own_buy(&harness, "–", "300");
        assert_eq!(build_ui::chip_value(&harness, "Stock"), "None");
        assert_eq!(
            scope_of(&stored_stock(&env)),
            &StockScope {
                characters: BTreeSet::new(),
                places: Places::All,
            }
        );

        // Ticking one character after Clear counts only that one.
        click_box(&mut harness, Role::CheckBox, "Main");
        assert!(ticked(&harness, "Main"));
        assert!(!ticked(&harness, "Alt (jEve)"));
        assert_own_buy(&harness, "160", "140");
        assert_eq!(
            scope_of(&stored_stock(&env)).characters,
            BTreeSet::from([MAIN])
        );

        click_heading_link(&mut harness, "Characters", "All");
        for name in ["Main", "Alt (jEve)", "Hauler (jEve)"] {
            assert!(ticked(&harness, name), "{name} is ticked");
        }
        assert_eq!(
            scope_of(&stored_stock(&env)).characters,
            BTreeSet::from([MAIN, ALT, HAULER])
        );
        assert_own_buy(&harness, "225", "75");

        click_heading_link(&mut harness, "Places", "Clear");
        assert!(!ticked(&harness, "All places"));
        assert!(!ticked(&harness, JITA_LABEL));
        assert!(!ticked(&harness, "Home Fort"));
        assert_own_buy(&harness, "–", "300");
        assert_eq!(build_ui::chip_value(&harness, "Stock"), "None");
        assert_eq!(
            scope_of(&stored_stock(&env)).places,
            Places::Only(BTreeSet::new())
        );

        // Ticking one place after Clear counts only that place.
        click_box(&mut harness, Role::CheckBox, "Home Fort");
        assert!(ticked(&harness, "Home Fort"));
        assert!(!ticked(&harness, JITA_LABEL));
        assert_eq!(
            scope_of(&stored_stock(&env)).places,
            Places::Only(BTreeSet::from([HOME_FORT]))
        );
        assert_own_buy(&harness, "120", "180");

        click_heading_link(&mut harness, "Places", "All");
        assert!(ticked(&harness, "All places"));
        assert!(!ticked(&harness, "Home Fort"));
        assert_eq!(scope_of(&stored_stock(&env)).places, Places::All);
        assert_own_buy(&harness, "225", "75");
    }

    #[test]
    fn the_stock_popover_picture_is_taken_for_the_owner() {
        let (env, _jeve, eve) = three_characters_env();
        let mut harness = start_sized(&env, eve, 1100.0);
        make_plan(&mut harness);
        pick_stock(&mut harness, "Characters");
        harness.set_size(vec2(1280.0, 720.0));
        harness.run_steps(4);
        crate::ui::snapshot(&mut harness, "build-stock");
    }

    #[test]
    fn a_plan_with_no_character_loads_back_unchanged() {
        let (env, _jeve, eve) = three_characters_env();
        let mut harness = start_sized(&env, eve.clone(), 1100.0);
        make_plan(&mut harness);
        pick_stock(&mut harness, "Characters");
        click_heading_link(&mut harness, "Characters", "Clear");
        build_ui::close(&mut harness);
        drop(harness);
        assert_eq!(
            scope_of(&stored_stock(&env)),
            &StockScope {
                characters: BTreeSet::new(),
                places: Places::All,
            }
        );

        let mut harness = start_sized(&env, eve, 1100.0);
        build_ui::open_plan(&mut harness, PLAN_NAME);
        build_ui::open_chip(&mut harness, "Stock");
        for name in ["Main", "Alt (jEve)", "Hauler (jEve)"] {
            assert!(!ticked(&harness, name), "{name} stays unticked");
        }
        assert!(ticked(&harness, "All places"));
        assert_own_buy(&harness, "–", "300");
        assert_eq!(build_ui::chip_value(&harness, "Stock"), "None");
    }

    #[test]
    fn a_plan_with_no_place_loads_back_unchanged() {
        let (env, _jeve, eve) = three_characters_env();
        let mut harness = start_sized(&env, eve.clone(), 1100.0);
        make_plan(&mut harness);
        pick_stock(&mut harness, "Characters");
        click_heading_link(&mut harness, "Places", "Clear");
        build_ui::close(&mut harness);
        drop(harness);
        assert_eq!(
            scope_of(&stored_stock(&env)),
            &StockScope {
                characters: BTreeSet::from([MAIN, ALT, HAULER]),
                places: Places::Only(BTreeSet::new()),
            }
        );

        let mut harness = start_sized(&env, eve, 1100.0);
        build_ui::open_plan(&mut harness, PLAN_NAME);
        build_ui::open_chip(&mut harness, "Stock");
        for name in ["Main", "Alt (jEve)", "Hauler (jEve)"] {
            assert!(ticked(&harness, name), "{name} stays ticked");
        }
        assert!(!ticked(&harness, "All places"));
        assert!(!ticked(&harness, "Home Fort"));
        assert!(!ticked(&harness, JITA_LABEL));
        assert_own_buy(&harness, "–", "300");
        assert_eq!(build_ui::chip_value(&harness, "Stock"), "None");
    }

    #[test]
    fn the_choice_comes_back_after_a_restart() {
        let env = make_env();
        save_main(&env);
        let jeve = jeve_profile();
        let eve = FakeEve {
            characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
            jeve: Some(jeve.path().to_path_buf()),
        };
        let mut harness = start_sized(&env, eve.clone(), 1100.0);
        make_plan(&mut harness);
        pick_stock(&mut harness, "Characters");
        click_box(&mut harness, Role::CheckBox, "Hauler (jEve)");
        click_box(&mut harness, Role::CheckBox, "Home Fort");
        build_ui::close(&mut harness);
        drop(harness);

        let mut restarted = start_sized(&env, eve, 1100.0);
        build_ui::open_plan(&mut restarted, PLAN_NAME);
        build_ui::open_chip(&mut restarted, "Stock");
        assert!(ticked(&restarted, "Main"));
        assert!(ticked(&restarted, "Alt (jEve)"));
        assert!(!ticked(&restarted, "Hauler (jEve)"));
        assert!(ticked(&restarted, "Home Fort"));
        assert!(!ticked(&restarted, JITA_LABEL));
        assert_own_buy(&restarted, "120", "180");
    }

    #[test]
    fn a_scope_character_with_no_data_is_ticked_and_counts_nothing() {
        let env = make_env();
        save_main(&env);
        let jeve = jeve_profile();
        let eve = FakeEve {
            characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
            jeve: Some(jeve.path().to_path_buf()),
        };
        let mut harness = start(&env, eve.clone());
        make_plan(&mut harness);
        drop(harness);
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let id = store
            .plans()
            .expect("the plans")
            .iter()
            .find(|plan| plan.name == PLAN_NAME)
            .expect("the plan")
            .id;
        let scope = StockScope {
            characters: BTreeSet::from([MAIN, ALT, HAULER, UNKNOWN]),
            places: Places::All,
        };
        store
            .set_plan_stock(id, &PlanStock::Characters(scope))
            .expect("the stock saved");
        drop(store);

        let mut harness = start(&env, eve);
        build_ui::open_plan(&mut harness, PLAN_NAME);
        build_ui::open_chip(&mut harness, "Stock");
        assert!(ticked(&harness, "2112000099 (no data)"));
        assert_own_buy(&harness, "225", "75");
    }

    #[test]
    fn back_to_pasted_forgets_the_scope() {
        let env = make_env();
        save_main(&env);
        let jeve = jeve_profile();
        let eve = FakeEve {
            characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
            jeve: Some(jeve.path().to_path_buf()),
        };
        let mut harness = start(&env, eve);
        make_plan(&mut harness);
        pick_stock(&mut harness, "Characters");
        click_box(&mut harness, Role::CheckBox, "Hauler (jEve)");
        pick_stock(&mut harness, "Pasted");
        assert_own_buy(&harness, "3", "297");
        assert!(matches!(stored_stock(&env), PlanStock::Pasted));

        pick_stock(&mut harness, "Characters");
        assert!(ticked(&harness, "Hauler (jEve)"));
        assert!(ticked(&harness, "Main"));
        assert_own_buy(&harness, "225", "75");
    }

    #[test]
    fn the_pasted_panel_keeps_the_paste_while_characters_are_used() {
        let env = make_env();
        save_main(&env);
        let eve = FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        };
        let mut harness = start(&env, eve);
        make_plan(&mut harness);
        pick_stock(&mut harness, "Characters");
        assert_eq!(multiline_count(&harness), 0, "the pasted box is hidden");
        assert_own_buy(&harness, "160", "140");

        pick_stock(&mut harness, "Pasted");
        assert_eq!(
            build_ui::field_text(&harness, "Paste what you own"),
            "R.A.M.- Robotics\t3"
        );
        assert_own_buy(&harness, "3", "297");
    }

    #[test]
    fn without_character_data_the_characters_choice_is_disabled_with_its_hover() {
        let env = make_env();
        let eve = FakeEve {
            characters: vec![],
            jeve: None,
        };
        let mut harness = start(&env, eve);
        make_plan(&mut harness);
        build_ui::open_chip(&mut harness, "Stock");
        let choice = harness
            .query_all(by().role(Role::Button).label("Characters"))
            .last()
            .expect("the Characters choice");
        harness.hover_at(choice.rect().center());
        for _ in 0..120 {
            harness.step();
            if screen_has(&harness, NO_CHARACTERS) {
                break;
            }
        }
        assert!(screen_has(&harness, NO_CHARACTERS));
        click_button(&mut harness, "Characters");
        assert!(matches!(stored_stock(&env), PlanStock::Pasted));
        assert_eq!(multiline_count(&harness), 1);
    }
}
