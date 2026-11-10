//! The app: start-up, the results the worker sends back, and one frame of the window.
//!
//! [`App::new`] opens the two databases, then starts the first-run download or the daily check.
//! Each frame, [`App::show`] takes the results the worker has sent, then draws the menu bar, the
//! status line, and either the first-run screen or the rail and the page.

pub mod assets;
pub mod build;
pub mod characters;
pub mod claims;
pub mod dock;
pub mod empty;
pub mod first_run;
pub mod history;
pub mod images;
pub mod item_panel;
pub mod jobs;
pub mod kit;
pub mod layout;
pub mod net_worth;
pub mod orders;
pub mod rail;
pub mod selection;
pub mod session;
pub mod settings_window;
pub mod setup;
pub mod status;
pub mod stockpiles;
pub mod table;
pub mod theme;
pub mod today;
pub mod what_to_build;
pub mod worker;

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use egui::{
    Context, Key, Modifiers, Sense, Stroke, Ui, ViewportCommand, WidgetInfo, WidgetType, vec2,
};
use egui_dock::{DockState, NodeIndex};
use egui_phosphor::regular;
use mop_esi::character_data::Refreshed;
use mop_esi::error::EsiError;
use mop_esi::industry::{self as esi_industry, IndustryData, IndustryKind};
use mop_market::cache::Http;
use mop_market::fuzzwork::MIN_GAP_SECS;
use mop_sde::{
    Fetch, FetchError, ImportReport, Sde, SdeBuild, SdeError, download_and_import, latest_build,
    needs_update, update_due,
};
use mop_store::{Density, InterfaceSize, Settings, Store};
use mop_update::github::{self, Check};
use mop_update::install::{Target, install};
use mop_update::release::{Platform, Release};
use mop_update::{UpdateError, Version, flow, pending, verify};

use assets::{AssetsPage, AssetsPanel};
use build::{BuildPage, BuildPanel};
use characters::{CharactersPage, CharactersPanel};
use claims::ClaimsState;
use dock::UserNames;
use first_run::{Reply, Startup};
use jobs::{JobsPage, JobsPanel};
use layout::add_to::AddTo;
use layout::files::Files;
use layout::model::{Binding, Layout, PanelRef, Slot};
use layout::user::UserLayouts;
use net_worth::{NetWorthPage, NetWorthPanel};
use orders::{OrdersPage, OrdersPanel};
use rail::{Page, RailAction, Shown};
use selection::Selection;
use session::{EveAccess, Loaded, Session};
use setup::{SetupPage, SetupPanel};
use status::{Action, Notice};
use stockpiles::{StockpilesPage, StockpilesPanel};
use theme::Style;
use what_to_build::WhatToBuildPage;
use worker::{Job, Worker, lock};

const USER_DB: &str = "user.sqlite";
const SDE_DB: &str = "sde.sqlite";
/// Seconds before a kind of industry data is fetched again after a fetch.
const INDUSTRY_RETRY_SECS: i64 = 60;
/// Seconds before a kind of industry data is fetched again after a failed fetch.
const INDUSTRY_ERROR_RETRY_SECS: i64 = 300;
/// The age a fetched kind of industry data is treated as fresh for, when ESI gave no expiry. The
/// Steps total line shows an older age in amber.
pub(crate) const INDUSTRY_AGE_SECS: i64 = 3_600;
/// Character data older than this (one day, in seconds) is worth a warning at start.
const STALE_DATA_SECS: i64 = 86_400;
/// Unix seconds, from the system or a fixed value in tests.
pub type Clock = Box<dyn Fn() -> i64 + Send>;

/// Where the app keeps its files, and the network and the clock it uses.
pub struct AppConfig {
    /// Holds `sde.sqlite` (the game data) and `user.sqlite` (the user's own data).
    pub data_dir: PathBuf,
    /// Holds the download while it is checked and imported.
    pub cache_dir: PathBuf,
    pub fetch: Box<dyn Fetch + Send>,
    pub clock: Clock,
    /// The EVE login and the files next to it: the real one in the app, a fake in tests.
    pub eve: Box<dyn EveAccess>,
    /// The price file's HTTP client: the real one in the app, a fake in tests.
    pub market: Box<dyn mop_market::fuzzwork::BytesHttp + Send + Sync>,
}

/// What a job reports back to the UI thread.
pub enum Event {
    /// The saved character data and jEve's profile, read at start.
    Loaded(Loaded),
    /// The latest-build check finished. `first_run` is true when no game data exists yet.
    Checked {
        first_run: bool,
        result: Result<SdeBuild, FetchError>,
    },
    /// Bytes of a download so far, and the total when the server announced it.
    Progress {
        update: bool,
        done: u64,
        total: Option<u64>,
    },
    /// The saved industry data, read at start; the error text when it could not be read.
    IndustryLoaded(Result<IndustryData, String>),
    /// A refresh of one kind of industry data finished: the copy it worked on, its outcome, and
    /// whether the saved file could not be read before the refresh (so the refresh replaces it).
    Industry {
        kind: IndustryKind,
        data: IndustryData,
        result: Result<Refreshed, EsiError>,
        unreadable: bool,
    },
    /// A download, check and import finished, or failed.
    Finished {
        update: bool,
        build: u64,
        result: Result<ImportReport, FetchError>,
    },
    /// The version check finished; `manual` is true when the player asked for it.
    NewVersion {
        manual: bool,
        result: Result<Check, UpdateError>,
    },
    /// Bytes of the release download so far, and the release's size.
    VersionProgress { done: u64, total: u64 },
    /// The version update finished, or failed before installing; the text says why.
    VersionFinished(Result<(), String>),
}

/// State the pages and the windows share.
pub struct Shared {
    /// The game data, `None` until the first download has been imported.
    pub sde: Option<Sde>,
    pub store: Store,
    pub worker: Worker,
    /// The Forge prices the Build page reads, shared with the Items and the Orders pages.
    pub market: Arc<build::prices::Prices>,
    /// The client for the one global PLEX market, and the notices the price-copy jobs leave for
    /// the next frame, which `net_worth::record::tick` moves into `notices`.
    pub plex_http: Arc<dyn Http + Send + Sync>,
    pub copy_notices: Arc<Mutex<Vec<Notice>>>,
    pub style: Style,
    pub density: Density,
    /// Whether the rail shows icons alone, saved by an earlier run.
    pub rail_icons_only: bool,
    /// Whether the app keeps asking for the login characters and The Forge prices while it is
    /// open, no more often than the market's 15-minute minimum. Saved as `refresh_while_open`.
    pub refresh_while_open: bool,
    /// The data folder, shown on the Settings page.
    pub data_dir: PathBuf,
    pub notices: Vec<Notice>,
    pub clock: Clock,
    /// The characters and their saved data, jEve's profile, and the structure names.
    pub session: Session,
    /// The item, place and character picked on the pages. Not saved.
    pub selection: Selection,
    /// The EVE industry data the Steps table reads: cost indices and adjusted prices.
    pub industry: IndustryData,
    /// The live plan reservations and the running jobs, read by every page.
    pub claims: ClaimsState,
}

impl Shared {
    /// Changes the saved settings. Returns whether the change was saved; a save that fails
    /// becomes an error notice.
    pub fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) -> bool {
        let saved = self.store.settings().and_then(|mut settings| {
            change(&mut settings);
            self.store.save_settings(&settings)
        });
        match saved {
            Ok(()) => true,
            Err(error) => {
                self.notices.push(Notice::error(format!(
                    "Could not save the settings: {error}"
                )));
                false
            }
        }
    }

    /// Saves the hidden columns of the table named `table` under `columns.<table>`. An empty list
    /// clears the key. Returns whether the change was saved; a save that fails becomes an error
    /// notice.
    pub fn save_hidden_columns(&mut self, table: &str, hidden: &[String]) -> bool {
        let key = format!("columns.{table}");
        let text = table::hidden_to_text(hidden);
        let saved = if text.is_empty() {
            self.store.clear_setting(&key)
        } else {
            self.store.set_setting(&key, &text)
        };
        match saved {
            Ok(()) => true,
            Err(error) => {
                self.notices.push(Notice::error(format!(
                    "Could not save the settings: {error}"
                )));
                false
            }
        }
    }

    /// Saves the `Keep refreshing while open` choice under `refresh_while_open`: `"1"` when the
    /// app keeps refreshing while it is open, `"0"` when it does not. Returns whether the choice
    /// was saved; a save that fails becomes an error notice and leaves the saved value alone.
    pub fn save_refresh_while_open(&mut self, on: bool) -> bool {
        let saved = self
            .store
            .set_setting("refresh_while_open", if on { "1" } else { "0" });
        match saved {
            Ok(()) => true,
            Err(error) => {
                self.notices.push(Notice::error(format!(
                    "Could not save the settings: {error}"
                )));
                false
            }
        }
    }
}

/// Saves the open panels of `page` under `panels.<page>`; `None` is no change and saves nothing. A
/// save that fails becomes an error notice.
fn save_panels(cx: &mut Shared, page: &str, text: Option<String>) {
    let Some(text) = text else {
        return;
    };
    if let Err(error) = cx.store.set_setting(&format!("panels.{page}"), &text) {
        cx.notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
}

/// The eight page docks, each shaped by its saved panel list.
struct Docks {
    build: DockState<BuildPanel>,
    assets: DockState<AssetsPanel>,
    net_worth: DockState<NetWorthPanel>,
    orders: DockState<OrdersPanel>,
    jobs: DockState<JobsPanel>,
    characters: DockState<CharactersPanel>,
    stockpiles: DockState<StockpilesPanel>,
    setup: DockState<SetupPanel>,
}

/// Builds every page's dock from its default layout and the panel list saved for it.
fn saved_docks(store: &Store) -> Result<Docks, mop_store::StoreError> {
    Ok(Docks {
        build: dock::with_saved(
            store,
            "build",
            dock::build_layout(),
            &dock::BUILD_PANELS,
            BuildPanel::title,
        )?,
        assets: dock::with_saved(
            store,
            "assets",
            dock::assets_layout(),
            &dock::ASSETS_PANELS,
            AssetsPanel::title,
        )?,
        net_worth: dock::with_saved(
            store,
            "net_worth",
            dock::net_worth_layout(),
            &dock::NET_WORTH_PANELS,
            NetWorthPanel::title,
        )?,
        orders: dock::with_saved(
            store,
            "orders",
            dock::orders_layout(),
            &[OrdersPanel::Orders],
            OrdersPanel::title,
        )?,
        jobs: dock::with_saved(
            store,
            "jobs",
            dock::jobs_layout(),
            &[JobsPanel::IndustryJobs],
            JobsPanel::title,
        )?,
        characters: dock::with_saved(
            store,
            "characters",
            dock::characters_layout(),
            &dock::CHARACTERS_PANELS,
            CharactersPanel::title,
        )?,
        stockpiles: dock::with_saved(
            store,
            "stockpiles",
            dock::stockpiles_layout(),
            &dock::STOCKPILES_PANELS,
            StockpilesPanel::title,
        )?,
        setup: dock::with_saved(
            store,
            "setup",
            dock::setup_layout(),
            &dock::SETUP_PANELS,
            SetupPanel::title,
        )?,
    })
}

/// The egui temp id that holds the text in the `Paste layout` window while it is open.
fn paste_layout_id() -> egui::Id {
    egui::Id::new("paste layout window text")
}

/// Asks the next frame to check for a new version as the player's own request.
pub fn request_new_version_check(ctx: &Context) {
    ctx.data_mut(|data| data.insert_temp(new_version_check_id(), true));
}

/// The egui temp flag a player's version-check request leaves for the next frame.
fn new_version_check_id() -> egui::Id {
    egui::Id::new("new version check asked")
}

/// The arrangement of a shipped page's dock as a player's layout: every tab by its panel's title,
/// a panel this version knows by its key, and one it does not by the title as written. Every slot
/// follows the selection.
fn page_arrangement<P: Copy>(dock: &DockState<P>, title: fn(P) -> &'static str) -> Layout {
    let slots = dock.map_tabs(|panel| {
        let name = title(*panel);
        let panel = layout::panels::panels()
            .iter()
            .find(|info| info.name == name)
            .map_or_else(
                || PanelRef::Unknown(name.to_owned()),
                |info| PanelRef::Known(info.key),
            );
        Slot {
            panel,
            binding: Binding::Follow,
        }
    });
    layout::dock_convert::from_dock(&slots, "")
}

/// The names a player's layout needs for its headers: what is selected to follow, and the name of
/// every pin the layout holds.
struct LayoutNames {
    selected_plan: Option<(i64, String)>,
    selected_stockpile: Option<(i64, String)>,
    pins: Vec<(Binding, String)>,
}

impl LayoutNames {
    /// Reads the selected plan from the Build page, the selected stockpile from the selection, and
    /// the name of every pin in `layout` from the store. A lookup that fails is treated as a missing
    /// plan or stockpile, so a damaged database shows "pinned: deleted" rather than no page.
    fn read(
        layout: &Layout,
        build_page: &BuildPage,
        selection: &Selection,
        store: &mut Store,
    ) -> Self {
        let selected_plan = build_page.selected.and_then(|id| {
            build_page
                .record
                .as_ref()
                .map(|record| (id, record.name.clone()))
        });
        let selected_stockpile = selection
            .stockpile
            .and_then(|id| stockpile_name(store, id).map(|name| (id, name)));
        let mut pins: Vec<(Binding, String)> = Vec::new();
        if let Some(root) = &layout.root {
            for slot in root.slots() {
                if matches!(slot.binding, Binding::Follow)
                    || pins.iter().any(|(pin, _)| *pin == slot.binding)
                {
                    continue;
                }
                let name = match &slot.binding {
                    Binding::Follow => None,
                    Binding::PinPlan(id) => plan_name(store, *id),
                    Binding::PinStockpile(id) => stockpile_name(store, *id),
                };
                if let Some(name) = name {
                    pins.push((slot.binding.clone(), name));
                }
            }
        }
        Self {
            selected_plan,
            selected_stockpile,
            pins,
        }
    }
}

/// The saved plan `id`'s name, or `None` when it is gone or cannot be read.
fn plan_name(store: &mut Store, id: i64) -> Option<String> {
    match store.plan(id) {
        Ok(plan) => plan.map(|plan| plan.name),
        Err(_) => None,
    }
}

/// The saved stockpile `id`'s name, or `None` when it is gone or cannot be read.
fn stockpile_name(store: &mut Store, id: i64) -> Option<String> {
    match store.stockpile(id) {
        Ok(stockpile) => stockpile.map(|stockpile| stockpile.name),
        Err(_) => None,
    }
}

/// The page state a player's layout panel reads, one mutable reference per shipped page that a
/// panel cannot pin. The Build and Stockpiles pages are drawn by their own code, because a pinned
/// panel reads a page of its own.
struct PageStates<'a> {
    assets: &'a mut AssetsPage,
    net_worth: &'a mut NetWorthPage,
    orders: &'a mut OrdersPage,
    jobs: &'a mut JobsPage,
    characters: &'a mut CharactersPage,
    setup: &'a mut SetupPage,
}

