//! The Facilities panel: the places the player builds, each with its structure, system, security,
//! tax and rigs.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::BTreeMap;

use egui::{Align, Id, Label, RichText, Ui};
use mop_core::industry::{Activity, TypeId};
use mop_sde::{Facility, FacilityError, Rig, Sde, Security, Structure, StructureKind};
use mop_store::{FacilityCosts, FacilityRow, StoreError};

use super::fees::fee_text;
use super::fields;
use super::freight::two_decimals;
use super::parts::{self, Search};
use crate::Shared;
use crate::kit::cards::{FormRows, NARROW_LABEL, dialog_footer, form_rows, table_card};
use crate::kit::controls::{choices, text_input};
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_button, add_enabled_button};
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row, SortKey};
use crate::theme::{Style, space, text};

const NPC_STATION: &str = "NPC station";
/// The most rig dropdowns a form shows: a structure takes at most this many rigs.
const RIG_SLOTS: usize = 3;
/// The most facility rows the list shows before it scrolls.
const TABLE_ROWS: usize = 12;
/// The most system names the search lists under the System field.
const SEARCH_LIMIT: usize = 10;
/// The tax an NPC station charges: the tax field starts with it and returns to it.
const NPC_TAX: &str = "0.25";
/// The security of high-sec starts at 0.45, in millionths, as in the game data crate.
const HIGH_SEC_MILLIONTHS: i32 = 450_000;
/// The card width under which a store error sits above the footer, in points.
const FOOTER_NARROW: f32 = 640.0;

/// What the panel keeps between frames, in the window's temporary memory.
#[derive(Default)]
pub(super) struct Panel {
    tried: bool,
    data: Option<Data>,
    load_error: Option<String>,
    sep: Separators,
    selected: Option<i64>,
    form: Option<Form>,
    /// The store's refusal of the last save or delete, shown by the editor card.
    error: Option<String>,
    /// The last game-data check of the form's set-up, kept until the set-up changes.
    validation: Option<Validation>,
}

impl Panel {
    /// Reads the store and the game data again the next time the section draws. A form being
    /// filled in stays.
    pub(super) fn refresh(&mut self) {
        self.tried = false;
        self.data = None;
        self.load_error = None;
        self.error = None;
        self.validation = None;
    }
}

/// What the panel reads once: the facilities, their costs, the structures and their rigs, and the
/// names the table shows for systems and rigs.
struct Data {
    facilities: Vec<FacilityRow>,
    costs: BTreeMap<i64, FacilityCosts>,
    structures: Vec<Structure>,
    rigs: BTreeMap<TypeId, Vec<Rig>>,
    system_names: BTreeMap<u32, String>,
    rig_names: BTreeMap<i64, Vec<String>>,
}

/// The form for a new facility, or for an existing one under `editing`.
#[derive(Debug, Clone)]
struct Form {
    editing: Option<i64>,
    name: String,
    /// `None` is an NPC station.
    structure: Option<TypeId>,
    /// The picked system, or none when the facility has none.
    system: Option<u32>,
    system_name: String,
    system_search: Search,
    security: Security,
    rigs: [Option<TypeId>; RIG_SLOTS],
    /// The tax as typed, in percent; empty is no tax.
    tax: String,
    /// Once the user has typed in the tax, the form no longer changes it.
    tax_typed: bool,
}

/// What the game data says about the form's current set-up. Rebuilt only when the set-up changes.
#[derive(Debug, Clone)]
struct Validation {
    facility: Facility,
    rig_errors: [Option<String>; RIG_SLOTS],
    general_error: Option<String>,
}

impl Validation {
    fn has_error(&self) -> bool {
        self.general_error.is_some() || self.rig_errors.iter().any(Option::is_some)
    }
}

/// What a button or the form asked for in this frame.
#[derive(Clone, Copy)]
enum Action {
    New,
    Select(i64),
    Delete,
    Save(FacilityCosts),
    Cancel,
}

