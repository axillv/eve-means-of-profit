#![cfg(test)]

//! Acceptance tests for the Build page: the plans, the plan inputs, the pasted stock and the parts.
//! The game data is the build 3607705 fixture, imported in the test. The user data is a temp store
//! with the facilities the plans use. The clock is fixed at 1,000,000.

use std::fs;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{Queryable, by};
use eve_means_of_profit::build::prices::Prices;
use eve_means_of_profit::session::NoEve;
use eve_means_of_profit::{App, AppConfig};
use flate2::Compression;
use flate2::write::GzEncoder;
use mop_market::book::PriceRule;
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_sde::{Facility, Fetch, FetchError, Security, import};
use mop_store::Store;
use tempfile::TempDir;

use crate::build_ui::{
    Card, chip_value, click, close, enter, field_text, has_row, hover, menu, open_chip, open_plan,
    paste_into, pick, row, row_top, set_field, type_in, unfold,
};

mod plans;
mod rules;
mod steps;

const NOW: i64 = 1_000_000;
const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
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

/// A data folder with the game data installed and the given facilities saved.
struct Env {
    _dir: TempDir,
    data: PathBuf,
    cache: PathBuf,
}

fn facility(structure: u32, rigs: &[u32]) -> Facility {
    Facility {
        structure: Some(structure),
        security: Security::Null,
        rigs: rigs.to_vec(),
    }
}

/// `Raitaru null` and `Athanor null`, as the plans expect them.
fn standard_facilities() -> Vec<(&'static str, Facility)> {
    vec![
        ("Raitaru null", facility(35825, &[37157])),
        ("Athanor null", facility(35835, &[46487])),
    ]
}

fn make_env(facilities: &[(&str, Facility)]) -> Env {
    let dir = TempDir::new().expect("a temp folder");
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    fs::create_dir_all(&data).expect("the data folder");
    import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
    history_off(&data.join("user.sqlite"));
    let mut store = Store::open(&data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(NOW);
    store.save_settings(&settings).expect("settings saved");
    for (name, facility) in facilities {
        store.add_facility(name, facility).expect("facility saved");
    }
    Env {
        _dir: dir,
        data,
        cache,
    }
}

fn stored_rule(env: &Env, name: &str) -> PriceRule {
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let id = store
        .plans()
        .expect("plans")
        .into_iter()
        .find(|plan| plan.name == name)
        .expect("the plan is saved")
        .id;
    store
        .plan(id)
        .expect("plan")
        .expect("plan exists")
        .price_rule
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

/// A market file with no rows at all, so the Buy list never reaches the network in these tests.
/// It is dated the test clock.
struct EmptyForge;

impl BytesHttp for EmptyForge {
    fn get_bytes(
        &self,
        _url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        let header = "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n";
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(header.as_bytes())
            .map_err(|error| MarketError::Network(error.to_string()))?;
        let body = encoder
            .finish()
            .map_err(|error| MarketError::Network(error.to_string()))?;
        Ok(BytesResponse {
            status: 200,
            etag: Some("\"0\"".to_owned()),
            last_modified: Some("Mon, 12 Jan 1970 13:46:40 GMT".to_owned()),
            retry_after: None,
            body,
        })
    }
}

fn start(env: &Env) -> Harness<'static, App> {
    start_sized(env, vec2(1900.0, 800.0))
}

fn start_sized(env: &Env, size: egui::Vec2) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| NOW),
        eve: Box::new(NoEve),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| crate::ui::start_on_today(&cc.egui_ctx, config));
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness
        .state_mut()
        .show_page(eve_means_of_profit::rail::Page::Build);
    harness
}

fn shown(harness: &Harness<'_, App>, text: &str) -> bool {
    harness.query_all_by_label(text).next().is_some()
}

/// Whether a text field or input with the accessible name `name` is on screen.
fn has_field(harness: &Harness<'_, App>, name: &str) -> bool {
    harness
        .query_all(by().predicate(|node| {
            matches!(node.role(), Role::TextInput | Role::MultilineTextInput)
                && node.label().as_deref() == Some(name)
        }))
        .next()
        .is_some()
}

/// Shows the first step of a new plan.
fn open_new_plan(harness: &mut Harness<'_, App>) {
    if !has_field(harness, "Search items") {
        open_chip(harness, "Plans");
        click(harness, "+ Plan");
    }
    assert!(has_field(harness, "Search items"), "the first step shows");
}

/// Makes a plan for the item found by `search`, through the first step.
fn create_plan(harness: &mut Harness<'_, App>, search: &str, item: &str, quantity: &str) {
    open_new_plan(harness);
    type_in(harness, "Search items", search);
    click(harness, item);
    type_in(harness, "Quantity", quantity);
    click(harness, "Plan");
}

/// Makes a plan for Hobgoblin II, quantity 10, through the first step.
fn hobgoblin_ii_plan(harness: &mut Harness<'_, App>) {
    create_plan(harness, "hobgoblin", "Hobgoblin II", "10");
}

/// Makes sure the part is on the built side of the plan on screen.
fn ensure_built(harness: &mut Harness<'_, App>, name: &str) {
    let cells = row(harness, Card::Parts, name);
    if cells.get(1).map(String::as_str) != Some("Build") {
        menu(harness, Card::Parts, name, &["Build instead"]);
    }
}

/// Picks a facility in the Build at chip, or "None" among the reactions.
fn set_build_at(harness: &mut Harness<'_, App>, facility: &str) {
    pick(harness, "Build at", facility);
}

/// Pastes `text` into the Stock chip's pasted field and closes it, saving the paste.
fn paste(harness: &mut Harness<'_, App>, text: &str) {
    open_chip(harness, "Stock");
    click(harness, "Pasted");
    paste_into(harness, "Paste what you own", text);
    close(harness);
}

/// Hobgoblin II built at Raitaru null, with Hobgoblin I and Particle Accelerator Unit built at
/// ME 10, and the paste from the spec.
fn p3_plan(harness: &mut Harness<'_, App>) {
    p3_plan_with(harness, "Particle Accelerator Unit\t4\nTritanium\t1,000");
}

/// The P3 plan with `pasted` in the stock box.
fn p3_plan_with(harness: &mut Harness<'_, App>, pasted: &str) {
    hobgoblin_ii_plan(harness);
    set_build_at(harness, "Raitaru null");
    ensure_built(harness, "Hobgoblin I");
    ensure_built(harness, "Particle Accelerator Unit");
    menu(harness, Card::Parts, "Hobgoblin I", &["Blueprint ME", "10"]);
    menu(
        harness,
        Card::Parts,
        "Particle Accelerator Unit",
        &["Blueprint ME", "10"],
    );
    paste(harness, pasted);
}
