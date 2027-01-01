//! The Assets page: the setup card, the Places tree and the Items table over the model.

use std::collections::{BTreeMap, BTreeSet};
use std::iter;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};

use egui::{
    Align, Area, Color32, Context, CornerRadius, Id, Key, Label, Layout, Order, Rect, Response,
    RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, pos2, vec2,
};
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::stock::LocationId;
use mop_market::book::PriceRule;
use mop_market::fuzzwork::Side;
use mop_store::Density;

use crate::Shared;
use crate::build::inputs::{PRICE_RULES, rule_name};
use crate::characters;
use crate::empty;
use crate::kit::cards::{Setup, setup_card_with, table_card};
use crate::kit::character_filter::{self, Entry, Pick};
use crate::kit::controls::{self, ChipState};
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, Header, Pair, ValueTone};
use crate::kit::notes::{self, Receipt};
use crate::kit::numbers;
use crate::kit::one_of::one_of;
use crate::kit::{ButtonKind, add_small_button};
use crate::rail::Page;
use crate::session::Source;
use crate::status::Notice;
use crate::table::Table;
use crate::table::layout::ColumnLayout;
use crate::table::model::{Column, ColumnKind, Direction, row_height};
use crate::theme::{Style, space, text, width};
use crate::wallet::page::age_words;

use super::data::{self, StoreInputs};
use super::model::{
    self, Facts, Folds, Group, GroupDetail, Items, PlaceRow, Places, Spot, Stack, Totals, TreeError,
};
use super::name_dialog::{self, Dialog};

/// The setting holding the ticked characters of the Assets page.
const PICK_SETTING: &str = "assets.characters.pick";
/// The old setting of the characters left out, followed until the player picks anew.
const OLD_FILTER_SETTING: &str = "assets.characters";
/// The setting holding the table's grouping.
const GROUP_SETTING: &str = "assets.group";
/// The setting holding the optional price columns.
const COLUMNS_SETTING: &str = "assets.columns";
/// The price columns that start hidden, until the player shows them.
const PRICE_OFF: [&str; 3] = ["forge_sell", "forge_buy", "sell_average"];
/// The setting holding the Places tree's folds.
const FOLDS_SETTING: &str = "assets.places.folds";
/// The line shown when the facts could not be read.
const LOAD_ERROR: &str = "Assets failed to load.";
/// The notice shown once when a value does not fit in money.
const VALUE_TOO_LARGE: &str = "Could not value the assets: a value is too large.";
/// The hover on a blueprint's dash.
const BLUEPRINT_HOVER: &str = "Blueprints are not valued.";
/// Seconds in one day: an older fetch shows its age in the stale colour.
const ONE_DAY: i64 = 86_400;
/// The width of the Places card at its widest, and its narrowest.
const PLACES_WIDE: f32 = 270.0;
const PLACES_NARROW: f32 = 190.0;
/// The part of the page's width the Places card takes between the two.
const PLACES_SHARE: f32 = 0.26;
/// The side padding of a Places row and the indent of each depth.
const PLACE_SIDE: f32 = 16.0;
const PLACE_DEPTH: f32 = 12.0;
/// The room a Places row's fold arrow takes, and the gap before its label.
const PLACE_ARROW_SLOT: f32 = 12.0;
const PLACE_ARROW_GAP: f32 = 4.0;
/// The width of the picked Places row's amber bar.
const CHOSEN_BAR: f32 = 3.0;
/// The width of an Items table column where there is room, and at its narrowest.
#[derive(Debug, Clone, Copy)]
struct Width(f32, f32);

/// The widths of the Items table columns.
const ITEM_WIDTH: Width = Width(170.0, 134.0);
const CHARACTER_WIDTH: Width = Width(104.0, 90.0);
const PLACE_WIDTH: Width = Width(158.0, 100.0);
const UNITS_WIDTH: Width = Width(98.0, 82.0);
const VOLUME_WIDTH: Width = Width(88.0, 68.0);
const VALUE_WIDTH: Width = Width(90.0, 66.0);
const PRICE_WIDTH: Width = Width(112.0, 104.0);
/// The sell average's column: its heading is the longest.
const AVERAGE_WIDTH: Width = Width(130.0, 122.0);
/// The width of the compact Items search field.
const ITEMS_SEARCH: f32 = 180.0;
/// The column of the Items table that holds the value.
const VALUE_COLUMN: usize = 5;

/// What the page asks for after drawing.
#[derive(Debug, Default)]
struct Actions {
    update: bool,
    add_character: bool,
    retry: bool,
    new_pick: Option<Pick>,
    new_rule: Option<PriceRule>,
    new_group: Option<Group>,
    name_structure: Option<LocationId>,
    set_item: Option<TypeId>,
    folds: Option<Folds>,
}

/// The open one-of menus and the last drawn rectangle of each popup.
#[derive(Debug, Default)]
struct Menus {
    prices_open: bool,
    prices_rect: Option<Rect>,
    group_open: bool,
    group_rect: Option<Rect>,
    columns_open: bool,
    columns_rect: Option<Rect>,
    columns_seen: Option<u64>,
}

/// What a model build was keyed on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FactsKey {
    stock: u64,
    published_at: Option<i64>,
    has_sde: bool,
    store: StoreInputs,
}

/// What the Places model was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlacesKey {
    facts: u64,
    pick: Pick,
}

/// What the Items model was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ItemsKey {
    facts: u64,
    pick: Pick,
    spot: Spot,
    query: String,
    group: Group,
    sep: Separators,
}

/// Everything the Assets page holds between frames.
pub struct AssetsPage {
    started: bool,
    pick: Pick,
    old_filter: Option<BTreeSet<u64>>,
    spot: Spot,
    place_search: String,
    item_search: String,
    folds: Folds,
    group: Group,
    menus: Menus,
    dialog: Option<Dialog>,
    facts: Option<Facts>,
    facts_key: Option<FactsKey>,
    facts_seq: u64,
    /// The store's and the stock's revision at the last read of the store: a character that
    /// joins the stock brings its saved short name without any save.
    last_store_rev: Option<(u64, u64)>,
    store_loaded: bool,
    store_inputs: StoreInputs,
    fact_reads: u64,
    facts_error: Option<String>,
    reading: Option<Reading>,
    /// What came with the facts last read, until the models take it.
    built: Option<Built>,
    jeve_ids: BTreeSet<u64>,
    market_rows: bool,
    places: Option<Places>,
    places_key: Option<PlacesKey>,
    places_error: Option<String>,
    /// The Places search's text and the rows it keeps, until the text or the places change.
    places_found: Option<(String, Vec<usize>)>,
    items: Option<Items>,
    items_key: Option<ItemsKey>,
    by_character: Option<BTreeMap<u64, Option<Money>>>,
    by_character_seq: Option<u64>,
}

impl Default for AssetsPage {
    fn default() -> Self {
        Self {
            started: false,
            pick: Pick::All,
            old_filter: None,
            spot: Spot::All,
            place_search: String::new(),
            item_search: String::new(),
            folds: Folds::default(),
            group: Group::None,
            menus: Menus::default(),
            dialog: None,
            facts: None,
            facts_key: None,
            facts_seq: 0,
            last_store_rev: None,
            store_loaded: false,
            store_inputs: StoreInputs::default(),
            fact_reads: 0,
            facts_error: None,
            reading: None,
            built: None,
            jeve_ids: BTreeSet::new(),
            market_rows: false,
            places: None,
            places_key: None,
            places_error: None,
            places_found: None,
            items: None,
            items_key: None,
            by_character: None,
            by_character_seq: None,
        }
    }
}

impl AssetsPage {
    /// Reads the names and volumes again: another build of the game data is in.
    pub fn game_data_changed(&mut self) {
        self.facts_key = None;
    }

    /// Whether the facts are being read.
    pub fn reading(&self) -> bool {
        self.reading.is_some()
    }

    /// Waits until a running read has closed the game data file, so the file can be replaced:
    /// Windows refuses to rename over an open one.
    pub fn close_game_data(&mut self) {
        if let Some(reading) = self.reading.take() {
            // A read that panicked has closed its file too.
            drop(reading.thread.join());
            self.facts_key = None;
        }
    }
}

/// Draws the Assets page: header, setup card, Places and Items.
pub fn show(ui: &mut Ui, cx: &mut Shared, page: &mut AssetsPage) {
    let ctx = ui.ctx().clone();
    if !page.started {
        page.started = true;
        read_settings(cx, page);
    }
    if cx.session.loaded() {
        follow_old_filter(cx, page);
    }
    if !cx.session.loaded() {
        let mut actions = Actions::default();
        draw_header(ui, cx, page, &mut actions);
        draw_blank_card(ui, &cx.style);
        apply_actions(ui.ctx(), cx, page, actions);
        return;
    }
    let no_characters = cx.session.characters().is_empty() && cx.session.jeve().is_none();
    let has_assets = cx
        .session
        .stock()
        .iter()
        .any(|owned| !owned.assets.is_empty());
    let no_assets = !no_characters && !has_assets;
    let no_game_data = !no_characters && !no_assets && cx.sde.is_none();
    if no_characters || no_assets || no_game_data {
        // Facts of a stock that is gone must not date the header.
        page.facts = None;
        page.facts_key = None;
        let mut actions = Actions::default();
        draw_header(ui, cx, page, &mut actions);
        if no_characters {
            if draw_empty(ui, &cx.style, "No characters yet.", Some("Add character")) {
                actions.add_character = true;
            }
        } else if no_assets {
            if draw_empty(ui, &cx.style, "No assets yet.", Some("Update")) {
                actions.update = true;
            }
        } else {
            draw_empty(ui, &cx.style, "Game data not loaded yet.", None);
        }
        apply_actions(ui.ctx(), cx, page, actions);
        return;
    }
    let sep = numbers::style(&ctx).separators;
    refresh_facts(&ctx, cx, page, sep);
    refresh_models(page, cx, sep);
    let mut actions = Actions::default();
    draw_header(ui, cx, page, &mut actions);
    if page.facts_error.is_some() && notes::error_line(ui, &cx.style, LOAD_ERROR) {
        actions.retry = true;
    }
    if page.facts.is_some() {
        draw_setup(ui, cx, page, &mut actions);
        ui.add_space(space::M);
        draw_cards(ui, cx, page, &mut actions);
    } else if page.facts_error.is_none() {
        draw_blank_card(ui, &cx.style);
    }
    apply_actions(&ctx, cx, page, actions);
    name_dialog::show(&mut page.dialog, &ctx, cx);
}