/// Draws the panel of a player's layout named by `key`. Only a key in the panel list reaches here,
/// and a key with no shipped panel draws nothing. The Build and Stockpiles panels are drawn by the
/// caller, which picks the page the slot is bound to.
fn show_panel(key: &str, ui: &mut Ui, pages: &mut PageStates, cx: &mut Shared) {
    match key.split_once('.') {
        Some(("assets", _)) => show_assets_panel(key, ui, &mut *pages.assets, cx),
        Some(("net_worth", _)) => show_net_worth_panel(key, ui, &mut *pages.net_worth, cx),
        Some(("orders", _)) => {
            if key == "orders.orders" {
                orders::show(&mut *pages.orders, OrdersPanel::Orders, ui, cx);
            }
        }
        Some(("jobs", _)) => {
            if key == "jobs.industry_jobs" {
                jobs::show(&mut *pages.jobs, JobsPanel::IndustryJobs, ui, cx);
            }
        }
        Some(("characters", _)) => show_characters_panel(key, ui, &mut *pages.characters, cx),
        Some(("setup", _)) => show_setup_panel(key, ui, &mut *pages.setup, cx),
        _ if key == "item" => item_panel::show(ui, cx),
        _ => {}
    }
}

/// The Build page a slot pinned to plan `id` draws: made and loaded the first time the slot is
/// shown, then kept for the session.
fn pinned_plan<'a>(
    pinned: &'a mut HashMap<i64, BuildPage>,
    id: i64,
    cx: &mut Shared,
) -> &'a mut BuildPage {
    pinned.entry(id).or_insert_with(|| {
        let mut page = BuildPage::default();
        page.load(id, cx);
        page
    })
}

/// The Stockpiles page a slot pinned to stockpile `id` draws: made with `open` the first time the
/// slot is shown, then kept for the session. `open` selects the stockpile for the page on show, so
/// the selection it was given is put back.
fn pinned_stockpile<'a>(
    pinned: &'a mut HashMap<i64, StockpilesPage>,
    id: i64,
    cx: &mut Shared,
) -> &'a mut StockpilesPage {
    pinned.entry(id).or_insert_with(|| {
        let mut page = StockpilesPage::default();
        let selected = cx.selection.stockpile;
        page.open(id, cx);
        cx.selection.stockpile = selected;
        page
    })
}

fn show_build_panel(key: &str, ui: &mut Ui, page: &mut BuildPage, cx: &mut Shared) {
    let panel = match key {
        "build.plans" => BuildPanel::Plans,
        "build.steps" => BuildPanel::Steps,
        "build.buy_list" => BuildPanel::BuyList,
        // The pasted stock is a window of the Plan panel, so that panel shows its page.
        "build.plan" | "build.pasted_stock" => BuildPanel::Plan,
        _ => return,
    };
    build::show(page, panel, ui, cx);
}

fn show_assets_panel(key: &str, ui: &mut Ui, page: &mut AssetsPage, cx: &mut Shared) {
    let panel = match key {
        "assets.places" => AssetsPanel::Places,
        "assets.assets" => AssetsPanel::Assets,
        _ => return,
    };
    assets::show(page, panel, ui, cx);
}

fn show_net_worth_panel(key: &str, ui: &mut Ui, page: &mut NetWorthPage, cx: &mut Shared) {
    let panel = match key {
        "net_worth.net_worth" => NetWorthPanel::NetWorth,
        "net_worth.by_character" => NetWorthPanel::ByCharacter,
        "net_worth.right_now" => NetWorthPanel::RightNow,
        _ => return,
    };
    net_worth::show(page, panel, ui, cx);
}

fn show_characters_panel(key: &str, ui: &mut Ui, page: &mut CharactersPage, cx: &mut Shared) {
    let panel = match key {
        "characters.characters" => CharactersPanel::Characters,
        "characters.jeve_data" => CharactersPanel::JeveData,
        _ => return,
    };
    characters::show(page, panel, ui, cx);
}

fn show_setup_panel(key: &str, ui: &mut Ui, page: &mut SetupPage, cx: &mut Shared) {
    let panel = match key {
        "setup.facilities" => SetupPanel::Facilities,
        "setup.freight_services" => SetupPanel::FreightServices,
        "setup.price_history" => SetupPanel::PriceHistory,
        "setup.price_rule" => SetupPanel::PriceRule,
        "setup.structures" => SetupPanel::Structures,
        "setup.fees" => SetupPanel::Fees,
        "setup.invention" => SetupPanel::Invention,
        "setup.display" => SetupPanel::Display,
        _ => return,
    };
    setup::show(page, panel, ui, cx);
}

fn show_stockpiles_panel(key: &str, ui: &mut Ui, page: &mut StockpilesPage, cx: &mut Shared) {
    let panel = match key {
        "stockpiles.stockpiles" => StockpilesPanel::Stockpiles,
        "stockpiles.contents" => StockpilesPanel::Contents,
        _ => return,
    };
    page.show(panel, ui, cx);
}

/// The icon a page entry shows in the icons-only rail.
fn page_icon(page: Page) -> &'static str {
    match page {
        Page::Today => regular::SUN,
        Page::WhatToBuild => regular::COMPASS,
        Page::Build => regular::HAMMER,
        Page::Stockpiles => regular::STACK,
        Page::Assets => regular::PACKAGE,
        Page::NetWorth => regular::CHART_LINE_UP,
        Page::Orders => regular::STOREFRONT,
        Page::Jobs => regular::FACTORY,
        Page::Characters => regular::USERS,
        Page::Setup => regular::GEAR,
    }
}

/// Whether a page entry starts a group, and so has a line above it.
fn page_starts_group(page: Page) -> bool {
    matches!(page, Page::WhatToBuild | Page::Assets | Page::Characters)
}

/// Whether the rail shows icons alone: when the player asked for it, or when the window is
/// narrower than 1,280 points, where the labelled rail no longer leaves the page its room.
fn rail_icons_only(setting: bool, width: f32) -> bool {
    setting || width < 1280.0
}

/// The page's frame: the page background, with the mock-up's padding at the sides and top and
/// bottom.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the theme's page margins are whole points"
)]
fn page_frame(style: &Style) -> egui::Frame {
    egui::Frame::new()
        .fill(style.bg)
        .inner_margin(egui::Margin {
            left: style.sizes.page_margin_x as i8,
            right: style.sizes.page_margin_x as i8,
            top: style.sizes.page_margin_y as i8,
            bottom: style.sizes.page_margin_y as i8,
        })
}

/// Draws the line between groups of rail entries, with space above and below.
fn rail_divider(ui: &mut Ui, style: &Style) {
    ui.add_space(7.0);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        line.x_range(),
        line.center().y,
        Stroke::new(1.0, style.line),
    );
    ui.add_space(7.0);
}

/// Draws one icon-only rail entry, with the page on show's bar when it is selected, and its label
/// as hover text and as its widget label.
fn icon_entry(
    ui: &mut Ui,
    style: &Style,
    content_width: f32,
    icon: &str,
    label: &str,
    hover: &str,
    selected: bool,
) -> egui::Response {
    let size = vec2(content_width, style.sizes.rail_row);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let (fill, text) = rail::entry_colors(style, selected, response.hovered());
    let painter = ui.painter();
    painter.rect_filled(rect, style.control_radius, fill);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icon,
        egui::FontId::proportional(style.sizes.rail_icon),
        text,
    );
    if selected {
        rail::selected_bar(ui, style, rect);
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    response.on_hover_text(hover)
}

/// The size and position of the main window, saved as `"1280x800"` or `"1280x800@100,50"`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WindowGeometry {
    size: egui::Vec2,
    position: Option<egui::Pos2>,
}

impl WindowGeometry {
    /// Reads a saved geometry. Malformed text is no geometry at all.
    fn parse(text: &str) -> Option<Self> {
        let (size_text, position_text) = match text.split_once('@') {
            Some((size, position)) => (size, Some(position)),
            None => (text, None),
        };
        let (width, height) = size_text.split_once('x')?;
        let size = vec2(width.parse().ok()?, height.parse().ok()?);
        if !size.is_finite() || size.x <= 0.0 || size.y <= 0.0 {
            return None;
        }
        let position = match position_text {
            Some(position) => {
                let (x, y) = position.split_once(',')?;
                let position = egui::pos2(x.parse().ok()?, y.parse().ok()?);
                if !position.is_finite() {
                    return None;
                }
                Some(position)
            }
            None => None,
        };
        Some(Self { size, position })
    }

    /// The text form, with the position only when one was saved.
    fn text(&self) -> String {
        match self.position {
            Some(position) => {
                format!(
                    "{}x{}@{},{}",
                    self.size.x, self.size.y, position.x, position.y
                )
            }
            None => format!("{}x{}", self.size.x, self.size.y),
        }
    }
}

/// The commands that put a saved geometry back on the first frame.
fn restore_window(geometry: WindowGeometry) -> Vec<ViewportCommand> {
    let mut commands = vec![ViewportCommand::InnerSize(geometry.size)];
    if let Some(position) = geometry.position {
        commands.push(ViewportCommand::OuterPosition(position));
    }
    commands
}

/// Saves `geometry` under `window`. A save that fails becomes an error notice.
fn save_window(store: &mut Store, notices: &mut Vec<Notice>, geometry: WindowGeometry) {
    let text = geometry.text();
    if let Err(error) = store.set_setting("window", &text) {
        notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
}

/// The window geometry a saved earlier run opens with, `None` when none was saved or the text is
/// malformed.
fn saved_window(store: &Store) -> Result<Option<WindowGeometry>, mop_store::StoreError> {
    Ok(store
        .setting("window")?
        .as_deref()
        .and_then(WindowGeometry::parse))
}

/// The saved settings, the keep-refreshing choice and the window geometry, read once at start.
fn saved_start(
    store: &mut Store,
) -> Result<(Settings, bool, Option<WindowGeometry>), mop_store::StoreError> {
    let settings = store.settings()?;
    let keep_refreshing = store.setting("refresh_while_open")?.as_deref() == Some("1");
    Ok((settings, keep_refreshing, saved_window(store)?))
}

/// The window's current size and position, as the toolkit reports them.
fn window_geometry(ctx: &Context) -> WindowGeometry {
    let (inner, outer) = ctx.input(|input| {
        let viewport = input.viewport();
        (viewport.inner_rect, viewport.outer_rect)
    });
    WindowGeometry {
        size: inner.map_or_else(|| ctx.viewport_rect().size(), |rect| rect.size()),
        position: outer.map(|rect| rect.min),
    }
}

/// When the keep-refreshing setting's first refresh falls due, `None` when the setting is off or
/// the sum overflows (then the refresh is due once the session loads).
fn first_refresh_at(keep_refreshing: bool, now: i64) -> Option<i64> {
    keep_refreshing
        .then_some(now.checked_add(MIN_GAP_SECS))
        .flatten()
}

/// What the app must do before it opens its window, given the update note this start finds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeWindow {
    /// Open the window, showing `notices`; a first start clears the note after the first frame.
    Run {
        notices: Vec<Notice>,
        first_start: bool,
    },
    /// Start `start` instead and exit without opening a window.
    Exit { start: PathBuf },
}

/// The update folder inside the data folder.
fn update_folder(data_dir: &Path) -> PathBuf {
    data_dir.join("update")
}

/// Reads the note and does what this start must do about it: keep the user database for a
/// rollback, put a failed new version back, or report that the old version is running again.
///
/// Errors leave the note as it is and become a notice.
pub fn before_window(
    data_dir: &Path,
    running: Version,
    target: Result<Target, UpdateError>,
) -> BeforeWindow {
    let folder = update_folder(data_dir);
    let note = match pending::read(&folder) {
        Ok(note) => note,
        Err(error) => return failure(&error),
    };
    match pending::start_step(note.as_ref(), running) {
        pending::StartStep::Normal => ordinary(),
        pending::StartStep::Stale => match pending::clear(&folder) {
            Ok(()) => ordinary(),
            Err(error) => failure(&error),
        },
        pending::StartStep::FirstStart => {
            let Some(note) = note else {
                return ordinary();
            };
            match keep_database(data_dir, &folder.join(flow::PREVIOUS_DIR)) {
                Ok(()) => first_start(&folder, &note),
                Err(error) => failure(&error),
            }
        }
        pending::StartStep::RollBack => {
            let Some(note) = note else {
                return ordinary();
            };
            match roll_back(data_dir, &folder, target, &note) {
                Ok(()) => BeforeWindow::Exit {
                    start: note.program,
                },
                Err(error) => failure(&error),
            }
        }
        pending::StartStep::CameBack {
            failed: failed_version,
            back_on,
        } => match pending::clear(&folder) {
            Ok(()) => BeforeWindow::Run {
                notices: vec![Notice::info(format!(
                    "Version {failed_version} did not start, so the app went back to {back_on}."
                ))],
                first_start: false,
            },
            Err(error) => failure(&error),
        },
    }
}

/// An ordinary start: no notices and no update bookkeeping.
fn ordinary() -> BeforeWindow {
    BeforeWindow::Run {
        notices: Vec::new(),
        first_start: false,
    }
}

/// The start-up failure notice; the note stays as it is.
fn failure(error: &UpdateError) -> BeforeWindow {
    BeforeWindow::Run {
        notices: vec![Notice::error(format!("Update: {error}"))],
        first_start: false,
    }
}

/// Copies the user database aside, so a failed first start can put it back. There being no
/// database yet is fine.
fn keep_database(data_dir: &Path, previous: &Path) -> Result<(), UpdateError> {
    let database = data_dir.join(USER_DB);
    if !database.exists() {
        return Ok(());
    }
    fs::create_dir_all(previous).map_err(|error| update_io(previous, &error))?;
    fs::copy(&database, previous.join(USER_DB)).map_err(|error| update_io(&database, &error))?;
    Ok(())
}

/// Marks the installed version as started and asks the window's first frame to clear the note.
fn first_start(folder: &Path, note: &pending::Pending) -> BeforeWindow {
    let mut started = note.clone();
    started.stage = pending::Stage::Starting;
    match pending::write(folder, &started) {
        Ok(()) => BeforeWindow::Run {
            notices: Vec::new(),
            first_start: true,
        },
        Err(error) => failure(&error),
    }
}

/// Puts the kept old program and user database back, then records that the update was rolled back.
fn roll_back(
    data_dir: &Path,
    folder: &Path,
    target: Result<Target, UpdateError>,
    note: &pending::Pending,
) -> Result<(), UpdateError> {
    let target = target?;
    let previous = folder.join(flow::PREVIOUS_DIR);
    let name = target.program().file_name().ok_or_else(|| {
        UpdateError::Io(format!("{}: has no file name", target.program().display()))
    })?;
    install(&previous.join(name), &target, None)?;
    let kept = previous.join(USER_DB);
    if kept.exists() {
        let database = data_dir.join(USER_DB);
        fs::copy(&kept, &database).map_err(|error| update_io(&database, &error))?;
    }
    let mut rolled_back = note.clone();
    rolled_back.stage = pending::Stage::RolledBack;
    rolled_back.restart = false;
    pending::write(folder, &rolled_back)
}

