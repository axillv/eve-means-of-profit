#![cfg(test)]

//! Acceptance tests for the Setup page: the facility form, the freight routes and services, the field
//! checks and the price rule. The game data is the build 3607705 fixture, imported in each test; the
//! store is in a temp folder. The clock is fixed at 1,000,000.

use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use eve_means_of_profit::rail::Page;
use eve_means_of_profit::session::NoEve;
use eve_means_of_profit::{App, AppConfig};
use mop_core::freight::Packing;
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_market::book::PriceRule;
use mop_market::fuzzwork::{Side, SummaryRow};
use mop_sde::{Fetch, FetchError, Sde, import};
use mop_store::{PlanRecord, Store};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

mod facilities;
mod freight;
mod history;
mod market_data;
mod rules;
mod shots;

const NOW: i64 = 1_000_000;

const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";

/// The Raitaru, an engineering complex, and the four rigs that fit it for manufacturing.
const RAITARU: TypeId = 35_825;

const RIGS: [TypeId; 4] = [37_154, 37_155, 37_156, 37_157];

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
        folders
    }

    fn store(&self) -> Store {
        Store::open(&self.data.join("user.sqlite"), NOW)
            .unwrap()
            .store
    }

    fn sde(&self) -> Sde {
        Sde::open(&self.data.join("sde.sqlite")).unwrap()
    }
}

/// The words the Market data section opens with, as the section list shows it first.
const MARKET_DATA_OPENS: &str = "Sales history";
/// The words the Price history section opens with.
const PRICE_HISTORY_OPENS: &str = "One reading a day is kept for each market, for as long as its rule says. Sizes are estimates; the footer shows the real file size.";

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
        .build_eframe(move |cc| App::new(&cc.egui_ctx, config).expect("the app starts"));
    harness.run_steps(2);
    click(&mut harness, Page::Setup.label());
    assert!(shown(&harness, "PRICES"), "the section list shows");
    assert!(
        shown(&harness, MARKET_DATA_OPENS),
        "Market data opens first"
    );
    harness
}

/// Whether some node shows `text`.
fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
    harness.query_all_by_label(text).next().is_some()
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