fn read_settings(cx: &mut Shared, page: &mut AssetsPage) {
    match cx.store.setting(PICK_SETTING) {
        Ok(Some(text)) => page.pick = Pick::from_text(&text),
        Ok(None) => match read_old_filter(cx) {
            Ok(Some(unticked)) if !unticked.is_empty() => page.old_filter = Some(unticked),
            Ok(_) => {}
            Err(message) => cx.notices.push(Notice::error(message)),
        },
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the settings: {error}"
        ))),
    }
    match cx.store.setting(GROUP_SETTING) {
        Ok(Some(text)) => page.group = Group::from_setting(&text),
        Ok(None) => {}
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the settings: {error}"
        ))),
    }
    match cx.store.setting(FOLDS_SETTING) {
        Ok(Some(text)) => page.folds = Folds::from_text(&text),
        Ok(None) => {}
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the settings: {error}"
        ))),
    }
}

/// Turns the older price column text into a layout that shows the price columns it names.
fn price_layout(text: &str) -> ColumnLayout {
    let mut layout = ColumnLayout::default();
    for id in text.split(',') {
        if model::PRICE_COLUMNS.iter().any(|price| price.id == id) {
            layout.shown.insert(id.to_owned());
        }
    }
    layout
}

fn read_old_filter(cx: &mut Shared) -> Result<Option<BTreeSet<u64>>, String> {
    let saved = cx
        .store
        .setting(OLD_FILTER_SETTING)
        .map_err(|error| format!("Could not read the character filter: {error}"))?;
    let Some(saved) = saved else {
        return Ok(None);
    };
    let mut ids = BTreeSet::new();
    for part in saved.split(',').filter(|part| !part.is_empty()) {
        let id = part
            .parse::<i64>()
            .map_err(|error| format!("Could not read the character filter: {error}"))?;
        if let Ok(id) = u64::try_from(id) {
            ids.insert(id);
        }
    }
    Ok((!ids.is_empty()).then_some(ids))
}

/// Ticks everyone but the characters the old setting left out. Nothing is saved until the player
/// picks: a character that is not listed yet, such as one of a jEve profile that could not be
/// read, stays left out once it is.
fn follow_old_filter(cx: &Shared, page: &mut AssetsPage) {
    let Some(unticked) = page.old_filter.as_ref() else {
        return;
    };
    let stock = cx.session.stock();
    let listed: BTreeSet<u64> = stock
        .iter()
        .filter_map(|owned| u64::try_from(owned.character_id).ok())
        .chain(cx.session.characters().iter().map(|saved| saved.id))
        .collect();
    page.pick = if listed.is_disjoint(unticked) {
        Pick::All
    } else {
        Pick::Only(listed.difference(unticked).copied().collect())
    };
}

fn refresh_facts(ctx: &Context, cx: &mut Shared, page: &mut AssetsPage, sep: Separators) {
    let revision = (cx.store.revision(), cx.session.stock_revision());
    if page.last_store_rev != Some(revision) || !page.store_loaded {
        match data::store_inputs(cx) {
            Ok(inputs) => {
                page.store_loaded = true;
                page.last_store_rev = Some(revision);
                if page.facts_error.is_some() {
                    // The store changed since the failed read: try again, else the error stays.
                    page.facts_key = None;
                }
                if page.store_inputs != inputs {
                    page.store_inputs = inputs;
                }
            }
            Err(detail) => {
                page.store_loaded = true;
                page.last_store_rev = Some(revision);
                if page.facts_error.as_deref() != Some(detail.as_str()) {
                    page.facts_error = Some(detail.clone());
                    cx.notices.push(Notice::error(detail));
                }
                return;
            }
        }
    }
    let key = FactsKey {
        stock: cx.session.stock_revision(),
        published_at: cx.market.held().published_at,
        has_sde: cx.sde.is_some(),
        store: page.store_inputs.clone(),
    };
    take_facts(cx, page, &key);
    // One read at a time: the running one asks for a frame when it ends, and that frame starts
    // the next one when something has changed since.
    if page.facts_key.as_ref() == Some(&key) || page.reading.is_some() {
        return;
    }
    page.facts_key = Some(key.clone());
    // The count rises by one per started facts read, far from the top of u64.
    page.fact_reads = page.fact_reads.saturating_add(1);
    let view = View::of(page, sep);
    match start_read(ctx, cx, page.store_inputs.clone(), key, view) {
        Ok(reading) => page.reading = Some(reading),
        Err(error) => facts_failed(cx, page, format!("Could not read the assets: {error}")),
    }
}

/// What the player has picked on the page when a read starts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct View {
    pick: Pick,
    spot: Spot,
    query: String,
    group: Group,
    sep: Separators,
}

impl View {
    fn of(page: &AssetsPage, sep: Separators) -> Self {
        Self {
            pick: page.pick.clone(),
            spot: page.spot.clone(),
            query: page.item_search.clone(),
            group: page.group,
            sep,
        }
    }
}

/// The sums of the facts for one view, built with them so the frame that takes them in does not
/// have to. A view that has changed since builds its own.
struct Built {
    view: View,
    places: Result<Places, TreeError>,
    items: Items,
    by_character: BTreeMap<u64, Option<Money>>,
}

impl Built {
    fn new(facts: &Facts, view: View) -> Self {
        Self {
            places: model::places(facts, &view.pick),
            items: model::items(
                facts,
                &view.pick,
                &view.spot,
                &view.query,
                view.group,
                view.sep,
            ),
            by_character: model::by_character(facts),
            view,
        }
    }
}

/// A read of the facts on its own thread. It does not wait for the worker, which one refresh of
/// all characters keeps busy for as long as EVE takes to answer.
struct Reading {
    key: FactsKey,
    jeve_ids: BTreeSet<u64>,
    market_rows: bool,
    answer: Receiver<Result<(Facts, Built), String>>,
    thread: JoinHandle<()>,
}

fn start_read(
    ctx: &Context,
    cx: &Shared,
    store: StoreInputs,
    key: FactsKey,
    view: View,
) -> std::io::Result<Reading> {
    let inputs = data::inputs(cx, store);
    let sde = cx.data_dir.join(crate::SDE_DB);
    let (tx, answer) = mpsc::channel();
    let repaint = ctx.clone();
    let thread = thread::Builder::new()
        .name("assets".to_owned())
        .spawn(move || {
            let answer = data::open_and_read(inputs, &sde).map(|facts| {
                let built = Built::new(&facts, view);
                (facts, built)
            });
            // The receiver is gone only when the app is closing.
            drop(tx.send(answer));
            repaint.request_repaint();
        })?;
    Ok(Reading {
        key,
        jeve_ids: jeve_ids(cx),
        market_rows: !cx.market.held().rows.is_empty(),
        answer,
        thread,
    })
}

/// Takes in the facts once they are read. Facts read for something that has changed since are
/// dropped, and the ones on show stay until the next read ends.
fn take_facts(cx: &mut Shared, page: &mut AssetsPage, key: &FactsKey) {
    let answer = match page
        .reading
        .as_ref()
        .map(|reading| reading.answer.try_recv())
    {
        None | Some(Err(TryRecvError::Empty)) => return,
        Some(Ok(answer)) => answer,
        Some(Err(TryRecvError::Disconnected)) => {
            Err("Could not read the assets: the read stopped.".to_owned())
        }
    };
    let Some(reading) = page.reading.take() else {
        return;
    };
    if page.facts_key.as_ref() != Some(&reading.key) || reading.key != *key {
        page.facts_key = None;
        return;
    }
    match answer {
        Ok((facts, built)) => {
            page.facts = Some(facts);
            page.built = Some(built);
            // The count rises by one per read facts, far from the top of u64.
            page.facts_seq = page.facts_seq.saturating_add(1);
            page.facts_error = None;
            page.jeve_ids = reading.jeve_ids;
            page.market_rows = reading.market_rows;
        }
        Err(detail) => facts_failed(cx, page, detail),
    }
}

fn facts_failed(cx: &mut Shared, page: &mut AssetsPage, detail: String) {
    page.facts_error = Some(detail.clone());
    cx.notices.push(Notice::error(detail));
}

fn jeve_ids(cx: &Shared) -> BTreeSet<u64> {
    cx.session
        .stock()
        .iter()
        .filter_map(|owned| {
            let id = u64::try_from(owned.character_id).ok()?;
            (cx.session.source(id) == Some(Source::Jeve)).then_some(id)
        })
        .collect()
}

