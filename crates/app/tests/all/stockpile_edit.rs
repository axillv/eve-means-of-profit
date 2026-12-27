//! Acceptance tests for the stockpile editor: the fields and their errors, targets, includes, the
//! filters, the store's refusals, the recent places, and the snapshot for the owner.

#[cfg(test)]
mod tests {
    use crate::ui::{click, shown, snapshot, top, until};
    use egui::accesskit::Role;
    use egui::vec2;
    use egui::{Key, Modifiers};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use eve_means_of_profit::session::{EveAccess, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::freight::RateCard;
    use mop_core::reserve::ShortMode;
    use mop_core::stock::{Asset, CharacterAssets};
    use mop_core::stockpile::{
        Characters, DEFAULT_WARN_UNDER, Filter, Include, Place, Source, Stockpile, Target,
    };
    use mop_esi::character_data::{CharacterData, Fetched, Kind, OwnedAssets, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_esi::saved;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, RouteKind, import};
    use mop_store::Store;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::PathBuf;
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const MAIN: u64 = 2_112_000_001;
    const JITA_4_4: i64 = 60_003_760;
    const HOME_FORT: i64 = 1_035_466_617_946;
    const TRITANIUM: u32 = 34;
    const HOBGOBLIN_II: u32 = 2_456;
    const THE_FORGE: u32 = 10_000_002;

    fn fixture() -> PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
    }

    /// A copy of the fixture with Domain, which the shared one does not hold.
    fn fixture_with_domain(dir: &std::path::Path) -> PathBuf {
        let source = dir.join("fixture");
        copy_dir(&fixture(), &source).expect("the fixture copies");
        let regions = source.join("mapRegions.jsonl");
        let mut content = fs::read_to_string(&regions).expect("the regions file");
        content.push_str("\n{\"_key\": 10000043, \"name\": {\"en\": \"Domain\"}}\n");
        fs::write(&regions, content).expect("Domain is added");
        source
    }

    fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy_dir(&entry.path(), &target)?;
            } else {
                fs::copy(entry.path(), target)?;
            }
        }
        Ok(())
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

    /// The price file: no plan asks for a price here, so an empty body is enough.
    struct NoPrices;

    impl BytesHttp for NoPrices {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(b"what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n")
                .map_err(|error| MarketError::Network(error.to_string()))?;
            let body = encoder
                .finish()
                .map_err(|error| MarketError::Network(error.to_string()))?;
            Ok(BytesResponse {
                status: 200,
                etag: Some("\"stockpile-edit\"".to_owned()),
                last_modified: Some("Mon, 12 Jan 1970 13:46:40 GMT".to_owned()),
                retry_after: None,
                body,
            })
        }
    }

    /// A data folder with the game data imported, the user's store, and Home Fort's name.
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
        let source = fixture_with_domain(dir.path());
        import(&source, &data.join("sde.sqlite")).expect("the fixture imports");
        let mut store = Store::open(&data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let mut settings = store.settings().expect("settings");
        settings.last_sde_check = Some(NOW);
        store.save_settings(&settings).expect("settings saved");
        let places = r#"{"version":1,"structures":{"1035466617946":{"name":"Home Fort","system_id":null,"refused":false,"checked_at":900000}}}"#;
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

    /// Main's assets: Tritanium 25 in Jita, saved at the clock.
    fn save_main(env: &Env) {
        let assets = CharacterAssets {
            character_id: i64::try_from(MAIN).expect("an id that fits"),
            updated: Some(NOW),
            assets: vec![Asset {
                item_id: 1,
                type_id: TRITANIUM,
                location_id: JITA_4_4,
                flag: Some("Hangar".to_owned()),
                quantity: 25,
                singleton: false,
            }],
        };
        let data = CharacterData {
            character_id: MAIN,
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets,
                    names: BTreeMap::new(),
                },
                fetched_at: NOW,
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

    /// Kit with targets Tritanium 60 and Hobgoblin II 10, counting every character's assets in
    /// Jita.
    fn kit(env: &Env) -> i64 {
        stockpile(
            env,
            "Kit",
            None,
            &[(TRITANIUM, 60), (HOBGOBLIN_II, 10)],
            vec![filter()],
        )
    }

    /// Weekly, including Kit three times.
    fn weekly(env: &Env, kit: i64) -> i64 {
        let id = store(env)
            .create_stockpile("Weekly", Some("Drones"))
            .expect("Weekly is made");
        let mut store = store(env);
        store
            .save_stockpile(&Stockpile {
                id,
                name: "Weekly".to_owned(),
                group: Some("Drones".to_owned()),
                multiplier: 1,
                targets: Vec::new(),
                includes: vec![Include {
                    stockpile_id: kit,
                    count: 3,
                }],
                filters: Vec::new(),
                warn_under: DEFAULT_WARN_UNDER,
                freight: None,
                materials_at: Place::Everywhere,
            })
            .expect("Weekly is saved");
        id
    }

    fn stockpile(
        env: &Env,
        name: &str,
        group: Option<&str>,
        targets: &[(u32, u64)],
        filters: Vec<Filter>,
    ) -> i64 {
        let id = store(env)
            .create_stockpile(name, group)
            .expect("the stockpile is made");
        let mut store = store(env);
        store
            .save_stockpile(&Stockpile {
                id,
                name: name.to_owned(),
                group: group.map(str::to_owned),
                multiplier: 1,
                targets: targets
                    .iter()
                    .map(|(type_id, units)| Target {
                        type_id: *type_id,
                        units: *units,
                        ignore_multiplier: false,
                        ..Target::default()
                    })
                    .collect(),
                includes: Vec::new(),
                filters,
                warn_under: DEFAULT_WARN_UNDER,
                freight: None,
                materials_at: Place::Everywhere,
            })
            .expect("the stockpile is saved");
        id
    }

    fn start(env: &Env) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(FakeEve {
                characters: vec![character(MAIN, "Main")],
            }),
            market: Box::new(NoPrices),
        };
        let mut harness = crate::ui::start_app(vec2(1280.0, 720.0), config);
        harness
            .state_mut()
            .show_page(eve_means_of_profit::rail::Page::Stockpiles);
        crate::ui::wait_for_app(&mut harness);
        harness
    }

    fn loaded(harness: &mut Harness<'_, App>) {
        until(harness, "the saved data", |h| {
            !shown(h, "Loading character data…")
        });
    }

    /// Clicks the text field with this caption, selects what it holds and types `text`.
    fn type_into(harness: &mut Harness<'_, App>, caption: &str, nth: usize, text: &str) {
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.scroll_to_me();
        }
        harness.run_steps(2);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.hover();
        }
        harness.run_steps(2);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.click();
        }
        harness.run_steps(2);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.type_text(text);
        }
        harness.run_steps(3);
    }

    fn disabled(harness: &Harness<'_, App>, label: &str) -> bool {
        harness
            .get_all_by_label(label)
            .find(|node| node.accesskit_node().role() == Role::Button)
            .expect("a button")
            .accesskit_node()
            .is_disabled()
    }

    fn checkbox_node<'h>(
        harness: &'h Harness<'_, App>,
        label: &'h str,
        nth: usize,
    ) -> egui_kittest::Node<'h> {
        harness
            .query_all_by_label(label)
            .filter(|node| node.accesskit_node().role() == Role::CheckBox)
            .nth(nth)
            .unwrap_or_else(|| panic!("no checkbox {nth} labelled {label:?}"))
    }

    fn checkbox_disabled(harness: &Harness<'_, App>, label: &str, nth: usize) -> bool {
        checkbox_node(harness, label, nth)
            .accesskit_node()
            .is_disabled()
    }

    /// Toggles the nth checkbox with this label.
    fn toggle_nth(harness: &mut Harness<'_, App>, label: &str, nth: usize) {
        checkbox_node(harness, label, nth).scroll_to_me();
        harness.run_steps(2);
        checkbox_node(harness, label, nth).click_accesskit();
        harness.run_steps(3);
    }

    /// Toggles the first checkbox with this label.
    fn toggle(harness: &mut Harness<'_, App>, label: &str) {
        toggle_nth(harness, label, 0);
    }

    /// Clicks the last node with this label, which is the one in the editor rather than the page
    /// behind it.
    fn click_last(harness: &mut Harness<'_, App>, label: &str) {
        let node = harness.get_all_by_label(label).last();
        let node = node.unwrap_or_else(|| panic!("no node labelled {label:?}"));
        node.scroll_to_me();
        harness.run_steps(2);
        harness
            .get_all_by_label(label)
            .last()
            .expect("the same node")
            .click();
        harness.run_steps(3);
    }

    fn stored(env: &Env, id: i64) -> Stockpile {
        store(env).stockpile(id).expect("readable").expect("there")
    }

    #[test]
    fn a_new_stockpile_is_saved_with_targets_includes_and_one_filter() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let _weekly = weekly(&env, kit_id);
        let mut harness = start(&env);
        loaded(&mut harness);

        click(&mut harness, "+ Stockpile");
        assert!(shown(&harness, "Edit stockpile"));
        type_into(&mut harness, "Name", 0, "Drones");
        click(&mut harness, "Group No group");
        type_into(&mut harness, "Group name", 0, "Ships");
        click(&mut harness, "Group Ships");
        assert!(!shown(&harness, "Group name"));
        type_into(&mut harness, "Multiplier", 0, "2");

        type_into(&mut harness, "Search items", 0, "hobgoblin ii");
        click(&mut harness, "Hobgoblin II");
        type_into(&mut harness, "Units", 0, "10");
        click(&mut harness, "Target Hobgoblin II Typed");
        assert!(shown(&harness, "Fixed"));
        click(&mut harness, "Fixed");

        type_into(&mut harness, "Search items", 0, "tritanium");
        click(&mut harness, "Tritanium");
        type_into(&mut harness, "Units", 1, "5000");

        click_last(&mut harness, "+ Stockpile");
        click_last(&mut harness, "Kit");
        type_into(&mut harness, "Count", 0, "2");

        click(&mut harness, "+ Filter");
        toggle(&mut harness, "All characters");
        toggle(&mut harness, "Main");
        click(&mut harness, "Place All");
        type_into(&mut harness, "Search places", 0, "for");
        click(&mut harness, "The Forge");
        toggle(&mut harness, "Jobs");

        click(&mut harness, "Save");
        until(&mut harness, "the editor to close", |h| {
            !shown(h, "Edit stockpile")
        });

        let drones = store(&env)
            .stockpiles()
            .expect("the stockpiles")
            .into_iter()
            .find(|stockpile| stockpile.name == "Drones")
            .expect("Drones was saved");
        assert_eq!(
            drones,
            Stockpile {
                id: drones.id,
                name: "Drones".to_owned(),
                group: Some("Ships".to_owned()),
                multiplier: 2,
                targets: vec![
                    Target {
                        type_id: TRITANIUM,
                        units: 5_000,
                        ignore_multiplier: false,
                        ..Target::default()
                    },
                    Target {
                        type_id: HOBGOBLIN_II,
                        units: 10,
                        ignore_multiplier: true,
                        ..Target::default()
                    },
                ],
                includes: vec![Include {
                    stockpile_id: kit_id,
                    count: 2,
                }],
                filters: vec![Filter {
                    characters: Characters::Only(BTreeSet::from([i64::try_from(MAIN).unwrap()])),
                    place: Place::Region(THE_FORGE),
                    sources: BTreeSet::from([Source::Assets, Source::Jobs]),
                }],
                warn_under: DEFAULT_WARN_UNDER,
                freight: None,
                materials_at: Place::Everywhere,
            }
        );
    }

    #[test]
    fn a_multiplier_or_units_out_of_range_shows_its_error_and_disables_save() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");

        type_into(&mut harness, "Multiplier", 0, "0");
        assert!(shown(&harness, "Multiplier: a whole number from 1"));
        assert!(disabled(&harness, "Save"));

        type_into(&mut harness, "Multiplier", 0, "1.5");
        assert!(shown(&harness, "Multiplier: a whole number from 1"));
        assert!(disabled(&harness, "Save"));

        type_into(&mut harness, "Multiplier", 0, "1");
        type_into(&mut harness, "Units", 0, "0");
        assert!(shown(&harness, "Units: a whole number from 1"));
        assert!(disabled(&harness, "Save"));

        type_into(&mut harness, "Units", 0, "60");
        assert!(!disabled(&harness, "Save"));
        assert_eq!(stored(&env, kit_id).multiplier, 1);
    }

    #[test]
    fn including_a_stockpile_that_includes_this_one_is_refused() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let _weekly = weekly(&env, kit_id);
        let before = stored(&env, kit_id);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");

        harness
            .get_all_by_label("+ Stockpile")
            .last()
            .expect("the editor's add button")
            .scroll_to_me();
        harness.run_steps(2);
        harness
            .get_all_by_label("+ Stockpile")
            .last()
            .expect("the editor's add button")
            .click_accesskit();
        harness.run_steps(3);
        click_last(&mut harness, "Weekly");
        click(&mut harness, "Save");
        until(&mut harness, "the refusal", |h| {
            shown(h, "includes itself: Kit → Weekly → Kit")
        });
        assert!(shown(&harness, "Edit stockpile"));
        assert_eq!(stored(&env, kit_id), before);
    }

    #[test]
    fn a_filter_needs_a_source_and_a_character() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");

        toggle(&mut harness, "Assets");
        click(&mut harness, "Save");
        until(&mut harness, "the source refusal", |h| {
            shown(h, "a filter needs at least one source")
        });

        toggle(&mut harness, "Assets");
        toggle(&mut harness, "All characters");
        click(&mut harness, "Save");
        until(&mut harness, "the character refusal", |h| {
            shown(h, "a character filter needs at least one character")
        });
        assert!(shown(&harness, "Edit stockpile"));
        assert_eq!(
            stored(&env, kit_id).filters[0].sources,
            BTreeSet::from([Source::Assets])
        );
    }

    #[test]
    fn recent_places_are_kept_and_survive_a_restart() {
        let env = env();
        save_main(&env);
        kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");
        click(&mut harness, "+ Filter");
        click(&mut harness, "Place All");
        type_into(&mut harness, "Search places", 0, "for");
        click(&mut harness, "The Forge");
        click(&mut harness, "Place The Forge");
        type_into(&mut harness, "Search places", 0, "dom");
        click(&mut harness, "Domain");

        click(&mut harness, "+ Filter");
        click(&mut harness, "Place All");
        assert!(shown(&harness, "Domain"));
        assert!(shown(&harness, "The Forge"));
        assert!(top(&harness, "Domain") < top(&harness, "The Forge"));

        drop(harness);
        let mut again = start(&env);
        loaded(&mut again);
        click(&mut again, "Kit");
        click(&mut again, "Edit");
        click(&mut again, "+ Filter");
        click(&mut again, "Place All");
        assert!(shown(&again, "Domain"));
        assert!(shown(&again, "The Forge"));
        assert!(top(&again, "Domain") < top(&again, "The Forge"));
    }

    #[test]
    fn a_known_structure_is_found_by_its_label_and_saved_as_a_location() {
        let env = env();
        save_main(&env);
        let spare = stockpile(&env, "Spare", None, &[], Vec::new());
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Spare");
        click(&mut harness, "Edit");
        click(&mut harness, "+ Filter");
        click(&mut harness, "Place All");
        type_into(&mut harness, "Search places", 0, "home");
        click(&mut harness, "Home Fort");
        click(&mut harness, "Save");
        until(&mut harness, "the editor to close", |h| {
            !shown(h, "Edit stockpile")
        });
        let saved = stored(&env, spare);
        assert_eq!(saved.filters[0].place, Place::Location(HOME_FORT));
    }

    #[test]
    fn a_small_window_keeps_the_item_search_and_its_matches_in_view() {
        let env = env();
        save_main(&env);
        let mut harness = start(&env);
        harness.set_size(vec2(840.0, 509.0));
        loaded(&mut harness);
        click(&mut harness, "+ Stockpile");
        type_into(&mut harness, "Search items", 0, "tritanium");
        harness.run_steps(20);
        // The window's body ends above its buttons.
        let bottom = harness.get_by_label("Save").rect().top();
        let found = harness.get_by_label("Tritanium").rect();
        assert!(found.top() > 50.0 && found.bottom() < bottom, "{found:?}");
        click(&mut harness, "Tritanium");
        harness.run_steps(20);
        let field = harness
            .query_all_by_label("Search items")
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .expect("the search field")
            .rect();
        assert!(field.top() > 50.0 && field.bottom() < bottom, "{field:?}");
    }

    #[test]
    fn a_target_that_follows_a_hub_is_saved_and_shown_again() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let hub_id = store(&env).add_hub("Amamake").expect("a hub");
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");
        click(&mut harness, "Target Tritanium Typed");
        click(&mut harness, "Amamake");
        assert!(shown(&harness, "Target Tritanium Amamake"));
        click(&mut harness, "Save");
        until(&mut harness, "the editor to close", |h| {
            !shown(h, "Edit stockpile")
        });
        let saved = stored(&env, kit_id);
        let target = saved
            .targets
            .iter()
            .find(|target| target.type_id == TRITANIUM)
            .expect("the Tritanium target");
        assert_eq!(target.follows, Some(hub_id));
        assert_eq!(target.units, 60);
        assert!(!target.ignore_multiplier);

        click(&mut harness, "Edit");
        assert!(shown(&harness, "Target Tritanium Amamake"));
        click(&mut harness, "Cancel");
    }

    #[test]
    fn a_fixed_target_round_trips() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");
        type_into(&mut harness, "Multiplier", 0, "2");
        click(&mut harness, "Target Tritanium Typed");
        click(&mut harness, "Fixed");
        click(&mut harness, "Save");
        until(&mut harness, "the editor to close", |h| {
            !shown(h, "Edit stockpile")
        });
        let saved = stored(&env, kit_id);
        let target = saved
            .targets
            .iter()
            .find(|target| target.type_id == TRITANIUM)
            .expect("the Tritanium target");
        assert!(target.ignore_multiplier);
        assert_eq!(target.follows, None);
        assert_eq!(target.units, 60);

        click(&mut harness, "Edit");
        assert!(shown(&harness, "Target Tritanium Fixed"));
        type_into(&mut harness, "Multiplier", 0, "1");
        click(&mut harness, "Target Tritanium Fixed");
        assert!(shown(&harness, "Fixed"));
        click(&mut harness, "Fixed");
        click(&mut harness, "Save");
        until(&mut harness, "the editor to close", |h| {
            !shown(h, "Edit stockpile")
        });
        let saved = stored(&env, kit_id);
        assert_eq!(saved.multiplier, 1);
        let target = saved
            .targets
            .iter()
            .find(|target| target.type_id == TRITANIUM)
            .expect("the Tritanium target");
        assert!(target.ignore_multiplier);
    }

    #[test]
    fn warn_under_101_is_refused() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");
        type_into(&mut harness, "Warn under", 0, "101");
        assert!(shown(&harness, "Warn under: a whole number 0 to 100"));
        assert!(disabled(&harness, "Save"));
        type_into(&mut harness, "Warn under", 0, "100");
        assert!(!disabled(&harness, "Save"));
        click(&mut harness, "Save");
        until(&mut harness, "the editor to close", |h| {
            !shown(h, "Edit stockpile")
        });
        assert_eq!(stored(&env, kit_id).warn_under, 100);
    }

    #[test]
    fn freight_materials_at_and_reserved_round_trip() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let route = store(&env)
            .add_route(30_000_119, 30_000_142)
            .expect("a route");
        let service_id = store(&env)
            .add_service(
                route,
                "Alliance courier",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("a service");
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");
        click(&mut harness, "Freight Not counted");
        click(&mut harness, "Alliance courier");
        assert!(checkbox_disabled(&harness, "Build", 0));
        assert!(!checkbox_disabled(&harness, "Build", 1));
        toggle_nth(&mut harness, "Build", 1);
        click(&mut harness, "Materials at All places");
        type_into(&mut harness, "Search places", 0, "home");
        click(&mut harness, "Home Fort");
        click(&mut harness, "Reserved Left out");
        click(&mut harness, "Counted");
        click(&mut harness, "Save");
        until(&mut harness, "the editor to close", |h| {
            !shown(h, "Edit stockpile")
        });
        let saved = stored(&env, kit_id);
        assert_eq!(saved.freight, Some(service_id));
        assert_eq!(saved.materials_at, Place::Location(HOME_FORT));
        assert_eq!(
            store(&env).short_mode(kit_id).expect("the mode"),
            ShortMode::RightNow
        );
        assert!(
            saved
                .targets
                .iter()
                .find(|target| target.type_id == HOBGOBLIN_II)
                .expect("the Hobgoblin II target")
                .build
        );

        click(&mut harness, "Edit");
        assert!(shown(&harness, "Freight Alliance courier"));
        assert!(shown(&harness, "Materials at Home Fort"));
        assert!(shown(&harness, "Reserved Counted"));
        click(&mut harness, "Cancel");
    }

    #[test]
    fn delete_from_the_window_asks_first_and_closes() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");
        click(&mut harness, "Delete stockpile");
        assert!(shown(&harness, "Delete this stockpile?"));
        click(&mut harness, "Keep");
        assert!(shown(&harness, "Edit stockpile"));
        assert!(stored(&env, kit_id).name == "Kit");
        click(&mut harness, "Delete stockpile");
        click_last(&mut harness, "Delete");
        assert!(!shown(&harness, "Edit stockpile"));
        assert!(
            store(&env)
                .stockpile(kit_id)
                .expect("the store reads")
                .is_none()
        );
    }

    #[test]
    fn deleting_an_included_stockpile_is_refused_in_the_window() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let _weekly = weekly(&env, kit_id);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");
        assert!(shown(&harness, "Included in Weekly."));
        click(&mut harness, "Delete stockpile");
        click_last(&mut harness, "Delete");
        until(&mut harness, "the delete refusal", |h| {
            shown(h, "Included in Weekly.")
        });
        assert!(shown(&harness, "Edit stockpile"));
        assert!(stored(&env, kit_id).name == "Kit");
        assert!(
            store(&env)
                .stockpile(kit_id)
                .expect("the store reads")
                .is_some()
        );
    }

    #[test]
    fn cancel_and_escape_close_without_saving() {
        let env = env();
        save_main(&env);
        let kit_id = kit(&env);
        let before = stored(&env, kit_id);
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Kit");
        click(&mut harness, "Edit");
        type_into(&mut harness, "Name", 0, "Renamed");
        click(&mut harness, "Cancel");
        assert!(!shown(&harness, "Edit stockpile"));

        click(&mut harness, "Edit");
        type_into(&mut harness, "Name", 0, "Renamed");
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        assert!(!shown(&harness, "Edit stockpile"));
        assert_eq!(stored(&env, kit_id), before);
    }

    #[test]
    fn stockpile_edit_picture() {
        let env = env();
        save_main(&env);
        let id = store(&env)
            .create_stockpile("Amamake builds", Some("Amamake"))
            .expect("the stockpile is made");
        let hub_id = store(&env).add_hub("Amamake").expect("the hub is made");
        let mut saving = store(&env);
        saving
            .save_stockpile(&Stockpile {
                id,
                name: "Amamake builds".to_owned(),
                group: Some("Amamake".to_owned()),
                multiplier: 1,
                targets: vec![
                    Target {
                        type_id: TRITANIUM,
                        units: 60,
                        ..Target::default()
                    },
                    Target {
                        type_id: 35,
                        units: 1_800,
                        ..Target::default()
                    },
                    Target {
                        type_id: 2454,
                        units: 293,
                        ..Target::default()
                    },
                    Target {
                        type_id: HOBGOBLIN_II,
                        units: 10,
                        ..Target::default()
                    },
                    Target {
                        type_id: 2476,
                        units: 13,
                        ..Target::default()
                    },
                    Target {
                        type_id: 4247,
                        units: 5,
                        ..Target::default()
                    },
                    Target {
                        type_id: 11481,
                        units: 100,
                        follows: Some(hub_id),
                        ..Target::default()
                    },
                ],
                includes: Vec::new(),
                filters: vec![Filter {
                    characters: Characters::All,
                    place: Place::Everywhere,
                    sources: BTreeSet::from([Source::Assets, Source::Jobs]),
                }],
                warn_under: DEFAULT_WARN_UNDER,
                freight: None,
                materials_at: Place::Everywhere,
            })
            .expect("the stockpile is saved");
        let mut harness = start(&env);
        loaded(&mut harness);
        click(&mut harness, "Amamake builds");
        click(&mut harness, "Edit");
        assert!(shown(&harness, "Edit stockpile"));
        // The window is centred with the size of the frame before: let it settle first.
        crate::ui::wait_for_app(&mut harness);
        snapshot(&mut harness, "stockpile_edit");
    }
}
