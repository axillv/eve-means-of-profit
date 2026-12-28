//! Acceptance tests for the Setup page's Fees and skills panel and the system and tax of a facility.
//! The game data is the build 3607705 fixture, imported in each test; the store is in a temp folder.
//! The clock is fixed at 1,000,000.
#[cfg(test)]
mod tests {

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
    use mop_core::fees::Standing;
    use mop_core::industry::TypeId;
    use mop_core::money::Rate;
    use mop_sde::{Fetch, FetchError, Security, import};
    use mop_store::{FeeSettings, Store};
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    /// The Raitaru, an engineering complex, and the four rigs that fit it for manufacturing.
    const RAITARU: TypeId = 35_825;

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

    /// The window the checks run in: tall, so that a drop-down's list fits below its box. The
    /// pictures are taken at the size the owner asked for, see [`start_at`].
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
        let mut harness = crate::ui::start_app(size, config);
        crate::ui::wait_for_app(&mut harness);
        harness.run_steps(2);
        click(&mut harness, Page::Setup.label());
        assert!(shown(&harness, "Prices"), "the section list shows");
        harness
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
    fn the_seller_card_says_the_skills_and_standings_are_used_for_every_character() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Fees and skills");
        let hover = "Skills and standings per character come in a later version.";
        assert!(crate::ui::on_row(
            &harness,
            "Used for",
            &["Every character"]
        ));
        assert_eq!(
            crate::ui::hover(&mut harness, "Every character"),
            vec![hover]
        );
        harness.remove_cursor();
        harness.run();
        assert_eq!(crate::ui::hover(&mut harness, "Used for"), vec![hover]);
    }

    #[test]
    fn the_fees_picture_is_taken_for_the_owner() {
        let folders = Folders::new();
        let mut harness = start_at(&folders, vec2(1280.0, 720.0));
        crate::ui::hide_database_size(&harness);
        open_section(&mut harness, "Fees and skills");
        crate::ui::click_on_row(&mut harness, "Accounting", "4");
        crate::ui::click_on_row(&mut harness, "Broker Relations", "5");
        replace_text(&mut harness, "Caldari State", "5.23");
        replace_text(&mut harness, "Caldari Navy", "-1.25");
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        crate::ui::snapshot(&mut harness, "settings-fees");
    }
}