impl Form {
    fn new(sep: Separators) -> Self {
        Self {
            editing: None,
            name: String::new(),
            structure: None,
            system: None,
            system_name: String::new(),
            system_search: Search::default(),
            security: Security::High,
            rigs: [None; RIG_SLOTS],
            tax: fmt::field(NPC_TAX, sep),
            tax_typed: false,
        }
    }

    fn edit(row: &FacilityRow, costs: FacilityCosts, system_name: String, sep: Separators) -> Self {
        let mut rigs = [None; RIG_SLOTS];
        for (slot, rig) in rigs.iter_mut().zip(&row.facility.rigs) {
            *slot = Some(*rig);
        }
        Self {
            editing: Some(row.id),
            name: row.name.clone(),
            structure: row.facility.structure,
            system: costs.system,
            system_name,
            system_search: Search::default(),
            security: row.facility.security,
            rigs,
            tax: costs.tax.map_or_else(String::new, |rate| {
                fmt::field(&two_decimals(&rate.to_percent_string()), sep)
            }),
            tax_typed: true,
        }
    }

    /// The facility as the form describes it: the rigs that are picked, in slot order.
    fn facility(&self) -> Facility {
        Facility {
            structure: self.structure,
            security: self.security,
            rigs: self.rigs.iter().flatten().copied().collect(),
        }
    }
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    panel.sep = numbers::style(ui.ctx()).separators;
    if !panel.tried {
        load(panel, cx);
    }
    draw(panel, ui, cx);
}

/// Reads the store and the game data once. A failure is kept for the card to show, not retried
/// every frame.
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
        .ok_or_else(|| "Load the game data to show the facilities.".to_owned())?;
    let structures = sde.structures().map_err(|error| error.to_string())?;
    let facilities = cx.store.facilities().map_err(|error| store_text(&error))?;
    let costs = cx
        .store
        .all_facility_costs()
        .map_err(|error| store_text(&error))?;
    let mut rigs = BTreeMap::new();
    for structure in &structures {
        let activity = activity_of(Some(structure));
        let offered = sde
            .rigs_for(structure.type_id, activity)
            .map_err(|error| error.to_string())?;
        rigs.insert(structure.type_id, offered);
    }
    let mut system_names = BTreeMap::new();
    for costs in costs.values() {
        if let Some(id) = costs.system
            && !system_names.contains_key(&id)
        {
            let name = match sde.system(id) {
                Ok(Some(system)) => system.name,
                Ok(None) => format!("system {id}"),
                Err(error) => return Err(error.to_string()),
            };
            system_names.insert(id, name);
        }
    }
    let mut rig_names = BTreeMap::new();
    for row in &facilities {
        let mut names = Vec::with_capacity(row.facility.rigs.len());
        for rig in &row.facility.rigs {
            let name = match sde.item(*rig) {
                Ok(Some(item)) => item.name,
                Ok(None) => format!("type {rig}"),
                Err(error) => return Err(error.to_string()),
            };
            names.push(name);
        }
        rig_names.insert(row.id, names);
    }
    Ok(Data {
        facilities,
        costs,
        structures,
        rigs,
        system_names,
        rig_names,
    })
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
    density: mop_store::Density,
    sep: Separators,
) -> Option<Action> {
    let mut action = None;
    let mut clicked_row = None;
    let new_clicked = parts::button_card(ui, style, "Facilities", Some("+ Facility"), |ui| {
        let rows: Vec<Row> = data
            .facilities
            .iter()
            .map(|row| facility_row(row, data, sep))
            .collect();
        let columns = columns();
        let mut draw_cell = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            if column != "rigs" {
                return false;
            }
            let Ok(id) = i64::try_from(key) else {
                return false;
            };
            let Some(names) = data.rig_names.get(&id) else {
                return false;
            };
            let text = rig_count_text(names.len(), sep);
            let response = parts::value(ui, style, &text);
            if !names.is_empty() {
                response.on_hover_ui(|ui| {
                    for name in names {
                        ui.label(name.as_str());
                    }
                });
            }
            true
        };
        let response = Table::new(Id::new(super::SetupPanel::Facilities.title()), &columns)
            .in_card()
            .fit_rows(TABLE_ROWS)
            .selected(panel.selected.and_then(|id| u64::try_from(id).ok()))
            .show_with(ui, style, density, &rows, None, &mut draw_cell);
        if let Some(key) = response.clicked
            && let Ok(id) = i64::try_from(key)
        {
            clicked_row = Some(id);
        }
    });
    if new_clicked {
        action = Some(Action::New);
    } else if let Some(id) = clicked_row {
        action = Some(Action::Select(id));
    }

    ui.add_space(space::M);
    let Panel {
        form,
        validation,
        error,
        ..
    } = panel;
    let editor_action = match form.as_mut() {
        Some(form) => editor_card(
            ui,
            style,
            Editor {
                form,
                validation,
                error: error.as_deref(),
                data,
                sde,
                sep,
            },
        ),
        None => None,
    };
    if editor_action.is_some() {
        action = editor_action;
    }
    action
}

