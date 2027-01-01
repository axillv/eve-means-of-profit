//! The Contracts page: the setup card, and the Items and Couriers views of the contracts, each
//! with its own table. An item contract's items open under it.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::cell::{Cell as Flag, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{
    Align, Context, Id, Layout, Rect, Response, Sense, Ui, UiBuilder, WidgetInfo, WidgetType, vec2,
};
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_sde::{Sde, StarMap};

use super::data::{self, CharacterContracts, Listed};
use super::model::{
    self, Courier, Input, Item, Line, Model, Place, Segment, Side, State, View, left_text,
};
use super::routes::{self, Routes};
use crate::Shared;
use crate::assets::worth::Worth;
use crate::build::inputs::rule_name;
use crate::build::state::type_name;
use crate::characters;
use crate::empty;
use crate::kit::cards::{Setup, setup_card, table_card};
use crate::kit::character_filter::{self, Entry, Pick};
use crate::kit::controls;
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, Header, Pair, ValueTone};
use crate::kit::one_of::one_of;
use crate::kit::tabs::view_tabs;
use crate::kit::{notes, numbers};
use crate::markets::freight::place_system;
use crate::net_worth::record;
use crate::orders::rows::utc_text;
use crate::rail::Page;
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row, SortKey, row_height};
use crate::theme::{Style, height, space, text};
use crate::wallet::model::Period;
use crate::wallet::page::{cell, column, cut_cell, grouped_units, paint_cell, updated_words};

/// The setting holding the ticked characters of the Contracts page.
const CHARACTERS_SETTING: &str = "contracts.characters";
/// The setting holding the period of the Contracts page.
const PERIOD_SETTING: &str = "contracts.period";
/// The line shown when the kept contracts could not be read.
const LOAD_ERROR: &str = "Contracts failed to load.";
/// The Jumps hover for a courier whose place has no known solar system.
const NO_SYSTEM: &str = "EVE gives no solar system for this place.";
/// The You give column, which also takes the width the other columns leave.
const GIVE_MIN: f32 = 190.0;
const GET_WIDTH: f32 = 170.0;
const TYPE_WIDTH: f32 = 80.0;
const STATE_WIDTH: f32 = 97.0;
const WITH_WIDTH: f32 = 104.0;
const STATION_WIDTH: f32 = 140.0;
const LEFT_WIDTH: f32 = 86.0;
const CHARACTER_WIDTH: f32 = 104.0;
/// The From column, which also takes the width the other courier columns leave.
const FROM_WIDTH: f32 = 110.0;
const TO_WIDTH: f32 = 100.0;
const JUMPS_WIDTH: f32 = 62.0;
const VOLUME_WIDTH: f32 = 72.0;
const COLLATERAL_WIDTH: f32 = 86.0;
const REWARD_WIDTH: f32 = 72.0;
const PER_JUMP_WIDTH: f32 = 80.0;
const COURIER_TYPE_WIDTH: f32 = 72.0;
/// The room of a fold arrow, and how far a contract's items sit in from it.
const ARROW: f32 = 14.0;

/// The characters and revisions the held contracts were read for.
type ReadKey = Vec<(Listed, u64)>;

/// What a model was built for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelKey {
    read: u64,
    names: u64,
    store: u64,
    published_at: Option<i64>,
    pick: Pick,
    period: Period,
    segment: Segment,
    sep: Separators,
    structures: u64,
    minute: i64,
    /// Whether the star map had loaded, so jumps could be counted.
    map: bool,
}

/// The names the contracts need, looked up once per read.
#[derive(Debug, Default)]
struct Names {
    items: BTreeMap<TypeId, String>,
    /// The types net worth gives no value, since their stacks are not priced.
    blueprints: BTreeSet<TypeId>,
    places: BTreeMap<i64, String>,
    hubs: BTreeMap<i64, String>,
    parties: BTreeMap<i64, String>,
}

type PartyNames = BTreeMap<i64, String>;

/// The rows of the table, and what each stands for: a line of the model, or one of its items.
#[derive(Debug, Default)]
struct TableRows {
    rows: Vec<Row>,
    shown: BTreeMap<u64, (usize, Option<usize>)>,
}

/// The star map, loaded once on the worker when the page is first shown.
#[derive(Default)]
enum Stars {
    #[default]
    NotAsked,
    Loading(Receiver<Result<StarMap, String>>),
    Loaded(StarMap),
    /// The notice has said why; jumps stay dashes until the app is started again.
    Failed,
}

impl Stars {
    fn map(&self) -> Option<&StarMap> {
        match self {
            Self::Loaded(map) => Some(map),
            Self::NotAsked | Self::Loading(_) | Self::Failed => None,
        }
    }
}

/// The solar system of each place contracts name, looked up once until the structure names or
/// the game data change, so that a minute's rebuild asks for none of them again.
#[derive(Debug, Default)]
struct PlaceSystems {
    key: Option<(u64, bool)>,
    systems: BTreeMap<i64, Option<u32>>,
}

impl PlaceSystems {
    fn prepare(&mut self, structures: u64, has_sde: bool) {
        let key = (structures, has_sde);
        if self.key != Some(key) {
            self.key = Some(key);
            self.systems.clear();
        }
    }

    fn get(&mut self, id: i64, look_up: impl FnOnce() -> Option<u32>) -> Option<u32> {
        *self.systems.entry(id).or_insert_with(look_up)
    }
}

/// Everything the Contracts page holds between frames.
#[derive(Default)]
pub struct ContractsPage {
    started: bool,
    pick: Pick,
    period: Period,
    segment: Segment,
    /// The view shown; Items on every visit of a new run.
    view: View,
    period_open: bool,
    period_rect: Option<Rect>,
    /// The frame the page was last drawn, so an open list closes when the page was left.
    frame: Option<u64>,
    /// The contracts whose items are shown.
    open: BTreeSet<u64>,
    read_key: Option<ReadKey>,
    read_rx: Option<Receiver<Result<Vec<CharacterContracts>, String>>>,
    held: Option<Vec<CharacterContracts>>,
    reads: u64,
    failed: bool,
    names: Names,
    names_seq: u64,
    parties_rx: Option<Receiver<Result<PartyNames, String>>>,
    parties_asked: Option<u64>,
    star: Stars,
    routes: Routes,
    /// The solar system of each place couriers name, looked up once per structures and game data.
    place_systems: PlaceSystems,
    model_key: Option<ModelKey>,
    model: Option<Model>,
    /// The rows of the model and the open contracts, built with them and not while drawing.
    table: TableRows,
    /// Where the item values come from, such as `Forge sell 5%`, and when they were published.
    price_label: &'static str,
    published_at: Option<i64>,
}

