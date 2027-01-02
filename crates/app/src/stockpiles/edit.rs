//! The `Edit stockpile` window: the name, group and limits, the targets, the included stockpiles
//! and the filters that say what counts. Each field is checked on every change, its error shows
//! under it, and Save stays off while one has an error. Save runs on the worker; a refusal from the
//! store stays in the window.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{
    Align, Area, Checkbox, Context, Id, Key, Layout, Order, Rect, Response, RichText, Sense,
    Stroke, TextEdit, TextWrapMode, Ui, UiBuilder, WidgetInfo, WidgetText, WidgetType, pos2, vec2,
};
use egui_phosphor::regular::X;
use mop_core::industry::{RecipeBook, TypeId};
use mop_core::reserve::ShortMode;
use mop_core::stock::CharacterId;
use mop_core::stockpile::{Characters, Filter, Include, Place, Source, Stockpile, Target};
use mop_sde::Sde;
use mop_store::{RouteEnd, RouteRow, Store, StoreError};

use crate::Shared;
use crate::build::state::{push_error, type_name};
use crate::kit::cards::{FormRows, dialog, dialog_form_card, dialog_form_card_with};
use crate::kit::controls::{self, FIELD_WIDTH};
use crate::kit::fmt as kit_fmt;
use crate::kit::marks::icon_button;
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_button, add_enabled_button, add_small_button, sheet_body};
use crate::markets::freight::route_label;
use crate::session::Session;
use crate::status::Notice;
use crate::theme::{Style, height, space, text, width};

/// The setting that keeps the recently picked places across restarts. Lines of
/// `kind<TAB>id<TAB>label`, the newest first in each kind.
const RECENTS_KEY: &str = "stockpile_recent_places";
const RECENTS_PER_KIND: usize = 5;
const SEARCH_LIMIT: usize = 10;

/// The narrowest the window's body may be and still hold two columns.
const TWO_COLUMNS_WIDTH: f32 = 880.0;
/// The width of a target's mode dropdown, in points.
const TARGET_DROPDOWN_WIDTH: f32 = 104.0;
/// The width of the item name column of a target row, in points.
const TARGET_ITEM_WIDTH: f32 = 114.0;
/// The width of an amount or count field, in points.
const NUMBER_WIDTH: f32 = 78.0;
/// The side padding of a painted text value, in points.
const TEXT_PAD: f32 = 8.0;
/// The width of the remove button of a row, in points.
const REMOVE_WIDTH: f32 = 24.0;
/// The width of the "×" before an include's count, in points.
const MULTIPLY_WIDTH: f32 = 8.0;

/// The editor's state: the open form and the worker's save.
#[derive(Default)]
pub(crate) struct State {
    form: Option<Form>,
    pending: Option<Receiver<Result<(), String>>>,
    /// The stockpile the pending save is for, selected once it succeeds.
    saving: Option<i64>,
    error: Option<String>,
}

impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("State")
            .field("form", &self.form.is_some())
            .field("pending", &self.pending.is_some())
            .field("error", &self.error)
            .finish()
    }
}

impl State {
    /// Opens the editor on one stockpile. A stockpile the store does not hold closes it.
    pub(crate) fn open(&mut self, id: i64, cx: &mut Shared) {
        match cx.store.stockpile(id) {
            Ok(Some(stockpile)) => {
                let loaded = load_form_data(&stockpile, cx);
                self.form = Some(form_from(stockpile, loaded, &cx.session, cx.sde.as_ref()));
                self.pending = None;
                self.saving = None;
                self.error = None;
            }
            Ok(None) => {
                self.form = None;
                push_error(
                    &mut cx.notices,
                    "That stockpile is no longer there.".to_owned(),
                );
            }
            Err(error) => {
                self.form = None;
                push_error(
                    &mut cx.notices,
                    format!("Could not open the stockpile: {error}"),
                );
            }
        }
    }

    /// The hub and item of each target in the open form that follows a hub.
    pub(crate) fn followed(&self) -> BTreeSet<(i64, TypeId)> {
        self.form
            .iter()
            .flat_map(|form| &form.targets)
            .filter_map(|target| match target.mode {
                TargetMode::Hub(hub) => Some((hub, target.type_id)),
                TargetMode::Typed | TargetMode::Fixed => None,
            })
            .collect()
    }

    /// Draws the window while it is open, and takes the worker's save when it has arrived.
    /// `needs` is each hub's shortfall by hub id and item, for targets that follow a hub.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &mut Shared,
        needs: &BTreeMap<(i64, TypeId), u64>,
    ) {
        self.drain(cx);
        let Some(mut form) = self.form.take() else {
            return;
        };
        if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            self.form = None;
            self.error = None;
            return;
        }
        let error = self.error.take();
        let style = cx.style;
        let confirm_delete = form.confirm_delete;
        let can_save = Cell::new(form.can_save());
        let mut left_action = LeftAction::None;
        let mut right_action = RightAction::None;
        let close = dialog(
            ui.ctx(),
            &style,
            Id::new("stockpile edit"),
            "Edit stockpile",
            |ui| {
                draw(&mut form, ui, cx, needs, error.as_deref());
                can_save.set(form.can_save());
            },
            |ui| {
                if confirm_delete {
                    ui.label("Delete this stockpile?");
                    if add_button(ui, &style, "Delete", ButtonKind::Plain).clicked() {
                        left_action = LeftAction::Delete;
                    }
                    if add_button(ui, &style, "Keep", ButtonKind::Plain).clicked() {
                        left_action = LeftAction::Keep;
                    }
                } else if add_button(ui, &style, "Delete stockpile", ButtonKind::Plain).clicked() {
                    left_action = LeftAction::AskDelete;
                }
            },
            |ui| {
                if !confirm_delete {
                    if add_enabled_button(ui, &style, can_save.get(), "Save", ButtonKind::Primary)
                        .clicked()
                    {
                        right_action = RightAction::Save;
                    }
                    if add_button(ui, &style, "Cancel", ButtonKind::Plain).clicked() {
                        right_action = RightAction::Cancel;
                    }
                }
            },
        );
        if close || right_action == RightAction::Cancel {
            self.form = None;
            self.error = None;
            return;
        }
        self.apply_actions(form, left_action, right_action, error, needs, cx);
    }

    fn apply_actions(
        &mut self,
        mut form: Form,
        left: LeftAction,
        right: RightAction,
        error: Option<String>,
        needs: &BTreeMap<(i64, TypeId), u64>,
        cx: &mut Shared,
    ) {
        match left {
            LeftAction::AskDelete => {
                form.confirm_delete = true;
                self.form = Some(form);
                self.error = error;
            }
            LeftAction::Keep => {
                form.confirm_delete = false;
                self.form = Some(form);
                self.error = error;
            }
            LeftAction::Delete => {
                let id = form.id;
                match cx.store.delete_stockpile(id) {
                    Ok(()) => {
                        if cx.selection.stockpile == Some(id) {
                            cx.selection.stockpile = None;
                        }
                        self.form = None;
                        self.error = None;
                    }
                    Err(StoreError::InUse { plans }) => {
                        form.confirm_delete = false;
                        self.form = Some(form);
                        self.error = Some(format!("Included in {}.", plans.join(", ")));
                    }
                    Err(error) => {
                        form.confirm_delete = false;
                        self.form = Some(form);
                        self.error = Some(format!("Could not delete the stockpile: {error}"));
                    }
                }
            }
            LeftAction::None => {
                if right == RightAction::Save && form.can_save() {
                    let stockpile = form.stockpile(needs);
                    let short_mode = form.short_mode;
                    let id = stockpile.id;
                    self.form = Some(form);
                    self.error = None;
                    self.begin_save(stockpile, short_mode, id, cx);
                } else {
                    self.form = Some(form);
                    self.error = error;
                }
            }
        }
    }

    fn drain(&mut self, cx: &mut Shared) {
        let received = match self.pending.as_ref() {
            Some(receiver) => receiver.try_recv(),
            None => return,
        };
        match received {
            Ok(Ok(())) => {
                self.pending = None;
                self.form = None;
                self.error = None;
                if let Some(id) = self.saving.take() {
                    cx.selection.stockpile = Some(id);
                }
            }
            Ok(Err(text)) => {
                self.pending = None;
                self.error = Some(text);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.error = Some("The save stopped unexpectedly.".to_owned());
            }
        }
    }

    /// Saves on the worker, so a slow database does not hold the frame.
    fn begin_save(
        &mut self,
        stockpile: Stockpile,
        short_mode: ShortMode,
        id: i64,
        cx: &mut Shared,
    ) {
        let user_db = cx.data_dir.join("user.sqlite");
        let now = (cx.clock)();
        let (tx, receiver) = mpsc::channel();
        let job = move || {
            let result = match Store::open(&user_db, now) {
                Ok(opened) => {
                    let mut store = opened.store;
                    match store.save_stockpile(&stockpile) {
                        Ok(()) => store
                            .set_short_mode(stockpile.id, short_mode)
                            .map_err(|error| format!("Could not save the short mode: {error}")),
                        Err(error) => Err(error.to_string()),
                    }
                }
                Err(error) => Err(error.to_string()),
            };
            drop(tx.send(result));
        };
        if cx.worker.run(Box::new(job)) {
            self.pending = Some(receiver);
            self.saving = Some(id);
        } else {
            self.error = Some("The save could not start.".to_owned());
        }
    }
}