/// The pieces the editor card draws from, grouped so the helpers keep few arguments.
struct Editor<'a> {
    form: &'a mut Form,
    validation: &'a mut Option<Validation>,
    error: Option<&'a str>,
    data: &'a Data,
    sde: Option<&'a Sde>,
    sep: Separators,
}

/// The editor card under the table: the title, the rows and the footer.
fn editor_card(ui: &mut Ui, style: &Style, editor: Editor<'_>) -> Option<Action> {
    let Editor {
        form,
        validation,
        error,
        data,
        sde,
        sep,
    } = editor;
    let title = match form.editing {
        Some(id) => data
            .facilities
            .iter()
            .find(|row| row.id == id)
            .map_or("New facility", |row| row.name.as_str()),
        None => "New facility",
    };
    ui.push_id(("facility editor", form.editing), |ui| {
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
            |_| {},
            |ui| {
                let width = ui.available_width();
                form_rows(ui, style, |rows| {
                    facility_rows(rows, style, form, data, sde, validation, sep);
                });
                if let Some(sde_ref) = sde {
                    let structure = structure_of(&data.structures, form.structure);
                    ensure_validation(validation, sde_ref, form, structure);
                }
                let refinery = structure_of(&data.structures, form.structure)
                    .is_some_and(|structure| structure.kind == StructureKind::Refinery);
                let security_red =
                    refinery && form.security == Security::High && form.system.is_some();
                let general_error = if security_red {
                    None
                } else {
                    validation
                        .as_ref()
                        .and_then(|check| check.general_error.as_deref())
                };
                if let Some(error) = general_error {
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
                let has_errors = validation.as_ref().is_some_and(Validation::has_error);
                let tax = fields::percent("Tax", &fmt::typed(form.tax.trim(), sep));
                let can_save = !form.name.trim().is_empty() && tax.is_ok() && !has_errors;
                let costs = FacilityCosts {
                    system: form.system,
                    tax: tax.ok().flatten(),
                };
                draw_footer(
                    ui,
                    style,
                    width,
                    form.editing.is_some(),
                    can_save,
                    can_save.then_some(costs),
                    error,
                )
            },
        )
    })
    .inner
}

fn facility_rows(
    rows: &mut FormRows<'_>,
    style: &Style,
    form: &mut Form,
    data: &Data,
    sde: Option<&Sde>,
    validation: &mut Option<Validation>,
    sep: Separators,
) {
    name_and_structure_rows(rows, style, form, data, sep);
    system_row(rows, style, form, sde);
    security_and_tax_rows(rows, style, form, data, sep);
    rig_rows(rows, style, form, data, sde, validation);
}

