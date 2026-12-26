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

    use egui::accesskit::Toggled;
    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use eve_means_of_profit::rail::Page;
    use eve_means_of_profit::session::NoEve;
    use eve_means_of_profit::{App, AppConfig};
    use mop_core::industry::TypeId;
    use mop_core::invention::AttemptRule;
    use mop_core::money::Rate;
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::Store;
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const ELECTRONIC_ENGINEERING: TypeId = 11_453;
    const GALLENTE_ENCRYPTION: TypeId = 23_121;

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

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
    }

    /// A data folder with the fixture imported as the installed game data, and an empty store.
    struct Folders {
        _dir: Option<TempDir>,
        data: PathBuf,
        cache: PathBuf,
    }

    impl Folders {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let root = dir.path().to_path_buf();
            Self::at(&root, Some(dir))
        }

        /// A folder with a path that does not change between runs, for a picture: the page shows
        /// the data folder, and a temp name would make the picture differ every time.
        fn fixed(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("eve-means-of-profit-{name}-snapshots"));
            drop(fs::remove_dir_all(&root));
            Self::at(&root, None)
        }

        fn at(root: &Path, dir: Option<TempDir>) -> Self {
            let data = root.join("data");
            let cache = root.join("cache");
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
        start_at(folders, vec2(1280.0, 1400.0))
    }

    fn start_at(folders: &Folders, size: egui::Vec2) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: folders.data.clone(),
            cache_dir: folders.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(NoEve),
            market: Box::new(crate::offline::Offline),
        };
        let mut harness = Harness::builder()
            .with_size(size)
            .with_max_steps(crate::SETTLE_STEPS)
            .build_eframe(move |cc| crate::ui::start_on_today(&cc.egui_ctx, config));
        harness.run_steps(2);
        click(&mut harness, Page::Setup.label());
        assert!(shown(&harness, "Prices"), "the section list shows");
        harness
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

    #[test]
    fn a_fresh_store_shows_the_defaults_and_the_seven_skills() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Invention skills");

        assert!(shown(&harness, "Attempts"), "the rule is named");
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
        let folders = Folders::fixed("invention");
        let mut harness = start_at(&folders, vec2(1280.0, 720.0));
        crate::ui::hide_database_size(&harness);
        open_section(&mut harness, "Invention skills");
        for (skill, level) in [
            ("Electronic Engineering", "4"),
            ("Graviton Physics", "4"),
            ("Mechanical Engineering", "3"),
            ("Minmatar Starship Engineering", "4"),
            ("Amarr", "3"),
            ("Gallente", "4"),
            ("Minmatar", "4"),
        ] {
            click_level(&mut harness, skill, level);
        }
        crate::ui::click_on_row(&mut harness, "Attempts", "90%");
        harness.remove_cursor();
        harness.run_steps(2);
        crate::ui::picture(&mut harness, "settings-invention");
    }

    #[test]
    fn the_markets_picture_is_taken_for_the_owner() {
        let folders = Folders::fixed("markets");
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