/// The store's lists the editor needs when it opens.
struct Loaded {
    others: Vec<Stockpile>,
    groups: Vec<String>,
    included_in: Vec<String>,
    recents: Recents,
    short_mode: ShortMode,
    freight_options: Vec<(i64, String)>,
    hubs: Vec<(i64, String)>,
    recipes: Option<RecipeBook>,
}

fn load_form_data(stockpile: &Stockpile, cx: &mut Shared) -> Loaded {
    let others = match cx.store.stockpiles() {
        Ok(list) => list,
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the stockpiles: {error}"),
            );
            vec![stockpile.clone()]
        }
    };
    let mut groups: Vec<String> = others
        .iter()
        .filter_map(|stockpile| stockpile.group.clone())
        .collect();
    groups.sort_by_cached_key(|name| name.to_lowercase());
    groups.dedup();
    let mut included_in: Vec<String> = others
        .iter()
        .filter(|other| {
            other.id != stockpile.id
                && other
                    .includes
                    .iter()
                    .any(|include| include.stockpile_id == stockpile.id)
        })
        .map(|other| other.name.clone())
        .collect();
    included_in.sort_by_cached_key(|name| name.to_lowercase());
    let recents = read_recents(&mut cx.store);
    let short_mode = match cx.store.short_mode(stockpile.id) {
        Ok(mode) => mode,
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the short mode: {error}"),
            );
            ShortMode::default()
        }
    };
    let freight_options = {
        let sde = cx.sde.as_ref();
        load_freight(&mut cx.store, sde, &mut cx.notices)
    };
    let hubs = match cx.store.hubs() {
        Ok(hubs) => hubs.into_iter().map(|hub| (hub.id, hub.name)).collect(),
        Err(error) => {
            push_error(&mut cx.notices, format!("Could not read the hubs: {error}"));
            Vec::new()
        }
    };
    let recipes = match cx.sde.as_ref() {
        Some(sde) => match sde.recipe_book() {
            Ok(book) => Some(book),
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read the recipes: {error}"),
                );
                None
            }
        },
        None => None,
    };
    Loaded {
        others,
        groups,
        included_in,
        recents,
        short_mode,
        freight_options,
        hubs,
        recipes,
    }
}

fn form_from(stockpile: Stockpile, loaded: Loaded, session: &Session, sde: Option<&Sde>) -> Form {
    let Stockpile {
        id,
        name,
        group,
        multiplier,
        targets,
        includes,
        filters,
        warn_under,
        freight,
        materials_at,
    } = stockpile;
    let Loaded {
        others,
        groups,
        included_in,
        recents,
        short_mode,
        freight_options,
        hubs,
        recipes,
    } = loaded;
    let mut others: Vec<(i64, String)> = others
        .into_iter()
        .filter(|other| other.id != id)
        .map(|other| (other.id, other.name))
        .collect();
    others.sort_by_cached_key(|(_, name)| name.to_lowercase());
    let filters = filters
        .iter()
        .map(|filter| FilterRow::new(filter, session, sde, &recents))
        .collect();
    Form {
        id,
        name,
        group: group.unwrap_or_default(),
        multiplier: multiplier.to_string(),
        warn_under: warn_under.to_string(),
        freight,
        materials_at,
        materials_query: String::new(),
        targets: target_rows(targets),
        includes: includes
            .into_iter()
            .map(|include| IncludeRow {
                stockpile_id: include.stockpile_id,
                count: include.count.to_string(),
            })
            .collect(),
        filters,
        item_query: String::new(),
        focus: None,
        others,
        groups,
        recents,
        freight_options,
        hubs,
        short_mode,
        recipes,
        included_in,
        confirm_delete: false,
        popup: Popup::default(),
    }
}

/// What the footer's left side asked for, applied after the window closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeftAction {
    None,
    AskDelete,
    Delete,
    Keep,
}

/// What the footer's right side asked for, applied after the window closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RightAction {
    None,
    Save,
    Cancel,
}