/// Returns the program a restart-for-update note names, once the note no longer asks for one.
/// No note, no restart flag, an unreadable note or a failed rewrite all give `None`.
pub fn after_window(data_dir: &Path) -> Option<PathBuf> {
    let folder = update_folder(data_dir);
    let note = pending::read(&folder).ok()??;
    if !note.restart {
        return None;
    }
    let program = note.program.clone();
    let mut kept = note;
    kept.restart = false;
    pending::write(&folder, &kept).ok()?;
    Some(program)
}

fn update_io(path: &Path, error: &std::io::Error) -> UpdateError {
    UpdateError::Io(format!("{}: {error}", path.display()))
}

/// Starts the image loader on the data folder's `images` folder.
fn start_images(ctx: &Context, data_dir: &Path) {
    images::init(ctx, data_dir.join("images"), Arc::new(images::Ureq::new()));
}

pub struct App {
    ctx: Context,
    shared: Shared,
    sde_path: PathBuf,
    cache_dir: PathBuf,
    startup: Startup,
    /// Set by the Cancel button; the download stops at its next chunk.
    cancel: Arc<AtomicBool>,
    /// The build of the game data in use.
    installed: Option<u64>,
    /// The GitHub version check: whether one runs and whether it must answer a player's request.
    version_check: VersionCheck,
    /// The newest release found, kept for the update window.
    new_release: Option<Release>,
    /// Progress of a background update: bytes done and the total when known.
    update: Option<(u64, Option<u64>)>,
    /// The release update running on the worker, and the newest release's notes window.
    versions: Versions,
    /// Saves the readings of the downloads; the Setup panel reads the history through the shared store.
    recorder: Arc<history::Recorder>,
    events: Receiver<Event>,
    events_tx: Sender<Event>,
    page: Page,
    /// The player's layouts and their file.
    user: UserLayouts,
    /// The layout on show, `None` when a shipped page is.
    layout_shown: Option<usize>,
    /// The `Add to layout…` window and the layout it last used.
    add_to: AddTo,
    /// The plan each pinned plan panel shows, made when the panel is first shown.
    pinned_plans: HashMap<i64, BuildPage>,
    /// The stockpile each pinned stockpile panel shows, made when the panel is first shown.
    pinned_stockpiles: HashMap<i64, StockpilesPage>,
    what_to_build_page: WhatToBuildPage,
    /// The open and save dialogs, and where their layouts come from and go to.
    files: Files,
    build_page: BuildPage,
    build_dock: DockState<BuildPanel>,
    assets_page: AssetsPage,
    assets_dock: DockState<AssetsPanel>,
    net_worth_page: NetWorthPage,
    net_worth_dock: DockState<NetWorthPanel>,
    net_worth_seen: BTreeMap<u64, u64>,
    net_worth_started: bool,
    orders_page: OrdersPage,
    orders_dock: DockState<OrdersPanel>,
    jobs_page: JobsPage,
    jobs_dock: DockState<JobsPanel>,
    characters_page: CharactersPage,
    characters_dock: DockState<CharactersPanel>,
    stockpiles_page: StockpilesPage,
    stockpiles_dock: DockState<StockpilesPanel>,
    setup_page: SetupPage,
    setup_dock: DockState<SetupPanel>,
    /// The saved interface size, shown as the zoom factor.
    interface_size: InterfaceSize,
    /// Whether the saved industry data has been read.
    industry_loaded: bool,
    /// Per kind of industry data: whether a refresh is running and when it may run again.
    industry_timing: IndustryTimings,
    /// When the keep-refreshing setting's next automatic refresh falls due, `None` when one is
    /// due now or nothing is due at all (the setting off leaves it `None`).
    refresh_at: Option<i64>,
    /// The size and position a saved earlier run opens with, sent on the first frame.
    window_restore: Option<WindowGeometry>,
    /// Set by a first start; the end of the next frame removes the update note.
    clear_update_note: bool,
}

/// Whether a GitHub version check is running, and whether a player asked for one while it runs.
#[derive(Debug, Default)]
struct VersionCheck {
    /// Whether a check is running.
    running: bool,
    /// Set by a player's request while a check runs, so that check answers as a manual one.
    answer: bool,
}

/// A release update running on the worker: the version being installed and the bytes so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VersionUpdate {
    version: Version,
    done: u64,
    total: u64,
}

/// The release-update state the app keeps between frames.
#[derive(Debug, Default)]
struct Versions {
    /// The release update running on the worker, once the player chose to install it.
    update: Option<VersionUpdate>,
    /// Whether the newest release's `What's new` window is open.
    whats_new_open: bool,
}

/// What the player chose in the `What's new` window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhatsNewReply {
    Update,
    Later,
}

/// When one kind of industry data may be fetched again, and whether a request is running.
#[derive(Debug, Default, Clone, Copy)]
struct IndustryTiming {
    busy: bool,
    next: i64,
}

#[derive(Debug, Default)]
struct IndustryTimings {
    systems: IndustryTiming,
    prices: IndustryTiming,
}

impl IndustryTimings {
    fn get_mut(&mut self, kind: IndustryKind) -> &mut IndustryTiming {
        match kind {
            IndustryKind::Systems => &mut self.systems,
            IndustryKind::Prices => &mut self.prices,
        }
    }
}

impl App {
    /// Opens the databases and starts the first-run download, or the daily check when the game
    /// data is due for one. Fails only when a database cannot be opened or read. An overflowing
    /// sum leaves the refresh `None`, so it falls due once the session loads.
    pub fn new(ctx: &Context, config: AppConfig) -> Result<Self, Box<dyn Error + Send + Sync>> {
        fs::create_dir_all(&config.data_dir)?;
        fs::create_dir_all(&config.cache_dir)?;
        start_images(ctx, &config.data_dir);
        let now = (config.clock)();
        let (user, layout_notices) = UserLayouts::load(
            config.data_dir.join("layouts.txt"),
            layout::panels::panels(),
            now,
        );
        let opened = Store::open(&config.data_dir.join(USER_DB), now)?;
        let mut notices = fresh_start_notice(opened.started_fresh.as_ref());
        notices.extend(layout_notices);
        let mut store = opened.store;
        let recorder = Arc::new(history::Recorder::open(
            &config.data_dir.join(USER_DB),
            now,
        )?);
        let (settings, keep_refreshing, window_restore) = saved_start(&mut store)?;
        let sde_path = config.data_dir.join(SDE_DB);
        let sde = open_sde(&sde_path)?;
        let installed = sde
            .as_ref()
            .map(Sde::build)
            .transpose()?
            .map(|build| build.number);
        let style = start_style(ctx, settings.interface_size.percent());
        let (docks, (events_tx, events)) = (saved_docks(&store)?, mpsc::channel());
        let mut app = Self {
            ctx: ctx.clone(),
            shared: Shared {
                sde,
                store,
                worker: Worker::spawn(ctx.clone(), config.fetch),
                market: Arc::new(
                    build::prices::Prices::new(config.market).recording(Arc::clone(&recorder)),
                ),
                plex_http: Arc::new(mop_market::http::UreqHttp::new()),
                copy_notices: Arc::new(Mutex::new(Vec::new())),
                style,
                density: settings.density,
                rail_icons_only: settings.rail_icons_only,
                refresh_while_open: keep_refreshing,
                data_dir: config.data_dir,
                notices,
                clock: config.clock,
                session: Session::new(config.eve),
                selection: Selection::default(),
                industry: IndustryData::default(),
                claims: ClaimsState::default(),
            },
            sde_path,
            cache_dir: config.cache_dir,
            startup: Startup::Ready,
            cancel: Arc::new(AtomicBool::new(false)),
            installed,
            update: None,
            versions: Versions::default(),
            version_check: VersionCheck::default(),
            new_release: None,
            recorder,
            events,
            events_tx,
            page: Page::Today,
            user,
            layout_shown: None,
            add_to: AddTo::default(),
            pinned_plans: HashMap::new(),
            pinned_stockpiles: HashMap::new(),
            what_to_build_page: WhatToBuildPage::default(),
            files: Files::native(),
            build_page: BuildPage::default(),
            build_dock: docks.build,
            assets_page: AssetsPage,
            assets_dock: docks.assets,
            net_worth_page: NetWorthPage::default(),
            net_worth_dock: docks.net_worth,
            net_worth_seen: BTreeMap::new(),
            net_worth_started: false,
            orders_page: OrdersPage,
            orders_dock: docks.orders,
            jobs_page: JobsPage,
            jobs_dock: docks.jobs,
            characters_page: CharactersPage,
            characters_dock: docks.characters,
            stockpiles_page: StockpilesPage::default(),
            stockpiles_dock: docks.stockpiles,
            setup_page: SetupPage,
            setup_dock: docks.setup,
            interface_size: settings.interface_size,
            industry_loaded: false,
            industry_timing: IndustryTimings::default(),
            refresh_at: first_refresh_at(keep_refreshing, now),
            window_restore,
            clear_update_note: false,
        };
        app.begin(settings.last_sde_check, now);
        Ok(app)
    }

    /// Starts the session and industry loads, then the first-run download, or the daily check when
    /// the game data is due for one.
    fn begin(&mut self, last_sde_check: Option<i64>, now: i64) {
        self.spawn_session_load();
        self.spawn_industry_load();
        if self.shared.sde.is_none() {
            self.start_first_run();
        } else if update_due(last_sde_check, now) {
            self.spawn_check(false);
        }
    }

    /// The state the pages and windows share, for code that drives the app from outside.
    pub fn shared_mut(&mut self) -> &mut Shared {
        &mut self.shared
    }

    /// Makes `page` the page on show, for code that drives the app from outside.
    pub fn show_page(&mut self, page: Page) {
        self.go_to(page);
    }

    /// Removes the update note at the end of the next frame, once the window is up. A failed
    /// clear becomes a notice.
    pub fn clear_update_note_after_first_frame(&mut self) {
        self.clear_update_note = true;
    }

    /// Removes the note now that the window is up. A failed clear becomes a notice.
    fn clear_note_after_first_frame(&mut self) {
        if let Err(error) = pending::clear(&update_folder(&self.shared.data_dir)) {
            self.shared
                .notices
                .push(Notice::error(format!("Update: {error}")));
        }
    }

    /// Replaces the open and save dialogs, for code that drives the app from outside.
    pub fn set_files(&mut self, files: Files) {
        self.files = files;
    }

    /// Makes `page` the page on show, and takes any player's layout off the screen.
    fn go_to(&mut self, page: Page) {
        self.page = page;
        self.layout_shown = None;
    }

    /// Saves the window's current size and position, so the next run opens it there.
    fn save_window_now(&mut self, ctx: &Context) {
        let geometry = window_geometry(ctx);
        save_window(&mut self.shared.store, &mut self.shared.notices, geometry);
    }

