//! The Freight services panel: every rate card (service), its route, and the hubs that haul with
//! it. Routes are kept in the store but shown only through the services that use them.

use std::collections::BTreeMap;
use std::sync::Arc;

use egui::{Align, Id, Label, RichText, Stroke, Ui, vec2};
use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::volume::Volume;
use mop_sde::{RouteKind, Sde, StarMap};
use mop_store::hubs::Hauling;
use mop_store::{Density, RouteEnd, RouteRow, ServiceRow, StoreError};

use super::fields;
pub(crate) use super::fields::{isk as parse_isk, m3 as parse_m3, percent as parse_percent};
use super::parts::{self, Search};
use super::store_text;
use crate::Shared;
use crate::freight_presets::{PRESETS, Preset};
use crate::kit::cards::{FormRows, dialog_footer, form_rows, table_card};
use crate::kit::controls::{choices, text_input};
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_button, add_enabled_button, add_small_button};
use crate::markets::freight::{end_label, route_label};
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row, SortKey};
use crate::theme::{Style, space, text};

/// How many places the search under a route field lists.
const SEARCH_LIMIT: usize = 10;
/// How many of those places may be regions.
const REGION_LIMIT: usize = 3;
/// The most service rows the list shows before it scrolls.
const TABLE_ROWS: usize = 12;
/// The card width under which the editor's two columns stack, in points.
const TWO_COLUMNS_MIN: f32 = 640.0;
/// The card width under which a store error sits above the footer, in points.
const FOOTER_NARROW: f32 = 640.0;
/// A small amount of ISK in ten-thousandths: under 1,000 ISK the table keeps the cents.
const CENTS_BELOW: u128 = 1_000 * 10_000;

/// What the panel keeps between frames, in the window's temporary memory.
#[derive(Default)]
pub(super) struct Panel {
    tried: bool,
    data: Option<Data>,
    load_error: Option<String>,
    sep: Separators,
    selected: Option<i64>,
    form: Option<ServiceForm>,
    /// The store's refusal of the last save or delete, shown by the editor card.
    error: Option<String>,
}

impl Panel {
    /// Reads the store again the next time the section draws. A form being filled in stays.
    pub(super) fn refresh(&mut self) {
        self.tried = false;
        self.data = None;
        self.load_error = None;
        self.error = None;
    }
}

/// What the panel reads once: every service with its route's system names, the star map and the
/// hubs that haul with each service.
struct Data {
    services: Vec<ServiceEntry>,
    routes: Vec<RouteRow>,
    map: Arc<StarMap>,
    used_by: BTreeMap<i64, Vec<String>>,
}

/// One service with the route it sits on and the names its ends show.
struct ServiceEntry {
    service: ServiceRow,
    route: RouteRow,
    from_name: String,
    to_name: String,
}

impl ServiceEntry {
    fn route_label(&self) -> String {
        route_label(&self.route, " → ", |end| {
            if end == self.route.from {
                self.from_name.clone()
            } else {
                self.to_name.clone()
            }
        })
    }
}

/// The service editor: one text per field, so an error stays put while the rest is typed.
#[derive(Debug, Clone)]
struct ServiceForm {
    editing: Option<i64>,
    name: String,
    from: Option<RouteEnd>,
    from_name: String,
    to: Option<RouteEnd>,
    to_name: String,
    from_search: Search,
    to_search: Search,
    route_kind: RouteKind,
    jumps: String,
    per_m3: String,
    per_jump: String,
    per_contract: String,
    collateral: String,
    minimum: String,
    max_m3: String,
    max_collateral: String,
}

/// The values of a service form that parsed, ready to store.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ServiceValues {
    card: RateCard,
    route_kind: RouteKind,
    jumps: Option<u32>,
}

/// What a button or a form asked for in this frame.
enum Action {
    NewService,
    NewFromPreset(usize),
    SelectService(i64),
    Delete,
    Cancel,
    Save(ServiceValues),
}

/// The parsed number fields of the service form. Each one is the value or the error its field shows.
struct Numbers {
    per_m3: Result<Option<Money>, String>,
    per_jump: Result<Option<Money>, String>,
    per_contract: Result<Option<Money>, String>,
    collateral: Result<Option<Rate>, String>,
    minimum: Result<Option<Money>, String>,
    max_m3: Result<Option<Volume>, String>,
    max_collateral: Result<Option<Money>, String>,
    jumps: Result<Option<u32>, String>,
}

impl ServiceForm {
    fn new() -> Self {
        Self {
            editing: None,
            name: String::new(),
            from: None,
            from_name: String::new(),
            to: None,
            to_name: String::new(),
            from_search: Search::default(),
            to_search: Search::default(),
            route_kind: RouteKind::Shortest,
            jumps: String::new(),
            per_m3: String::new(),
            per_jump: String::new(),
            per_contract: String::new(),
            collateral: String::new(),
            minimum: String::new(),
            max_m3: String::new(),
            max_collateral: String::new(),
        }
    }

