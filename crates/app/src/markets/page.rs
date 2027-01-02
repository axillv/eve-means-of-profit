//! The Markets page: hub tabs, the setup card and the table card.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use egui::{Context, Id, Ui};
use mop_core::stock::CharacterId;
use mop_esi::characters::Login;
use mop_store::FeeSettings;
use mop_store::hubs::{BuyStyle, Hub, PriceMode};
use mop_store::plans::SellMode;
use mop_store::trade_routes::{DEFAULT_FROM_STATION, DEFAULT_TO_STATION};

use crate::Shared;
use crate::build::state::type_name;
use crate::kit::cards::{Setup, setup_card, table_card};
use crate::kit::controls::{self, ChipState, choices_last_off};
use crate::kit::frame::{self, Header};
use crate::kit::notes;
use crate::kit::presets::{Choice, PresetEvent, Presets, preset_chip};
use crate::kit::tabs::{Tab, TabClick, object_tabs, view_tabs};
use crate::status::Notice;
use crate::theme::{Style, space};

use super::books::{self, Period};
use super::data::{NOT_SAVED, PageData, PageHub, Quarter};
use super::explore_view;
use super::footer;
use super::freight;
use super::freight_chip;
use super::history_import;
use super::hub_card::{self, Action, Card, CharacterShare};
use super::hub_settings::{HubSettings, Outcome};
use super::hub_update;
use super::inputs::{self, PageInputs, Places};
use super::place::{PlaceSearch, place_chip};
use super::restock_view;
use super::settings_store;
use super::{header_age, region_name, short_station};

/// The egui temporary memory key of the page.
const PAGE_KEY: &str = "markets page";
/// The setting the picked period is saved under, as its days.
const PERIOD_KEY: &str = "markets.period";
/// The start of the notice one failed page load leaves.
const LOAD_ERROR: &str = "Could not load the Markets page:";
/// Ten-thousandths of a m³ in one whole m³.
const TEN_THOUSANDTHS_PER_M3: i64 = 10_000;

fn is_saved_load_error(text: &str) -> bool {
    text.starts_with("Could not read the saved market data")
        || text.starts_with("Could not load the saved market data")
}

/// Which table the page shows for the hub or pair on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    /// The saved hub's restock list.
    Restock,
    /// The explore table.
    Explore,
}

/// A route change clicked during a frame, applied once the cards are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteAction {
    /// Open one saved hub.
    Saved(i64),
    /// Open the last unsaved pair used this run.
    AnyPair,
    /// Open this unsaved pair.
    Pair { from_station: i64, to_station: i64 },
}

/// Which load put the error line on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorKind {
    /// The page snapshot failed to load.
    PageLoad,
    /// The saved books of the route failed to load.
    SavedBooks,
    /// The hub list failed to be read.
    Hubs,
}

/// Where the page is in reading and selecting the saved hubs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HubInit {
    /// Read the hubs on this frame; choose the first hub or Any pair.
    Pending,
    /// The first read failed; show its error until Retry.
    FailedInitial,
    /// The hubs are loaded and the page shows them.
    Running,
    /// Retry was clicked while showing data; read the hubs again.
    RetryRunning,
    /// A retry failed while showing data; keep the data and error until Retry.
    RetryFailed,
}

/// The store and session state the page's snapshot was last loaded from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LoadedState {
    store_revision: u64,
    session_stock: u64,
    character_revisions: Vec<(u64, u64)>,
}

/// Everything the page keeps between frames in egui temporary memory.
struct Page {
    data: PageData,
    settings: HubSettings,
    view: View,
    from_search: PlaceSearch,
    to_search: PlaceSearch,
    inputs: PageInputs,
    built_revision: Option<u64>,
    built_fees: FeeSettings,
    builds: u64,
    loaded_state: Option<LoadedState>,
    loaded_route: Option<(i64, i64)>,
    last_pair: (i64, i64),
    to_region: u32,
    region_dirty: bool,
    error: Option<String>,
    error_kind: Option<ErrorKind>,
    hubs: HubInit,
    /// The saved order book age limit in minutes.
    book_limit_min: i64,
    /// The saved price file age limit in minutes.
    price_limit_min: i64,
    /// The store revision the saved limits were last read at, `None` before the first read.
    /// The days the destination region keeps, and whether its last 90 are held.
    kept_days: i64,
    quarter_held: bool,
    /// The range held of that region, and the one the saved history was last read again for.
    held: Option<(i64, i64)>,
    reloaded_for: Option<(i64, i64)>,
    limit_revision: Option<(u64, u32)>,
    /// The Freight chip's open menu and its cached amounts.
    freight_menu: freight_chip::Menu,
    /// The rows the table footer drew this frame, for the menu's amounts.
    shown_rows: Vec<footer::Shown>,
    /// The Restock rows last drawn, for the settings window's Freight preview.
    preview_rows: Vec<footer::Shown>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The store revision and session data the page's snapshot depends on.
fn loaded_state(cx: &Shared) -> LoadedState {
    LoadedState {
        store_revision: cx.store.revision(),
        session_stock: cx.session.stock_revision(),
        character_revisions: cx
            .session
            .characters()
            .iter()
            .map(|character| (character.id, cx.session.revision(character.id)))
            .collect(),
    }
}

fn page_handle(ctx: &Context) -> Arc<Mutex<Page>> {
    if let Some(held) = ctx.data(|data| data.get_temp::<Arc<Mutex<Page>>>(Id::new(PAGE_KEY))) {
        return held;
    }
    let defaults = crate::setup::market_data::MarketData::default();
    let page = Page {
        data: PageData::default(),
        settings: HubSettings::default(),
        view: View::Explore,
        from_search: PlaceSearch::default(),
        to_search: PlaceSearch::default(),
        inputs: PageInputs::default(),
        built_revision: None,
        built_fees: FeeSettings::default(),
        builds: 0,
        loaded_state: None,
        loaded_route: None,
        last_pair: (DEFAULT_FROM_STATION, DEFAULT_TO_STATION),
        to_region: 0,
        region_dirty: true,
        error: None,
        error_kind: None,
        hubs: HubInit::Pending,
        book_limit_min: defaults.book_limit_min,
        price_limit_min: defaults.price_limit_min,
        kept_days: 0,
        quarter_held: false,
        held: None,
        reloaded_for: None,
        limit_revision: None,
        freight_menu: freight_chip::Menu::default(),
        shown_rows: Vec::new(),
        preview_rows: Vec::new(),
    };
    let held = Arc::new(Mutex::new(page));
    ctx.data_mut(|data| data.insert_temp(Id::new(PAGE_KEY), Arc::clone(&held)));
    held
}

/// Reads the saved hubs and chooses the first saved hub on Restock, or Any pair on Explore.
fn initialize_hubs(cx: &mut Shared, page: &mut Page) -> Result<(), ()> {
    let first_start = matches!(page.hubs, HubInit::Pending);
    match cx.store.hubs() {
        Ok(hubs) => {
            page.data.hubs.clone_from(&hubs);
            page.data.invalidate();
            if let Some(first) = hubs.first() {
                page.data.select_saved(first.id);
                page.data.hub = Some(first.clone());
                if first_start {
                    page.view = View::Restock;
                }
            } else {
                page.data.hub = None;
                page.data.select_pair(page.last_pair.0, page.last_pair.1);
                page.view = View::Explore;
            }
            page.loaded_route = None;
            page.region_dirty = true;
            if page.error_kind == Some(ErrorKind::Hubs) {
                page.error = None;
                page.error_kind = None;
            }
            Ok(())
        }
        Err(error) => {
            let text = format!("Could not load the Markets page: {error}");
            page.error = Some(text.clone());
            page.error_kind = Some(ErrorKind::Hubs);
            cx.notices.push(Notice::error(text));
            page.data.clear_hub();
            Err(())
        }
    }
}

/// Draws the header and the hub-list error line before any hub could be read.
fn draw_init_error(ui: &mut Ui, cx: &mut Shared, page: &mut Page) {
    let style = cx.style;
    ui.vertical(|ui| {
        frame::page_header(
            ui,
            &style,
            Header {
                title: "Markets",
                age: Some("Not updated yet"),
                age_stale: false,
                age_hover: None,
                action: None,
            },
            |_ui| {},
        );
        if let Some(text) = page.error.clone()
            && notes::error_line(ui, &style, &text)
        {
            page.hubs = HubInit::Pending;
        }
    });
}

/// Draws the Markets page: header with hub tabs, the setup card and the table card.
#[expect(
    clippy::too_many_lines,
    reason = "one page frame: hub tick, reload when the store or session changed, errors, inputs and draw"
)]
pub fn show(ui: &mut Ui, cx: &mut Shared) {
    let ctx = ui.ctx().clone();
    let held = page_handle(&ctx);
    let mut guard = lock(&held);
    let page = &mut *guard;

    match page.hubs {
        HubInit::Pending => match initialize_hubs(cx, page) {
            Ok(()) => page.hubs = HubInit::Running,
            Err(()) => {
                page.hubs = HubInit::FailedInitial;
                draw_init_error(ui, cx, page);
                return;
            }
        },
        HubInit::RetryRunning => match initialize_hubs(cx, page) {
            Ok(()) => page.hubs = HubInit::Running,
            Err(()) => page.hubs = HubInit::RetryFailed,
        },
        HubInit::FailedInitial => {
            draw_init_error(ui, cx, page);
            return;
        }
        HubInit::Running | HubInit::RetryFailed => {}
    }

    let tick_revision = page.data.revision();
    hub_update::show(cx, &ctx, &mut page.data);
    if page.data.revision() != tick_revision {
        page.region_dirty = true;
    }
    if page.region_dirty {
        page.to_region = hub_update::to_region(cx, &page.data).unwrap_or(0);
        page.region_dirty = false;
    }

    let state = loaded_state(cx);
    if page.loaded_state.as_ref() != Some(&state) {
        page.data.invalidate();
    }

    let notice_start = cx.notices.len();
    let revision_before = page.data.revision();
    let all: Vec<u64> = cx
        .session
        .characters()
        .iter()
        .map(|character| character.id)
        .collect();
    let now = (cx.clock)();
    page.data
        .ensure(&mut cx.store, &all, page.to_region, now, &mut cx.notices);
    refresh_limits(cx, page);
    page.loaded_state = Some(loaded_state(cx));
    let failed = cx
        .notices
        .iter()
        .skip(notice_start)
        .rev()
        .find(|notice| notice.text.starts_with(LOAD_ERROR))
        .map(|notice| notice.text.clone());
    if let Some(text) = failed {
        page.error = Some(text);
        page.error_kind = Some(ErrorKind::PageLoad);
        page.loaded_route = None;
    } else if page.error_kind == Some(ErrorKind::PageLoad)
        && page.data.revision() != revision_before
    {
        page.error = None;
        page.error_kind = None;
    }

    if page.error_kind != Some(ErrorKind::PageLoad)
        && let Some(route) = route_stations(&page.data)
        && page.loaded_route != Some(route)
    {
        let saved_start = cx.notices.len();
        hub_update::load_saved(cx, &mut page.data);
        page.loaded_route = Some(route);
        if let Some(text) = cx
            .notices
            .iter()
            .skip(saved_start)
            .find(|notice| is_saved_load_error(&notice.text))
            .map(|notice| notice.text.clone())
        {
            page.error = Some(text);
            page.error_kind = Some(ErrorKind::SavedBooks);
        } else if page.error_kind == Some(ErrorKind::SavedBooks) {
            page.error = None;
            page.error_kind = None;
        }
    }

    refresh_quarter(page, history_import::running(&ctx));
    let revision = page.data.revision();
    if page.built_revision != Some(revision) {
        let fees = match cx.store.fee_settings() {
            Ok(fees) => fees,
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Could not read the fee settings: {error}"
                )));
                page.built_fees
            }
        };
        let (from_station, to_station) =
            route_stations(&page.data).unwrap_or((DEFAULT_FROM_STATION, DEFAULT_TO_STATION));
        let (seller, covered) = match &page.data.hub {
            Some(hub) => (
                hub.seller,
                page.data
                    .characters
                    .iter()
                    .filter_map(|id| i64::try_from(*id).ok())
                    .collect::<BTreeSet<CharacterId>>(),
            ),
            None => (None, BTreeSet::new()),
        };
        let logged_in: Vec<(u64, String)> = cx
            .session
            .characters()
            .iter()
            .map(|character| (character.id, character.name.clone()))
            .collect();
        let profile = match inputs::resolve_profile(
            &mut cx.store,
            cx.sde.as_ref(),
            from_station,
            to_station,
            seller,
            &covered,
            &logged_in,
            fees,
        ) {
            Ok(profile) => profile,
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Could not read the fee settings: {error}"
                )));
                inputs::FeeProfile::from_settings(fees)
            }
        };
        let inputs = build_inputs(cx, &mut page.data, &profile);
        page.inputs = inputs;
        page.built_fees = fees;
        page.built_revision = Some(revision);
        // A build count cannot reach the top of u64 in the life of a window, so this cannot saturate.
        page.builds = page.builds.saturating_add(1);
    }

    draw(ui, cx, page);
}

/// The route's two station ids, when the page knows both.
fn route_stations(data: &PageData) -> Option<(i64, i64)> {
    match data.active {
        PageHub::Saved(id) => data
            .hub
            .as_ref()
            .filter(|hub| hub.id == id)
            .map(|hub| (hub.from_station, hub.to_station)),
        PageHub::Any {
            from_station,
            to_station,
        } => Some((from_station, to_station)),
    }
}

/// The saved hub the page is on, when it is loaded.
fn active_hub(data: &PageData) -> Option<Hub> {
    let PageHub::Saved(id) = data.active else {
        return None;
    };
    data.hub.as_ref().filter(|hub| hub.id == id).cloned()
}

/// Works out the view inputs from the loaded page data once per revision.
fn build_inputs(cx: &mut Shared, data: &mut PageData, fees: &inputs::FeeProfile) -> PageInputs {
    let (from_station, to_station) =
        route_stations(data).unwrap_or((DEFAULT_FROM_STATION, DEFAULT_TO_STATION));
    let from_full = cx.session.place_label(from_station, cx.sde.as_ref());
    let to_full = cx.session.place_label(to_station, cx.sde.as_ref());
    let places = Places {
        from: short_station(&from_full),
        to: short_station(&to_full),
        region: region_name(cx, to_station),
    };
    let freight = freight::for_page(
        data,
        &mut cx.store,
        cx.sde.as_ref(),
        &cx.session,
        from_station,
        to_station,
    );
    let characters: Vec<(u64, String)> = cx
        .session
        .characters()
        .iter()
        .map(|character| (character.id, character.name.clone()))
        .collect();
    let sde = cx.sde.as_ref();
    let name_notices = std::cell::RefCell::new(Vec::new());
    let inputs = inputs::build_with_profile(
        data,
        fees,
        &places,
        |type_id| type_name(type_id, sde, &mut name_notices.borrow_mut()),
        &characters,
        &freight,
    );
    cx.notices.extend(name_notices.into_inner());
    inputs
}