/// One open editor.
#[derive(Debug)]
struct Form {
    id: i64,
    name: String,
    group: String,
    multiplier: String,
    warn_under: String,
    freight: Option<i64>,
    materials_at: Place,
    materials_query: String,
    targets: Vec<TargetRow>,
    includes: Vec<IncludeRow>,
    filters: Vec<FilterRow>,
    item_query: String,
    /// The item whose row a re-picked search result focuses.
    focus: Option<TypeId>,
    /// The stockpiles that may be included, by name.
    others: Vec<(i64, String)>,
    groups: Vec<String>,
    recents: Recents,
    freight_options: Vec<(i64, String)>,
    hubs: Vec<(i64, String)>,
    short_mode: ShortMode,
    recipes: Option<RecipeBook>,
    /// The stockpiles that include this one, by name.
    included_in: Vec<String>,
    confirm_delete: bool,
    popup: Popup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetMode {
    Typed,
    Fixed,
    Hub(i64),
}

#[derive(Debug)]
struct TargetRow {
    type_id: TypeId,
    mode: TargetMode,
    units: String,
    /// The last known shortfall while this target follows a hub, for switching to Typed.
    last_known: Option<u64>,
    build: bool,
}

fn target_rows(targets: Vec<Target>) -> Vec<TargetRow> {
    targets
        .into_iter()
        .map(|target| {
            let mode = match target.follows {
                Some(hub) => TargetMode::Hub(hub),
                None if target.ignore_multiplier => TargetMode::Fixed,
                None => TargetMode::Typed,
            };
            let last_known = match mode {
                TargetMode::Hub(_) => (target.units > 0).then_some(target.units),
                TargetMode::Typed | TargetMode::Fixed => None,
            };
            let units = match mode {
                TargetMode::Hub(_) => last_known
                    .map(|units| units.to_string())
                    .unwrap_or_default(),
                TargetMode::Typed | TargetMode::Fixed => target.units.to_string(),
            };
            TargetRow {
                type_id: target.type_id,
                mode,
                units,
                last_known,
                build: target.build,
            }
        })
        .collect()
}

#[derive(Debug)]
struct IncludeRow {
    stockpile_id: i64,
    count: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlaceKind {
    Location,
    System,
    Region,
}

impl PlaceKind {
    fn key(self) -> &'static str {
        match self {
            Self::Location => "location",
            Self::System => "system",
            Self::Region => "region",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "location" => Some(Self::Location),
            "system" => Some(Self::System),
            "region" => Some(Self::Region),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct FilterRow {
    all: bool,
    only: BTreeSet<CharacterId>,
    /// The picked place and the label it shows under.
    chosen: Option<(Place, String)>,
    query: String,
    sources: BTreeSet<Source>,
}

impl FilterRow {
    fn new(filter: &Filter, session: &Session, sde: Option<&Sde>, recents: &Recents) -> Self {
        let (all, only) = match &filter.characters {
            Characters::All => (true, BTreeSet::new()),
            Characters::Only(set) => (false, set.clone()),
        };
        let chosen = match filter.place {
            Place::Everywhere => None,
            place @ (Place::Location(_) | Place::System(_) | Place::Region(_)) => {
                Some((place, place_label(session, sde, recents, place)))
            }
        };
        Self {
            all,
            only,
            chosen,
            query: String::new(),
            sources: filter.sources.clone(),
        }
    }

    fn new_default() -> Self {
        Self {
            all: true,
            only: BTreeSet::new(),
            chosen: None,
            query: String::new(),
            sources: BTreeSet::from([Source::Assets]),
        }
    }

    fn filter(&self) -> Filter {
        let characters = if self.all {
            Characters::All
        } else {
            Characters::Only(self.only.clone())
        };
        let place = self
            .chosen
            .as_ref()
            .map_or(Place::Everywhere, |(place, _)| *place);
        Filter {
            characters,
            place,
            sources: self.sources.clone(),
        }
    }
}

/// One recent place and the label it showed when picked.
#[derive(Debug, Clone)]
struct Recent {
    place: Place,
    label: String,
}

/// The recently picked places, up to five of each kind, the newest first.
#[derive(Debug, Default)]
struct Recents {
    by_kind: BTreeMap<PlaceKind, Vec<Recent>>,
}

impl Recents {
    fn record(&mut self, place: Place, label: String) {
        let Some(kind) = kind_of(place) else {
            return;
        };
        let list = self.by_kind.entry(kind).or_default();
        list.retain(|recent| recent.place != place);
        list.insert(0, Recent { place, label });
        list.truncate(RECENTS_PER_KIND);
    }

    fn of(&self, kind: PlaceKind) -> &[Recent] {
        self.by_kind
            .get(&kind)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn label_for(&self, place: Place) -> Option<String> {
        let kind = kind_of(place)?;
        self.of(kind)
            .iter()
            .find(|recent| recent.place == place)
            .map(|recent| recent.label.clone())
    }
}

fn kind_of(place: Place) -> Option<PlaceKind> {
    match place {
        Place::Everywhere => None,
        Place::Location(_) => Some(PlaceKind::Location),
        Place::System(_) => Some(PlaceKind::System),
        Place::Region(_) => Some(PlaceKind::Region),
    }
}

/// The places read from the setting. A missing or unreadable setting is simply empty.
fn read_recents(store: &mut Store) -> Recents {
    let mut recents = Recents::default();
    let Ok(Some(text)) = store.setting(RECENTS_KEY) else {
        return recents;
    };
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(kind), Some(id), Some(label)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Some(kind), Ok(id)) = (PlaceKind::from_key(kind), id.parse::<i64>()) else {
            continue;
        };
        let place = match kind {
            PlaceKind::Location => Some(Place::Location(id)),
            PlaceKind::System => u32::try_from(id).ok().map(Place::System),
            PlaceKind::Region => u32::try_from(id).ok().map(Place::Region),
        };
        if let Some(place) = place
            && !label.trim().is_empty()
        {
            recents.by_kind.entry(kind).or_default().push(Recent {
                place,
                label: label.to_owned(),
            });
        }
    }
    for list in recents.by_kind.values_mut() {
        list.truncate(RECENTS_PER_KIND);
    }
    recents
}

/// Writes the recents back to the setting. A store that refuses says why.
fn write_recents(store: &mut Store, recents: &Recents) -> Result<(), String> {
    let mut lines = Vec::new();
    for (kind, list) in &recents.by_kind {
        for recent in list {
            lines.push(format!(
                "{}\t{}\t{}",
                kind.key(),
                place_id(recent.place),
                recent.label
            ));
        }
    }
    store
        .set_setting(RECENTS_KEY, &lines.join("\n"))
        .map_err(|error| error.to_string())
}

fn place_id(place: Place) -> i64 {
    match place {
        Place::Everywhere => 0,
        Place::Location(id) => id,
        Place::System(id) | Place::Region(id) => i64::from(id),
    }
}

/// The dropdowns that open a popup, so only one is open at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PopupKey {
    Group,
    Freight,
    Materials,
    Reserved,
    FilterPlace(usize),
    TargetMode(TypeId),
    Includes,
}

#[derive(Debug)]
struct Popup {
    open: Option<PopupKey>,
    rect: Rect,
}

impl Default for Popup {
    fn default() -> Self {
        Self {
            open: None,
            rect: Rect::NOTHING,
        }
    }
}

fn close_popup(popup: &mut Popup) {
    popup.open = None;
    popup.rect = Rect::NOTHING;
}

/// One drawn dropdown field and its popup state.
#[derive(Debug, Clone, Copy)]
struct Dropdown {
    anchor: Rect,
    open: bool,
}

impl Default for Dropdown {
    fn default() -> Self {
        Self {
            anchor: Rect::NOTHING,
            open: false,
        }
    }
}

/// Draws a dropdown field and opens or closes its popup, and closes it on a click outside.
fn dropdown_field(
    ui: &mut Ui,
    style: &Style,
    popup: &mut Popup,
    key: PopupKey,
    accessible: &str,
    value: &str,
    field_width: f32,
) -> (Dropdown, Response) {
    let was_open = popup.open == Some(key);
    let response = controls::dropdown_field(ui, style, accessible, value, field_width, was_open);
    let anchor = response.rect;
    let mut clicked = false;
    if response.clicked() {
        clicked = true;
        if was_open {
            close_popup(popup);
        } else {
            popup.open = Some(key);
            popup.rect = Rect::NOTHING;
        }
    }
    if popup.open == Some(key) && !clicked {
        let clicked_any = ui.input(|input| input.pointer.primary_clicked());
        let at = ui.input(|input| input.pointer.interact_pos());
        if clicked_any && at.is_some_and(|at| !anchor.contains(at) && !popup.rect.contains(at)) {
            close_popup(popup);
        }
    }
    let open = popup.open == Some(key);
    (Dropdown { anchor, open }, response)
}

fn row_dropdown(
    rows: &mut FormRows<'_>,
    style: &Style,
    label: &str,
    popup: &mut Popup,
    key: PopupKey,
    accessible: &str,
    value: &str,
) -> (Dropdown, Option<Response>) {
    let mut result = (Dropdown::default(), None);
    rows.narrow(label, |ui| {
        let w = ui.available_width();
        let (dropdown, response) = dropdown_field(ui, style, popup, key, accessible, value, w);
        result = (dropdown, Some(response));
    });
    result
}

fn draw_popup(
    ctx: &Context,
    style: &Style,
    id: Id,
    anchor: Rect,
    popup_width: f32,
    body: impl FnOnce(&mut Ui),
) -> Rect {
    let shown = Area::new(id)
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.left(), anchor.bottom() + space::XS))
        .show(ctx, |ui| {
            sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(popup_width);
                ui.spacing_mut().item_spacing.y = 0.0;
                body(ui);
            });
        });
    shown.response.rect
}

fn popup_line(ui: &mut Ui, style: &Style) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(1.0, style.line),
    );
}

fn option(ui: &mut Ui, selected: bool, text: &str) -> Response {
    ui.selectable_label(selected, text)
}

fn parse_multiplier(text: &str) -> Result<u32, String> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("Multiplier: a whole number from 1".to_owned());
    }
    text.parse::<u32>()
        .ok()
        .filter(|value| *value >= 1)
        .ok_or_else(|| "Multiplier: a whole number from 1".to_owned())
}

fn parse_warn_under(text: &str) -> Result<u8, String> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("Warn under: a whole number 0 to 100".to_owned());
    }
    text.parse::<u8>()
        .ok()
        .filter(|value| *value <= 100)
        .ok_or_else(|| "Warn under: a whole number 0 to 100".to_owned())
}

fn parse_units(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok().filter(|value| *value >= 1)
}

/// An include's count: a whole number from 1 that fits the stored count.
fn parse_count(text: &str) -> Option<u32> {
    u32::try_from(parse_units(text)?).ok()
}

fn system_label(sde: Option<&Sde>, id: u32) -> String {
    match sde.map(|sde| sde.system(id)) {
        Some(Ok(Some(system))) => system.name,
        _ => format!("System {id}"),
    }
}

fn region_label(sde: Option<&Sde>, id: u32) -> String {
    sde.and_then(|sde| sde.region_name(id).ok().flatten())
        .unwrap_or_else(|| format!("Region {id}"))
}

/// The label a place shows in the editor.
fn place_label(session: &Session, sde: Option<&Sde>, recents: &Recents, place: Place) -> String {
    match place {
        Place::Everywhere => "All places".to_owned(),
        Place::Location(id) => session.place_label(id, sde),
        Place::System(id) => system_label(sde, id),
        Place::Region(id) => recents
            .label_for(place)
            .unwrap_or_else(|| format!("Region {id}")),
    }
}