    fn edit(entry: &ServiceEntry, sep: Separators) -> Self {
        let service = &entry.service;
        let card = &service.card;
        Self {
            editing: Some(service.id),
            name: service.name.clone(),
            from: Some(entry.route.from),
            from_name: field_name(entry.route.from, &entry.from_name),
            to: Some(entry.route.to),
            to_name: field_name(entry.route.to, &entry.to_name),
            from_search: Search::default(),
            to_search: Search::default(),
            route_kind: service.route_kind,
            jumps: service
                .jumps_override
                .map_or_else(String::new, |jumps| jumps.to_string()),
            per_m3: card.per_m3.map_or_else(String::new, |amount| {
                fmt::field(&two_decimals(&amount.to_plain()), sep)
            }),
            per_jump: money_field(card.per_jump, sep),
            per_contract: money_field(card.per_contract, sep),
            collateral: card.collateral.map_or_else(String::new, |rate| {
                fmt::field(&rate.to_percent_string(), sep)
            }),
            minimum: money_field(card.minimum, sep),
            max_m3: card
                .max_m3
                .map_or_else(String::new, |volume| fmt::field(&volume.to_plain(), sep)),
            max_collateral: money_field(card.max_collateral, sep),
        }
    }
}

/// A saved end's name as its field writes it.
fn field_name(end: RouteEnd, name: &str) -> String {
    match end {
        RouteEnd::System(_) => name.to_owned(),
        RouteEnd::Region(_) => region_field(name),
    }
}

impl ServiceForm {
    /// A new service with a preset's name, rates, limits and route kind. Its ends stay empty.
    fn from_preset(preset: &Preset, sep: Separators) -> Self {
        let card = &preset.card;
        Self {
            name: preset.name.to_owned(),
            route_kind: preset.route_kind,
            per_m3: card.per_m3.map_or_else(String::new, |amount| {
                fmt::field(&two_decimals(&amount.to_plain()), sep)
            }),
            per_jump: money_field(card.per_jump, sep),
            per_contract: money_field(card.per_contract, sep),
            collateral: card.collateral.map_or_else(String::new, |rate| {
                fmt::field(&rate.to_percent_string(), sep)
            }),
            minimum: money_field(card.minimum, sep),
            max_m3: card
                .max_m3
                .map_or_else(String::new, |volume| fmt::field(&volume.to_plain(), sep)),
            max_collateral: money_field(card.max_collateral, sep),
            ..Self::new()
        }
    }
}

/// The Presets card: one small button per preset in its title row, with its tip on hover. Returns
/// the index of the preset clicked this frame.
fn presets_card(ui: &mut Ui, style: &Style) -> Option<usize> {
    let mut picked = None;
    table_card(
        ui,
        style,
        |ui| {
            ui.label(
                RichText::new("Presets")
                    .font(text::TITLE.font())
                    .color(style.text),
            );
        },
        |ui| {
            // The title row fills from the right, so the last preset is drawn first.
            for (index, preset) in PRESETS.iter().enumerate().rev() {
                let response = add_small_button(ui, style, preset.name, ButtonKind::Plain)
                    .on_hover_text(preset.tip);
                if response.clicked() {
                    picked = Some(index);
                }
            }
        },
        |_| {},
    );
    picked
}

/// An exact decimal with at least two decimals, as a rate is written: `300` is `300.00`.
pub(super) fn two_decimals(plain: &str) -> String {
    match plain.split_once('.') {
        None => format!("{plain}.00"),
        Some((_, part)) if part.len() < 2 => format!("{plain}0"),
        Some(_) => plain.to_owned(),
    }
}

fn money_field(amount: Option<Money>, sep: Separators) -> String {
    amount.map_or_else(String::new, |amount| fmt::field(&amount.to_plain(), sep))
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    panel.sep = numbers::style(ui.ctx()).separators;
    if !panel.tried {
        load(panel, cx);
    }
    draw(panel, ui, cx);
}

/// Reads the store and the star map once. A failure is kept for the card to show, not retried every
/// frame.
fn load(panel: &mut Panel, cx: &mut Shared) {
    panel.tried = true;
    match read_data(cx) {
        Ok(data) => {
            panel.data = Some(data);
            panel.load_error = None;
        }
        Err(error) => {
            panel.data = None;
            panel.load_error = Some(error);
        }
    }
}