impl ContractsPage {
    /// New game data can know stations and gates the old one did not, so the names, the star
    /// map and the routes are worked out again.
    pub fn game_data_changed(&mut self) {
        self.read_key = None;
        self.star = Stars::NotAsked;
        self.routes = Routes::default();
        self.place_systems = PlaceSystems::default();
        self.model_key = None;
    }
}

/// Draws the Contracts page: header, setup card, error line and the table card.
pub fn show(ui: &mut Ui, cx: &mut Shared, page: &mut ContractsPage) {
    let ctx = ui.ctx().clone();
    if !page.started {
        page.started = true;
        read_settings(cx, page);
    }
    let now = (cx.clock)();
    take_read(cx, page);
    take_parties(page);
    start_read(cx, page, &ctx, now);
    start_parties(cx, page, &ctx, now);
    take_star(cx, page);
    start_star(cx, page, &ctx);
    refresh_model(cx, page, &ctx, now);
    draw(ui, cx, page, now);
}

fn read_settings(cx: &mut Shared, page: &mut ContractsPage) {
    let saved = (|| {
        Ok::<_, mop_store::StoreError>((
            cx.store.setting(CHARACTERS_SETTING)?,
            cx.store.setting(PERIOD_SETTING)?,
        ))
    })();
    match saved {
        Ok((pick, period)) => {
            if let Some(text) = pick {
                page.pick = Pick::from_text(&text);
            }
            if let Some(period) = period.as_deref().and_then(Period::from_code) {
                page.period = period;
            }
        }
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the settings: {error}"
        ))),
    }
}