fn name_and_structure_rows(
    rows: &mut FormRows<'_>,
    style: &Style,
    form: &mut Form,
    data: &Data,
    sep: Separators,
) {
    rows.narrow("Name", |ui| {
        let width = ui.available_width();
        text_input(ui, style, &mut form.name, "Name", width, Align::Min);
    });
    let structure_options: Vec<(Option<TypeId>, String)> =
        std::iter::once((None, NPC_STATION.to_owned()))
            .chain(
                data.structures
                    .iter()
                    .map(|structure| (Some(structure.type_id), structure.name.clone())),
            )
            .collect();
    let mut picked_structure = None;
    rows.narrow("Structure", |ui| {
        let width = ui.available_width();
        picked_structure = parts::dropdown(
            ui,
            style,
            "Structure",
            width,
            Some(form.structure),
            NPC_STATION,
            &structure_options,
        );
    });
    if let Some(structure) = picked_structure
        && structure != form.structure
    {
        form.structure = structure;
        form.rigs = [None; RIG_SLOTS];
        if !form.tax_typed {
            form.tax = if form.structure.is_none() {
                fmt::field(NPC_TAX, sep)
            } else {
                String::new()
            };
        }
    }
}

fn system_row(rows: &mut FormRows<'_>, style: &Style, form: &mut Form, sde: Option<&Sde>) {
    let system_shown = if form.system.is_some() {
        form.system_name.clone()
    } else {
        String::new()
    };
    let mut picked_system = None;
    rows.narrow("System", |ui| {
        let width = ui.available_width();
        let mut find = |query: &str| search_system_names(sde, query);
        picked_system = parts::search_dropdown(
            ui,
            style,
            "System",
            width,
            &system_shown,
            &mut form.system_search,
            &mut find,
        );
    });
    if let Some((id, name)) = picked_system {
        form.system = Some(id);
        form.system_name = name;
        let security = sde
            .and_then(|sde| sde.system(id).ok().flatten())
            .map(|system| security_of(system.security_millionths));
        if let Some(security) = security {
            form.security = security;
        }
    }
}

fn security_and_tax_rows(
    rows: &mut FormRows<'_>,
    style: &Style,
    form: &mut Form,
    data: &Data,
    sep: Separators,
) {
    let refinery = structure_of(&data.structures, form.structure)
        .is_some_and(|structure| structure.kind == StructureKind::Refinery);
    let system_picked = form.system.is_some();
    rows.narrow("Security", |ui| {
        let high_refinery = refinery && form.security == Security::High;
        if high_refinery && system_picked {
            ui.add(
                Label::new(
                    RichText::new("Not in high sec")
                        .font(text::BODY.font())
                        .color(style.neg),
                )
                .selectable(false),
            );
        } else if system_picked {
            parts::value(ui, style, security_word(form.security));
        } else {
            let labels = ["High", "Low", "Null"];
            let selected = match form.security {
                Security::High => 0,
                Security::Low => 1,
                Security::Null => 2,
            };
            if let Some(index) = choices(ui, style, &labels, selected) {
                form.security = match index {
                    0 => Security::High,
                    1 => Security::Low,
                    _ => Security::Null,
                };
            }
        }
    });

    let tax_error = fields::percent("Tax", &fmt::typed(form.tax.trim(), sep)).err();
    let before_tax = form.tax.clone();
    parts::number_row(rows, style, "Tax", &mut form.tax, "%", tax_error.as_deref());
    if form.tax != before_tax {
        form.tax_typed = true;
    }
}