fn load_freight(
    store: &mut Store,
    sde: Option<&Sde>,
    notices: &mut Vec<Notice>,
) -> Vec<(i64, String)> {
    let routes = match store.routes() {
        Ok(routes) => routes,
        Err(error) => {
            push_error(
                notices,
                format!("Could not read the freight routes: {error}"),
            );
            return Vec::new();
        }
    };
    let mut raw: Vec<(i64, String, RouteRow)> = Vec::new();
    for route in routes {
        match store.services(route.id) {
            Ok(services) => {
                for service in services {
                    raw.push((service.id, service.name, route.clone()));
                }
            }
            Err(error) => push_error(
                notices,
                format!("Could not read the freight services: {error}"),
            ),
        }
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, name, _) in &raw {
        let count = counts.entry(name.to_lowercase()).or_insert(0);
        // Counts freight services in memory, far from the top of usize.
        *count = count.saturating_add(1);
    }
    let mut options: Vec<(i64, String)> = raw
        .into_iter()
        .map(|(id, name, route)| {
            let shared = counts.get(&name.to_lowercase()).copied().unwrap_or(0) > 1;
            let label = if shared {
                let ends = route_label(&route, " to ", |end| match end {
                    RouteEnd::System(id) => system_label(sde, id),
                    RouteEnd::Region(id) => region_label(sde, id),
                });
                format!("{name} ({ends})")
            } else {
                name
            };
            (id, label)
        })
        .collect();
    options.sort_by_cached_key(|(id, label)| (label.to_lowercase(), *id));
    options
}

impl Form {
    /// The stockpile the form describes. Every value has been checked before Save is enabled.
    fn stockpile(&self, needs: &BTreeMap<(i64, TypeId), u64>) -> Stockpile {
        Stockpile {
            id: self.id,
            name: self.name.clone(),
            group: {
                let group = self.group.trim();
                (!group.is_empty()).then(|| group.to_owned())
            },
            multiplier: parse_multiplier(&self.multiplier).unwrap_or(1),
            warn_under: parse_warn_under(&self.warn_under).unwrap_or(0),
            freight: self.freight,
            materials_at: self.materials_at,
            targets: self
                .targets
                .iter()
                .filter_map(|target| {
                    let (follows, ignore_multiplier, units) = match target.mode {
                        TargetMode::Typed => (None, false, parse_units(&target.units)?),
                        TargetMode::Fixed => (None, true, parse_units(&target.units)?),
                        TargetMode::Hub(hub) => {
                            let units = needs
                                .get(&(hub, target.type_id))
                                .copied()
                                .or(target.last_known)
                                .unwrap_or(1)
                                .max(1);
                            (Some(hub), false, units)
                        }
                    };
                    Some(Target {
                        type_id: target.type_id,
                        units,
                        ignore_multiplier,
                        follows,
                        build: target.build,
                    })
                })
                .collect(),
            includes: self
                .includes
                .iter()
                .filter_map(|include| {
                    Some(Include {
                        stockpile_id: include.stockpile_id,
                        count: parse_count(&include.count)?,
                    })
                })
                .collect(),
            filters: self.filters.iter().map(FilterRow::filter).collect(),
        }
    }

    /// Whether every field reads and every target and include has its number.
    fn can_save(&self) -> bool {
        parse_multiplier(&self.multiplier).is_ok()
            && parse_warn_under(&self.warn_under).is_ok()
            && self.targets.iter().all(|target| match target.mode {
                TargetMode::Typed | TargetMode::Fixed => parse_units(&target.units).is_some(),
                TargetMode::Hub(_) => true,
            })
            && self
                .includes
                .iter()
                .all(|include| parse_count(&include.count).is_some())
    }
}

/// Draws the form's cards and any message under them.
fn draw(
    form: &mut Form,
    ui: &mut Ui,
    cx: &mut Shared,
    needs: &BTreeMap<(i64, TypeId), u64>,
    error: Option<&str>,
) {
    let style = cx.style;
    ui.spacing_mut().item_spacing.x = space::M;
    if ui.available_width() < TWO_COLUMNS_WIDTH {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.vertical(|ui| {
            left_column(ui, cx, form);
            ui.add_space(space::M);
            right_column(ui, cx, form, needs);
        });
    } else {
        ui.columns(2, |columns| {
            let [left, right] = columns else {
                return;
            };
            left.spacing_mut().item_spacing.y = 0.0;
            right.spacing_mut().item_spacing.y = 0.0;
            left_column(left, cx, form);
            right_column(right, cx, form, needs);
        });
    }
    if let Some(error) = error {
        ui.add_space(space::M);
        ui.colored_label(style.neg, error);
    } else if !form.included_in.is_empty() {
        ui.add_space(space::M);
        ui.label(
            RichText::new(format!("Included in {}.", form.included_in.join(", ")))
                .font(text::BODY.font())
                .color(style.mute),
        );
    }
}

fn left_column(ui: &mut Ui, cx: &mut Shared, form: &mut Form) {
    stockpile_card(ui, cx, form);
    ui.add_space(space::M);
    let mut remove_filter: Option<usize> = None;
    for index in 0..form.filters.len() {
        let Form {
            id,
            filters,
            recents,
            popup,
            ..
        } = form;
        let Some(filter) = filters.get_mut(index) else {
            break;
        };
        if filter_card(ui, cx, *id, index, filter, recents, popup) {
            remove_filter = Some(index);
        }
        ui.add_space(space::M);
    }
    if let Some(index) = remove_filter {
        form.filters.remove(index);
        if let Some(open) = form.popup.open {
            match open {
                PopupKey::FilterPlace(open_index) if open_index == index => {
                    close_popup(&mut form.popup);
                }
                PopupKey::FilterPlace(open_index) if open_index > index => {
                    if let Some(previous) = open_index.checked_sub(1) {
                        form.popup.open = Some(PopupKey::FilterPlace(previous));
                    }
                }
                PopupKey::Group
                | PopupKey::Freight
                | PopupKey::Materials
                | PopupKey::Reserved
                | PopupKey::FilterPlace(_)
                | PopupKey::TargetMode(_)
                | PopupKey::Includes => {}
            }
        }
    }
    if form.includes.is_empty() {
        includes_card(ui, cx, form);
        ui.add_space(space::M);
    }
    if add_small_button(ui, &cx.style, "+ Filter", ButtonKind::Plain).clicked() {
        form.filters.push(FilterRow::new_default());
    }
}

fn right_column(
    ui: &mut Ui,
    cx: &mut Shared,
    form: &mut Form,
    needs: &BTreeMap<(i64, TypeId), u64>,
) {
    if !form.includes.is_empty() {
        includes_card(ui, cx, form);
        ui.add_space(space::M);
    }
    targets_card(ui, cx, form, needs);
}

fn stockpile_card(ui: &mut Ui, cx: &mut Shared, form: &mut Form) {
    let style = cx.style;
    let multiplier_error = parse_multiplier(&form.multiplier).err();
    let warn_error = parse_warn_under(&form.warn_under).err();
    let show_materials = form.targets.iter().any(|target| target.build);
    dialog_form_card(ui, &style, "Stockpile", |rows| {
        {
            let Form { name, .. } = form;
            rows.narrow("Name", |ui| {
                let field_width = ui.available_width();
                controls::text_input(ui, &style, name, "Name", field_width, Align::Min);
            });
        }
        group_row(rows, &style, form);
        {
            let Form { multiplier, .. } = form;
            rows.narrow("Multiplier", |ui| {
                controls::text_input(
                    ui,
                    &style,
                    multiplier,
                    "Multiplier",
                    FIELD_WIDTH,
                    Align::Max,
                );
            });
        }
        if let Some(error) = multiplier_error.as_deref() {
            error_row(rows, &style, error);
        }
        {
            let Form { warn_under, .. } = form;
            rows.narrow("Warn under", |ui| {
                controls::text_input(
                    ui,
                    &style,
                    warn_under,
                    "Warn under",
                    FIELD_WIDTH,
                    Align::Max,
                );
                ui.add_space(space::M);
                controls::unit(ui, &style, "%");
            });
        }
        if let Some(error) = warn_error.as_deref() {
            error_row(rows, &style, error);
        }
        freight_row(rows, &style, form);
        if show_materials {
            materials_row(rows, &style, form, cx);
        }
        reserved_row(rows, &style, form);
    });
}