fn refresh_models(page: &mut AssetsPage, cx: &mut Shared, sep: Separators) {
    let Some(_facts) = page.facts.as_ref() else {
        page.places = None;
        page.places_key = None;
        page.items = None;
        page.items_key = None;
        return;
    };
    let facts_seq = page.facts_seq;
    let (mut built_places, mut built_items, mut built_sums) = (None, None, None);
    if let Some(built) = page.built.take() {
        if built.view.pick == page.pick {
            built_places = Some(built.places);
        }
        built_items = Some((built.view, built.items));
        built_sums = Some(built.by_character);
    }
    let places_key = PlacesKey {
        facts: facts_seq,
        pick: page.pick.clone(),
    };
    let mut places_built = false;
    if page.places_key.as_ref() != Some(&places_key) {
        page.places_key = Some(places_key);
        page.places_found = None;
        places_built = true;
        let built = {
            let Some(facts) = page.facts.as_ref() else {
                return;
            };
            built_places
                .take()
                .unwrap_or_else(|| model::places(facts, &page.pick))
        };
        match built {
            Ok(places) => {
                page.places = Some(places);
                page.places_error = None;
            }
            Err(error) => {
                page.places = None;
                page.places_error = Some(error.to_string());
            }
        }
    }
    if let Some(places) = page.places.as_ref()
        && !places.entries.iter().any(|row| row.spot == page.spot)
    {
        page.spot = Spot::All;
    }
    if page.by_character_seq != Some(facts_seq) {
        page.by_character = built_sums
            .take()
            .or_else(|| page.facts.as_ref().map(model::by_character));
        page.by_character_seq = Some(facts_seq);
    }
    let view = View::of(page, sep);
    let items_key = ItemsKey {
        facts: facts_seq,
        pick: page.pick.clone(),
        spot: page.spot.clone(),
        query: page.item_search.clone(),
        group: page.group,
        sep,
    };
    let mut items_built = false;
    if page.items_key.as_ref() != Some(&items_key) {
        page.items_key = Some(items_key);
        items_built = true;
        let built = {
            let Some(facts) = page.facts.as_ref() else {
                return;
            };
            match built_items.take() {
                Some((built, items)) if built == view => items,
                _ => model::items(
                    facts,
                    &page.pick,
                    &page.spot,
                    &page.item_search,
                    page.group,
                    sep,
                ),
            }
        };
        page.items = Some(built);
    }
    let places_large = places_built && page.places.as_ref().is_some_and(|places| places.too_large);
    let items_large = items_built
        && page
            .items
            .as_ref()
            .is_some_and(|items| items.totals.too_large);
    if places_large || items_large {
        cx.notices.push(Notice::error(VALUE_TOO_LARGE));
    }
}

fn draw_header(ui: &mut Ui, cx: &mut Shared, page: &AssetsPage, actions: &mut Actions) {
    let style = cx.style;
    let now = (cx.clock)();
    let owners = header_owners(cx, page);
    let (age, stale) = header_age(&owners, now);
    let hover = header_hover(&owners, now);
    let refreshing = characters::refreshing(ui.ctx());
    let label = if refreshing { "Updating…" } else { "Update" };
    let clicked = frame::page_header(
        ui,
        &style,
        Header {
            title: "Assets",
            age: Some(&age),
            age_stale: stale,
            age_hover: hover.as_deref(),
            action: Some(label),
        },
        |_| {},
    );
    if clicked && !refreshing {
        actions.update = true;
    }
}

/// One ticked character in the header's age.
struct HeaderOwner {
    name: String,
    jeve: bool,
    updated: Option<i64>,
}

/// The ticked characters from the facts, or the logins alone while an empty page has no facts.
fn header_owners(cx: &Shared, page: &AssetsPage) -> Vec<HeaderOwner> {
    if let Some(facts) = page.facts.as_ref() {
        return facts
            .characters
            .iter()
            .filter(|owner| page.pick.holds(owner.id))
            .map(|owner| HeaderOwner {
                name: owner.name.clone(),
                jeve: page.jeve_ids.contains(&owner.id),
                updated: owner.updated,
            })
            .collect();
    }
    let stock = cx.session.stock();
    cx.session
        .characters()
        .iter()
        .filter(|saved| page.pick.holds(saved.id))
        .map(|saved| HeaderOwner {
            name: saved.name.clone(),
            jeve: false,
            updated: stock
                .iter()
                .find(|owned| u64::try_from(owned.character_id) == Ok(saved.id))
                .and_then(|owned| owned.updated),
        })
        .collect()
}

fn header_age(owners: &[HeaderOwner], now: i64) -> (String, bool) {
    let oldest = owners
        .iter()
        .filter(|owner| !owner.jeve)
        .filter_map(|owner| owner.updated)
        .min();
    let Some(at) = oldest else {
        return ("Not updated yet".to_owned(), false);
    };
    let age = now.saturating_sub(at).max(0);
    (format!("Updated {}", age_words(age)), age > ONE_DAY)
}

fn header_hover(owners: &[HeaderOwner], now: i64) -> Option<String> {
    let lines: Vec<String> = owners
        .iter()
        .map(|owner| {
            let name = if owner.jeve {
                format!("{} (jEve)", owner.name)
            } else {
                owner.name.clone()
            };
            let age = match owner.updated {
                Some(at) => age_words(now.saturating_sub(at).max(0)),
                None => "Not updated yet".to_owned(),
            };
            format!("{name}: {age}")
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn draw_blank_card(ui: &mut Ui, style: &Style) {
    table_card(ui, style, |_| {}, |_| {}, |_| {});
}

fn draw_empty(ui: &mut Ui, style: &Style, sentence: &str, action: Option<&str>) -> bool {
    let mut clicked = false;
    table_card(
        ui,
        style,
        |_| {},
        |_| {},
        |ui| {
            if notes::empty(ui, style, sentence, action) {
                clicked = true;
            }
        },
    );
    clicked
}

#[expect(
    clippy::too_many_lines,
    reason = "one setup card: its words, sums, chip changes and hover"
)]
fn draw_setup(ui: &mut Ui, cx: &mut Shared, page: &mut AssetsPage, actions: &mut Actions) {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let Some(facts) = page.facts.as_ref() else {
        return;
    };
    let Some(items) = page.items.as_ref() else {
        return;
    };
    let (name, trail) = setup_place(page);
    let totals = &items.totals;
    let stacks_text = grouped_units(totals.stacks, sep);
    let volume_text = totals.volume.map_or_else(
        || fmt::MISSING.to_owned(),
        |volume| format!("{} m³", fmt::volume(volume, sep)),
    );
    // Nothing here has a price, so the sum is not known; it is not zero.
    let nothing_priced = !totals.unpriced.is_empty() && totals.value == Some(Money::ZERO);
    let value_text = totals
        .value
        .filter(|_| !nothing_priced)
        .map_or_else(|| fmt::MISSING.to_owned(), |value| fmt::short(value, sep));
    let unpriced_count = totals.unpriced.len();
    let unpriced_text = grouped_units(u64::try_from(unpriced_count).unwrap_or(u64::MAX), sep);
    let mut pairs: Vec<Pair<'_>> = vec![
        Pair {
            label: "Stacks",
            value: &stacks_text,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Volume",
            value: &volume_text,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Value",
            value: &value_text,
            tone: ValueTone::Plain,
        },
    ];
    if unpriced_count > 0 {
        pairs.push(Pair {
            label: "Unpriced",
            value: &unpriced_text,
            tone: ValueTone::Stale,
        });
    }
    let hover_index = pairs.iter().position(|pair| pair.label == "Unpriced");
    // The list is worked out only while the hover shows.
    let draw_hover = |ui: &mut Ui| {
        let owned_lines = unpriced_lines(totals, sep);
        let source = unpriced_source(page, facts, totals);
        let lines: Vec<(&str, &str)> = owned_lines
            .iter()
            .map(|(label, value)| (label.as_str(), value.as_str()))
            .collect();
        notes::list(ui, &style, "Unpriced", &lines, &source);
    };
    let hover = hover_index.map(|index| (index, &draw_hover as &dyn Fn(&mut Ui)));

    let entries_owned: Vec<(u64, Option<String>)> = facts
        .characters
        .iter()
        .map(|owner| {
            let value = page
                .by_character
                .as_ref()
                .and_then(|totals| totals.get(&owner.id))
                .copied()
                .flatten()
                .filter(|amount| page.market_rows || *amount != Money::ZERO)
                .map(|amount| fmt::short(amount, sep));
            (owner.id, value)
        })
        .collect();
    let entries: Vec<Entry<'_>> = facts
        .characters
        .iter()
        .zip(&entries_owned)
        .map(|(owner, (_, value))| Entry {
            id: owner.id,
            name: owner.name.as_str(),
            value: value.as_deref(),
        })
        .collect();
    let all_value = total_of(page.by_character.as_ref())
        .filter(|amount| page.market_rows || *amount != Money::ZERO)
        .map(|amount| fmt::short(amount, sep));
    let pick = page.pick.clone();
    let rule_shown = if page.store_inputs.value_price == PriceRule::WalkSell {
        PriceRule::SellFivePercent
    } else {
        page.store_inputs.value_price
    };
    let price_options: Vec<(PriceRule, &str)> = PRICE_RULES
        .into_iter()
        .map(|rule| (rule, rule_name(rule)))
        .collect();
    let mut open_prices = page.menus.prices_open;
    let mut prices_rect = page.menus.prices_rect;
    let mut new_pick = None;
    let mut new_rule = None;
    setup_card_with(
        ui,
        &style,
        Setup {
            name: &name,
            from: if trail.is_empty() { None } else { Some(&trail) },
            numbers: &pairs,
            button: None,
        },
        hover,
        |ui| {
            if let Some(picked) = character_filter::character_filter(
                ui,
                &style,
                "assets-characters",
                &pick,
                &entries,
                all_value.as_deref(),
            ) {
                new_pick = Some(picked);
            }
            if let Some(picked) = one_of(
                ui,
                &style,
                "assets prices",
                "Prices",
                rule_name(rule_shown),
                &price_options,
                &mut open_prices,
                &mut prices_rect,
                false,
                Some("Also prices Net worth"),
            ) {
                new_rule = Some(picked);
            }
        },
    );
    page.menus.prices_open = open_prices;
    page.menus.prices_rect = prices_rect;
    if let Some(picked) = new_pick {
        actions.new_pick = Some(picked);
    }
    if let Some(rule) = new_rule {
        actions.new_rule = Some(rule);
    }
}