fn save_setting(cx: &mut Shared, key: &str, value: &str) {
    if let Err(error) = cx.store.set_setting(key, value) {
        cx.notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
}

/// The login characters, when their data was read, and their data's revision.
fn read_key(cx: &Shared) -> ReadKey {
    cx.session
        .characters()
        .iter()
        .map(|character| {
            let listed = Listed {
                id: character.id,
                name: character.name.clone(),
                times: record::read_times(cx.session.character_data(character.id)),
                listed_at: record::contract_list(cx.session.character_data(character.id))
                    .map(|list| list.at),
            };
            (listed, cx.session.revision(character.id))
        })
        .collect()
}

/// Reads the kept contracts on the worker when a character or its data changed.
fn start_read(cx: &mut Shared, page: &mut ContractsPage, ctx: &Context, now: i64) {
    if page.read_rx.is_some() {
        return;
    }
    let key = read_key(cx);
    if page.read_key.as_ref() == Some(&key) {
        return;
    }
    let user_db = cx.data_dir.join(crate::USER_DB);
    let listed: Vec<Listed> = key.iter().map(|(listed, _)| listed.clone()).collect();
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    page.read_key = Some(key);
    if cx.worker.run(Box::new(move || {
        drop(tx.send(data::read(&user_db, now, &listed)));
        repaint.request_repaint();
    })) {
        page.read_rx = Some(rx);
    } else {
        page.failed = true;
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn take_read(cx: &mut Shared, page: &mut ContractsPage) {
    let Some(received) = page.read_rx.as_ref().map(Receiver::try_recv) else {
        return;
    };
    let result = match received {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(String::new()),
    };
    page.read_rx = None;
    match result {
        Ok(mut held) => {
            data::catch_up(&mut held, record::contract_lists(&cx.session));
            page.failed = false;
            look_up_names(cx, page, &held);
            page.held = Some(held);
            // One per finished read, far from the top of u64.
            page.reads = page.reads.saturating_add(1);
        }
        Err(_) => page.failed = true,
    }
}

fn look_up_names(cx: &mut Shared, page: &mut ContractsPage, held: &[CharacterContracts]) {
    let ids = data::ids(held);
    page.names.items = ids
        .types
        .iter()
        .map(|id| (*id, type_name(*id, cx.sde.as_ref(), &mut cx.notices)))
        .collect();
    page.names.places = ids
        .places
        .iter()
        .map(|id| (*id, cx.session.place_label(*id, cx.sde.as_ref())))
        .collect();
    // Own characters are often the other side, and their names are known without asking EVE.
    for character in cx.session.characters() {
        if let Ok(id) = i64::try_from(character.id) {
            page.names.parties.insert(id, character.name.clone());
        }
    }
    page.names.blueprints.clear();
    if let Some(sde) = cx.sde.as_ref() {
        for id in ids.types {
            match record::is_blueprint(id, sde) {
                Ok(true) => {
                    page.names.blueprints.insert(id);
                }
                Ok(false) => {}
                Err(error) => {
                    cx.notices.push(Notice::error(format!(
                        "Could not read the game data: {error}"
                    )));
                    break;
                }
            }
        }
    }
    match cx.store.hubs() {
        Ok(hubs) => {
            page.names.hubs = hubs
                .into_iter()
                .map(|hub| (hub.to_station, hub.name))
                .collect();
        }
        Err(error) => cx
            .notices
            .push(Notice::error(format!("Could not read the hubs: {error}"))),
    }
}

/// Asks EVE for the names of the other sides, once per read of the contracts.
fn start_parties(cx: &mut Shared, page: &mut ContractsPage, ctx: &Context, now: i64) {
    if page.parties_rx.is_some() || page.parties_asked == Some(page.reads) {
        return;
    }
    let Some(held) = page.held.as_deref() else {
        return;
    };
    page.parties_asked = Some(page.reads);
    let ids = data::ids(held).parties;
    if ids.is_empty() {
        return;
    }
    let eve = cx.session.eve();
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    if cx.worker.run(Box::new(move || {
        let result = crate::session::lock_eve(&eve)
            .name_parties_report(&ids, now)
            .map(|(names, _)| {
                names
                    .into_iter()
                    .filter_map(|(id, party)| party.name.map(|name| (id, name)))
                    .collect()
            })
            .map_err(|error| error.to_string());
        drop(tx.send(result));
        repaint.request_repaint();
    })) {
        page.parties_rx = Some(rx);
    }
}

fn take_parties(page: &mut ContractsPage) {
    let Some(received) = page.parties_rx.as_ref().map(Receiver::try_recv) else {
        return;
    };
    match received {
        Err(TryRecvError::Empty) => return,
        Ok(Ok(names)) => {
            page.names.parties.extend(names);
            // One per finished lookup, far from the top of u64.
            page.names_seq = page.names_seq.saturating_add(1);
        }
        // The names already known stay; the next read of the contracts asks again.
        Ok(Err(_)) | Err(TryRecvError::Disconnected) => {}
    }
    page.parties_rx = None;
}

fn start_star(cx: &mut Shared, page: &mut ContractsPage, ctx: &Context) {
    if !matches!(page.star, Stars::NotAsked) || cx.sde.is_none() {
        return;
    }
    let game_data = cx.data_dir.join(crate::SDE_DB);
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    if cx.worker.run(Box::new(move || {
        let result = Sde::open(&game_data)
            .and_then(|sde| sde.star_map())
            .map_err(|error| format!("Could not load the star map: {error}"));
        drop(tx.send(result));
        repaint.request_repaint();
    })) {
        page.star = Stars::Loading(rx);
    } else {
        page.star = Stars::Failed;
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn take_star(cx: &mut Shared, page: &mut ContractsPage) {
    let Stars::Loading(rx) = &page.star else {
        return;
    };
    let result = match rx.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err("The star map load stopped.".to_owned()),
    };
    page.star = match result {
        Ok(map) => Stars::Loaded(map),
        Err(error) => {
            cx.notices.push(Notice::error(error));
            Stars::Failed
        }
    };
}

fn refresh_model(cx: &mut Shared, page: &mut ContractsPage, ctx: &Context, now: i64) {
    let Some(held) = page.held.as_deref() else {
        return;
    };
    let sep = numbers::style(ctx).separators;
    let market = cx.market.held();
    let structures = structures_key(cx.session.structures());
    let has_sde = cx.sde.is_some();
    let key = ModelKey {
        read: page.reads,
        names: page.names_seq,
        store: cx.store.revision(),
        published_at: market.published_at,
        pick: page.pick.clone(),
        period: page.period,
        segment: page.segment,
        sep,
        structures,
        minute: now.div_euclid(60),
        map: page.star.map().is_some(),
    };
    if page.model_key.as_ref() == Some(&key) {
        return;
    }
    page.model_key = Some(key);
    page.place_systems.prepare(structures, has_sde);
    let types: BTreeSet<TypeId> = page.names.items.keys().copied().collect();
    let worth = match cx.sde.as_ref() {
        Some(sde) => match Worth::load(&cx.store, &market, sde, &types, now) {
            Ok(worth) => Some(worth),
            Err(error) => {
                cx.notices.push(Notice::error(error));
                None
            }
        },
        None => None,
    };
    page.price_label = worth.as_ref().map_or("", |worth| rule_name(worth.rule()));
    page.published_at = worth.as_ref().and_then(Worth::published_at);
    let star = page.star.map();
    let routes = RefCell::new(&mut page.routes);
    let systems = RefCell::new(&mut page.place_systems);
    let built = model::build(&Input {
        characters: held,
        pick: &page.pick,
        period: page.period,
        segment: page.segment,
        now,
        items: &page.names.items,
        places: &page.names.places,
        hubs: &page.names.hubs,
        parties: &page.names.parties,
        price: &|type_id| worth.as_ref()?.price(type_id),
        structures: cx.session.structures(),
        valued: &|type_id| !page.names.blueprints.contains(&type_id),
        system: &|id| {
            systems
                .borrow_mut()
                .get(id, || place_system(id, cx.sde.as_ref(), &cx.session))
        },
        route: &|from, to| {
            let map = star?;
            let count = || routes::between(map, from, to);
            Some(routes.borrow_mut().get(from, to, count))
        },
    });
    page.model = match built {
        Ok(model) => Some(model),
        Err(model::OutOfRange) => {
            cx.notices.push(Notice::error(
                "Could not work out the contracts: an amount is out of range.",
            ));
            None
        }
    };
    rebuild_rows(page, sep);
}

fn rebuild_rows(page: &mut ContractsPage, sep: Separators) {
    page.table = page
        .model
        .as_ref()
        .map(|model| match page.view {
            View::Items => table_rows(model, &page.open, sep),
            View::Couriers => courier_rows(model, sep),
        })
        .unwrap_or_default();
}

/// A fingerprint of the structure names and refusals the hover reasons depend on.
fn structures_key(structures: &mop_esi::places::StructureNames) -> u64 {
    let mut hasher = DefaultHasher::new();
    for (id, entry) in structures {
        id.hash(&mut hasher);
        entry.name.hash(&mut hasher);
        entry.refused.hash(&mut hasher);
        entry.system_id.hash(&mut hasher);
    }
    hasher.finish()
}

/// When the contracts of the ticked characters were read: the oldest of them.
fn read_at(cx: &Shared, pick: &Pick) -> Option<i64> {
    cx.session
        .characters()
        .iter()
        .filter(|character| pick.holds(character.id))
        .filter_map(|character| cx.session.character_data(character.id)?.contracts.as_ref())
        .map(|held| held.fetched_at)
        .min()
}

fn draw(ui: &mut Ui, cx: &mut Shared, page: &mut ContractsPage, now: i64) {
    let style = cx.style;
    let ctx = ui.ctx().clone();
    let frame = ctx.cumulative_frame_nr();
    if page
        .frame
        .is_some_and(|last| frame > last.saturating_add(1))
    {
        page.period_open = false;
        page.period_rect = None;
    }
    page.frame = Some(frame);
    let (age, stale) = updated_words(read_at(cx, &page.pick), now);
    let refreshing = characters::refreshing(&ctx);
    let mut update = frame::page_header(
        ui,
        &style,
        Header {
            title: "Contracts",
            age: Some(&age),
            age_stale: stale,
            age_hover: None,
            action: Some(if refreshing { "Updating…" } else { "Update" }),
        },
        |_| {},
    );
    if cx.session.characters().is_empty() {
        let mut add = false;
        table_card(
            ui,
            &style,
            |_| {},
            |_| {},
            |ui| {
                add = notes::empty(ui, &style, "No characters yet.", Some("Add character"));
            },
        );
        if add {
            empty::request(&ctx, Page::Characters);
        }
    } else {
        draw_setup(ui, cx, page);
        if page.failed && notes::error_line(ui, &style, LOAD_ERROR) {
            page.failed = false;
            page.read_key = None;
        }
        ui.add_space(space::M);
        update |= draw_table_card(ui, cx, page);
    }
    if update && !refreshing {
        characters::refresh_all(cx, &ctx, true);
    }
}

fn draw_setup(ui: &mut Ui, cx: &mut Shared, page: &mut ContractsPage) {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let characters: Vec<(u64, String)> = cx
        .session
        .characters()
        .iter()
        .map(|character| (character.id, character.name.clone()))
        .collect();
    let ticked: Vec<&str> = characters
        .iter()
        .filter(|(id, _)| page.pick.holds(*id))
        .map(|(_, name)| name.as_str())
        .collect();
    let name = match ticked.as_slice() {
        all if all.len() == characters.len() => "All characters".to_owned(),
        [one] => (*one).to_owned(),
        some => format!("{} characters", some.len()),
    };
    let amount = |of: fn(&Model) -> Option<Money>| {
        page.model
            .as_ref()
            .and_then(of)
            .map_or_else(|| fmt::MISSING.to_owned(), |sum| fmt::short(sum, sep))
    };
    let (on_contract, collateral) = (
        amount(|model| model.on_contract),
        amount(|model| model.collateral),
    );
    let entries: Vec<Entry<'_>> = characters
        .iter()
        .map(|(id, name)| Entry {
            id: *id,
            name,
            value: None,
        })
        .collect();
    let periods: Vec<(Period, &str)> = Period::ALL
        .into_iter()
        .map(|period| (period, period.label()))
        .collect();
    let (mut new_pick, mut new_period) = (None, None);
    setup_card(
        ui,
        &style,
        Setup {
            name: &name,
            from: None,
            numbers: &[
                plain("On contract", &on_contract),
                plain("Collateral", &collateral),
            ],
            button: None,
        },
        |ui| {
            new_pick = character_filter::character_filter(
                ui,
                &style,
                "contracts-characters",
                &page.pick,
                &entries,
                None,
            );
            new_period = one_of(
                ui,
                &style,
                "contracts-period",
                "Period",
                page.period.label(),
                &periods,
                &mut page.period_open,
                &mut page.period_rect,
                false,
                None,
            );
        },
    );
    if let Some(pick) = new_pick {
        save_setting(cx, CHARACTERS_SETTING, &pick.to_text());
        page.pick = pick;
    }
    if let Some(period) = new_period {
        save_setting(cx, PERIOD_SETTING, period.code());
        page.period = period;
    }
}

fn plain<'a>(label: &'a str, value: &'a str) -> Pair<'a> {
    Pair {
        label,
        value,
        tone: ValueTone::Plain,
    }
}

/// Draws the table card. Returns whether the empty page's Update was clicked.
fn draw_table_card(ui: &mut Ui, cx: &Shared, page: &mut ContractsPage) -> bool {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let mut update = false;
    let mut picked_view = None;
    let mut picked = None;
    let mut toggled = None;
    {
        let page = &*page;
        table_card(
            ui,
            &style,
            |ui| {
                let labels: Vec<String> = View::ALL
                    .into_iter()
                    .map(|view| match &page.model {
                        Some(model) => {
                            // The first count is every segment's.
                            let [every, ..] = model.listing(view).counts;
                            format!("{} {every}", view.label())
                        }
                        None => view.label().to_owned(),
                    })
                    .collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                let selected = View::ALL
                    .iter()
                    .position(|view| *view == page.view)
                    .unwrap_or(0);
                picked_view = view_tabs(ui, &style, &labels, selected)
                    .and_then(|index| View::ALL.get(index).copied());
            },
            |ui| {
                let Some(model) = &page.model else {
                    return;
                };
                let items: Vec<(&str, usize)> = Segment::ALL
                    .into_iter()
                    .zip(model.listing(page.view).counts)
                    .map(|(segment, count)| (segment.label(), count))
                    .collect();
                let selected = Segment::ALL
                    .iter()
                    .position(|segment| *segment == page.segment)
                    .unwrap_or(0);
                // Columns stands at the right end, whichever way the row is filled.
                let from_the_right = ui.layout().main_dir() == egui::Direction::RightToLeft;
                if from_the_right {
                    columns_button(ui, &style, page.view);
                }
                picked = controls::segments(ui, &style, &items, selected)
                    .and_then(|index| Segment::ALL.get(index).copied());
                if !from_the_right {
                    columns_button(ui, &style, page.view);
                }
            },
            |ui| {
                let Some(model) = &page.model else {
                    return;
                };
                let listing = model.listing(page.view);
                let none_kept = page
                    .held
                    .as_ref()
                    .is_some_and(|held| held.iter().all(|one| one.contracts.is_empty()));
                if none_kept {
                    update = notes::empty(ui, &style, "No contracts yet.", Some("Update"));
                } else if listing.counts == [0; 5] {
                    let none = match page.view {
                        View::Items => "No item contracts.",
                        View::Couriers => "No courier contracts.",
                    };
                    notes::empty(ui, &style, none, None);
                } else if listing.lines.is_empty() {
                    notes::empty(ui, &style, "Nothing in this period.", None);
                } else {
                    toggled = show_table(ui, cx, page, model, sep);
                }
            },
        );
    }
    let mut changed = false;
    if let Some(view) = picked_view
        && view != page.view
    {
        page.view = view;
        changed = true;
    }
    if let Some(segment) = picked {
        page.segment = segment;
    }
    if let Some(key) = toggled {
        if !page.open.remove(&key) {
            page.open.insert(key);
        }
        changed = true;
    }
    if changed {
        rebuild_rows(page, numbers::style(ui.ctx()).separators);
        ui.ctx().request_repaint();
    }
    update
}

/// The id of a view's table, under which its sort and its column choice are kept.
fn table_id(view: View) -> Id {
    match view {
        View::Items => Id::new("Contracts items"),
        View::Couriers => Id::new("Contracts couriers"),
    }
}

fn view_columns(view: View) -> Vec<Column> {
    match view {
        View::Items => item_columns(),
        View::Couriers => courier_columns(),
    }
}

fn columns_button(ui: &mut Ui, style: &Style, view: View) {
    crate::table::columns_button(ui, style, table_id(view), &view_columns(view), &[]);
}

/// What a table row stands for: a contract, or one of its items.
#[derive(Clone, Copy)]
enum Shown<'a> {
    Contract(&'a Line),
    Item(&'a Line, &'a Item),
}

fn item_key(line: u64, item: &Item) -> u64 {
    let mut hasher = DefaultHasher::new();
    (line, item.type_id, item.asked).hash(&mut hasher);
    hasher.finish()
}

fn text_cell(shown: &str) -> Cell {
    cell(shown, SortKey::Text(shown.to_lowercase()))
}

/// A cell that sorts by `value`; the page draws every cell itself.
fn number_cell(value: Option<i128>) -> Cell {
    cell("", value.map_or(SortKey::Missing, SortKey::Int))
}

/// A cell whose text is its shown words and whose key sorts it.
fn shown_cell(shown: String, key: SortKey) -> Cell {
    Cell {
        text: shown.clone(),
        lead: None,
        note: None,
        plain: shown,
        key,
    }
}

fn blank_cell() -> Cell {
    shown_cell(String::new(), SortKey::Missing)
}

fn more_text(more: usize) -> String {
    match more {
        1 => "+1 item".to_owned(),
        many => format!("+{many} items"),
    }
}

fn haul_text(volume: mop_core::volume::Volume, sep: Separators) -> String {
    format!("Haul {} m³", fmt::volume(volume, sep))
}

fn isk_only_text(isk: Money, sep: Separators) -> String {
    format!("{} ISK", fmt::short(isk, sep))
}

/// The words a side cell shows, or with `full` the side's full words for the receipt.
fn side_words(side: &Side, sep: Separators, full: bool) -> String {
    let isk_text = |isk: Money| {
        if full {
            format!("{} ISK", fmt::isk(isk, sep))
        } else {
            isk_only_text(isk, sep)
        }
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(item) = &side.item {
        parts.push(item.name.clone());
        if let Some(units) = side.note.units {
            parts.push(grouped_units(units, sep));
        }
        if let Some(more) = side.note.more {
            parts.push(more_text(more));
        }
        if let Some(isk) = side.isk {
            parts.push(format!("+ {}", isk_text(isk)));
        }
    } else if let Some(text) = &side.text {
        parts.push(text.clone());
        if let Some(isk) = side.isk {
            parts.push(format!("+ {}", isk_text(isk)));
        }
    } else if let Some(isk) = side.isk {
        parts.push(isk_text(isk));
    } else if let Some(haul) = side.haul {
        parts.push(haul_text(haul, sep));
    } else {
        parts.push("nothing".to_owned());
    }
    parts.join(" ")
}

fn side_cell(side: &Side, sep: Separators) -> Cell {
    let key = match side.isk {
        Some(isk) if isk > Money::ZERO => i128::from(isk.ten_thousandths())
            .checked_neg()
            .map_or(SortKey::Missing, SortKey::Int),
        _ => SortKey::Missing,
    };
    shown_cell(side_words(side, sep, false), key)
}

/// Whether an item is on the row character's give side.
fn item_is_given(line: &Line, item: &Item) -> bool {
    item.asked != line.issuer
}

fn item_column(line: &Line, item: &Item) -> &'static str {
    if item_is_given(line, item) {
        "give"
    } else {
        "get"
    }
}

/// The rows of the table, with the items of each open contract under it.
fn table_rows(model: &Model, open: &BTreeSet<u64>, sep: Separators) -> TableRows {
    let mut rows = Vec::with_capacity(model.items.lines.len());
    let mut shown = BTreeMap::new();
    for (at, line) in model.items.lines.iter().enumerate() {
        rows.push(Row {
            key: line.key,
            depth: 0,
            cells: vec![
                side_cell(&line.give, sep),
                side_cell(&line.get, sep),
                text_cell(line.role.label()),
                text_cell(line.state.label()),
                line.with
                    .as_deref()
                    .map_or_else(|| number_cell(None), text_cell),
                text_cell(&line.place.label),
                number_cell(line.left.map(i128::from)),
                text_cell(&line.character),
            ],
        });
        shown.insert(line.key, (at, None));
        if line.items.len() < 2 || !open.contains(&line.key) {
            continue;
        }
        for (index, item) in line.items.iter().enumerate() {
            let key = item_key(line.key, item);
            let units = grouped_units(item.units, sep);
            let item_cell = shown_cell(format!("{} {}", item.name, units), SortKey::Missing);
            let worth_cell = shown_cell(
                item.worth
                    .map_or_else(|| fmt::MISSING.to_owned(), |worth| fmt::short(worth, sep)),
                SortKey::Missing,
            );
            let cells = if item_is_given(line, item) {
                vec![
                    item_cell,
                    blank_cell(),
                    blank_cell(),
                    worth_cell,
                    blank_cell(),
                    blank_cell(),
                    blank_cell(),
                    blank_cell(),
                ]
            } else {
                vec![
                    blank_cell(),
                    item_cell,
                    blank_cell(),
                    worth_cell,
                    blank_cell(),
                    blank_cell(),
                    blank_cell(),
                    blank_cell(),
                ]
            };
            rows.push(Row {
                key,
                depth: 1,
                cells,
            });
            shown.insert(key, (at, Some(index)));
        }
    }
    TableRows { rows, shown }
}

fn item_columns() -> Vec<Column> {
    vec![
        column("give", "You give", ColumnKind::Text, GIVE_MIN),
        column("get", "You get", ColumnKind::Text, GET_WIDTH),
        column("type", "Type", ColumnKind::Text, TYPE_WIDTH),
        column("state", "State", ColumnKind::Text, STATE_WIDTH),
        column("with", "With", ColumnKind::Text, WITH_WIDTH),
        column("station", "Station", ColumnKind::Text, STATION_WIDTH),
        column("left", "Time left", ColumnKind::Number, LEFT_WIDTH),
        column("character", "Character", ColumnKind::Text, CHARACTER_WIDTH),
    ]
}

fn courier_columns() -> Vec<Column> {
    vec![
        column("from", "From", ColumnKind::Text, FROM_WIDTH),
        column("to", "To", ColumnKind::Text, TO_WIDTH),
        column("jumps", "Jumps", ColumnKind::Number, JUMPS_WIDTH),
        column("volume", "m³", ColumnKind::Number, VOLUME_WIDTH),
        column(
            "collateral",
            "Collateral",
            ColumnKind::Number,
            COLLATERAL_WIDTH,
        ),
        column("reward", "Reward", ColumnKind::Number, REWARD_WIDTH),
        column("per_jump", "ISK/jump", ColumnKind::Number, PER_JUMP_WIDTH),
        column("type", "Type", ColumnKind::Text, COURIER_TYPE_WIDTH),
        column("state", "State", ColumnKind::Text, STATE_WIDTH),
        column("with", "With", ColumnKind::Text, WITH_WIDTH),
        column("left", "Time left", ColumnKind::Number, LEFT_WIDTH),
        column("character", "Character", ColumnKind::Text, CHARACTER_WIDTH),
    ]
}

/// The words of a courier's number cell, and the number it sorts by.
fn courier_number(terms: &Courier, column: &str, sep: Separators) -> (String, Option<i128>) {
    let money = |amount: Option<Money>| {
        amount.map(|amount| {
            (
                fmt::short(amount, sep),
                i128::from(amount.ten_thousandths()),
            )
        })
    };
    let found = match column {
        "jumps" => terms
            .jumps()
            .map(|jumps| (jumps.to_string(), i128::from(jumps))),
        "volume" => terms.volume.map(|volume| {
            (
                fmt::volume(volume, sep),
                i128::from(volume.ten_thousandths()),
            )
        }),
        "reward" => money(terms.reward),
        "per_jump" => money(terms.per_jump),
        _ => None,
    };
    found.map_or_else(
        || (fmt::MISSING.to_owned(), None),
        |(words, number)| (words, Some(number)),
    )
}

/// The rows of the Couriers view.
fn courier_rows(model: &Model, sep: Separators) -> TableRows {
    let mut rows = Vec::with_capacity(model.couriers.lines.len());
    let mut shown = BTreeMap::new();
    for (at, line) in model.couriers.lines.iter().enumerate() {
        let Some(terms) = &line.courier else {
            continue;
        };
        let place = |place: &Place| {
            if place.label.is_empty() {
                number_cell(None)
            } else {
                text_cell(&place.label)
            }
        };
        let number = |column: &str| {
            let (words, number) = courier_number(terms, column, sep);
            shown_cell(words, number.map_or(SortKey::Missing, SortKey::Int))
        };
        let collateral = line.collateral.map_or_else(
            || shown_cell(fmt::MISSING.to_owned(), SortKey::Missing),
            |amount| {
                shown_cell(
                    fmt::short(amount, sep),
                    SortKey::Int(i128::from(amount.ten_thousandths())),
                )
            },
        );
        rows.push(Row {
            key: line.key,
            depth: 0,
            cells: vec![
                place(&line.place),
                place(&terms.to),
                number("jumps"),
                number("volume"),
                collateral,
                number("reward"),
                number("per_jump"),
                text_cell(line.role.label()),
                text_cell(line.state.label()),
                line.with
                    .as_deref()
                    .map_or_else(|| number_cell(None), text_cell),
                number_cell(line.left.map(i128::from)),
                text_cell(&line.character),
            ],
        });
        shown.insert(line.key, (at, None));
    }
    TableRows { rows, shown }
}

/// Draws the view's table and its footer. Returns the contract whose items the player opened or
/// closed.
fn show_table(
    ui: &mut Ui,
    cx: &Shared,
    page: &ContractsPage,
    model: &Model,
    sep: Separators,
) -> Option<u64> {
    let style = cx.style;
    let view = page.view;
    let columns = view_columns(view);
    let lines = &model.listing(view).lines;
    let rows = &page.table.rows;
    let shown = |key: u64| -> Option<Shown<'_>> {
        let (at, item) = page.table.shown.get(&key)?;
        let line = lines.get(*at)?;
        match item {
            None => Some(Shown::Contract(line)),
            Some(index) => line.items.get(*index).map(|item| Shown::Item(line, item)),
        }
    };
    let table_height = (ui.available_height() - (height::CARD_FOOTER + 1.0)).max(0.0);
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
    let arrow = Flag::new(None);
    let clicked = {
        let look = Look {
            style: &style,
            sep,
            row: row_height(cx.density),
            page,
        };
        let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            match shown(key) {
                Some(Shown::Contract(line)) => match &line.courier {
                    Some(terms) => look.courier(ui, line, terms, column),
                    None => {
                        if look.contract(ui, line, column) {
                            arrow.set(Some(key));
                        }
                    }
                },
                Some(Shown::Item(line, item)) => look.item(ui, line, item, column),
                None => return false,
            }
            true
        };
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                Table::new(table_id(view), &columns)
                    .own_arrows()
                    .fill()
                    .show_with(ui, &style, cx.density, rows, None, &mut draw)
            },
        )
        .inner
        .clicked
    };
    let texts: Vec<(&str, String)> = footer_sums(model, view)
        .into_iter()
        .map(|(label, sum)| (label, fmt::short(sum, sep)))
        .collect();
    let pairs: Vec<Pair<'_>> = texts.iter().map(|(label, sum)| plain(label, sum)).collect();
    frame::footer(ui, &style, &pairs, None);
    arrow
        .get()
        .or(clicked)
        .filter(|key| matches!(shown(*key), Some(Shown::Contract(line)) if line.items.len() > 1))
}