fn rig_rows(
    rows: &mut FormRows<'_>,
    style: &Style,
    form: &mut Form,
    data: &Data,
    sde: Option<&Sde>,
    validation: &mut Option<Validation>,
) {
    let Some(structure) = structure_of(&data.structures, form.structure) else {
        return;
    };
    let options: Vec<(Option<TypeId>, String)> = std::iter::once((None, "None".to_owned()))
        .chain(
            data.rigs
                .get(&structure.type_id)
                .into_iter()
                .flat_map(|rigs| rigs.iter().map(|rig| (Some(rig.type_id), rig.name.clone()))),
        )
        .collect();
    for (slot, number) in (0..RIG_SLOTS).zip(1..=RIG_SLOTS) {
        let label = format!("Rig {number}");
        let current = form.rigs.get(slot).copied().flatten();
        let mut picked = None;
        rows.narrow(&label, |ui| {
            let width = ui.available_width();
            picked = parts::dropdown(ui, style, &label, width, Some(current), "None", &options);
        });
        if let Some(rig) = picked
            && let Some(slot_value) = form.rigs.get_mut(slot)
        {
            *slot_value = rig;
        }
        if let Some(sde_ref) = sde {
            let check = ensure_validation(validation, sde_ref, form, Some(structure));
            let error = check
                .rig_errors
                .get(slot)
                .and_then(|error| error.as_deref())
                .map(str::to_owned);
            if let Some(error) = error {
                let indent = space::L + NARROW_LABEL + space::M;
                rows.ui().horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let room = (ui.available_width() - indent - space::L).max(0.0);
                    ui.add_space(indent);
                    ui.vertical(|ui| {
                        ui.set_max_width(room);
                        ui.add(
                            Label::new(
                                RichText::new(error)
                                    .font(text::BODY.font())
                                    .color(style.neg),
                            )
                            .wrap()
                            .selectable(false),
                        );
                        ui.add_space(space::S);
                    });
                });
            }
        }
    }
}

fn draw_footer(
    ui: &mut Ui,
    style: &Style,
    width: f32,
    can_delete: bool,
    can_save: bool,
    save: Option<FacilityCosts>,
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
            if add_enabled_button(ui, style, can_save, "Save", ButtonKind::Primary).clicked() {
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

fn apply(panel: &mut Panel, cx: &mut Shared, action: Action) {
    match action {
        Action::New => {
            panel.form = Some(Form::new(panel.sep));
            panel.selected = None;
            panel.error = None;
            panel.validation = None;
        }
        Action::Select(id) => {
            if panel
                .form
                .as_ref()
                .is_some_and(|form| form.editing == Some(id))
            {
                return;
            }
            open_facility_form(panel, id);
        }
        Action::Delete => delete(panel, cx),
        Action::Save(costs) => save(panel, cx, costs),
        Action::Cancel => cancel_form(panel),
    }
}

fn open_facility_form(panel: &mut Panel, id: i64) {
    let sep = panel.sep;
    let form = panel.data.as_ref().and_then(|data| {
        let row = data.facilities.iter().find(|row| row.id == id)?;
        let costs = data.costs.get(&id).copied().unwrap_or(FacilityCosts {
            system: None,
            tax: None,
        });
        let system_name = costs
            .system
            .map(|system| {
                data.system_names
                    .get(&system)
                    .cloned()
                    .unwrap_or_else(|| format!("system {system}"))
            })
            .unwrap_or_default();
        Some(Form::edit(row, costs, system_name, sep))
    });
    panel.form = form;
    panel.selected = Some(id);
    panel.error = None;
    panel.validation = None;
}

fn cancel_form(panel: &mut Panel) {
    let editing = panel.form.as_ref().and_then(|form| form.editing);
    match editing {
        Some(id) => open_facility_form(panel, id),
        None => {
            panel.form = None;
            panel.selected = None;
            panel.error = None;
            panel.validation = None;
        }
    }
}

fn delete(panel: &mut Panel, cx: &mut Shared) {
    let Some(id) = panel.form.as_ref().and_then(|form| form.editing) else {
        return;
    };
    match cx.store.delete_facility(id) {
        Ok(()) => {
            panel.selected = None;
            panel.form = None;
            panel.error = None;
            panel.validation = None;
            reload(panel, cx);
        }
        Err(error) => panel.error = Some(store_text(&error)),
    }
}

/// Saves the open form as a new facility, or over the one it was made from, then its costs. If the
/// costs fail the facility is saved all the same, and the form stays open over it.
fn save(panel: &mut Panel, cx: &mut Shared, costs: FacilityCosts) {
    let Some(form) = panel.form.clone() else {
        return;
    };
    let facility = form.facility();
    let saved = match form.editing {
        None => cx.store.add_facility(&form.name, &facility),
        Some(id) => cx
            .store
            .update_facility(id, &form.name, &facility)
            .map(|()| id),
    };
    match saved {
        Ok(id) => match cx.store.set_facility_costs(id, &costs) {
            Ok(()) => {
                panel.error = None;
                panel.validation = None;
                reload(panel, cx);
                open_facility_form(panel, id);
            }
            Err(error) => {
                panel.selected = Some(id);
                panel.form = Some(Form {
                    editing: Some(id),
                    ..form
                });
                panel.error = Some(error.to_string());
                panel.validation = None;
                reload(panel, cx);
            }
        },
        Err(error) => panel.error = Some(store_text(&error)),
    }
}

fn reload(panel: &mut Panel, cx: &mut Shared) {
    panel.data = None;
    panel.load_error = None;
    load(panel, cx);
}

fn ensure_validation<'a>(
    slot: &'a mut Option<Validation>,
    sde: &Sde,
    form: &Form,
    structure: Option<&Structure>,
) -> &'a Validation {
    let facility = form.facility();
    let needs = slot.as_ref().is_none_or(|check| check.facility != facility);
    if needs {
        *slot = None;
    }
    let activity = activity_of(structure);
    slot.get_or_insert_with(|| Validation::build(sde, &facility, activity))
}