fn setup_place(page: &AssetsPage) -> (String, String) {
    page.places
        .as_ref()
        .and_then(|places| places.entries.iter().find(|row| row.spot == page.spot))
        .map_or_else(
            || ("All places".to_owned(), String::new()),
            |row| (row.label.clone(), row.trail.clone()),
        )
}

fn grouped_units(value: u64, sep: Separators) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(sep.group());
        }
        out.push(digit);
    }
    out
}

/// Up to twelve unpriced types by name with their units, then the count of the rest.
fn unpriced_lines(totals: &Totals, sep: Separators) -> Vec<(String, String)> {
    const SHOWN: usize = 12;
    let names = totals.unpriced_names();
    let mut lines = Vec::new();
    for name in names.iter().take(SHOWN) {
        let units = totals
            .unpriced
            .values()
            .find(|unpriced| &unpriced.name == name)
            .and_then(|unpriced| unpriced.units)
            .map_or_else(
                || fmt::MISSING.to_owned(),
                |units| grouped_units(units, sep),
            );
        lines.push((name.clone(), units));
    }
    if let Some(more) = names.len().checked_sub(SHOWN).filter(|more| *more > 0) {
        lines.push((format!("{more} more"), String::new()));
    }
    lines
}

fn unpriced_source(page: &AssetsPage, facts: &Facts, totals: &Totals) -> String {
    if !page.market_rows {
        return "No Forge prices yet".to_owned();
    }
    let exception = totals.unpriced.keys().any(|type_id| {
        facts
            .types
            .get(type_id)
            .is_some_and(|facts| facts.price_note.starts_with("Exception:"))
    });
    if exception {
        return "No Forge price".to_owned();
    }
    let side = page
        .store_inputs
        .value_price
        .summary()
        .map_or(Side::Sell, |(side, _)| side);
    match side {
        Side::Sell => "No Forge sell orders".to_owned(),
        Side::Buy => "No Forge buy orders".to_owned(),
    }
}

fn total_of(by_character: Option<&BTreeMap<u64, Option<Money>>>) -> Option<Money> {
    let totals = by_character?;
    let mut sum = Money::ZERO;
    for value in totals.values() {
        let value = (*value)?;
        sum = sum.checked_add(value)?;
    }
    Some(sum)
}

fn draw_cards(ui: &mut Ui, cx: &mut Shared, page: &mut AssetsPage, actions: &mut Actions) {
    let style = cx.style;
    let density = cx.density;
    let sep = numbers::style(ui.ctx()).separators;
    let rect = ui.available_rect_before_wrap();
    let room = rect.width();
    let places_width = PLACES_WIDE
        .min(room * PLACES_SHARE)
        .max(PLACES_NARROW)
        .min(room);
    let items_left = (rect.min.x + places_width + space::M).min(rect.max.x);
    let places_rect = Rect::from_min_max(rect.min, pos2(rect.min.x + places_width, rect.max.y));
    let items_rect = Rect::from_min_max(pos2(items_left, rect.min.y), rect.max);
    {
        let mut places_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(places_rect)
                .layout(Layout::top_down(Align::Min))
                .id_salt("assets places card"),
        );
        draw_places(&mut places_ui, &style, density, sep, page, actions);
    }
    {
        let mut items_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(items_rect)
                .layout(Layout::top_down(Align::Min))
                .id_salt("assets items card"),
        );
        draw_items(&mut items_ui, &style, density, sep, page, actions);
    }
}

#[derive(Debug, Default)]
struct PlaceOutcome {
    fold: Option<Spot>,
    pick: Option<Spot>,
    name: Option<LocationId>,
}

#[expect(
    clippy::too_many_lines,
    reason = "one Places card: its title, search, visible rows and the clicks they report"
)]
fn draw_places(
    ui: &mut Ui,
    style: &Style,
    density: Density,
    sep: Separators,
    page: &mut AssetsPage,
    actions: &mut Actions,
) {
    let mut outcome = PlaceOutcome::default();
    let mut expand_all = false;
    let mut collapse_all = false;
    table_card(
        ui,
        style,
        |ui| {
            card_title(ui, style, "Places");
        },
        |ui| {
            if add_small_button(ui, style, "Collapse all", ButtonKind::Plain).clicked() {
                collapse_all = true;
            }
            if add_small_button(ui, style, "Expand all", ButtonKind::Plain).clicked() {
                expand_all = true;
            }
        },
        |ui| {
            let spacing = ui.spacing().item_spacing;
            ui.spacing_mut().item_spacing.y = 0.0;
            let full_width = ui.available_width();
            let field_width = (full_width - 2.0 * space::L).max(0.0);
            ui.add_space(space::S);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.horizontal(|ui| {
                    ui.add_space(space::L);
                    controls::search_input(
                        ui,
                        style,
                        &mut page.place_search,
                        "Search places",
                        field_width,
                        false,
                    );
                });
            });
            ui.add_space(space::S);
            line(ui, style);
            if let Some(error) = page.places_error.as_deref() {
                ui.add_space(space::M);
                ui.horizontal(|ui| {
                    ui.add_space(space::L);
                    ui.colored_label(style.neg, error);
                });
                ui.spacing_mut().item_spacing.y = spacing.y;
                return;
            }
            let searching = !page.place_search.trim().is_empty();
            let Some(places) = page.places.as_ref() else {
                ui.spacing_mut().item_spacing.y = spacing.y;
                return;
            };
            let folded_rows;
            let indices: &[usize] = if searching {
                let query = page.place_search.as_str();
                if page
                    .places_found
                    .as_ref()
                    .is_none_or(|(text, _)| text != query)
                {
                    let found = model::search_places(&places.entries, query);
                    page.places_found = Some((query.to_owned(), found));
                }
                page.places_found.as_ref().map_or(&[], |(_, found)| found)
            } else {
                folded_rows = model::visible(&places.entries, &page.folds);
                &folded_rows
            };
            if searching && indices.is_empty() {
                ui.add_space(space::M);
                ui.horizontal(|ui| {
                    ui.add_space(space::L);
                    ui.label(RichText::new("No places match.").color(style.mute));
                });
                ui.spacing_mut().item_spacing.y = spacing.y;
                return;
            }
            let row_h = row_height(density);
            let body_height = ui.available_height().max(0.0);
            ScrollArea::vertical()
                .id_salt("assets places rows")
                .auto_shrink([false, false])
                .max_height(body_height)
                .show_viewport(ui, |ui, viewport| {
                    let view = crate::table::model::span(
                        viewport.min.y,
                        viewport.height(),
                        row_h,
                        indices.len(),
                    );
                    ui.set_height(view.total);
                    let origin = ui.max_rect().min;
                    let row_width = ui.max_rect().width();
                    let tops = iter::successors(Some(origin.y + view.top), |top| Some(top + row_h));
                    for (position, top) in view.rows.zip(tops) {
                        let Some(&entry_index) = indices.get(position) else {
                            continue;
                        };
                        let Some(entry) = places.entries.get(entry_index) else {
                            continue;
                        };
                        let rect = Rect::from_min_size(pos2(origin.x, top), vec2(row_width, row_h));
                        let selected = entry.spot == page.spot;
                        // A search shows its rows whatever the folds, so its arrows are open.
                        let folded = !searching && page.folds.folded(&entry.spot);
                        draw_place_row(ui, style, sep, entry, selected, folded, rect, &mut outcome);
                    }
                });
            ui.spacing_mut().item_spacing.y = spacing.y;
        },
    );
    if collapse_all {
        page.folds.collapse_all();
        actions.folds = Some(page.folds.clone());
    }
    if expand_all {
        page.folds.expand_all();
        actions.folds = Some(page.folds.clone());
    }
    let searching = !page.place_search.trim().is_empty();
    if let Some(spot) = outcome.fold.filter(|_| !searching) {
        page.folds.toggle(&spot);
        actions.folds = Some(page.folds.clone());
    }
    if let Some(spot) = outcome.pick {
        page.folds.set(spot.clone(), false);
        page.spot = spot;
        actions.folds = Some(page.folds.clone());
    }
    if let Some(structure) = outcome.name {
        actions.name_structure = Some(structure);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one row: its style, separators, data, state and the rectangle it fills"
)]
#[expect(
    clippy::too_many_lines,
    reason = "one row: its fill, arrow, cut label, value and context menu"
)]
fn draw_place_row(
    ui: &mut Ui,
    style: &Style,
    sep: Separators,
    entry: &PlaceRow,
    selected: bool,
    folded: bool,
    rect: Rect,
    outcome: &mut PlaceOutcome,
) {
    let row_id = Id::new("Assets places").with((&entry.spot, "row"));
    let response = ui.interact(rect, row_id, Sense::click());
    if selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.sel);
        let bar = Rect::from_min_size(rect.min, vec2(CHOSEN_BAR, rect.height()));
        ui.painter()
            .rect_filled(bar, CornerRadius::ZERO, style.accent);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.row);
    }
    ui.painter().hline(
        rect.x_range(),
        rect.max.y - 0.5,
        Stroke::new(1.0, style.row),
    );
    let depth = f32::from(u16::try_from(entry.depth).unwrap_or(u16::MAX));
    let content_left = rect.left() + PLACE_SIDE + depth * PLACE_DEPTH;
    let arrow_rect = Rect::from_min_size(
        pos2(content_left, rect.min.y),
        vec2(PLACE_ARROW_SLOT, rect.height()),
    );
    let label_left = content_left + PLACE_ARROW_SLOT + PLACE_ARROW_GAP;
    let value_text = entry
        .value
        .map_or_else(|| fmt::MISSING.to_owned(), |value| fmt::short(value, sep));
    let value_color = if selected { style.text } else { style.mute };
    let value_width = ui
        .painter()
        .layout_no_wrap(value_text.clone(), text::BODY.font(), value_color)
        .size()
        .x;
    let label_right = (rect.right() - PLACE_SIDE - value_width - space::S).max(label_left);
    let label_rect =
        Rect::from_min_max(pos2(label_left, rect.min.y), pos2(label_right, rect.max.y));
    let label_width = ui
        .painter()
        .layout_no_wrap(entry.label.clone(), text::BODY.font(), style.text)
        .size()
        .x;
    let cut = label_width > label_rect.width();
    let label_response = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(label_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    Label::new(
                        RichText::new(entry.label.as_str())
                            .font(text::BODY.font())
                            .color(style.text),
                    )
                    .truncate()
                    .selectable(false),
                )
            },
        )
        .inner;
    if let Some(full) = entry.full.as_deref() {
        if full != entry.label {
            label_response.on_hover_text(full);
        }
    } else if cut {
        label_response.on_hover_text(&entry.label);
    }
    let value_rect = Rect::from_min_size(
        pos2(rect.right() - PLACE_SIDE - value_width, rect.min.y),
        vec2(value_width, rect.height()),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(value_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.add(
                Label::new(
                    RichText::new(value_text.as_str())
                        .font(text::BODY.font())
                        .color(value_color),
                )
                .selectable(false),
            );
        },
    );
    let mut arrow_clicked = false;
    if entry.has_children {
        crate::table::fold_mark(ui, arrow_rect, folded, style.text);
        let arrow_response = ui.interact(
            arrow_rect,
            Id::new("Assets places").with((&entry.spot, "fold")),
            Sense::click(),
        );
        if arrow_response.clicked() {
            outcome.fold = Some(entry.spot.clone());
            arrow_clicked = true;
        }
    }
    if let Some(structure) = entry.structure {
        response.context_menu(|ui| {
            if ui.button("Name this structure…").clicked() {
                outcome.name = Some(structure);
                ui.close();
            }
        });
    }
    if response.clicked() && !arrow_clicked {
        outcome.pick = Some(entry.spot.clone());
    }
}