/// The sums under a view's table. Earned shows only when a courier was carried.
fn footer_sums(model: &Model, view: View) -> Vec<(&'static str, Money)> {
    match view {
        View::Items => vec![("Sold", model.sold), ("Bought", model.bought)],
        View::Couriers if model.earned == Money::ZERO => vec![("Paid", model.paid)],
        View::Couriers => vec![("Paid", model.paid), ("Earned", model.earned)],
    }
}

/// What every cell of the table is drawn with.
struct Look<'a> {
    style: &'a Style,
    sep: Separators,
    row: f32,
    page: &'a ContractsPage,
}

impl Look<'_> {
    /// Draws one cell of a contract. Returns whether its arrow was clicked.
    fn contract(&self, ui: &mut Ui, line: &Line, column: &'static str) -> bool {
        let style = self.style;
        let quiet = matches!(
            line.state,
            State::Finished
                | State::Cancelled
                | State::Rejected
                | State::Deleted
                | State::Reversed
                | State::Unlisted
        );
        match column {
            "give" => return self.side(ui, line, &line.give, column),
            "get" => return self.side(ui, line, &line.get, column),
            "station" => {
                let color = if quiet || line.state == State::Failed {
                    style.mute
                } else {
                    style.text
                };
                self.place(ui, &line.place, color);
            }
            _ => self.common(ui, line, column),
        }
        false
    }

    /// Draws a cell both views have.
    fn common(&self, ui: &mut Ui, line: &Line, column: &'static str) {
        let style = self.style;
        match column {
            "type" => {
                paint_cell(ui, line.role.label(), style.text, false);
            }
            "state" => {
                let color = match line.state {
                    State::Expired | State::Failed | State::Overdue => style.stale,
                    State::Finished
                    | State::Rejected
                    | State::Cancelled
                    | State::Deleted
                    | State::Reversed
                    | State::Unlisted => style.mute,
                    State::Open | State::Offered | State::UnderWay => style.text,
                };
                let response = paint_cell(ui, line.state.label(), color, false);
                if line.state == State::Unlisted {
                    response.on_hover_text("How it ended is not known");
                }
            }
            "with" => match &line.with {
                Some(name) => cut(ui, name, name, style.text),
                None => self.missing(ui),
            },
            "left" => match line.left {
                Some(left) => {
                    paint_cell(ui, &left_text(left), style.text, false);
                }
                None => self.missing(ui),
            },
            _ => cut(ui, &line.character, &line.character, style.text),
        }
    }

    /// Draws a place's short name, with its full name or why it has none on hover.
    fn place(&self, ui: &mut Ui, place: &Place, color: egui::Color32) {
        if place.label.is_empty() {
            self.missing(ui);
            return;
        }
        let (response, cut) = cut_cell(ui, &place.label, color);
        if !place.hover.is_empty() {
            response.on_hover_ui(|ui| {
                ui.spacing_mut().item_spacing.y = space::XS;
                for (index, text) in place.hover.iter().enumerate() {
                    let color = if index == 0 {
                        self.style.text
                    } else {
                        self.style.mute
                    };
                    ui.label(
                        egui::RichText::new(text)
                            .font(text::BODY.font())
                            .color(color),
                    );
                }
            });
        } else if cut {
            response.on_hover_text(&place.label);
        }
    }

    /// Draws one cell of a courier.
    fn courier(&self, ui: &mut Ui, line: &Line, terms: &Courier, column: &'static str) {
        let style = self.style;
        let base = if quiet_terms(line.state) {
            style.mute
        } else {
            style.text
        };
        match column {
            "from" | "to" => {
                let quiet = quiet_terms(line.state) || line.state == State::Finished;
                let color = if quiet { style.mute } else { style.text };
                let place = if column == "from" {
                    &line.place
                } else {
                    &terms.to
                };
                self.place(ui, place, color);
            }
            "jumps" | "per_jump" => {
                let (words, number) = courier_number(terms, column, self.sep);
                let color = if number.is_some() { base } else { style.mute };
                paint_cell(ui, &words, color, false);
                if column == "jumps" {
                    self.jumps_hover(ui, line, terms);
                } else {
                    self.per_jump_hover(ui, line, terms);
                }
            }
            "volume" | "collateral" | "reward" => {
                let words = if column == "collateral" {
                    line.collateral.map_or_else(
                        || fmt::MISSING.to_owned(),
                        |amount| fmt::short(amount, self.sep),
                    )
                } else {
                    courier_number(terms, column, self.sep).0
                };
                let color = if words == fmt::MISSING {
                    style.mute
                } else {
                    base
                };
                paint_cell(ui, &words, color, false);
                self.details(whole_cell(ui, line, column), line);
            }
            "type" => {
                self.common(ui, line, column);
                self.details(whole_cell(ui, line, column), line);
            }
            _ => self.common(ui, line, column),
        }
    }

    /// Both routes of a courier, on hover of its jumps.
    fn jumps_hover(&self, ui: &mut Ui, line: &Line, terms: &Courier) {
        let Some(route) = terms.route else {
            if terms.no_system {
                whole_cell(ui, line, "jumps").on_hover_text(NO_SYSTEM);
            }
            return;
        };
        let count =
            |jumps: Option<u32>| jumps.map_or_else(|| "none".to_owned(), |jumps| jumps.to_string());
        let (high, shortest) = (count(route.high), count(route.shortest));
        whole_cell(ui, line, "jumps").on_hover_ui(|ui| {
            notes::list(
                ui,
                self.style,
                &route_name(line, terms),
                &[("High security", &high), ("Shortest", &shortest)],
                "",
            );
        });
    }

    /// The reward and the jumps it was divided by, on hover of ISK per jump.
    fn per_jump_hover(&self, ui: &mut Ui, line: &Line, terms: &Courier) {
        let (Some(reward), Some(jumps), Some(per_jump)) =
            (terms.reward, terms.jumps(), terms.per_jump)
        else {
            return;
        };
        let isk = |amount: Money| format!("{} ISK", fmt::isk(amount, self.sep));
        let (reward, jumps, per_jump) = (isk(reward), jumps.to_string(), isk(per_jump));
        whole_cell(ui, line, "per_jump").on_hover_ui(|ui| {
            notes::list(
                ui,
                self.style,
                &route_name(line, terms),
                &[
                    ("Reward", &reward),
                    ("Jumps", &jumps),
                    ("Per jump", &per_jump),
                ],
                "",
            );
        });
    }

    /// Draws one side of a contract, with its details on hover. Returns whether its arrow was clicked.
    fn side(&self, ui: &mut Ui, line: &Line, side: &Side, column: &'static str) -> bool {
        ui.spacing_mut().item_spacing.x = 0.0;
        let base = if quiet_terms(line.state) {
            self.style.mute
        } else {
            self.style.text
        };
        let mut clicked = false;
        if column == "give" {
            let foldable = line.items.len() > 1;
            let sense = if foldable {
                Sense::click()
            } else {
                Sense::hover()
            };
            let (rect, arrow) = ui.allocate_exact_size(vec2(ARROW, self.row), sense);
            if foldable {
                let folded = !self.page.open.contains(&line.key);
                crate::table::fold_mark(ui, rect, folded, self.style.mute);
                arrow.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::CollapsingHeader,
                        ui.is_enabled(),
                        !folded,
                        format!("Items of {}", line.name),
                    )
                });
            }
            ui.add_space(space::XS);
            clicked = arrow.clicked();
        }
        self.side_content(ui, side, base);
        let response = ui.interact(
            ui.max_rect(),
            ui.id().with(("contract-side", line.key, column)),
            Sense::hover(),
        );
        self.details(response, line);
        clicked
    }

    /// Draws a side's item, text, ISK, haul or `nothing`.
    fn side_content(&self, ui: &mut Ui, side: &Side, base: egui::Color32) {
        if let Some(item) = &side.item {
            crate::table::cell_icon(ui, self.row, item.type_id);
            let mut trailing: Vec<String> = Vec::new();
            if let Some(units) = side.note.units {
                trailing.push(grouped_units(units, self.sep));
            }
            if let Some(more) = side.note.more {
                trailing.push(more_text(more));
            }
            if let Some(isk) = side.isk {
                trailing.push(format!("+ {}", isk_only_text(isk, self.sep)));
            }
            self.main_and_note(ui, &item.name, base, &trailing);
        } else if let Some(text) = &side.text {
            let mut trailing: Vec<String> = Vec::new();
            if let Some(isk) = side.isk {
                trailing.push(format!("+ {}", isk_only_text(isk, self.sep)));
            }
            self.main_and_note(ui, text, base, &trailing);
        } else if let Some(isk) = side.isk {
            paint_cell(ui, &isk_only_text(isk, self.sep), base, false);
        } else if let Some(haul) = side.haul {
            paint_cell(ui, &haul_text(haul, self.sep), base, false);
        } else {
            paint_cell(ui, "nothing", self.style.mute, false);
        }
    }

    /// Draws a name cut to the room left by its grey note, then the note.
    fn main_and_note(&self, ui: &mut Ui, main: &str, base: egui::Color32, trailing: &[String]) {
        let gap = space::XS;
        let font = text::BODY.font();
        let trailing_width: f32 = trailing
            .iter()
            .map(|text| {
                ui.painter()
                    .layout_no_wrap(text.clone(), font.clone(), self.style.mute)
                    .size()
                    .x
                    + gap
            })
            .sum();
        let room = (ui.available_width() - trailing_width).max(0.0);
        ui.scope(|ui| {
            ui.set_max_width(room);
            drop(cut_cell(ui, main, base));
        });
        for text in trailing {
            ui.add_space(gap);
            paint_cell(ui, text, self.style.mute, false);
        }
    }

    /// The hover of a contract: its amounts, its goods' worth, its dates and its net worth.
    fn details(&self, response: Response, line: &Line) {
        response.on_hover_ui(|ui| {
            let isk = |amount: Money| fmt::isk(amount, self.sep);
            let mut lines: Vec<(String, String)> = Vec::new();
            lines.push((
                "You give".to_owned(),
                side_words(&line.give, self.sep, true),
            ));
            lines.push(("You get".to_owned(), side_words(&line.get, self.sep, true)));
            if let Some(buyout) = line.buyout {
                lines.push(("Buyout".to_owned(), isk(buyout)));
            }
            if let Some(collateral) = line.collateral {
                lines.push(("Collateral".to_owned(), isk(collateral)));
            }
            if !line.items.is_empty() && !self.page.price_label.is_empty() {
                let worth = line.items.iter().try_fold(Money::ZERO, |sum, item| {
                    item.worth.and_then(|worth| sum.checked_add(worth))
                });
                lines.push((
                    format!("Items at {}", self.page.price_label),
                    worth.map_or_else(|| fmt::MISSING.to_owned(), isk),
                ));
            }
            lines.push(("Issued".to_owned(), utc_text(line.issued)));
            // How an unlisted contract ended, and when, is not known.
            lines.push(match line.ended.filter(|_| line.state != State::Unlisted) {
                Some(ended) => ("Ended".to_owned(), utc_text(ended)),
                None => ("Expires".to_owned(), utc_text(line.expires)),
            });
            if let Some(title) = &line.title {
                lines.push(("Title".to_owned(), title.clone()));
            }
            if line.for_corporation {
                lines.push(("Made for".to_owned(), "Corporation".to_owned()));
            }
            let lines: Vec<(&str, &str)> = lines
                .iter()
                .map(|(label, value)| (label.as_str(), value.as_str()))
                .collect();
            let source = self.page.published_at.map_or_else(
                || "No prices yet".to_owned(),
                |at| format!("Prices from {}", utc_text(at)),
            );
            notes::receipt(
                ui,
                self.style,
                &notes::Receipt {
                    title: &line.name,
                    subtitle: Some(line.role.label()),
                    lines: &lines,
                    total: ("Net worth", &isk(line.counted)),
                    source: &source,
                },
            );
        });
    }

    /// Draws one cell of an item under its contract.
    fn item(&self, ui: &mut Ui, line: &Line, item: &Item, column: &'static str) {
        if column == item_column(line, item) {
            ui.spacing_mut().item_spacing.x = 0.0;
            let base = if quiet_terms(line.state) {
                self.style.mute
            } else {
                self.style.text
            };
            let indent = if item_is_given(line, item) {
                ARROW + ARROW + space::XS
            } else {
                ARROW
            };
            ui.add_space(indent);
            crate::table::cell_icon(ui, self.row, item.type_id);
            let note = grouped_units(item.units, self.sep);
            let gap = space::XS;
            let note_width = ui
                .painter()
                .layout_no_wrap(note.clone(), text::BODY.font(), self.style.mute)
                .size()
                .x
                + gap;
            let room = (ui.available_width() - note_width).max(0.0);
            let (response, cut) = ui
                .scope(|ui| {
                    ui.set_max_width(room);
                    cut_cell(ui, &item.name, base)
                })
                .inner;
            if cut {
                response.on_hover_text(&item.name);
            }
            ui.add_space(gap);
            paint_cell(ui, &note, self.style.mute, false);
        } else if column == "state" {
            match item.worth {
                Some(worth) => {
                    paint_cell(ui, &fmt::short(worth, self.sep), self.style.mute, false)
                        .on_hover_text(fmt::isk(worth, self.sep));
                }
                None => self.missing(ui),
            }
        }
    }

    fn missing(&self, ui: &mut Ui) {
        paint_cell(ui, fmt::MISSING, self.style.mute, false);
    }
}

