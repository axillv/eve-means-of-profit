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

mod app_sections;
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
    config: PathBuf,
}

impl Folders {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        let config = dir.path().join("config");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&config).unwrap();
        import(&fixture(), &data.join("sde.sqlite")).unwrap();
        let folders = Self {
            _dir: dir,
            data,
            cache,
            config,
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

/// The window the checks run in: tall, so that a drop-down's list fits below its box. The
/// pictures are taken at the size the owner asked for, see [`start_at`].
fn start(folders: &Folders) -> Harness<'static, App> {
    start_at(folders, vec2(1280.0, 1400.0))
}

fn start_at(folders: &Folders, size: egui::Vec2) -> Harness<'static, App> {
    let mut harness = start_before_setup(folders, size);
    click(&mut harness, Page::Setup.label());
    assert!(shown(&harness, "Prices"), "the section list shows");
    assert!(
        shown(&harness, MARKET_DATA_OPENS),
        "Market data opens first"
    );
    harness
}

/// The app with its start-up done and Setup not yet opened.
fn start_before_setup(folders: &Folders, size: egui::Vec2) -> Harness<'static, App> {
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

fn disabled(harness: &Harness<'_, App>, label: &str) -> bool {
    harness
        .query_all_by_label(label)
        .next()
        .unwrap_or_else(|| panic!("no node labelled {label}"))
        .accesskit_node()
        .is_disabled()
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
        ("Market data", "Stale after"),
        ("Price history", "Limits"),
        ("Price rules", "Asset exceptions"),
        ("Fees and skills", "Sales tax"),
        ("Freight services", "+ Service"),
        ("Facilities", "+ Facility"),
        ("Invention skills", "Attempts"),
        ("Structures", "No structures yet."),
        ("Display", "Interface size"),
        ("Markets", "Flag limits"),
        ("Data and logs", "Data folder"),
        ("About", "EVE sign-up"),
    ];
    for (section, body) in sections {
        // The rail has a Markets page of its own, listed before the section.
        click_nth(&mut harness, section, usize::from(section == "Markets"));
        harness.run_steps(2);
        let found =
            shown(&harness, body) || harness.query_all_by_label_contains(body).next().is_some();
        assert!(found, "{section} opens its body");
    }
}

#[test]
fn the_title_and_the_section_list_stay_while_a_section_scrolls() {
    let folders = Folders::new();
    let mut harness = start_at(&folders, vec2(1024.0, 480.0));
    open_section(&mut harness, "Display");
    let at = harness.get_by_label("Interface size").rect();
    let list = harness.get_by_label("Market data").rect();
    reveal_nth(&mut harness, "Check now", 0);
    harness.run_steps(20);
    assert!(
        harness.get_by_label("Interface size").rect().top() < at.top(),
        "the cards scrolled"
    );
    assert_eq!(
        harness.get_by_label("Market data").rect(),
        list,
        "the section list did not"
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
    assert!(shown(&harness, "Prices"), "the list opens");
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