fn read_data(cx: &mut Shared) -> Result<Data, String> {
    let sde = cx
        .sde
        .as_ref()
        .ok_or_else(|| "Load the game data to show the freight services.".to_owned())?;
    let map = Arc::new(sde.star_map().map_err(|error| error.to_string())?);
    let routes = cx.store.routes().map_err(|error| store_text(&error))?;
    let hubs = cx.store.hubs().map_err(|error| store_text(&error))?;
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    let mut name = |end| match end {
        RouteEnd::System(id) => cached_system_name(sde, id, &mut names),
        RouteEnd::Region(_) => end_label(Some(sde), end),
    };
    let mut services = Vec::new();
    for route in &routes {
        let from_name = name(route.from);
        let to_name = name(route.to);
        let on_route = cx
            .store
            .services(route.id)
            .map_err(|error| store_text(&error))?;
        for service in on_route {
            services.push(ServiceEntry {
                service,
                route: route.clone(),
                from_name: from_name.clone(),
                to_name: to_name.clone(),
            });
        }
    }
    services.sort_by_cached_key(|entry| {
        (
            entry.route_label().to_lowercase(),
            entry.route.id,
            entry.service.name.to_lowercase(),
            entry.service.id,
        )
    });
    let mut used_by: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for hub in &hubs {
        if hub.hauling == Hauling::Service
            && let Some(id) = hub.service
        {
            used_by.entry(id).or_default().push(hub.name.clone());
        }
    }
    for names in used_by.values_mut() {
        names.sort_by_cached_key(|name| name.to_lowercase());
    }
    Ok(Data {
        services,
        routes,
        map,
        used_by,
    })
}

fn cached_system_name(sde: &Sde, id: u32, names: &mut BTreeMap<u32, String>) -> String {
    if let Some(name) = names.get(&id) {
        return name.clone();
    }
    let name = system_name(sde, id);
    names.insert(id, name.clone());
    name
}

fn system_name(sde: &Sde, id: u32) -> String {
    match sde.system(id) {
        Ok(Some(system)) => system.name,
        Ok(None) => format!("system {id}"),
        Err(error) => error.to_string(),
    }
}

fn draw(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let Some(data) = panel.data.take() else {
        if let Some(error) = &panel.load_error {
            ui.colored_label(cx.style.neg, error.as_str());
        }
        return;
    };
    let style = cx.style;
    let sep = panel.sep;
    let action = {
        let sde = cx.sde.as_ref();
        draw_loaded(panel, &data, sde, ui, &style, cx.density, sep)
    };
    panel.data = Some(data);
    if let Some(action) = action {
        apply(panel, cx, action);
        // The store may have changed: repaint now, so the list shows the change at once.
        ui.ctx().request_repaint();
    }
}

fn draw_loaded(
    panel: &mut Panel,
    data: &Data,
    sde: Option<&Sde>,
    ui: &mut Ui,
    style: &Style,
    density: Density,
    sep: Separators,
) -> Option<Action> {
    let mut action = None;
    let mut clicked_row = None;
    let new_clicked = parts::button_card(ui, style, "Freight services", Some("+ Service"), |ui| {
        if data.services.is_empty() {
            ui.add_space(space::M);
            ui.horizontal(|ui| {
                ui.add_space(space::L);
                ui.add(
                    Label::new(
                        RichText::new("No services")
                            .font(text::BODY.font())
                            .color(style.mute),
                    )
                    .selectable(false),
                );
            });
            ui.add_space(space::M);
            return;
        }
        let rows: Vec<Row> = data
            .services
            .iter()
            .map(|entry| service_row(entry, sep))
            .collect();
        let columns = columns();
        let response = Table::new(
            Id::new(super::SetupPanel::FreightServices.title()),
            &columns,
        )
        .in_card()
        .fit_rows(TABLE_ROWS)
        .selected(panel.selected.and_then(|id| u64::try_from(id).ok()))
        .show(ui, style, density, &rows, None);
        if let Some(key) = response.clicked
            && let Ok(id) = i64::try_from(key)
        {
            clicked_row = Some(id);
        }
    });
    if new_clicked {
        action = Some(Action::NewService);
    } else if let Some(id) = clicked_row {
        action = Some(Action::SelectService(id));
    }

    ui.add_space(space::M);
    // A card remembers the width of its right side per id: two in one scope would repaint for ever.
    if let Some(index) = ui.push_id("presets", |ui| presets_card(ui, style)).inner {
        action = Some(Action::NewFromPreset(index));
    }
    ui.add_space(space::M);
    let editor_action = match (panel.form.as_mut(), panel.error.as_deref()) {
        (Some(form), error) => editor_card(form, error, data, sde, ui, style, sep),
        (None, _) => None,
    };
    if editor_action.is_some() {
        action = editor_action;
    }
    action
}