fn error_row(rows: &mut FormRows<'_>, style: &Style, error: &str) {
    rows.narrow("", |ui| {
        ui.label(
            RichText::new(error)
                .font(text::BODY.font())
                .color(style.neg),
        );
    });
}

fn group_label(group: &str) -> String {
    let group = group.trim();
    if group.is_empty() {
        "No group".to_owned()
    } else {
        group.to_owned()
    }
}

fn group_row(rows: &mut FormRows<'_>, style: &Style, form: &mut Form) {
    let shown = group_label(&form.group);
    let accessible = format!("Group {shown}");
    let key = PopupKey::Group;
    let (dropdown, _response) = row_dropdown(
        rows,
        style,
        "Group",
        &mut form.popup,
        key,
        &accessible,
        &shown,
    );
    if !dropdown.open {
        return;
    }
    let Form {
        id,
        popup,
        group,
        groups,
        ..
    } = form;
    let mut picked: Option<Option<String>> = None;
    let mut close = false;
    let ctx = rows.ui().ctx().clone();
    let rect = draw_popup(
        &ctx,
        style,
        Id::new(("stockpile popup", "group", *id)),
        dropdown.anchor,
        dropdown.anchor.width(),
        |ui| {
            if ui
                .selectable_label(group.trim().is_empty(), "No group")
                .clicked()
            {
                picked = Some(None);
            }
            for existing in groups.iter() {
                if ui
                    .selectable_label(group == existing, existing.as_str())
                    .clicked()
                {
                    picked = Some(Some(existing.clone()));
                }
            }
            popup_line(ui, style);
            let response = controls::text_input(
                ui,
                style,
                group,
                "Group name",
                ui.available_width(),
                Align::Min,
            );
            if response.has_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                close = true;
            }
        },
    );
    popup.rect = rect;
    if let Some(pick) = picked {
        *group = pick.unwrap_or_default();
        close = true;
    }
    if close {
        close_popup(popup);
    }
}

fn freight_label(freight: Option<i64>, options: &[(i64, String)]) -> String {
    freight
        .and_then(|id| {
            options
                .iter()
                .find(|(option_id, _)| *option_id == id)
                .map(|(_, label)| label.clone())
        })
        .unwrap_or_else(|| "Not counted".to_owned())
}

fn freight_row(rows: &mut FormRows<'_>, style: &Style, form: &mut Form) {
    let shown = freight_label(form.freight, &form.freight_options);
    let accessible = format!("Freight {shown}");
    let key = PopupKey::Freight;
    let (dropdown, _response) = row_dropdown(
        rows,
        style,
        "Freight",
        &mut form.popup,
        key,
        &accessible,
        &shown,
    );
    if !dropdown.open {
        return;
    }
    let Form {
        id,
        popup,
        freight,
        freight_options,
        ..
    } = form;
    let mut picked: Option<Option<i64>> = None;
    let ctx = rows.ui().ctx().clone();
    let current = *freight;
    let rect = draw_popup(
        &ctx,
        style,
        Id::new(("stockpile popup", "freight", *id)),
        dropdown.anchor,
        dropdown.anchor.width(),
        |ui| {
            if option(ui, current.is_none(), "Not counted").clicked() {
                picked = Some(None);
            }
            for (option_id, label) in freight_options.iter() {
                if option(ui, current == Some(*option_id), label.as_str()).clicked() {
                    picked = Some(Some(*option_id));
                }
            }
        },
    );
    popup.rect = rect;
    if let Some(pick) = picked {
        *freight = pick;
        close_popup(popup);
    }
}

fn materials_row(rows: &mut FormRows<'_>, style: &Style, form: &mut Form, cx: &mut Shared) {
    let shown = if form.materials_at == Place::Everywhere {
        "All places".to_owned()
    } else {
        place_label(
            &cx.session,
            cx.sde.as_ref(),
            &form.recents,
            form.materials_at,
        )
    };
    let accessible = format!("Materials at {shown}");
    let key = PopupKey::Materials;
    let (dropdown, _response) = row_dropdown(
        rows,
        style,
        "Materials at",
        &mut form.popup,
        key,
        &accessible,
        &shown,
    );
    if !dropdown.open {
        return;
    }
    let Form {
        id,
        popup,
        materials_at,
        materials_query,
        recents,
        ..
    } = form;
    let mut picked = PlacePick::None;
    let ctx = rows.ui().ctx().clone();
    let chosen = (*materials_at != Place::Everywhere).then_some(*materials_at);
    let rect = draw_popup(
        &ctx,
        style,
        Id::new(("stockpile popup", "materials", *id)),
        dropdown.anchor,
        width::POPOVER,
        |ui| {
            picked = place_popup_body(
                ui,
                cx,
                materials_query,
                recents,
                chosen,
                false,
                "All places",
            );
        },
    );
    popup.rect = rect;
    apply_place_pick(
        picked,
        &mut *materials_at,
        materials_query,
        recents,
        popup,
        cx,
    );
}

fn reserved_row(rows: &mut FormRows<'_>, style: &Style, form: &mut Form) {
    let shown = match form.short_mode {
        ShortMode::AfterPlans => "Left out",
        ShortMode::RightNow => "Counted",
    };
    let accessible = format!("Reserved {shown}");
    let key = PopupKey::Reserved;
    let (dropdown, response) = row_dropdown(
        rows,
        style,
        "Reserved",
        &mut form.popup,
        key,
        &accessible,
        shown,
    );
    if let Some(response) = response {
        drop(response.on_hover_text("Stock that plans have reserved"));
    }
    if !dropdown.open {
        return;
    }
    let Form {
        id,
        popup,
        short_mode,
        ..
    } = form;
    let mut picked: Option<ShortMode> = None;
    let ctx = rows.ui().ctx().clone();
    let current = *short_mode;
    let rect = draw_popup(
        &ctx,
        style,
        Id::new(("stockpile popup", "reserved", *id)),
        dropdown.anchor,
        dropdown.anchor.width(),
        |ui| {
            if option(ui, current == ShortMode::AfterPlans, "Left out").clicked() {
                picked = Some(ShortMode::AfterPlans);
            }
            if option(ui, current == ShortMode::RightNow, "Counted").clicked() {
                picked = Some(ShortMode::RightNow);
            }
        },
    );
    popup.rect = rect;
    if let Some(mode) = picked {
        *short_mode = mode;
        close_popup(popup);
    }
}

fn filter_card(
    ui: &mut Ui,
    cx: &mut Shared,
    form_id: i64,
    index: usize,
    filter: &mut FilterRow,
    recents: &mut Recents,
    popup: &mut Popup,
) -> bool {
    let style = cx.style;
    let characters = character_names(&cx.session);
    let mut remove = false;
    dialog_form_card_with(
        ui,
        &style,
        // The index is below the filter count, which fits in isize::MAX, so adding one cannot overflow.
        &format!("Filter {}", index.saturating_add(1)),
        |ui| {
            if add_small_button(ui, &style, "Remove", ButtonKind::Plain).clicked() {
                remove = true;
            }
        },
        |rows| {
            rows.narrow("Counts", |ui| {
                ui.spacing_mut().item_spacing.x = space::M;
                source_tick(ui, filter, Source::Assets, "Assets");
                source_tick(ui, filter, Source::SellOrders, "Sell orders");
            });
            rows.narrow("", |ui| {
                ui.spacing_mut().item_spacing.x = space::M;
                source_tick(ui, filter, Source::BuyOrders, "Buy orders");
                source_tick(ui, filter, Source::Jobs, "Jobs");
            });
            rows.narrow("Characters", |ui| {
                ui.checkbox(&mut filter.all, "All characters");
            });
            if !filter.all {
                for (id, name) in &characters {
                    rows.narrow("", |ui| {
                        let mut ticked = filter.only.contains(id);
                        if ui.checkbox(&mut ticked, name.as_str()).changed() {
                            if ticked {
                                filter.only.insert(*id);
                            } else {
                                filter.only.remove(id);
                            }
                        }
                    });
                }
                let unknown: Vec<CharacterId> = filter
                    .only
                    .iter()
                    .filter(|id| !characters.iter().any(|(known, _)| known == *id))
                    .copied()
                    .collect();
                for id in unknown {
                    rows.narrow("", |ui| {
                        ui.label(format!("Character {id}"));
                    });
                }
            }
            let shown = filter
                .chosen
                .as_ref()
                .map_or("All", |(_, label)| label.as_str());
            let accessible = format!("Place {shown}");
            let key = PopupKey::FilterPlace(index);
            let (dropdown, _response) =
                row_dropdown(rows, &style, "Place", popup, key, &accessible, shown);
            if !dropdown.open {
                return;
            }
            let mut picked = PlacePick::None;
            let ctx = rows.ui().ctx().clone();
            let chosen = filter.chosen.as_ref().map(|(place, _)| *place);
            let rect = draw_popup(
                &ctx,
                &style,
                Id::new(("stockpile popup", "filter place", form_id, index)),
                dropdown.anchor,
                width::POPOVER,
                |ui| {
                    picked =
                        place_popup_body(ui, cx, &mut filter.query, recents, chosen, true, "All");
                },
            );
            popup.rect = rect;
            apply_place_pick_to_filter(picked, filter, recents, popup, cx);
        },
    );
    remove
}