impl Validation {
    fn build(sde: &Sde, facility: &Facility, activity: Activity) -> Self {
        let mut rig_errors: [Option<String>; RIG_SLOTS] = [None, None, None];
        let mut general_error = None;
        if let Err(error) = sde.check_facility(facility, activity) {
            if rig_of(&error).is_some() {
                let mut placed = false;
                for (slot, error_slot) in rig_errors.iter_mut().enumerate() {
                    let prefix = Facility {
                        structure: facility.structure,
                        security: facility.security,
                        // The slot is below RIG_SLOTS, far from the top of usize.
                        rigs: facility
                            .rigs
                            .iter()
                            .take(slot.saturating_add(1))
                            .copied()
                            .collect(),
                    };
                    if let Err(prefix_error) = sde.check_facility(&prefix, activity)
                        && let Some(prefix_rig) = rig_of(&prefix_error)
                        && Some(prefix_rig) == facility.rigs.get(slot).copied()
                    {
                        *error_slot = Some(facility_error_text(sde, &prefix_error));
                        placed = true;
                        break;
                    }
                }
                if !placed {
                    general_error = Some(facility_error_text(sde, &error));
                }
            } else {
                general_error = Some(facility_error_text(sde, &error));
            }
        }
        Self {
            facility: facility.clone(),
            rig_errors,
            general_error,
        }
    }
}

/// The error text with the rig named, so the player can tell which of the dropdowns it is about.
fn facility_error_text(sde: &Sde, error: &FacilityError) -> String {
    let rig_name = |rig: TypeId| match sde.item(rig) {
        Ok(Some(item)) => item.name,
        Ok(None) | Err(_) => format!("rig {rig}"),
    };
    if let FacilityError::RigGroupTwice(rig) = error {
        format!(
            "{} is a second rig of a group that is already fitted",
            rig_name(*rig)
        )
    } else if let FacilityError::RigDoesNotFit { rig, structure } = error {
        let place = if structure.is_some() {
            "this structure"
        } else {
            "an NPC station"
        };
        format!("{} does not fit {place}", rig_name(*rig))
    } else {
        error.to_string()
    }
}

/// The rig an error is about, if it names one.
fn rig_of(error: &FacilityError) -> Option<TypeId> {
    match error {
        FacilityError::RigGroupTwice(rig) | FacilityError::RigDoesNotFit { rig, .. } => Some(*rig),
        FacilityError::NotAStructure(_)
        | FacilityError::ActivityNotAvailable { .. }
        | FacilityError::TooManyRigs(_)
        | FacilityError::NotARig(_)
        | FacilityError::MeOnReaction(_)
        | FacilityError::UnknownProduct(_)
        | FacilityError::Industry(_)
        | FacilityError::Sde(_) => None,
    }
}

