//! Acceptance tests for the Assets table on the Assets page: grouping, the optional Forge price
//! columns and their saved choices, the age of the oldest data, row clicks, and the app-wide value
//! price seen by the table and the tree in the same frame. The game data is the build 3607705
//! fixture; the login and the market are fakes, and jEve's profile is a made-up file in a temp
//! folder. The clock is fixed at 1,000,000, and the held market file was published at 992,800, two
//! hours before it.
#[cfg(test)]
mod tests {

    use std::collections::BTreeSet;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use crate::ui::{click, find, hover, shown, until, wait_for_worker};
    use egui::{Event, Id, Key, Modifiers, PointerButton, Rect, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use eve_means_of_profit::build::prices::Prices;
    use eve_means_of_profit::session::{EveAccess, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::stock::{Asset, CharacterAssets};
    use mop_esi::character_data::{CharacterData, Fetched, Kind, OwnedAssets, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_esi::saved;
    use mop_market::book::PriceRule;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::Store;
    use rusqlite::Connection;
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    /// When the held market file was published: two hours before the clock.
    const PUBLISHED_AT: i64 = 992_800;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const MAIN: u64 = 2_112_000_001;
    const JITA_4_4: i64 = 60_003_760;
    const HOME_FORT: i64 = 1_035_466_617_946;
    const REFUSED: i64 = 1_035_466_617_999;
    const RAM: u32 = 11_481;
    const RIFTER: u32 = 587;
    const RIFTER_ITEM: i64 = 9_001;
    const RAM_IN_RIFTER: i64 = 9_002;
    const JITA_4_4_NAME: &str = "Jita IV - Moon 4 - Caldari Navy Assembly Plant";
    const JITA_4_4_SHORT: &str = "Jita 4-4";
    const DASH: &str = "–";

    /// The acceptance file's rows. R.A.M. sells at 480.00 and buys at 450.00; the Rifter sells at
    /// 505,000.00 and has no buy row.
    const RAM_SELL: &str = "10000002|11481|false,479.2,520,478.6,0,481,9000,12,480,1";
    const RAM_BUY: &str = "10000002|11481|true,448,450,440,0,447,4000,6,449,1";
    const RIFTER_SELL: &str = "10000002|587|false,503000,600000,500000,0,502000,20,4,505000,1";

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

    /// A market file with the given rows, counting the requests made to it.
    #[derive(Clone)]
    struct CountingForge {
        requests: Arc<Mutex<usize>>,
        body: Arc<String>,
    }

    impl CountingForge {
        fn with_rows(rows: &[&str]) -> Self {
            let mut body = String::from(
                "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n",
            );
            for row in rows {
                body.push_str(row);
                body.push('\n');
            }
            Self {
                requests: Arc::new(Mutex::new(0)),
                body: Arc::new(body),
            }
        }

        fn all_rows() -> Self {
            Self::with_rows(&[RAM_SELL, RAM_BUY, RIFTER_SELL])
        }
    }

    impl BytesHttp for CountingForge {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            *self.requests.lock().unwrap_or_else(PoisonError::into_inner) += 1;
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
                last_modified: Some("Mon, 12 Jan 1970 11:46:40 GMT".to_owned()),
                retry_after: None,
                body,
            })
        }
    }

    /// A login with the characters given and a jEve folder, counting the refreshes it is asked for.
    #[derive(Clone)]
    struct FakeEve {
        characters: Vec<Character>,
        jeve: Option<PathBuf>,
        refreshes: Arc<Mutex<usize>>,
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
            *self
                .refreshes
                .lock()
                .unwrap_or_else(PoisonError::into_inner) += 1;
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

    /// A data folder with the game data imported, the store's clock check done, and the structure
    /// names EVE gave: Home Fort is Fort Alpha in Jita, the other one is refused.
    struct Env {
        _dir: TempDir,
        data: PathBuf,
        cache: PathBuf,
    }

    fn test_env() -> Env {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(data.join("esi")).expect("the data folder");
        import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
        let mut store = store_of(&data);
        let mut settings = store.settings().expect("settings");
        settings.last_sde_check = Some(NOW);
        store.save_settings(&settings).expect("settings saved");
        store
            .set_structure_name(HOME_FORT, "Home Fort", NOW)
            .expect("the typed name saved");
        let places = format!(
            "{{\"version\":1,\"structures\":{{\
             \"{HOME_FORT}\":{{\"name\":\"Fort Alpha\",\"system_id\":30000142,\"refused\":false,\"checked_at\":990000}},\
             \"{REFUSED}\":{{\"name\":null,\"system_id\":null,\"refused\":true,\"checked_at\":999000}}}}}}"
        );
        fs::write(data.join("esi").join("places.json"), places).expect("places written");
        Env {
            _dir: dir,
            data,
            cache,
        }
    }