fn source_tick(ui: &mut Ui, filter: &mut FilterRow, source: Source, label: &str) {
    let mut on = filter.sources.contains(&source);
    if ui.checkbox(&mut on, label).changed() {
        if on {
            filter.sources.insert(source);
        } else {
            filter.sources.remove(&source);
        }
    }
}

fn apply_place_pick_to_filter(
    picked: PlacePick,
    filter: &mut FilterRow,
    recents: &mut Recents,
    popup: &mut Popup,
    cx: &mut Shared,
) {
    match picked {
        PlacePick::None => {}
        PlacePick::All => {
            filter.chosen = None;
            filter.query.clear();
            close_popup(popup);
        }
        PlacePick::Place(place, label) => {
            filter.chosen = Some((place, label.clone()));
            filter.query.clear();
            close_popup(popup);
            remember_place(recents, place, label, cx);
        }
    }
}

fn apply_place_pick(
    picked: PlacePick,
    materials_at: &mut Place,
    query: &mut String,
    recents: &mut Recents,
    popup: &mut Popup,
    cx: &mut Shared,
) {
    match picked {
        PlacePick::None => {}
        PlacePick::All => {
            *materials_at = Place::Everywhere;
            query.clear();
            close_popup(popup);
        }
        PlacePick::Place(place, label) => {
            *materials_at = place;
            query.clear();
            close_popup(popup);
            remember_place(recents, place, label, cx);
        }
    }
}

fn remember_place(recents: &mut Recents, place: Place, label: String, cx: &mut Shared) {
    recents.record(place, label);
    if let Err(error) = write_recents(&mut cx.store, recents) {
        push_error(
            &mut cx.notices,
            format!("Could not keep the recent places: {error}"),
        );
    }
}

/// The characters the session knows: the login's, then jEve's not logged in, by name.
fn character_names(session: &Session) -> Vec<(CharacterId, String)> {
    let mut names = Vec::new();
    let mut seen = BTreeSet::new();
    for character in session.characters() {
        if let Ok(id) = CharacterId::try_from(character.id)
            && seen.insert(id)
        {
            names.push((id, character.name.clone()));
        }
    }
    if let Some(jeve) = session.jeve() {
        let mut rest: Vec<(CharacterId, String)> = jeve
            .characters
            .iter()
            .filter(|character| seen.insert(character.character_id))
            .map(|character| (character.character_id, character.name.clone()))
            .collect();
        rest.sort_by_cached_key(|(_, name)| name.to_lowercase());
        names.extend(rest);
    }
    names
}

enum PlacePick {
    None,
    All,
    Place(Place, String),
}

fn place_popup_body(
    ui: &mut Ui,
    cx: &mut Shared,
    query: &mut String,
    recents: &Recents,
    chosen: Option<Place>,
    include_regions: bool,
    all_label: &str,
) -> PlacePick {
    let style = cx.style;
    if ui.selectable_label(chosen.is_none(), all_label).clicked() {
        return PlacePick::All;
    }
    let field_width = ui.available_width();
    controls::text_input(ui, &style, query, "Search places", field_width, Align::Min);
    ui.add_space(space::XS);
    let mut picked = None;
    if query.trim().is_empty() {
        for kind in [PlaceKind::Location, PlaceKind::System, PlaceKind::Region] {
            if kind == PlaceKind::Region && !include_regions {
                continue;
            }
            for recent in recents.of(kind) {
                if ui
                    .selectable_label(chosen == Some(recent.place), recent.label.as_str())
                    .clicked()
                {
                    picked = Some((recent.place, recent.label.clone()));
                }
            }
        }
    } else {
        for (place, label) in place_matches(query, include_regions, cx) {
            if ui
                .selectable_label(chosen == Some(place), label.as_str())
                .clicked()
            {
                picked = Some((place, label));
            }
        }
    }
    match picked {
        Some((place, label)) => PlacePick::Place(place, label),
        None => PlacePick::None,
    }
}

/// The places that match a query: stations, structures, systems and, when asked, regions.
fn place_matches(query: &str, include_regions: bool, cx: &mut Shared) -> Vec<(Place, String)> {
    let mut found = Vec::new();
    let Some(sde) = cx.sde.as_ref() else {
        return found;
    };
    match sde.search_stations(query, SEARCH_LIMIT) {
        Ok(stations) => found.extend(
            stations
                .into_iter()
                .map(|(id, name)| (Place::Location(id), name)),
        ),
        Err(error) => push_error(
            &mut cx.notices,
            format!("Could not search the stations: {error}"),
        ),
    }
    let needle = query.trim().to_lowercase();
    let mut structures: Vec<(Place, String)> = cx
        .session
        .structures()
        .keys()
        .map(|id| (Place::Location(*id), cx.session.place_label(*id, Some(sde))))
        .filter(|(_, label)| label.to_lowercase().contains(&needle))
        .collect();
    structures.sort_by_cached_key(|(_, label)| label.to_lowercase());
    found.extend(structures);
    match sde.search_systems(query, SEARCH_LIMIT) {
        Ok(systems) => {
            for id in systems {
                let name = system_label(Some(sde), id);
                found.push((Place::System(id), name));
            }
        }
        Err(error) => push_error(
            &mut cx.notices,
            format!("Could not search the systems: {error}"),
        ),
    }
    if include_regions {
        match sde.search_regions(query, SEARCH_LIMIT) {
            Ok(regions) => found.extend(
                regions
                    .into_iter()
                    .map(|(id, name)| (Place::Region(id), name)),
            ),
            Err(error) => push_error(
                &mut cx.notices,
                format!("Could not search the regions: {error}"),
            ),
        }
    }
    found.truncate(SEARCH_LIMIT);
    found
}

/// Draws a row of a dialog card's body without a label column.
fn card_row<R>(ui: &mut Ui, style: &Style, drawn: &mut usize, add: impl FnOnce(&mut Ui) -> R) -> R {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::FORM_ROW), Sense::hover());
    if *drawn > 0 {
        ui.painter().hline(
            rect.left()..=rect.right(),
            rect.top() - 0.5,
            Stroke::new(1.0, style.row),
        );
    }
    // Counts rows drawn in one card, far from the top of usize.
    *drawn = drawn.saturating_add(1);
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::L, rect.top()),
        pos2(rect.right() - space::L, rect.bottom() - 1.0),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;
    add(&mut row)
}

fn includes_card(ui: &mut Ui, cx: &mut Shared, form: &mut Form) {
    let style = cx.style;
    let add_clicked = Cell::new(false);
    let add_anchor = Cell::new(Rect::NOTHING);
    let mut remove_index: Option<usize> = None;
    {
        let Form {
            includes, others, ..
        } = &mut *form;
        let names: BTreeMap<i64, String> = others.iter().cloned().collect();
        let has_includes = !includes.is_empty();
        dialog_form_card_with(
            ui,
            &style,
            "Included stockpiles",
            |ui| {
                if has_includes {
                    let response = add_small_button(ui, &style, "+ Stockpile", ButtonKind::Plain);
                    add_anchor.set(response.rect);
                    if response.clicked() {
                        add_clicked.set(true);
                    }
                }
            },
            |rows| {
                let mut drawn = 0usize;
                if !has_includes {
                    let inner = rows.ui();
                    card_row(inner, &style, &mut drawn, |row| {
                        row.label(
                            RichText::new("None")
                                .font(text::BODY.font())
                                .color(style.mute),
                        );
                        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let response =
                                add_small_button(ui, &style, "+ Stockpile", ButtonKind::Plain);
                            add_anchor.set(response.rect);
                            if response.clicked() {
                                add_clicked.set(true);
                            }
                        });
                    });
                } else {
                    for (index, include) in includes.iter_mut().enumerate() {
                        let name = names
                            .get(&include.stockpile_id)
                            .cloned()
                            .unwrap_or_else(|| format!("stockpile {}", include.stockpile_id));
                        if include_row(rows, &style, &mut drawn, include, &name) {
                            remove_index = Some(index);
                        }
                    }
                }
            },
        );
    }
    include_picker(ui.ctx(), &style, form, add_anchor.get(), add_clicked.get());
    if let Some(index) = remove_index {
        form.includes.remove(index);
    }
}