/// Reads the saved age limits when the store changed, so a Settings edit shows on the next
/// Markets frame without reading the settings every frame.
fn refresh_limits(cx: &mut Shared, page: &mut Page) {
    let revision = cx.store.revision();
    if page.limit_revision == Some((revision, page.to_region)) {
        return;
    }
    let limits = crate::setup::market_data::load(&mut cx.store, &mut cx.notices);
    page.book_limit_min = limits.book_limit_min;
    page.price_limit_min = limits.price_limit_min;
    page.data.picked_period = match cx.store.setting(PERIOD_KEY) {
        Ok(text) => Period::ALL
            .into_iter()
            .find(|period| text.as_deref() == Some(period.days().to_string().as_str()))
            .unwrap_or_default(),
        Err(_) => page.data.picked_period,
    };
    page.kept_days = if limits.periods.all_regions {
        limits.periods.every_region()
    } else {
        limits.periods.of(page.to_region)
    };
    page.held = history_import::held_days(cx, page.to_region);
    page.quarter_held = page
        .held
        .is_some_and(|held| books::quarter_is_held(held, (cx.clock)().div_euclid(86_400)));
    page.limit_revision = Some((cx.store.revision(), page.to_region));
}

/// Decides whether the 90-day figures may show, and reads the saved history again once the days
/// they need have arrived.
fn refresh_quarter(page: &mut Page, downloading: bool) {
    let before = page.data.period();
    let quarter = page.data.quarter;
    let shown_held = page.data.details.values().any(|detail| detail.quarter_held);
    page.data.quarter = if page.kept_days < Period::Quarter.days() {
        Quarter::Kept(page.kept_days)
    } else if shown_held {
        Quarter::Ready
    } else if page.quarter_held {
        Quarter::Old
    } else {
        Quarter::Missing
    };
    // Read once for each range held, after the download, so a day that arrives later still counts.
    if page.data.quarter == Quarter::Old
        && !downloading
        && !page.data.details.is_empty()
        && page.reloaded_for != page.held
    {
        page.reloaded_for = page.held;
        page.loaded_route = None;
    }
    if page.data.period() != before || page.data.quarter != quarter {
        page.data.touch();
    }
}

/// What the header says about the data's age: its words, whether either saved limit is passed,
/// and the hover lines naming what is old.
#[derive(Debug, PartialEq, Eq)]
struct Age {
    words: String,
    stale: bool,
    hover: Option<String>,
}

/// The header's age words, stale colour and hover lines. The words count from the oldest order
/// book on screen that the last update did fetch, or from the price file when there are no books; either can mark the age stale.
fn age_text(cx: &Shared, data: &PageData, book_limit_min: i64, price_limit_min: i64) -> Age {
    let kept = hub_update::kept_items(cx, data);
    let book_at = data
        .books
        .iter()
        .filter(|book| !kept.contains(&book.type_id))
        .map(|book| book.fetched_at)
        .min()
        .or_else(|| data.books.iter().map(|book| book.fetched_at).min());
    let price_at = hub_update::prices_at(cx, data);
    let Some(source_at) = book_at.or(price_at) else {
        return Age {
            words: "Not updated yet".to_owned(),
            stale: false,
            hover: None,
        };
    };
    let now = (cx.clock)();
    // Saturating is meant: a saved time after now (clock skew) reads as just now.
    let book_age = book_at.map(|at| now.saturating_sub(at));
    let price_age = price_at.map(|at| now.saturating_sub(at));
    // The saved limits are at most 1,440 minutes, so these cannot saturate.
    let book_limit = book_limit_min.saturating_mul(60);
    let price_limit = price_limit_min.saturating_mul(60);
    let book_stale = book_age.is_some_and(|age| age > book_limit);
    let price_stale = price_age.is_some_and(|age| age > price_limit);
    let source_age = now.saturating_sub(source_at);
    let source_limit = if book_at.is_some() {
        book_limit
    } else {
        price_limit
    };
    let (age_words, _) = header_age(source_age, source_limit);
    let ago = age_words
        .strip_suffix(" old")
        .map_or_else(|| age_words.clone(), |stem| format!("{stem} ago"));
    let mut hover_lines = Vec::new();
    if price_stale && let Some(age) = price_age {
        hover_lines.push(format!("Prices {}", header_age(age, price_limit).0));
    }
    if book_stale && let Some(age) = book_age {
        hover_lines.push(format!("Order books {}", header_age(age, book_limit).0));
    }
    let hover = (!hover_lines.is_empty()).then(|| hover_lines.join("\n"));
    Age {
        words: format!("Updated {ago}"),
        stale: book_stale || price_stale,
        hover,
    }
}

/// The first covered character that has a login.
fn character_id(cx: &Shared, data: &PageData) -> Option<u64> {
    data.characters.iter().copied().find(|id| {
        cx.session
            .characters()
            .iter()
            .any(|character| character.id == *id && character.login == Login::Ok)
    })
}

fn open_presets_editor(ctx: &Context) {
    crate::setup::request_markets_section(ctx);
    crate::empty::request(ctx, crate::rail::Page::Setup);
}

fn save_hub_change(cx: &mut Shared, page: &mut Page, hub: &Hub) {
    match cx.store.save_hub(hub) {
        Ok(()) => {
            page.data.invalidate();
            page.region_dirty = true;
        }
        Err(error) => cx
            .notices
            .push(Notice::error(format!("Could not save the hub: {error}"))),
    }
}

/// A preset choice as a cargo volume, or `None` when it is out of range.
fn cargo_volume(presets: &Presets, choice: Choice) -> Option<mop_core::volume::Volume> {
    let whole = match choice {
        Choice::Preset(index) => presets.list.get(index).map(|preset| preset.value),
        Choice::Other(value) => Some(value),
    }?;
    whole
        .checked_mul(TEN_THOUSANDTHS_PER_M3)
        .map(mop_core::volume::Volume::from_ten_thousandths)
}

/// Applies only what the preset chip changed: it can append a saved preset and change the
/// default, while the freshly loaded list and choice stay otherwise.
fn apply_presets_change(fresh: &mut Presets, before: &Presets, after: &Presets) {
    let appended = after.list.len() >= before.list.len()
        && after
            .list
            .iter()
            .zip(&before.list)
            .all(|(new, old)| new.name == old.name && new.value == old.value);
    if appended {
        for preset in after.list.iter().skip(before.list.len()) {
            if !fresh
                .list
                .iter()
                .any(|held| held.name == preset.name && held.value == preset.value)
            {
                fresh.add(&preset.name, preset.value);
            }
        }
    } else {
        fresh.list.clone_from(&after.list);
    }
    if after.default != before.default {
        fresh.default = after.default;
    }
}

/// A local choice's value in a freshly loaded preset list, matching by value rather than index.
fn fresh_choice(fresh: &Presets, local: &Presets, choice: Choice) -> Choice {
    match choice {
        Choice::Other(value) => Choice::Other(value),
        Choice::Preset(index) => local.list.get(index).map_or(Choice::Other(0), |preset| {
            settings_store::choice(fresh, preset.value)
        }),
    }
}

fn select_saved(cx: &mut Shared, page: &mut Page, id: i64) {
    page.data.select_saved(id);
    page.loaded_route = None;
    page.settings.close();
    page.region_dirty = true;
    page.to_region = hub_update::to_region(cx, &page.data).unwrap_or(page.to_region);
}

fn select_any_pair(cx: &mut Shared, page: &mut Page) {
    let (from_station, to_station) = page.last_pair;
    page.data.select_pair(from_station, to_station);
    page.loaded_route = None;
    page.view = View::Explore;
    page.settings.close();
    page.region_dirty = true;
    page.to_region = hub_update::to_region(cx, &page.data).unwrap_or(page.to_region);
}

fn select_pair(cx: &mut Shared, page: &mut Page, from_station: i64, to_station: i64) {
    page.data.select_pair(from_station, to_station);
    page.last_pair = (from_station, to_station);
    page.loaded_route = None;
    page.view = View::Explore;
    page.region_dirty = true;
    page.to_region = hub_update::to_region(cx, &page.data).unwrap_or(page.to_region);
}

fn apply_route_action(cx: &mut Shared, page: &mut Page, action: RouteAction) {
    match action {
        RouteAction::Saved(id) => select_saved(cx, page, id),
        RouteAction::AnyPair => select_any_pair(cx, page),
        RouteAction::Pair {
            from_station,
            to_station,
        } => select_pair(cx, page, from_station, to_station),
    }
}