fn card_title(ui: &mut Ui, style: &Style, title: &str) {
    ui.label(
        RichText::new(title)
            .font(text::TITLE.font())
            .color(style.text),
    );
}

fn line(ui: &mut Ui, style: &Style) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(1.0, style.line),
    );
}

fn draw_items(
    ui: &mut Ui,
    style: &Style,
    density: Density,
    sep: Separators,
    page: &mut AssetsPage,
    actions: &mut Actions,
) {
    let search_for_body = page.item_search.clone();
    let group = page.group;
    let in_column = matches!(
        page.spot,
        Spot::Place(_) | Spot::Loose(_, _) | Spot::Container(_)
    );
    let menu_columns: Vec<Column> = item_column_specs(in_column)
        .into_iter()
        .map(|(id, label, kind, _)| column(id, label, kind, 0.0))
        .collect();
    let mut new_group = None;
    let mut clicked_item = None;
    let items = page.items.as_ref();
    let facts = page.facts.as_ref();
    let pick = &page.pick;
    let spot = &page.spot;
    table_card(
        ui,
        style,
        |ui| {
            card_title(ui, style, "Items");
            controls::search_input(
                ui,
                style,
                &mut page.item_search,
                "Search items",
                ITEMS_SEARCH,
                true,
            );
            let options: Vec<(Group, &str)> = Group::ALL
                .into_iter()
                .map(|group| (group, group.label()))
                .collect();
            if let Some(picked) = one_of(
                ui,
                style,
                "assets items",
                "Group",
                group.label(),
                &options,
                &mut page.menus.group_open,
                &mut page.menus.group_rect,
                true,
                None,
            ) {
                new_group = Some(picked);
            }
        },
        |ui| {
            draw_columns_chip(
                ui,
                style,
                &menu_columns,
                &mut page.menus.columns_open,
                &mut page.menus.columns_rect,
                &mut page.menus.columns_seen,
            );
        },
        |ui| {
            draw_items_body(
                ui,
                style,
                density,
                sep,
                items,
                facts,
                pick,
                spot,
                group,
                &search_for_body,
                &mut clicked_item,
            );
        },
    );
    if let Some(group) = new_group {
        actions.new_group = Some(group);
    }
    if let Some(type_id) = clicked_item {
        actions.set_item = Some(type_id);
    }
}

fn draw_columns_chip(
    ui: &mut Ui,
    style: &Style,
    columns: &[Column],
    open: &mut bool,
    popup_rect: &mut Option<Rect>,
    seen: &mut Option<u64>,
) {
    let id = Id::new("Assets");
    let layout = crate::table::column_layout(ui.ctx(), id);
    let ticked = model::PRICE_COLUMNS
        .iter()
        .filter(|price| layout.shown.contains(price.id))
        .count();
    let value = if ticked == 0 {
        "Standard".to_owned()
    } else {
        format!("Standard +{ticked}")
    };
    let state = if *open {
        ChipState::Open
    } else {
        ChipState::Plain
    };
    let anchor = controls::compact_chip(ui, style, "Columns", &value, state);
    let frame = ui.ctx().cumulative_frame_nr();
    let mut opened = false;
    if anchor.clicked() {
        *open = !*open;
        opened = *open;
        if *open {
            *seen = Some(frame);
        }
    }
    if !*open {
        return;
    }
    if !opened && seen.is_some_and(|seen| frame > seen.saturating_add(1)) {
        *open = false;
        *popup_rect = None;
        return;
    }
    *seen = Some(frame);
    let popup = popup_rect.unwrap_or(Rect::NOTHING);
    let outside = ui.input(|input| {
        input.key_pressed(Key::Escape)
            || (input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|at| !popup.contains(at) && !anchor.rect.contains(at)))
    });
    if outside {
        *open = false;
        *popup_rect = None;
        return;
    }
    let popup_id = ui.make_persistent_id("assets columns popup");
    let left = (anchor.rect.right() - width::POPOVER - 2.0 * space::XS).max(space::XS);
    let shown = Area::new(popup_id)
        .order(Order::Foreground)
        .fixed_pos(pos2(left, anchor.rect.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            crate::kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(width::POPOVER);
                ui.spacing_mut().item_spacing.y = 0.0;
                crate::table::columns_menu(ui, style, id, columns, &PRICE_OFF);
            });
        });
    *popup_rect = Some(shown.response.rect);
}

/// The Items table columns and their widths: the base columns, and every price column.
fn item_column_specs(in_column: bool) -> Vec<(&'static str, &'static str, ColumnKind, Width)> {
    let mut wanted = vec![
        ("item", "Item", ColumnKind::Text, ITEM_WIDTH),
        ("character", "Character", ColumnKind::Text, CHARACTER_WIDTH),
        if in_column {
            ("in", "In", ColumnKind::Text, PLACE_WIDTH)
        } else {
            ("place", "Place", ColumnKind::Text, PLACE_WIDTH)
        },
        ("units", "Units", ColumnKind::Number, UNITS_WIDTH),
        ("volume", "m³", ColumnKind::Number, VOLUME_WIDTH),
        ("value", "Value", ColumnKind::Money, VALUE_WIDTH),
    ];
    for price in model::PRICE_COLUMNS {
        let width = if price.id == "sell_average" {
            AVERAGE_WIDTH
        } else {
            PRICE_WIDTH
        };
        wanted.push((price.id, price.label, ColumnKind::Money, width));
    }
    wanted
}

#[expect(
    clippy::too_many_arguments,
    reason = "one table: its style, data, filters and the click it reports"
)]
fn draw_items_body(
    ui: &mut Ui,
    style: &Style,
    density: Density,
    sep: Separators,
    items: Option<&Items>,
    facts: Option<&Facts>,
    pick: &Pick,
    spot: &Spot,
    group: Group,
    search: &str,
    clicked_item: &mut Option<TypeId>,
) {
    let Some(facts) = facts else {
        return;
    };
    let ticked = facts.characters.iter().any(|owner| pick.holds(owner.id));
    if !ticked {
        notes::empty(ui, style, "No characters ticked.", None);
        return;
    }
    let Some(items) = items else {
        return;
    };
    if items.entries.is_empty() {
        let sentence = if search.trim().is_empty() {
            "No items here."
        } else {
            "No items match."
        };
        notes::empty(ui, style, sentence, None);
        return;
    }
    let in_column = matches!(
        spot,
        Spot::Place(_) | Spot::Loose(_, _) | Spot::Container(_)
    );
    let id = Id::new("Assets");
    let layout = crate::table::column_layout(ui.ctx(), id);
    let specs = item_column_specs(in_column);
    let bare: Vec<Column> = specs
        .iter()
        .map(|&(id, label, kind, _)| column(id, label, kind, 0.0))
        .collect();
    let mut shown = vec![false; specs.len()];
    for (index, is_shown) in layout.every(&bare, &PRICE_OFF) {
        if let Some(slot) = shown.get_mut(index) {
            *slot = is_shown;
        }
    }
    let widths: Vec<Width> = specs.iter().map(|&(_, _, _, width)| width).collect();
    // The card keeps one `space::S` free at each side of its columns.
    let widths = fit_widths(&widths, &shown, ui.available_width() - 2.0 * space::S);
    let columns_list: Vec<Column> = specs
        .iter()
        .zip(widths)
        .map(|(&(id, label, kind, _), width)| column(id, label, kind, width))
        .collect();
    let mut draw = |ui: &mut Ui, key: u64, column_id: &'static str| -> bool {
        draw_items_cell(ui, style, sep, density, items, key, column_id)
    };
    let table = Table::new(id, &columns_list)
        .in_card()
        .off(&PRICE_OFF)
        .older_columns(COLUMNS_SETTING, price_layout)
        .start(BTreeSet::new(), Some((VALUE_COLUMN, Direction::Descending)));
    let table = if group == Group::None {
        table
    } else {
        table.with_arrows()
    };
    let response = table.show_with(ui, style, density, &items.rows, None, &mut draw);
    if let Some(key) = response.clicked
        && let Some(&position) = items.index.get(&key)
        && let Some(entry) = items.entries.get(position)
    {
        *clicked_item = Some(entry.type_id);
    }
}

