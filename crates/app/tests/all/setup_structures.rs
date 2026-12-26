//! Acceptance tests for the Structures card on the Setup page: the rows, the name fields that
//! save and clear, the refused name, the empty text and the bottom picture. The game data is the
//! build 3607705 fixture; the store and the structure names are in a temp folder. The clock is
//! fixed at 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::BTreeSet;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};

    use egui::accesskit::Role;
    use egui::{Key, Modifiers, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use eve_means_of_profit::rail::Page;
    use eve_means_of_profit::session::NoEve;
    use eve_means_of_profit::{App, AppConfig};
    use mop_esi::characters::{Character, Login};
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::{Store, StoreError};
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const HOME_FORT: i64 = 1_035_466_617_946;
    const REFUSED: i64 = 1_035_466_617_999;
    const STAGING: i64 = 1_035_466_618_000;
    const PERIMETER_POST: i64 = 1_035_466_618_001;
    const WHY: &str = "No structures yet.";
    const CHARACTERS: &str = "Characters";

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

        /// A folder with a path that does not change between runs, for the picture: the page shows
        /// the data folder, and a temp name would make the picture differ every time.
        fn fixed() -> Self {
            let root = std::env::temp_dir().join("eve-means-of-profit-structures-snapshots");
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
            folders
        }

        fn store(&self) -> Store {
            Store::open(&self.data.join("user.sqlite"), NOW)
                .unwrap()
                .store
        }

        /// The structures EVE gave, as the naming step writes them: Home Fort is named and in Jita,
        /// and the refused one has no name.
        fn write_places(&self) {
            let text = format!(
                "{{\"version\":1,\"structures\":{{\
                 \"{HOME_FORT}\":{{\"name\":\"Home Fort\",\"system_id\":30000142,\"refused\":false,\"checked_at\":990000}},\
                 \"{REFUSED}\":{{\"name\":null,\"system_id\":null,\"refused\":true,\"checked_at\":999000}}}}}}"
            );
            fs::create_dir_all(self.data.join("esi")).unwrap();
            fs::write(self.data.join("esi").join("places.json"), text).unwrap();
        }

        /// The four rows the structures picture shows: a second named structure in Perimeter.
        fn write_picture_places(&self) {
            let text = format!(
                "{{\"version\":1,\"structures\":{{\
                 \"{HOME_FORT}\":{{\"name\":\"Home Fort\",\"system_id\":30000142,\"refused\":false,\"checked_at\":990000}},\
                 \"{REFUSED}\":{{\"name\":null,\"system_id\":null,\"refused\":true,\"checked_at\":999000}},\
                 \"{PERIMETER_POST}\":{{\"name\":\"Perimeter Post\",\"system_id\":30000144,\"refused\":false,\"checked_at\":992800}}}}}}"
            );
            fs::create_dir_all(self.data.join("esi")).unwrap();
            fs::write(self.data.join("esi").join("places.json"), text).unwrap();
        }

        /// The typed names the rows show: one for a named structure and one for a structure EVE has
        /// no entry for.
        fn type_names(&self) {
            let mut store = self.store();
            store
                .set_structure_name(HOME_FORT, "Home Raitaru", NOW)
                .unwrap();
            store.set_structure_name(STAGING, "Staging", NOW).unwrap();
        }
    }

    /// The window the checks run in: tall, so that the Structures panel shows its rows.
    fn start(folders: &Folders) -> Harness<'static, App> {
        start_at(folders, vec2(1280.0, 1400.0))
    }

    fn start_at(folders: &Folders, size: egui::Vec2) -> Harness<'static, App> {
        history_off(&folders.data.join("user.sqlite"));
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
        {
            let target = harness
                .query_all_by_label(label)
                .next()
                .unwrap_or_else(|| panic!("no node labelled {label}"));
            target.scroll_to_me();
        }
        harness.run_steps(2);
        {
            let target = harness
                .query_all_by_label(label)
                .next()
                .unwrap_or_else(|| panic!("no node labelled {label}"));
            target.click();
        }
        harness.run_steps(3);
    }

    /// Opens a Setup section by clicking its entry in the list.
    fn open_section(harness: &mut Harness<'_, App>, section: &str) {
        click(harness, section);
        harness.run_steps(2);
    }

    /// Clicks a button in the Settings page body, not the rail's page entry with the same label.
    fn click_page_button(harness: &mut Harness<'_, App>, label: &str) {
        page_button(harness, label).scroll_to_me();
        harness.run_steps(2);
        page_button(harness, label).hover();
        harness.run_steps(2);
        page_button(harness, label).click();
        harness.run_steps(3);
    }

    fn page_button<'h>(harness: &'h Harness<'_, App>, label: &str) -> egui_kittest::Node<'h> {
        let wanted = label.to_owned();
        harness
            .query_all_by(move |node| {
                node.role() == Role::Button && node.label().as_deref() == Some(wanted.as_str())
            })
            .find(|node| node.rect().min.x > 300.0)
            .unwrap_or_else(|| panic!("no page button labelled {label}"))
    }

    fn press(harness: &mut Harness<'_, App>, key: Key, times: usize) {
        for _ in 0..times {
            harness.key_press(key);
            harness.run_steps(2);
        }
    }

    /// The name field of the structure with EVE name `eve`, found by its accessible name.
    fn field_node<'h>(harness: &'h Harness<'_, App>, eve: &str) -> egui_kittest::Node<'h> {
        let wanted = format!("Name {eve}");
        harness
            .query_all_by(move |node| {
                node.role() == Role::TextInput && node.label().as_deref() == Some(wanted.as_str())
            })
            .next()
            .unwrap_or_else(|| panic!("no name field for {eve}"))
    }

    fn reveal_field(harness: &mut Harness<'_, App>, eve: &str) {
        field_node(harness, eve).scroll_to_me();
        harness.run_steps(2);
    }

    fn click_field(harness: &mut Harness<'_, App>, eve: &str) {
        reveal_field(harness, eve);
        field_node(harness, eve).hover();
        harness.run_steps(2);
        field_node(harness, eve).click();
        harness.run_steps(2);
    }

    fn type_into(harness: &mut Harness<'_, App>, eve: &str, text: &str) {
        click_field(harness, eve);
        field_node(harness, eve).type_text(text);
        harness.run_steps(3);
    }

    fn replace_into(harness: &mut Harness<'_, App>, eve: &str, text: &str) {
        click_field(harness, eve);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        harness.key_press(Key::Backspace);
        harness.run_steps(2);
        if !text.is_empty() {
            field_node(harness, eve).type_text(text);
        }
        harness.run_steps(3);
    }

    fn field_text(harness: &Harness<'_, App>, eve: &str) -> String {
        field_node(harness, eve)
            .accesskit_node()
            .value()
            .unwrap_or_default()
    }

    /// The label of the place a name shows, from the session the page reads.
    fn label_of(harness: &mut Harness<'_, App>, id: i64) -> String {
        let shared = harness.state_mut().shared_mut();
        shared.session.place_label(id, shared.sde.as_ref())
    }

    /// The one node with this label, and where it is on the screen.
    fn rect_of(harness: &Harness<'_, App>, text: &str) -> egui::Rect {
        let mut nodes = harness.query_all_by_label(text);
        let node = nodes
            .next()
            .unwrap_or_else(|| panic!("no node labelled {text}"));
        assert!(nodes.next().is_none(), "more than one node labelled {text}");
        node.rect()
    }

    /// Every cell of a row is on the row's line, and they run left to right.
    fn assert_row(cells: &[egui::Rect], y: f32) {
        for cell in cells {
            assert!((cell.center().y - y).abs() < 2.0, "a cell is off its row");
        }
        for pair in cells.windows(2) {
            assert!(pair[0].min.x < pair[1].min.x, "the cells run left to right");
        }
    }

    /// The background price refresh stays off here: the test asks for each download itself.
    fn history_off(db: &Path) {
        let mut store = Store::open(db, NOW).expect("the store opens").store;
        let mut settings = store.history_settings().expect("history settings");
        settings.auto_refresh = false;
        store
            .save_history_settings(&settings)
            .expect("history settings saved");
    }

    #[test]
    fn the_panel_lists_the_structures_in_order() {
        let folders = Folders::new();
        folders.write_places();
        folders.type_names();
        let mut harness = start(&folders);
        open_section(&mut harness, "Structures");

        for entry in [
            "Price history",
            "Price rules",
            "Fees and skills",
            "Freight services",
            "Facilities",
            "Structures",
            "Invention skills",
            "Display",
        ] {
            assert!(shown(&harness, entry), "the {entry} entry shows");
        }
        assert!(
            !shown(&harness, "Value prices"),
            "Value prices is one section now"
        );
        assert!(!shown(&harness, WHY), "the empty text is absent");
        let empty_button_shows = harness
            .query_all_by(|node| {
                node.role() == Role::Button && node.label().as_deref() == Some(CHARACTERS)
            })
            .any(|node| node.rect().min.x > 300.0);
        assert!(!empty_button_shows, "the empty button is absent");

        // Row 1: EVE's name, typed name field, system, check time and access.
        let row_one = [
            rect_of(&harness, "Home Fort"),
            rect_of(&harness, "Jita"),
            rect_of(&harness, "2h"),
            rect_of(&harness, "Yes"),
        ];
        // Row 2: refused, so no system and No access in the stale colour.
        let row_two = [
            rect_of(&harness, "Structure 1035466617999"),
            rect_of(&harness, "16m"),
            rect_of(&harness, "No access"),
        ];
        // Row 3: a typed name only, so no system, check time or access.
        let row_three = [rect_of(&harness, "Structure 1035466618000")];
        assert_row(&row_one, row_one[0].center().y);
        assert_row(&row_two, row_two[0].center().y);
        assert_row(&row_three, row_three[0].center().y);
        assert!(
            row_one[0].center().y < row_two[0].center().y,
            "row 1 is above row 2"
        );
        assert!(
            row_two[0].center().y < row_three[0].center().y,
            "row 2 is above row 3"
        );
        assert_eq!(field_text(&harness, "Home Fort"), "Home Raitaru");
        assert_eq!(field_text(&harness, "Structure 1035466618000"), "Staging");
        assert_eq!(field_text(&harness, "Structure 1035466617999"), "");
        let field = field_node(&harness, "Home Fort").rect();
        assert_eq!(field.height(), 24.0, "a name field is 24 points tall");
        assert!(
            field.left() > row_one[0].max.x,
            "the field is right of EVE's name"
        );

        // Row 2 has one missing system; row 3 has three dashes: system, check time and access.
        let (row_two_y, row_three_y) = (row_two[0].center().y, row_three[0].center().y);
        let mut dashes: Vec<f32> = harness
            .query_all_by_label("–")
            .map(|node| node.rect().center().y)
            .filter(|y| (y - row_two_y).abs() < 2.0 || (y - row_three_y).abs() < 2.0)
            .collect();
        dashes.sort_by(f32::total_cmp);
        assert_eq!(
            dashes.len(),
            4,
            "row 2 and row 3 show a dash for each missing value"
        );
        assert!(
            (dashes[0] - row_two_y).abs() < 2.0,
            "the first dash is on row 2"
        );
        assert!(
            (dashes[1] - row_three_y).abs() < 2.0,
            "the second dash is on row 3"
        );
        assert!(
            (dashes[2] - row_three_y).abs() < 2.0,
            "the third dash is on row 3"
        );
        assert!(
            (dashes[3] - row_three_y).abs() < 2.0,
            "the fourth dash is on row 3"
        );

        // Footer pair: Structures and the count, below the last row.
        assert!(shown(&harness, "3"), "the footer counts the rows");
        let footer = harness
            .query_all_by_label("Structures")
            .last()
            .expect("the footer pair label");
        assert!(
            footer.rect().center().y > row_three_y,
            "the footer pair is below the rows"
        );
    }

    #[test]
    fn a_typed_name_saves_and_shows_everywhere() {
        let folders = Folders::new();
        folders.write_places();
        folders.type_names();
        let mut harness = start(&folders);
        open_section(&mut harness, "Structures");

        type_into(&mut harness, "Structure 1035466617999", "  Keepstar  ");
        press(&mut harness, Key::Enter, 1);

        assert_eq!(
            folders.store().structure_name(REFUSED).unwrap().as_deref(),
            Some("Keepstar")
        );
        assert_eq!(label_of(&mut harness, REFUSED), "Keepstar");
        assert_eq!(
            field_text(&harness, "Structure 1035466617999"),
            "Keepstar",
            "the field shows the saved trimmed name"
        );
        assert_eq!(
            field_text(&harness, "Home Fort"),
            "Home Raitaru",
            "the other rows keep their names"
        );
    }

    #[test]
    fn clearing_a_typed_name_brings_eves_name_back() {
        let folders = Folders::new();
        folders.write_places();
        folders.type_names();
        let mut harness = start(&folders);
        open_section(&mut harness, "Structures");

        replace_into(&mut harness, "Home Fort", "");
        press(&mut harness, Key::Enter, 1);

        assert_eq!(folders.store().structure_name(HOME_FORT).unwrap(), None);
        assert_eq!(label_of(&mut harness, HOME_FORT), "Home Fort");
        assert_eq!(field_text(&harness, "Home Fort"), "");
        assert!(
            !shown(&harness, "Home Raitaru"),
            "the cleared name is gone from the page"
        );
    }

    #[test]
    fn a_name_too_long_stays_in_the_field_until_escape() {
        let folders = Folders::new();
        folders.write_places();
        folders.type_names();
        let mut harness = start(&folders);
        open_section(&mut harness, "Structures");
        let too_long = "a".repeat(101);

        replace_into(&mut harness, "Home Fort", &too_long);
        press(&mut harness, Key::Enter, 1);

        let error = StoreError::TooLarge.to_string();
        assert_eq!(
            field_text(&harness, "Home Fort"),
            too_long,
            "the refused name stays in its field"
        );
        harness.remove_cursor();
        harness.run_steps(2);
        assert!(
            !shown(&harness, &error),
            "the reason is on hover, not drawn as a line"
        );
        let tip = crate::ui::hover(&mut harness, "Name Home Fort");
        assert!(
            tip.iter().any(|line| line.contains(&error)),
            "the reason shows on hover, got {tip:?}"
        );
        let field_rect = field_node(&harness, "Home Fort").rect();
        assert!(
            crate::ui::coloured(&mut harness, field_rect),
            "the refused field is drawn in the error colour"
        );
        assert_eq!(
            folders
                .store()
                .structure_name(HOME_FORT)
                .unwrap()
                .as_deref(),
            Some("Home Raitaru"),
            "the store keeps the saved name"
        );
        assert_eq!(
            label_of(&mut harness, HOME_FORT),
            "Home Raitaru",
            "other pages keep the saved name"
        );

        press(&mut harness, Key::Escape, 1);
        assert!(!shown(&harness, &error), "Esc closes the error");
        assert_eq!(
            field_text(&harness, "Home Fort"),
            "Home Raitaru",
            "Esc puts the saved name back"
        );
        assert_eq!(label_of(&mut harness, HOME_FORT), "Home Raitaru");
        assert_eq!(
            folders
                .store()
                .structure_name(HOME_FORT)
                .unwrap()
                .as_deref(),
            Some("Home Raitaru")
        );
    }

    #[test]
    fn with_no_structures_the_panel_says_so() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Structures");

        assert!(shown(&harness, WHY), "the empty text shows");
        assert!(shown(&harness, CHARACTERS), "the one button shows");
        assert!(!shown(&harness, "Structure"), "no table header shows");
        assert!(!shown(&harness, "Checked"), "no check column shows");
        assert!(!shown(&harness, "Access"), "no access column shows");
        let fields = harness
            .query_all_by(|node| node.role() == Role::TextInput)
            .count();
        assert_eq!(fields, 0, "no name fields show without structures");
        assert!(!shown(&harness, "0"), "no footer count shows");
    }

    #[test]
    fn with_no_characters_the_empty_state_offers_characters() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Structures");

        assert!(shown(&harness, WHY));
        assert!(shown(&harness, CHARACTERS), "the Characters button shows");
        assert!(!shown(&harness, "Add character"));
        assert!(!shown(&harness, "Refresh a character"));

        click_page_button(&mut harness, CHARACTERS);
        assert!(
            shown(&harness, "jEve data"),
            "Characters opens from the empty state"
        );
    }

    #[test]
    fn with_a_character_but_no_structures_the_empty_state_still_offers_characters() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Structures");
        harness
            .state_mut()
            .shared_mut()
            .session
            .put_character(Character {
                id: 42,
                name: "Main".to_owned(),
                scopes: BTreeSet::new(),
                added_at: NOW,
                login: Login::Ok,
            });
        harness.run_steps(2);

        assert!(shown(&harness, WHY));
        assert!(shown(&harness, CHARACTERS), "the Characters button shows");
        assert!(!shown(&harness, "Add character"));
        assert!(!shown(&harness, "Refresh a character"));

        click_page_button(&mut harness, CHARACTERS);
        assert!(
            shown(&harness, "jEve data"),
            "Characters opens from the empty state"
        );
    }

    #[test]
    fn the_panel_is_taken_for_the_owner() {
        let folders = Folders::fixed();
        folders.write_picture_places();
        folders.type_names();
        let mut harness = start_at(&folders, vec2(1280.0, 720.0));
        open_section(&mut harness, "Structures");
        crate::ui::hide_database_size(&harness);
        assert!(shown(&harness, "Structures"), "the Structures card shows");
        assert_eq!(field_text(&harness, "Home Fort"), "Home Raitaru");
        assert_eq!(field_text(&harness, "Perimeter Post"), "");
        assert!(shown(&harness, "No access"));
        assert!(shown(&harness, "4"), "the footer counts the four rows");
        harness.remove_cursor();
        harness.run();
        crate::ui::picture(&mut harness, "settings-structures");
    }
}