fn apply_settings_outcome(cx: &mut Shared, page: &mut Page, outcome: Outcome) {
    match outcome {
        Outcome::None => {}
        Outcome::Saved(id) => {
            let hubs = match cx.store.hubs() {
                Ok(hubs) => hubs,
                Err(error) => {
                    let text = format!("Could not load the Markets page: {error}");
                    page.error = Some(text.clone());
                    page.error_kind = Some(ErrorKind::Hubs);
                    cx.notices.push(Notice::error(text));
                    return;
                }
            };
            page.data.hubs = hubs;
            if let Some(hub) = page.data.hubs.iter().find(|hub| hub.id == id) {
                page.data.hub = Some(hub.clone());
            }
            page.data.invalidate();
            page.region_dirty = true;
            select_saved(cx, page, id);
        }
        Outcome::Deleted(_) => {
            let hubs = match cx.store.hubs() {
                Ok(hubs) => hubs,
                Err(error) => {
                    let text = format!("Could not load the Markets page: {error}");
                    page.error = Some(text.clone());
                    page.error_kind = Some(ErrorKind::Hubs);
                    cx.notices.push(Notice::error(text));
                    return;
                }
            };
            page.data.hubs.clone_from(&hubs);
            if let Some(first) = hubs.first() {
                let id = first.id;
                page.data.hub = Some(first.clone());
                page.data.invalidate();
                select_saved(cx, page, id);
            } else {
                page.data.hub = None;
                select_any_pair(cx, page);
                page.data.invalidate();
            }
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one page frame: header, setup card, error line, table card and the settings window"
)]
fn draw(ui: &mut Ui, cx: &mut Shared, page: &mut Page) {
    let style = cx.style;
    let ctx = ui.ctx().clone();
    ui.vertical(|ui| {
        let mut route_action = None;
        let mut next_view = None;
        let mut clicked_tab = None;
        let mut open_new_hub = false;

        let age = age_text(cx, &page.data, page.book_limit_min, page.price_limit_min);
        let running = hub_update::running(&ctx);
        let action_label = if running { "Updating…" } else { "Update" };
        let hub_names: Vec<String> = page.data.hubs.iter().map(|hub| hub.name.clone()).collect();
        let selected = match page.data.active {
            PageHub::Saved(id) => page
                .data
                .hubs
                .iter()
                .position(|hub| hub.id == id)
                .unwrap_or(hub_names.len()),
            PageHub::Any { .. } => hub_names.len(),
        };
        let update_clicked = frame::page_header(
            ui,
            &style,
            Header {
                title: "Markets",
                age: Some(&age.words),
                age_stale: age.stale,
                age_hover: age.hover.as_deref(),
                action: Some(action_label),
            },
            |ui| {
                let mut tabs: Vec<Tab<'_>> = hub_names
                    .iter()
                    .map(|name| Tab {
                        label: name.as_str(),
                        divider_before: false,
                    })
                    .collect();
                tabs.push(Tab {
                    label: "Any pair",
                    divider_before: true,
                });
                clicked_tab = object_tabs(ui, &style, &tabs, selected, Some("Hub"));
            },
        );
        if update_clicked && !running {
            hub_update::start(cx, &ctx, &page.data);
        }
        if let Some(click) = clicked_tab {
            match click {
                TabClick::Add => open_new_hub = true,
                TabClick::Tab(index) => {
                    if let Some(hub) = page.data.hubs.get(index) {
                        route_action = Some(RouteAction::Saved(hub.id));
                    } else if index == page.data.hubs.len() {
                        route_action = Some(RouteAction::AnyPair);
                    }
                }
            }
        }
        if open_new_hub {
            let new_hub = Hub {
                id: 0,
                name: String::new(),
                ..Hub::default()
            };
            page.settings.open(new_hub, &BTreeSet::new(), cx);
        }

        if matches!(page.data.active, PageHub::Saved(_)) {
            if let Some(hub) = active_hub(&page.data) {
                draw_saved_setup(ui, cx, page, hub);
            }
        } else {
            draw_pair_setup(ui, cx, page, &mut route_action);
        }

        if let Some(text) = page.error.clone()
            && notes::error_line(ui, &style, &text)
        {
            if page.error_kind == Some(ErrorKind::Hubs) {
                page.hubs = match page.hubs {
                    HubInit::FailedInitial | HubInit::Pending => HubInit::Pending,
                    HubInit::Running | HubInit::RetryFailed | HubInit::RetryRunning => {
                        HubInit::RetryRunning
                    }
                };
            } else {
                page.data.invalidate();
                page.loaded_route = None;
                page.region_dirty = true;
            }
        }

        let (current_view, rows) = {
            let Page {
                data, inputs, view, ..
            } = page;
            ui.add_space(space::M);
            let current = *view;
            let rows = draw_table_card(
                ui,
                cx,
                data,
                inputs,
                *view,
                matches!(data.active, PageHub::Saved(_)),
                &mut next_view,
            );
            if let Some(next) = next_view {
                *view = next;
            }
            (current, rows)
        };
        let rows = rows.unwrap_or_default();
        if current_view == View::Restock {
            page.preview_rows.clone_from(&rows);
        }
        page.shown_rows = rows;

        if let Some(action) = route_action {
            apply_route_action(cx, page, action);
        }
        let outcome = page.settings.show(ui, cx, &page.preview_rows);
        if outcome != Outcome::None {
            apply_settings_outcome(cx, page, outcome);
        }
    });
}

#[expect(
    clippy::too_many_lines,
    reason = "one setup card: its preset copies, card fields and five actions"
)]
fn draw_saved_setup(ui: &mut Ui, cx: &mut Shared, page: &mut Page, hub: Hub) {
    let style = cx.style;
    let source = page.inputs.from.clone();
    let shares: Vec<CharacterShare<'_>> = page
        .inputs
        .shares
        .iter()
        .map(|share| CharacterShare {
            name: &share.name,
            sales: share.sales,
            fees: share.fees,
            net: share.net,
        })
        .collect();
    let mut budget = page.data.settings.budget.clone();
    let mut cargo = page.data.settings.cargo.clone();
    budget.chosen = page
        .data
        .budget_pick
        .unwrap_or_else(|| settings_store::budget_choice(&page.data.settings.budget, hub.budget));
    cargo.chosen = page.data.cargo_pick;
    let old_budget = budget.chosen;
    let old_cargo = cargo.chosen;
    let buy = match hub.buy_style {
        BuyStyle::SellOrders => "Sell orders",
        BuyStyle::BuyOrder => "Buy orders",
    };
    let sell = match hub.sell_style {
        SellMode::BuyOrders => "Into buy orders",
        SellMode::SellOrder => "List sell orders",
    };
    let mut hub = hub;
    let freight_choice = freight::Choice {
        hauling: hub.hauling,
        service: hub.service,
        own_rates: hub.own_rates.clone(),
    };
    let freight_view = freight_chip::View {
        from_station: hub.from_station,
        to_station: hub.to_station,
        choice: &freight_choice,
        freight: &page.inputs.freight,
        rows: &page.shown_rows,
    };
    let mut freight_change = None;
    let action = {
        let cargo_exact = hub_card::cargo_exact(hub.cargo, ui.ctx());
        let budget_exact = hub_card::budget_exact(hub.budget, ui.ctx());
        let fee_skills = page.inputs.fees.sell.hub_skills_text();
        let card = Card {
            name: &hub.name,
            source: &source,
            sales: page.data.sales.sales,
            fees: page.data.sales.fees,
            net: page.data.sales.net,
            unmatched_fees: page.data.sales.unmatched_fees,
            fee_skills: Some(fee_skills.as_str()),
            fee_bill: &[],
            characters: &shares,
            buy,
            sell,
            cargo_exact: cargo_exact.as_deref(),
            budget_exact: budget_exact.as_deref(),
        };
        let menu = &mut page.freight_menu;
        hub_card::show(ui, &style, &card, &mut budget, &mut cargo, &mut |ui| {
            freight_change = freight_chip::show(ui, cx, menu, &freight_view);
        })
    };
    if let Some(choice) = freight_change {
        hub.hauling = choice.hauling;
        hub.service = choice.service;
        hub.own_rates = choice.own_rates;
        save_hub_change(cx, page, &hub);
    }
    match action {
        Action::None => {}
        Action::Buy => {
            let mut changed = hub;
            changed.buy_style = match changed.buy_style {
                BuyStyle::SellOrders => BuyStyle::BuyOrder,
                BuyStyle::BuyOrder => BuyStyle::SellOrders,
            };
            save_hub_change(cx, page, &changed);
        }
        Action::Sell => {
            let mut changed = hub;
            changed.sell_style = match changed.sell_style {
                SellMode::BuyOrders => SellMode::SellOrder,
                SellMode::SellOrder => SellMode::BuyOrders,
            };
            save_hub_change(cx, page, &changed);
        }
        Action::PresetsChanged => {
            let mut changed = hub;
            let mut any = false;
            if cargo.chosen != old_cargo {
                match cargo_volume(&cargo, cargo.chosen) {
                    Some(volume) => {
                        changed.cargo = volume;
                        any = true;
                    }
                    None => {
                        cx.notices.push(Notice::error(
                            "Could not save the hub: the cargo is out of range.",
                        ));
                        return;
                    }
                }
            }
            if budget.chosen != old_budget {
                changed.budget = settings_store::budget(&budget, budget.chosen);
                any = true;
            }
            let cargo_lists_changed = cargo.list != page.data.settings.cargo.list
                || cargo.default != page.data.settings.cargo.default;
            let budget_lists_changed = budget.list != page.data.settings.budget.list
                || budget.default != page.data.settings.budget.default;
            if cargo_lists_changed || budget_lists_changed {
                let (mut markets, _) = settings_store::load(&cx.store);
                if cargo_lists_changed {
                    apply_presets_change(&mut markets.cargo, &page.data.settings.cargo, &cargo);
                }
                if budget_lists_changed {
                    apply_presets_change(&mut markets.budget, &page.data.settings.budget, &budget);
                }
                match settings_store::save_presets(
                    &mut cx.store,
                    cargo_lists_changed.then_some(&markets.cargo),
                    budget_lists_changed.then_some(&markets.budget),
                ) {
                    Ok(()) => page.data.settings = markets,
                    Err(text) => {
                        cx.notices.push(Notice::error(text));
                        return;
                    }
                }
            }
            if any {
                save_hub_change(cx, page, &changed);
            }
        }
        Action::HubSettings => match cx.store.hub_characters(hub.id) {
            Ok(characters) => page.settings.open(hub, &characters, cx),
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not read the hub's characters: {error}"
            ))),
        },
        Action::EditPresets => open_presets_editor(ui.ctx()),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one setup card: its chips, freight change, presets and route clicks"
)]
fn draw_pair_setup(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &mut Page,
    route_action: &mut Option<RouteAction>,
) {
    let style = cx.style;
    let (from_station, to_station) = match page.data.active {
        PageHub::Any {
            from_station,
            to_station,
        } => (from_station, to_station),
        PageHub::Saved(_) => return,
    };
    let from_text = page.inputs.from.clone();
    let to_text = page.inputs.to.clone();
    let name = format!("{from_text} → {to_text}");
    let buy = match page.data.any_buy_style {
        BuyStyle::SellOrders => "Sell orders",
        BuyStyle::BuyOrder => "Buy orders",
    };
    let sell = match page.data.any_sell_mode {
        SellMode::BuyOrders => "Buy orders",
        SellMode::SellOrder => "List sell orders",
    };
    let mut budget = page.data.settings.budget.clone();
    let mut cargo = page.data.settings.cargo.clone();
    budget.chosen = page
        .data
        .budget_pick
        .unwrap_or(page.data.settings.budget.chosen);
    cargo.chosen = page.data.cargo_pick;
    let old_budget = budget.chosen;
    let old_cargo = cargo.chosen;
    let mut from_pick = None;
    let mut to_pick = None;
    let mut buy_clicked = false;
    let mut sell_clicked = false;
    let mut budget_event = PresetEvent::None;
    let mut cargo_event = PresetEvent::None;
    let mut freight_change = None;
    let freight_choice = freight::Choice {
        hauling: page.data.any_hauling,
        service: page.data.any_service,
        own_rates: page.data.any_own_rates.clone(),
    };
    let freight_view = freight_chip::View {
        from_station,
        to_station,
        choice: &freight_choice,
        freight: &page.inputs.freight,
        rows: &page.shown_rows,
    };
    let save_clicked = setup_card(
        ui,
        &style,
        Setup {
            name: &name,
            from: Some(NOT_SAVED),
            numbers: &[],
            button: Some("Save as hub"),
        },
        |ui| {
            if let Some((id, _)) = place_chip(ui, cx, "From", &from_text, &mut page.from_search) {
                from_pick = Some(id);
            }
            if let Some((id, _)) = place_chip(ui, cx, "To", &to_text, &mut page.to_search) {
                to_pick = Some(id);
            }
            if controls::chip(ui, &style, "Buy", buy, ChipState::Plain).clicked() {
                buy_clicked = true;
            }
            if controls::chip(ui, &style, "Sell", sell, ChipState::Plain).clicked() {
                sell_clicked = true;
            }
            budget_event = preset_chip(ui, &style, "Budget", &mut budget);
            cargo_event = preset_chip(ui, &style, "Cargo", &mut cargo);
            freight_change = freight_chip::show(ui, cx, &mut page.freight_menu, &freight_view);
        },
    );
    if buy_clicked {
        page.data.any_buy_style = match page.data.any_buy_style {
            BuyStyle::SellOrders => BuyStyle::BuyOrder,
            BuyStyle::BuyOrder => BuyStyle::SellOrders,
        };
        page.data.touch();
    }
    if sell_clicked {
        page.data.any_sell_mode = match page.data.any_sell_mode {
            SellMode::BuyOrders => SellMode::SellOrder,
            SellMode::SellOrder => SellMode::BuyOrders,
        };
        page.data.touch();
    }
    if let Some(choice) = freight_change {
        page.data.any_hauling = choice.hauling;
        page.data.any_service = choice.service;
        page.data.any_own_rates = choice.own_rates;
        page.data.invalidate();
    }
    if save_clicked {
        let new_hub = Hub {
            id: 0,
            name: String::new(),
            from_station,
            to_station,
            buy_style: page.data.any_buy_style,
            sell_style: page.data.any_sell_mode,
            price_mode: match page.data.any_sell_mode {
                SellMode::BuyOrders => PriceMode::SellNow,
                SellMode::SellOrder => PriceMode::List,
            },
            cargo: page.inputs.cargo,
            budget: page.inputs.budget,
            hauling: page.data.any_hauling,
            service: page.data.any_service,
            own_rates: page.data.any_own_rates.clone(),
            ..Hub::default()
        };
        page.settings.open(new_hub, &BTreeSet::new(), cx);
    }
    if let Some(id) = from_pick {
        if id == to_station {
            cx.notices
                .push(Notice::error("From and To are the same place."));
        } else if id != from_station {
            *route_action = Some(RouteAction::Pair {
                from_station: id,
                to_station,
            });
        }
    }
    if let Some(id) = to_pick {
        if id == from_station {
            cx.notices
                .push(Notice::error("From and To are the same place."));
        } else if id != to_station {
            *route_action = Some(RouteAction::Pair {
                from_station,
                to_station: id,
            });
        }
    }
    let cargo_changed = cargo.chosen != old_cargo
        || cargo.list != page.data.settings.cargo.list
        || cargo.default != page.data.settings.cargo.default;
    let budget_changed = budget.chosen != old_budget
        || budget.list != page.data.settings.budget.list
        || budget.default != page.data.settings.budget.default;
    if budget_changed || cargo_changed {
        let (mut markets, _) = settings_store::load(&cx.store);
        if cargo_changed {
            apply_presets_change(&mut markets.cargo, &page.data.settings.cargo, &cargo);
            markets.cargo.chosen = fresh_choice(&markets.cargo, &cargo, cargo.chosen);
        }
        if budget_changed {
            apply_presets_change(&mut markets.budget, &page.data.settings.budget, &budget);
            markets.budget.chosen = fresh_choice(&markets.budget, &budget, budget.chosen);
        }
        match settings_store::save_presets(
            &mut cx.store,
            cargo_changed.then_some(&markets.cargo),
            budget_changed.then_some(&markets.budget),
        ) {
            Ok(()) => {
                page.data.settings = markets;
                page.data.invalidate();
                page.region_dirty = true;
            }
            Err(text) => cx.notices.push(Notice::error(text)),
        }
    }
    if budget_event == PresetEvent::EditPresets || cargo_event == PresetEvent::EditPresets {
        open_presets_editor(ui.ctx());
    }
}

fn draw_view_tabs(ui: &mut Ui, style: &Style, saved: bool, current: View, next: &mut Option<View>) {
    if saved {
        let selected = match current {
            View::Restock => 0,
            View::Explore => 1,
        };
        if let Some(index) = view_tabs(ui, style, &["Restock", "Explore"], selected) {
            *next = Some(if index == 0 {
                View::Restock
            } else {
                View::Explore
            });
        }
    } else if view_tabs(ui, style, &["Explore"], 0).is_some() {
        *next = Some(View::Explore);
    }
}

/// The switch between 7, 30 and 90 days for the sold-a-day figures. Returns the period picked.
fn draw_period(ui: &mut Ui, style: &Style, period: Period, quarter: Quarter) -> Option<Period> {
    let labels = Period::ALL.map(|period| format!("{}d", period.days()));
    let labels = labels.each_ref().map(String::as_str);
    let why = match quarter {
        Quarter::Ready => None,
        Quarter::Kept(days) => Some(format!("{days} days kept. Raise Keep in Market data")),
        Quarter::Missing => Some("90 days not downloaded yet".to_owned()),
        Quarter::Old => Some("Update to show 90 days".to_owned()),
    };
    let selected = Period::ALL
        .iter()
        .position(|shown| *shown == period)
        .unwrap_or(0);
    choices_last_off(ui, style, &labels, selected, why.as_deref())
        .and_then(|index| Period::ALL.get(index).copied())
        .filter(|next| *next != period)
}