    fn store_of(data: &Path) -> Store {
        Store::open(&data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store
    }

    /// Main's login data: 40 in Jita 4-4, a Rifter in Jita 4-4 holding 10, 120 in Home Fort and 3
    /// in the refused structure. `extra` adds more assets.
    fn main_data(extra: Vec<Asset>) -> CharacterData {
        let mut assets = vec![
            asset(1, RAM, JITA_4_4, "Hangar", 40, false),
            asset(2, RAM, HOME_FORT, "Hangar", 120, false),
            asset(3, RAM, REFUSED, "Hangar", 3, false),
            asset(RIFTER_ITEM, RIFTER, JITA_4_4, "Hangar", 1, true),
            asset(RAM_IN_RIFTER, RAM, RIFTER_ITEM, "Cargo", 10, false),
        ];
        assets.extend(extra);
        let stock = CharacterAssets {
            character_id: i64::try_from(MAIN).expect("an id that fits"),
            updated: Some(990_000),
            assets,
        };
        CharacterData {
            character_id: MAIN,
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets: stock,
                    names: Default::default(),
                },
                fetched_at: 990_000,
                last_modified: None,
                expires: None,
            }),
            orders: None,
            jobs: None,
            wallet: None,
            contracts: None,
        }
    }

    fn asset(
        item_id: i64,
        type_id: u32,
        location_id: i64,
        flag: &str,
        quantity: u64,
        singleton: bool,
    ) -> Asset {
        Asset {
            item_id,
            type_id,
            location_id,
            flag: Some(flag.to_owned()),
            quantity,
            singleton,
        }
    }

    /// A jEve profile folder: Alt holds 60 in Jita 4-4, Hauler holds 5 there and has no update time.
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
            .expect("the fixture builds");
        drop(connection);
        folder
    }

    /// Saves the app-wide `Value items at` price.
    fn set_value_price(env: &Env, rule: PriceRule) {
        store_of(&env.data)
            .set_value_price(rule)
            .expect("the value price saved");
    }

    /// Asks the market for the file and waits until the fake's file is held. On giving up, the
    /// panic says what the refresh was doing: queued or running, stopped with the worker, or
    /// failed with its answer, and how long the wait lasted.
    fn fetch_market(harness: &mut Harness<'static, App>) {
        {
            let shared = harness.state_mut().shared_mut();
            let market = Arc::clone(&shared.market);
            market.refresh(&shared.worker, NOW, true);
        }
        let waited = Instant::now();
        for _ in 0..500 {
            harness.run();
            if harness.state_mut().shared_mut().market.held().published_at == Some(PUBLISHED_AT) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let market = Arc::clone(&harness.state_mut().shared_mut().market);
        panic!(
            "the market file did not arrive: waited {:.1} s, running {}, stopped {}, \
             last failure {:?}",
            waited.elapsed().as_secs_f32(),
            market.running(),
            market.stopped(),
            market.last_failure()
        );
    }

    /// Opens the app on the Assets page with the login and jEve data the tests above describe. The
    /// window is wide enough for the table's base columns to show without sideways scrolling.
    fn start(
        env: &Env,
        jeve: &TempDir,
        extra: Vec<Asset>,
        forge: CountingForge,
    ) -> (Harness<'static, App>, Arc<Mutex<usize>>) {
        saved::save_character(&env.data.join("esi"), &main_data(extra)).expect("Main saved");
        let refreshes = Arc::new(Mutex::new(0));
        let eve = FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: Some(jeve.path().to_path_buf()),
            refreshes: Arc::clone(&refreshes),
        };
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(eve),
            market: Box::new(crate::offline::Offline),
        };
        let mut harness = Harness::builder()
            .with_size(vec2(2400.0, 900.0))
            .with_max_steps(crate::SETTLE_STEPS)
            .build_eframe(move |cc| {
                let mut app = crate::ui::start_on_today(&cc.egui_ctx, config);
                // Waits for the start-up reads before the first frame, so the first frame records
                // the net worth baseline and queues no price-copy job on the worker ahead of the
                // market download below.
                wait_for_worker(app.shared_mut());
                app
            });
        crate::ui::no_images(&mut harness);
        harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(forge)));
        until(&mut harness, "the saved data", |h| {
            !shown(h, "Loading character data…")
        });
        fetch_market(&mut harness);
        click(&mut harness, "Assets");
        crate::ui::wait_for_reads(&mut harness);
        (harness, refreshes)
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

    /// The x where the Items card begins.
    fn items_split(harness: &Harness<'_, App>) -> f32 {
        find(harness, "Items")
            .expect("the Items title")
            .rect()
            .min
            .x
            - 10.0
    }

    /// The bottom of the Items title: rows sit below it.
    fn items_top(harness: &Harness<'_, App>) -> f32 {
        find(harness, "Items")
            .expect("the Items title")
            .rect()
            .max
            .y
    }

    /// The Places card title's bottom.
    fn places_top(harness: &Harness<'_, App>) -> f32 {
        find(harness, "Places")
            .expect("the Places title")
            .rect()
            .max
            .y
    }

    /// The Places row labelled `label`: its anchor and the non-empty texts to its right on the
    /// same line.
    fn place_row(harness: &Harness<'_, App>, label: &str) -> (Rect, Vec<String>) {
        let split = items_split(harness);
        let top = places_top(harness);
        let anchor = harness
            .query_all_by_label(label)
            .map(|node| node.rect())
            .find(|rect| rect.center().x < split && rect.center().y > top)
            .unwrap_or_else(|| panic!("no Places row labelled {label}"));
        let cells = line_cells(harness, anchor, 0.0, split);
        (anchor, cells)
    }

    /// The texts on the same line as `anchor`, to its right, between `left` and `right`.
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

    /// The Items rows labelled `label`, top to bottom, each with its cells to the right.
    fn table_rows(harness: &Harness<'_, App>, label: &str) -> Vec<(Rect, Vec<String>)> {
        let split = items_split(harness);
        let top = items_top(harness);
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

    /// The first Items row labelled `label`.
    fn table_row(harness: &Harness<'_, App>, label: &str) -> (Rect, Vec<String>) {
        table_rows(harness, label)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no Items row labelled {label}"))
    }

    /// A primary click at `pos`: the pointer moves there, then presses and releases.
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

    /// Clicks the first Items row labelled `label`.
    fn click_table(harness: &mut Harness<'_, App>, label: &str, pick: usize) {
        let split = items_split(harness);
        let top = items_top(harness);
        let rect = harness
            .query_all_by_label(label)
            .map(|node| node.rect())
            .filter(|rect| rect.center().x > split && rect.center().y > top)
            .nth(pick)
            .unwrap_or_else(|| panic!("no Items row labelled {label}"));
        click_at(harness, rect.center());
        harness.run();
    }

    /// Clicks a node with the given role and label, hovering it first so the click lands.
    fn click_role_label(harness: &mut Harness<'_, App>, role: egui::accesskit::Role, label: &str) {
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

    fn choose_group(harness: &mut Harness<'_, App>, current: &str, option: &str) {
        click(harness, current);
        click_role_label(harness, egui::accesskit::Role::Button, option);
        harness.run();
    }

    #[test]
    fn grouping_by_character_lists_the_owners_and_their_values_in_name_order() {
        let env = test_env();
        let jeve = jeve_profile();
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();
        choose_group(&mut harness, "Group None", "Character");

        let mut last = f32::MIN;
        for (label, volume, value) in [
            ("Main", "27,296", "588,040"),
            ("Alt", "2.4", "28,800"),
            ("Hauler", "0.2", "2,400"),
        ] {
            let (rect, cells) = table_row(&harness, label);
            assert!(
                rect.center().y > last,
                "{label} is below the group before it"
            );
            last = rect.center().y;
            assert_eq!(cells.last().map(String::as_str), Some(value), "{label}");
            assert!(
                cells.iter().any(|cell| cell == volume),
                "{label} sums its volume: {cells:?}"
            );
        }

        // Each group is open on its stacks: Alt's 60 R.A.M. is under Alt.
        let alt_rows = table_rows(&harness, "R.A.M.- Robotics");
        let alt_stack = alt_rows
            .iter()
            .find(|(_, cells)| cells.iter().any(|cell| cell == "Alt"))
            .expect("Alt's stack");
        assert!(alt_stack.1.iter().any(|cell| cell == "60"));
        assert!(alt_stack.1.iter().any(|cell| cell == "28,800"));
        let tip = hover(&mut harness, JITA_4_4_SHORT);
        assert!(
            tip.iter().any(|text| text == JITA_4_4_NAME),
            "the short place shows the full name on hover: {tip:?}"
        );
    }

    #[test]
    fn grouping_by_item_sums_units_and_value_and_a_missing_price_shows_a_dash() {
        let env = test_env();
        let jeve = jeve_profile();
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();
        choose_group(&mut harness, "Group None", "Item");

        let groups = table_rows(&harness, "R.A.M.- Robotics");
        let (ram_rect, ram) = groups.first().expect("the R.A.M. group row").clone();
        for cell in ["238", "9.52", "114,240"] {
            assert!(
                ram.iter().any(|text| text == cell),
                "R.A.M. group has {cell}: {ram:?}"
            );
        }
        let groups = table_rows(&harness, "Rifter");
        let rifter = groups.first().expect("the Rifter group row").1.clone();
        assert!(ram_rect.center().y > 0.0);
        assert!(rifter.iter().any(|cell| cell == "27,289"));
        assert!(rifter.iter().any(|cell| cell == "505,000"));

        let second = test_env();
        let second_jeve = jeve_profile();
        let (mut harness, _) = start(
            &second,
            &second_jeve,
            Vec::new(),
            CountingForge::with_rows(&[RAM_SELL, RAM_BUY]),
        );
        harness.run();
        choose_group(&mut harness, "Group None", "Item");
        let (_, rifter) = table_row(&harness, "Rifter");
        assert!(
            rifter.iter().any(|cell| cell == DASH),
            "a group with nothing priced shows a dash: {rifter:?}"
        );
        assert!(rifter.iter().any(|cell| cell == " +"));
        let tip = hover(&mut harness, " +");
        assert!(
            tip.iter().any(|text| text == "1 unpriced"),
            "the marker names the unpriced count: {tip:?}"
        );
    }

    #[test]
    fn optional_price_columns_tick_save_reload_and_clear() {
        let env = test_env();
        let jeve = jeve_profile();
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();
        assert!(
            !shown(&harness, "Forge sell min"),
            "no price column at start"
        );

        click(&mut harness, "Columns Standard");
        for label in ["Forge sell min", "Forge buy max", "Forge sell average"] {
            click_role_label(&mut harness, egui::accesskit::Role::CheckBox, label);
        }
        // The popover stays open while ticking: its checkbox is still drawn beside the header.
        assert_eq!(
            harness
                .query_all_by_label("Forge sell min")
                .filter(|node| node.accesskit_node().role() == egui::accesskit::Role::CheckBox)
                .count(),
            1
        );
        harness.key_press(Key::Escape);
        harness.run();
        let columns_key = format!("table_columns.{:016x}", Id::new("Assets").value());
        assert_eq!(
            store_of(&env.data)
                .setting(&columns_key)
                .expect("the setting reads"),
            Some("shown=forge_buy,forge_sell,sell_average".to_owned())
        );
        assert_eq!(
            store_of(&env.data)
                .setting("assets.columns")
                .expect("the old setting reads"),
            None,
            "the old setting is never written"
        );
        assert!(shown(&harness, "Columns Standard +3"));

        harness.set_size(vec2(3200.0, 900.0));
        harness.run();
        let rows = table_rows(&harness, "R.A.M.- Robotics");
        let (_, ram) = rows
            .iter()
            .find(|(_, cells)| cells.iter().any(|cell| cell == "120"))
            .expect("the 120 R.A.M. row");
        assert_eq!(
            ram,
            &vec![
                "Main".to_owned(),
                "Home Fort".to_owned(),
                "120".to_owned(),
                "4.8".to_owned(),
                "57,600".to_owned(),
                "478.60".to_owned(),
                "450.00".to_owned(),
                "479.20".to_owned(),
            ]
        );
        let (_, rifter) = table_row(&harness, "Rifter");
        assert_eq!(
            rifter,
            vec![
                "Main",
                JITA_4_4_SHORT,
                "1",
                "27,289",
                "505,000",
                "500,000",
                DASH,
                "503,000",
            ]
        );

        // A new app on the same data shows the saved columns.
        drop(harness);
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();
        for label in ["Forge sell min", "Forge buy max", "Forge sell average"] {
            assert!(shown(&harness, label), "{label} is shown again");
        }

        // Unticking all clears the setting.
        click(&mut harness, "Columns Standard +3");
        for label in ["Forge sell min", "Forge buy max", "Forge sell average"] {
            click_role_label(&mut harness, egui::accesskit::Role::CheckBox, label);
        }
        harness.key_press(Key::Escape);
        harness.run();
        assert_eq!(
            store_of(&env.data)
                .setting(&columns_key)
                .expect("the setting reads"),
            Some(String::new())
        );
        assert_eq!(
            store_of(&env.data)
                .setting("assets.columns")
                .expect("the old setting reads"),
            None
        );
    }

    #[test]
    fn an_older_price_choice_is_taken_over_and_a_new_choice_wins() {
        let env = test_env();
        let jeve = jeve_profile();
        let mut store = store_of(&env.data);
        store
            .set_setting("assets.columns", "forge_sell")
            .expect("the old setting saves");
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();
        until(&mut harness, "the older price column", |h| {
            shown(h, "Forge sell min")
        });
        assert!(!shown(&harness, "Forge buy max"));
        assert_eq!(
            store_of(&env.data)
                .setting("assets.columns")
                .expect("the old setting reads"),
            Some("forge_sell".to_owned())
        );

        click(&mut harness, "Columns Standard +1");
        click_role_label(
            &mut harness,
            egui::accesskit::Role::CheckBox,
            "Forge buy max",
        );
        harness.key_press(Key::Escape);
        harness.run();
        assert!(shown(&harness, "Forge sell min"));
        assert!(shown(&harness, "Forge buy max"));
        drop(harness);

        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();
        assert!(shown(&harness, "Forge sell min"));
        assert!(shown(&harness, "Forge buy max"));
        assert_eq!(
            store_of(&env.data)
                .setting("assets.columns")
                .expect("the old setting reads"),
            Some("forge_sell".to_owned()),
            "the old setting stays untouched"
        );
    }

    #[test]
    fn choosing_character_saves_the_group_and_the_age_hover_marks_j_eve() {
        let env = test_env();
        let jeve = jeve_profile();
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();
        choose_group(&mut harness, "Group None", "Character");

        assert_eq!(
            store_of(&env.data)
                .setting("assets.group")
                .expect("the group reads"),
            Some("character".to_owned())
        );
        let tip = hover(&mut harness, "Updated 2 h ago");
        let hovered = tip.join("\n");
        for line in [
            "Main: 2 h ago",
            "Alt (jEve): 3 days ago",
            "Hauler (jEve): Not updated yet",
        ] {
            assert!(hovered.contains(line), "{line:?} in {hovered:?}");
        }
    }

    #[test]
    fn a_click_on_the_rifter_stack_picks_the_rifter() {
        let env = test_env();
        let jeve = jeve_profile();
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();

        click_table(&mut harness, "Rifter", 0);
        assert_eq!(
            harness.state_mut().shared_mut().selection.item,
            Some(RIFTER)
        );
    }

    #[test]
    fn the_highest_buy_price_changes_the_table_and_the_tree_in_the_same_frame() {
        let env = test_env();
        let jeve = jeve_profile();
        set_value_price(&env, PriceRule::HighestBuy);
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();
        click(&mut harness, "Expand all");
        harness.run();

        let rows = table_rows(&harness, "R.A.M.- Robotics");
        let (_, home) = rows
            .iter()
            .find(|(_, cells)| cells.iter().any(|cell| cell == "Home Fort"))
            .expect("the Home Fort R.A.M. row");
        assert_eq!(home.last().map(String::as_str), Some("54,000"));

        let (rect, tree) = place_row(&harness, "Home Fort");
        let split = items_split(&harness);
        assert!(rect.center().x < split, "the row is in the Places card");
        assert!(
            tree.iter().any(|cell| cell == "54,000"),
            "the Places row shows the new value: {tree:?}"
        );
    }

    #[test]
    fn with_stock_and_game_data_the_page_draws_no_empty_state() {
        let env = test_env();
        let jeve = jeve_profile();
        let (mut harness, _) = start(&env, &jeve, Vec::new(), CountingForge::all_rows());
        harness.run();

        let (_, ram) = table_row(&harness, "R.A.M.- Robotics");
        assert!(!ram.is_empty(), "the assets table shows");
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
    }
}