/// The column widths in `room` points: the shown columns take their full widths when these fit,
/// else they narrow together down to their narrowest; hidden columns keep their full width.
fn fit_widths(widths: &[Width], shown: &[bool], room: f32) -> Vec<f32> {
    let full: f32 = widths
        .iter()
        .zip(shown)
        .filter(|(_, shown)| **shown)
        .map(|(width, _)| width.0)
        .sum();
    let narrow: f32 = widths
        .iter()
        .zip(shown)
        .filter(|(_, shown)| **shown)
        .map(|(width, _)| width.1)
        .sum();
    let share = if full <= room || full <= narrow {
        1.0
    } else {
        ((room - narrow) / (full - narrow)).max(0.0)
    };
    widths
        .iter()
        .zip(shown)
        .map(|(width, shown)| {
            if *shown {
                width.1 + (width.0 - width.1) * share
            } else {
                width.0
            }
        })
        .collect()
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

fn draw_items_cell(
    ui: &mut Ui,
    style: &Style,
    sep: Separators,
    density: Density,
    items: &Items,
    key: u64,
    column_id: &'static str,
) -> bool {
    if let Some(&position) = items.index.get(&key) {
        let Some(entry) = items.entries.get(position) else {
            return false;
        };
        return match column_id {
            "item" => {
                crate::table::cell_icon(ui, row_height(density), entry.type_id);
                let (response, cut) = cut_cell(ui, &entry.name, style.text);
                if cut {
                    response.on_hover_text(&entry.name);
                }
                true
            }
            "character" => {
                let (response, cut) = cut_cell(ui, &entry.character, style.text);
                if entry.character_full != entry.character {
                    response.on_hover_text(&entry.character_full);
                } else if cut {
                    response.on_hover_text(&entry.character);
                }
                true
            }
            "place" => {
                let (response, cut) = cut_cell(ui, &entry.place_short, style.text);
                if entry.place_full != entry.place_short {
                    response.on_hover_text(&entry.place_full);
                } else if cut {
                    response.on_hover_text(&entry.place_short);
                }
                true
            }
            "in" => {
                let (response, cut) = cut_cell(ui, &entry.inside, style.text);
                if let Some(note) = &entry.inside_note {
                    response.on_hover_text(note);
                } else if cut {
                    response.on_hover_text(&entry.inside);
                }
                true
            }
            "value" => {
                draw_stack_value(ui, style, sep, entry);
                true
            }
            _ => false,
        };
    }
    let Some(group) = items.groups.get(&key) else {
        return false;
    };
    match column_id {
        "item" => {
            let text = group.label.as_str();
            let (response, cut) = cut_cell(ui, text, style.text);
            if cut {
                response.on_hover_text(text);
            }
            true
        }
        "value" => {
            draw_group_value(ui, style, sep, group);
            true
        }
        _ => false,
    }
}

fn draw_stack_value(ui: &mut Ui, style: &Style, sep: Separators, entry: &Stack) {
    if !entry.valued {
        let (response, _cut) = cut_cell(ui, fmt::MISSING, style.mute);
        response.on_hover_text(BLUEPRINT_HOVER);
        return;
    }
    if entry.unpriced {
        let (response, cut) = cut_cell(ui, "Unpriced", style.stale);
        if cut {
            response.on_hover_text("Unpriced");
        }
        return;
    }
    let text = entry
        .value
        .map_or_else(|| fmt::MISSING.to_owned(), |value| fmt::short(value, sep));
    let color = if entry.value.is_some() {
        style.text
    } else {
        style.mute
    };
    let (response, cut) = cut_cell(ui, &text, color);
    if let Some(price) = entry.price {
        let units = grouped_units(entry.quantity, sep);
        let price_text = fmt::isk(price, sep);
        let total = entry
            .value
            .map_or_else(|| fmt::MISSING.to_owned(), |value| fmt::isk(value, sep));
        let lines = [("Units", units.as_str()), ("Price", price_text.as_str())];
        let receipt = Receipt {
            title: &entry.name,
            subtitle: None,
            lines: &lines,
            total: ("Value", total.as_str()),
            source: &entry.price_note,
        };
        response.on_hover_ui(|ui| notes::receipt(ui, style, &receipt));
    } else if cut {
        response.on_hover_text(&text);
    }
}

fn draw_group_value(ui: &mut Ui, style: &Style, sep: Separators, group: &GroupDetail) {
    let value_text = group.value_text(sep);
    let count = group.unpriced.len();
    if count == 0 {
        let (response, cut) = cut_cell(ui, &value_text, style.text);
        if cut {
            response.on_hover_text(&value_text);
        }
        return;
    }
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let marker = ui.add(Label::new(RichText::new(" +").color(style.stale)).selectable(false));
        if let Some(hover) = group.marker_hover().map(|_| format!("{count} unpriced")) {
            marker.on_hover_text(hover);
        }
        ui.add(
            Label::new(
                RichText::new(value_text.as_str())
                    .font(text::BODY.font())
                    .color(style.text),
            )
            .selectable(false),
        );
    });
}

fn cut_cell(ui: &mut Ui, shown: &str, color: Color32) -> (Response, bool) {
    let room = ui.available_width();
    let font = text::BODY.font();
    let width = ui
        .painter()
        .layout_no_wrap(shown.to_owned(), font.clone(), color)
        .size()
        .x;
    let rich = RichText::new(shown).font(font).color(color);
    let response = ui.add(Label::new(rich).truncate().selectable(false));
    (response, width > room)
}

fn apply_actions(ctx: &Context, cx: &mut Shared, page: &mut AssetsPage, actions: Actions) {
    if actions.update {
        characters::refresh_all(cx, ctx, true);
    }
    if actions.add_character {
        empty::request(ctx, Page::Characters);
    }
    if actions.retry {
        page.facts_error = None;
        page.facts_key = None;
        page.store_loaded = false;
    }
    if let Some(pick) = actions.new_pick {
        page.old_filter = None;
        page.pick = pick;
        save_setting(cx, PICK_SETTING, &page.pick.to_text());
    }
    if let Some(rule) = actions.new_rule
        && let Err(error) = cx.store.set_value_price(rule)
    {
        cx.notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
    if let Some(group) = actions.new_group {
        page.group = group;
        save_setting(cx, GROUP_SETTING, group.setting());
    }
    if let Some(structure) = actions.name_structure {
        match cx.store.structure_name(structure) {
            Ok(text) => {
                page.dialog = Some(Dialog::new(structure, text.unwrap_or_default()));
            }
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not read the structure name: {error}"
            ))),
        }
    }
    if let Some(type_id) = actions.set_item {
        cx.selection.item = Some(type_id);
    }
    if let Some(folds) = actions.folds {
        page.folds = folds;
        save_setting(cx, FOLDS_SETTING, &page.folds.to_text());
    }
}