    /// Saves the window when the toolkit says it is closing.
    fn remember_window_if_closing(&mut self, ctx: &Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            self.save_window_now(ctx);
        }
    }

    /// One frame: take the worker's results, then draw.
    pub fn show(&mut self, ui: &mut Ui) {
        if let Some(geometry) = self.window_restore.take() {
            for command in restore_window(geometry) {
                ui.ctx().send_viewport_cmd(command);
            }
        }
        let ctx = ui.ctx().clone();
        self.remember_window_if_closing(&ctx);
        self.drain_events();
        // A player's Settings button leaves this flag for the frame after the click.
        let asked = self
            .ctx
            .data_mut(|data| data.remove_temp::<bool>(new_version_check_id()))
            .unwrap_or(false);
        if asked {
            self.check_for_new_version(true);
        }
        characters::tick(&mut self.shared, &self.ctx);
        // The keep-refreshing setting's own tick: one quiet refresh each time its gap runs out.
        self.refresh_when_due();
        self.refresh_industry_when_due();
        net_worth::record::tick(
            &mut self.shared,
            &mut self.net_worth_seen,
            &mut self.net_worth_started,
        );
        for error in self.recorder.take_errors() {
            self.shared.notices.push(Notice::error(error));
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Comma)) {
            self.go_to(Page::Setup);
        }
        self.zoom_with_keys(ui);
        self.menu_bar(ui);
        self.paste_window(ui);
        self.add_to_layout();
        let activity = self.activity();
        let idle = self.idle_text();
        let characters = status::characters_text(&self.shared.session, (self.shared.clock)());
        let clicked = status::show(
            ui,
            &self.shared.style,
            &mut self.shared.notices,
            activity.as_deref(),
            &idle,
            &characters,
        );
        match clicked {
            Some(Action::Update { build }) => self.start_update(build),
            Some(Action::WhatsNew) => self.versions.whats_new_open = true,
            Some(Action::RestartForUpdate) => self.restart_for_update(),
            Some(Action::RefreshAll) => {
                characters::refresh_all(&mut self.shared, &self.ctx, true);
            }
            None => {}
        }
        self.whats_new(ui);
        match self.startup {
            Startup::Ready => self.pages(ui),
            Startup::Welcome
            | Startup::Checking
            | Startup::Downloading { .. }
            | Startup::Importing { .. }
            | Startup::Cancelled
            | Startup::Failed(_) => self.first_run_screen(ui),
        }
        if let Some((index, notices)) = layout::gallery::show(ui.ctx(), &mut self.user) {
            self.layout_shown = Some(index);
            self.shared.notices.extend(notices);
        }
        table::sync_sorts(&ui.ctx().clone(), &mut self.shared);
        if std::mem::take(&mut self.clear_update_note) {
            self.clear_note_after_first_frame();
        }
    }

    /// Steps the interface size with Ctrl +, Ctrl − and Ctrl 0, then saves it. At 200% Ctrl +
    /// and at 100% Ctrl − and Ctrl 0 do nothing: no notice and no save.
    fn zoom_with_keys(&mut self, ui: &mut Ui) {
        let size = if ui.input_mut(|input| {
            input.consume_key(Modifiers::CTRL, Key::Plus)
                || input.consume_key(Modifiers::CTRL, Key::Equals)
        }) {
            stepped_size(self.interface_size, 1)
        } else if ui.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Minus)) {
            stepped_size(self.interface_size, -1)
        } else if ui.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::Num0)) {
            (self.interface_size != InterfaceSize::P100).then_some(InterfaceSize::P100)
        } else {
            None
        };
        let Some(size) = size else {
            return;
        };
        // The zoom stays for this run even when the save fails; the notice says it was not saved.
        self.interface_size = size;
        ui.ctx().set_zoom_factor(f32::from(size.percent()) / 100.0);
        self.shared
            .change_settings(|settings| settings.interface_size = size);
    }

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::Panel::top("menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open layout file…").clicked() {
                        self.open_layout_file();
                        ui.close();
                    }
                    if ui.button("Paste layout").clicked() {
                        self.ctx.data_mut(|data| {
                            data.insert_temp(paste_layout_id(), String::new());
                        });
                        ui.close();
                    }
                    if ui.button("Layout gallery…").clicked() {
                        layout::gallery::open(ui.ctx());
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Quit").clicked() {
                        let ctx = ui.ctx().clone();
                        self.save_window_now(&ctx);
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                        ui.close();
                    }
                });
                ui.menu_button("View", |ui| {
                    if ui.button("Settings…").clicked() {
                        self.go_to(Page::Setup);
                        ui.close();
                    }
                });
            });
        });
    }

    /// Draws the `Paste layout` window while it is open. `Add` reads the text and closes the
    /// window; `Cancel` closes it and reads nothing.
    fn paste_window(&mut self, ui: &mut Ui) {
        let id = paste_layout_id();
        let Some(mut text) = ui.ctx().data(|data| data.get_temp::<String>(id)) else {
            return;
        };
        let mut add = false;
        let mut cancel = false;
        egui::Window::new("Paste layout")
            .id(egui::Id::new("paste layout window"))
            .collapsible(false)
            .resizable(true)
            .show(ui.ctx(), |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .desired_rows(12)
                        .desired_width(520.0),
                );
                ui.horizontal(|ui| {
                    add = ui.button("Add").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if add {
            self.add_pasted(&text);
            ui.ctx().data_mut(|data| data.remove::<String>(id));
        } else if cancel {
            ui.ctx().data_mut(|data| data.remove::<String>(id));
        } else {
            ui.ctx().data_mut(|data| data.insert_temp(id, text));
        }
    }

    /// Draws the newest release's `What's new` window while it is open, and takes the answer.
    /// `Later` closes the window but keeps the release for a check or the next start to announce.
    fn whats_new(&mut self, ui: &mut Ui) {
        if !self.versions.whats_new_open {
            return;
        }
        let Some(release) = self.new_release.clone() else {
            self.versions.whats_new_open = false;
            return;
        };
        match whats_new_window(ui.ctx(), &release) {
            Some(WhatsNewReply::Update) => {
                self.versions.whats_new_open = false;
                self.start_version_update(release);
            }
            Some(WhatsNewReply::Later) => self.versions.whats_new_open = false,
            None => {}
        }
    }

    /// Reads the update note, asks the next start to restart into the new version, then closes
    /// the window. A missing or unreadable note leaves the window open with an error notice.
    fn restart_for_update(&mut self) {
        let dir = self.shared.data_dir.join("update");
        match pending::read(&dir) {
            Ok(Some(mut note)) => {
                note.restart = true;
                match pending::write(&dir, &note) {
                    Ok(()) => self.ctx.send_viewport_cmd(ViewportCommand::Close),
                    Err(error) => self
                        .shared
                        .notices
                        .push(Notice::error(format!("Could not restart: {error}"))),
                }
            }
            Ok(None) => self.shared.notices.push(Notice::error(
                "Could not restart: the update note is missing",
            )),
            Err(error) => self
                .shared
                .notices
                .push(Notice::error(format!("Could not restart: {error}"))),
        }
    }

    /// Opens the `Add to layout…` window when a panel asked for it, and adds the panel when the
    /// window answers. The page on show and the rail selection stay as they are.
    fn add_to_layout(&mut self) {
        if let Some(name) = dock::take_add_request(&self.ctx) {
            self.add_to.open(&name, layout::panels::panels());
        }
        let selected_plan = self.build_page.selected.and_then(|id| {
            self.build_page
                .record
                .as_ref()
                .map(|record| (id, record.name.as_str()))
        });
        let selected_stockpile = self
            .shared
            .selection
            .stockpile
            .and_then(|id| stockpile_name(&mut self.shared.store, id).map(|name| (id, name)));
        let selected_stockpile = selected_stockpile
            .as_ref()
            .map(|(id, name)| (*id, name.as_str()));
        let Some(outcome) = self.add_to.show(
            &self.ctx,
            &self.user.layouts,
            selected_plan,
            selected_stockpile,
        ) else {
            return;
        };
        let Some(panel) = layout::panels::panels()
            .iter()
            .find(|info| outcome.slot.panel == PanelRef::Known(info.key))
            .map(|info| info.name)
        else {
            return;
        };
        let (_, notice) = layout::add_to::add(&mut self.user.layouts, outcome, panel);
        self.shared.notices.push(notice);
        if let Some(notice) = self.user.save() {
            self.shared.notices.push(notice);
        }
    }

    /// Reads the file the player picked and adds its layout. A file dialog the player cancelled
    /// changes nothing.
    fn open_layout_file(&mut self) {
        let Some(path) = (self.files.open)() else {
            return;
        };
        let taken = self.taken_names();
        let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
        match layout::files::import_file(&path, layout::panels::panels(), &taken) {
            Ok(imported) => self.add_imported(imported),
            Err(notice) => build::state::push_error(&mut self.shared.notices, notice.text),
        }
    }

    /// Reads a layout pasted into the `Paste layout` window and adds it.
    fn add_pasted(&mut self, text: &str) {
        let taken = self.taken_names();
        let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
        match layout::files::import_text(text, layout::panels::panels(), &taken) {
            Ok(imported) => self.add_imported(imported),
            Err(notice) => build::state::push_error(&mut self.shared.notices, notice.text),
        }
    }

    /// Adds an imported layout, shows it, and reports what came in and what was left out.
    fn add_imported(&mut self, imported: layout::files::Imported) {
        let (index, saved) = self.user.push(imported.layout);
        self.layout_shown = Some(index);
        self.shared.notices.extend(imported.notices);
        if let Some(notice) = saved {
            build::state::push_error(&mut self.shared.notices, notice.text);
        }
    }

    /// Every name a new layout may not take: every page label and every layout name.
    fn taken_names(&self) -> Vec<String> {
        let mut taken: Vec<String> = Page::ALL
            .iter()
            .map(|page| page.label().to_owned())
            .collect();
        taken.extend(self.user.names());
        taken
    }

    /// The arrangement of a shipped page's dock as a player's layout.
    fn page_layout(&self, page: Page) -> Layout {
        match page {
            Page::Today | Page::WhatToBuild => Layout {
                name: String::new(),
                root: None,
            },
            Page::Build => page_arrangement(&self.build_dock, BuildPanel::title),
            Page::Assets => page_arrangement(&self.assets_dock, AssetsPanel::title),
            Page::NetWorth => page_arrangement(&self.net_worth_dock, NetWorthPanel::title),
            Page::Orders => page_arrangement(&self.orders_dock, OrdersPanel::title),
            Page::Jobs => page_arrangement(&self.jobs_dock, JobsPanel::title),
            Page::Characters => page_arrangement(&self.characters_dock, CharactersPanel::title),
            Page::Stockpiles => page_arrangement(&self.stockpiles_dock, StockpilesPanel::title),
            Page::Setup => page_arrangement(&self.setup_dock, SetupPanel::title),
        }
    }

    /// Does what a right-click on the rail asked for.
    fn rail_action(&mut self, action: RailAction) {
        match action {
            RailAction::SaveCopy(page) => {
                let arrangement = self.page_layout(page);
                let (index, notice) = self.user.save_copy(page.label(), arrangement);
                self.layout_shown = Some(index);
                if let Some(notice) = notice {
                    build::state::push_error(&mut self.shared.notices, notice.text);
                }
            }
            RailAction::Copy(index) => {
                self.ctx.copy_text(self.user.copy_text(index));
                self.shared.notices.push(Notice::info(
                    "Layout copied. Paste it in Discord or in the app (File > Paste layout).",
                ));
            }
            RailAction::SaveToFile(index) => {
                let (name, text) = self.user.file_text(index);
                if let Some(path) = (self.files.save)(&name) {
                    let notice = layout::files::write_text(&path, &text);
                    self.shared.notices.push(notice);
                }
            }
            RailAction::Rename { index, name } => {
                if let Some(notice) = self.user.rename(index, name) {
                    build::state::push_error(&mut self.shared.notices, notice.text);
                }
            }
            RailAction::Delete(index) => {
                let shown = self.layout_shown;
                if let Some(notice) = self.user.delete(index) {
                    build::state::push_error(&mut self.shared.notices, notice.text);
                }
                self.layout_shown = match shown {
                    Some(shown) if shown == index => {
                        self.page = Page::ALL.first().copied().unwrap_or(Page::Today);
                        None
                    }
                    Some(shown) if shown > index => Some(shown - 1),
                    shown => shown,
                };
            }
        }
    }

    /// Draws the rail and takes the entry the player picked, page or layout.
    fn rail(&mut self, ui: &mut Ui, style: &Style) {
        let width = ui.ctx().content_rect().width();
        if rail_icons_only(self.shared.rail_icons_only, width) {
            self.icons_only_rail(ui, style);
            return;
        }
        let names = self.user.names();
        let mut shown = match self.layout_shown {
            Some(index) => Shown::Layout(index),
            None => Shown::Page(self.page),
        };
        let action = rail::show_with_layouts(ui, style, &mut shown, &names);
        match shown {
            Shown::Page(page) => self.go_to(page),
            Shown::Layout(index) => self.layout_shown = Some(index),
        }
        if let Some(action) = action {
            self.rail_action(action);
        }
    }

    /// Draws the icons-only rail: every page, then the player's layouts, as icons with their labels
    /// on hover. The shipped icons-only rail draws the pages alone, so this one draws the layout
    /// entries too rather than hide them from a player who has that setting on.
    fn icons_only_rail(&mut self, ui: &mut Ui, style: &Style) {
        if let Some(page) = empty::take(ui.ctx()) {
            self.go_to(page);
        }
        let names = self.user.names();
        let mut shown = match self.layout_shown {
            Some(index) => Shown::Layout(index),
            None => Shown::Page(self.page),
        };
        let width = style.rail_narrow;
        let content_width = width
            - egui::Frame::side_top_panel(ui.style())
                .total_margin()
                .sum()
                .x;
        let mut action = None;
        egui::Panel::left("rail")
            .exact_size(width)
            .resizable(false)
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    for entry in Page::ALL {
                        if page_starts_group(entry) {
                            rail_divider(ui, style);
                        }
                        let response = icon_entry(
                            ui,
                            style,
                            content_width,
                            page_icon(entry),
                            entry.label(),
                            entry.title(),
                            shown == Shown::Page(entry),
                        );
                        if response.clicked() {
                            shown = Shown::Page(entry);
                        }
                        response.context_menu(|menu| {
                            if menu.button("Save a copy").clicked() {
                                action = Some(RailAction::SaveCopy(entry));
                                menu.close();
                            }
                        });
                    }
                    if names.is_empty() {
                        return;
                    }
                    rail_divider(ui, style);
                    for (index, name) in names.iter().enumerate() {
                        let response = icon_entry(
                            ui,
                            style,
                            content_width,
                            regular::FOLDER,
                            name,
                            name,
                            shown == Shown::Layout(index),
                        );
                        if response.clicked() {
                            shown = Shown::Layout(index);
                        }
                    }
                });
            });
        match shown {
            Shown::Page(page) => self.go_to(page),
            Shown::Layout(index) => self.layout_shown = Some(index),
        }
        if let Some(action) = action {
            self.rail_action(action);
        }
    }

    fn pages(&mut self, ui: &mut Ui) {
        let style = self.shared.style;
        self.rail(ui, &style);
        if self.show_layout(ui, &style) {
            return;
        }
        let frame = page_frame(&style);
        let panel = egui::CentralPanel::default().frame(frame);
        panel.show(ui, |ui| match self.page {
            Page::Today => {
                if let Some(page) = today::show(ui, &mut self.shared) {
                    self.go_to(page);
                }
            }
            Page::WhatToBuild => self.show_what_to_build(ui),
            Page::Build => {
                let text = dock::show_page(
                    ui,
                    &style,
                    "build",
                    &dock::BUILD_PANELS,
                    &mut self.build_dock,
                    BuildPanel::title,
                    |ui, panel| build::show(&mut self.build_page, panel, ui, &mut self.shared),
                );
                save_panels(&mut self.shared, "build", text);
            }
            Page::Assets => {
                let text = dock::show_page(
                    ui,
                    &style,
                    "assets",
                    &dock::ASSETS_PANELS,
                    &mut self.assets_dock,
                    AssetsPanel::title,
                    |ui, panel| assets::show(&mut self.assets_page, panel, ui, &mut self.shared),
                );
                save_panels(&mut self.shared, "assets", text);
            }
            Page::NetWorth => {
                let text = dock::show_page(
                    ui,
                    &style,
                    "net_worth",
                    &dock::NET_WORTH_PANELS,
                    &mut self.net_worth_dock,
                    NetWorthPanel::title,
                    |ui, panel| {
                        net_worth::show(&mut self.net_worth_page, panel, ui, &mut self.shared);
                    },
                );
                save_panels(&mut self.shared, "net_worth", text);
            }
            Page::Orders => dock::show_locked(
                ui,
                &style,
                &mut self.orders_dock,
                OrdersPanel::title,
                |ui, panel| orders::show(&mut self.orders_page, panel, ui, &mut self.shared),
            ),
            Page::Jobs => dock::show_locked(
                ui,
                &style,
                &mut self.jobs_dock,
                JobsPanel::title,
                |ui, panel| jobs::show(&mut self.jobs_page, panel, ui, &mut self.shared),
            ),
            Page::Characters => {
                let text = dock::show_page(
                    ui,
                    &style,
                    "characters",
                    &dock::CHARACTERS_PANELS,
                    &mut self.characters_dock,
                    CharactersPanel::title,
                    |ui, panel| {
                        characters::show(&mut self.characters_page, panel, ui, &mut self.shared);
                    },
                );
                save_panels(&mut self.shared, "characters", text);
            }
            Page::Stockpiles => {
                self.show_stockpiles(ui, &style);
                self.open_built_plan();
            }
            Page::Setup => {
                let text = dock::show_page(
                    ui,
                    &style,
                    "setup",
                    &dock::SETUP_PANELS,
                    &mut self.setup_dock,
                    SetupPanel::title,
                    |ui, panel| setup::show(&mut self.setup_page, panel, ui, &mut self.shared),
                );
                save_panels(&mut self.shared, "setup", text);
            }
        });
        // The inspector floats over the page, so it is drawn after the panels that fill it.
        if matches!(self.page, Page::Build | Page::Assets | Page::Stockpiles) {
            item_panel::inspector(ui, &mut self.shared);
        }
    }

    /// Draws the What could I build? page and follows a page its buttons ask for.
    fn show_what_to_build(&mut self, ui: &mut Ui) {
        if let Some(page) = what_to_build::show(ui, &mut self.what_to_build_page, &mut self.shared)
        {
            self.go_to(page);
        }
    }

    /// Draws the player's layout on show, when there is one that still exists, and says whether it
    /// did. A layout the rail no longer lists shows the page it was hiding.
    fn show_layout(&mut self, ui: &mut Ui, style: &Style) -> bool {
        let Some(index) = self.layout_shown else {
            return false;
        };
        if index >= self.user.layouts.len() {
            self.layout_shown = None;
            return false;
        }
        self.user_layout(ui, index, style);
        true
    }

    /// Draws the player's layout at `index`. A panel that follows the selection shows its shipped
    /// page's state; a panel pinned to a plan or stockpile shows a page of its own, kept for the
    /// session.
    fn user_layout(&mut self, ui: &mut Ui, index: usize, style: &Style) {
        let Some(layout) = self.user.layouts.get(index) else {
            return;
        };
        let names = LayoutNames::read(
            layout,
            &self.build_page,
            &self.shared.selection,
            &mut self.shared.store,
        );
        let pin_name = |binding: &Binding| {
            names
                .pins
                .iter()
                .find(|(pin, _)| pin == binding)
                .map(|(_, name)| name.clone())
        };
        let user_names = UserNames {
            selected_plan: names
                .selected_plan
                .as_ref()
                .map(|(id, name)| (*id, name.as_str())),
            selected_stockpile: names
                .selected_stockpile
                .as_ref()
                .map(|(id, name)| (*id, name.as_str())),
            pin_name: &pin_name,
        };
        if layout.root.is_none() {
            // The conversion gives a layout with no panel a leaf with no tabs, which the dock draws
            // as a blank leaf. The empty-layout text needs a dock with no node at all.
            let mut dock = DockState::new(Vec::new());
            dock.main_surface_mut().remove_leaf(NodeIndex::root());
            dock::show_user(
                ui,
                style,
                &mut dock,
                layout::panels::panels(),
                &user_names,
                |_, _| {},
            );
            return;
        }
        let mut pages = PageStates {
            assets: &mut self.assets_page,
            net_worth: &mut self.net_worth_page,
            orders: &mut self.orders_page,
            jobs: &mut self.jobs_page,
            characters: &mut self.characters_page,
            setup: &mut self.setup_page,
        };
        let notice = self.user.show(index, ui, style, &user_names, |ui, slot| {
            let PanelRef::Known(key) = &slot.panel else {
                return;
            };
            let key = *key;
            match &slot.binding {
                Binding::PinPlan(id) => {
                    let page = pinned_plan(&mut self.pinned_plans, *id, &mut self.shared);
                    show_build_panel(key, ui, page, &mut self.shared);
                }
                Binding::PinStockpile(id) => {
                    let page = pinned_stockpile(&mut self.pinned_stockpiles, *id, &mut self.shared);
                    // The Contents panel reads the selection, so a pinned page lends it the
                    // stockpile it shows and the page on show gets the selection back.
                    let selected = self.shared.selection.stockpile;
                    self.shared.selection.stockpile = Some(*id);
                    show_stockpiles_panel(key, ui, page, &mut self.shared);
                    self.shared.selection.stockpile = selected;
                }
                Binding::Follow => match key.split_once('.') {
                    Some(("build", _)) => {
                        show_build_panel(key, ui, &mut self.build_page, &mut self.shared);
                    }
                    Some(("stockpiles", _)) => {
                        show_stockpiles_panel(key, ui, &mut self.stockpiles_page, &mut self.shared);
                    }
                    _ => show_panel(key, ui, &mut pages, &mut self.shared),
                },
            }
        });
        if let Some(notice) = notice {
            build::state::push_error(&mut self.shared.notices, notice.text);
        }
    }

    fn show_stockpiles(&mut self, ui: &mut Ui, style: &Style) {
        let text = dock::show_page(
            ui,
            style,
            "stockpiles",
            &dock::STOCKPILES_PANELS,
            &mut self.stockpiles_dock,
            StockpilesPanel::title,
            |ui, panel| {
                self.stockpiles_page.show(panel, ui, &mut self.shared);
            },
        );
        save_panels(&mut self.shared, "stockpiles", text);
        self.stockpiles_page.show_windows(ui, &mut self.shared);
    }

    /// Opens the plan a `Build what is short` click made, once the Stockpiles page has been drawn.
    /// A request skips a plan already on screen, so that one is loaded directly; a plan with
    /// unsaved edits asks about leaving first.
    fn open_built_plan(&mut self) {
        let Some(id) = self.stockpiles_page.open_plan.take() else {
            return;
        };
        self.go_to(Page::Build);
        if self.build_page.selected == Some(id) {
            if self.build_page.dirty {
                self.build_page.dialog =
                    Some(build::state::Dialog::Leave(build::state::Next::Select(id)));
            } else {
                self.build_page.load(id, &mut self.shared);
            }
        } else {
            self.build_page
                .request(build::state::Next::Select(id), &mut self.shared);
        }
    }

    fn first_run_screen(&mut self, ui: &mut Ui) {
        let style = self.shared.style;
        let reply = egui::CentralPanel::default()
            .show(ui, |ui| first_run::show(ui, &style, &self.startup))
            .inner;
        match reply {
            Some(Reply::Cancel) => self.cancel.store(true, Ordering::Relaxed),
            Some(Reply::TryAgain) => self.start_first_run(),
            Some(Reply::TryWithoutLogin) => {
                self.startup = Startup::Ready;
                self.go_to(Page::Build);
            }
            Some(Reply::ImportFromJeve) => {
                self.startup = Startup::Ready;
                self.go_to(Page::Characters);
            }
            None => {}
        }
    }

    /// The activity text shown in the status line while a background update runs. A game-data
    /// update shows first; a release update shows only while no game-data update runs.
    fn activity(&self) -> Option<String> {
        if let Some((done, total)) = self.update {
            return Some(format!(
                "Updating game data: {}",
                first_run::progress_text(done, total)
            ));
        }
        self.versions.update.map(|running| {
            format!(
                "Downloading version {}: {}",
                running.version,
                first_run::progress_text(running.done, Some(running.total))
            )
        })
    }

    /// The idle text of the status line: the age of the oldest market price held, when there is one.
    fn idle_text(&self) -> String {
        match self.shared.market.published_at() {
            Some(published) => {
                let now = (self.shared.clock)();
                format!(
                    "Market data: oldest {}",
                    // A floor at 0 is meant here: a publish time in the future shows as an age of zero.
                    build::prices::age_text(now.saturating_sub(published))
                )
            }
            None => status::IDLE_TEXT.to_owned(),
        }
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.apply(event);
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Loaded(loaded) => self.loaded(loaded),
            Event::Checked { first_run, result } => self.checked(first_run, result),
            Event::IndustryLoaded(result) => self.industry_loaded(result),
            Event::Industry {
                kind,
                data,
                result,
                unreadable,
            } => self.industry_refreshed(kind, &data, result, unreadable),
            Event::Progress {
                update,
                done,
                total,
            } => self.progress(update, done, total),
            Event::Finished {
                update,
                build,
                result,
            } => self.finished(update, build, result),
            Event::NewVersion { manual, result } => self.new_version(manual, result),
            Event::VersionProgress { done, total } => self.version_progress(done, total),
            Event::VersionFinished(result) => self.version_finished(result),
        }
    }

    /// Takes the start-up read: the login characters with their data, jEve's profile, and the
    /// typed names. Warns once when the oldest data is a day old or more. Fetches nothing.
    fn loaded(&mut self, loaded: Loaded) {
        let saved_ok = loaded.saved.is_ok();
        match loaded.saved {
            Ok(saved) => {
                self.shared.session.set_saved(saved);
                let now = (self.shared.clock)();
                if let Some(oldest) = self.shared.session.oldest_fetch() {
                    // A floor at 0 is meant here: a fetch time in the future (clock set back) gives a
                    // very small or zero age, which is the right answer, not an error.
                    let age = now.saturating_sub(oldest);
                    if age > STALE_DATA_SECS {
                        self.shared.notices.push(Notice::info(format!(
                            "Character data is {} old. Refresh it on the Characters page.",
                            build::prices::age_text(age)
                        )));
                    }
                }
            }
            Err(error) => {
                self.shared.session.clear();
                self.shared.notices.push(Notice::error(format!(
                    "Could not read the saved character data: {error}"
                )));
            }
        }
        match loaded.jeve {
            // With the saved data unreadable the pages show no characters at all, jEve's included.
            Ok(jeve) if saved_ok => self.shared.session.set_jeve(jeve),
            Ok(_) => {}
            Err(error) => self.shared.notices.push(Notice::error(format!(
                "Could not read jEve's data file: {error}"
            ))),
        }
        match self.shared.store.structure_names() {
            Ok(typed) => self.shared.session.set_typed_names(typed),
            Err(error) => self.shared.notices.push(Notice::error(format!(
                "Could not read the typed structure names: {error}"
            ))),
        }
        self.shared.session.mark_loaded();
        // The one automatic refresh: characters and prices are asked once, when the saved session
        // has loaded. After this only a player's button or a finished login asks again.
        characters::refresh_all(&mut self.shared, &self.ctx, false);
    }

    fn checked(&mut self, first_run: bool, result: Result<SdeBuild, FetchError>) {
        match result {
            Ok(latest) => {
                self.record_check();
                if first_run {
                    self.startup = Startup::Downloading {
                        build: latest.number,
                        done: 0,
                        total: None,
                    };
                    self.spawn_download(latest.number, false, Arc::clone(&self.cancel));
                } else if needs_update(self.installed, latest.number) {
                    self.shared.notices.push(
                        Notice::info(format!("Game data build {} is available.", latest.number))
                            .with_action(Action::Update {
                                build: latest.number,
                            }),
                    );
                }
            }
            Err(error) if first_run => {
                self.fail(format!("Could not get the game data: {error}"));
            }
            Err(error) => {
                self.shared.notices.push(Notice::error(format!(
                    "Could not check for new game data: {error}"
                )));
            }
        }
    }

    /// Saves the time of the check, so the next one waits a day.
    fn record_check(&mut self) {
        let now = (self.shared.clock)();
        self.shared
            .change_settings(|settings| settings.last_sde_check = Some(now));
    }

    fn progress(&mut self, update: bool, done: u64, total: Option<u64>) {
        if update {
            self.update = Some((done, total));
        } else if let Startup::Downloading { build, .. } = self.startup {
            self.startup = if total.is_some_and(|total| done >= total) {
                Startup::Importing { build }
            } else {
                Startup::Downloading { build, done, total }
            };
        }
    }

    fn finished(&mut self, update: bool, build: u64, result: Result<ImportReport, FetchError>) {
        if update {
            self.update = None;
        }
        match result {
            Ok(_) => match Sde::open(&self.sde_path) {
                Ok(sde) => {
                    self.shared.sde = Some(sde);
                    self.installed = Some(build);
                    if update {
                        self.shared
                            .notices
                            .push(Notice::info(format!("Game data updated to build {build}.")));
                    } else {
                        self.startup = Startup::Welcome;
                    }
                }
                Err(error) if update => {
                    self.shared.notices.push(Notice::error(format!(
                        "Could not open the game data: {error}"
                    )));
                }
                Err(error) => {
                    self.fail(format!("Could not open the game data: {error}"));
                }
            },
            Err(FetchError::Cancelled) if !update => self.startup = Startup::Cancelled,
            Err(error) if update => {
                self.shared.notices.push(Notice::error(format!(
                    "Could not update the game data: {error}"
                )));
            }
            Err(error) => self.fail(format!("Could not get the game data: {error}")),
        }
    }

    /// The first-run screen shows the error, and the status line shows it as an error too.
    fn fail(&mut self, text: String) {
        self.shared.notices.push(Notice::error(text.clone()));
        self.startup = Startup::Failed(text);
    }

    fn start_first_run(&mut self) {
        self.cancel = Arc::new(AtomicBool::new(false));
        self.startup = Startup::Checking;
        self.spawn_check(true);
    }

    fn start_update(&mut self, build: u64) {
        self.update = Some((0, None));
        self.spawn_download(build, true, Arc::new(AtomicBool::new(false)));
    }

    /// Downloads, checks and installs `release` on the worker. A second request while one runs
    /// does nothing.
    fn start_version_update(&mut self, release: Release) {
        if self.versions.update.is_some() {
            return;
        }
        self.versions.update = Some(VersionUpdate {
            version: release.version,
            done: 0,
            total: 0,
        });
        let fetch = self.shared.worker.fetch();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let update_dir = self.shared.data_dir.join("update");
        let job: Job = Box::new(move || {
            let result = install_version(
                &**lock(&fetch),
                &release,
                &update_dir,
                &mut |done, total| {
                    notify(&tx, &ctx, Event::VersionProgress { done, total });
                },
            );
            notify(&tx, &ctx, Event::VersionFinished(result));
        });
        if !self.shared.worker.run(job) {
            // The worker's thread is gone, so no event will come to clear the flag.
            self.versions.update = None;
        }
    }

    fn version_progress(&mut self, done: u64, total: u64) {
        if let Some(running) = self.versions.update.as_mut() {
            running.done = done;
            running.total = total;
        }
    }

    /// Takes the install's answer: the success offers a restart, and a failure says why.
    fn version_finished(&mut self, result: Result<(), String>) {
        let Some(running) = self.versions.update.take() else {
            return;
        };
        match result {
            Ok(()) => self.shared.notices.push(
                Notice::info(format!(
                    "Version {} is installed. Restart to use it.",
                    running.version
                ))
                .with_action(Action::RestartForUpdate),
            ),
            Err(text) => self.shared.notices.push(Notice::error(format!(
                "Could not update to {}: {text}",
                running.version
            ))),
        }
    }

    /// Reads the saved character data and jEve's profile on the worker.
    fn spawn_session_load(&self) {
        let eve = self.shared.session.eve();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let data_dir = self.shared.data_dir.clone();
        let job: Job = Box::new(move || {
            let loaded = session::load(&**session::lock_eve(&eve), &data_dir);
            notify(&tx, &ctx, Event::Loaded(loaded));
        });
        self.shared.worker.run(job);
    }

    /// Reads the saved industry data on the worker. Refreshes wait for it.
    fn spawn_industry_load(&self) {
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let dir = self.shared.data_dir.join("esi");
        let job: Job = Box::new(move || {
            let loaded = esi_industry::load_industry(&dir).map_err(|error| error.to_string());
            notify(&tx, &ctx, Event::IndustryLoaded(loaded));
        });
        self.shared.worker.run(job);
    }

    /// Asks for every login character and The Forge prices again when the keep-refreshing setting
    /// is on, the session has loaded, and the market's 15-minute gap since the last ask has run
    /// out. The ask is not the player's, so a price answer that is too soon stays quiet. While the
    /// choice is off nothing is due and the old time is dropped, so a choice turned back on asks
    /// on the next frame instead of waiting out the gap it had left.
    fn refresh_when_due(&mut self) {
        if !self.shared.refresh_while_open {
            self.refresh_at = None;
            return;
        }
        if !self.shared.session.loaded() {
            return;
        }
        let now = (self.shared.clock)();
        if now < self.refresh_at.unwrap_or(now) {
            return;
        }
        // An overflowing sum leaves `None`, which is due again next frame.
        self.refresh_at = now.checked_add(MIN_GAP_SECS);
        characters::refresh_all(&mut self.shared, &self.ctx, false);
    }

    /// Starts a refresh of the industry kinds that are due, while a plan is shown on the Build
    /// page. One refresh per kind at a time; nothing is requested before the saved data is read.
    fn refresh_industry_when_due(&mut self) {
        if !self.industry_loaded
            || !matches!(self.page, Page::Build)
            || self.build_page.record.is_none()
        {
            return;
        }
        let now = (self.shared.clock)();
        for kind in [IndustryKind::Systems, IndustryKind::Prices] {
            let timing = *self.industry_timing.get_mut(kind);
            if timing.busy || now < timing.next {
                continue;
            }
            let expiry = match kind {
                IndustryKind::Systems => self
                    .shared
                    .industry
                    .systems
                    .as_ref()
                    .map(|fetched| fetched.next_refresh(INDUSTRY_AGE_SECS)),
                IndustryKind::Prices => self
                    .shared
                    .industry
                    .prices
                    .as_ref()
                    .map(|fetched| fetched.next_refresh(INDUSTRY_AGE_SECS)),
            };
            let due = match expiry {
                None | Some(Err(_)) => true,
                Some(Ok(at)) => at <= now,
            };
            if due {
                self.spawn_industry_refresh(kind, now);
            }
        }
    }

    /// One job for one kind of industry data.
    fn spawn_industry_refresh(&mut self, kind: IndustryKind, now: i64) {
        self.industry_timing.get_mut(kind).busy = true;
        let eve = self.shared.session.eve();
        let mut data = self.shared.industry.clone();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let dir = self.shared.data_dir.join("esi");
        let job: Job = Box::new(move || {
            // Read before the refresh saves over the file, so a corrupt file can be reported.
            let unreadable = esi_industry::load_industry(&dir).is_err();
            let result = session::lock_eve(&eve).refresh_industry(&mut data, kind, now);
            notify(
                &tx,
                &ctx,
                Event::Industry {
                    kind,
                    data,
                    result,
                    unreadable,
                },
            );
        });
        self.shared.worker.run(job);
    }

    fn industry_loaded(&mut self, result: Result<IndustryData, String>) {
        self.industry_loaded = true;
        match result {
            Ok(data) => self.shared.industry = data,
            Err(error) => self.shared.notices.push(Notice::error(format!(
                "Could not read the saved industry data: {error}"
            ))),
        }
    }

    fn industry_refreshed(
        &mut self,
        kind: IndustryKind,
        data: &IndustryData,
        result: Result<Refreshed, EsiError>,
        unreadable: bool,
    ) {
        let now = (self.shared.clock)();
        let timing = self.industry_timing.get_mut(kind);
        timing.busy = false;
        match result {
            Ok(Refreshed::Fetched) => {
                match kind {
                    IndustryKind::Systems => self.shared.industry.systems.clone_from(&data.systems),
                    IndustryKind::Prices => self.shared.industry.prices.clone_from(&data.prices),
                }
                if unreadable {
                    self.shared.notices.push(Notice::error(
                        "The saved industry data could not be read and was replaced with fresh data.",
                    ));
                }
                // Cannot saturate: `now` is a Unix time in seconds, and adding 60 cannot reach i64::MAX.
                timing.next = now.saturating_add(INDUSTRY_RETRY_SECS);
            }
            // Never ask again before the retry interval, even when the answer says `now`: a
            // request answered with `now` would otherwise be asked again on every frame.
            Ok(Refreshed::NotYet { until }) => {
                // Cannot saturate: `now` is a Unix time in seconds, and adding 60 cannot reach i64::MAX.
                timing.next = until.max(now.saturating_add(INDUSTRY_RETRY_SECS));
            }
            Err(EsiError::RateLimited {
                retry_after_seconds,
            }) => {
                self.shared.notices.push(Notice::error(format!(
                    "EVE industry data paused for {retry_after_seconds} s (ESI rate limit)."
                )));
                // Cannot saturate: `now` is a Unix time in seconds, and adding 300 cannot reach i64::MAX.
                timing.next = now.saturating_add(INDUSTRY_ERROR_RETRY_SECS);
            }
            Err(error) => {
                self.shared.notices.push(Notice::error(format!(
                    "Could not get EVE industry data: {error}"
                )));
                // Cannot saturate: `now` is a Unix time in seconds, and adding 300 cannot reach i64::MAX.
                timing.next = now.saturating_add(INDUSTRY_ERROR_RETRY_SECS);
            }
        }
    }

    /// Asks GitHub in the background whether a newer release exists. A player's request while a
    /// check runs starts nothing and makes that check answer as a manual one.
    pub fn check_for_new_version(&mut self, manual: bool) {
        if self.version_check.running {
            if manual {
                self.version_check.answer = true;
            }
            return;
        }
        self.version_check.running = true;
        let fetch = self.shared.worker.fetch();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let job: Job = Box::new(move || {
            let result = Version::parse(settings_window::VERSION)
                .and_then(|running| github::check(&**lock(&fetch), running));
            notify(&tx, &ctx, Event::NewVersion { manual, result });
        });
        if !self.shared.worker.run(job) {
            // The worker's thread is gone, so no event will come to clear the flag.
            self.version_check.running = false;
        }
    }

    /// Asks at start unless the saved `new_version_check` setting is `"0"`. A failed read counts
    /// as on: a player who never chose sees the news, and one who turned it off does not.
    pub fn check_for_new_version_at_start(&mut self) {
        let on = self
            .shared
            .store
            .setting("new_version_check")
            .map(|value| value.as_deref() != Some("0"))
            .unwrap_or(true);
        if on {
            self.check_for_new_version(false);
        }
    }

    /// Takes a finished check. The player's own request always answers; the automatic one speaks
    /// only of news it has not already shown.
    fn new_version(&mut self, manual: bool, result: Result<Check, UpdateError>) {
        let manual = manual || self.version_check.answer;
        self.version_check = VersionCheck::default();
        match result {
            Ok(Check::Newer(release)) => {
                let already = self
                    .new_release
                    .as_ref()
                    .is_some_and(|found| found.version == release.version);
                if manual || !already {
                    self.shared.notices.push(
                        Notice::info(format!(
                            "Version {} is out (you have {}).",
                            release.version,
                            settings_window::VERSION
                        ))
                        .with_action(Action::WhatsNew),
                    );
                }
                self.new_release = Some(release);
            }
            Ok(Check::UpToDate { .. } | Check::NoRelease) => {
                if manual {
                    self.shared.notices.push(Notice::info(format!(
                        "You have the newest version, {}.",
                        settings_window::VERSION
                    )));
                }
            }
            Err(error) => {
                if manual {
                    self.shared.notices.push(Notice::error(format!(
                        "Could not check for a new version: {error}"
                    )));
                }
            }
        }
    }

    fn spawn_check(&self, first_run: bool) {
        let fetch = self.shared.worker.fetch();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let job: Job = Box::new(move || {
            let result = latest_build(&**lock(&fetch));
            notify(&tx, &ctx, Event::Checked { first_run, result });
        });
        self.shared.worker.run(job);
    }

    /// Downloads and imports `build`. The progress reports go to the UI; `cancel` stops the
    /// download when it is set.
    fn spawn_download(&self, build: u64, update: bool, cancel: Arc<AtomicBool>) {
        let fetch = self.shared.worker.fetch();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let (work, db) = (self.cache_dir.clone(), self.sde_path.clone());
        let job: Job = Box::new(move || {
            let guard = lock(&fetch);
            let mut progress = |done: u64, total: Option<u64>| {
                notify(
                    &tx,
                    &ctx,
                    Event::Progress {
                        update,
                        done,
                        total,
                    },
                );
                if cancel.load(Ordering::Relaxed) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            };
            let result = download_and_import(&**guard, build, &work, &db, &mut progress);
            notify(
                &tx,
                &ctx,
                Event::Finished {
                    update,
                    build,
                    result,
                },
            );
        });
        self.shared.worker.run(job);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// The interface size `steps` places from `size` in [`InterfaceSize::ALL`], or `None` past either
/// end.
pub(crate) fn stepped_size(size: InterfaceSize, steps: isize) -> Option<InterfaceSize> {
    let index = InterfaceSize::ALL.iter().position(|&each| each == size)?;
    let index = index.checked_add_signed(steps)?;
    InterfaceSize::ALL.get(index).copied()
}

/// The notice for saved data that an earlier test build left behind and that was set aside.
fn fresh_start_notice(started_fresh: Option<&PathBuf>) -> Vec<Notice> {
    started_fresh
        .map(|old| {
            Notice::info(format!(
                "Your saved data came from an earlier test build and was set aside as {}. Starting fresh.",
                old.display()
            ))
        })
        .into_iter()
        .collect()
}

/// Sends a job's result to the UI and wakes the UI up to read it.
fn notify(tx: &Sender<Event>, ctx: &Context, event: Event) {
    // The receiver is gone only when the app is closing, and then nobody needs the event.
    drop(tx.send(event));
    ctx.request_repaint();
}

/// Draws the newest release's `What's new` window. Returns the player's choice; closing the
/// window with its own button counts as `Later`.
fn whats_new_window(ctx: &Context, release: &Release) -> Option<WhatsNewReply> {
    let mut open = true;
    let mut reply = None;
    egui::Window::new(format!("What's new in {}", release.version))
        .id(egui::Id::new("whats new window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    let notes = release.notes.trim();
                    if notes.is_empty() {
                        ui.label("No notes for this release.");
                    } else {
                        ui.label(notes);
                    }
                });
            ui.horizontal(|ui| {
                if ui
                    .button(format!("Update to {}", release.version))
                    .clicked()
                {
                    reply = Some(WhatsNewReply::Update);
                }
                if ui.button("Later").clicked() {
                    reply = Some(WhatsNewReply::Later);
                }
            });
        });
    reply.or((!open).then_some(WhatsNewReply::Later))
}

