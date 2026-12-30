//! Acceptance tests for the Setup page's Fees and skills panel and the system and tax of a facility.
//! The game data is the build 3607705 fixture, imported in each test; the store is in a temp folder.
//! The clock is fixed at 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::thread;
    use std::time::Duration;

    use egui::accesskit::Role;
    use egui::{Key, Modifiers, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use eve_means_of_profit::rail::Page;
    use eve_means_of_profit::session::{EveAccess, NoEve, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use mop_core::fees::Standing;
    use mop_core::industry::TypeId;
    use mop_core::money::Rate;
    use mop_esi::character_data::{CharacterData, Kind, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_esi::skills::{CharacterSkills, NpcStanding};
    use mop_sde::{Fetch, FetchError, Security, import};
    use mop_store::{CharacterStanding, FeeSettings, StandingKind, Store};
    use rusqlite::Connection;
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    /// The Raitaru, an engineering complex, and the four rigs that fit it for manufacturing.
    const RAITARU: TypeId = 35_825;
    const KESSA: u64 = 90_000_011;
    const TAMO: u64 = 90_000_012;
    const AMARR_STATION: i64 = 60_008_494;
    const AMARR_FULL: &str = "Amarr VIII (FromOris) - Emperor Family Academy";
    const JITA_FULL: &str = "Jita IV - Moon 4 - Caldari Navy Assembly Plant";
    const LEVEL_LABELS: [&str; 6] = ["0", "1", "2", "3", "4", "5"];

    /// The network is never used: the game data is installed and checked the same day.
    struct NoNetwork;

    impl Fetch for NoNetwork {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Network("no network in tests".to_owned()))
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Network("no network in tests".to_owned()))
        }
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

    /// A login with the characters given. The panel's reads are not started in these tests; the
    /// characters' values are seeded in the store with fresh read times, so the start-up refresh
    /// skips them.
    #[derive(Clone)]
    struct FakeEve {
        characters: Vec<Character>,
        skills: BTreeMap<TypeId, u8>,
    }

    impl FakeEve {
        fn new(characters: Vec<Character>) -> Self {
            Self {
                characters,
                skills: BTreeMap::new(),
            }
        }

        fn with_skills(mut self, skills: BTreeMap<TypeId, u8>) -> Self {
            self.skills = skills;
            self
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

        fn read_skills_and_standings(
            &mut self,
            _character_id: u64,
            _now: i64,
        ) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
            Ok((
                CharacterSkills {
                    levels: self.skills.clone(),
                    total_sp: 1_000_000,
                },
                Vec::new(),
            ))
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

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
    }

    /// A data folder with the fixture imported as the installed game data, and an empty store.
    struct Folders {
        _dir: TempDir,
        data: PathBuf,
        cache: PathBuf,
    }

    impl Folders {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let data = dir.path().join("data");
            let cache = dir.path().join("cache");
            fs::create_dir_all(&data).unwrap();
            import(&fixture(), &data.join("sde.sqlite")).unwrap();
            let folders = Self {
                _dir: dir,
                data,
                cache,
            };
            // The daily check is not due: the store says it ran today.
            let mut store = folders.store();
            let mut settings = store.settings().unwrap();
            settings.last_sde_check = Some(NOW);
            store.save_settings(&settings).unwrap();
            // The background price refresh stays off: no test here asks for prices.
            let mut history = store.history_settings().unwrap();
            history.auto_refresh = false;
            store.save_history_settings(&history).unwrap();
            folders
        }

        fn store(&self) -> Store {
            Store::open(&self.data.join("user.sqlite"), NOW)
                .unwrap()
                .store
        }

        /// Adds one NPC station to the game data, owned by `owner_id` and its faction.
        fn add_station(&self, id: i64, name: &str, owner_id: u32, faction_id: Option<u32>) {
            let db = Connection::open(self.data.join("sde.sqlite")).expect("the game data opens");
            db.execute(
                "INSERT INTO stations (id, name, system_id, owner_id, faction_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    id,
                    name,
                    30_000_142_i64,
                    i64::from(owner_id),
                    faction_id.map(i64::from)
                ],
            )
            .expect("the station is added");
        }

        /// Adds Amarr VIII, owned by the Emperor Family and the Amarr Empire, to the game data.
        fn add_amarr_station(&self) {
            self.add_station(AMARR_STATION, AMARR_FULL, 1_000_061, Some(500_003));
        }
    }

    /// The window the checks run in: tall, so that a drop-down's list fits below its box. The
    /// pictures are taken at the size the owner asked for, see [`start_at`].
    fn start(folders: &Folders) -> Harness<'static, App> {
        start_with(folders, vec2(1280.0, 1400.0), Box::new(NoEve))
    }

    fn start_with_eve(folders: &Folders, eve: Box<dyn EveAccess>) -> Harness<'static, App> {
        start_with(folders, vec2(1280.0, 1400.0), eve)
    }

    fn start_with(
        folders: &Folders,
        size: egui::Vec2,
        eve: Box<dyn EveAccess>,
    ) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: folders.data.clone(),
            cache_dir: folders.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve,
            market: Box::new(crate::offline::Offline),
        };
        let mut harness = crate::ui::start_app(size, config);
        crate::ui::wait_for_app(&mut harness);
        wait_for_session(&mut harness);
        harness.run_steps(2);
        click(&mut harness, Page::Setup.label());
        assert!(shown(&harness, "Prices"), "the section list shows");
        harness
    }

    /// Waits for the start-up session read and the automatic refresh it starts, so a test's own
    /// edits never race it.
    fn wait_for_session(harness: &mut Harness<'_, App>) {
        for _ in 0..500 {
            harness.step();
            if harness.state_mut().shared_mut().session.loaded() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            harness.state_mut().shared_mut().session.loaded(),
            "the start-up read did not arrive"
        );
        crate::ui::wait_for_worker(harness.state_mut().shared_mut());
        harness.run_steps(3);
        harness.state_mut().shared_mut().notices.clear();
    }

    /// Whether some node shows `text`.
    fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
        harness.query_all_by_label(text).next().is_some()
    }

    /// Whether every one of `cells` sits on the row of the first node labelled `anchor`.
    fn row_has(harness: &Harness<'_, App>, anchor: &str, cells: &[&str]) -> bool {
        let Some(row) = harness
            .query_all_by_label(anchor)
            .next()
            .map(|node| node.rect().min.y)
        else {
            return false;
        };
        cells.iter().all(|cell| {
            harness
                .query_all_by_label(cell)
                .any(|node| (node.rect().min.y - row).abs() < 1.0)
        })
    }

    /// How many nodes labelled `label` sit on the row of `anchor`.
    fn count_on_row(harness: &Harness<'_, App>, anchor: &str, label: &str) -> usize {
        let row = harness
            .get_all_by_label(anchor)
            .next()
            .expect("the row")
            .rect()
            .min
            .y;
        harness
            .query_all_by_label(label)
            .filter(|node| (node.rect().min.y - row).abs() < 1.0)
            .count()
    }

    fn click(harness: &mut Harness<'_, App>, label: &str) {
        click_nth(harness, label, 0);
    }

    /// Opens a Setup section by clicking its entry in the list.
    fn open_section(harness: &mut Harness<'_, App>, section: &str) {
        click(harness, section);
        harness.run_steps(2);
    }

    /// Scrolls the `index`th node with this label into view, then clicks it. The Setup panels scroll,
    /// so a control under the fold is brought up first.
    fn click_nth(harness: &mut Harness<'_, App>, label: &str, index: usize) {
        reveal_nth(harness, label, index);
        {
            let target = harness
                .query_all_by_label(label)
                .nth(index)
                .unwrap_or_else(|| panic!("no node labelled {label} number {index}"));
            target.hover();
        }
        // A pick closes its list for a frame; the press must come after that frame.
        harness.run_steps(2);
        {
            let target = harness
                .query_all_by_label(label)
                .nth(index)
                .unwrap_or_else(|| panic!("no node labelled {label} number {index}"));
            target.click();
        }
        harness.run_steps(3);
    }

    fn reveal_nth(harness: &mut Harness<'_, App>, label: &str, index: usize) {
        {
            let target = harness
                .query_all_by_label(label)
                .nth(index)
                .unwrap_or_else(|| panic!("no node labelled {label} number {index}"));
            target.scroll_to_me();
        }
        harness.run_steps(2);
    }

    /// Types into the text field that has this caption, after clicking it.
    fn type_into(harness: &mut Harness<'_, App>, caption: &str, text: &str) {
        reveal_field(harness, caption);
        {
            let field = harness
                .query_all_by_label(caption)
                .find(|node| node.accesskit_node().role() == Role::TextInput)
                .unwrap_or_else(|| panic!("no text field captioned {caption}"));
            field.hover();
        }
        harness.run_steps(2);
        {
            let field = harness
                .query_all_by_label(caption)
                .find(|node| node.accesskit_node().role() == Role::TextInput)
                .unwrap_or_else(|| panic!("no text field captioned {caption}"));
            field.click();
        }
        harness.run_steps(2);
        {
            let field = harness
                .query_all_by_label(caption)
                .find(|node| node.accesskit_node().role() == Role::TextInput)
                .unwrap_or_else(|| panic!("no text field captioned {caption}"));
            field.type_text(text);
        }
        harness.run_steps(3);
    }

    fn reveal_field(harness: &mut Harness<'_, App>, caption: &str) {
        {
            let field = harness
                .query_all_by_label(caption)
                .find(|node| node.accesskit_node().role() == Role::TextInput)
                .unwrap_or_else(|| panic!("no text field captioned {caption}"));
            field.scroll_to_me();
        }
        harness.run_steps(2);
    }

    /// The text in the text field with this caption; empty when it has none.
    fn field_text(harness: &Harness<'_, App>, caption: &str) -> String {
        harness
            .query_all_by_label(caption)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .unwrap_or_else(|| panic!("no text field captioned {caption}"))
            .accesskit_node()
            .value()
            .as_deref()
            .unwrap_or_default()
            .to_owned()
    }

    /// The marked choice on the row of the first node labelled `anchor`, when it is one of
    /// `labels`.
    fn marked_on_row(harness: &Harness<'_, App>, anchor: &str, labels: &[&str]) -> Option<String> {
        let anchor = harness.query_all_by_label(anchor).next()?;
        let row = anchor.rect().center().y;
        let right = anchor.rect().right();
        let mut best: Option<(f32, &str)> = None;
        for label in labels {
            for node in harness.query_all_by_label(label) {
                let rect = node.rect();
                if (rect.center().y - row).abs() <= 3.0
                    && rect.center().x > right
                    && node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
                    && best.is_none_or(|(x, _)| rect.center().x < x)
                {
                    best = Some((rect.center().x, label));
                }
            }
        }
        best.map(|(_, label)| label.to_owned())
    }

    /// Whether the first node with this label is disabled.
    fn disabled(harness: &Harness<'_, App>, label: &str) -> bool {
        harness
            .query_all_by_label(label)
            .next()
            .unwrap_or_else(|| panic!("no node labelled {label}"))
            .accesskit_node()
            .is_disabled()
    }

    /// Replaces the text of a field: selects all of it, then types the new text.
    fn replace_text(harness: &mut Harness<'_, App>, caption: &str, text: &str) {
        reveal_field(harness, caption);
        {
            let field = harness
                .query_all_by_label(caption)
                .find(|node| node.accesskit_node().role() == Role::TextInput)
                .unwrap_or_else(|| panic!("no text field captioned {caption}"));
            field.click();
        }
        harness.run_steps(2);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        harness.key_press(Key::Backspace);
        harness.run_steps(2);
        {
            let field = harness
                .query_all_by_label(caption)
                .find(|node| node.accesskit_node().role() == Role::TextInput)
                .unwrap_or_else(|| panic!("no text field captioned {caption}"));
            field.type_text(text);
        }
        harness.run_steps(3);
    }

    fn standing(hundredths: i16) -> Standing {
        Standing::from_hundredths(hundredths).unwrap()
    }

    /// Seeds one character's skills and standings with read times at `at`.
    fn seed_character(
        store: &mut Store,
        id: u64,
        name: &str,
        skills: &[(TypeId, u8)],
        standings: &[(StandingKind, u32, i16)],
        at: i64,
    ) {
        let levels: BTreeMap<TypeId, u8> = skills.iter().copied().collect();
        store.save_character_skills(id, name, &levels, at).unwrap();
        let entries: Vec<CharacterStanding> = standings
            .iter()
            .map(|&(from, from_id, hundredths)| CharacterStanding {
                from,
                from_id,
                standing: standing(hundredths),
            })
            .collect();
        store
            .save_character_standings(id, name, &entries, at)
            .unwrap();
    }

    /// Kessa Dorn's fee skills and standings at Jita 4-4 and Amarr VIII.
    fn seed_kessa(store: &mut Store, at: i64) {
        seed_character(
            store,
            KESSA,
            "Kessa Dorn",
            &[(16_622, 5), (3_446, 5)],
            &[
                (StandingKind::Faction, 500_001, 523),
                (StandingKind::NpcCorp, 1_000_035, 610),
                (StandingKind::Faction, 500_003, 200),
                (StandingKind::NpcCorp, 1_000_061, 0),
            ],
            at,
        );
    }

    /// Tamo Rhul's fee skills and empty standings.
    fn seed_tamo(store: &mut Store, at: i64) {
        seed_character(
            store,
            TAMO,
            "Tamo Rhul",
            &[(16_622, 0), (3_446, 0)],
            &[],
            at,
        );
    }

    #[test]
    fn a_fresh_store_shows_the_default_sales_tax_and_broker_fee() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Fees and skills");
        assert!(crate::ui::on_row(&harness, "Sales tax", &["7.50%"]));
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["3.00%", "from skills"]
        ));
    }

    #[test]
    fn typed_fees_are_saved_and_shown_by_a_new_app() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Fees and skills");
        crate::ui::click_on_row(&mut harness, "Accounting", "4");
        crate::ui::click_on_row(&mut harness, "Broker Relations", "5");
        replace_text(&mut harness, "Caldari State", "5.23");
        replace_text(&mut harness, "Caldari Navy", "-1.25");
        assert!(crate::ui::on_row(&harness, "Sales tax", &["4.20%"]));
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.3681%", "from skills"]
        ));
        let stored = folders.store().fee_settings().unwrap();
        assert_eq!(
            stored,
            FeeSettings {
                accounting: 4,
                broker_relations: 5,
                faction_standing: standing(523),
                corporation_standing: standing(-125),
                broker_override: None,
            }
        );

        let mut restarted = start(&folders);
        open_section(&mut restarted, "Fees and skills");
        assert!(crate::ui::on_row(&restarted, "Sales tax", &["4.20%"]));
        assert!(crate::ui::on_row(
            &restarted,
            "Broker fee",
            &["1.3681%", "from skills"]
        ));
    }

    #[test]
    fn a_typed_broker_fee_overrides_the_skills_until_cleared() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Fees and skills");
        replace_text(&mut harness, "Own broker fee", "1.5");
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.50%", "typed"]
        ));
        assert_eq!(
            folders.store().fee_settings().unwrap().broker_override,
            Some(Rate::from_ppm(15_000))
        );
        replace_text(&mut harness, "Own broker fee", "");
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["3.00%", "from skills"]
        ));
        assert_eq!(
            folders.store().fee_settings().unwrap().broker_override,
            None
        );
    }

    #[test]
    fn a_standing_out_of_range_saves_nothing_until_it_is_fixed() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Fees and skills");
        replace_text(&mut harness, "Caldari State", "10.5");
        assert!(shown(
            &harness,
            "Caldari State: standing must be between -10.00 and 10.00"
        ));
        assert_eq!(
            folders.store().fee_settings().unwrap().faction_standing,
            standing(0)
        );
        replace_text(&mut harness, "Caldari State", "11");
        assert!(shown(
            &harness,
            "Caldari State: standing must be between -10.00 and 10.00"
        ));
        assert_eq!(
            folders.store().fee_settings().unwrap().faction_standing,
            standing(0)
        );
        replace_text(&mut harness, "Caldari State", "10");
        assert_eq!(
            folders.store().fee_settings().unwrap().faction_standing,
            standing(1000)
        );
    }

    /// The rect of the button whose accessible name is `name`, or starts with `name` and a space.
    fn button_rect(harness: &Harness<'_, App>, name: &str) -> egui::Rect {
        harness
            .query_all_by(|node| {
                node.role() == Role::Button
                    && node.label().is_some_and(|label| {
                        label == name || label.starts_with(&format!("{name} "))
                    })
            })
            .next()
            .unwrap_or_else(|| panic!("no button named {name}"))
            .rect()
    }

    fn press_at(harness: &mut Harness<'_, App>, at: egui::Pos2) {
        harness.hover_at(at);
        harness.run_steps(1);
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            harness.run_steps(1);
        }
        harness.run_steps(3);
    }

    /// Opens the System search dropdown, searches for `query` and picks the result named `name`.
    fn choose_system(harness: &mut Harness<'_, App>, query: &str, name: &str) {
        let at = button_rect(harness, "System").center();
        press_at(harness, at);
        type_into(harness, "Search System", query);
        let at = harness
            .query_all_by_label(name)
            .last()
            .unwrap_or_else(|| panic!("no search result named {name}"))
            .rect()
            .center();
        press_at(harness, at);
    }

    fn choose_structure(harness: &mut Harness<'_, App>, structure: &str) {
        crate::ui::pick(harness, "Structure", structure);
    }

    /// Saves `Raitaru Jita`: a Raitaru, High, in Jita, with a tax of 1.
    fn save_raitaru_jita(harness: &mut Harness<'_, App>) {
        click_nth(harness, "+ Facility", 0);
        type_into(harness, "Name", "Raitaru Jita");
        choose_structure(harness, "Raitaru");
        choose_system(harness, "jita", "Jita");
        replace_text(harness, "Tax", "1");
        click_nth(harness, "Save", 0);
    }

    #[test]
    fn a_new_facility_saves_its_system_and_tax() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Facilities");
        save_raitaru_jita(&mut harness);

        let stored = folders.store().facilities().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].facility.structure, Some(RAITARU));
        assert_eq!(stored[0].facility.security, Security::High);
        assert!(stored[0].facility.rigs.is_empty());
        let costs = folders.store().facility_costs(stored[0].id).unwrap();
        assert_eq!(costs.system, Some(30_000_142));
        assert_eq!(costs.tax, Some(Rate::from_ppm(10_000)));
        assert!(
            row_has(
                &harness,
                "Raitaru Jita",
                &["Raitaru", "High", "Jita", "1.00%"]
            ),
            "the row holds the structure, security, system and tax"
        );
    }

    #[test]
    fn a_new_npc_station_has_the_default_tax_and_no_system() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Facilities");
        click_nth(&mut harness, "+ Facility", 0);
        type_into(&mut harness, "Name", "NPC hisec");
        assert_eq!(field_text(&harness, "Tax"), "0.25");
        assert!(
            harness
                .query_all_by(|node| {
                    node.role() == Role::Button && node.label().as_deref() == Some("System")
                })
                .next()
                .is_some(),
            "the System field is blank until a system is picked"
        );
        assert!(!shown(&harness, "System Jita"));
        click_nth(&mut harness, "Save", 0);

        let stored = folders.store().facilities().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].facility.structure, None);
        let costs = folders.store().facility_costs(stored[0].id).unwrap();
        assert_eq!(costs.system, None);
        assert_eq!(costs.tax, Some(Rate::from_ppm(2_500)));
        assert!(
            row_has(&harness, "NPC hisec", &["0.25%", "–"]),
            "the row shows the tax and a dash for the system"
        );
        assert_eq!(
            count_on_row(&harness, "NPC hisec", "–"),
            2,
            "System and Rigs are missing values"
        );
    }

    #[test]
    fn editing_shows_the_system_and_tax_and_clearing_the_tax_stores_none() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Facilities");
        save_raitaru_jita(&mut harness);
        click(&mut harness, "Raitaru Jita");
        assert!(button_rect(&harness, "System Jita").width() > 0.0);
        assert_eq!(field_text(&harness, "Tax"), "1.00");

        replace_text(&mut harness, "Tax", "");
        click_nth(&mut harness, "Save", 0);
        let stored = folders.store().facilities().unwrap();
        assert_eq!(stored.len(), 1);
        let costs = folders.store().facility_costs(stored[0].id).unwrap();
        assert_eq!(costs.system, Some(30_000_142));
        assert_eq!(costs.tax, None);
        assert!(
            row_has(&harness, "Raitaru Jita", &["Jita", "–"]),
            "the row shows the system and a dash for the tax"
        );
        assert_eq!(
            count_on_row(&harness, "Raitaru Jita", "–"),
            2,
            "Tax and Rigs are missing values"
        );
    }

    #[test]
    fn picking_a_structure_sets_the_tax_until_the_user_types_one() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Facilities");
        click_nth(&mut harness, "+ Facility", 0);
        type_into(&mut harness, "Name", "Azbel test");
        choose_structure(&mut harness, "Azbel");
        assert_eq!(field_text(&harness, "Tax"), "");

        choose_structure(&mut harness, "NPC station");
        assert_eq!(field_text(&harness, "Tax"), "0.25");

        replace_text(&mut harness, "Tax", "0.5");
        choose_structure(&mut harness, "Azbel");
        assert_eq!(field_text(&harness, "Tax"), "0.5");
    }

    #[test]
    fn a_tax_out_of_range_disables_save() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Facilities");
        click_nth(&mut harness, "+ Facility", 0);
        type_into(&mut harness, "Name", "Too taxed");
        replace_text(&mut harness, "Tax", "101");
        assert!(shown(
            &harness,
            "Tax: The number is outside the supported range."
        ));
        assert!(disabled(&harness, "Save"));
    }

    #[test]
    fn the_setup_panels_show_their_headers() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        for entry in [
            "Price history",
            "Price rules",
            "Fees and skills",
            "Freight services",
            "Facilities",
            "Structures",
            "Invention skills",
            "Display",
            "Markets",
            "About",
        ] {
            assert!(shown(&harness, entry), "the {entry} entry shows");
        }
        open_section(&mut harness, "Fees and skills");
        assert!(
            shown(&harness, "Fees and skills"),
            "the Fees and skills section shows"
        );
        assert!(crate::ui::on_row(&harness, "Sales tax", &["7.50%"]));
    }

    #[test]
    fn the_fees_picture_is_taken_for_the_owner() {
        let folders = Folders::new();
        seed_kessa(&mut folders.store(), NOW - 240);
        let eve = FakeEve::new(vec![
            login_character(KESSA, "Kessa Dorn"),
            login_character(TAMO, "Tamo Rhul"),
        ]);
        let mut harness = start_with(&folders, vec2(1280.0, 720.0), Box::new(eve));
        crate::ui::hide_database_size(&harness);
        open_section(&mut harness, "Fees and skills");
        assert!(shown(
            &harness,
            "Kessa Dorn: Accounting V, Broker Relations V, Caldari State 5.23, Caldari Navy 6.10"
        ));
        assert!(shown(&harness, "Read 4 min ago"));
        crate::ui::snapshot(&mut harness, "settings-fees");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one full profile check: skills and every Typed standing copied on the first edit"
    )]
    fn a_character_without_stored_values_shows_the_typed_fallback_until_edited() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            let empty: BTreeMap<TypeId, u8> = BTreeMap::new();
            store
                .save_character_skills(KESSA, "Kessa Dorn", &empty, NOW)
                .unwrap();
            let no_standings: Vec<CharacterStanding> = Vec::new();
            store
                .save_character_standings(KESSA, "Kessa Dorn", &no_standings, NOW)
                .unwrap();
            store
                .save_fee_settings(&FeeSettings {
                    accounting: 4,
                    broker_relations: 4,
                    faction_standing: standing(523),
                    corporation_standing: standing(610),
                    broker_override: None,
                })
                .unwrap();
        }
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");
        assert!(shown(&harness, "Character Kessa Dorn"));
        assert!(!disabled(&harness, "Read skills"));
        assert_eq!(field_text(&harness, "Caldari State"), "5.23");
        assert_eq!(field_text(&harness, "Caldari Navy"), "6.10");
        assert!(shown(
            &harness,
            "Typed: Accounting IV, Broker Relations IV, Caldari State 5.23, Caldari Navy 6.10"
        ));

        crate::ui::click_on_row(&mut harness, "Accounting", "3");
        assert!(shown(
            &harness,
            "Kessa Dorn: Accounting III, Broker Relations IV, Caldari State 5.23, Caldari Navy 6.10"
        ));
        let mut store = folders.store();
        assert_eq!(
            store.character_skills(KESSA).unwrap(),
            BTreeMap::from([
                (3_446, 4),
                (11_445, 0),
                (11_446, 0),
                (11_452, 0),
                (11_453, 0),
                (16_622, 3),
                (21_791, 0),
                (23_087, 0),
                (23_121, 0),
            ])
        );
        assert_eq!(
            store.character_standings(KESSA).unwrap(),
            vec![
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_035,
                    standing: standing(610),
                },
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_049,
                    standing: standing(610),
                },
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_057,
                    standing: standing(610),
                },
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_061,
                    standing: standing(610),
                },
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_120,
                    standing: standing(610),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_001,
                    standing: standing(523),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_002,
                    standing: standing(523),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_003,
                    standing: standing(523),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_004,
                    standing: standing(523),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_006,
                    standing: standing(523),
                },
            ]
        );
        assert_eq!(
            store.fee_settings().unwrap(),
            FeeSettings {
                accounting: 4,
                broker_relations: 4,
                faction_standing: standing(523),
                corporation_standing: standing(610),
                broker_override: None,
            },
            "editing the character leaves the Typed fallback row as it was"
        );
    }

    /// Opens the Station search field, searches for `query` and picks the result named `name`.
    fn choose_station(harness: &mut Harness<'_, App>, query: &str, name: &str) {
        let at = button_rect(harness, "Station").center();
        press_at(harness, at);
        type_into(harness, "Search Station", query);
        let at = harness
            .query_all_by_label(name)
            .last()
            .unwrap_or_else(|| panic!("no station result named {name}"))
            .rect()
            .center();
        press_at(harness, at);
    }

    #[test]
    fn characters_show_their_own_fees_and_the_receipt_names_them() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            seed_kessa(&mut store, NOW);
            seed_tamo(&mut store, NOW);
        }
        let eve = FakeEve::new(vec![
            login_character(KESSA, "Kessa Dorn"),
            login_character(TAMO, "Tamo Rhul"),
        ]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");

        assert!(shown(&harness, "Character Kessa Dorn"));
        assert_eq!(
            marked_on_row(&harness, "Accounting", &LEVEL_LABELS).as_deref(),
            Some("5")
        );
        assert_eq!(
            marked_on_row(&harness, "Broker Relations", &LEVEL_LABELS).as_deref(),
            Some("5")
        );
        assert_eq!(field_text(&harness, "Caldari State"), "5.23");
        assert_eq!(field_text(&harness, "Caldari Navy"), "6.10");
        assert!(crate::ui::on_row(
            &harness,
            "Sales tax",
            &["3.375%", "33.75M on 1B ISK"]
        ));
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.2211%", "12.21M on 1B ISK", "from skills"]
        ));
        assert!(shown(
            &harness,
            "Kessa Dorn: Accounting V, Broker Relations V, Caldari State 5.23, Caldari Navy 6.10"
        ));
        assert!(shown(&harness, "Read just now"));

        crate::ui::pick(&mut harness, "Character", "Tamo Rhul");
        assert!(shown(&harness, "Character Tamo Rhul"));
        assert_eq!(
            marked_on_row(&harness, "Accounting", &LEVEL_LABELS).as_deref(),
            Some("0")
        );
        assert_eq!(
            marked_on_row(&harness, "Broker Relations", &LEVEL_LABELS).as_deref(),
            Some("0")
        );
        assert_eq!(field_text(&harness, "Caldari State"), "0.00");
        assert_eq!(field_text(&harness, "Caldari Navy"), "0.00");
        assert!(crate::ui::on_row(
            &harness,
            "Sales tax",
            &["7.50%", "75.00M on 1B ISK"]
        ));
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["3.00%", "30.00M on 1B ISK", "from skills"]
        ));
        assert!(shown(
            &harness,
            "Tamo Rhul: Accounting 0, Broker Relations 0, Caldari State 0.00, Caldari Navy 0.00"
        ));
    }

    #[test]
    fn typed_fields_edit_the_old_fallback_and_disable_read() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            seed_kessa(&mut store, NOW);
            store
                .save_fee_settings(&FeeSettings {
                    accounting: 4,
                    broker_relations: 4,
                    faction_standing: standing(523),
                    corporation_standing: standing(610),
                    broker_override: None,
                })
                .unwrap();
        }
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");
        crate::ui::pick(&mut harness, "Character", "Typed");
        assert!(shown(&harness, "Character Typed"));
        assert!(disabled(&harness, "Read skills"));
        assert_eq!(
            marked_on_row(&harness, "Accounting", &LEVEL_LABELS).as_deref(),
            Some("4")
        );
        assert_eq!(field_text(&harness, "Caldari State"), "5.23");
        assert_eq!(field_text(&harness, "Caldari Navy"), "6.10");
        assert!(shown(
            &harness,
            "Typed: Accounting IV, Broker Relations IV, Caldari State 5.23, Caldari Navy 6.10"
        ));

        crate::ui::click_on_row(&mut harness, "Accounting", "2");
        replace_text(&mut harness, "Caldari Navy", "1.00");
        assert!(shown(
            &harness,
            "Typed: Accounting II, Broker Relations IV, Caldari State 5.23, Caldari Navy 1.00"
        ));
        let mut store = folders.store();
        assert_eq!(
            store.fee_settings().unwrap(),
            FeeSettings {
                accounting: 2,
                broker_relations: 4,
                faction_standing: standing(523),
                corporation_standing: standing(100),
                broker_override: None,
            }
        );
        assert_eq!(
            store.character_skills(KESSA).unwrap(),
            BTreeMap::from([(16_622, 5), (3_446, 5)]),
            "Typed edits leave the character's own skills alone"
        );
        assert_eq!(
            store.character_standings(KESSA).unwrap(),
            vec![
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_035,
                    standing: standing(610),
                },
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_061,
                    standing: standing(0),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_001,
                    standing: standing(523),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_003,
                    standing: standing(200),
                },
            ],
            "Typed edits leave the character's own standings alone"
        );
    }

    #[test]
    fn amarr_station_preview_uses_the_station_owner_standings() {
        let folders = Folders::new();
        folders.add_amarr_station();
        seed_kessa(&mut folders.store(), NOW);
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");
        assert!(shown(&harness, "Fees at Jita 4-4"));
        let before = folders.store().character_standings(KESSA).unwrap();

        choose_station(&mut harness, "amarr", AMARR_FULL);
        assert!(shown(&harness, "Fees at Amarr VIII"));
        assert_eq!(field_text(&harness, "Amarr Empire"), "2.00");
        assert_eq!(field_text(&harness, "Emperor Family"), "0.00");
        assert!(shown(
            &harness,
            "Kessa Dorn: Accounting V, Broker Relations V, Amarr Empire 2.00, Emperor Family 0.00"
        ));
        assert!(crate::ui::on_row(
            &harness,
            "Sales tax",
            &["3.375%", "33.75M on 1B ISK"]
        ));
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.44%", "14.40M on 1B ISK", "from skills"]
        ));
        assert_eq!(
            folders.store().character_standings(KESSA).unwrap(),
            before,
            "changing the station saves nothing by itself"
        );

        choose_station(&mut harness, "jita", JITA_FULL);
        assert!(shown(&harness, "Fees at Jita 4-4"));
        assert_eq!(field_text(&harness, "Caldari State"), "5.23");
        assert_eq!(field_text(&harness, "Caldari Navy"), "6.10");
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.2211%", "12.21M on 1B ISK", "from skills"]
        ));
    }

    #[test]
    fn switching_station_saves_nothing_until_a_field_is_edited() {
        let folders = Folders::new();
        folders.add_amarr_station();
        seed_character(
            &mut folders.store(),
            KESSA,
            "Kessa Dorn",
            &[(16_622, 5), (3_446, 5)],
            &[
                (StandingKind::Faction, 500_001, 523),
                (StandingKind::NpcCorp, 1_000_035, 610),
            ],
            NOW,
        );
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");
        choose_station(&mut harness, "amarr", AMARR_FULL);
        assert_eq!(field_text(&harness, "Amarr Empire"), "0.00");
        assert_eq!(field_text(&harness, "Emperor Family"), "0.00");
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.50%", "15.00M on 1B ISK", "from skills"]
        ));
        assert_eq!(
            folders.store().character_standings(KESSA).unwrap().len(),
            2,
            "switching station writes no standings"
        );

        replace_text(&mut harness, "Amarr Empire", "2.00");
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.44%", "14.40M on 1B ISK", "from skills"]
        ));
        let standings = folders.store().character_standings(KESSA).unwrap();
        assert_eq!(
            standings.len(),
            3,
            "editing one field saves only that field"
        );
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::Faction
                && entry.from_id == 500_003
                && entry.standing == standing(200)
        }));
        assert!(
            !standings
                .iter()
                .any(|entry| { entry.from == StandingKind::NpcCorp && entry.from_id == 1_000_061 })
        );
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::Faction
                && entry.from_id == 500_001
                && entry.standing == standing(523)
        }));
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::NpcCorp
                && entry.from_id == 1_000_035
                && entry.standing == standing(610)
        }));
    }

    #[test]
    fn station_owner_and_faction_names_come_from_the_game_data() {
        let folders = Folders::new();
        let dodixie = "Dodixie IX - Moon 20 - Federation Navy Assembly Plant";
        let rens = "Rens VI - Moon 8 - Minmatar Fleet Assembly Plant";
        let hek = "Hek VIII - Moon 12 - Republic Fleet Assembly Plant";
        folders.add_station(60_001_216, dodixie, 1_000_120, Some(500_004));
        folders.add_station(60_002_561, rens, 1_000_049, Some(500_002));
        folders.add_station(60_006_775, hek, 1_000_057, Some(500_002));
        seed_kessa(&mut folders.store(), NOW);
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");

        choose_station(&mut harness, "dodixie", dodixie);
        assert!(shown(&harness, "Gallente Federation"));
        assert!(shown(&harness, "Federation Navy"));
        assert!(shown(
            &harness,
            "Kessa Dorn: Accounting V, Broker Relations V, Gallente Federation 0.00, Federation Navy 0.00"
        ));
        assert!(!shown(&harness, "Corporation 1000120"));
        assert!(!shown(&harness, "Faction 500004"));

        choose_station(&mut harness, "rens", rens);
        assert!(shown(&harness, "Minmatar Republic"));
        assert!(shown(&harness, "Minmatar Fleet"));
        assert!(!shown(&harness, "Corporation 1000049"));

        choose_station(&mut harness, "hek", hek);
        assert!(shown(&harness, "Minmatar Republic"));
        assert!(shown(&harness, "Republic Fleet"));
        assert!(!shown(&harness, "Corporation 1000057"));
    }

    #[test]
    fn a_fees_edit_copies_the_typed_invention_levels_before_a_character_is_read() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            store
                .save_fee_settings(&FeeSettings {
                    accounting: 4,
                    broker_relations: 4,
                    faction_standing: standing(523),
                    corporation_standing: standing(610),
                    broker_override: None,
                })
                .unwrap();
            for (type_id, level) in [(11_453, 4), (11_446, 4), (23_121, 4)] {
                store.set_invention_skill(type_id, level).unwrap();
            }
        }
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");
        crate::ui::click_on_row(&mut harness, "Accounting", "3");

        let mut store = folders.store();
        let levels = store.character_skills(KESSA).unwrap();
        assert_eq!(levels.get(&16_622), Some(&3));
        assert_eq!(levels.get(&3_446), Some(&4));
        assert_eq!(levels.get(&11_453), Some(&4));
        assert_eq!(levels.get(&11_446), Some(&4));
        assert_eq!(levels.get(&23_121), Some(&4));
        let skills = mop_core::invention::Skills {
            science1: *levels.get(&11_453).unwrap_or(&0),
            science2: *levels.get(&11_446).unwrap_or(&0),
            encryption: *levels.get(&23_121).unwrap_or(&0),
        };
        let chance = mop_core::invention::chance(Rate::from_ppm(340_000), skills, None)
            .expect("a valid chance");
        assert_eq!(chance.percent_string(), "46.47");
    }

    #[test]
    fn a_read_while_fees_is_open_updates_the_fields_and_is_not_overwritten() {
        let folders = Folders::new();
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");
        assert_eq!(field_text(&harness, "Caldari State"), "0.00");

        {
            let store = &mut harness.state_mut().shared_mut().store;
            store
                .save_character_skills(
                    KESSA,
                    "Kessa Dorn",
                    &BTreeMap::from([(16_622, 5), (3_446, 5), (11_453, 4)]),
                    NOW,
                )
                .unwrap();
            store
                .save_character_standings(
                    KESSA,
                    "Kessa Dorn",
                    &[
                        CharacterStanding {
                            from: StandingKind::Faction,
                            from_id: 500_001,
                            standing: standing(523),
                        },
                        CharacterStanding {
                            from: StandingKind::NpcCorp,
                            from_id: 1_000_035,
                            standing: standing(610),
                        },
                    ],
                    NOW,
                )
                .unwrap();
        }
        harness.run_steps(2);
        assert_eq!(field_text(&harness, "Caldari State"), "5.23");
        assert_eq!(field_text(&harness, "Caldari Navy"), "6.10");
        assert!(shown(
            &harness,
            "Kessa Dorn: Accounting V, Broker Relations V, Caldari State 5.23, Caldari Navy 6.10"
        ));

        crate::ui::click_on_row(&mut harness, "Accounting", "4");
        let mut store = folders.store();
        let skills = store.character_skills(KESSA).unwrap();
        assert_eq!(skills.get(&16_622), Some(&4));
        assert_eq!(skills.get(&3_446), Some(&5));
        assert_eq!(skills.get(&11_453), Some(&4));
        let standings = store.character_standings(KESSA).unwrap();
        assert_eq!(standings.len(), 2);
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::Faction
                && entry.from_id == 500_001
                && entry.standing == standing(523)
        }));
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::NpcCorp
                && entry.from_id == 1_000_035
                && entry.standing == standing(610)
        }));
    }

    #[test]
    fn the_fees_controls_show_their_hover_tooltips() {
        let folders = Folders::new();
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Fees and skills");
        let tip = crate::ui::hover(&mut harness, "Character Kessa Dorn");
        assert!(
            tip.iter()
                .any(|line| line == "Whose saved values this section shows and edits."),
            "{tip:?}"
        );
        let tip = crate::ui::hover(&mut harness, "Station Jita 4-4");
        assert!(
            tip.iter().any(|line| line
                == "Where the rates are worked out. Changing it updates only the preview."),
            "{tip:?}"
        );
    }

    fn seed_unread_amarr_setup(folders: &Folders) {
        folders.add_amarr_station();
        let mut store = folders.store();
        store
            .save_fee_settings(&FeeSettings {
                accounting: 5,
                broker_relations: 5,
                faction_standing: standing(523),
                corporation_standing: standing(610),
                broker_override: None,
            })
            .unwrap();
        // A try made today stops the start-up refresh, so the character stays unread.
        store
            .note_character_skills_attempt(KESSA, "Kessa Dorn", NOW)
            .unwrap();
    }

    fn assert_amarr_typed_fee_after_other_page(folders: &Folders, harness: &mut Harness<'_, App>) {
        open_section(harness, "Fees and skills");
        choose_station(harness, "amarr", AMARR_FULL);
        assert_eq!(field_text(harness, "Amarr Empire"), "5.23");
        assert_eq!(field_text(harness, "Emperor Family"), "6.10");
        assert!(crate::ui::on_row(
            harness,
            "Sales tax",
            &["3.375%", "33.75M on 1B ISK"]
        ));
        assert!(crate::ui::on_row(
            harness,
            "Broker fee",
            &["1.2211%", "12.21M on 1B ISK"]
        ));
        let mut store = folders.store();
        let standings = store.character_standings(KESSA).unwrap();
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::Faction
                && entry.from_id == 500_003
                && entry.standing == standing(523)
        }));
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::NpcCorp
                && entry.from_id == 1_000_061
                && entry.standing == standing(610)
        }));
    }

    #[test]
    fn an_invention_edit_copies_all_typed_standings_so_amarr_keeps_its_fee() {
        let folders = Folders::new();
        seed_unread_amarr_setup(&folders);
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        crate::ui::click_on_row(&mut harness, "Mechanical Engineering", "1");
        assert_amarr_typed_fee_after_other_page(&folders, &mut harness);
    }

    #[test]
    fn an_invention_read_copies_all_typed_standings_so_amarr_keeps_its_fee() {
        let folders = Folders::new();
        seed_unread_amarr_setup(&folders);
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")])
            .with_skills(BTreeMap::from([(3_446, 5), (16_622, 5)]));
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        click(&mut harness, "Read skills");
        let mut done = false;
        for _ in 0..500 {
            harness.step();
            if harness
                .state_mut()
                .shared_mut()
                .notices
                .iter()
                .any(|notice| notice.text == "Read invention skills from Kessa Dorn.")
            {
                done = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(done, "the invention read did not finish");
        assert_amarr_typed_fee_after_other_page(&folders, &mut harness);
    }

    #[test]
    fn a_background_save_keeps_a_half_typed_fees_field() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Fees and skills");
        assert_eq!(field_text(&harness, "Caldari State"), "0.00");
        replace_text(&mut harness, "Caldari State", "-");
        assert_eq!(field_text(&harness, "Caldari State"), "-");
        harness.state_mut().shared_mut().store.note_outside_saves();
        harness.run_steps(2);
        assert_eq!(field_text(&harness, "Caldari State"), "-");
    }
}