/// The editor card under the table: the title, its two columns of rows and the footer.
fn editor_card(
    form: &mut ServiceForm,
    error: Option<&str>,
    data: &Data,
    sde: Option<&Sde>,
    ui: &mut Ui,
    style: &Style,
    sep: Separators,
) -> Option<Action> {
    let title = match form.editing {
        Some(id) => data
            .services
            .iter()
            .find(|entry| entry.service.id == id)
            .map_or("New service", |entry| entry.service.name.as_str()),
        None => "New service",
    };
    let used_by = form
        .editing
        .and_then(|id| data.used_by.get(&id))
        .map(|names| match kept_route(data, form) {
            Some(kept) => {
                let verb = if names.len() == 1 { "keeps" } else { "keep" };
                format!("{} {verb} {}", names.join(", "), kept.route_label())
            }
            None => format!("Used by {}", names.join(", ")),
        });
    let numbers = form_numbers(form, sep);
    ui.push_id(("freight editor", form.editing), |ui| {
        table_card(
            ui,
            style,
            |ui| {
                ui.label(
                    RichText::new(title)
                        .font(text::TITLE.font())
                        .color(style.text),
                );
            },
            |ui| {
                if let Some(words) = &used_by {
                    ui.label(
                        RichText::new(words.as_str())
                            .font(text::BODY.font())
                            .color(style.mute),
                    );
                }
            },
            |ui| {
                let width = ui.available_width();
                if width >= TWO_COLUMNS_MIN {
                    let half = (width / 2.0).floor();
                    let right = (width - half).max(0.0);
                    let top = ui.cursor().top();
                    let response = ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.allocate_ui_with_layout(
                            vec2(half, 0.0),
                            egui::Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(half);
                                form_rows(ui, style, |rows| {
                                    left_rows(rows, style, form, sde, &numbers, &data.map);
                                });
                            },
                        );
                        ui.allocate_ui_with_layout(
                            vec2(right, 0.0),
                            egui::Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(right);
                                form_rows(ui, style, |rows| {
                                    right_rows(rows, style, form, &numbers);
                                });
                            },
                        );
                    });
                    let line_x = ui.max_rect().left() + half;
                    let bottom = response.response.rect.bottom();
                    ui.painter()
                        .vline(line_x, top..=bottom, Stroke::new(1.0, style.line));
                } else {
                    form_rows(ui, style, |rows| {
                        left_rows(rows, style, form, sde, &numbers, &data.map);
                        right_rows(rows, style, form, &numbers);
                    });
                }
                let numbers = form_numbers(form, sep);
                let save = values(&numbers, form.route_kind).filter(|_| form_ready(form));
                let can_save = save.is_some();
                let can_delete = form.editing.is_some();
                let save_word = if kept_route(data, form).is_some() {
                    "Save as new"
                } else {
                    "Save"
                };
                draw_footer(
                    ui, style, width, can_delete, can_save, save_word, save, error,
                )
            },
        )
    })
    .inner
}

fn form_ready(form: &ServiceForm) -> bool {
    !form.name.trim().is_empty() && form.from.is_some() && form.to.is_some()
}

fn left_rows(
    rows: &mut FormRows<'_>,
    style: &Style,
    form: &mut ServiceForm,
    sde: Option<&Sde>,
    numbers: &Numbers,
    map: &StarMap,
) {
    rows.narrow("Name", |ui| {
        let width = ui.available_width();
        text_input(ui, style, &mut form.name, "Name", width, Align::Min);
    });
    let from_shown = form.from.map_or("", |_| form.from_name.as_str()).to_owned();
    let mut picked_from: Option<(RouteEnd, String)> = None;
    rows.narrow("From", |ui| {
        let width = ui.available_width();
        let mut find = |query: &str| search_end_keys(sde, query);
        picked_from = parts::search_dropdown(
            ui,
            style,
            "From",
            width,
            &from_shown,
            &mut form.from_search,
            &mut find,
        )
        .map(|(key, name)| (end_from_key(key), name));
    });
    if let Some((id, name)) = picked_from {
        if form.from != Some(id) {
            // Typed jumps belong to the old route; the map counts the new one.
            form.jumps.clear();
        }
        form.from = Some(id);
        form.from_name = name;
    }
    let to_shown = form.to.map_or("", |_| form.to_name.as_str()).to_owned();
    let mut picked_to: Option<(RouteEnd, String)> = None;
    rows.narrow("To", |ui| {
        let width = ui.available_width();
        let mut find = |query: &str| search_end_keys(sde, query);
        picked_to = parts::search_dropdown(
            ui,
            style,
            "To",
            width,
            &to_shown,
            &mut form.to_search,
            &mut find,
        )
        .map(|(key, name)| (end_from_key(key), name));
    });
    if let Some((id, name)) = picked_to {
        if form.to != Some(id) {
            form.jumps.clear();
        }
        form.to = Some(id);
        form.to_name = name;
    }
    rows.narrow("Route", |ui| {
        let labels = ["Shortest", "High-sec only"];
        let selected = match form.route_kind {
            RouteKind::Shortest => 0,
            RouteKind::HighSecOnly => 1,
        };
        if let Some(index) = choices(ui, style, &labels, selected) {
            form.route_kind = if index == 0 {
                RouteKind::Shortest
            } else {
                RouteKind::HighSecOnly
            };
        }
    });
    let hint = jumps_hint(map, form.from, form.to, form.route_kind);
    parts::number_row(
        rows,
        style,
        "Jumps",
        &mut form.jumps,
        &hint,
        error_of(&numbers.jumps),
    );
}