/// Replaces the text of the field with this caption: selects all of it, then types the new text.
fn replace_into(harness: &mut Harness<'_, App>, caption: &str, text: &str) {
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
    harness.run_steps(1);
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

/// The rect of the text field with this caption.
fn field_rect(harness: &Harness<'_, App>, caption: &str) -> egui::Rect {
    harness
        .query_all_by_label(caption)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .unwrap_or_else(|| panic!("no text field captioned {caption}"))
        .rect()
}

/// Clicks the `index`th combo box that shows `value`, counting from the top of the page. A combo
/// box has no label of its own, only the value it shows.
fn click_combo(harness: &mut Harness<'_, App>, value: &str, index: usize) {
    let mut seen = 0;
    let found = reveal_combo_in(&harness.root(), value, index, &mut seen);
    assert!(found, "no combo box shows {value} number {index}");
    harness.run_steps(2);
    // A drop-down that was just closed by a pick is still open for a frame: move onto this one
    // and let that frame pass before the press, or the press only closes the old list.
    let mut seen = 0;
    hover_combo_in(&harness.root(), value, index, &mut seen);
    harness.run_steps(2);
    let mut seen = 0;
    click_combo_in(&harness.root(), value, index, &mut seen);
    harness.run_steps(3);
}

fn hover_combo_in(
    node: &egui_kittest::Node<'_>,
    value: &str,
    index: usize,
    seen: &mut usize,
) -> bool {
    let accesskit = node.accesskit_node();
    if accesskit.role() == Role::ComboBox && accesskit.value().as_deref() == Some(value) {
        if *seen == index {
            node.hover();
            return true;
        }
        *seen += 1;
    }
    node.children()
        .any(|child| hover_combo_in(&child, value, index, seen))
}

fn reveal_combo_in(
    node: &egui_kittest::Node<'_>,
    value: &str,
    index: usize,
    seen: &mut usize,
) -> bool {
    let accesskit = node.accesskit_node();
    if accesskit.role() == Role::ComboBox && accesskit.value().as_deref() == Some(value) {
        if *seen == index {
            node.scroll_to_me();
            return true;
        }
        *seen += 1;
    }
    node.children()
        .any(|child| reveal_combo_in(&child, value, index, seen))
}

fn click_combo_in(
    node: &egui_kittest::Node<'_>,
    value: &str,
    index: usize,
    seen: &mut usize,
) -> bool {
    let accesskit = node.accesskit_node();
    if accesskit.role() == Role::ComboBox && accesskit.value().as_deref() == Some(value) {
        if *seen == index {
            node.click();
            return true;
        }
        *seen += 1;
    }
    node.children()
        .any(|child| click_combo_in(&child, value, index, seen))
}

fn disabled(harness: &Harness<'_, App>, label: &str) -> bool {
    harness
        .query_all_by_label(label)
        .next()
        .unwrap_or_else(|| panic!("no node labelled {label}"))
        .accesskit_node()
        .is_disabled()
}

/// Fills the facility form: a new facility named `name` in `structure`, then the rigs and
/// security given. The first rig dropdown is slot 0.
fn new_facility(harness: &mut Harness<'_, App>, name: &str) {
    click_nth(harness, "New", 0);
    type_into(harness, "Name", name);
}

/// Adds a route from the route form, by the names typed.
fn add_route(harness: &mut Harness<'_, App>, from: &str, to: &str) {
    click_nth(harness, "New route", 0);
    type_into(harness, "From", from);
    type_into(harness, "To", to);
    click_nth(harness, "Add route", 0);
}

/// A Forge history of 92 days, three rows a reading, under the default rule.
fn seed_forge_history(folders: &Folders) {
    let mut store = Store::open(&folders.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let market = store
        .history_markets()
        .expect("the markets")
        .iter()
        .find(|market| market.place == 10_000_002)
        .expect("the Forge is listed")
        .id;
    let row = || SummaryRow {
        min: Money::from_ten_thousandths(500),
        max: Money::ZERO,
        weighted_average: Money::ZERO,
        median: Money::ZERO,
        five_percent: Money::ZERO,
        volume: 1,
        orders: 1,
    };
    for day in 20_000..20_092 {
        store
            .record(
                market,
                day,
                &[
                    (34, Side::Sell, row()),
                    (34, Side::Buy, row()),
                    (11481, Side::Sell, row()),
                ],
            )
            .expect("the reading is recorded");
    }
}

#[test]
fn every_section_opens_its_body() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    let sections = [
        ("Market data", MARKET_DATA_OPENS),
        ("Price history", PRICE_HISTORY_OPENS),
        ("Price rule", "Forge sell, 5% price"),
        ("Value prices", "Value items at"),
        ("Fees and skills", "Sales tax"),
        ("Freight services", "New route"),
        ("Facilities", "New"),
        ("Structures", "No structures yet."),
        ("Invention skills", "Attempts to buy"),
        ("Display and updates", "Interface size"),
    ];
    for (section, body) in sections {
        open_section(&mut harness, section);
        let found =
            shown(&harness, body) || harness.query_all_by_label_contains(body).next().is_some();
        assert!(found, "{section} opens its body");
    }
}

#[test]
fn a_section_with_a_table_keeps_its_copy_button() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    assert_eq!(
        harness.query_all_by_label("Copy table").count(),
        1,
        "Facilities has a table, so its title row offers Copy table"
    );
    open_section(&mut harness, "Display and updates");
    assert_eq!(
        harness.query_all_by_label("Copy table").count(),
        0,
        "Display has no table, so no Copy table"
    );
}

#[test]
fn an_old_saved_setup_panel_list_opens_the_list() {
    let folders = Folders::new();
    folders
        .store()
        .set_setting("panels.setup", "Facilities,Display,Freight services")
        .expect("the old panel list saves");
    let mut harness = start(&folders);
    assert!(shown(&harness, "PRICES"), "the list opens");
    assert!(
        shown(&harness, MARKET_DATA_OPENS),
        "Market data opens first"
    );
    assert!(
        harness.state_mut().shared_mut().notices.is_empty(),
        "the old panel list is no error"
    );
    assert_eq!(
        folders
            .store()
            .setting("panels.setup")
            .expect("the setting"),
        Some("Facilities,Display,Freight services".to_owned()),
        "the old panel list is left as it was"
    );
}