fn include_row(
    rows: &mut FormRows<'_>,
    style: &Style,
    drawn: &mut usize,
    include: &mut IncludeRow,
    name: &str,
) -> bool {
    let mut remove_clicked = false;
    let inner = rows.ui();
    card_row(inner, style, drawn, |row| {
        let name_width = (row.available_width()
            - (REMOVE_WIDTH + space::M + NUMBER_WIDTH + space::S + MULTIPLY_WIDTH + space::S))
            .max(0.0);
        truncated_label(row, style, name, name_width);
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icon_button(ui, style, X, "Remove stockpile").clicked() {
                remove_clicked = true;
            }
            ui.add_space(space::M);
            controls::text_input(
                ui,
                style,
                &mut include.count,
                "Count",
                NUMBER_WIDTH,
                Align::Max,
            );
            ui.add_space(space::S);
            ui.label(RichText::new("×").font(text::BODY.font()).color(style.mute));
        });
    });
    if parse_count(&include.count).is_none() {
        let inner = rows.ui();
        card_row(inner, style, drawn, |row| {
            row.label(
                RichText::new("Count: a whole number from 1")
                    .font(text::BODY.font())
                    .color(style.neg),
            );
        });
    }
    remove_clicked
}

fn include_picker(
    ctx: &Context,
    style: &Style,
    form: &mut Form,
    add_anchor: Rect,
    add_clicked: bool,
) {
    let Form {
        id,
        includes,
        others,
        popup,
        ..
    } = form;
    if add_clicked {
        if popup.open == Some(PopupKey::Includes) {
            close_popup(popup);
        } else {
            popup.open = Some(PopupKey::Includes);
            popup.rect = Rect::NOTHING;
        }
    }
    if popup.open == Some(PopupKey::Includes) && !add_clicked {
        let clicked = ctx.input(|input| input.pointer.primary_clicked());
        let at = ctx.input(|input| input.pointer.interact_pos());
        if clicked && at.is_some_and(|at| !add_anchor.contains(at) && !popup.rect.contains(at)) {
            close_popup(popup);
        }
    }
    if popup.open != Some(PopupKey::Includes) || add_anchor == Rect::NOTHING {
        return;
    }
    let taken: BTreeSet<i64> = includes
        .iter()
        .map(|include| include.stockpile_id)
        .chain(std::iter::once(*id))
        .collect();
    let available: Vec<(i64, String)> = others
        .iter()
        .filter(|(other_id, _)| !taken.contains(other_id))
        .cloned()
        .collect();
    let mut picked: Option<String> = None;
    let rect = draw_popup(
        ctx,
        style,
        Id::new(("stockpile popup", "includes", *id)),
        add_anchor,
        width::POPOVER,
        |ui| {
            if available.is_empty() {
                ui.label(
                    RichText::new("None")
                        .font(text::BODY.font())
                        .color(style.mute),
                );
            }
            for (_, name) in &available {
                if option(ui, false, name.as_str()).clicked() {
                    picked = Some(name.clone());
                }
            }
        },
    );
    popup.rect = rect;
    if let Some(name) = picked
        && let Some((stockpile_id, _)) = others.iter().find(|(_, other_name)| *other_name == name)
    {
        includes.push(IncludeRow {
            stockpile_id: *stockpile_id,
            count: "1".to_owned(),
        });
        close_popup(popup);
    }
}

fn truncated_label(ui: &mut Ui, style: &Style, text: &str, label_width: f32) -> Response {
    let font = text::BODY.font();
    let galley = WidgetText::from(RichText::new(text).font(font.clone()).color(style.text))
        .into_galley(ui, Some(TextWrapMode::Truncate), label_width, font);
    let (rect, response) =
        ui.allocate_exact_size(vec2(label_width, height::CONTROL), Sense::hover());
    let pos = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, style.text);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), text));
    response.on_hover_text(text)
}

fn amount_text(ui: &mut Ui, style: &Style, value: &str) -> Response {
    let font = text::BODY.font();
    let max_text = (NUMBER_WIDTH - 2.0 * TEXT_PAD).max(0.0);
    let galley = WidgetText::from(RichText::new(value).font(font.clone()).color(style.mute))
        .into_galley(ui, Some(TextWrapMode::Truncate), max_text, font);
    let (rect, response) =
        ui.allocate_exact_size(vec2(NUMBER_WIDTH, height::CONTROL), Sense::hover());
    let pos = pos2(
        rect.right() - TEXT_PAD - galley.size().x,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, style.mute);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), value));
    response
}

fn target_mode_label(mode: TargetMode, hubs: &[(i64, String)]) -> String {
    match mode {
        TargetMode::Typed => "Typed".to_owned(),
        TargetMode::Fixed => "Fixed".to_owned(),
        TargetMode::Hub(hub) => hubs
            .iter()
            .find(|(hub_id, _)| *hub_id == hub)
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| format!("Hub {hub}")),
    }
}

fn target_error(target: &TargetRow) -> Option<&'static str> {
    match target.mode {
        TargetMode::Typed | TargetMode::Fixed => parse_units(&target.units)
            .is_none()
            .then_some("Units: a whole number from 1"),
        TargetMode::Hub(_) => None,
    }
}

/// Switches a target to `mode`. A followed amount is never multiplied, so with a multiplier above 1
/// it becomes a Fixed amount and stays as it was.
fn set_target_mode(
    target: &mut TargetRow,
    mode: TargetMode,
    needs: &BTreeMap<(i64, TypeId), u64>,
    multiplied: bool,
) {
    let was_hub = matches!(target.mode, TargetMode::Hub(_));
    let mode = if was_hub && multiplied && mode == TargetMode::Typed {
        TargetMode::Fixed
    } else {
        mode
    };
    match mode {
        TargetMode::Typed | TargetMode::Fixed => {
            if was_hub {
                target.units = target
                    .last_known
                    .map(|units| units.to_string())
                    .unwrap_or_default();
                target.last_known = None;
            }
            target.mode = mode;
        }
        TargetMode::Hub(hub) => {
            let known = needs.get(&(hub, target.type_id)).copied();
            if was_hub {
                target.last_known = known.or(target.last_known);
            } else {
                target.last_known = known.or_else(|| parse_units(&target.units));
            }
            target.mode = TargetMode::Hub(hub);
        }
    }
}

struct TargetDraw<'a> {
    style: Style,
    form_id: i64,
    popup: &'a mut Popup,
    focus: &'a mut Option<TypeId>,
    hubs: &'a [(i64, String)],
    recipes: Option<&'a RecipeBook>,
    needs: &'a BTreeMap<(i64, TypeId), u64>,
    multiplier_above: bool,
    ctx: Context,
}

fn targets_card(
    ui: &mut Ui,
    cx: &mut Shared,
    form: &mut Form,
    needs: &BTreeMap<(i64, TypeId), u64>,
) {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let Form {
        id,
        targets,
        popup,
        item_query,
        focus,
        hubs,
        recipes,
        multiplier,
        ..
    } = form;
    let form_id = *id;
    let count_label = kit_fmt::count(
        u64::try_from(targets.len()).unwrap_or(u64::MAX),
        "item",
        sep,
    );
    let mut draw = TargetDraw {
        style,
        form_id,
        popup,
        focus,
        hubs,
        recipes: recipes.as_ref(),
        needs,
        multiplier_above: parse_multiplier(multiplier).is_ok_and(|value| value > 1),
        ctx: ui.ctx().clone(),
    };
    dialog_form_card_with(
        ui,
        &style,
        "Targets",
        |ui| {
            ui.label(
                RichText::new(count_label.as_str())
                    .font(text::BODY.font())
                    .color(style.mute),
            );
        },
        |rows| {
            let mut drawn = 0usize;
            let mut remove_target: Option<usize> = None;
            for index in 0..targets.len() {
                let Some(target) = targets.get_mut(index) else {
                    break;
                };
                if draw_target_row(rows, cx, &mut drawn, &mut draw, target) {
                    remove_target = Some(index);
                }
            }
            if let Some(index) = remove_target {
                targets.remove(index);
            }
            target_search(rows, cx, &mut drawn, &mut draw, targets, item_query);
        },
    );
}