fn right_rows(rows: &mut FormRows<'_>, style: &Style, form: &mut ServiceForm, numbers: &Numbers) {
    parts::number_row(
        rows,
        style,
        "Rate",
        &mut form.per_m3,
        "ISK/m³",
        error_of(&numbers.per_m3),
    );
    parts::number_row(
        rows,
        style,
        "Jump rate",
        &mut form.per_jump,
        "ISK/jump",
        error_of(&numbers.per_jump),
    );
    parts::number_row(
        rows,
        style,
        "Contract rate",
        &mut form.per_contract,
        "ISK/contract",
        error_of(&numbers.per_contract),
    );
    parts::number_row(
        rows,
        style,
        "Collateral",
        &mut form.collateral,
        "% of cost",
        error_of(&numbers.collateral),
    );
    parts::number_row(
        rows,
        style,
        "Minimum",
        &mut form.minimum,
        "ISK/contract",
        error_of(&numbers.minimum),
    );
    parts::number_row(
        rows,
        style,
        "Max contract",
        &mut form.max_m3,
        "m³",
        error_of(&numbers.max_m3),
    );
    parts::number_row(
        rows,
        style,
        "Max collateral",
        &mut form.max_collateral,
        "ISK",
        error_of(&numbers.max_collateral),
    );
}

/// The saved service that stays as it is when `form` is saved: a hub hauls with it and the form has
/// another From or To, so saving adds a second service and the hub keeps its freight.
fn kept_route<'a>(data: &'a Data, form: &ServiceForm) -> Option<&'a ServiceEntry> {
    let id = form.editing?;
    let entry = data.services.iter().find(|entry| entry.service.id == id)?;
    let hauled = data.used_by.get(&id).is_some_and(|hubs| !hubs.is_empty());
    let moved = form.from != Some(entry.route.from) || form.to != Some(entry.route.to);
    (hauled && moved).then_some(entry)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the footer's buttons, what each needs to be on, and the error between them"
)]
fn draw_footer(
    ui: &mut Ui,
    style: &Style,
    width: f32,
    can_delete: bool,
    can_save: bool,
    save_word: &str,
    save: Option<ServiceValues>,
    error: Option<&str>,
) -> Option<Action> {
    let narrow = width < FOOTER_NARROW;
    if narrow && let Some(error) = error {
        ui.horizontal(|ui| {
            ui.add_space(space::L);
            ui.add(
                Label::new(
                    RichText::new(error)
                        .font(text::BODY.font())
                        .color(style.neg),
                )
                .truncate(),
            );
        });
    }
    let footer_error = if narrow { None } else { error };
    let mut left_action = None;
    let mut right_action = None;
    dialog_footer(
        ui,
        style,
        |ui| {
            if can_delete && add_button(ui, style, "Delete", ButtonKind::Plain).clicked() {
                left_action = Some(Action::Delete);
            }
        },
        |ui| {
            if add_enabled_button(ui, style, can_save, save_word, ButtonKind::Primary).clicked() {
                right_action = save.map(Action::Save);
            }
            if add_button(ui, style, "Cancel", ButtonKind::Plain).clicked() {
                right_action = Some(Action::Cancel);
            }
            if let Some(error) = footer_error {
                ui.add(
                    Label::new(
                        RichText::new(error)
                            .font(text::BODY.font())
                            .color(style.neg),
                    )
                    .truncate(),
                );
            }
        },
    );
    left_action.or(right_action)
}

