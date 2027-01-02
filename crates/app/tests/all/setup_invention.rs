//! Acceptance tests for the Invention skills tab on the Setup page: the attempts rule, the seven
//! skills, and the levels that are saved and read back by a new app. The game data is the build
//! 3607705 fixture, imported in each test; the store is in a temp folder. The clock is fixed at
//! 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::thread;
    use std::time::Duration;

    use egui::accesskit::Toggled;
    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use eve_means_of_profit::rail::Page;
    use eve_means_of_profit::session::{EveAccess, NoEve, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use mop_core::fees::Standing;
    use mop_core::industry::TypeId;
    use mop_core::invention::AttemptRule;
    use mop_core::money::Rate;
    use mop_esi::character_data::{CharacterData, Kind, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::{CharacterStanding, DefaultInventor, FeeSettings, StandingKind, Store};
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const ELECTRONIC_ENGINEERING: TypeId = 11_453;
    const MECHANICAL_ENGINEERING: TypeId = 11_452;
    const GALLENTE_ENCRYPTION: TypeId = 23_121;
    const KESSA: u64 = 90_000_011;
    const TAMO: u64 = 90_000_012;
    const ALL_INVENTION: [TypeId; 7] = [11_445, 11_446, 11_452, 11_453, 21_791, 23_087, 23_121];

    const SCIENCE: [&str; 4] = [
        "Electronic Engineering",
        "Graviton Physics",
        "Mechanical Engineering",
        "Minmatar Starship Engineering",
    ];
    /// The encryption rows drop the words Encryption Methods from the skill names.
    const ENCRYPTION: [&str; 3] = ["Amarr", "Gallente", "Minmatar"];
    const LEVELS: [&str; 6] = ["0", "1", "2", "3", "4", "5"];
    const ATTEMPTS: [&str; 5] = ["Average", "80%", "90%", "95%", "99%"];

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

    /// A login with the characters given. Its reads answer empty; the tests seed the values they
    /// show in the store with fresh read times, so the start-up refresh skips them.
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
    }

    /// The window the checks run in: tall, so that every skill row fits in its panel.
    fn start(folders: &Folders) -> Harness<'static, App> {
        start_with(folders, vec2(1280.0, 1400.0), Box::new(NoEve))
    }

    fn start_at(folders: &Folders, size: egui::Vec2) -> Harness<'static, App> {
        start_with(folders, size, Box::new(NoEve))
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

    fn click(harness: &mut Harness<'_, App>, label: &str) {
        click_nth(harness, label, 0);
    }

    /// Opens a Setup section by clicking its entry in the list. The entry sits right of the rail,
    /// which has a page with the same name as one section.
    fn open_section(harness: &mut Harness<'_, App>, section: &str) {
        {
            let entry = harness
                .query_all_by_label(section)
                .find(|node| node.rect().center().x > 180.0)
                .unwrap_or_else(|| panic!("no Setup section entry labelled {section}"));
            entry.scroll_to_me();
        }
        harness.run_steps(2);
        {
            let entry = harness
                .query_all_by_label(section)
                .find(|node| node.rect().center().x > 180.0)
                .unwrap_or_else(|| panic!("no Setup section entry labelled {section}"));
            entry.hover();
        }
        harness.run_steps(2);
        {
            let entry = harness
                .query_all_by_label(section)
                .find(|node| node.rect().center().x > 180.0)
                .unwrap_or_else(|| panic!("no Setup section entry labelled {section}"));
            entry.click();
        }
        harness.run_steps(3);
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

    /// Clicks `level` in the skill row labelled `skill`. Two cards can share a row height, so the
    /// choice is matched to the row by sitting right of the skill name on the same line.
    fn click_level(harness: &mut Harness<'_, App>, skill: &str, level: &str) {
        {
            let anchor = harness
                .query_all_by_label(skill)
                .next()
                .unwrap_or_else(|| panic!("no skill row labelled {skill}"));
            anchor.scroll_to_me();
        }
        harness.run_steps(2);
        let at = {
            let anchor = harness
                .query_all_by_label(skill)
                .next()
                .unwrap_or_else(|| panic!("no skill row labelled {skill}"));
            let row = anchor.rect().center().y;
            let right = anchor.rect().right();
            harness
                .query_all_by_label(level)
                .filter(|node| {
                    let rect = node.rect();
                    (rect.center().y - row).abs() <= 3.0 && rect.center().x > right
                })
                .min_by(|a, b| {
                    a.rect()
                        .center()
                        .x
                        .partial_cmp(&b.rect().center().x)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap_or_else(|| panic!("no level {level} on the row of {skill}"))
                .rect()
                .center()
        };
        harness.hover_at(at);
        harness.run_steps(1);
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            harness.run_steps(1);
        }
        harness.run_steps(3);
    }

    /// The marked choice on the row of the first node labelled `anchor`, when it is one of
    /// `labels`. Two cards can share a row height, so the choice must sit right of the name and
    /// the nearest one right of it wins.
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
                    && node.accesskit_node().toggled() == Some(Toggled::True)
                    && best.is_none_or(|(x, _)| rect.center().x < x)
                {
                    best = Some((rect.center().x, label));
                }
            }
        }
        best.map(|(_, label)| label.to_owned())
    }

    /// Seeds one character's skills and empty standings with read times at `at`.
    fn seed_skills(store: &mut Store, id: u64, name: &str, skills: &[(TypeId, u8)], at: i64) {
        let levels: BTreeMap<TypeId, u8> = skills.iter().copied().collect();
        store.save_character_skills(id, name, &levels, at).unwrap();
        let none: Vec<CharacterStanding> = Vec::new();
        store.save_character_standings(id, name, &none, at).unwrap();
    }

    #[test]
    fn a_fresh_store_shows_the_defaults_and_the_seven_skills() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Invention skills");

        assert!(shown(&harness, "Attempts"), "the rule is named");
        assert!(
            shown(&harness, "Default Inventor Best skilled"),
            "the default inventor starts at Best skilled"
        );
        assert_eq!(
            marked_on_row(&harness, "Attempts", &ATTEMPTS).as_deref(),
            Some("Average"),
            "the attempts rule starts at average"
        );
        for skill in SCIENCE {
            assert!(shown(&harness, skill), "the science row {skill} shows");
            assert_eq!(
                marked_on_row(&harness, skill, &LEVELS).as_deref(),
                Some("0"),
                "the science row {skill} starts at 0"
            );
        }
        for skill in ENCRYPTION {
            assert!(shown(&harness, skill), "the encryption row {skill} shows");
            assert_eq!(
                marked_on_row(&harness, skill, &LEVELS).as_deref(),
                Some("0"),
                "the encryption row {skill} starts at 0"
            );
        }
        assert!(
            !shown(&harness, "Amarr Encryption Methods"),
            "encryption rows drop the words Encryption Methods"
        );
    }

    #[test]
    fn levels_and_the_attempts_rule_are_saved_and_read_by_a_new_app() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Invention skills");

        click_level(&mut harness, "Electronic Engineering", "4");
        click_level(&mut harness, "Gallente", "3");
        click_level(&mut harness, "Gallente", "0");
        crate::ui::click_on_row(&mut harness, "Attempts", "90%");

        assert_eq!(
            folders.store().invention_skills().unwrap(),
            BTreeMap::from([(ELECTRONIC_ENGINEERING, 4), (GALLENTE_ENCRYPTION, 0)])
        );
        assert_eq!(
            folders.store().attempt_rule().unwrap(),
            AttemptRule::Confidence(Rate::from_ppm(900_000))
        );

        let mut restarted = start(&folders);
        open_section(&mut restarted, "Invention skills");
        assert_eq!(
            marked_on_row(&restarted, "Electronic Engineering", &LEVELS).as_deref(),
            Some("4")
        );
        assert_eq!(
            marked_on_row(&restarted, "Gallente", &LEVELS).as_deref(),
            Some("0")
        );
        assert_eq!(
            marked_on_row(&restarted, "Attempts", &ATTEMPTS).as_deref(),
            Some("90%")
        );

        click_level(&mut restarted, "Electronic Engineering", "0");
        assert_eq!(
            folders.store().invention_skills().unwrap(),
            BTreeMap::from([(ELECTRONIC_ENGINEERING, 0), (GALLENTE_ENCRYPTION, 0)]),
            "changing the level to 0 saves it"
        );
    }

    #[test]
    fn the_eighty_percent_attempts_rule_saves_and_reads_back() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Invention skills");

        crate::ui::click_on_row(&mut harness, "Attempts", "80%");
        assert_eq!(
            folders.store().attempt_rule().unwrap(),
            AttemptRule::Confidence(Rate::from_ppm(800_000))
        );
        assert_eq!(
            folders.store().setting("invention.attempts").unwrap(),
            Some("80".to_owned())
        );

        let mut restarted = start(&folders);
        open_section(&mut restarted, "Invention skills");
        assert_eq!(
            marked_on_row(&restarted, "Attempts", &ATTEMPTS).as_deref(),
            Some("80%")
        );
    }

    #[test]
    fn the_invention_picture_is_taken_for_the_owner() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            let skills: Vec<(TypeId, u8)> = ALL_INVENTION.iter().map(|&id| (id, 4)).collect();
            seed_skills(&mut store, TAMO, "Tamo Rhul", &skills, NOW);
            store
                .set_attempt_rule(AttemptRule::Confidence(Rate::from_ppm(900_000)))
                .unwrap();
        }
        let eve = FakeEve::new(vec![login_character(TAMO, "Tamo Rhul")]);
        let mut harness = start_with(&folders, vec2(1280.0, 720.0), Box::new(eve));
        crate::ui::hide_database_size(&harness);
        open_section(&mut harness, "Invention skills");
        assert!(shown(&harness, "Character Tamo Rhul"));
        assert!(shown(&harness, "Default Inventor Best skilled"));
        harness.remove_cursor();
        harness.run_steps(2);
        crate::ui::picture(&mut harness, "settings-invention");
    }

    #[test]
    fn dropdowns_offer_typed_best_skilled_and_named_characters() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            seed_skills(&mut store, KESSA, "Kessa Dorn", &[(16_622, 5)], NOW);
            seed_skills(&mut store, TAMO, "Tamo Rhul", &[(16_622, 4)], NOW);
        }
        let eve = FakeEve::new(vec![
            login_character(KESSA, "Kessa Dorn"),
            login_character(TAMO, "Tamo Rhul"),
        ]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        assert!(shown(&harness, "Character Kessa Dorn"));
        assert!(shown(&harness, "Default Inventor Best skilled"));

        crate::ui::pick(&mut harness, "Character", "Typed");
        assert!(shown(&harness, "Character Typed"));
        crate::ui::pick(&mut harness, "Character", "Kessa Dorn");
        assert!(shown(&harness, "Character Kessa Dorn"));

        crate::ui::pick(&mut harness, "Default Inventor", "Tamo Rhul");
        assert_eq!(
            folders.store().default_inventor().unwrap(),
            DefaultInventor::Character(TAMO)
        );
        assert!(shown(&harness, "Default Inventor Tamo Rhul"));
        crate::ui::pick(&mut harness, "Default Inventor", "Kessa Dorn");
        assert_eq!(
            folders.store().default_inventor().unwrap(),
            DefaultInventor::Character(KESSA)
        );
        crate::ui::pick(&mut harness, "Default Inventor", "Best skilled");
        assert_eq!(
            folders.store().default_inventor().unwrap(),
            DefaultInventor::BestSkilled
        );
    }

    #[test]
    fn choosing_a_character_shows_its_own_levels_and_editing_leaves_the_other_alone() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            let tamo: Vec<(TypeId, u8)> = ALL_INVENTION.iter().map(|&id| (id, 4)).collect();
            seed_skills(&mut store, TAMO, "Tamo Rhul", &tamo, NOW);
            seed_skills(
                &mut store,
                KESSA,
                "Kessa Dorn",
                &[(16_622, 5), (3_446, 5)],
                NOW,
            );
        }
        let eve = FakeEve::new(vec![
            login_character(KESSA, "Kessa Dorn"),
            login_character(TAMO, "Tamo Rhul"),
        ]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        assert!(shown(&harness, "Character Kessa Dorn"));
        for skill in SCIENCE.iter().chain(ENCRYPTION.iter()) {
            assert_eq!(
                marked_on_row(&harness, skill, &LEVELS).as_deref(),
                Some("0"),
                "Kessa's {skill} is 0"
            );
        }

        crate::ui::pick(&mut harness, "Character", "Tamo Rhul");
        for skill in SCIENCE.iter().chain(ENCRYPTION.iter()) {
            assert_eq!(
                marked_on_row(&harness, skill, &LEVELS).as_deref(),
                Some("4"),
                "Tamo's {skill} is 4"
            );
        }
        let kessa_before = folders.store().character_skills(KESSA).unwrap();
        click_level(&mut harness, "Electronic Engineering", "2");
        assert_eq!(
            marked_on_row(&harness, "Electronic Engineering", &LEVELS).as_deref(),
            Some("2")
        );
        assert_eq!(
            marked_on_row(&harness, "Graviton Physics", &LEVELS).as_deref(),
            Some("4")
        );
        let tamo_after = folders.store().character_skills(TAMO).unwrap();
        assert_eq!(tamo_after.get(&ELECTRONIC_ENGINEERING), Some(&2));
        assert_eq!(tamo_after.get(&11_446), Some(&4));
        assert_eq!(
            folders.store().character_skills(KESSA).unwrap(),
            kessa_before,
            "editing Tamo leaves Kessa's skills alone"
        );
        assert!(
            folders.store().invention_skills().unwrap().is_empty(),
            "the old Typed fallback settings are not written for a character edit"
        );
    }

    #[test]
    fn typed_fallback_levels_show_and_edit_the_old_settings() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            store
                .set_invention_skill(ELECTRONIC_ENGINEERING, 3)
                .unwrap();
            store.set_invention_skill(GALLENTE_ENCRYPTION, 2).unwrap();
        }
        let mut harness = start(&folders);
        open_section(&mut harness, "Invention skills");
        assert!(shown(&harness, "Character Typed"));
        assert_eq!(
            marked_on_row(&harness, "Electronic Engineering", &LEVELS).as_deref(),
            Some("3")
        );
        assert_eq!(
            marked_on_row(&harness, "Gallente", &LEVELS).as_deref(),
            Some("2")
        );
        assert_eq!(
            marked_on_row(&harness, "Graviton Physics", &LEVELS).as_deref(),
            Some("0")
        );
        click_level(&mut harness, "Electronic Engineering", "4");
        assert_eq!(
            folders.store().invention_skills().unwrap(),
            BTreeMap::from([(ELECTRONIC_ENGINEERING, 4), (GALLENTE_ENCRYPTION, 2)])
        );
    }

    #[test]
    fn a_character_without_own_skill_rows_uses_the_typed_fallback_and_saves_the_shown_set() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            store
                .set_invention_skill(ELECTRONIC_ENGINEERING, 3)
                .unwrap();
            store.set_invention_skill(GALLENTE_ENCRYPTION, 2).unwrap();
        }
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        assert!(shown(&harness, "Character Kessa Dorn"));
        assert_eq!(
            marked_on_row(&harness, "Electronic Engineering", &LEVELS).as_deref(),
            Some("3")
        );
        assert_eq!(
            marked_on_row(&harness, "Gallente", &LEVELS).as_deref(),
            Some("2")
        );
        assert_eq!(
            marked_on_row(&harness, "Mechanical Engineering", &LEVELS).as_deref(),
            Some("0")
        );

        click_level(&mut harness, "Mechanical Engineering", "1");
        assert_eq!(
            folders.store().character_skills(KESSA).unwrap(),
            BTreeMap::from([
                (3_446, 0),
                (11_445, 0),
                (11_446, 0),
                (MECHANICAL_ENGINEERING, 1),
                (ELECTRONIC_ENGINEERING, 3),
                (16_622, 0),
                (21_791, 0),
                (23_087, 0),
                (GALLENTE_ENCRYPTION, 2),
            ]),
            "editing saves the full shown set as the character's own"
        );
        assert_eq!(
            folders.store().invention_skills().unwrap(),
            BTreeMap::from([(ELECTRONIC_ENGINEERING, 3), (GALLENTE_ENCRYPTION, 2)]),
            "the Typed fallback settings stay as they were"
        );
    }

    #[test]
    fn default_inventor_persists_and_a_missing_character_shows_not_logged_in() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            seed_skills(&mut store, KESSA, "Kessa Dorn", &[(16_622, 5)], NOW);
            seed_skills(&mut store, TAMO, "Tamo Rhul", &[(16_622, 4)], NOW);
            store
                .set_default_inventor(DefaultInventor::Character(KESSA))
                .unwrap();
        }
        let eve = FakeEve::new(vec![login_character(TAMO, "Tamo Rhul")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        assert!(shown(&harness, "Character Tamo Rhul"));
        assert!(shown(
            &harness,
            "Default Inventor Kessa Dorn (not logged in)"
        ));

        crate::ui::pick(&mut harness, "Default Inventor", "Best skilled");
        assert_eq!(
            folders.store().default_inventor().unwrap(),
            DefaultInventor::BestSkilled
        );
        crate::ui::pick(&mut harness, "Default Inventor", "Tamo Rhul");
        assert_eq!(
            folders.store().default_inventor().unwrap(),
            DefaultInventor::Character(TAMO)
        );
        assert!(shown(&harness, "Default Inventor Tamo Rhul"));

        let eve = FakeEve::new(vec![
            login_character(KESSA, "Kessa Dorn"),
            login_character(TAMO, "Tamo Rhul"),
        ]);
        let mut restarted = start_with_eve(&folders, Box::new(eve));
        open_section(&mut restarted, "Invention skills");
        assert!(shown(&restarted, "Default Inventor Tamo Rhul"));
        assert_eq!(
            folders.store().default_inventor().unwrap(),
            DefaultInventor::Character(TAMO)
        );
    }

    #[test]
    fn editing_an_invention_level_copies_the_typed_fee_profile_before_fees_are_read() {
        let folders = Folders::new();
        {
            let mut store = folders.store();
            store
                .save_fee_settings(&FeeSettings {
                    accounting: 5,
                    broker_relations: 5,
                    faction_standing: Standing::from_hundredths(523).unwrap(),
                    corporation_standing: Standing::from_hundredths(610).unwrap(),
                    broker_override: None,
                })
                .unwrap();
        }
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        click_level(&mut harness, "Mechanical Engineering", "1");

        let mut store = folders.store();
        let skills = store.character_skills(KESSA).unwrap();
        assert_eq!(skills.get(&16_622), Some(&5));
        assert_eq!(skills.get(&3_446), Some(&5));
        assert_eq!(skills.get(&MECHANICAL_ENGINEERING), Some(&1));
        let standings = store.character_standings(KESSA).unwrap();
        assert_eq!(standings.len(), 10);
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::Faction
                && entry.from_id == 500_001
                && entry.standing == Standing::from_hundredths(523).unwrap()
        }));
        assert!(standings.iter().any(|entry| {
            entry.from == StandingKind::NpcCorp
                && entry.from_id == 1_000_035
                && entry.standing == Standing::from_hundredths(610).unwrap()
        }));

        open_section(&mut harness, "Fees and skills");
        assert!(crate::ui::on_row(
            &harness,
            "Sales tax",
            &["3.375%", "33.75M on 1B ISK"]
        ));
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.2211%", "12.21M on 1B ISK"]
        ));
    }

    #[test]
    fn a_read_while_invention_is_open_refreshes_the_levels_and_is_not_overwritten() {
        let folders = Folders::new();
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        assert_eq!(
            marked_on_row(&harness, "Mechanical Engineering", &LEVELS).as_deref(),
            Some("0")
        );

        {
            let store = &mut harness.state_mut().shared_mut().store;
            store
                .save_character_skills(
                    KESSA,
                    "Kessa Dorn",
                    &BTreeMap::from([
                        (16_622, 5),
                        (3_446, 5),
                        (ELECTRONIC_ENGINEERING, 4),
                        (11_446, 4),
                        (MECHANICAL_ENGINEERING, 4),
                        (GALLENTE_ENCRYPTION, 4),
                    ]),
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
                            standing: Standing::from_hundredths(523).unwrap(),
                        },
                        CharacterStanding {
                            from: StandingKind::NpcCorp,
                            from_id: 1_000_035,
                            standing: Standing::from_hundredths(610).unwrap(),
                        },
                    ],
                    NOW,
                )
                .unwrap();
        }
        harness.run_steps(2);
        assert_eq!(
            marked_on_row(&harness, "Electronic Engineering", &LEVELS).as_deref(),
            Some("4")
        );
        assert_eq!(
            marked_on_row(&harness, "Mechanical Engineering", &LEVELS).as_deref(),
            Some("4")
        );

        click_level(&mut harness, "Mechanical Engineering", "1");
        let mut store = folders.store();
        let skills = store.character_skills(KESSA).unwrap();
        assert_eq!(skills.get(&16_622), Some(&5));
        assert_eq!(skills.get(&3_446), Some(&5));
        assert_eq!(skills.get(&ELECTRONIC_ENGINEERING), Some(&4));
        assert_eq!(skills.get(&11_446), Some(&4));
        assert_eq!(skills.get(&MECHANICAL_ENGINEERING), Some(&1));
        assert_eq!(skills.get(&GALLENTE_ENCRYPTION), Some(&4));
        assert_eq!(store.character_standings(KESSA).unwrap().len(), 2);
    }

    #[test]
    fn the_invention_controls_show_their_hover_tooltips() {
        let folders = Folders::new();
        let eve = FakeEve::new(vec![login_character(KESSA, "Kessa Dorn")]);
        let mut harness = start_with_eve(&folders, Box::new(eve));
        open_section(&mut harness, "Invention skills");
        let tip = crate::ui::hover(&mut harness, "Default Inventor Best skilled");
        assert!(
            tip.iter().any(|line| {
                line == "Who handles invention for a T2 item unless the item picks someone else."
            }),
            "{tip:?}"
        );
    }

    #[test]
    fn the_markets_picture_is_taken_for_the_owner() {
        let folders = Folders::new();
        let mut harness = start_at(&folders, vec2(1280.0, 720.0));
        crate::ui::hide_database_size(&harness);
        open_section(&mut harness, "Markets");
        assert!(shown(&harness, "Cargo presets"), "the cargo card shows");
        assert!(shown(&harness, "Budget presets"), "the budget card shows");
        assert!(shown(&harness, "Flag limits"), "the limits card shows");
        harness.remove_cursor();
        harness.run_steps(2);
        crate::ui::picture(&mut harness, "settings-markets");
    }
}