fn save_setting(cx: &mut Shared, key: &str, value: &str) {
    if let Err(error) = cx.store.set_setting(key, value) {
        cx.notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::Arc;

    use egui::accesskit::Role;
    use egui::{Context, Event, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_core::money::Money;
    use mop_core::stock::{Asset, CharacterAssets};
    use mop_esi::character_data::{CharacterData, Fetched, OwnedAssets};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::places::StructureNames;
    use mop_market::book::PriceRule;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::Density;
    use mop_store::settings::{RuleTarget, RuleValue};
    use tempfile::TempDir;

    use super::*;
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::characters::short_names;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Saved, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000;
    const MAIN: u64 = 2_112_000_001;
    const ALT: u64 = 2_112_000_002;
    const JITA: i64 = 60_003_760;
    const HOME_FORT: i64 = 1_035_466_617_946;
    const RAM: u32 = 11_481;
    const RIFTER: u32 = 587;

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

    struct NoHttp;

    impl BytesHttp for NoHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    struct NoPlex;

    impl Http for NoPlex {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    fn shared(dir: &TempDir) -> Shared {
        let db = dir.path().join("sde.sqlite");
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        import(&source, &db).expect("the fixture imports");
        let sde = Sde::open(&db).expect("the fixture opens");
        let store = mop_store::Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: Some(sde),
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(NoPlex),
            copy_notices: Arc::new(std::sync::Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: mop_esi::industry::IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn asset(
        item_id: i64,
        type_id: u32,
        location_id: i64,
        quantity: u64,
        singleton: bool,
    ) -> Asset {
        Asset {
            item_id,
            type_id,
            location_id,
            flag: Some("Hangar".to_owned()),
            quantity,
            singleton,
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

    fn data(id: u64, assets: Vec<Asset>) -> CharacterData {
        CharacterData {
            character_id: id,
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets: CharacterAssets {
                        character_id: i64::try_from(id).expect("an id"),
                        updated: Some(NOW - 600),
                        assets,
                    },
                    names: BTreeMap::new(),
                },
                fetched_at: NOW - 600,
                last_modified: None,
                expires: None,
            }),
            orders: None,
            jobs: None,
            wallet: None,
            contracts: None,
        }
    }

    fn set_main(cx: &mut Shared) {
        cx.session.set_saved(Saved {
            characters: vec![character(MAIN, "Main")],
            data: vec![data(
                MAIN,
                vec![
                    asset(1, RAM, JITA, 40, false),
                    asset(2, RAM, HOME_FORT, 120, false),
                    asset(9_001, RIFTER, JITA, 1, true),
                ],
            )],
            structures: StructureNames::new(),
        });
        cx.session.mark_loaded();
    }

    fn set_two(cx: &mut Shared) {
        cx.session.set_saved(Saved {
            characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
            data: vec![
                data(
                    MAIN,
                    vec![
                        asset(1, RAM, JITA, 40, false),
                        asset(2, RAM, HOME_FORT, 120, false),
                        asset(9_001, RIFTER, JITA, 1, true),
                    ],
                ),
                data(ALT, vec![asset(5_001, RAM, JITA, 60, false)]),
            ],
            structures: StructureNames::new(),
        });
        cx.session.mark_loaded();
    }

    struct Bench {
        shared: Shared,
        page: AssetsPage,
    }

    fn harness(shared: Shared) -> Harness<'static, Bench> {
        let style = shared.style;
        let ready = std::cell::Cell::new(false);
        let mut harness = Harness::builder()
            .with_size(vec2(1280.0, 900.0))
            .build_ui_state(
                move |ui, state: &mut Bench| {
                    style.apply(ui.ctx());
                    if !ready.replace(true) {
                        return;
                    }
                    show(ui, &mut state.shared, &mut state.page);
                    // The next frame takes in what this one started to read.
                    while let Some(reading) = state.page.reading.as_ref()
                        && !reading.thread.is_finished()
                    {
                        thread::sleep(std::time::Duration::from_millis(1));
                    }
                    crate::table::sync_sorts(&ui.ctx().clone(), &mut state.shared);
                },
                Bench {
                    shared,
                    page: AssetsPage::default(),
                },
            );
        harness.run_steps(3);
        harness
    }

    fn click_role<S>(harness: &mut Harness<'_, S>, role: Role, label: &str) {
        harness.get_by_role_and_label(role, label).click();
        harness.run_steps(3);
    }

    fn type_into<S>(harness: &mut Harness<'_, S>, label: &str, text: &str) {
        harness
            .get_by_role_and_label(Role::TextInput, label)
            .click();
        harness.run_steps(1);
        harness.event(Event::Text(text.to_owned()));
        harness.run_steps(3);
    }

    #[test]
    fn fact_reads_stays_the_same_over_idle_frames_typing_a_pick_a_group_change_and_settings() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_two(&mut cx);
        let mut harness = harness(cx);
        let reads = harness.state().page.fact_reads;
        assert_eq!(reads, 1, "one read at start");

        harness.run_steps(5);
        assert_eq!(harness.state().page.fact_reads, reads, "idle frames");

        type_into(&mut harness, "Search places", "jit");
        type_into(&mut harness, "Search items", "ram");
        assert_eq!(harness.state().page.fact_reads, reads, "typing");

        click_role(&mut harness, Role::Button, "Characters All");
        harness.get_by_role_and_label(Role::CheckBox, "Alt").click();
        harness.run_steps(3);
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert_eq!(
            harness.state().page.pick,
            Pick::Only(BTreeSet::from([MAIN]))
        );
        assert_eq!(harness.state().page.fact_reads, reads, "a pick");

        click_role(&mut harness, Role::Button, "Group None");
        click_role(&mut harness, Role::Button, "Character");
        assert_eq!(harness.state().page.group, Group::Character);
        assert_eq!(harness.state().page.fact_reads, reads, "a group change");

        click_role(&mut harness, Role::Button, "Columns Standard");
        harness
            .get_by_role_and_label(Role::CheckBox, "Forge sell min")
            .click();
        harness.run_steps(3);
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert_eq!(harness.state().page.fact_reads, reads, "a saved setting");
        assert_eq!(
            harness
                .state_mut()
                .shared
                .store
                .setting(&format!("table_columns.{:016x}", Id::new("Assets").value()))
                .expect("the setting reads"),
            Some("shown=forge_sell".to_owned())
        );
    }

    #[test]
    fn fact_reads_rises_once_after_a_price_rule_a_hub_and_a_short_name_change() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_two(&mut cx);
        let mut harness = harness(cx);
        let mut reads = harness.state().page.fact_reads;

        // The Prices chip saves the app-wide value price.
        click_role(&mut harness, Role::Button, "Prices Forge sell 5%");
        click_role(&mut harness, Role::Button, "Forge buy max");
        reads += 1;
        assert_eq!(harness.state().page.fact_reads, reads, "value price");
        harness.run_steps(5);
        assert_eq!(harness.state().page.fact_reads, reads, "value price once");
        assert_eq!(
            harness
                .state_mut()
                .shared
                .store
                .value_price()
                .expect("the value price"),
            PriceRule::HighestBuy
        );

        harness
            .state_mut()
            .shared
            .store
            .set_price_rule(
                RuleTarget::Item(RAM),
                Some(RuleValue::Fixed(
                    Money::parse_isk("10.00").expect("a price"),
                )),
                NOW,
            )
            .expect("the rule saves");
        harness.run_steps(3);
        reads += 1;
        assert_eq!(harness.state().page.fact_reads, reads, "a price rule");
        harness.run_steps(5);
        assert_eq!(harness.state().page.fact_reads, reads, "a price rule once");

        let id = harness
            .state_mut()
            .shared
            .store
            .add_hub("Home hub")
            .expect("the hub");
        harness.run_steps(3);
        reads += 1;
        assert_eq!(harness.state().page.fact_reads, reads, "a hub");
        harness.run_steps(5);
        assert_eq!(harness.state().page.fact_reads, reads, "a hub once");
        assert!(id > 0);

        let ctx = harness.ctx.clone();
        assert!(short_names::set(
            &ctx,
            &mut harness.state_mut().shared,
            MAIN,
            "Mainny"
        ));
        harness.run_steps(3);
        reads += 1;
        assert_eq!(harness.state().page.fact_reads, reads, "a short name");
        harness.run_steps(5);
        assert_eq!(harness.state().page.fact_reads, reads, "a short name once");
        let facts = harness.state().page.facts.as_ref().expect("the facts");
        let main = facts
            .characters
            .iter()
            .find(|owner| owner.id == MAIN)
            .expect("Main");
        assert_eq!(main.short, "Mainny");
    }

    #[test]
    fn an_answer_for_something_that_has_changed_since_is_dropped_and_read_again() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_two(&mut cx);
        let mut harness = harness(cx);
        let fixed = |harness: &mut Harness<'_, Bench>, price: &str| {
            let price = Money::parse_isk(price).expect("a price");
            harness
                .state_mut()
                .shared
                .store
                .set_price_rule(RuleTarget::Item(RAM), Some(RuleValue::Fixed(price)), NOW)
                .expect("the rule saves");
        };
        let shown = |harness: &Harness<'_, Bench>| {
            let facts = harness.state().page.facts.as_ref().expect("the facts");
            facts.types[&RAM].price
        };
        assert_eq!(shown(&harness), None);

        fixed(&mut harness, "10.00");
        harness.run_steps(1);
        assert!(harness.state().page.reading(), "the first price is read");
        fixed(&mut harness, "20.00");
        harness.run_steps(1);
        assert_eq!(shown(&harness), None, "the old answer is not shown");
        harness.run_steps(1);
        assert_eq!(
            shown(&harness),
            Some(Money::parse_isk("20.00").expect("a price"))
        );
        assert_eq!(harness.state().page.fact_reads, 3);
    }

    #[test]
    fn a_character_that_joins_the_stock_shows_its_saved_short_name_without_a_save() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.store
            .set_setting(&format!("character.short.{ALT}"), "Allie")
            .expect("the short name saves");
        set_main(&mut cx);
        let mut harness = harness(cx);
        set_two(&mut harness.state_mut().shared);
        harness.run_steps(3);
        let facts = harness.state().page.facts.as_ref().expect("the facts");
        let alt = facts.characters.iter().find(|owner| owner.id == ALT);
        assert_eq!(alt.expect("Alt").short, "Allie");
    }

    #[test]
    fn a_pick_made_while_the_facts_are_read_gets_sums_of_its_own() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_two(&mut cx);
        let mut harness = harness(cx);
        harness.state_mut().page.game_data_changed();
        harness.run_steps(1);
        assert!(harness.state().page.reading());
        harness.state_mut().page.pick = Pick::Only(BTreeSet::from([ALT]));
        harness.run_steps(1);
        let page = &harness.state().page;
        assert!(!page.reading());
        let facts = page.facts.as_ref().expect("the facts");
        let sep = numbers::style(&harness.ctx).separators;
        let alone = model::items(facts, &page.pick, &page.spot, "", page.group, sep);
        assert_eq!(page.items.as_ref(), Some(&alone));
        assert_eq!(
            page.places.as_ref(),
            model::places(facts, &page.pick).ok().as_ref()
        );
    }

    #[test]
    fn closing_the_game_data_ends_the_running_read_and_the_facts_are_read_again() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_two(&mut cx);
        let mut harness = harness(cx);
        harness.state_mut().page.game_data_changed();
        harness.run_steps(1);
        assert!(harness.state().page.reading());
        harness.state_mut().page.close_game_data();
        assert!(!harness.state().page.reading());
        harness.run_steps(2);
        assert!(!harness.state().page.reading());
        assert_eq!(harness.state().page.fact_reads, 3);
    }

    #[test]
    fn the_old_character_filter_holds_until_the_player_picks() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.set_saved(Saved {
            characters: vec![character(MAIN, "Main")],
            data: vec![data(MAIN, vec![asset(1, RAM, JITA, 40, false)])],
            structures: StructureNames::new(),
        });
        cx.session.mark_loaded();
        cx.store
            .set_setting(OLD_FILTER_SETTING, &ALT.to_string())
            .expect("the old filter saves");
        let mut harness = harness(cx);
        assert_eq!(harness.state().page.pick, Pick::All, "Alt is not listed");
        let saved = |harness: &mut Harness<'_, Bench>| {
            harness
                .state_mut()
                .shared
                .store
                .setting(PICK_SETTING)
                .expect("the new key reads")
        };
        assert_eq!(saved(&mut harness), None, "nothing is saved for the player");

        set_two(&mut harness.state_mut().shared);
        harness.run_steps(3);
        assert_eq!(
            harness.state().page.pick,
            Pick::Only(BTreeSet::from([MAIN])),
            "Alt stays left out once listed"
        );

        let ctx = harness.ctx.clone();
        let Bench { shared, page } = harness.state_mut();
        apply_actions(
            &ctx,
            shared,
            page,
            Actions {
                new_pick: Some(Pick::All),
                ..Actions::default()
            },
        );
        harness.run_steps(3);
        assert_eq!(harness.state().page.pick, Pick::All);
        assert_eq!(saved(&mut harness), Some(Pick::All.to_text()));
    }

    #[test]
    fn a_character_that_owns_nothing_shows_its_fetch_time() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        cx.session.set_saved(Saved {
            characters: vec![character(MAIN, "Main")],
            data: vec![data(MAIN, Vec::new())],
            structures: StructureNames::new(),
        });
        cx.session.mark_loaded();
        let mut harness = harness(cx);
        assert!(harness.query_by_label("No assets yet.").is_some());
        assert!(harness.query_by_label("Updated 10 min ago").is_some());

        harness.state_mut().shared.session.set_saved(Saved {
            characters: Vec::new(),
            data: Vec::new(),
            structures: StructureNames::new(),
        });
        harness.run_steps(3);
        assert!(harness.query_by_label("No characters yet.").is_some());
        assert!(harness.query_by_label("Not updated yet").is_some());
    }

    #[test]
    fn a_places_search_finds_full_names_and_leaves_the_folds_alone() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_two(&mut cx);
        let mut harness = harness(cx);
        "caldari navy".clone_into(&mut harness.state_mut().page.place_search);
        harness.run_steps(3);
        let items_left = harness.get_by_label("Items").rect().min.x;
        let row = harness
            .query_all_by_label("Jita 4-4")
            .map(|node| node.rect())
            .find(|rect| rect.center().x < items_left)
            .expect("Jita 4-4 is found by its full name");
        // The system's row above it has children, so it has an arrow.
        let row = harness
            .query_all_by_label("Jita")
            .map(|node| node.rect())
            .find(|rect| rect.center().x < items_left && rect.center().y < row.center().y)
            .expect("the Jita system row");
        let pos = pos2(
            row.left() - PLACE_ARROW_GAP - PLACE_ARROW_SLOT / 2.0,
            row.center().y,
        );
        harness.hover_at(pos);
        for pressed in [true, false] {
            harness.event(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        harness.run_steps(3);
        assert_eq!(harness.state().page.folds, Folds::default());
        assert_eq!(
            harness.state().page.spot,
            Spot::All,
            "the arrow took the click"
        );
    }

    #[test]
    fn a_character_left_out_before_its_assets_arrive_stays_left_out() {
        for fetched in [Vec::new(), vec![MAIN]] {
            let dir = TempDir::new().expect("a temp folder");
            let mut cx = shared(&dir);
            cx.session.set_saved(Saved {
                characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
                data: fetched
                    .into_iter()
                    .map(|id| data(id, vec![asset(1, RAM, JITA, 40, false)]))
                    .collect(),
                structures: StructureNames::new(),
            });
            cx.session.mark_loaded();
            cx.store
                .set_setting(OLD_FILTER_SETTING, &ALT.to_string())
                .expect("the old filter saves");
            let harness = harness(cx);
            assert_eq!(
                harness.state().page.pick,
                Pick::Only(BTreeSet::from([MAIN]))
            );
        }
    }

    #[test]
    fn columns_narrow_together_only_when_they_do_not_fit() {
        let widths = [Width(100.0, 60.0), Width(80.0, 60.0)];
        let both = [true, true];
        assert_eq!(fit_widths(&widths, &both, 200.0), vec![100.0, 80.0]);
        assert_eq!(fit_widths(&widths, &both, 150.0), vec![80.0, 70.0]);
        assert_eq!(fit_widths(&widths, &both, 90.0), vec![60.0, 60.0]);
        let one = [true, false];
        assert_eq!(
            fit_widths(&widths, &one, 200.0),
            vec![100.0, 80.0],
            "a hidden column does not count against the room"
        );
        assert_eq!(fit_widths(&widths, &one, 150.0), vec![100.0, 80.0]);
    }

    #[test]
    fn when_the_picked_row_vanishes_the_page_picks_all_places() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_main(&mut cx);
        let mut harness = harness(cx);
        harness
            .state_mut()
            .page
            .folds
            .set(Spot::Region(Some(10_000_002)), false);
        harness
            .state_mut()
            .page
            .folds
            .set(Spot::System(Some(30_000_142)), false);
        harness.run_steps(3);
        let items_left = harness.get_by_label("Items").rect().min.x;
        let place = harness
            .query_all_by_label("Jita 4-4")
            .map(|node| node.rect())
            .find(|rect| rect.center().x < items_left)
            .expect("the Jita place row");
        let pos = place.center();
        harness.hover_at(pos);
        for pressed in [true, false] {
            harness.event(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        harness.run_steps(3);
        assert_eq!(harness.state().page.spot, Spot::Place(JITA));

        let reads = harness.state().page.fact_reads;
        harness
            .state_mut()
            .shared
            .session
            .replace(data(MAIN, vec![asset(2, RAM, HOME_FORT, 120, false)]));
        harness.run_steps(3);
        assert_eq!(harness.state().page.fact_reads, reads + 1);
        assert_eq!(harness.state().page.spot, Spot::All);
    }

    #[test]
    fn a_failed_load_says_so_keeps_the_last_numbers_and_loads_again() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_main(&mut cx);
        let mut harness = harness(cx);
        let failed = |harness: &Harness<'_, Bench>| harness.query_by_label(LOAD_ERROR).is_some();
        assert!(!failed(&harness));
        let stacks = |harness: &Harness<'_, Bench>| {
            let page = &harness.state().page;
            page.items.as_ref().map(|items| items.totals.stacks)
        };
        let before = stacks(&harness);
        assert!(before.is_some_and(|stacks| stacks > 0));

        let rename = |from: &str, to: &str| {
            rusqlite::Connection::open(dir.path().join("user.sqlite"))
                .expect("the file opens")
                .execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}"))
                .expect("the table is renamed");
        };
        let touch = |harness: &mut Harness<'_, Bench>, value: &str| {
            harness
                .state_mut()
                .shared
                .store
                .set_setting("a.test", value)
                .expect("the setting saves");
        };
        rename("structure_names", "away");
        touch(&mut harness, "1");
        harness.run_steps(3);
        assert!(failed(&harness), "the page says the load failed");
        assert_eq!(stacks(&harness), before, "the last numbers stay");
        let notices = harness.state().shared.notices.len();
        harness.run_steps(5);
        assert_eq!(
            harness.state().shared.notices.len(),
            notices,
            "one notice, not one a frame"
        );

        harness.get_by_label("Retry").click();
        harness.run_steps(3);
        assert!(failed(&harness), "still failing after Retry");

        rename("away", "structure_names");
        harness.get_by_label("Retry").click();
        harness.run_steps(3);
        assert!(!failed(&harness), "Retry loads the page again");
        assert_eq!(stacks(&harness), before);

        rename("structure_names", "away");
        touch(&mut harness, "2");
        harness.run_steps(3);
        assert!(failed(&harness));
        rename("away", "structure_names");
        touch(&mut harness, "3");
        harness.run_steps(3);
        assert!(!failed(&harness), "the next saved change loads it too");
    }

    #[test]
    fn new_game_data_is_read_once() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_main(&mut cx);
        let mut harness = harness(cx);
        let reads = harness.state().page.fact_reads;
        harness.state_mut().page.game_data_changed();
        harness.run_steps(5);
        assert_eq!(harness.state().page.fact_reads, reads + 1);
    }

    #[test]
    fn before_any_price_the_value_is_a_dash_and_not_zero() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_main(&mut cx);
        let mut harness = harness(cx);
        let beside_value = |harness: &Harness<'_, Bench>, text: &str| {
            let label = harness
                .query_all_by_label("Value")
                .map(|node| node.rect())
                .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
                .expect("the Value label");
            harness.query_all_by_label(text).any(|node| {
                let rect = node.rect();
                (rect.center().y - label.center().y).abs() < 4.0
                    && rect.min.x > label.max.x
                    && rect.min.x < label.max.x + 40.0
            })
        };
        assert!(beside_value(&harness, fmt::MISSING));
        assert!(!beside_value(&harness, "0"));
        harness.get_by_label("Characters All").click();
        harness.run_steps(3);
        assert!(
            harness.query_by_label("0").is_none(),
            "no character is worth 0 either"
        );
    }
}