fn form_numbers(form: &ServiceForm, sep: Separators) -> Numbers {
    let typed = |text: &str| fmt::typed(text.trim(), sep);
    Numbers {
        per_m3: parse_isk("Rate", &typed(&form.per_m3)),
        per_jump: parse_isk("Jump rate", &typed(&form.per_jump)),
        per_contract: parse_isk("Contract rate", &typed(&form.per_contract)),
        collateral: parse_percent("Collateral", &typed(&form.collateral)),
        minimum: parse_isk("Minimum", &typed(&form.minimum)),
        max_m3: parse_m3("Max contract", &typed(&form.max_m3)),
        max_collateral: parse_isk("Max collateral", &typed(&form.max_collateral)),
        jumps: fields::jumps(
            &fmt::whole(&form.jumps, sep)
                .map_or_else(|| form.jumps.clone(), |jumps| jumps.to_string()),
        ),
    }
}

/// The stored values, when every number field parsed.
fn values(numbers: &Numbers, route_kind: RouteKind) -> Option<ServiceValues> {
    let (
        Ok(per_m3),
        Ok(per_jump),
        Ok(per_contract),
        Ok(collateral),
        Ok(minimum),
        Ok(max_m3),
        Ok(max_collateral),
        Ok(jumps),
    ) = (
        &numbers.per_m3,
        &numbers.per_jump,
        &numbers.per_contract,
        &numbers.collateral,
        &numbers.minimum,
        &numbers.max_m3,
        &numbers.max_collateral,
        &numbers.jumps,
    )
    else {
        return None;
    };
    Some(ServiceValues {
        card: RateCard {
            per_m3: *per_m3,
            per_jump: *per_jump,
            per_contract: *per_contract,
            collateral: *collateral,
            minimum: *minimum,
            max_m3: *max_m3,
            max_collateral: *max_collateral,
        },
        route_kind,
        jumps: *jumps,
    })
}

fn error_of<T>(result: &Result<T, String>) -> Option<&str> {
    result.as_ref().err().map(String::as_str)
}

fn apply(panel: &mut Panel, cx: &mut Shared, action: Action) {
    match action {
        Action::NewService => {
            panel.form = Some(ServiceForm::new());
            panel.selected = None;
            panel.error = None;
        }
        Action::NewFromPreset(index) => {
            if let Some(preset) = PRESETS.get(index) {
                panel.form = Some(ServiceForm::from_preset(preset, panel.sep));
                panel.selected = None;
                panel.error = None;
            }
        }
        Action::SelectService(id) => {
            if panel
                .form
                .as_ref()
                .is_some_and(|form| form.editing == Some(id))
            {
                return;
            }
            open_service_form(panel, id);
        }
        Action::Delete => delete_service(panel, cx),
        Action::Cancel => cancel_form(panel),
        Action::Save(values) => save_service(panel, cx, &values),
    }
}

fn open_service_form(panel: &mut Panel, id: i64) {
    let sep = panel.sep;
    let form = panel.data.as_ref().and_then(|data| {
        data.services
            .iter()
            .find(|entry| entry.service.id == id)
            .map(|entry| ServiceForm::edit(entry, sep))
    });
    panel.form = form;
    panel.selected = Some(id);
    panel.error = None;
}

fn cancel_form(panel: &mut Panel) {
    let editing = panel.form.as_ref().and_then(|form| form.editing);
    match editing {
        Some(id) => open_service_form(panel, id),
        None => {
            panel.form = None;
            panel.selected = None;
            panel.error = None;
        }
    }
}

fn delete_service(panel: &mut Panel, cx: &mut Shared) {
    let Some(id) = panel.form.as_ref().and_then(|form| form.editing) else {
        return;
    };
    let old_route = panel.data.as_ref().and_then(|data| {
        data.services
            .iter()
            .find(|entry| entry.service.id == id)
            .map(|entry| entry.route.id)
    });
    match cx.store.delete_service(id) {
        Ok(()) => {
            if let Some(route_id) = old_route {
                cleanup_route(cx, route_id);
            }
            panel.selected = None;
            panel.form = None;
            panel.error = None;
            reload(panel, cx);
        }
        Err(error) => panel.error = Some(store_text(&error)),
    }
}

fn find_or_add_route(
    panel: &Panel,
    cx: &mut Shared,
    from: RouteEnd,
    to: RouteEnd,
) -> Result<(i64, bool), String> {
    if let Some(id) = panel.data.as_ref().and_then(|data| {
        data.routes
            .iter()
            .find(|route| route.from == from && route.to == to)
            .map(|route| route.id)
    }) {
        return Ok((id, false));
    }
    cx.store
        .add_route_between(from, to)
        .map(|id| (id, true))
        .map_err(|error| store_text(&error))
}

fn old_route_of(panel: &Panel, id: i64) -> Option<i64> {
    panel.data.as_ref().and_then(|data| {
        data.services
            .iter()
            .find(|entry| entry.service.id == id)
            .map(|entry| entry.route.id)
    })
}