/// The release update's work: find this system's target and key, then download, check and
/// install `release` into `update_dir`. Errors are the text the notice shows.
fn install_version(
    fetch: &dyn Fetch,
    release: &Release,
    update_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    let platform = Platform::current()
        .ok_or_else(|| "there is no build of the app for this system".to_owned())?;
    let target = Target::running().map_err(|error| error.to_string())?;
    let public_key = verify::release_key().map_err(|error| error.to_string())?;
    let running = Version::parse(settings_window::VERSION).map_err(|error| error.to_string())?;
    let here = flow::Here {
        running,
        platform,
        target: &target,
        public_key,
    };
    flow::install_release(fetch, release, &here, update_dir, progress)
        .map_err(|error| error.to_string())
}

/// The theme the run starts with: applied to the context, along with the zoom the saved interface
/// size asks for and the keyboard zoom turned off.
fn start_style(ctx: &Context, percent: u16) -> Style {
    let style = Style::eve_dense();
    style.apply(ctx);
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
    ctx.set_zoom_factor(f32::from(percent) / 100.0);
    style
}

/// The game data, or `None` when none has been imported yet.
fn open_sde(path: &Path) -> Result<Option<Sde>, SdeError> {
    match Sde::open(path) {
        Ok(sde) => Ok(Some(sde)),
        Err(SdeError::NotImported) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::sync::Condvar;
    use std::time::{Duration, Instant};

    use egui::{RawInput, ViewportEvent, ViewportId, ViewportInfo};
    use egui_kittest::kittest::Queryable;
    use mop_market::cache::HttpResponse;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use tempfile::TempDir;

    use super::*;
    use crate::session::NoEve;

    const NOW: i64 = 1_000_000;

    /// Nothing is fetched in these tests.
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

    /// A market that never answers: no price is read in these tests.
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

    /// The PLEX market that never answers either.
    struct NoPlex;

    impl Http for NoPlex {
        fn get(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<HttpResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    fn shared(dir: &TempDir) -> Shared {
        let store = Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: None,
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(build::prices::Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(NoPlex),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn config(data: PathBuf, cache: PathBuf) -> AppConfig {
        AppConfig {
            data_dir: data,
            cache_dir: cache,
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(NoEve),
            market: Box::new(NoHttp),
        }
    }

    /// What a fake GitHub answers a version check with.
    #[derive(Clone)]
    enum GithubAnswer {
        Text(&'static str),
        Http(u16),
    }

    /// A fake GitHub that records every address asked. Anything but the release answer is a 503,
    /// which is what the first-run game data check gets.
    #[derive(Clone)]
    struct FakeGithub {
        inner: Arc<FakeGithubInner>,
    }

    struct FakeGithubInner {
        answer: GithubAnswer,
        asked: Mutex<Vec<String>>,
        gate: Option<Arc<Gate>>,
    }

    impl FakeGithub {
        fn new(answer: GithubAnswer) -> Self {
            Self {
                inner: Arc::new(FakeGithubInner {
                    answer,
                    asked: Mutex::new(Vec::new()),
                    gate: None,
                }),
            }
        }

        /// A fake that stops inside the version check until [`Gate::open`] is called.
        fn gated(answer: GithubAnswer) -> (Self, Arc<Gate>) {
            let gate = Arc::new(Gate::default());
            let fake = Self {
                inner: Arc::new(FakeGithubInner {
                    answer,
                    asked: Mutex::new(Vec::new()),
                    gate: Some(Arc::clone(&gate)),
                }),
            };
            (fake, gate)
        }

        /// How many times the version check itself was asked.
        fn version_asks(&self) -> usize {
            self.inner
                .asked
                .lock()
                .expect("the asks lock")
                .iter()
                .filter(|url| *url == github::LATEST_URL)
                .count()
        }
    }

    impl Fetch for FakeGithub {
        fn get_text(&self, url: &str) -> Result<String, FetchError> {
            self.inner
                .asked
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(url.to_owned());
            if url != github::LATEST_URL {
                return Err(FetchError::Http { status: 503 });
            }
            if let Some(gate) = &self.inner.gate {
                gate.enter();
            }
            match self.inner.answer {
                GithubAnswer::Text(text) => Ok(text.to_owned()),
                GithubAnswer::Http(status) => Err(FetchError::Http { status }),
            }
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

    /// Stops a fake fetch inside a version check until it is opened.
    #[derive(Default)]
    struct Gate {
        /// Whether the check has reached the gate, and whether the gate has been opened.
        state: Mutex<(bool, bool)>,
        ready: Condvar,
    }

    impl Gate {
        fn enter(&self) {
            let mut state = self.state.lock().expect("the gate lock");
            state.0 = true;
            self.ready.notify_all();
            while !state.1 {
                state = self.ready.wait(state).expect("the gate wait");
            }
        }

        fn wait_entered(&self) {
            let mut state = self.state.lock().expect("the gate lock");
            while !state.0 {
                state = self.ready.wait(state).expect("the gate wait");
            }
        }

        fn open(&self) {
            let mut state = self.state.lock().expect("the gate lock");
            state.1 = true;
            self.ready.notify_all();
        }
    }

    /// Draws one frame of `app`.
    fn run_frame(ctx: &Context, app: &mut App) {
        run_frame_output(ctx, app).drop_without_applying_deltas();
    }

    /// Draws one frame of `app`, returning what it asked the backend to do.
    fn run_frame_output(ctx: &Context, app: &mut App) -> egui::FullOutput {
        let raw = RawInput::default();
        ctx.run_ui(raw, |ui| app.show(ui))
    }

    /// Whether the frame asked for the window to close.
    fn asked_to_close(output: &egui::FullOutput) -> bool {
        output
            .viewport_output
            .values()
            .any(|viewport| viewport.commands.contains(&ViewportCommand::Close))
    }

    /// An app on `dir` whose worker asks `fake`, with the start-up jobs already answered and the
    /// notice list cleared. The first-run game data check fails on this fake, which is harmless.
    fn app_with_fake(dir: &TempDir, fake: &FakeGithub) -> (Context, App) {
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut config = config(data, cache);
        config.fetch = Box::new(fake.clone());
        let mut app = App::new(&ctx, config).expect("the app starts");
        while matches!(app.startup, Startup::Checking) {
            run_frame(&ctx, &mut app);
        }
        app.shared.notices.clear();
        app.startup = Startup::Ready;
        (ctx, app)
    }

    /// Runs frames until the running version check has been answered.
    fn run_until_answered(ctx: &Context, app: &mut App) {
        assert!(app.version_check.running, "a check is running");
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.version_check.running {
            assert!(
                Instant::now() < deadline,
                "the version check answers in time"
            );
            run_frame(ctx, app);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    const NEWER: &str = r#"{"tag_name":"v0.2.0","body":null,"assets":[]}"#;
    const SAME: &str = r#"{"tag_name":"v0.1.0","body":null,"assets":[]}"#;

    #[test]
    fn a_newer_release_is_announced_once_and_a_manual_check_answers_again() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        let notice =
            Notice::info("Version 0.2.0 is out (you have 0.1.0).").with_action(Action::WhatsNew);

        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert_eq!(app.shared.notices, vec![notice.clone()]);
        assert_eq!(
            app.new_release.as_ref().map(|release| release.version),
            Some(Version::parse("0.2.0").expect("the version parses"))
        );

        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![notice.clone()],
            "the same news is not shown twice"
        );

        app.check_for_new_version(true);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![notice.clone(), notice],
            "the player's own check always answers"
        );
        assert_eq!(fake.version_asks(), 3);
    }

    #[test]
    fn an_up_to_date_manual_check_answers_and_an_automatic_one_stays_quiet() {
        let manual_dir = TempDir::new().expect("a temp folder");
        let manual_fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&manual_dir, &manual_fake);
        app.check_for_new_version(true);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![Notice::info("You have the newest version, 0.1.0.")]
        );

        let auto_dir = TempDir::new().expect("a temp folder");
        let auto_fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&auto_dir, &auto_fake);
        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert!(app.shared.notices.is_empty(), "nothing new to say");
    }

    #[test]
    fn a_manual_request_during_a_check_answers_once_and_asks_nothing_more() {
        let dir = TempDir::new().expect("a temp folder");
        let (fake, gate) = FakeGithub::gated(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        app.check_for_new_version(false);
        gate.wait_entered();
        app.check_for_new_version(true);
        assert!(app.version_check.running, "the running check keeps running");
        assert!(
            app.version_check.answer,
            "the running check will answer the request"
        );
        assert_eq!(fake.version_asks(), 1, "the request starts no second fetch");

        gate.open();
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![Notice::info("You have the newest version, 0.1.0.")]
        );
        assert_eq!(fake.version_asks(), 1, "one check, one fetch");
    }

    #[test]
    fn a_failed_manual_check_is_an_error_and_an_automatic_one_is_quiet() {
        let manual_dir = TempDir::new().expect("a temp folder");
        let manual_fake = FakeGithub::new(GithubAnswer::Http(503));
        let (ctx, mut app) = app_with_fake(&manual_dir, &manual_fake);
        app.check_for_new_version(true);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![Notice::error(
                "Could not check for a new version: could not reach GitHub: the server answered with status 503"
            )]
        );

        let auto_dir = TempDir::new().expect("a temp folder");
        let auto_fake = FakeGithub::new(GithubAnswer::Http(503));
        let (ctx, mut app) = app_with_fake(&auto_dir, &auto_fake);
        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert!(
            app.shared.notices.is_empty(),
            "a start-up check that fails says nothing"
        );
    }

    #[test]
    fn a_saved_off_setting_stops_the_start_up_check() {
        let off_dir = TempDir::new().expect("a temp folder");
        let off_fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (_ctx, mut app) = app_with_fake(&off_dir, &off_fake);
        app.shared
            .store
            .set_setting("new_version_check", "0")
            .expect("the setting saves");
        app.check_for_new_version_at_start();
        assert!(
            !app.version_check.running,
            "the setting turns the check off"
        );
        assert_eq!(off_fake.version_asks(), 0, "nothing is asked");

        let on_dir = TempDir::new().expect("a temp folder");
        let on_fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&on_dir, &on_fake);
        app.check_for_new_version_at_start();
        run_until_answered(&ctx, &mut app);
        assert_eq!(on_fake.version_asks(), 1, "no setting means on");
    }

    #[test]
    fn a_player_request_is_taken_out_of_the_context_on_the_next_frame() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        request_new_version_check(&ctx);
        run_frame(&ctx, &mut app);
        run_until_answered(&ctx, &mut app);

        assert_eq!(
            app.shared.notices,
            vec![
                Notice::info("Version 0.2.0 is out (you have 0.1.0).")
                    .with_action(Action::WhatsNew)
            ]
        );
        assert_eq!(fake.version_asks(), 1);
        assert!(
            ctx.data(|data| data.get_temp::<bool>(new_version_check_id()))
                .is_none(),
            "the flag is used once"
        );
    }

    /// A release whose install can be exercised without a network answer.
    fn release(notes: &str) -> Release {
        Release {
            version: Version::parse("0.2.0").expect("the version parses"),
            notes: notes.to_owned(),
            assets: Vec::new(),
        }
    }

    /// Runs frames until the running release update has answered.
    fn run_until_version_update_answered(ctx: &Context, app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.versions.update.is_some() {
            assert!(Instant::now() < deadline, "the update answers in time");
            run_frame(ctx, app);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A harness drawing the `What's new` window alone.
    fn whats_new_harness(notes: &str) -> egui_kittest::Harness<'static, Option<WhatsNewReply>> {
        let release = release(notes);
        egui_kittest::Harness::builder()
            .with_size(vec2(600.0, 400.0))
            .build_ui_state(
                move |ui, reply: &mut Option<WhatsNewReply>| {
                    if let Some(next) = whats_new_window(ui.ctx(), &release) {
                        *reply = Some(next);
                    }
                },
                None,
            )
    }

    #[test]
    fn the_whats_new_window_shows_the_notes_and_its_buttons() {
        let mut harness = whats_new_harness("Faster Today page.");
        harness.run_steps(2);
        assert!(
            harness.query_by_label("What's new in 0.2.0").is_some(),
            "the window carries the release's title"
        );
        assert!(harness.query_by_label("Faster Today page.").is_some());
        assert!(harness.query_by_label("Update to 0.2.0").is_some());
        assert!(harness.query_by_label("Later").is_some());

        harness.get_by_label("Later").click();
        harness.run_steps(2);
        assert_eq!(*harness.state(), Some(WhatsNewReply::Later));

        let mut empty = whats_new_harness("");
        empty.run_steps(2);
        assert!(
            empty.query_by_label("No notes for this release.").is_some(),
            "an empty release says so"
        );
    }

    #[test]
    fn a_copy_that_is_not_a_release_file_fails_the_update_without_a_note() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        app.start_version_update(release(""));
        run_until_version_update_answered(&ctx, &mut app);

        assert_eq!(
            app.shared.notices,
            vec![Notice::error(
                "Could not update to 0.2.0: this copy was not started from a release file, so it cannot update itself"
            )]
        );
        assert!(
            !app.shared
                .data_dir
                .join("update")
                .join("pending.txt")
                .exists(),
            "nothing was installed"
        );
    }

    #[test]
    fn restart_for_update_rewrites_the_note_and_closes_the_window() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        let update_dir = app.shared.data_dir.join("update");
        let note = pending::Pending {
            from: Version::parse("0.1.0").expect("the version parses"),
            to: Version::parse("0.2.0").expect("the version parses"),
            program: PathBuf::from("/opt/eve-means-of-profit.AppImage"),
            stage: pending::Stage::Installed,
            restart: false,
        };
        pending::write(&update_dir, &note).expect("the note writes");

        app.restart_for_update();

        let rewritten = pending::read(&update_dir)
            .expect("the note reads")
            .expect("the note is there");
        assert!(rewritten.restart, "the next start is asked to restart");

        let output = run_frame_output(&ctx, &mut app);
        assert!(asked_to_close(&output), "the window is asked to close");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn restart_for_update_without_a_note_says_so_and_keeps_the_window_open() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        app.restart_for_update();
        assert_eq!(
            app.shared.notices,
            vec![Notice::error(
                "Could not restart: the update note is missing"
            )]
        );

        let output = run_frame_output(&ctx, &mut app);
        assert!(!asked_to_close(&output), "the window stays open");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn a_running_release_update_shows_its_progress_on_the_activity_line() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (_ctx, mut app) = app_with_fake(&dir, &fake);
        app.versions.update = Some(VersionUpdate {
            version: Version::parse("0.2.0").expect("the version parses"),
            done: 12_000_000,
            total: 46_000_000,
        });
        assert_eq!(
            app.activity().as_deref(),
            Some("Downloading version 0.2.0: 12.0 of 46.0 MB")
        );

        app.update = Some((1_000_000, None));
        assert_eq!(
            app.activity().as_deref(),
            Some("Updating game data: 1.0 MB"),
            "a game-data update shows first"
        );
    }

    fn tabs<T: Copy>(state: &DockState<T>) -> Vec<T> {
        state.iter_all_tabs().map(|(_, tab)| *tab).collect()
    }

    #[test]
    fn a_tick_saves_the_open_panels_under_the_page_key() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        save_panels(&mut cx, "build", Some("Plans,Buy list".to_owned()));
        assert_eq!(
            cx.store
                .setting("panels.build")
                .expect("the setting reads")
                .as_deref(),
            Some("Plans,Buy list")
        );
        save_panels(&mut cx, "build", None);
        assert_eq!(
            cx.store
                .setting("panels.build")
                .expect("the setting reads")
                .as_deref(),
            Some("Plans,Buy list"),
            "no tick saves nothing"
        );
    }

    #[test]
    fn a_failed_panel_save_becomes_an_error_notice() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        // A space is not allowed in a setting name, so the store refuses the key.
        save_panels(&mut cx, "Build page", Some("Plans".to_owned()));
        assert_eq!(cx.notices.len(), 1);
        assert!(
            cx.notices[0]
                .text
                .starts_with("Could not save the settings:"),
            "the notice names the save failure"
        );
    }

    #[test]
    fn a_window_geometry_parses_and_writes_back_its_text() {
        let geometry = WindowGeometry::parse("1280x800@100,50").expect("the geometry parses");
        assert_eq!(geometry.size, vec2(1280.0, 800.0));
        assert_eq!(geometry.position, Some(egui::pos2(100.0, 50.0)));

        let geometry =
            WindowGeometry::parse("1280.5x800.25@-100.5,50").expect("the geometry parses");
        assert_eq!(geometry.size, vec2(1280.5, 800.25));
        assert_eq!(geometry.position, Some(egui::pos2(-100.5, 50.0)));
        assert_eq!(geometry.text(), "1280.5x800.25@-100.5,50");

        let geometry = WindowGeometry::parse("1280x800").expect("the geometry parses");
        assert_eq!(geometry.position, None);

        for text in ["1280x800", "1280x800@100,50"] {
            assert_eq!(
                WindowGeometry::parse(text)
                    .expect("the geometry parses")
                    .text(),
                text,
                "the integral form round-trips exactly"
            );
        }

        for text in [
            "wide",
            "1280",
            "0x800",
            "NaNx800",
            "1e999x800",
            "1280x800@NaN,50",
            "1280x800@inf,50",
            "1280x800@1e999,50",
            "1280x800@100",
            "1280x800@a,b",
        ] {
            assert_eq!(WindowGeometry::parse(text), None, "{text:?} is no geometry");
        }
    }

    #[test]
    fn a_saved_window_geometry_restores_its_size_then_its_position() {
        let geometry = WindowGeometry::parse("1280x800@100,50").expect("the geometry parses");
        assert_eq!(
            restore_window(geometry),
            [
                ViewportCommand::InnerSize(vec2(1280.0, 800.0)),
                ViewportCommand::OuterPosition(egui::pos2(100.0, 50.0)),
            ]
        );

        let geometry = WindowGeometry::parse("1280x800").expect("the geometry parses");
        assert_eq!(
            restore_window(geometry),
            [ViewportCommand::InnerSize(vec2(1280.0, 800.0))]
        );
    }

    /// Stores the window geometry, as an earlier run of the app would have.
    fn set_window_geometry(data: &Path, value: &str) {
        let mut store = Store::open(&data.join(USER_DB), NOW)
            .expect("the store opens")
            .store;
        store
            .set_setting("window", value)
            .expect("the window saves");
    }

    #[test]
    fn a_new_app_reads_the_saved_window_geometry() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");

        // No key at all: the window keeps the size from `main.rs`.
        let app = App::new(&Context::default(), config(data.clone(), cache.clone()))
            .expect("the app starts");
        assert_eq!(app.window_restore, None);
        drop(app);

        set_window_geometry(&data, "1280x800@100,50");
        let app = App::new(&Context::default(), config(data.clone(), cache.clone()))
            .expect("the app starts");
        assert_eq!(
            app.window_restore,
            Some(WindowGeometry {
                size: vec2(1280.0, 800.0),
                position: Some(egui::pos2(100.0, 50.0)),
            })
        );
        drop(app);

        // Malformed text is ignored, so the window opens at the size from `main.rs`.
        set_window_geometry(&data, "nonsense");
        let app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        assert_eq!(app.window_restore, None);
    }

    /// A viewport at `(100, 50)` of `1280x800`, closing when `close` is true.
    fn closing_viewport(close: bool) -> ViewportInfo {
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), vec2(1280.0, 800.0));
        ViewportInfo {
            events: if close {
                vec![ViewportEvent::Close]
            } else {
                Vec::new()
            },
            inner_rect: Some(rect),
            outer_rect: Some(rect),
            ..Default::default()
        }
    }

    fn show_viewport(ctx: &Context, info: ViewportInfo) {
        let raw = RawInput {
            viewports: std::iter::once((ViewportId::ROOT, info)).collect(),
            ..Default::default()
        };
        ctx.run_ui(raw, |_| {}).drop_without_applying_deltas();
    }

    #[test]
    fn a_close_request_saves_the_window_size_and_position() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app = App::new(&ctx, config(data, cache)).expect("the app starts");

        show_viewport(&ctx, closing_viewport(true));
        app.remember_window_if_closing(&ctx);

        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads")
                .as_deref(),
            Some("1280x800@100,50")
        );
    }

    #[test]
    fn a_window_that_is_not_closing_is_not_saved() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app = App::new(&ctx, config(data, cache)).expect("the app starts");

        show_viewport(&ctx, closing_viewport(false));
        app.remember_window_if_closing(&ctx);

        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads"),
            None
        );
    }

    #[test]
    fn a_failed_window_save_becomes_an_error_notice() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        // Another connection holds the database, so the save cannot write.
        let lock = rusqlite::Connection::open(dir.path().join(USER_DB))
            .expect("the second connection opens");
        lock.execute_batch("BEGIN EXCLUSIVE;")
            .expect("the database is locked");
        save_window(
            &mut cx.store,
            &mut cx.notices,
            WindowGeometry::parse("1280x800").expect("the geometry parses"),
        );
        assert_eq!(cx.notices.len(), 1);
        assert!(
            cx.notices[0]
                .text
                .starts_with("Could not save the settings:"),
            "the notice names the save failure"
        );
    }

    #[test]
    fn the_app_starts_the_characters_dock_from_its_saved_panel_list() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let mut store = Store::open(&data.join(USER_DB), NOW)
            .expect("the store opens")
            .store;
        store
            .set_setting("panels.characters", "Characters")
            .expect("the panel list saves");
        drop(store);

        let app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        assert_eq!(
            tabs(&app.characters_dock),
            [CharactersPanel::Characters],
            "the saved list replaces the default layout"
        );
    }

    /// A saved plan of one Rifter, with everything else at its defaults.
    fn record(name: &str) -> mop_store::PlanRecord {
        mop_store::PlanRecord {
            id: 0,
            name: name.to_owned(),
            product: 587,
            quantity: 1,
            build: std::collections::BTreeSet::new(),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: Default::default(),
            route: None,
            service: None,
            packing: Default::default(),
            pasted_stock: String::new(),
            created_at: NOW,
            updated_at: NOW,
        }
    }

    #[test]
    fn a_plan_made_on_the_stockpiles_page_opens_on_build() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let mut app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        let id = app
            .shared
            .store
            .create_plan(&record("Kit (short)"), NOW)
            .expect("the plan is saved");
        app.page = Page::Stockpiles;
        app.stockpiles_page.open_plan = Some(id);

        app.open_built_plan();

        assert_eq!(app.page, Page::Build);
        assert_eq!(app.build_page.selected, Some(id));
        assert_eq!(app.stockpiles_page.open_plan, None);

        // The plan is on screen with an unsaved edit: the leave dialog asks first.
        app.build_page.dirty = true;
        app.page = Page::Stockpiles;
        app.stockpiles_page.open_plan = Some(id);
        app.open_built_plan();
        assert_eq!(app.page, Page::Build);
        assert_eq!(
            app.build_page.dialog,
            Some(build::state::Dialog::Leave(build::state::Next::Select(id)))
        );

        // Leaving loads the plan again and drops the edit.
        app.build_page
            .go(build::state::Next::Select(id), &mut app.shared);
        assert!(!app.build_page.dirty);
        assert_eq!(app.build_page.selected, Some(id));

        // A different plan on screen with unsaved edits is asked about through the usual request.
        let other = app
            .shared
            .store
            .create_plan(&record("Kit (short) 2"), NOW)
            .expect("the other plan is saved");
        app.build_page.dirty = true;
        app.page = Page::Stockpiles;
        app.stockpiles_page.open_plan = Some(other);
        app.open_built_plan();
        assert_eq!(app.page, Page::Build);
        assert_eq!(
            app.build_page.dialog,
            Some(build::state::Dialog::Leave(build::state::Next::Select(
                other
            )))
        );
        assert_eq!(
            app.build_page.selected,
            Some(id),
            "the plan on screen waits for the answer"
        );
    }

    #[test]
    fn the_keep_refreshing_choice_saves_a_1_and_a_0() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        assert!(cx.save_refresh_while_open(true));
        assert_eq!(
            cx.store
                .setting("refresh_while_open")
                .expect("the setting reads")
                .as_deref(),
            Some("1")
        );
        assert!(cx.save_refresh_while_open(false));
        assert_eq!(
            cx.store
                .setting("refresh_while_open")
                .expect("the setting reads")
                .as_deref(),
            Some("0")
        );
        assert!(cx.notices.is_empty(), "both saves leave no notice");
    }

    /// Stores the keep-refreshing choice, as an earlier run of the app would have.
    fn set_refresh_choice(data: &Path, value: &str) {
        let mut store = Store::open(&data.join(USER_DB), NOW)
            .expect("the store opens")
            .store;
        store
            .set_setting("refresh_while_open", value)
            .expect("the choice saves");
    }

    #[test]
    fn a_new_app_reads_the_keep_refreshing_choice_into_its_next_refresh() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");

        // No key at all: the choice is off and no refresh is due.
        let app = App::new(&Context::default(), config(data.clone(), cache.clone()))
            .expect("the app starts");
        assert!(!app.shared.refresh_while_open);
        assert_eq!(app.refresh_at, None);
        drop(app);

        // The saved 1 reads as on, with the first wait the market's own gap.
        set_refresh_choice(&data, "1");
        let app = App::new(&Context::default(), config(data.clone(), cache.clone()))
            .expect("the app starts");
        assert!(app.shared.refresh_while_open);
        assert_eq!(app.refresh_at, Some(NOW + MIN_GAP_SECS));
        drop(app);

        // Any other value reads as off again, with nothing due.
        set_refresh_choice(&data, "0");
        let app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        assert!(!app.shared.refresh_while_open);
        assert_eq!(app.refresh_at, None);
    }

    #[test]
    fn a_keep_refreshing_app_at_the_clock_ceiling_is_due_at_once() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        set_refresh_choice(&data, "1");

        // The sum would overflow, so the refresh is due as soon as the session loads.
        let mut cfg = config(data, cache);
        cfg.clock = Box::new(|| i64::MAX);
        let app = App::new(&Context::default(), cfg).expect("the app starts");
        assert!(app.shared.refresh_while_open);
        assert_eq!(app.refresh_at, None);
    }

    #[test]
    fn a_due_refresh_near_the_clock_ceiling_falls_due_again_next_frame() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");

        let mut cfg = config(data, cache);
        cfg.clock = Box::new(|| i64::MAX);
        let mut app = App::new(&Context::default(), cfg).expect("the app starts");
        app.shared.refresh_while_open = true;
        app.shared.session.mark_loaded();
        app.refresh_at = Some(i64::MAX - 1);

        app.refresh_when_due();
        assert_eq!(
            app.refresh_at, None,
            "the sum overflows, so the refresh is due again"
        );
    }

    #[test]
    fn a_due_refresh_well_below_the_clock_ceiling_gets_the_usual_gap() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");

        let mut app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        app.shared.refresh_while_open = true;
        app.shared.session.mark_loaded();
        app.refresh_at = Some(NOW);

        app.refresh_when_due();
        assert_eq!(app.refresh_at, Some(NOW + MIN_GAP_SECS));
    }

    #[test]
    fn the_rail_folds_to_icons_when_the_window_is_narrow() {
        assert!(!rail_icons_only(false, 1280.0));
        assert!(rail_icons_only(false, 1279.0));
        assert!(!rail_icons_only(false, 1920.0));
        assert!(rail_icons_only(true, 2560.0));
    }

    #[test]
    fn the_page_frame_pads_the_page_and_fills_its_background() {
        let style = Style::eve_dense();
        let frame = page_frame(&style);
        assert_eq!(
            frame.inner_margin,
            egui::Margin {
                left: 16,
                right: 16,
                top: 12,
                bottom: 12,
            }
        );
        assert_eq!(frame.fill, style.bg);
    }

    /// A harness drawing one icon-only rail entry for Build, with the theme applied.
    fn icons_only_entry(selected: bool) -> egui_kittest::Harness<'static, ()> {
        let style = Style::eve_dense();
        egui_kittest::Harness::builder()
            .with_size(vec2(400.0, 120.0))
            .build_ui_state(
                move |ui, _: &mut ()| {
                    style.apply(ui.ctx());
                    let content_width = style.rail_narrow
                        - egui::Frame::side_top_panel(ui.style())
                            .total_margin()
                            .sum()
                            .x;
                    icon_entry(
                        ui,
                        &style,
                        content_width,
                        regular::HAMMER,
                        Page::Build.label(),
                        Page::Build.title(),
                        selected,
                    );
                },
                (),
            )
    }

    /// The rects painted with `fill`.
    fn filled_rects<S>(
        harness: &egui_kittest::Harness<'_, S>,
        fill: egui::Color32,
    ) -> Vec<egui::Rect> {
        fn collect(shape: &egui::Shape, fill: egui::Color32, rects: &mut Vec<egui::Rect>) {
            if let egui::Shape::Vec(shapes) = shape {
                for shape in shapes {
                    collect(shape, fill, rects);
                }
            }
            if let egui::Shape::Rect(rect) = shape
                && rect.fill == fill
            {
                rects.push(rect.rect);
            }
        }
        let mut rects = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, fill, &mut rects);
        }
        rects
    }

    #[test]
    fn an_icons_only_entry_is_34_tall_and_the_selected_one_carries_the_bar() {
        use egui_kittest::kittest::Queryable;

        let style = Style::eve_dense();
        let mut harness = icons_only_entry(true);
        harness.run_steps(2);
        let entry = harness.get_by_label(Page::Build.label()).rect();
        assert!(
            (entry.height() - 34.0).abs() < 0.01,
            "{} tall",
            entry.height()
        );

        let accent = filled_rects(&harness, style.accent);
        let bars: Vec<egui::Rect> = accent
            .iter()
            .copied()
            .filter(|rect| (rect.min.x - entry.min.x).abs() < 0.01)
            .collect();
        assert_eq!(bars.len(), 1, "one bar at the entry's left edge");
        assert!((bars[0].width() - 3.0).abs() < 0.01, "3 px wide");
        assert!(
            (bars[0].height() - entry.height()).abs() < 0.01,
            "as tall as the entry"
        );
        assert!(
            accent.iter().all(|rect| rect.width() < entry.width() / 2.0),
            "no accent fill covers the entry"
        );
    }

    /// The `Market watch` premade as the file holds it.
    const MARKET_WATCH: &str =
        "EVE Means of Profit layout 1\nname: Market watch\nsplit down 50%\n  Orders\n  Net worth\n";

    #[test]
    fn the_file_menu_opens_the_gallery_and_market_watch_is_added() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let layouts = data.join("layouts.txt");
        assert!(
            !layouts.exists(),
            "the folder starts without a layouts file"
        );

        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(1280.0, 800.0))
            .with_max_steps(16)
            .build_eframe(move |cc| {
                App::new(&cc.egui_ctx, config(data, cache)).expect("the app starts")
            });
        harness.run();

        harness.get_by_label("File").click();
        harness.run_steps(3);
        harness.get_by_label("Layout gallery…").click();
        harness.run_steps(3);
        assert!(
            harness.get_by_label("Market watch").rect().width() > 0.0,
            "the gallery window is open"
        );

        harness.get_by_label("Market watch").click();
        harness.run_steps(3);
        assert_eq!(harness.state().user.names(), ["Market watch"]);
        assert_eq!(harness.state().layout_shown, Some(0));
        assert_eq!(
            fs::read_to_string(&layouts).expect("the file is read"),
            MARKET_WATCH
        );
    }

    fn update_version(text: &str) -> Version {
        Version::parse(text).expect("the version parses")
    }

    /// A temp data folder with `apps/eve.AppImage` holding `b"new"` and
    /// `update/previous/eve.AppImage` holding `b"old"`.
    fn update_folder_with_a_kept_program() -> (TempDir, PathBuf, PathBuf) {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().to_path_buf();
        let apps = data.join("apps");
        fs::create_dir_all(&apps).expect("the apps folder");
        fs::create_dir_all(data.join("update/previous")).expect("the update folder");
        let program = apps.join("eve.AppImage");
        fs::write(&program, b"new").expect("the new program");
        fs::write(data.join("update/previous/eve.AppImage"), b"old").expect("the kept program");
        (dir, data, program)
    }

    fn note(program: &Path, stage: pending::Stage, restart: bool) -> pending::Pending {
        pending::Pending {
            from: update_version("0.1.0"),
            to: update_version("0.2.0"),
            program: program.to_path_buf(),
            stage,
            restart,
        }
    }

    #[test]
    fn the_first_start_keeps_the_database_and_clears_the_note_after_one_frame() {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Installed, false))
            .expect("the note is written");
        fs::write(data.join(USER_DB), b"db").expect("the database");

        assert_eq!(
            before_window(
                &data,
                update_version("0.2.0"),
                Ok(Target::AppImage(program))
            ),
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: true,
            }
        );
        assert_eq!(
            fs::read(update.join("previous/user.sqlite")).expect("the kept database"),
            b"db"
        );
        assert_eq!(
            pending::read(&update)
                .expect("the note is read")
                .map(|note| note.stage),
            Some(pending::Stage::Starting)
        );

        // The window opens on a real database, and the note goes at the end of its first frame.
        fs::remove_file(data.join(USER_DB)).expect("the placeholder is removed");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        app.clear_update_note_after_first_frame();
        assert!(
            update.join(pending::PENDING_FILE).exists(),
            "the note waits for the frame"
        );
        run_frame(&ctx, &mut app);
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn a_failed_first_start_is_rolled_back_and_the_old_version_says_so() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");
        fs::write(update.join("previous/user.sqlite"), b"db").expect("the kept database");
        fs::write(data.join(USER_DB), b"db2").expect("the newer database");

        assert_eq!(
            before_window(
                &data,
                update_version("0.2.0"),
                Ok(Target::AppImage(program.clone()))
            ),
            BeforeWindow::Exit {
                start: program.clone(),
            }
        );
        assert_eq!(fs::read(&program).expect("the program"), b"old");
        assert_eq!(fs::read(data.join(USER_DB)).expect("the database"), b"db");
        let rolled_back = pending::read(&update)
            .expect("the note is read")
            .expect("a note is left");
        assert_eq!(rolled_back.stage, pending::Stage::RolledBack);
        assert!(!rolled_back.restart);

        assert_eq!(
            before_window(
                &data,
                update_version("0.1.0"),
                Ok(Target::AppImage(program))
            ),
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Version 0.2.0 did not start, so the app went back to 0.1.0."
                )],
                first_start: false,
            }
        );
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn after_window_asks_for_the_restart_once() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, true))
            .expect("the note is written");

        assert_eq!(after_window(&data), Some(program));
        assert!(
            !pending::read(&update)
                .expect("the note is read")
                .expect("a note is left")
                .restart
        );
        assert_eq!(after_window(&data), None);
    }

    #[test]
    fn an_unreadable_note_becomes_a_notice_and_stays_as_it_is() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        let text = "from 0.1.0\nto 0.2.0\nprogram /p\nstage done\nrestart no\n";
        fs::write(update.join(pending::PENDING_FILE), text).expect("the broken note");

        assert_eq!(
            before_window(
                &data,
                update_version("0.2.0"),
                Ok(Target::AppImage(program))
            ),
            BeforeWindow::Run {
                notices: vec![Notice::error(
                    "Update: the pending-update note is unreadable at line 4"
                )],
                first_start: false,
            }
        );
        assert_eq!(
            fs::read_to_string(update.join(pending::PENDING_FILE)).expect("the note is read"),
            text
        );
    }
}