fn draw_target_row(
    rows: &mut FormRows<'_>,
    cx: &mut Shared,
    drawn: &mut usize,
    draw: &mut TargetDraw<'_>,
    target: &mut TargetRow,
) -> bool {
    let style = draw.style;
    let type_id = target.type_id;
    let name = type_name(type_id, cx.sde.as_ref(), &mut cx.notices);
    if let TargetMode::Hub(hub) = target.mode
        && let Some(&units) = draw.needs.get(&(hub, type_id))
    {
        target.last_known = Some(units);
    }
    let mode = target.mode;
    let mode_label = target_mode_label(mode, draw.hubs);
    let accessible = format!("Target {name} {mode_label}");
    let mut remove_clicked = false;
    let mut anchor = Rect::NOTHING;
    let mut dropdown_open = false;
    let inner = rows.ui();
    card_row(inner, &style, drawn, |row| {
        truncated_label(row, &style, &name, TARGET_ITEM_WIDTH);
        row.add_space(space::S);
        let (dropdown, _response) = dropdown_field(
            row,
            &style,
            draw.popup,
            PopupKey::TargetMode(type_id),
            &accessible,
            &mode_label,
            TARGET_DROPDOWN_WIDTH,
        );
        anchor = dropdown.anchor;
        dropdown_open = dropdown.open;
        row.add_space(space::S);
        let has_recipe = draw.recipes.is_some_and(|book| book.get(type_id).is_some());
        let _build = row
            .add_enabled(has_recipe, Checkbox::new(&mut target.build, "Build"))
            .on_disabled_hover_text("No blueprint");
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icon_button(ui, &style, X, "Remove item").clicked() {
                remove_clicked = true;
            }
            ui.add_space(space::M);
            match target.mode {
                TargetMode::Typed | TargetMode::Fixed => {
                    let response = controls::text_input(
                        ui,
                        &style,
                        &mut target.units,
                        "Units",
                        NUMBER_WIDTH,
                        Align::Max,
                    );
                    if *draw.focus == Some(type_id) {
                        response.request_focus();
                        *draw.focus = None;
                    }
                }
                TargetMode::Hub(hub) => {
                    let shown = draw.needs.get(&(hub, type_id)).map_or_else(
                        || kit_fmt::MISSING.to_owned(),
                        |units| super::count_text(*units),
                    );
                    amount_text(ui, &style, &shown);
                }
            }
        });
    });
    if let Some(error) = target_error(target) {
        let inner = rows.ui();
        card_row(inner, &style, drawn, |row| {
            row.label(
                RichText::new(error)
                    .font(text::BODY.font())
                    .color(style.neg),
            );
        });
    }
    if dropdown_open {
        target_mode_popup(draw, anchor, target);
    }
    remove_clicked
}

fn target_mode_popup(draw: &mut TargetDraw<'_>, anchor: Rect, target: &mut TargetRow) {
    let style = draw.style;
    let mode = target.mode;
    let show_fixed = draw.multiplier_above || mode == TargetMode::Fixed;
    let mut picked_mode: Option<TargetMode> = None;
    let rect = draw_popup(
        &draw.ctx,
        &style,
        Id::new((
            "stockpile popup",
            "target mode",
            draw.form_id,
            target.type_id,
        )),
        anchor,
        TARGET_DROPDOWN_WIDTH,
        |ui| {
            if option(ui, mode == TargetMode::Typed, "Typed").clicked() {
                picked_mode = Some(TargetMode::Typed);
            }
            if show_fixed {
                let response =
                    option(ui, mode == TargetMode::Fixed, "Fixed").on_hover_text("Not multiplied");
                if response.clicked() {
                    picked_mode = Some(TargetMode::Fixed);
                }
            }
            popup_line(ui, &style);
            for (hub_id, hub_name) in draw.hubs {
                if option(ui, mode == TargetMode::Hub(*hub_id), hub_name.as_str()).clicked() {
                    picked_mode = Some(TargetMode::Hub(*hub_id));
                }
            }
        },
    );
    draw.popup.rect = rect;
    if let Some(new_mode) = picked_mode {
        close_popup(draw.popup);
        set_target_mode(target, new_mode, draw.needs, draw.multiplier_above);
    }
}

fn target_search(
    rows: &mut FormRows<'_>,
    cx: &mut Shared,
    drawn: &mut usize,
    draw: &mut TargetDraw<'_>,
    targets: &mut Vec<TargetRow>,
    item_query: &mut String,
) {
    let style = draw.style;
    let mut field = Rect::NOTHING;
    let mut typed = false;
    let inner = rows.ui();
    card_row(inner, &style, drawn, |row| {
        let field_width = row.available_width();
        let response = search_input(row, item_query, "Search items", field_width);
        response.widget_info(|| {
            let mut info =
                WidgetInfo::labeled(WidgetType::TextEdit, row.is_enabled(), "Search items");
            info.current_text_value = Some(item_query.clone());
            info
        });
        field = response.rect;
        typed = response.changed();
    });
    let mut picked_item: Option<TypeId> = None;
    if !item_query.trim().is_empty()
        && let Some(sde) = cx.sde.as_ref()
    {
        match sde.search(item_query, SEARCH_LIMIT) {
            Ok(ids) => {
                let list: Vec<(TypeId, String)> = ids
                    .iter()
                    .map(|id| (*id, type_name(*id, Some(sde), &mut cx.notices)))
                    .collect();
                let inner = rows.ui();
                inner.add_space(space::S);
                for (id, name) in list {
                    inner.horizontal(|ui| {
                        ui.add_space(space::L);
                        if add_small_button(ui, &style, &name, ButtonKind::Plain).clicked() {
                            picked_item = Some(id);
                        }
                    });
                }
                inner.add_space(space::S);
                // On a small window the matches would start under the edge.
                if typed {
                    inner.scroll_to_rect(field, Some(Align::Min));
                }
            }
            Err(error) => push_error(
                &mut cx.notices,
                format!("Could not search the items: {error}"),
            ),
        }
    }
    if let Some(id) = picked_item {
        if targets.iter().any(|target| target.type_id == id) {
            *draw.focus = Some(id);
        } else {
            targets.push(TargetRow {
                type_id: id,
                mode: TargetMode::Typed,
                units: String::new(),
                last_known: None,
                build: false,
            });
            *draw.focus = Some(id);
        }
        item_query.clear();
        // The picked item takes a row above the field, so the field moves down by two at most.
        rows.ui()
            .scroll_to_rect(field.translate(vec2(0.0, 2.0 * field.height())), None);
    }
}

/// The item search field: a themed field with its placeholder when empty.
fn search_input(ui: &mut Ui, text: &mut String, label: &str, field_width: f32) -> Response {
    ui.add_sized(
        vec2(field_width, height::CONTROL),
        TextEdit::singleline(text)
            .hint_text(label)
            .horizontal_align(Align::Min)
            .vertical_align(Align::Center),
    )
}

#[cfg(test)]
mod target_mode_tests {
    use super::*;

    #[test]
    fn a_target_put_back_on_an_unread_hub_keeps_its_remembered_amount() {
        let mut target = TargetRow {
            type_id: 587,
            mode: TargetMode::Hub(1),
            units: String::new(),
            last_known: Some(240),
            build: false,
        };
        let unread = BTreeMap::new();
        set_target_mode(&mut target, TargetMode::Typed, &unread, false);
        assert_eq!(target.units, "240");
        set_target_mode(&mut target, TargetMode::Hub(1), &unread, false);
        assert_eq!(target.last_known, Some(240));

        // In a stockpile kept ten times over the 240 stay 240.
        set_target_mode(&mut target, TargetMode::Typed, &unread, true);
        assert_eq!(target.mode, TargetMode::Fixed);
        assert_eq!(target.units, "240");
    }
}