fn save_existing(
    cx: &mut Shared,
    id: i64,
    form: &ServiceForm,
    values: &ServiceValues,
    route_id: i64,
    new_route: bool,
    old_route: Option<i64>,
) -> Result<(), String> {
    let moved_from = old_route.filter(|old| *old != route_id);
    let saved = if moved_from.is_some() {
        cx.store.move_service(
            id,
            route_id,
            &form.name,
            &values.card,
            values.route_kind,
            values.jumps,
        )
    } else {
        cx.store.update_service(
            id,
            &form.name,
            &values.card,
            values.route_kind,
            values.jumps,
        )
    };
    match saved {
        Ok(()) => {
            if let Some(old) = moved_from {
                cleanup_route(cx, old);
            }
            Ok(())
        }
        Err(error) => {
            if new_route {
                cleanup_route(cx, route_id);
            }
            Err(store_text(&error))
        }
    }
}

fn save_service(panel: &mut Panel, cx: &mut Shared, values: &ServiceValues) {
    let Some(form) = panel.form.clone() else {
        return;
    };
    let (Some(from), Some(to)) = (form.from, form.to) else {
        return;
    };
    let (route_id, new_route) = match find_or_add_route(panel, cx, from, to) {
        Ok(pair) => pair,
        Err(message) => {
            panel.error = Some(message);
            return;
        }
    };
    let copy = panel
        .data
        .as_ref()
        .is_some_and(|data| kept_route(data, &form).is_some());
    let editing = form.editing.filter(|_| !copy);
    let old_route = editing.and_then(|id| old_route_of(panel, id));
    let saved_id = match editing {
        Some(id) => match save_existing(cx, id, &form, values, route_id, new_route, old_route) {
            Ok(()) => id,
            Err(message) => {
                panel.error = Some(message);
                return;
            }
        },
        None => match cx.store.add_service(
            route_id,
            &form.name,
            &values.card,
            values.route_kind,
            values.jumps,
        ) {
            Ok(id) => id,
            Err(error) => {
                if new_route {
                    cleanup_route(cx, route_id);
                }
                panel.error = Some(store_text(&error));
                return;
            }
        },
    };
    panel.error = None;
    reload(panel, cx);
    panel.selected = Some(saved_id);
    let sep = panel.sep;
    panel.form = panel.data.as_ref().and_then(|data| {
        data.services
            .iter()
            .find(|entry| entry.service.id == saved_id)
            .map(|entry| ServiceForm::edit(entry, sep))
    });
}

fn reload(panel: &mut Panel, cx: &mut Shared) {
    panel.data = None;
    panel.load_error = None;
    load(panel, cx);
}

/// Deletes a route left with no services. A route still in use is left alone, silently.
fn cleanup_route(cx: &mut Shared, route_id: i64) {
    match cx.store.services(route_id) {
        Ok(services) if services.is_empty() => match cx.store.delete_route(route_id) {
            Ok(()) | Err(StoreError::InUse { .. }) | Err(StoreError::NotFound) => {}
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not remove the empty route: {error}"
            ))),
        },
        Ok(_) => {}
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the freight services: {error}"
        ))),
    }
}

fn jumps_hint(
    map: &StarMap,
    from: Option<RouteEnd>,
    to: Option<RouteEnd>,
    kind: RouteKind,
) -> String {
    let (Some(from), Some(to)) = (from, to) else {
        return "no route".to_owned();
    };
    let (RouteEnd::System(from), RouteEnd::System(to)) = (from, to) else {
        return "varies by system".to_owned();
    };
    match map.jumps(from, to, kind) {
        Ok(Some(jumps)) => format!("from map: {jumps}"),
        Ok(None) => "no route".to_owned(),
        Err(error) => error.to_string(),
    }
}

/// A region as the From and To fields write it.
fn region_field(name: &str) -> String {
    format!("{name} (region)")
}

/// The top id bit marks a region. The search dropdown only carries `u32` ids, and no system id
/// reaches this bit (the largest system id is far below 2^31), so keys never collide.
const REGION_KEY_BIT: u32 = 1 << 31;

/// The dropdown key for a route end: the id, with the region bit set for a region.
fn end_key(end: RouteEnd) -> u32 {
    match end {
        RouteEnd::System(id) => id,
        RouteEnd::Region(id) => id | REGION_KEY_BIT,
    }
}

/// The route end for a dropdown key made by `end_key`.
fn end_from_key(key: u32) -> RouteEnd {
    if key & REGION_KEY_BIT != 0 {
        RouteEnd::Region(key & !REGION_KEY_BIT)
    } else {
        RouteEnd::System(key)
    }
}

