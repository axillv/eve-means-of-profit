//! Acceptance tests for the Fees and skills panel's Read row: reading a character's skills and
//! standings, keeping a typed broker fee, the refusal notice, and the no-character state.
//! The game data is the build 3607705 fixture, imported in each test; the store is in a temp folder.
//! The clock is fixed at 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use crate::ui::shown;
    use egui::accesskit::Role;
    use egui::{Key, Modifiers, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use eve_means_of_profit::rail::Page;
    use eve_means_of_profit::session::{EveAccess, PendingLogin};
    use eve_means_of_profit::status::Level;
    use eve_means_of_profit::{App, AppConfig};
    use mop_core::fees::Standing;
    use mop_core::money::Rate;
    use mop_esi::character_data::{CharacterData, Kind, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_esi::skills::{CharacterSkills, NpcStanding, StandingFrom};
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::{CharacterStanding, FeeSettings, StandingKind, Store};
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    /// The character these tests read.
    const ANA: u64 = 90_000_001;
    /// A second character, to check one read never changes another's values.
    const BEN: u64 = 90_000_002;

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

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
    }

    /// A data folder with the fixture imported as the installed game data, and an empty store.
    struct Env {
        _dir: TempDir,
        data: PathBuf,
        cache: PathBuf,
    }

    impl Env {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let data = dir.path().join("data");
            let cache = dir.path().join("cache");
            fs::create_dir_all(&data).unwrap();
            import(&fixture(), &data.join("sde.sqlite")).unwrap();
            let env = Self {
                _dir: dir,
                data,
                cache,
            };
            // The daily check is not due: the store says it ran today.
            let mut store = env.store();
            let mut settings = store.settings().unwrap();
            settings.last_sde_check = Some(NOW);
            store.save_settings(&settings).unwrap();
            // The background price refresh stays off: no test here asks for prices.
            let mut history = store.history_settings().unwrap();
            history.auto_refresh = false;
            store.save_history_settings(&history).unwrap();
            env
        }

        fn store(&self) -> Store {
            Store::open(&self.data.join("user.sqlite"), NOW)
                .unwrap()
                .store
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

    fn ana() -> Character {
        character(ANA, "Ana Tester")
    }

    /// How a fake read can fail, if it does.
    #[derive(Debug, Clone, Copy)]
    enum Failure {
        Server403,
        NoPermission,
        Forbidden,
    }

    /// A login with the characters given. Its read answers each character's own skills and
    /// standings; `failure` makes it answer that error instead.
    #[derive(Clone)]
    struct FakeEve {
        characters: Vec<Character>,
        failure: Arc<Mutex<Option<Failure>>>,
    }

    impl FakeEve {
        fn new(characters: Vec<Character>) -> (Self, Arc<Mutex<Option<Failure>>>) {
            let failure = Arc::new(Mutex::new(None));
            (
                Self {
                    characters,
                    failure: Arc::clone(&failure),
                },
                failure,
            )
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
            character_id: u64,
            _now: i64,
        ) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
            let failure = *self
                .failure
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(failure) = failure {
                return Err(match failure {
                    Failure::Server403 => EsiError::Server(403),
                    Failure::NoPermission => EsiError::NoPermission {
                        permission: "skills and standings",
                    },
                    Failure::Forbidden => EsiError::Forbidden {
                        route: "/characters/90/skills".to_owned(),
                    },
                });
            }
            match character_id {
                ANA => Ok((ana_skills(), ana_standings())),
                BEN => Ok((ben_skills(), ben_standings())),
                _ => Err(EsiError::UnknownCharacter(character_id)),
            }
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

    /// Ana's skills: the fee skills and two more, as ESI sends every trained skill.
    fn ana_skills() -> CharacterSkills {
        CharacterSkills {
            levels: [(3_446, 5), (11_453, 4), (16_622, 4), (23_121, 3)]
                .into_iter()
                .collect(),
            total_sp: 21_000_000,
        }
    }

    /// Ana's standings: the Caldari State and the Caldari Navy.
    fn ana_standings() -> Vec<NpcStanding> {
        vec![
            NpcStanding {
                from_id: 500_001,
                from: StandingFrom::Faction,
                hundredths: 523,
            },
            NpcStanding {
                from_id: 1_000_035,
                from: StandingFrom::NpcCorp,
                hundredths: -126,
            },
        ]
    }

    /// Ben's skills: the fee skills and one invention skill, all different from Ana's.
    fn ben_skills() -> CharacterSkills {
        CharacterSkills {
            levels: [(3_446, 2), (11_453, 1), (16_622, 3)].into_iter().collect(),
            total_sp: 3_000_000,
        }
    }

    /// Ben's standings: the Caldari State and the Caldari Navy, both positive.
    fn ben_standings() -> Vec<NpcStanding> {
        vec![
            NpcStanding {
                from_id: 500_001,
                from: StandingFrom::Faction,
                hundredths: 100,
            },
            NpcStanding {
                from_id: 1_000_035,
                from: StandingFrom::NpcCorp,
                hundredths: 200,
            },
        ]
    }

    /// The window the checks run in: tall, so that a drop-down's list fits below its box.
    fn start(env: &Env, eve: FakeEve) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(eve),
            market: Box::new(crate::offline::Offline),
        };
        let mut harness = crate::ui::start_app(vec2(1280.0, 1400.0), config);
        crate::ui::wait_for_app(&mut harness);
        harness.run_steps(2);
        click(&mut harness, Page::Setup.label());
        assert!(shown(&harness, "Prices"), "the section list shows");
        wait_for_session(&mut harness);
        harness
    }

    /// Runs frames until the worker's start-up read and the automatic refresh have arrived, so
    /// the login is known and the test's own edits do not race the refresh.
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

    const LEVEL_LABELS: [&str; 6] = ["0", "1", "2", "3", "4", "5"];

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

    /// Runs frames until a notice of this level and text is held.
    fn wait_for_notice(harness: &mut Harness<'_, App>, level: Level, text: &str) {
        for _ in 0..500 {
            harness.step();
            if harness
                .state_mut()
                .shared_mut()
                .notices
                .iter()
                .any(|notice| notice.level == level && notice.text == text)
            {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the notice {text:?} did not show");
    }

    #[test]
    fn reading_a_character_fills_the_skills_standings_and_fees() {
        let env = Env::new();
        let (eve, _refuse) = FakeEve::new(vec![ana()]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Fees and skills");
        assert!(
            shown(&harness, "Character Ana Tester"),
            "the character is picked"
        );

        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Notice,
            "Read skills and standings from Ana Tester.",
        );
        harness.run_steps(2);

        assert!(
            marked_on_row(&harness, "Accounting", &LEVEL_LABELS).as_deref() == Some("4"),
            "Accounting is 4"
        );
        assert!(
            marked_on_row(&harness, "Broker Relations", &LEVEL_LABELS).as_deref() == Some("5"),
            "Broker Relations is 5"
        );
        assert_eq!(field_text(&harness, "Caldari State"), "5.23");
        assert_eq!(field_text(&harness, "Caldari Navy"), "-1.26");
        assert!(crate::ui::on_row(&harness, "Sales tax", &["4.20%"]));
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.3683%", "from skills"]
        ));
        assert!(shown(
            &harness,
            "Ana Tester: Accounting IV, Broker Relations V, Caldari State 5.23, Caldari Navy -1.26"
        ));
        assert!(shown(&harness, "Read just now"));
        let mut store = env.store();
        assert_eq!(store.character_skills(ANA).unwrap(), ana_skills().levels);
        assert_eq!(
            store.character_standings(ANA).unwrap(),
            vec![
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_035,
                    standing: standing(-126),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_001,
                    standing: standing(523),
                },
            ]
        );
        assert_eq!(
            store.fee_settings().unwrap(),
            FeeSettings::default(),
            "the Typed fallback row is left as it was"
        );
    }

    #[test]
    fn a_read_keeps_a_broker_fee_typed_before_it() {
        let env = Env::new();
        let (eve, _refuse) = FakeEve::new(vec![ana()]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Fees and skills");
        replace_text(&mut harness, "Own broker fee", "1.5");
        assert_eq!(
            env.store().fee_settings().unwrap().broker_override,
            Some(Rate::from_ppm(15_000))
        );

        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Notice,
            "Read skills and standings from Ana Tester.",
        );
        harness.run_steps(2);

        assert_eq!(field_text(&harness, "Own broker fee"), "1.5");
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.50%", "typed"]
        ));
        assert_eq!(
            env.store().fee_settings().unwrap(),
            FeeSettings {
                broker_override: Some(Rate::from_ppm(15_000)),
                ..FeeSettings::default()
            }
        );
        assert_eq!(
            env.store().character_skills(ANA).unwrap(),
            ana_skills().levels
        );
    }

    #[test]
    fn a_refused_read_leaves_the_fields_and_says_to_log_in_again() {
        let env = Env::new();
        let (eve, refuse) = FakeEve::new(vec![ana()]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Fees and skills");
        click_level(&mut harness, "Accounting", "3");
        click_level(&mut harness, "Broker Relations", "2");
        replace_text(&mut harness, "Caldari State", "2.00");
        replace_text(&mut harness, "Caldari Navy", "-0.50");
        let before_skills = env.store().character_skills(ANA).unwrap();
        let before_standings = env.store().character_standings(ANA).unwrap();
        assert_eq!(before_skills.get(&16_622), Some(&3));
        assert_eq!(before_skills.get(&3_446), Some(&2));
        assert!(before_standings.iter().any(|entry| {
            entry.from == StandingKind::Faction
                && entry.from_id == 500_001
                && entry.standing == standing(200)
        }));
        assert!(before_standings.iter().any(|entry| {
            entry.from == StandingKind::NpcCorp
                && entry.from_id == 1_000_035
                && entry.standing == standing(-50)
        }));

        *refuse
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Failure::Server403);
        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Error,
            "Could not read Ana Tester: EVE refused. Log in again and allow skills and standings.",
        );
        harness.run_steps(2);

        assert!(shown(&harness, "ERROR"));
        assert!(
            !disabled(&harness, "Read skills"),
            "the player can try again"
        );
        assert!(shown(
            &harness,
            "Could not read Ana Tester: EVE refused. Log in again and allow skills and standings."
        ));
        assert!(
            marked_on_row(&harness, "Accounting", &LEVEL_LABELS).as_deref() == Some("3"),
            "Accounting stays 3"
        );
        assert!(
            marked_on_row(&harness, "Broker Relations", &LEVEL_LABELS).as_deref() == Some("2"),
            "Broker Relations stays 2"
        );
        assert_eq!(field_text(&harness, "Caldari State"), "2.00");
        assert_eq!(field_text(&harness, "Caldari Navy"), "-0.50");
        assert_eq!(env.store().character_skills(ANA).unwrap(), before_skills);
        assert_eq!(
            env.store().character_standings(ANA).unwrap(),
            before_standings
        );
        assert_eq!(env.store().fee_settings().unwrap(), FeeSettings::default());
    }

    #[test]
    fn with_no_character_the_read_row_says_typed_and_disables_read() {
        let env = Env::new();
        let (eve, _refuse) = FakeEve::new(Vec::new());
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Fees and skills");

        assert!(shown(&harness, "Character Typed"));
        assert!(disabled(&harness, "Read skills"));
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
                modifiers: Modifiers::NONE,
            });
            harness.run_steps(1);
        }
        harness.run_steps(3);
    }

    #[test]
    fn reading_a_character_sets_every_invention_skill() {
        let env = Env::new();
        let seeded_skills: BTreeMap<u32, u8> = [(3_446, 1), (16_622, 1)].into_iter().collect();
        let seeded_standings = vec![CharacterStanding {
            from: StandingKind::Faction,
            from_id: 500_001,
            standing: standing(100),
        }];
        {
            let mut store = env.store();
            store
                .save_character_skills(ANA, "Ana Tester", &seeded_skills, NOW - 100)
                .unwrap();
            store
                .save_character_standings(ANA, "Ana Tester", &seeded_standings, NOW - 100)
                .unwrap();
        }
        let (eve, _refuse) = FakeEve::new(vec![ana()]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Invention skills");
        assert!(
            shown(&harness, "Character Ana Tester"),
            "the character is picked"
        );

        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Notice,
            "Read invention skills from Ana Tester.",
        );
        harness.run_steps(2);

        assert_eq!(
            marked_on_row(&harness, "Electronic Engineering", &LEVEL_LABELS).as_deref(),
            Some("4"),
            "Electronic Engineering is 4"
        );
        assert_eq!(
            marked_on_row(&harness, "Gallente", &LEVEL_LABELS).as_deref(),
            Some("3"),
            "Gallente is 3"
        );
        for name in [
            "Amarr",
            "Graviton Physics",
            "Mechanical Engineering",
            "Minmatar",
            "Minmatar Starship Engineering",
        ] {
            assert_eq!(
                marked_on_row(&harness, name, &LEVEL_LABELS).as_deref(),
                Some("0"),
                "{name} is 0"
            );
        }
        let mut store = env.store();
        assert_eq!(store.character_skills(ANA).unwrap(), ana_skills().levels);
        assert_eq!(
            store.character_standings(ANA).unwrap(),
            seeded_standings,
            "the invention read leaves standings untouched"
        );
        assert_eq!(
            store.invention_skills().unwrap(),
            BTreeMap::new(),
            "the old Typed fallback settings are not written"
        );
    }

    #[test]
    fn an_invention_read_keeps_a_fully_read_characters_empty_standings() {
        let env = Env::new();
        {
            let mut store = env.store();
            store
                .save_fee_settings(&FeeSettings {
                    accounting: 5,
                    broker_relations: 5,
                    faction_standing: standing(523),
                    corporation_standing: standing(610),
                    broker_override: None,
                })
                .unwrap();
            let skills: BTreeMap<u32, u8> = [(3_446, 5), (16_622, 5)].into_iter().collect();
            store
                .save_character_skills(ANA, "Ana Tester", &skills, NOW)
                .unwrap();
            store
                .save_character_standings(ANA, "Ana Tester", &[], NOW)
                .unwrap();
        }
        let (eve, _refuse) = FakeEve::new(vec![ana()]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Fees and skills");
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.50%", "15.00M on 1B ISK"]
        ));

        open_section(&mut harness, "Invention skills");
        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Notice,
            "Read invention skills from Ana Tester.",
        );
        harness.run_steps(2);

        let mut store = env.store();
        assert_eq!(
            store.character_standings(ANA).unwrap(),
            Vec::new(),
            "a read with no standings must stay empty"
        );
        assert_eq!(store.character_skills(ANA).unwrap(), ana_skills().levels);
        assert_eq!(
            store
                .character_read(ANA)
                .unwrap()
                .expect("record")
                .standings_at,
            Some(NOW)
        );
        open_section(&mut harness, "Fees and skills");
        assert!(crate::ui::on_row(
            &harness,
            "Sales tax",
            &["4.20%", "42.00M on 1B ISK"]
        ));
        assert!(crate::ui::on_row(
            &harness,
            "Broker fee",
            &["1.50%", "15.00M on 1B ISK"]
        ));
    }

    #[test]
    fn a_refused_invention_read_leaves_the_rows_and_says_to_log_in_again() {
        let env = Env::new();
        let (eve, refuse) = FakeEve::new(vec![ana()]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Invention skills");
        click_level(&mut harness, "Electronic Engineering", "3");
        let before = env.store().character_skills(ANA).unwrap();
        let before_standings = env.store().character_standings(ANA).unwrap();
        assert_eq!(before.get(&11_453), Some(&3));

        *refuse
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Failure::Server403);
        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Error,
            "Could not read Ana Tester: EVE refused. Log in again and allow skills and standings.",
        );
        harness.run_steps(2);

        assert!(shown(&harness, "ERROR"));
        assert_eq!(
            marked_on_row(&harness, "Electronic Engineering", &LEVEL_LABELS).as_deref(),
            Some("3"),
            "Electronic Engineering stays 3"
        );
        assert_eq!(
            marked_on_row(&harness, "Mechanical Engineering", &LEVEL_LABELS).as_deref(),
            Some("0"),
            "an unset row stays at 0"
        );
        assert_eq!(env.store().character_skills(ANA).unwrap(), before);
        assert_eq!(
            env.store().character_standings(ANA).unwrap(),
            before_standings
        );
        assert_eq!(env.store().invention_skills().unwrap(), BTreeMap::new());
    }

    #[test]
    fn with_no_character_the_invention_read_row_says_typed_and_disables_read() {
        let env = Env::new();
        let (eve, _refuse) = FakeEve::new(Vec::new());
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Invention skills");

        assert!(shown(&harness, "Character Typed"));
        assert!(disabled(&harness, "Read skills"));
    }

    #[test]
    fn both_panels_read_in_one_session_and_keep_their_own_results() {
        let env = Env::new();
        let (eve, _refuse) = FakeEve::new(vec![ana()]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Fees and skills");
        assert!(
            shown(&harness, "Character Ana Tester"),
            "Fees makes its own pick"
        );

        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Notice,
            "Read skills and standings from Ana Tester.",
        );
        harness.run_steps(2);

        // The section list shows every entry, so the other panel is opened from it.
        open_section(&mut harness, "Invention skills");
        assert!(
            shown(&harness, "Character Ana Tester"),
            "Invention makes its own pick"
        );
        assert!(
            !disabled(&harness, "Read skills"),
            "the finished Fees read left the shared Read idle"
        );

        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Notice,
            "Read invention skills from Ana Tester.",
        );
        harness.run_steps(2);

        let notices = &harness.state_mut().shared_mut().notices;
        let held = |text: &str| {
            notices
                .iter()
                .any(|notice| notice.level == Level::Notice && notice.text == text)
        };
        assert!(
            held("Read skills and standings from Ana Tester."),
            "the Fees notice is still held"
        );
        assert!(
            held("Read invention skills from Ana Tester."),
            "the Invention notice is still held"
        );

        // Back to Fees from the list: its read still stands.
        open_section(&mut harness, "Fees and skills");
        assert_eq!(
            marked_on_row(&harness, "Accounting", &LEVEL_LABELS).as_deref(),
            Some("4"),
            "the Fees read still stands"
        );
        assert_eq!(field_text(&harness, "Caldari State"), "5.23");

        let mut store = env.store();
        assert_eq!(store.fee_settings().unwrap(), FeeSettings::default());
        assert_eq!(store.character_skills(ANA).unwrap(), ana_skills().levels);
        assert_eq!(
            store.character_standings(ANA).unwrap(),
            vec![
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_035,
                    standing: standing(-126),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_001,
                    standing: standing(523),
                },
            ]
        );
    }

    #[test]
    fn reading_one_character_saves_only_that_character() {
        let env = Env::new();
        let ana_seed: BTreeMap<u32, u8> = [(3_446, 1), (16_622, 1)].into_iter().collect();
        let ana_seed_standings = vec![CharacterStanding {
            from: StandingKind::Faction,
            from_id: 500_001,
            standing: standing(100),
        }];
        let ben_seed: BTreeMap<u32, u8> =
            [(3_446, 2), (11_453, 1), (16_622, 2)].into_iter().collect();
        let ben_seed_standings = vec![CharacterStanding {
            from: StandingKind::Faction,
            from_id: 500_001,
            standing: standing(250),
        }];
        {
            let mut store = env.store();
            store
                .save_character_skills(ANA, "Ana Tester", &ana_seed, NOW - 100)
                .unwrap();
            store
                .save_character_standings(ANA, "Ana Tester", &ana_seed_standings, NOW - 100)
                .unwrap();
            store
                .save_character_skills(BEN, "Ben Tester", &ben_seed, NOW - 100)
                .unwrap();
            store
                .save_character_standings(BEN, "Ben Tester", &ben_seed_standings, NOW - 100)
                .unwrap();
        }
        let (eve, _refuse) = FakeEve::new(vec![ana(), character(BEN, "Ben Tester")]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Fees and skills");
        assert!(shown(&harness, "Character Ana Tester"));

        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Notice,
            "Read skills and standings from Ana Tester.",
        );
        harness.run_steps(2);
        {
            let mut store = env.store();
            assert_eq!(store.character_skills(ANA).unwrap(), ana_skills().levels);
            assert_eq!(store.character_skills(BEN).unwrap(), ben_seed);
            assert_eq!(
                store.character_standings(BEN).unwrap(),
                ben_seed_standings,
                "reading Ana leaves Ben's standings alone"
            );
        }

        crate::ui::pick(&mut harness, "Character", "Ben Tester");
        click(&mut harness, "Read skills");
        wait_for_notice(
            &mut harness,
            Level::Notice,
            "Read skills and standings from Ben Tester.",
        );
        harness.run_steps(2);
        let mut store = env.store();
        assert_eq!(store.character_skills(BEN).unwrap(), ben_skills().levels);
        assert_eq!(
            store.character_skills(ANA).unwrap(),
            ana_skills().levels,
            "reading Ben leaves Ana's skills alone"
        );
        assert_eq!(
            store.character_standings(ANA).unwrap(),
            vec![
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_035,
                    standing: standing(-126),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_001,
                    standing: standing(523),
                },
            ],
            "reading Ben leaves Ana's standings alone"
        );
        assert_eq!(
            store.character_standings(BEN).unwrap(),
            vec![
                CharacterStanding {
                    from: StandingKind::NpcCorp,
                    from_id: 1_000_035,
                    standing: standing(200),
                },
                CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_001,
                    standing: standing(100),
                },
            ]
        );
    }

    #[test]
    fn a_manual_read_refused_for_no_permission_or_forbidden_shows_the_refusal() {
        let env = Env::new();
        let (eve, failure) = FakeEve::new(vec![ana()]);
        let mut harness = start(&env, eve);
        open_section(&mut harness, "Fees and skills");
        for kind in [Failure::NoPermission, Failure::Forbidden] {
            *failure
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(kind);
            harness.state_mut().shared_mut().notices.clear();
            click(&mut harness, "Read skills");
            wait_for_notice(
                &mut harness,
                Level::Error,
                "Could not read Ana Tester: EVE refused. Log in again and allow skills and standings.",
            );
            harness.run_steps(2);
            assert!(shown(
                &harness,
                "Could not read Ana Tester: EVE refused. Log in again and allow skills and standings."
            ));
        }
    }
}