fn draw_table_card(
    ui: &mut Ui,
    cx: &mut Shared,
    data: &mut PageData,
    inputs: &PageInputs,
    view: View,
    saved: bool,
    next_view: &mut Option<View>,
) -> Option<Vec<footer::Shown>> {
    let style = cx.style;
    let ctx = ui.ctx().clone();
    let character_id = character_id(cx, data);
    let mut update_clicked = false;
    let mut open_explore = false;
    let period = data.period();
    let quarter = data.quarter;
    let priced = !data.books.is_empty();
    let picked = std::cell::Cell::new(None);
    let mut tabs = |ui: &mut Ui| {
        draw_view_tabs(ui, &style, saved, view, next_view);
        if priced && let Some(next) = draw_period(ui, &style, period, quarter) {
            picked.set(Some(next));
        }
    };
    let mut shown = None;
    if data.books.is_empty() {
        table_card(
            ui,
            &style,
            |ui| tabs(ui),
            |_ui| {},
            |ui| {
                if notes::empty(ui, &style, "No prices yet.", Some("Update")) {
                    update_clicked = true;
                }
            },
        );
    } else if view == View::Restock && data.stock.is_empty() {
        table_card(
            ui,
            &style,
            |ui| tabs(ui),
            |_ui| {},
            |ui| {
                if notes::empty(
                    ui,
                    &style,
                    "Nothing on the stock list yet. Add items from Explore.",
                    Some("Open Explore"),
                ) {
                    open_explore = true;
                }
            },
        );
    } else {
        shown = Some(match view {
            View::Restock => {
                let restock_inputs = restock_view::Inputs {
                    items: &inputs.items,
                    names: &inputs.names,
                    region_name: &inputs.region,
                    fees: &inputs.fees,
                    character_id,
                    unknown_profit: &inputs.unknown_profit,
                    left_out: inputs.left_out,
                    freight: &inputs.freight,
                    values: &inputs.values,
                    ways: &inputs.ways,
                    stands: &inputs.stands,
                };
                restock_view::show(ui, cx, data, &restock_inputs, &mut tabs).shown
            }
            View::Explore => {
                let hub_label = match &data.hub {
                    Some(hub) => hub.name.clone(),
                    None => inputs.to.clone(),
                };
                let explore_inputs = explore_view::Inputs {
                    names: &inputs.names,
                    hub_name: &hub_label,
                    region_name: &inputs.region,
                    source_name: &inputs.from,
                    fees: &inputs.fees,
                    cargo: inputs.cargo,
                    budget: inputs.budget,
                    freight: &inputs.freight,
                    character_id,
                    left_out: inputs.left_out,
                };
                explore_view::show(ui, cx, data, &explore_inputs, &mut tabs).shown
            }
        });
    }
    if let Some(next) = picked.get() {
        // The page reads the period back once the store changed.
        if let Err(error) = cx.store.set_setting(PERIOD_KEY, &next.days().to_string()) {
            cx.notices
                .push(Notice::error(format!("Could not save the period: {error}")));
        }
        data.picked_period = next;
        data.touch();
        ctx.request_repaint();
    }
    if open_explore {
        *next_view = Some(View::Explore);
    }
    if update_clicked {
        hub_update::start(cx, &ctx, data);
    }
    shown
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::{Arc, Condvar, Mutex, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use egui::accesskit::Role;
    use egui::{Context, Key, Modifiers, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::industry::TypeId;
    use mop_core::money::{Money, Rate};
    use mop_core::volume::Volume;
    use mop_esi::character_data::CharacterData;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::industry::IndustryData;
    use mop_market::book::{Order, Range};
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::plans::SellMode;
    use mop_store::{Density, Store};
    use rusqlite::{Connection, params};
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000;
    const AT_NOW: &str = "Mon, 12 Jan 1970 13:46:40 GMT";
    const JITA: i64 = 60_003_760;
    const AMARR: i64 = 60_008_494;
    const HEK: i64 = 60_008_500;
    const HEK_NAME: &str = "Hek VIII - Boundless Creation Factory";
    const FORGE: u32 = 10_000_002;
    const DOMAIN: u32 = 10_000_043;
    const JITA_SYSTEM: u32 = 30_000_142;
    const AMARR_SYSTEM: u32 = 30_002_187;
    const TRITANIUM: TypeId = 34;
    const MEXALLON: TypeId = 36;
    const HISTORY: &str = r#"[{"average":4.5,"date":"1970-01-12","highest":5.0,"lowest":4.0,"order_count":2,"volume":1000}]"#;

    struct NoFetch;

    impl Fetch for NoFetch {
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

    struct NoBytes;

    impl BytesHttp for NoBytes {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    struct NoHttp;

    impl Http for NoHttp {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    struct Env {
        _dir: TempDir,
        data: PathBuf,
    }

    fn env() -> Env {
        let dir = TempDir::new().expect("a temporary directory");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("esi")).expect("the esi folder");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        import(&fixture, &data.join("sde.sqlite")).expect("the fixture imports");
        {
            let db = Connection::open(data.join("sde.sqlite")).expect("the game data opens");
            db.execute(
                "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
                params![i64::from(DOMAIN), "Domain"],
            )
            .expect("the region is named");
            db.execute(
                "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    i64::from(AMARR_SYSTEM),
                    "Amarr",
                    "amarr",
                    i64::from(DOMAIN),
                    1_000_000_i32
                ],
            )
            .expect("the system is named");
            db.execute(
                "INSERT INTO stations (id, name, system_id, owner_id, faction_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    AMARR,
                    "Amarr VIII (FromOris) - Emperor Family Academy",
                    i64::from(AMARR_SYSTEM),
                    1_000_061_i64,
                    500_003_i64
                ],
            )
            .expect("the station is named");
            db.execute(
                "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
                params![HEK, HEK_NAME, i64::from(AMARR_SYSTEM)],
            )
            .expect("the second station is named");
        }
        Env { _dir: dir, data }
    }

    fn shared(env: &Env) -> Shared {
        let sde = Sde::open(&env.data.join("sde.sqlite")).expect("the game data opens");
        Shared {
            sde: Some(sde),
            store: Store::open(&env.data.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoBytes))),
            plex_http: Arc::new(NoHttp),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: env.data.clone(),
            config_dir: env.data.clone(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    struct Bench {
        shared: Shared,
    }

    fn harness(shared: Shared) -> Harness<'static, Bench> {
        let style = shared.style;
        let ready = Rc::new(Cell::new(false));
        let mut harness = Harness::builder()
            .with_size(vec2(1280.0, 900.0))
            .build_ui_state(
                move |ui, state: &mut Bench| {
                    style.apply(ui.ctx());
                    if !ready.replace(true) {
                        return;
                    }
                    show(ui, &mut state.shared);
                },
                Bench { shared },
            );
        harness.run_steps(2);
        harness
    }

    fn add_hub(shared: &mut Shared, name: &str, stock: &[TypeId]) -> i64 {
        let id = shared.store.add_hub(name).expect("add hub");
        let mut hub = shared.store.hub(id).expect("hub");
        hub.from_station = JITA;
        hub.to_station = AMARR;
        shared.store.save_hub(&hub).expect("save hub");
        shared
            .store
            .set_hub_characters(id, &BTreeSet::new())
            .expect("hub characters");
        for &type_id in stock {
            shared
                .store
                .set_stock_item(id, type_id)
                .expect("stock item");
        }
        id
    }

    fn market_order(
        order_id: u64,
        type_id: TypeId,
        location: i64,
        system: u32,
        is_buy: bool,
        price: &str,
        units: u64,
    ) -> Order {
        Order {
            order_id,
            type_id,
            location_id: u64::try_from(location).expect("a positive id"),
            system_id: system,
            is_buy,
            price: Money::parse_isk(price).expect("a price"),
            volume_remain: units,
            range: Range::Station,
        }
    }

    fn write_saved_route(
        shared: &mut Shared,
        items: &[TypeId],
        fetched_at: i64,
        prices_at: Option<i64>,
    ) {
        let value = serde_json::json!({
            "prices_at": prices_at,
            "fetched_at": fetched_at,
            "from": [JITA_SYSTEM, FORGE],
            "to": [AMARR_SYSTEM, DOMAIN],
            "items": items,
        });
        shared
            .store
            .set_setting(&format!("markets.saved.{JITA}.{AMARR}"), &value.to_string())
            .expect("saved route");
    }

    fn seed_books(shared: &mut Shared, items: &[TypeId], fetched_at: i64) {
        for &type_id in items {
            let source = vec![market_order(
                1_000 + u64::from(type_id),
                type_id,
                JITA,
                JITA_SYSTEM,
                false,
                "4.00",
                1_000,
            )];
            let destination = vec![
                market_order(
                    2_000 + u64::from(type_id),
                    type_id,
                    AMARR,
                    AMARR_SYSTEM,
                    true,
                    "5.00",
                    1_000,
                ),
                market_order(
                    3_000 + u64::from(type_id),
                    type_id,
                    AMARR,
                    AMARR_SYSTEM,
                    false,
                    "6.00",
                    1_000,
                ),
            ];
            shared
                .store
                .save_order_book(FORGE, type_id, fetched_at, &source)
                .expect("source book");
            shared
                .store
                .save_order_book(DOMAIN, type_id, fetched_at, &destination)
                .expect("destination book");
        }
        write_saved_route(shared, items, fetched_at, Some(fetched_at - 60));
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    /// Seeds Any pair with one item whose source has a buy order at 4.60 under its 4.00 sell
    /// order, whose destination buys at 6.00 and lists at 7.00, and whose history sells 1,000 a
    /// day at both ends.
    fn seed_pair_with_source_bid(shared: &mut Shared) {
        let fetched_at = 30 * 86_400;
        shared.clock = Box::new(move || fetched_at);
        seed_books(shared, &[TRITANIUM], fetched_at);
        let price = isk("5.00");
        let rows: Vec<_> = (1..=30)
            .map(|day| {
                (
                    TRITANIUM,
                    mop_market::history::HistoryDay {
                        day: fetched_at / 86_400 - day,
                        average: price,
                        highest: price,
                        lowest: price,
                        volume: 1_000,
                        orders: 1,
                    },
                )
            })
            .collect();
        shared
            .store
            .add_day_history(FORGE, &rows)
            .expect("source history");
        shared
            .store
            .add_day_history(DOMAIN, &rows)
            .expect("destination history");
        let source = vec![
            market_order(1_034, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 1_000),
            market_order(4_034, TRITANIUM, JITA, JITA_SYSTEM, true, "4.60", 100_000),
        ];
        shared
            .store
            .save_order_book(FORGE, TRITANIUM, fetched_at, &source)
            .expect("source book with a bid");
        let destination = vec![
            market_order(2_034, TRITANIUM, AMARR, AMARR_SYSTEM, true, "6.00", 1_000),
            market_order(3_034, TRITANIUM, AMARR, AMARR_SYSTEM, false, "7.00", 1_000),
        ];
        shared
            .store
            .save_order_book(DOMAIN, TRITANIUM, fetched_at, &destination)
            .expect("destination book");
        write_saved_route(shared, &[TRITANIUM], fetched_at, Some(fetched_at - 60));
    }

    /// Loads the saved route's books into a fresh page data with the given file publish time.
    fn age_data(shared: &mut Shared, books_at: i64, prices_at: Option<i64>) -> PageData {
        seed_books(shared, &[TRITANIUM], books_at);
        write_saved_route(shared, &[TRITANIUM], books_at, prices_at);
        let mut data = PageData::default();
        hub_update::load_saved(shared, &mut data);
        assert_eq!(data.books.len(), 1);
        data
    }

    fn page_builds(ctx: &Context) -> u64 {
        let held = ctx
            .data(|data| data.get_temp::<Arc<Mutex<Page>>>(Id::new(PAGE_KEY)))
            .expect("the page is kept");
        lock(&held).builds
    }

    fn with_page<R>(ctx: &Context, read: impl FnOnce(&Page) -> R) -> R {
        let held = ctx
            .data(|data| data.get_temp::<Arc<Mutex<Page>>>(Id::new(PAGE_KEY)))
            .expect("the page is kept");
        let page = lock(&held);
        read(&page)
    }

    fn with_page_mut<R>(ctx: &Context, change: impl FnOnce(&mut Page) -> R) -> R {
        let held = ctx
            .data(|data| data.get_temp::<Arc<Mutex<Page>>>(Id::new(PAGE_KEY)))
            .expect("the page is kept");
        let mut page = lock(&held);
        change(&mut page)
    }

    #[derive(Clone)]
    struct Feed {
        body: Arc<Vec<u8>>,
        calls: Arc<Mutex<usize>>,
        hold: Option<Arc<(Mutex<bool>, Condvar)>>,
    }

    impl Feed {
        fn new(text: &str) -> Self {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(text.as_bytes())
                .expect("the summary is written");
            let body = encoder.finish().expect("the summary is zipped");
            Self {
                body: Arc::new(body),
                calls: Arc::default(),
                hold: None,
            }
        }

        fn held(text: &str, hold: Arc<(Mutex<bool>, Condvar)>) -> Self {
            Self {
                hold: Some(hold),
                ..Self::new(text)
            }
        }

        fn calls(&self) -> usize {
            *self.calls.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl BytesHttp for Feed {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            {
                let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
                *calls += 1;
            }
            if let Some(hold) = &self.hold {
                let (open, changed) = &**hold;
                let mut released = open.lock().unwrap_or_else(PoisonError::into_inner);
                while !*released {
                    released = changed
                        .wait(released)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
            Ok(BytesResponse {
                status: 200,
                etag: Some("\"1\"".to_owned()),
                last_modified: Some(AT_NOW.to_owned()),
                retry_after: None,
                body: self.body.as_ref().clone(),
            })
        }
    }

    #[derive(Clone)]
    struct EsiFake {
        orders: Arc<BTreeMap<(u32, u32), String>>,
        histories: Arc<BTreeMap<(u32, u32), String>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    fn market_key(url: &str) -> (u32, u32) {
        let region = url
            .split("/markets/")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .and_then(|text| text.parse::<u32>().ok())
            .expect("a region in the URL");
        let type_id = url
            .split("type_id=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .and_then(|text| text.parse::<u32>().ok())
            .expect("a type id in the URL");
        (region, type_id)
    }

    impl EsiFake {
        fn new(
            orders: BTreeMap<(u32, u32), String>,
            histories: BTreeMap<(u32, u32), String>,
        ) -> Self {
            Self {
                orders: Arc::new(orders),
                histories: Arc::new(histories),
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl Http for EsiFake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(request.url.clone());
            let key = market_key(&request.url);
            let source = if request.url.contains("/history/") {
                &self.histories
            } else {
                &self.orders
            };
            let body = source
                .get(&key)
                .ok_or_else(|| EsiError::Network(format!("unexpected request {}", request.url)))?
                .clone();
            Ok(HttpResponse {
                status: 200,
                headers: vec![("last-modified".to_owned(), AT_NOW.to_owned())],
                body: body.into_bytes(),
            })
        }
    }

    fn summary(rows: &[&str]) -> String {
        let mut text = "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet"
            .to_owned();
        for row in rows {
            text.push('\n');
            text.push_str(row);
        }
        text
    }

    fn esi_order(
        order_id: u64,
        type_id: u32,
        location_id: u64,
        system_id: u32,
        is_buy: bool,
        price: &str,
        units: u64,
    ) -> String {
        format!(
            r#"{{"order_id":{order_id},"type_id":{type_id},"location_id":{location_id},"system_id":{system_id},"is_buy_order":{is_buy},"price":{price},"volume_remain":{units},"range":"station"}}"#
        )
    }

    fn json_list(orders: &[String]) -> String {
        format!("[{}]", orders.join(","))
    }

    fn fake_market() -> (String, EsiFake) {
        let summary_text = summary(&[
            "10000002|34|false,4.50,4.60,4.40,0.0,4.50,100000,3,4.50,1",
            "10000043|34|true,5.05,5.10,5.00,0.0,5.05,100000,2,5.05,1",
        ]);
        let mut orders = BTreeMap::new();
        let mut histories = BTreeMap::new();
        let jita = u64::try_from(JITA).expect("a positive id");
        let amarr = u64::try_from(AMARR).expect("a positive id");
        orders.insert(
            (FORGE, 34),
            json_list(&[esi_order(
                134,
                34,
                jita,
                JITA_SYSTEM,
                false,
                "4.00",
                100_000,
            )]),
        );
        orders.insert(
            (DOMAIN, 34),
            json_list(&[esi_order(
                234,
                34,
                amarr,
                AMARR_SYSTEM,
                true,
                "5.00",
                100_000,
            )]),
        );
        histories.insert((FORGE, 34), HISTORY.to_owned());
        histories.insert((DOMAIN, 34), HISTORY.to_owned());
        (summary_text, EsiFake::new(orders, histories))
    }

    fn click_button(harness: &mut Harness<'static, Bench>, label: &str) {
        {
            let node = harness
                .query_all_by_label(label)
                .find(|node| node.accesskit_node().role() == Role::Button)
                .unwrap_or_else(|| panic!("no button {label}"));
            node.scroll_to_me();
        }
        harness.run_steps(2);
        let node = harness
            .query_all_by_label(label)
            .find(|node| node.accesskit_node().role() == Role::Button)
            .unwrap_or_else(|| panic!("no button {label}"));
        node.click();
        harness.run_steps(3);
    }

    fn click_header_update(harness: &mut Harness<'static, Bench>) {
        let node = harness
            .query_all_by_label("Update")
            .min_by(|left, right| {
                left.rect()
                    .top()
                    .partial_cmp(&right.rect().top())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .expect("an Update button");
        node.click();
        harness.run_steps(1);
    }

    fn wait_idle(harness: &mut Harness<'static, Bench>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while hub_update::running(&harness.ctx) {
            harness.run_steps(1);
            assert!(Instant::now() < deadline, "the update did not finish");
            thread::sleep(Duration::from_millis(5));
        }
        harness.run_steps(2);
    }

    fn shown_names(harness: &Harness<'static, Bench>) -> Vec<String> {
        with_page(&harness.ctx, |page| {
            page.shown_rows.iter().map(|row| row.name.clone()).collect()
        })
    }

    fn type_into(harness: &mut Harness<'static, Bench>, caption: &str, nth: usize, text: &str) {
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.scroll_to_me();
        }
        harness.run_steps(6);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.hover();
        }
        harness.run_steps(2);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.click();
        }
        harness.run_steps(2);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.type_text(text);
        }
        harness.run_steps(3);
    }

    #[test]
    fn an_empty_store_opens_any_pair_on_explore_with_no_prices() {
        let env = env();
        let harness = harness(shared(&env));
        assert!(harness.query_by_label("Markets").is_some());
        assert!(harness.query_by_label("Not updated yet").is_some());
        assert!(harness.query_by_label("Jita 4-4 → Amarr VIII").is_some());
        assert!(harness.query_by_label("Not saved").is_some());
        assert!(harness.query_by_label("Save as hub").is_some());
        assert!(harness.query_by_label("No prices yet.").is_some());
        assert!(harness.query_by_label("Updated").is_none());
        with_page(&harness.ctx, |page| {
            assert_eq!(page.view, View::Explore);
            assert!(matches!(page.data.active, PageHub::Any { .. }));
            assert_eq!(
                page.data.active,
                PageHub::Any {
                    from_station: JITA,
                    to_station: AMARR
                }
            );
        });
    }

    #[test]
    fn two_hubs_open_on_restock_and_switch_books_without_network() {
        let env = env();
        let mut shared = shared(&env);
        let (summary_text, esi) = fake_market();
        let feed = Feed::new(&summary_text);
        seed_books(&mut shared, &[TRITANIUM, MEXALLON], NOW);
        let first = add_hub(&mut shared, "First", &[TRITANIUM]);
        let second = add_hub(&mut shared, "Second", &[MEXALLON]);
        let mut harness = harness(shared);
        hub_update::set_clients(&harness.ctx, Arc::new(feed.clone()), Arc::new(esi.clone()));
        harness.run_steps(2);
        assert!(harness.query_all_by_label("First").count() >= 2);
        assert!(harness.query_by_label("Tritanium").is_some());
        assert!(harness.query_by_label("Mexallon").is_none());
        with_page(&harness.ctx, |page| {
            assert_eq!(page.view, View::Restock);
            assert_eq!(page.data.active, PageHub::Saved(first));
        });

        click_button(&mut harness, "Second");
        harness.run_steps(2);
        assert!(harness.query_all_by_label("Second").count() >= 2);
        assert!(harness.query_by_label("Mexallon").is_some());
        assert!(harness.query_by_label("Tritanium").is_none());
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.active, PageHub::Saved(second));
        });

        click_button(&mut harness, "First");
        harness.run_steps(2);
        assert!(harness.query_by_label("Tritanium").is_some());
        assert!(harness.query_by_label("Mexallon").is_none());
        assert_eq!(feed.calls(), 0);
        assert!(esi.calls().is_empty());
        assert!(harness.state().shared.notices.is_empty());
    }

    #[test]
    fn update_fills_the_table_once_and_a_failure_keeps_the_rows() {
        let env = env();
        let mut shared = shared(&env);
        add_hub(&mut shared, "Main", &[TRITANIUM]);
        let mut harness = harness(shared);
        let (summary_text, esi) = fake_market();
        let feed = Feed::new(&summary_text);
        hub_update::set_clients(&harness.ctx, Arc::new(feed.clone()), Arc::new(esi.clone()));
        harness.run_steps(2);
        assert!(harness.query_by_label("No prices yet.").is_some());

        click_header_update(&mut harness);
        wait_idle(&mut harness);
        assert!(harness.query_by_label("Tritanium").is_some());
        assert!(harness.query_by_label("Updated just now").is_some());
        assert_eq!(
            feed.calls(),
            3,
            "two price files and one try at the week's sales"
        );
        assert_eq!(esi.calls().len(), 4);

        let hold = Arc::new((Mutex::new(false), Condvar::new()));
        let held_feed = Feed::held(&summary_text, Arc::clone(&hold));
        hub_update::set_clients(&harness.ctx, Arc::new(held_feed.clone()), Arc::new(esi));
        click_header_update(&mut harness);
        harness.run_steps(1);
        assert!(harness.query_by_label("Updating…").is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        while held_feed.calls() == 0 {
            assert!(Instant::now() < deadline, "the held update did not start");
            thread::sleep(Duration::from_millis(5));
        }
        harness.get_by_label("Updating…").click();
        harness.run_steps(1);
        {
            let (released, changed) = &*hold;
            *released.lock().unwrap_or_else(PoisonError::into_inner) = true;
            changed.notify_all();
        }
        wait_idle(&mut harness);
        assert!(harness.query_by_label("Tritanium").is_some());
        assert_eq!(held_feed.calls(), 3);
        assert!(harness.state().shared.notices.is_empty());

        harness.state_mut().shared.notices.clear();
        hub_update::set_clients(&harness.ctx, Arc::new(NoBytes), Arc::new(NoHttp));
        harness.run_steps(1);
        click_header_update(&mut harness);
        wait_idle(&mut harness);
        assert!(harness.query_by_label("Tritanium").is_some());
        assert_eq!(harness.state().shared.notices.len(), 1);
        assert!(harness.state().shared.notices[0].text.contains("Could not"));
    }

    #[test]
    fn picking_a_to_station_renames_the_pair_and_save_as_hub_opens_it() {
        let env = env();
        let mut harness = harness(shared(&env));
        harness.get_by_label("To Amarr VIII").click();
        harness.run_steps(2);
        type_into(&mut harness, "To", 0, "Hek");
        harness.run_steps(3);
        harness.get_by_label(HEK_NAME).click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Jita 4-4 → Hek VIII").is_some());

        click_button(&mut harness, "Save as hub");
        type_into(&mut harness, "Name", 0, "Mine");
        click_button(&mut harness, "Save");
        harness.run_steps(2);
        let state = harness.state_mut();
        let hubs = state.shared.store.hubs().expect("hubs read");
        assert_eq!(hubs.len(), 1);
        assert_eq!(hubs[0].name, "Mine");
        assert_eq!(hubs[0].from_station, JITA);
        assert_eq!(hubs[0].to_station, HEK);
        assert!(harness.query_all_by_label("Mine").count() >= 2);
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.active, PageHub::Saved(hubs[0].id));
            assert!(!page.settings.is_open());
        });
    }

    #[test]
    fn flipping_sell_saves_the_hub_and_moves_the_numbers() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM], NOW);
        let hub = add_hub(&mut shared, "Main", &[TRITANIUM]);
        let mut harness = harness(shared);
        harness.run_steps(2);
        let before = with_page(&harness.ctx, |page| {
            page.inputs
                .items
                .iter()
                .find(|item| item.type_id == TRITANIUM)
                .map(|item| item.unit_profit)
                .expect("the stock item's profit")
        });
        assert!(harness.query_by_label("Sell Into buy orders").is_some());
        harness.get_by_label("Sell Into buy orders").click();
        harness.run_steps(3);
        let stored = harness.state_mut().shared.store.hub(hub).expect("hub read");
        assert_eq!(stored.sell_style, SellMode::SellOrder);
        assert!(harness.query_by_label("Sell List sell orders").is_some());
        let after = with_page(&harness.ctx, |page| {
            page.inputs
                .items
                .iter()
                .find(|item| item.type_id == TRITANIUM)
                .map(|item| item.unit_profit)
                .expect("the stock item's profit")
        });
        assert_ne!(before, after);
    }

    #[test]
    fn clicking_the_other_way_saves_it_and_changes_the_explore_footer_across_a_restart() {
        let env = env();
        let mut seeded = shared(&env);
        seed_books(&mut seeded, &[TRITANIUM], NOW);
        seed_week_history(&mut seeded, &[TRITANIUM]);
        let hub = add_hub(&mut seeded, "Main", &[TRITANIUM]);
        {
            let mut view = harness(seeded);
            click_button(&mut view, "Explore");
            view.run_steps(2);
            with_page(&view.ctx, |page| {
                assert_eq!(page.shown_rows[0].profit, isk("625.00"));
            });
            assert!(
                view.query_all_by_label("625").next().is_some(),
                "the footer shows the sell-now profit"
            );
            view.get_by_label("1.36").click();
            view.run_steps(3);
            with_page(&view.ctx, |page| {
                assert_eq!(page.shown_rows[0].profit, isk("1,361.05"));
                assert_eq!(page.data.sell_choice(TRITANIUM), Some(SellMode::SellOrder));
            });
            assert!(
                view.query_all_by_label("1,361").next().is_some(),
                "the footer shows the list profit"
            );
            assert_eq!(
                view.state_mut()
                    .shared
                    .store
                    .hub_item_sells(hub)
                    .expect("item sells")
                    .get(&TRITANIUM),
                Some(&SellMode::SellOrder)
            );
        }

        let restarted_shared = shared(&env);
        let mut restarted = harness(restarted_shared);
        click_button(&mut restarted, "Explore");
        restarted.run_steps(2);
        with_page(&restarted.ctx, |page| {
            assert_eq!(page.data.sell_choice(TRITANIUM), Some(SellMode::SellOrder));
            assert_eq!(page.shown_rows[0].profit, isk("1,361.05"));
        });
        assert!(restarted.query_all_by_label("1,361").next().is_some());
    }

    #[test]
    fn a_saved_choice_beats_the_rule_when_its_way_loses() {
        let env = env();
        let mut shared = shared(&env);
        let fetched_at = NOW;
        let source = vec![market_order(
            1_034,
            TRITANIUM,
            JITA,
            JITA_SYSTEM,
            false,
            "4.00",
            1_000,
        )];
        let destination = vec![
            market_order(2_034, TRITANIUM, AMARR, AMARR_SYSTEM, true, "4.10", 1_000),
            market_order(3_034, TRITANIUM, AMARR, AMARR_SYSTEM, false, "6.00", 1_000),
        ];
        shared
            .store
            .save_order_book(FORGE, TRITANIUM, fetched_at, &source)
            .expect("source book");
        shared
            .store
            .save_order_book(DOMAIN, TRITANIUM, fetched_at, &destination)
            .expect("destination book");
        write_saved_route(&mut shared, &[TRITANIUM], fetched_at, Some(fetched_at - 60));
        seed_week_history(&mut shared, &[TRITANIUM]);
        let hub = add_hub(&mut shared, "Main", &[TRITANIUM]);
        let mut harness = harness(shared);
        // Without a saved choice the hub's sell-now setting loses money and list earns, so list
        // is the way in use.
        with_page(&harness.ctx, |page| {
            let row = page.inputs.ways.get(&TRITANIUM).expect("the row's ways");
            assert_eq!(row.ways.sell_now, Some(isk("-0.2075")));
            assert_eq!(row.chosen, SellMode::SellOrder);
        });
        harness
            .state_mut()
            .shared
            .store
            .set_item_sell(hub, TRITANIUM, SellMode::BuyOrders)
            .expect("saved sell now");
        harness.run_steps(3);
        with_page(&harness.ctx, |page| {
            let row = page.inputs.ways.get(&TRITANIUM).expect("the row's ways");
            assert_eq!(row.chosen, SellMode::BuyOrders);
            assert_eq!(page.data.sell_choice(TRITANIUM), Some(SellMode::BuyOrders));
        });
    }

    #[test]
    fn an_unsaved_pair_keeps_its_item_choice_for_the_run() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM], NOW);
        seed_week_history(&mut shared, &[TRITANIUM]);
        let mut harness = harness(shared);
        with_page(&harness.ctx, |page| {
            assert_eq!(page.shown_rows[0].profit, isk("625.00"));
        });
        harness.get_by_label("1.36").click();
        harness.run_steps(3);
        with_page(&harness.ctx, |page| {
            assert_eq!(
                page.data.any_item_sells.get(&TRITANIUM),
                Some(&SellMode::SellOrder)
            );
            assert_eq!(page.shown_rows[0].profit, isk("1,361.05"));
        });
        with_page_mut(&harness.ctx, |page| page.data.invalidate());
        harness.run_steps(3);
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.sell_choice(TRITANIUM), Some(SellMode::SellOrder));
            assert_eq!(page.shown_rows[0].profit, isk("1,361.05"));
        });
    }

    #[test]
    fn buy_chip_prices_the_pair_from_a_buy_order_with_the_broker_fee() {
        let env = env();
        let mut shared = shared(&env);
        seed_pair_with_source_bid(&mut shared);
        let mut harness = harness(shared);
        assert!(harness.query_by_label("Buy Sell orders").is_some());
        assert!(harness.query_by_label("Sell Buy orders").is_some());
        // Buying from sell orders: 1,000 at 4.00 costs 4,000; selling at 6.00 gives 6,000,
        // less 7.5% sales tax of 450, is 5,550; the run profit is 1,550.
        with_page(&harness.ctx, |page| {
            assert_eq!(page.shown_rows.len(), 1);
            let row = &page.shown_rows[0];
            assert_eq!(
                (row.units, row.cost, row.profit),
                (1_000, isk("4,000.00"), isk("1,550.00"))
            );
        });

        harness.get_by_label("Buy Sell orders").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Buy Buy orders").is_some());
        // With a buy order: bid 4.61, one step over the 4.60 best bid, for 1,000 units.
        // 4.61 * 1,000 = 4,610; the 3% broker fee is 138.30; the cost is 4,748.30.
        // Selling at 6.00 gives 6,000 less 450 tax = 5,550; profit is 801.70.
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.any_buy_style, BuyStyle::BuyOrder);
            assert_eq!(page.shown_rows.len(), 1);
            let row = &page.shown_rows[0];
            assert_eq!(row.order_price, Some(isk("4.61")));
            assert_eq!(
                (row.units, row.cost, row.profit),
                (1_000, isk("4,748.30"), isk("801.70"))
            );
        });
    }

    #[test]
    fn the_sell_chip_changes_the_way_in_use_and_there_are_no_price_chips() {
        let env = env();
        let mut shared = shared(&env);
        seed_pair_with_source_bid(&mut shared);
        let mut harness = harness(shared);
        assert!(harness.query_by_label("Sell Buy orders").is_some());
        assert!(harness.query_by_label("Sell now").is_some());
        assert!(harness.query_by_label("List").is_some());
        assert!(harness.query_by_label("Price Sell now").is_none());
        assert!(harness.query_by_label("Price List").is_none());
        assert!(harness.query_by_label("Sell List sell orders").is_none());

        harness.get_by_label("Sell Buy orders").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Sell List sell orders").is_some());
        // List sell orders at 7.00: one step under is 6.99; 6,990 less 524.25 sales tax and
        // 209.70 broker fee is 6,256.05; less the 4,000 cost is 2,256.05.
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.any_sell_mode, SellMode::SellOrder);
            assert_eq!(page.shown_rows.len(), 1);
            assert_eq!(page.shown_rows[0].profit, isk("2,256.05"));
        });

        harness.get_by_label("Sell List sell orders").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Sell Buy orders").is_some());
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.any_sell_mode, SellMode::BuyOrders);
            assert_eq!(page.shown_rows[0].profit, isk("1,550.00"));
        });
    }

    #[test]
    fn save_as_hub_keeps_the_pair_buy_and_sell_choices() {
        let env = env();
        let mut harness = harness(shared(&env));
        harness.get_by_label("Buy Sell orders").click();
        harness.run_steps(2);
        harness.get_by_label("Sell Buy orders").click();
        harness.run_steps(2);
        assert!(harness.query_by_label("Buy Buy orders").is_some());
        assert!(harness.query_by_label("Sell List sell orders").is_some());

        click_button(&mut harness, "Save as hub");
        type_into(&mut harness, "Name", 0, "Mine");
        click_button(&mut harness, "Save");
        harness.run_steps(2);
        let stored = harness.state_mut().shared.store.hubs().expect("hubs read");
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].buy_style, BuyStyle::BuyOrder);
        assert_eq!(stored[0].sell_style, SellMode::SellOrder);
        assert_eq!(stored[0].price_mode, PriceMode::List);
        assert!(harness.query_by_label("Buy Buy orders").is_some());
        assert!(harness.query_by_label("Sell List sell orders").is_some());

        click_button(&mut harness, "Any pair");
        harness.run_steps(2);
        assert!(harness.query_by_label("Buy Buy orders").is_some());
        assert!(harness.query_by_label("Sell List sell orders").is_some());
    }

    #[test]
    fn the_seven_pair_chips_fit_on_one_row_at_1280_wide() {
        let env = env();
        let mut shared = shared(&env);
        seed_pair_with_source_bid(&mut shared);
        let mut harness = harness(shared);
        harness.get_by_label("Buy Sell orders").click();
        harness.run_steps(2);
        harness.get_by_label("Sell Buy orders").click();
        harness.run_steps(2);
        let labels = [
            "From Jita 4-4",
            "To Amarr VIII",
            "Buy Buy orders",
            "Sell List sell orders",
            "Budget None",
            "Cargo 62,500 m³",
            "Freight Not counted",
        ];
        let rects: Vec<egui::Rect> = labels
            .iter()
            .map(|label| {
                harness
                    .query_by_label(label)
                    .unwrap_or_else(|| panic!("no chip {label}"))
                    .rect()
            })
            .collect();
        let page = harness.ctx.content_rect();
        for (label, rect) in labels.iter().zip(&rects) {
            assert!(
                rect.left() >= page.left() && rect.right() <= page.right(),
                "{label} at {rect:?} lies outside the page {page:?}"
            );
        }
        for (pair, names) in rects.windows(2).zip(labels.windows(2)) {
            assert!(
                pair[0].right() <= pair[1].left(),
                "{} overlaps {}: {:?} and {:?}",
                names[0],
                names[1],
                pair[0],
                pair[1]
            );
            assert!(
                (pair[0].top() - pair[1].top()).abs() < 0.01,
                "{} and {} wrapped onto two rows",
                names[0],
                names[1]
            );
        }
    }

    #[test]
    fn ten_unchanged_frames_keep_the_store_revision_build_count_and_loads() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM], NOW);
        add_hub(&mut shared, "Main", &[TRITANIUM]);
        let mut harness = harness(shared);
        harness.run_steps(2);
        let revision = harness.state_mut().shared.store.revision();
        let builds = page_builds(&harness.ctx);
        let loads = with_page(&harness.ctx, |page| page.data.loads);
        harness.run_steps(10);
        assert_eq!(harness.state_mut().shared.store.revision(), revision);
        assert_eq!(page_builds(&harness.ctx), builds);
        assert_eq!(with_page(&harness.ctx, |page| page.data.loads), loads);
    }

    #[test]
    fn accounting_zero_to_five_reloads_once_with_3_375_percent_tax() {
        let env = env();
        let mut shared = shared(&env);
        seed_pair_with_source_bid(&mut shared);
        let mut harness = harness(shared);
        let (loads, builds) = with_page(&harness.ctx, |page| {
            assert_eq!(page.shown_rows[0].profit, isk("1,550.00"));
            (page.data.loads, page.builds)
        });
        let builds_before = page_builds(&harness.ctx);
        assert_eq!(builds, builds_before);

        let mut fees = harness
            .state_mut()
            .shared
            .store
            .fee_settings()
            .expect("fee settings");
        assert_eq!(fees.accounting, 0);
        fees.accounting = 5;
        harness
            .state_mut()
            .shared
            .store
            .save_fee_settings(&fees)
            .expect("save accounting 5");
        harness.run_steps(1);
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.loads, loads + 1);
            assert_eq!(page.shown_rows[0].profit, isk("1,797.50"));
        });
        let loads_after = loads + 1;
        let builds_after = page_builds(&harness.ctx);
        harness.run_steps(10);
        assert_eq!(with_page(&harness.ctx, |page| page.data.loads), loads_after);
        assert_eq!(page_builds(&harness.ctx), builds_after);

        harness
            .state_mut()
            .shared
            .session
            .replace(CharacterData::new(9001));
        harness.run_steps(1);
        assert_eq!(
            with_page(&harness.ctx, |page| page.data.loads),
            loads_after + 1
        );
        harness.run_steps(10);
        assert_eq!(
            with_page(&harness.ctx, |page| page.data.loads),
            loads_after + 1
        );
    }

    #[test]
    fn a_freight_service_rate_change_reloads_once_with_its_exact_freight() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM], NOW);
        seed_week_history(&mut shared, &[TRITANIUM]);
        let hub = add_hub(&mut shared, "Main", &[TRITANIUM]);
        // These rates make Tritanium lose money: with no margin the freight still has units to charge.
        shared.store.set_hub_margin(hub, None).expect("no margin");
        let route = shared
            .store
            .add_route(JITA_SYSTEM, AMARR_SYSTEM)
            .expect("route");
        let rate = |amount: &str| mop_core::freight::RateCard {
            per_m3: Some(isk(amount)),
            ..mop_core::freight::RateCard::default()
        };
        let service = shared
            .store
            .add_service(
                route,
                "Alliance courier",
                &rate("300"),
                mop_sde::RouteKind::Shortest,
                None,
            )
            .expect("service");
        let mut stored = shared.store.hub(hub).expect("hub");
        stored.hauling = mop_store::hubs::Hauling::Service;
        stored.service = Some(service);
        shared.store.save_hub(&stored).expect("save hub");
        let mut harness = harness(shared);
        let loads = with_page(&harness.ctx, |page| {
            let sep = crate::kit::fmt::Separators::CommaDot;
            assert_eq!(page.shown_rows[0].units, 1_000);
            assert_eq!(
                footer::totals(&page.shown_rows, sep, &page.inputs.freight).freight,
                "3,000"
            );
            page.data.loads
        });

        harness
            .state_mut()
            .shared
            .store
            .update_service(
                service,
                "Alliance courier",
                &rate("600"),
                mop_sde::RouteKind::Shortest,
                None,
            )
            .expect("update service");
        harness.run_steps(1);
        with_page(&harness.ctx, |page| {
            let sep = crate::kit::fmt::Separators::CommaDot;
            assert_eq!(page.data.loads, loads + 1);
            assert_eq!(page.shown_rows[0].units, 1_000);
            assert_eq!(
                footer::totals(&page.shown_rows, sep, &page.inputs.freight).freight,
                "6,000"
            );
        });
        let after = loads + 1;
        harness.run_steps(10);
        assert_eq!(with_page(&harness.ctx, |page| page.data.loads), after);
    }

    #[test]
    fn a_reload_keeps_an_open_menu_typed_text_and_sort() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM, MEXALLON], NOW);
        seed_week_history(&mut shared, &[TRITANIUM, MEXALLON]);
        let hub = add_hub(&mut shared, "Main", &[TRITANIUM, MEXALLON]);
        let mut harness = harness(shared);
        harness.run_steps(2);
        assert_eq!(shown_names(&harness).len(), 2);
        let loads = with_page(&harness.ctx, |page| page.data.loads);
        harness.get_by_label("Item").click();
        harness.run_steps(2);
        let sorted = shown_names(&harness);
        assert_ne!(sorted[0], sorted[1]);

        harness.get_by_label("Cargo 62,500 m³").click();
        harness.run_steps(2);
        type_into(&mut harness, "Other", 0, "80,000");
        assert!(harness.query_by_label("Edit presets").is_some());

        let mut fees = harness
            .state_mut()
            .shared
            .store
            .fee_settings()
            .expect("fee settings");
        fees.accounting = 5;
        harness
            .state_mut()
            .shared
            .store
            .save_fee_settings(&fees)
            .expect("save accounting 5");
        harness.run_steps(1);
        with_page(&harness.ctx, |page| assert_eq!(page.data.loads, loads + 1));
        assert!(harness.query_by_label("Edit presets").is_some());
        assert_eq!(shown_names(&harness), sorted);

        harness.key_press(Key::Enter);
        harness.run_steps(2);
        let stored = harness.state_mut().shared.store.hub(hub).expect("hub");
        assert_eq!(stored.cargo, Volume::from_ten_thousandths(80_000 * 10_000));
        assert_eq!(shown_names(&harness), sorted);
    }

    #[test]
    fn saving_an_any_pair_budget_keeps_the_other_markets_settings() {
        let env = env();
        let mut harness = harness(shared(&env));
        harness
            .state_mut()
            .shared
            .store
            .set_setting("markets.spike_limit", "350000")
            .expect("save spike");
        harness
            .state_mut()
            .shared
            .store
            .set_setting("markets.dip_limit", "300000")
            .expect("save dip");
        harness.run_steps(2);
        let state = loaded_state(&harness.state().shared);
        with_page_mut(&harness.ctx, |page| {
            page.data.settings.spike = Rate::from_ppm(200_000);
            page.data.settings.dip = Rate::from_ppm(200_000);
            page.loaded_state = Some(state);
        });

        harness.get_by_label("Budget None").click();
        harness.run_steps(2);
        harness.get_by_label("500M 500M").click();
        harness.run_steps(2);
        assert!(harness.query_by_label("Budget 500M").is_some());
        let store = &mut harness.state_mut().shared.store;
        assert_eq!(
            store.setting("markets.budget_presets").expect("budget key"),
            Some("0;p0;500M=500000000".to_owned())
        );
        assert_eq!(
            store.setting("markets.spike_limit").expect("spike key"),
            Some("350000".to_owned())
        );
        assert_eq!(
            store.setting("markets.dip_limit").expect("dip key"),
            Some("300000".to_owned())
        );
        assert_eq!(
            store.setting("markets.cargo_presets").expect("cargo key"),
            None
        );
    }

    #[test]
    fn saving_a_hub_cargo_preset_keeps_the_other_markets_settings() {
        let env = env();
        let mut shared = shared(&env);
        let hub = add_hub(&mut shared, "Main", &[]);
        let mut harness = harness(shared);
        harness
            .state_mut()
            .shared
            .store
            .set_setting("markets.spike_limit", "350000")
            .expect("save spike");
        harness
            .state_mut()
            .shared
            .store
            .set_setting("markets.dip_limit", "300000")
            .expect("save dip");
        harness.run_steps(2);
        let state = loaded_state(&harness.state().shared);
        with_page_mut(&harness.ctx, |page| {
            page.data.settings.spike = Rate::from_ppm(200_000);
            page.data.settings.dip = Rate::from_ppm(200_000);
            page.loaded_state = Some(state);
        });

        harness.get_by_label("Cargo 62,500 m³").click();
        harness.run_steps(2);
        type_into(&mut harness, "Other", 0, "80,000");
        harness.key_press(Key::Enter);
        harness.run_steps(2);
        assert!(harness.query_by_label("Save as preset").is_some());
        harness.get_by_label("Save as preset").click();
        harness.run_steps(2);
        let stored_hub = harness.state_mut().shared.store.hub(hub).expect("hub");
        assert_eq!(
            stored_hub.cargo,
            Volume::from_ten_thousandths(80_000 * 10_000)
        );
        let store = &mut harness.state_mut().shared.store;
        assert_eq!(
            store.setting("markets.spike_limit").expect("spike key"),
            Some("350000".to_owned())
        );
        assert_eq!(
            store.setting("markets.dip_limit").expect("dip key"),
            Some("300000".to_owned())
        );
        assert_eq!(
            store.setting("markets.budget_presets").expect("budget key"),
            None
        );
        let (markets, notices) = settings_store::load(&harness.state().shared.store);
        assert!(notices.is_empty());
        assert_eq!(markets.cargo.chosen, Choice::Preset(1));
        assert_eq!(
            markets.cargo.list.last(),
            Some(&crate::kit::presets::Preset {
                name: "80,000 m³".to_owned(),
                value: 80_000,
            })
        );
    }

    #[test]
    fn a_fractional_hub_loads_and_shows_its_exact_cargo_and_budget() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM, MEXALLON], NOW);
        add_hub(&mut shared, "First", &[TRITANIUM]);
        let second = add_hub(&mut shared, "Second", &[MEXALLON]);
        let mut stored = shared.store.hub(second).expect("hub");
        stored.cargo = Volume::from_ten_thousandths(625_005_000);
        stored.budget = Some(Money::parse_isk("62500.5").expect("budget"));
        shared.store.save_hub(&stored).expect("save fractional hub");
        let mut harness = harness(shared);
        assert!(harness.query_by_label("Tritanium").is_some());
        assert!(harness.query_by_label("Cargo 62,500 m³").is_some());

        click_button(&mut harness, "Second");
        assert!(harness.query_by_label("Mexallon").is_some());
        assert!(harness.query_by_label("Tritanium").is_none());
        assert!(harness.query_by_label("Cargo 62,500.5 m³").is_some());
        assert!(harness.query_by_label("Budget 62,500.5").is_some());
        assert!(
            harness
                .query_by_label_contains("Could not load the Markets page:")
                .is_none()
        );
        with_page(&harness.ctx, |page| {
            let hub = page.data.hub.as_ref().expect("the second hub loads");
            assert_eq!(hub.id, second);
            assert_eq!(hub.cargo, Volume::from_ten_thousandths(625_005_000));
            assert_eq!(
                hub.budget,
                Some(Money::parse_isk("62500.5").expect("budget"))
            );
        });
    }

    #[test]
    fn a_failed_page_load_clears_the_hub_stock_sales_and_books() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM], NOW);
        let hub = add_hub(&mut shared, "Main", &[TRITANIUM]);
        let mut harness = harness(shared);
        harness.run_steps(2);
        assert!(harness.query_by_label("Tritanium").is_some());
        let loads = with_page(&harness.ctx, |page| page.data.loads);

        harness
            .state_mut()
            .shared
            .store
            .delete_hub(hub)
            .expect("delete hub");
        harness.run_steps(2);
        assert!(harness.query_by_label("Tritanium").is_none());
        assert!(harness.query_by_label("Sell Into buy orders").is_none());
        assert!(
            harness
                .query_by_label_contains("Could not load the Markets page:")
                .is_some()
        );
        assert!(harness.query_by_label("Retry").is_some());
        with_page(&harness.ctx, |page| {
            assert!(page.data.hub.is_none());
            assert!(page.data.stock.is_empty());
            assert_eq!(page.data.sales, mop_store::hub_sales::Sales::default());
            assert!(page.data.books.is_empty());
            assert!(page.data.details.is_empty());
            assert!(page.data.reads.is_empty());
            assert_eq!(page.data.loads, loads + 1);
        });
        harness.get_by_label("Retry").click();
        harness.run_steps(2);
        assert!(
            harness
                .query_by_label_contains("Could not load the Markets page:")
                .is_some()
        );
        assert!(harness.query_by_label("Tritanium").is_none());
    }

    #[test]
    fn no_books_shows_no_prices_before_the_empty_stock_list() {
        {
            let env = env();
            let mut shared = shared(&env);
            add_hub(&mut shared, "Empty", &[]);
            let harness = harness(shared);
            assert!(harness.query_by_label("No prices yet.").is_some());
            assert!(
                harness
                    .query_by_label("Nothing on the stock list yet. Add items from Explore.")
                    .is_none()
            );
        }
        {
            let env = env();
            let mut shared = shared(&env);
            seed_books(&mut shared, &[TRITANIUM], NOW);
            add_hub(&mut shared, "Empty", &[]);
            let harness = harness(shared);
            assert!(
                harness
                    .query_by_label("Nothing on the stock list yet. Add items from Explore.")
                    .is_some()
            );
            assert!(harness.query_by_label("Open Explore").is_some());
            assert!(harness.query_by_label("No prices yet.").is_none());
        }
    }

    #[test]
    fn a_saved_books_failure_shows_an_error_line_and_retry_loads_again() {
        let env = env();
        let mut shared = shared(&env);
        add_hub(&mut shared, "Main", &[TRITANIUM]);
        shared
            .store
            .set_setting(&format!("markets.saved.{JITA}.{AMARR}"), "junk")
            .expect("bad saved route");
        let mut harness = harness(shared);
        assert!(
            harness
                .query_by_label("Could not read the saved market data.")
                .is_some()
        );
        assert!(harness.query_by_label("Retry").is_some());
        assert_eq!(harness.state().shared.notices.len(), 1);
        harness.run_steps(3);
        assert_eq!(harness.state().shared.notices.len(), 1);

        harness.get_by_label("Sell Into buy orders").click();
        harness.run_steps(3);
        assert!(
            harness
                .query_by_label("Could not read the saved market data.")
                .is_some()
        );
        assert!(harness.query_by_label("Retry").is_some());

        harness.get_by_label("Retry").click();
        harness.run_steps(2);
        assert_eq!(harness.state().shared.notices.len(), 2);
        assert!(
            harness
                .query_by_label("Could not read the saved market data.")
                .is_some()
        );
    }

    #[test]
    fn a_first_hub_read_failure_is_shown_and_retry_opens_the_first_hub() {
        let env = env();
        let mut shared = shared(&env);
        add_hub(&mut shared, "Main", &[]);
        {
            let db = Connection::open(env.data.join("user.sqlite")).expect("the store opens");
            db.execute("ALTER TABLE hubs RENAME TO hubs_off", [])
                .expect("the table is renamed");
        }
        let mut harness = harness(shared);
        assert!(
            harness
                .query_by_label_contains("Could not load the Markets page:")
                .is_some()
        );
        assert!(harness.query_by_label("Retry").is_some());
        assert!(harness.query_by_label("Not saved").is_none());
        assert_eq!(harness.state().shared.notices.len(), 1);

        {
            let db = Connection::open(env.data.join("user.sqlite")).expect("the store opens");
            db.execute("ALTER TABLE hubs_off RENAME TO hubs", [])
                .expect("the table is restored");
        }
        harness.get_by_label("Retry").click();
        harness.run_steps(3);
        assert!(harness.query_all_by_label("Main").count() >= 2);
        assert!(harness.query_by_label("No prices yet.").is_some());
        with_page(&harness.ctx, |page| {
            assert_eq!(page.view, View::Restock);
            assert!(matches!(page.data.active, PageHub::Saved(_)));
        });
    }

    #[test]
    fn one_item_that_was_not_updated_does_not_age_the_header() {
        let env = env();
        let mut shared = shared(&env);
        shared.clock = Box::new(|| NOW);
        seed_books(&mut shared, &[TRITANIUM, MEXALLON], NOW - 60);
        let key = format!("markets.saved.{JITA}.{AMARR}");
        let text = shared.store.setting(&key).expect("read").expect("saved");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
        value["kept"] = serde_json::json!([MEXALLON]);
        shared
            .store
            .set_setting(&key, &value.to_string())
            .expect("the kept item saves");
        let book = |type_id, fetched_at| books::Book {
            type_id,
            fetched_at,
            unit_volume: Volume::default(),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: None,
        };
        let mut data = PageData::default();
        let three_days = 3 * 86_400;
        data.books = vec![book(TRITANIUM, NOW - 60), book(MEXALLON, NOW - three_days)];
        let age = age_text(&shared, &data, 15, 30);
        assert_eq!(
            (age.words.as_str(), age.stale),
            ("Updated 1 min ago", false)
        );
        // With only the old item on screen its own age is shown.
        data.books = vec![book(MEXALLON, NOW - three_days)];
        assert_eq!(age_text(&shared, &data, 15, 30).words, "Updated 72 h ago");
    }

    #[test]
    fn the_header_age_counts_from_the_books_and_is_not_stale_while_the_price_file_is_within_its_limit()
     {
        let env = env();
        let mut shared = shared(&env);
        // Books 120 s old, price file 1,500 s (25 min) old: words come from the books and both
        // limits (900 s and 1,800 s) still hold.
        let data = age_data(&mut shared, NOW - 120, Some(NOW - 1_500));
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Updated 2 min ago".to_owned(),
                stale: false,
                hover: None,
            }
        );
    }

    #[test]
    fn the_header_age_is_stale_when_the_price_file_is_past_its_limit() {
        let env = env();
        let mut shared = shared(&env);
        // Books 120 s old, price file 1,860 s (31 min) old: words still come from the books.
        let data = age_data(&mut shared, NOW - 120, Some(NOW - 1_860));
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Updated 2 min ago".to_owned(),
                stale: true,
                hover: Some("Prices 31 min old".to_owned()),
            }
        );
    }

    #[test]
    fn the_header_age_is_stale_when_the_oldest_book_is_past_its_limit() {
        let env = env();
        let mut shared = shared(&env);
        // 900 s (15 min) exactly is still fresh; 901 s is 15 min 1 s and stale.
        let data = age_data(&mut shared, NOW - 900, Some(NOW - 60));
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Updated 15 min ago".to_owned(),
                stale: false,
                hover: None,
            }
        );
        let data = age_data(&mut shared, NOW - 901, Some(NOW - 60));
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Updated 15 min ago".to_owned(),
                stale: true,
                hover: Some("Order books 15 min old".to_owned()),
            }
        );
    }

    #[test]
    fn the_header_age_hover_names_both_kinds_when_both_are_stale() {
        let env = env();
        let mut shared = shared(&env);
        // Books 1,200 s (20 min) old, price file 2,700 s (45 min) old.
        let data = age_data(&mut shared, NOW - 1_200, Some(NOW - 2_700));
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Updated 20 min ago".to_owned(),
                stale: true,
                hover: Some("Prices 45 min old\nOrder books 20 min old".to_owned()),
            }
        );
    }

    #[test]
    fn with_no_books_the_header_age_counts_from_the_price_file() {
        let env = env();
        let mut shared = shared(&env);
        let data = PageData::default();
        // A 1,560 s (26 min) price file is past the 15 min book limit but within the 30 min
        // prices limit, so no books means it is not stale.
        write_saved_route(&mut shared, &[TRITANIUM], NOW - 1_500, Some(NOW - 1_560));
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Updated 26 min ago".to_owned(),
                stale: false,
                hover: None,
            }
        );
        write_saved_route(&mut shared, &[TRITANIUM], NOW - 1_500, Some(NOW - 1_800));
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Updated 30 min ago".to_owned(),
                stale: false,
                hover: None,
            }
        );
        write_saved_route(&mut shared, &[TRITANIUM], NOW - 1_500, Some(NOW - 1_860));
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Updated 31 min ago".to_owned(),
                stale: true,
                hover: Some("Prices 31 min old".to_owned()),
            }
        );
        write_saved_route(&mut shared, &[TRITANIUM], NOW - 1_500, None);
        assert_eq!(
            age_text(&shared, &data, 15, 30),
            Age {
                words: "Not updated yet".to_owned(),
                stale: false,
                hover: None,
            }
        );
    }

    #[test]
    fn a_budget_with_no_limit_shows_none_and_its_menu_offers_none() {
        let hub_env = env();
        let mut shared_hub = shared(&hub_env);
        add_hub(&mut shared_hub, "Main", &[TRITANIUM]);
        let mut hub_harness = harness(shared_hub);
        assert!(hub_harness.query_by_label("Budget None").is_some());
        assert!(hub_harness.query_by_label("Budget 0").is_none());
        hub_harness.get_by_label("Budget None").click();
        hub_harness.run_steps(2);
        assert_eq!(
            hub_harness
                .query_all_by_label("None")
                .filter(|node| node.accesskit_node().role() == Role::Button)
                .count(),
            1
        );
        assert_eq!(
            hub_harness.query_all_by_label("Main").count(),
            2,
            "the hub tab stays named"
        );

        let pair_env = env();
        let mut pair_harness = harness(shared(&pair_env));
        assert!(pair_harness.query_by_label("Budget None").is_some());
        assert!(pair_harness.query_by_label("Budget 0").is_none());
        pair_harness.get_by_label("Budget None").click();
        pair_harness.run_steps(2);
        assert_eq!(
            pair_harness
                .query_all_by_label("None")
                .filter(|node| node.accesskit_node().role() == Role::Button)
                .count(),
            1
        );
    }

    #[test]
    fn an_unsaved_pair_shows_both_sell_ways_and_its_source_sell_column() {
        let env = env();
        let mut seeded = shared(&env);
        seed_books(&mut seeded, &[TRITANIUM], NOW);
        let harness = harness(seeded);
        assert!(harness.query_by_label("Jita 4-4 sell").is_some());
        assert!(harness.query_by_label("Sell now").is_some());
        assert!(harness.query_by_label("List").is_some());
        assert!(harness.query_by_label("Price Sell now").is_none());
        assert!(harness.query_by_label("Price List").is_none());
    }

    fn column_header_rects(harness: &Harness<'_, Bench>, labels: &[&str]) -> Vec<egui::Rect> {
        labels
            .iter()
            .map(|label| {
                harness
                    .query_all_by_label(label)
                    .filter(|node| node.accesskit_node().role() == Role::Label)
                    .min_by(|left, right| {
                        left.rect()
                            .top()
                            .partial_cmp(&right.rect().top())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap_or_else(|| panic!("no column header {label}"))
                    .rect()
            })
            .collect()
    }

    fn assert_columns_fit(harness: &Harness<'_, Bench>, labels: &[&str]) {
        let rects = column_header_rects(harness, labels);
        let page = harness.ctx.content_rect();
        let card_left = page.left();
        let card_right = page.right();
        for (label, rect) in labels.iter().zip(&rects) {
            assert!(
                rect.left() >= card_left && rect.right() <= card_right,
                "{label} at {rect:?} lies outside the card {card_left}..{card_right}"
            );
            assert!(
                rect.right() - rect.left() > 10.0,
                "{label} has no width at {rect:?}"
            );
        }
        for pair in rects.windows(2) {
            assert!(
                pair[0].right() <= pair[1].left(),
                "columns overlap: {:?} and {:?}",
                pair[0],
                pair[1]
            );
        }
        let last = rects.last().expect("at least one column");
        assert!(
            last.right() <= card_right && last.right() >= card_right - 24.0,
            "the last column {} ends at {} not the card's right padding {card_right}; rects {rects:?}",
            labels.last().copied().unwrap_or(""),
            last.right()
        );
    }

    #[test]
    fn every_column_fits_inside_the_card_at_1280_wide() {
        let env = env();
        let mut seeded = shared(&env);
        seed_books(&mut seeded, &[TRITANIUM], NOW);
        add_hub(&mut seeded, "Main", &[TRITANIUM]);
        let mut harness = harness(seeded);
        assert_columns_fit(
            &harness,
            &[
                "Item",
                "Listed",
                "Price",
                "Sold/day",
                "Days left",
                "To buy",
                "Cost",
                "Sell now",
                "List",
            ],
        );

        click_button(&mut harness, "Explore");
        assert_columns_fit(
            &harness,
            &[
                "Item",
                "Jita 4-4 sell",
                "Sell now",
                "List",
                "Sold/day (Domain)",
                "ISK/m³",
                "Qty",
                "Profit",
            ],
        );

        click_button(&mut harness, "Any pair");
        assert_columns_fit(
            &harness,
            &[
                "Item",
                "Jita 4-4 sell",
                "Sell now",
                "List",
                "Sold/day (Domain)",
                "ISK/m³",
                "Qty",
                "Profit",
            ],
        );
    }

    #[test]
    fn the_page_reads_the_saved_age_limits_on_load_and_when_they_change() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM], NOW - 841);
        shared
            .store
            .set_setting("market_data.book_limit_min", "60")
            .expect("the limit saves");
        shared
            .store
            .set_setting("market_data.price_limit_min", "45")
            .expect("the limit saves");
        let mut harness = harness(shared);
        with_page(&harness.ctx, |page| {
            assert_eq!(page.book_limit_min, 60);
            assert_eq!(page.price_limit_min, 45);
        });
        harness
            .state_mut()
            .shared
            .store
            .set_setting("market_data.book_limit_min", "15")
            .expect("the limit saves");
        harness
            .state_mut()
            .shared
            .store
            .set_setting("market_data.price_limit_min", "30")
            .expect("the limit saves");
        harness.run_steps(2);
        with_page(&harness.ctx, |page| {
            assert_eq!(page.book_limit_min, 15);
            assert_eq!(page.price_limit_min, 30);
        });
    }

    fn seed_week_history(shared: &mut Shared, items: &[TypeId]) {
        let price = Money::parse_isk("5").expect("a price");
        for &type_id in items {
            let rows: Vec<_> = (1..=7)
                .map(|day| {
                    (
                        type_id,
                        mop_market::history::HistoryDay {
                            day: NOW / 86_400 - day,
                            average: price,
                            highest: price,
                            lowest: price,
                            volume: 700,
                            orders: 1,
                        },
                    )
                })
                .collect();
            shared.store.add_day_history(FORGE, &rows).expect("history");
            if FORGE != DOMAIN {
                shared
                    .store
                    .add_day_history(DOMAIN, &rows)
                    .expect("history");
            }
        }
    }

    #[test]
    fn the_freight_chip_shows_not_counted_on_a_new_hub_and_its_menu_closes_on_escape() {
        let env = env();
        let mut shared = shared(&env);
        add_hub(&mut shared, "Main", &[]);
        let mut harness = harness(shared);
        assert!(harness.query_by_label("Freight Not counted").is_some());
        let chip = harness.get_by_label("Freight Not counted").rect();
        assert!(chip.right() <= 1280.0, "{chip:?}");
        harness.get_by_label("Freight Not counted").click();
        harness.run_steps(2);
        for label in ["Self 0", "Own rates –", "Save as service", "Edit services"] {
            assert!(
                harness.query_all_by_label(label).next().is_some(),
                "{label}"
            );
        }
        let edit = harness.get_by_label("Edit services").rect();
        assert!(edit.right() <= 1280.0, "{edit:?}");
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert!(harness.query_by_label("Edit services").is_none());
        assert!(harness.query_by_label("Freight Not counted").is_some());
    }

    #[test]
    fn picking_a_service_changes_rows_and_footer_and_survives_a_restart() {
        let env = env();
        let mut seeded = shared(&env);
        seed_books(&mut seeded, &[TRITANIUM], NOW);
        seed_week_history(&mut seeded, &[TRITANIUM]);
        let hub = add_hub(&mut seeded, "Main", &[TRITANIUM]);
        // These rates make Tritanium lose money: with no margin the freight still has units to charge.
        seeded.store.set_hub_margin(hub, None).expect("no margin");
        let route = seeded
            .store
            .add_route(JITA_SYSTEM, AMARR_SYSTEM)
            .expect("route");
        let service = seeded
            .store
            .add_service(
                route,
                "Alliance courier",
                &mop_core::freight::RateCard {
                    per_m3: Some(Money::parse_isk("300").expect("a rate")),
                    ..mop_core::freight::RateCard::default()
                },
                mop_sde::RouteKind::Shortest,
                None,
            )
            .expect("service");
        let _pushx = seeded
            .store
            .add_service(
                route,
                "PushX",
                &mop_core::freight::RateCard {
                    per_m3: Some(Money::parse_isk("600").expect("a rate")),
                    ..mop_core::freight::RateCard::default()
                },
                mop_sde::RouteKind::Shortest,
                None,
            )
            .expect("service");
        let mut first = harness(seeded);
        with_page(&first.ctx, |page| {
            assert_eq!(page.shown_rows.len(), 1);
            assert_eq!(page.shown_rows[0].units, 1_000);
            assert_eq!(page.inputs.freight, freight::Freight::NotCounted);
        });
        first.get_by_label("Freight Not counted").click();
        first.run_steps(2);
        assert!(first.query_by_label("Alliance courier 3,000").is_some());
        assert!(first.query_by_label("PushX 6,000").is_some());
        first.get_by_label("Alliance courier").click();
        first.run_steps(2);
        assert!(first.query_by_label("Freight Alliance courier").is_some());
        with_page(&first.ctx, |page| {
            assert_eq!(
                page.inputs.freight,
                freight::Freight::Card {
                    name: "Alliance courier".to_owned(),
                    card: mop_core::freight::RateCard {
                        per_m3: Some(Money::parse_isk("300").expect("a rate")),
                        ..mop_core::freight::RateCard::default()
                    },
                    jumps: 0,
                }
            );
            let sep = crate::kit::fmt::Separators::CommaDot;
            let totals = footer::totals(&page.shown_rows, sep, &page.inputs.freight);
            assert_eq!(totals.volume, "10 m³");
            assert_eq!(totals.freight, "3,000");
        });
        let stored = first.state_mut().shared.store.hub(hub).expect("the hub");
        assert_eq!(stored.hauling, mop_store::hubs::Hauling::Service);
        assert_eq!(stored.service, Some(service));
        first.get_by_label("PushX").click();
        first.run_steps(2);
        assert!(first.query_by_label("Freight PushX").is_some());
        first.key_press(Key::Escape);
        first.run_steps(2);
        drop(first);

        let restarted = harness(shared(&env));
        assert!(restarted.query_by_label("Freight PushX").is_some());
        with_page(&restarted.ctx, |page| {
            assert_eq!(page.shown_rows.len(), 1);
            assert_eq!(page.shown_rows[0].units, 1_000);
            let sep = crate::kit::fmt::Separators::CommaDot;
            let totals = footer::totals(&page.shown_rows, sep, &page.inputs.freight);
            assert_eq!(totals.freight, "6,000");
        });
    }

    #[test]
    fn own_rates_typed_on_an_unsaved_pair_save_self_and_bad_rates_change_nothing() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM], NOW);
        seed_week_history(&mut shared, &[TRITANIUM]);
        let mut harness = harness(shared);
        with_page(&harness.ctx, |page| {
            assert!(!page.shown_rows.is_empty());
            assert_eq!(page.data.any_hauling, mop_store::hubs::Hauling::NotCounted);
        });
        let chip = harness.get_by_label("Freight Not counted").rect();
        assert!(chip.right() <= 1280.0, "{chip:?}");
        harness.get_by_label("Freight Not counted").click();
        harness.run_steps(2);
        harness.get_by_label("Own rates").click();
        harness.run_steps(2);
        type_into(&mut harness, "Rate", 0, "10");
        harness.key_press(Key::Enter);
        harness.run_steps(2);
        assert!(harness.query_by_label("Freight Own rates").is_some());
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.any_hauling, mop_store::hubs::Hauling::OwnRates);
            assert_eq!(
                page.data.any_own_rates.per_m3,
                Some(Money::parse_isk("10").expect("a rate"))
            );
            assert_eq!(page.data.any_own_rates.per_jump, None);
            assert!(!page.shown_rows.is_empty());
        });
        type_into(&mut harness, "Rate", 0, "oops");
        harness.key_press(Key::Enter);
        harness.run_steps(2);
        with_page(&harness.ctx, |page| {
            assert_eq!(
                page.data.any_own_rates.per_m3,
                Some(Money::parse_isk("10").expect("a rate"))
            );
            assert_eq!(page.data.any_hauling, mop_store::hubs::Hauling::OwnRates);
        });
        harness.get_by_label("Self").click();
        harness.run_steps(2);
        assert!(harness.query_by_label("Freight Self").is_some());
        with_page(&harness.ctx, |page| {
            assert_eq!(page.data.any_hauling, mop_store::hubs::Hauling::Myself);
            let sep = crate::kit::fmt::Separators::CommaDot;
            let totals = footer::totals(&page.shown_rows, sep, &page.inputs.freight);
            assert_eq!(totals.freight, "0");
        });
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert!(harness.query_by_label("Edit services").is_none());
    }

    #[test]
    fn the_settings_freight_card_previews_the_to_buy_list_and_follows_typed_rates() {
        let env = env();
        let mut shared = shared(&env);
        seed_books(&mut shared, &[TRITANIUM], NOW);
        seed_week_history(&mut shared, &[TRITANIUM]);
        let hub = add_hub(&mut shared, "Main", &[TRITANIUM]);
        // These rates make Tritanium lose money: with no margin the freight still has units to charge.
        shared.store.set_hub_margin(hub, None).expect("no margin");
        let mut stored = shared.store.hub(hub).expect("the hub");
        stored.hauling = mop_store::hubs::Hauling::OwnRates;
        stored.own_rates = mop_core::freight::RateCard {
            per_m3: Some(Money::parse_isk("300").expect("a rate")),
            ..mop_core::freight::RateCard::default()
        };
        shared.store.save_hub(&stored).expect("the hub saves");
        let mut harness = harness(shared);
        click_button(&mut harness, "Hub settings");
        harness.run_steps(2);
        assert_eq!(harness.query_all_by_label("10 m³").count(), 2);
        assert_eq!(harness.query_all_by_label("3,000").count(), 2);
        type_into(&mut harness, "Rate", 0, "600");
        harness.run_steps(2);
        assert_eq!(harness.query_all_by_label("6,000").count(), 1);
        assert_eq!(harness.query_all_by_label("3,000").count(), 1);
    }

    #[test]
    fn the_freight_menu_saves_own_rates_as_a_service_and_closes_outside() {
        let env = env();
        let mut shared = shared(&env);
        let hub = add_hub(&mut shared, "Main", &[TRITANIUM]);
        let mut harness = harness(shared);
        harness.get_by_label("Freight Not counted").click();
        harness.run_steps(2);
        harness.get_by_label("Own rates").click();
        harness.run_steps(2);
        type_into(&mut harness, "Rate", 0, "300");
        harness.key_press(Key::Enter);
        harness.run_steps(2);
        harness.get_by_label("Save as service").click();
        harness.run_steps(2);
        type_into(&mut harness, "Service name", 0, "My Haul");
        click_button(&mut harness, "Save service");
        harness.run_steps(2);
        assert!(harness.query_by_label("Freight My Haul").is_some());
        let state = harness.state_mut();
        let routes = state.shared.store.routes().expect("routes");
        assert_eq!(routes.len(), 1);
        let services = state.shared.store.services(routes[0].id).expect("services");
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].name, "My Haul");
        assert_eq!(
            services[0].card.per_m3,
            Some(Money::parse_isk("300").expect("a rate"))
        );
        let stored = state.shared.store.hub(hub).expect("the hub");
        assert_eq!(stored.hauling, mop_store::hubs::Hauling::Service);
        assert_eq!(stored.service, Some(services[0].id));
        let outside = egui::pos2(700.0, 600.0);
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            });
        }
        harness.run_steps(2);
        assert!(harness.query_by_label("Edit services").is_none());
    }

    #[test]
    fn an_unsaved_pair_uses_the_best_skilled_logged_in_character() {
        use mop_core::fees::Standing;
        use mop_esi::characters::{Character, Login};
        use mop_store::{CharacterStanding, StandingKind};

        let env = env();
        let mut shared = shared(&env);
        seed_pair_with_source_bid(&mut shared);
        for (id, name, accounting, broker) in [
            (9001_u64, "Kessa Dorn", 5_u8, 5_u8),
            (9002_u64, "Tamo Rhul", 0_u8, 0_u8),
        ] {
            shared.session.put_character(Character {
                id,
                name: name.to_owned(),
                scopes: BTreeSet::new(),
                added_at: NOW,
                login: Login::Ok,
            });
            shared
                .store
                .save_character_skills(
                    id,
                    name,
                    &BTreeMap::from([(16_622_u32, accounting), (3_446_u32, broker)]),
                    NOW,
                )
                .expect("skills");
            let standings = [CharacterStanding {
                from: StandingKind::Faction,
                from_id: 500_003,
                standing: Standing::from_hundredths(200).expect("standing"),
            }];
            shared
                .store
                .save_character_standings(id, name, if id == 9001 { &standings } else { &[] }, NOW)
                .expect("standings");
        }
        let mut harness = harness(shared);
        harness.run_steps(2);
        with_page(&harness.ctx, |page| {
            let fees = &page.inputs.fees.sell;
            assert_eq!(fees.settings.accounting, 5);
            assert_eq!(fees.source_label(), "Best skilled");
            assert_eq!(
                fees.skill_line().as_deref(),
                Some(
                    "Kessa Dorn: Accounting V, Broker Relations V, Amarr Empire 2.00, Emperor Family 0.00"
                )
            );
        });
    }

    #[test]
    fn the_saved_history_is_read_again_for_each_range_once_the_download_ends() {
        let ctx = Context::default();
        let held = page_handle(&ctx);
        let mut page = lock(&held);
        page.data.details = BTreeMap::from([(34, books::BookDetail::default())]);
        page.kept_days = 90;
        page.quarter_held = true;
        page.held = Some((20, 99));
        page.loaded_route = Some((JITA, AMARR));

        refresh_quarter(&mut page, true);
        assert_eq!(page.data.quarter, Quarter::Old);
        assert!(page.loaded_route.is_some(), "not while days arrive");
        refresh_quarter(&mut page, false);
        assert_eq!(page.loaded_route, None, "read again");
        page.loaded_route = Some((JITA, AMARR));
        refresh_quarter(&mut page, false);
        assert!(page.loaded_route.is_some(), "once for one range");
        page.held = Some((10, 99));
        refresh_quarter(&mut page, false);
        assert_eq!(page.loaded_route, None, "again when more days came");
        page.data.details = BTreeMap::from([(
            34,
            books::BookDetail {
                quarter_held: true,
                ..books::BookDetail::default()
            },
        )]);
        refresh_quarter(&mut page, false);
        assert_eq!(page.data.quarter, Quarter::Ready);
    }
}