/// The search results as dropdown keys, for `parts::search_dropdown`.
fn search_end_keys(sde: Option<&Sde>, query: &str) -> Result<Vec<(u32, String)>, String> {
    Ok(search_ends(sde, query)?
        .into_iter()
        .map(|(end, name)| (end_key(end), name))
        .collect())
}

/// Systems first, then regions. A region reads "The Forge (region)" so it is told from a system.
/// Regions keep their places in the list: the systems take what is left.
fn search_ends(sde: Option<&Sde>, query: &str) -> Result<Vec<(RouteEnd, String)>, String> {
    let Some(sde) = sde else {
        return Err("Load the game data to search the systems and regions.".to_owned());
    };
    let regions = sde
        .search_regions(query, REGION_LIMIT)
        .map_err(|error| error.to_string())?;
    // Cannot saturate: at most REGION_LIMIT regions were asked for, fewer than SEARCH_LIMIT.
    let ids = sde
        .search_systems(query, SEARCH_LIMIT.saturating_sub(regions.len()))
        .map_err(|error| error.to_string())?;
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        let name = match sde.system(id) {
            Ok(Some(system)) => system.name,
            Ok(None) => format!("system {id}"),
            Err(error) => return Err(error.to_string()),
        };
        found.push((RouteEnd::System(id), name));
    }
    found.extend(
        regions
            .into_iter()
            .map(|(id, name)| (RouteEnd::Region(id), region_field(&name))),
    );
    Ok(found)
}

fn columns() -> Vec<Column> {
    vec![
        column("name", "Name", ColumnKind::Text, 166.0),
        column("route", "Route", ColumnKind::Text, 154.0),
        column("per_m3", "ISK/m³", ColumnKind::Money, 94.0),
        column("per_jump", "ISK/jump", ColumnKind::Money, 110.0),
        column("per_contract", "ISK/contract", ColumnKind::Money, 120.0),
        column("collateral", "Collateral", ColumnKind::Number, 99.0),
        column("max_m3", "Max m³", ColumnKind::Number, 97.0),
    ]
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

fn missing_cell() -> Cell {
    Cell {
        text: fmt::MISSING.to_owned(),
        lead: None,
        note: None,
        plain: String::new(),
        key: SortKey::Missing,
    }
}

fn money_cell(amount: Money, sep: Separators) -> Cell {
    let raw = amount.ten_thousandths();
    let magnitude = i128::from(raw).unsigned_abs();
    let text = if magnitude < CENTS_BELOW || raw % 100 != 0 {
        fmt::isk(amount, sep)
    } else {
        fmt::field(&amount.to_plain(), sep)
    };
    Cell {
        text,
        lead: None,
        note: None,
        plain: amount.to_plain(),
        key: SortKey::Int(i128::from(raw)),
    }
}

fn volume_cell(volume: Volume, sep: Separators) -> Cell {
    Cell {
        text: fmt::volume(volume, sep),
        lead: None,
        note: None,
        plain: volume.to_plain(),
        key: SortKey::Int(i128::from(volume.ten_thousandths())),
    }
}

fn percent_cell(rate: Rate, sep: Separators) -> Cell {
    Cell {
        text: format!("{}%", fmt::field(&rate.to_percent_string(), sep)),
        lead: None,
        note: None,
        plain: rate.to_percent_string(),
        key: SortKey::Int(i128::from(rate.ppm())),
    }
}

fn service_row(entry: &ServiceEntry, sep: Separators) -> Row {
    let card = &entry.service.card;
    Row {
        key: u64::try_from(entry.service.id).unwrap_or_default(),
        depth: 0,
        cells: vec![
            Cell::text(entry.service.name.clone()),
            Cell::text(entry.route_label()),
            card.per_m3
                .map_or_else(missing_cell, |amount| money_cell(amount, sep)),
            card.per_jump
                .map_or_else(missing_cell, |amount| money_cell(amount, sep)),
            card.per_contract
                .map_or_else(missing_cell, |amount| money_cell(amount, sep)),
            card.collateral
                .map_or_else(missing_cell, |rate| percent_cell(rate, sep)),
            card.max_m3
                .map_or_else(missing_cell, |volume| volume_cell(volume, sep)),
        ],
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mop_sde::{Sde, import};
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn the_search_lists_at_most_ten_places_and_keeps_the_regions() {
        let dir = tempdir().expect("a temp folder");
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        import(&source, &db).expect("the fixture imports");
        let sde = Sde::open(&db).expect("the fixture opens");

        let places = search_ends(Some(&sde), "e").expect("the places");

        assert!(
            places.len() <= SEARCH_LIMIT,
            "{} places listed",
            places.len()
        );
        assert!(
            places
                .iter()
                .any(|(end, _)| matches!(end, RouteEnd::Region(_))),
            "a region keeps its place beside the systems"
        );
    }
}