fn security_of(millionths: i32) -> Security {
    if millionths >= HIGH_SEC_MILLIONTHS {
        Security::High
    } else if millionths > 0 {
        Security::Low
    } else {
        Security::Null
    }
}

fn search_system_names(sde: Option<&Sde>, query: &str) -> Result<Vec<(u32, String)>, String> {
    let Some(sde) = sde else {
        return Err("Load the game data to search the systems.".to_owned());
    };
    let ids = sde
        .search_systems(query, SEARCH_LIMIT)
        .map_err(|error| error.to_string())?;
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        let name = match sde.system(id) {
            Ok(Some(system)) => system.name,
            Ok(None) => format!("system {id}"),
            Err(error) => return Err(error.to_string()),
        };
        found.push((id, name));
    }
    Ok(found)
}

fn columns() -> Vec<Column> {
    vec![
        column("name", "Name", 366.0),
        column("structure", "Structure", 119.0),
        column("system", "System", 120.0),
        column("security", "Security", 105.0),
        column("tax", "Tax", 65.0),
        column("rigs", "Rigs", 65.0),
    ]
}

fn column(id: &'static str, label: &str, width: f32) -> Column {
    let kind = match id {
        "tax" | "rigs" => ColumnKind::Number,
        _ => ColumnKind::Text,
    };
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

fn rig_count_text(count: usize, sep: Separators) -> String {
    if count == 0 {
        fmt::MISSING.to_owned()
    } else {
        fmt::field(&count.to_string(), sep)
    }
}

fn facility_row(row: &FacilityRow, data: &Data, sep: Separators) -> Row {
    let costs = data.costs.get(&row.id).copied().unwrap_or(FacilityCosts {
        system: None,
        tax: None,
    });
    let system = costs.system.map_or_else(
        || fmt::MISSING.to_owned(),
        |system| {
            data.system_names
                .get(&system)
                .cloned()
                .unwrap_or_else(|| format!("system {system}"))
        },
    );
    let tax = costs
        .tax
        .map_or_else(|| fmt::MISSING.to_owned(), |rate| fee_text(rate, sep));
    let structure = match (
        row.facility.structure,
        structure_of(&data.structures, row.facility.structure),
    ) {
        (None, _) => NPC_STATION.to_owned(),
        (Some(id), None) => format!("type {id}"),
        (Some(_), Some(structure)) => structure.name.clone(),
    };
    let rig_count = data
        .rig_names
        .get(&row.id)
        .map_or(row.facility.rigs.len(), Vec::len);
    let rigs = if rig_count == 0 {
        missing_cell()
    } else {
        Cell::int(
            i128::try_from(rig_count).unwrap_or_default(),
            rig_count_text(rig_count, sep),
        )
    };
    Row {
        key: u64::try_from(row.id).unwrap_or_default(),
        depth: 0,
        cells: vec![
            Cell::text(row.name.clone()),
            Cell::text(structure),
            Cell::text(system),
            Cell::text(security_word(row.facility.security)),
            Cell::text(tax),
            rigs,
        ],
    }
}

fn structure_of(structures: &[Structure], id: Option<TypeId>) -> Option<&Structure> {
    id.and_then(|id| structures.iter().find(|structure| structure.type_id == id))
}

/// Refineries make reactions; every other place builds manufacturing jobs.
fn activity_of(structure: Option<&Structure>) -> Activity {
    match structure.map(|structure| structure.kind) {
        Some(StructureKind::Refinery) => Activity::Reaction,
        _ => Activity::Manufacturing,
    }
}

fn security_word(security: Security) -> &'static str {
    match security {
        Security::High => "High",
        Security::Low => "Low",
        Security::Null => "Null",
    }
}

/// The text a store error shows under the card: a name already used, or the rest as shared.
fn store_text(error: &StoreError) -> String {
    if let StoreError::NameTaken(name) = error {
        format!("A facility named {name} already exists.")
    } else {
        super::store_text(error)
    }
}