/// The hover area of a cell.
fn whole_cell(ui: &mut Ui, line: &Line, column: &'static str) -> Response {
    ui.interact(
        ui.max_rect(),
        ui.id().with(("contract-cell", line.key, column)),
        Sense::hover(),
    )
}

/// A courier's two places, as the title of its hovers.
fn route_name(line: &Line, terms: &Courier) -> String {
    format!("{} to {}", line.place.label, terms.to.label)
}

/// Whether a contract's ended state mutes both sides.
fn quiet_terms(state: State) -> bool {
    matches!(
        state,
        State::Failed
            | State::Rejected
            | State::Cancelled
            | State::Deleted
            | State::Reversed
            | State::Unlisted
    )
}

/// Draws text cut to its cell, with `full` on hover when it was cut.
fn cut(ui: &mut Ui, shown: &str, full: &str, color: egui::Color32) {
    let (response, cut) = cut_cell(ui, shown, color);
    if cut {
        response.on_hover_text(full);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::{ContractsPage, PlaceSystems, Stars};

    #[test]
    fn a_place_system_is_looked_up_once_while_the_structures_and_data_stay_the_same() {
        let mut systems = PlaceSystems::default();
        systems.prepare(1, true);
        let lookups = Cell::new(0);
        let look_up = || {
            lookups.set(lookups.get() + 1);
            Some(100)
        };
        for _ in 0..3 {
            assert_eq!(systems.get(1, look_up), Some(100));
        }
        assert_eq!(lookups.get(), 1);
        let missing = Cell::new(0);
        for _ in 0..2 {
            let none = || {
                missing.set(missing.get() + 1);
                None
            };
            assert_eq!(systems.get(2, none), None);
        }
        assert_eq!(missing.get(), 1);
        systems.prepare(1, true);
        assert_eq!(systems.get(1, look_up), Some(100));
        assert_eq!(lookups.get(), 1);
        systems.prepare(2, true);
        assert_eq!(systems.get(1, look_up), Some(100));
        assert_eq!(lookups.get(), 2);
        systems.prepare(2, false);
        assert_eq!(systems.get(1, look_up), Some(100));
        assert_eq!(lookups.get(), 3);
    }

    #[test]
    fn new_game_data_looks_a_place_without_a_system_up_again() {
        let mut page = ContractsPage::default();
        page.place_systems.prepare(1, true);
        assert_eq!(page.place_systems.get(2, || None), None);
        page.game_data_changed();
        page.place_systems.prepare(1, true);
        assert_eq!(page.place_systems.get(2, || Some(100)), Some(100));
    }

    #[test]
    fn new_game_data_reads_the_names_and_the_star_map_again() {
        let mut page = ContractsPage {
            read_key: Some(Vec::new()),
            star: Stars::Failed,
            ..ContractsPage::default()
        };
        page.game_data_changed();
        assert!(page.read_key.is_none());
        assert!(matches!(page.star, Stars::NotAsked));
    }
}
