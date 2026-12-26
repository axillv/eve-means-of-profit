//! Acceptance tests for the Setup page's Price rules section: the Build and Assets, net worth
//! rules, and the asset exceptions for an item, a group and a category. The game data is the
//! build 3607705 fixture, imported in each test; the store is in a temp folder. The clock is
//! fixed at 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};

    use egui::accesskit::Role;
    use egui::{Key, Modifiers, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use eve_means_of_profit::build::prices::{Held, decision_prices};
    use eve_means_of_profit::rail::Page;
    use eve_means_of_profit::session::NoEve;
    use eve_means_of_profit::{App, AppConfig};
    use mop_core::freight::Packing;
    use mop_core::money::Money;
    use mop_market::book::PriceRule;
    use mop_market::fuzzwork::{Side, SummaryRow};
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::settings::{PricedBy, RuleTarget, RuleValue, resolve};
    use mop_store::{PlanRecord, Store};
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    /// Tritanium is group 18, category 4 in the fixture.
    const TRITANIUM: u32 = 34;
    const BAD_PRICE: &str = "Type a price in ISK.";
    const NEGATIVE: &str = "A fixed price cannot be negative.";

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
            let root = std::env::temp_dir().join("eve-means-of-profit-price-rules-snapshots");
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

    /// Clicks the last node with this label, which is the one a search popup just added.
    fn click_last(harness: &mut Harness<'_, App>, label: &str) {
        let count = harness.query_all_by_label(label).count();
        assert!(count > 0, "no node labelled {label}");
        click_nth(harness, label, count - 1);
    }

    /// Clicks the button with this exact accessible name, leaving other labels with the name be.
    fn click_button(harness: &mut Harness<'_, App>, label: &str) {
        {
            let target = harness
                .query_all_by(|node| {
                    node.role() == Role::Button && node.label().as_deref() == Some(label)
                })
                .next()
                .unwrap_or_else(|| panic!("no button named {label}"));
            target.scroll_to_me();
        }
        harness.run_steps(2);
        {
            let target = harness
                .query_all_by(|node| {
                    node.role() == Role::Button && node.label().as_deref() == Some(label)
                })
                .next()
                .unwrap_or_else(|| panic!("no button named {label}"));
            target.hover();
        }
        harness.run_steps(2);
        {
            let target = harness
                .query_all_by(|node| {
                    node.role() == Role::Button && node.label().as_deref() == Some(label)
                })
                .next()
                .unwrap_or_else(|| panic!("no button named {label}"));
            target.click();
        }
        harness.run_steps(3);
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

    fn disabled(harness: &Harness<'_, App>, label: &str) -> bool {
        harness
            .query_all_by_label(label)
            .next()
            .unwrap_or_else(|| panic!("no node labelled {label}"))
            .accesskit_node()
            .is_disabled()
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a price")
    }

    /// Opens the New rule card.
    fn open_new_rule(harness: &mut Harness<'_, App>) {
        click_nth(harness, "+ Rule", 0);
        assert!(shown(harness, "New rule"), "the New rule card opens");
    }

    /// Picks one of the Kind choices in the New rule card; choices come after the table.
    fn choose_kind(harness: &mut Harness<'_, App>, kind: &str) {
        let count = harness.query_all_by_label(kind).count();
        assert!(count > 0, "no Kind choice labelled {kind}");
        click_nth(harness, kind, count - 1);
    }

    /// Picks one of the Price dropdown's options in the New rule card.
    fn pick_price(harness: &mut Harness<'_, App>, option: &str) {
        let label = harness
            .query_all_by(|node| {
                node.role() == Role::Button
                    && node.label().is_some_and(|label| {
                        label.starts_with("Price Forge") || label == "Price Fixed"
                    })
            })
            .next()
            .unwrap_or_else(|| panic!("no Price dropdown"))
            .accesskit_node()
            .label()
            .expect("the Price dropdown has a label");
        click(harness, &label);
        click_last(harness, option);
    }

    /// Opens the item search in the New rule card, types `query` and picks `name`.
    fn pick_item(harness: &mut Harness<'_, App>, query: &str, name: &str) {
        click_button(harness, "Applies to");
        type_into(harness, "Search Applies to", query);
        click_last(harness, name);
    }

    /// The number of remove buttons on the exceptions table.
    fn remove_buttons(harness: &Harness<'_, App>) -> usize {
        harness
            .query_all_by(|node| {
                node.label()
                    .is_some_and(|label| label.starts_with("Remove "))
            })
            .count()
    }

    /// Seeds one rule per target: Tritanium, its group and its category.
    fn seed_three_rules(folders: &Folders) {
        let mut store = folders.store();
        store
            .set_price_rule(
                RuleTarget::Item(TRITANIUM),
                Some(RuleValue::Fixed(isk("4.00"))),
                NOW,
            )
            .unwrap();
        store
            .set_price_rule(
                RuleTarget::Group(18),
                Some(RuleValue::Market(PriceRule::BuyFivePercent)),
                NOW,
            )
            .unwrap();
        store
            .set_price_rule(
                RuleTarget::Category(4),
                Some(RuleValue::Market(PriceRule::SellMedian)),
                NOW,
            )
            .unwrap();
    }

    /// Seeds the four rules the picture shows: an item, two groups and a category.
    fn seed_picture_rules(folders: &Folders) {
        let mut store = folders.store();
        store
            .set_price_rule(
                RuleTarget::Item(TRITANIUM),
                Some(RuleValue::Fixed(isk("4.00"))),
                NOW,
            )
            .unwrap();
        store
            .set_price_rule(
                RuleTarget::Group(18),
                Some(RuleValue::Market(PriceRule::BuyFivePercent)),
                NOW,
            )
            .unwrap();
        store
            .set_price_rule(
                RuleTarget::Group(25),
                Some(RuleValue::Market(PriceRule::HighestBuy)),
                NOW,
            )
            .unwrap();
        store
            .set_price_rule(
                RuleTarget::Category(9),
                Some(RuleValue::Fixed(isk("0.00"))),
                NOW,
            )
            .unwrap();
    }

    #[test]
    fn a_fresh_store_shows_the_default_value_price_and_saves_a_pick_for_a_new_app() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Price rules");
        assert!(shown(&harness, "Asset exceptions"));
        assert!(
            harness
                .query_all_by_label("Assets, net worth Forge sell 5%")
                .next()
                .is_some(),
            "the value rule starts at the default"
        );
        assert!(shown(&harness, "No exceptions"));
        assert_eq!(
            folders.store().value_price().unwrap(),
            PriceRule::SellFivePercent
        );

        crate::ui::pick(&mut harness, "Assets, net worth", "Forge buy max");
        assert!(
            harness
                .query_all_by_label("Assets, net worth Forge buy max")
                .next()
                .is_some(),
            "the value rule shows the pick"
        );
        assert_eq!(
            folders.store().value_price().unwrap(),
            PriceRule::HighestBuy
        );
        assert!(shown(&harness, "highest buy order"));
        drop(harness);

        let mut restarted = start(&folders);
        open_section(&mut restarted, "Price rules");
        assert!(
            restarted
                .query_all_by_label("Assets, net worth Forge buy max")
                .next()
                .is_some(),
            "the pick survives a restart"
        );
        assert!(shown(&restarted, "No exceptions"));
    }

    #[test]
    fn rules_for_an_item_a_group_and_a_category_show_and_survive_a_restart() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Price rules");
        assert!(shown(&harness, "Asset exceptions"), "the section shows");
        assert!(shown(&harness, "No exceptions"), "the table is empty");

        // Tritanium, picked from the item search, at a fixed price.
        open_new_rule(&mut harness);
        pick_item(&mut harness, "tritanium", "Tritanium");
        pick_price(&mut harness, "Fixed");
        type_into(&mut harness, "ISK", "4.00");
        click_nth(&mut harness, "Save", 0);
        assert!(
            row_has(&harness, "Tritanium", &["Item", "4.00 ISK"]),
            "the item row shows its name, kind and fixed price"
        );
        assert!(!shown(&harness, "New rule"), "Save closes the form");
        assert_eq!(
            folders.store().price_rules_at(NOW).unwrap(),
            BTreeMap::from([(RuleTarget::Item(TRITANIUM), RuleValue::Fixed(isk("4.00")))])
        );
        assert!(shown(&harness, "Remove Tritanium"));

        // The group Tritanium belongs to, priced by the 5% buy rule.
        open_new_rule(&mut harness);
        choose_kind(&mut harness, "Group");
        type_into(&mut harness, "Applies to", "mineral");
        pick_price(&mut harness, "Forge buy 5%");
        click_nth(&mut harness, "Save", 0);
        assert!(
            row_has(&harness, "Mineral", &["Group", "Forge buy 5%"]),
            "the group row shows its name, kind and rule"
        );
        assert!(shown(&harness, "Remove Mineral"));

        // The category Tritanium belongs to, priced by the sell median.
        open_new_rule(&mut harness);
        choose_kind(&mut harness, "Category");
        type_into(&mut harness, "Applies to", "material");
        pick_price(&mut harness, "Forge sell median");
        click_nth(&mut harness, "Save", 0);
        assert!(
            row_has(&harness, "Material", &["Category", "Forge sell median"]),
            "the category row shows its name, kind and rule"
        );
        assert_eq!(
            remove_buttons(&harness),
            3,
            "each rule row has its own remove button"
        );
        assert!(shown(&harness, "Remove Material"));

        assert_eq!(
            folders.store().price_rules_at(NOW).unwrap(),
            BTreeMap::from([
                (RuleTarget::Item(TRITANIUM), RuleValue::Fixed(isk("4.00"))),
                (
                    RuleTarget::Group(18),
                    RuleValue::Market(PriceRule::BuyFivePercent)
                ),
                (
                    RuleTarget::Category(4),
                    RuleValue::Market(PriceRule::SellMedian)
                ),
            ])
        );
        drop(harness);

        let mut restarted = start(&folders);
        open_section(&mut restarted, "Price rules");
        assert!(shown(&restarted, "Tritanium"));
        assert!(shown(&restarted, "Mineral"));
        assert!(shown(&restarted, "Material"));
        assert!(shown(&restarted, "Item"));
        assert!(shown(&restarted, "4.00 ISK"));
    }

    #[test]
    fn saving_again_for_the_same_target_replaces_its_one_row() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Price rules");

        open_new_rule(&mut harness);
        choose_kind(&mut harness, "Group");
        type_into(&mut harness, "Applies to", "mineral");
        pick_price(&mut harness, "Fixed");
        type_into(&mut harness, "ISK", "9.50");
        click_nth(&mut harness, "Save", 0);
        assert!(row_has(&harness, "Mineral", &["Group", "9.50 ISK"]));

        open_new_rule(&mut harness);
        choose_kind(&mut harness, "Group");
        type_into(&mut harness, "Applies to", "mineral");
        pick_price(&mut harness, "Forge buy max");
        click_nth(&mut harness, "Save", 0);
        assert!(
            row_has(&harness, "Mineral", &["Group", "Forge buy max"]),
            "the row shows the replacement price"
        );
        assert_eq!(remove_buttons(&harness), 1, "the table shows one row");
        assert!(shown(&harness, "Remove Mineral"));
        assert_eq!(
            folders.store().price_rules_at(NOW).unwrap(),
            BTreeMap::from([(
                RuleTarget::Group(18),
                RuleValue::Market(PriceRule::HighestBuy)
            )])
        );
    }

    #[test]
    fn a_missing_target_and_a_bad_price_show_their_errors_and_store_nothing() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Price rules");

        open_new_rule(&mut harness);
        assert!(disabled(&harness, "Save"), "Save is off without a target");
        choose_kind(&mut harness, "Group");
        type_into(&mut harness, "Applies to", "Tritanum");
        click_nth(&mut harness, "Save", 0);
        assert!(shown(&harness, "No group called \"Tritanum\"."));
        assert!(folders.store().price_rules_at(NOW).unwrap().is_empty());
        // The status line shows one notice at a time.
        click_nth(&mut harness, "Dismiss", 0);

        choose_kind(&mut harness, "Item");
        pick_item(&mut harness, "tritanium", "Tritanium");
        pick_price(&mut harness, "Fixed");
        type_into(&mut harness, "ISK", "abc");
        assert!(
            shown(&harness, BAD_PRICE),
            "an unreadable price shows its error"
        );
        assert!(disabled(&harness, "Save"), "Save is off for a bad price");
        assert_eq!(field_text(&harness, "ISK"), "abc");
        assert!(folders.store().price_rules_at(NOW).unwrap().is_empty());

        replace_text(&mut harness, "ISK", "-5");
        assert!(
            shown(&harness, NEGATIVE),
            "a negative price shows its error"
        );
        assert!(
            disabled(&harness, "Save"),
            "Save is off for a negative price"
        );
        assert_eq!(field_text(&harness, "ISK"), "-5");
        assert!(
            folders.store().price_rules_at(NOW).unwrap().is_empty(),
            "nothing was stored"
        );
    }

    #[test]
    fn cancelling_the_new_rule_form_discards_what_was_typed() {
        let folders = Folders::new();
        let mut harness = start(&folders);
        open_section(&mut harness, "Price rules");
        open_new_rule(&mut harness);
        choose_kind(&mut harness, "Group");
        type_into(&mut harness, "Applies to", "mineral");
        pick_price(&mut harness, "Fixed");
        type_into(&mut harness, "ISK", "9.50");
        assert!(!disabled(&harness, "Save"));

        click_nth(&mut harness, "Cancel", 0);
        assert!(!shown(&harness, "New rule"), "Cancel closes the form");
        assert!(!shown(&harness, "Mineral"), "the table stayed empty");
        assert!(folders.store().price_rules_at(NOW).unwrap().is_empty());

        open_new_rule(&mut harness);
        assert!(
            shown(&harness, "Applies to"),
            "a new form starts without a chosen target"
        );
        assert!(disabled(&harness, "Save"));
    }

    #[test]
    fn removing_the_tritanium_rule_keeps_the_other_two() {
        let folders = Folders::new();
        seed_three_rules(&folders);
        let mut harness = start(&folders);
        open_section(&mut harness, "Price rules");
        assert!(row_has(&harness, "Tritanium", &["Item", "4.00 ISK"]));
        assert!(row_has(&harness, "Mineral", &["Group", "Forge buy 5%"]));
        assert!(row_has(
            &harness,
            "Material",
            &["Category", "Forge sell median"]
        ));
        assert_eq!(remove_buttons(&harness), 3);

        // The item row comes first in the table.
        click_nth(&mut harness, "Remove Tritanium", 0);
        assert!(!shown(&harness, "Tritanium"), "the item row is gone");
        assert_eq!(
            remove_buttons(&harness),
            2,
            "the other two remove buttons stay"
        );
        assert!(shown(&harness, "Mineral"));
        assert!(shown(&harness, "Material"));
        let rules = folders.store().price_rules_at(NOW).unwrap();
        assert!(!rules.contains_key(&RuleTarget::Item(TRITANIUM)));
        assert_eq!(
            rules.get(&RuleTarget::Group(18)),
            Some(&RuleValue::Market(PriceRule::BuyFivePercent))
        );
        assert_eq!(
            rules.get(&RuleTarget::Category(4)),
            Some(&RuleValue::Market(PriceRule::SellMedian))
        );
    }

    #[test]
    fn a_rule_on_tritanium_never_changes_a_plan_price() {
        let folders = Folders::new();
        let mut store = folders.store();
        store
            .set_price_rule(
                RuleTarget::Item(TRITANIUM),
                Some(RuleValue::Fixed(isk("4.00"))),
                NOW,
            )
            .unwrap();
        store
            .create_plan(
                &PlanRecord {
                    id: 0,
                    name: "Tritanium plan".to_owned(),
                    product: TRITANIUM,
                    quantity: 10,
                    build: std::collections::BTreeSet::new(),
                    me: BTreeMap::new(),
                    manufacturing: None,
                    reactions: None,
                    price_rule: PriceRule::SellFivePercent,
                    route: None,
                    service: None,
                    packing: Packing::TopUp,
                    pasted_stock: String::new(),
                    created_at: NOW,
                    updated_at: NOW,
                },
                NOW,
            )
            .unwrap();
        let summary = store
            .plans()
            .unwrap()
            .into_iter()
            .find(|plan| plan.name == "Tritanium plan")
            .unwrap();
        let plan = store.plan(summary.id).unwrap().unwrap();
        assert_eq!(plan.price_rule, PriceRule::SellFivePercent);

        let held = Held {
            rows: BTreeMap::from([(
                (TRITANIUM, Side::Sell),
                SummaryRow {
                    min: isk("5.20"),
                    max: isk("5.00"),
                    weighted_average: isk("5.10"),
                    median: isk("5.05"),
                    five_percent: isk("5.00"),
                    volume: 1_000,
                    orders: 4,
                },
            )]),
            published_at: Some(NOW),
            next_refresh_at: None,
        };
        let prices = decision_prices(&held, plan.price_rule, [TRITANIUM], |_| 10, |_| None);
        assert_eq!(
            prices.get(&TRITANIUM),
            Some(&isk("5.00")),
            "Build still uses the plan's rule and the market price"
        );
        assert_ne!(prices.get(&TRITANIUM), Some(&isk("4.00")));

        let rules = store.price_rules_at(NOW).unwrap();
        let (value, priced_by) = resolve(&rules, store.value_price().unwrap(), TRITANIUM, 18, 4);
        assert_eq!(value, RuleValue::Fixed(isk("4.00")));
        assert_eq!(priced_by, PricedBy::Item);
    }

    #[test]
    fn the_value_prices_picture_is_taken_for_the_owner() {
        let folders = Folders::fixed();
        seed_picture_rules(&folders);
        let mut harness = start_at(&folders, vec2(1280.0, 720.0));
        open_section(&mut harness, "Price rules");
        assert!(shown(&harness, "Asset exceptions"));
        assert!(row_has(&harness, "Tritanium", &["Item", "4.00 ISK"]));
        assert!(row_has(&harness, "Blueprint", &["Category", "0.00 ISK"]));
        harness.remove_cursor();
        harness.run();
        crate::ui::picture(&mut harness, "settings-price-rules");
    }
}
