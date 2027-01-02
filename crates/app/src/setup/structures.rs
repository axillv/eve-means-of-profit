//! The Structures card: every structure the app knows, its EVE name and the name the player
//! typed. A typed name shows everywhere a place is shown; clearing it brings EVE's name back.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use egui::{
    Align, Color32, CornerRadius, Frame, Id, Key, Layout, Margin, Response, RichText, Sense,
    Stroke, StrokeKind, TextEdit, Ui, UiBuilder, WidgetInfo, WidgetType, vec2,
};
use mop_esi::places::StructureNames;
use mop_sde::Sde;

use super::parts;
use crate::Shared;
use crate::build::prices::age_text;
use crate::empty;
use crate::kit::cards::table_card;
use crate::kit::controls::clearable_search_input;
use crate::kit::fmt;
use crate::kit::frame::{Pair, ValueTone, pairs};
use crate::kit::notes;
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_button};
use crate::rail::Page;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row};
use crate::theme::{Style, height, space, text};

const WHY: &str = "No structures yet.";
const CHARACTERS: &str = "Characters";
const SEARCH_HINT: &str = "Search structures";
/// The width of the structures search field, in points.
const SEARCH_WIDTH: f32 = 240.0;
/// The height of the row shown when the search matches no structure, in points.
const NO_MATCH_HEIGHT: f32 = 64.0;
/// The section reads the structures again after this many seconds.
const RELOAD_SECS: i64 = 10;
/// The most structure rows the table shows before it scrolls.
const TABLE_ROWS: usize = 12;

/// The text of one structure's name field, and why its last save was refused.
#[derive(Debug, Clone)]
struct Field {
    text: String,
    error: Option<String>,
    /// Whether the field had keyboard focus last frame, so Escape still restores it.
    focused: bool,
}

/// One structure row before it is drawn.
#[derive(Debug, Clone)]
struct Place {
    id: i64,
    /// EVE's name for the structure, or `Structure <id>` when EVE has none.
    structure: String,
    system: Option<String>,
    checked_at: Option<i64>,
    /// `Some(true)` for access, `Some(false)` refused and `None` when EVE knows no entry.
    access: Option<bool>,
}

/// What the panel keeps between frames.
#[derive(Debug, Default)]
pub(super) struct Panel {
    /// When the names and structures were last read; none when they must be read now.
    read_at: Option<i64>,
    saved: BTreeMap<i64, String>,
    places: Vec<Place>,
    fields: BTreeMap<i64, Field>,
    /// What the player typed in the search field; kept while the app is open.
    search: String,
    error: Option<String>,
}

impl Panel {
    /// Reads the store again the next time the section draws. A field being typed in stays.
    pub(super) fn refresh(&mut self) {
        self.read_at = None;
    }
}

/// Work a field asks for after the table is drawn.
enum Action {
    Save { id: i64, text: String },
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let now = (cx.clock)();
    // Characters may still be loading when the section opens, so it reads again now and then.
    let due = panel.read_at.is_none_or(|at| {
        now.checked_sub(at)
            .is_none_or(|age| !(0..RELOAD_SECS).contains(&age))
    });
    if due {
        load(panel, cx);
    }
    let style = cx.style;
    if let Some(error) = &panel.error {
        ui.label(
            RichText::new(error.as_str())
                .font(text::BODY.font())
                .color(style.neg),
        );
        return;
    }
    if panel.places.is_empty() {
        let mut clicked = false;
        parts::button_card(ui, &style, "Structures", None, |ui| {
            clicked = notes::empty(ui, &style, WHY, Some(CHARACTERS));
        });
        if clicked {
            empty::request(ui.ctx(), Page::Characters);
        }
        return;
    }

    let sep = numbers::style(ui.ctx()).separators;
    let density = cx.density;
    let columns = columns();
    let search = RefCell::new(std::mem::take(&mut panel.search));
    let mut action = None;
    table_card(
        ui,
        &style,
        |ui| {
            ui.label(
                RichText::new("Structures")
                    .font(text::TITLE.font())
                    .color(style.text),
            );
            let mut query = search.borrow_mut();
            clearable_search_input(ui, &style, &mut query, SEARCH_HINT, SEARCH_WIDTH, true);
        },
        |_| {},
        |ui| {
            let query = search.borrow().trim().to_lowercase();
            let filtering = !query.is_empty();
            let saved_now = filtering && save_hidden_names(panel, cx, &query);
            let visible: Vec<&Place> = panel
                .places
                .iter()
                .filter(|place| !filtering || matches_place(place, &panel.saved, &query))
                .collect();
            let total = panel.places.len();
            let shown = visible.len();
            let rows: Vec<Row> = visible.iter().map(|place| place_row(place, now)).collect();
            if shown == 0 {
                if no_match(ui, &style) {
                    search.borrow_mut().clear();
                    ui.ctx().request_repaint();
                }
            } else {
                let places = &panel.places;
                let saved = &panel.saved;
                let fields = &mut panel.fields;
                let mut draw_cell = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
                    match column {
                        "name" => name_cell(ui, &style, key, places, saved, fields, &mut action),
                        "access" => access_cell(ui, &style, places, key),
                        _ => false,
                    }
                };
                Table::new(Id::new(super::SetupPanel::Structures.title()), &columns)
                    .in_card()
                    .fit_rows(TABLE_ROWS)
                    .show_with(ui, &style, density, &rows, None, &mut draw_cell);
            }
            footer(ui, &style, shown, total, filtering, sep);
            if saved_now {
                // The names changed: repaint now, so every page shows the new name at once.
                ui.ctx().request_repaint();
            }
        },
    );
    panel.search = search.into_inner();
    if let Some(action) = action {
        let Action::Save { id, text } = action;
        save_name(panel, cx, id, &text);
        // The names changed: repaint now, so every page shows the new name at once.
        ui.ctx().request_repaint();
    }
}

/// Saves the typed names of rows the search is about to hide, and clears their focus. Returns
/// whether any name was saved.
fn save_hidden_names(panel: &mut Panel, cx: &mut Shared, query: &str) -> bool {
    let mut pending = Vec::new();
    {
        let Panel {
            places,
            saved,
            fields,
            ..
        } = &mut *panel;
        for place in places.iter() {
            if matches_place(place, saved, query) {
                continue;
            }
            let should_save = fields.get(&place.id).is_some_and(|field| {
                field.error.is_none()
                    && field.text.trim() != saved.get(&place.id).map_or("", String::as_str)
            });
            let Some(field) = fields.get_mut(&place.id) else {
                continue;
            };
            if should_save {
                pending.push((place.id, field.text.clone()));
            }
            field.focused = false;
        }
    }
    let saved = !pending.is_empty();
    for (id, text) in pending {
        save_name(panel, cx, id, &text);
    }
    saved
}

/// Whether `place` matches the lowercase `query` in its EVE name, saved typed name or system.
fn matches_place(place: &Place, saved: &BTreeMap<i64, String>, query: &str) -> bool {
    let saved_name = saved.get(&place.id).map_or("", String::as_str);
    let system = place.system.as_deref().unwrap_or("");
    [place.structure.as_str(), saved_name, system]
        .iter()
        .any(|field| field.to_lowercase().contains(query))
}

/// The row shown when the search matches nothing, with a Clear button beside it. Returns whether
/// Clear was clicked.
fn no_match(ui: &mut Ui, style: &Style) -> bool {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), NO_MATCH_HEIGHT), Sense::hover());
    let inner = rect.shrink2(vec2(space::L, 0.0));
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::M;
    row.label(
        RichText::new("No structures match.")
            .font(text::BODY.font())
            .color(style.mute),
    );
    let clicked = add_button(&mut row, style, "Clear", ButtonKind::Plain).clicked();
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, style.line),
    );
    clicked
}

/// The footer pair: the word Structures and how many rows the table lists.
fn footer(
    ui: &mut Ui,
    style: &Style,
    shown: usize,
    total: usize,
    filtering: bool,
    sep: fmt::Separators,
) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::CARD_FOOTER),
        Sense::hover(),
    );
    let inner = rect.shrink2(vec2(space::L, 0.0));
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let total = fmt::field(&total.to_string(), sep);
    let value = if filtering {
        format!("{} of {}", fmt::field(&shown.to_string(), sep), total)
    } else {
        total
    };
    pairs(
        &mut row,
        style,
        &[Pair {
            label: "Structures",
            value: &value,
            tone: ValueTone::Plain,
        }],
    );
}

/// Reads the store's typed names and the session's structures once, and fills any new name fields.
fn load(panel: &mut Panel, cx: &mut Shared) {
    panel.read_at = Some((cx.clock)());
    match cx.store.structure_names() {
        Ok(typed) => {
            panel.error = None;
            let old_saved = std::mem::take(&mut panel.saved);
            cx.session.set_typed_names(typed.clone());
            let own = cx.session.item_ids();
            panel.places = places_of(cx.session.structures(), &typed, &own, cx.sde.as_ref());
            for (id, name) in &typed {
                match panel.fields.get_mut(id) {
                    Some(field) => {
                        if old_saved.get(id) == Some(&field.text) {
                            field.text = name.clone();
                            field.error = None;
                        }
                    }
                    None => {
                        panel.fields.insert(
                            *id,
                            Field {
                                text: name.clone(),
                                error: None,
                                focused: false,
                            },
                        );
                    }
                }
            }
            for (id, old) in &old_saved {
                if !typed.contains_key(id)
                    && let Some(field) = panel.fields.get_mut(id)
                    && &field.text == old
                {
                    field.text.clear();
                    field.error = None;
                }
            }
            for place in &panel.places {
                panel.fields.entry(place.id).or_insert_with(|| Field {
                    text: String::new(),
                    error: None,
                    focused: false,
                });
            }
            panel.saved = typed;
        }
        Err(error) => {
            panel.error = Some(error.to_string());
        }
    }
}

/// The name field of one row: saves on leaving it or Enter, restores the saved name on Escape,
/// and keeps a refused name with its reason on hover.
fn name_cell(
    ui: &mut Ui,
    style: &Style,
    key: u64,
    places: &[Place],
    saved: &BTreeMap<i64, String>,
    fields: &mut BTreeMap<i64, Field>,
    action: &mut Option<Action>,
) -> bool {
    let Ok(id) = i64::try_from(key) else {
        return false;
    };
    let Some(place) = places.iter().find(|place| place.id == id) else {
        return false;
    };
    let Some(field) = fields.get_mut(&id) else {
        return false;
    };
    let accessible = format!("Name {}", place.structure);
    let response = name_input(
        ui,
        style,
        id,
        &mut field.text,
        &accessible,
        field.error.is_some(),
    );
    let response = match &field.error {
        Some(error) => response.on_hover_text(error.as_str()),
        None => response,
    };
    if response.changed() {
        field.error = None;
    }
    let saved_text = saved.get(&id).map_or("", String::as_str);
    let escape = ui.input(|input| input.key_pressed(Key::Escape));
    let enter = ui.input(|input| input.key_pressed(Key::Enter));
    let focused = field.focused;
    // A refused name also gives way when nothing is being typed; another row's field keeps its own.
    let idle = ui.ctx().memory(|memory| memory.focused().is_none());
    if escape && (response.has_focus() || focused || (field.error.is_some() && idle)) {
        field.text = saved_text.to_owned();
        field.error = None;
    } else if response.lost_focus() || (response.has_focus() && enter) {
        let trimmed = field.text.trim();
        if trimmed != saved_text {
            *action = Some(Action::Save {
                id,
                text: field.text.clone(),
            });
        } else {
            field.text = saved_text.to_owned();
            field.error = None;
        }
    }
    field.focused = response.has_focus();
    true
}

/// One 24 point name field with the kit field's colours. A refused name is outlined and written
/// in the error colour.
fn name_input(
    ui: &mut Ui,
    style: &Style,
    id: i64,
    text: &mut String,
    accessible: &str,
    invalid: bool,
) -> Response {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::COMPACT), Sense::hover());
    let outline = if invalid { style.neg } else { style.line };
    ui.painter().rect(
        rect,
        CornerRadius::same(style.icon_radius),
        style.bg,
        Stroke::new(1.0, outline),
        StrokeKind::Inside,
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let color = if invalid { style.neg } else { style.text };
    let response = child.add(
        TextEdit::singleline(text)
            .id(Id::new(("structure name field", id)))
            .font(text::BODY.font())
            .text_color(color)
            .frame(Frame::NONE.inner_margin(Margin::symmetric(8, 0)))
            .desired_width(rect.width())
            .min_size(vec2(rect.width(), rect.height()))
            .vertical_align(Align::Center),
    );
    let current = text.clone();
    let hover_outline = if response.has_focus() {
        style.accent
    } else if response.hovered() && !invalid {
        style.tick
    } else {
        outline
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(style.icon_radius),
        Color32::TRANSPARENT,
        Stroke::new(1.0, hover_outline),
        StrokeKind::Inside,
    );
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), accessible);
        info.current_text_value = Some(current.clone());
        info
    });
    response
}

/// The Access cell: No access in the stale colour. Yes and the missing dash are plain cells.
fn access_cell(ui: &mut Ui, style: &Style, places: &[Place], key: u64) -> bool {
    let Ok(id) = i64::try_from(key) else {
        return false;
    };
    let Some(place) = places.iter().find(|place| place.id == id) else {
        return false;
    };
    if place.access != Some(false) {
        return false;
    }
    ui.label(
        RichText::new("No access")
            .font(text::BODY.font())
            .color(style.stale),
    );
    true
}

/// Saves the typed name, then reads the session's names so every page shows the change.
fn save_name(panel: &mut Panel, cx: &mut Shared, id: i64, text: &str) {
    let now = (cx.clock)();
    let trimmed = text.trim();
    match cx.store.set_structure_name(id, trimmed, now) {
        Ok(()) => {
            if let Some(field) = panel.fields.get_mut(&id) {
                field.text = trimmed.to_owned();
                field.error = None;
            }
            load(panel, cx);
        }
        Err(error) => {
            if let Some(field) = panel.fields.get_mut(&id) {
                field.error = Some(error.to_string());
            }
        }
    }
}

/// One row per structure the session knows, and one per id that has only a typed name. Sorted by
/// the EVE name ignoring case, then by id.
fn places_of(
    structures: &StructureNames,
    typed: &BTreeMap<i64, String>,
    own: &BTreeSet<i64>,
    sde: Option<&Sde>,
) -> Vec<Place> {
    // Earlier versions asked EVE to name own containers and ships; those were refused, have no
    // name, and are no structures.
    let checked = structures
        .iter()
        .filter(|(id, entry)| entry.name.is_some() || !own.contains(id))
        .map(|(id, _)| id);
    let ids: BTreeSet<i64> = checked.chain(typed.keys()).copied().collect();
    let mut places: Vec<Place> = ids
        .into_iter()
        .map(|id| {
            let entry = structures.get(&id);
            let structure = entry
                .and_then(|entry| entry.name.as_deref())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map_or_else(|| format!("Structure {id}"), str::to_owned);
            let system = entry
                .and_then(|entry| entry.system_id)
                .and_then(|system_id| sde?.system(system_id).ok().flatten())
                .map(|system| system.name);
            Place {
                id,
                structure,
                system,
                checked_at: entry.map(|entry| entry.checked_at),
                access: entry.map(|entry| !entry.refused),
            }
        })
        .collect();
    places.sort_by_cached_key(|place| (place.structure.to_lowercase(), place.id));
    places
}

/// A cell with nothing to show, as this look writes it.
fn missing_cell() -> Cell {
    Cell {
        text: fmt::MISSING.to_owned(),
        ..Cell::missing()
    }
}

fn place_row(place: &Place, now: i64) -> Row {
    let checked = match place.checked_at {
        // A floor at 0 is meant here: a check time in the future (clock set back) gives an age
        // of zero, which is the right answer, not an error.
        Some(at) => Cell::text(age_text(now.saturating_sub(at))),
        None => missing_cell(),
    };
    let access = match place.access {
        Some(true) => Cell::text("Yes"),
        Some(false) => Cell::text("No access"),
        None => missing_cell(),
    };
    Row {
        key: u64::try_from(place.id).unwrap_or_default(),
        depth: 0,
        cells: vec![
            Cell::text(place.structure.as_str()),
            Cell::text(""),
            place
                .system
                .as_deref()
                .map_or_else(missing_cell, Cell::text),
            checked,
            access,
        ],
    }
}

fn columns() -> Vec<Column> {
    vec![
        column("structure", "Structure", ColumnKind::Text, 200.0),
        column("name", "Name", ColumnKind::Text, 239.0),
        column("system", "System", ColumnKind::Text, 120.0),
        column("checked", "Checked", ColumnKind::Number, 96.0),
        column("access", "Access", ColumnKind::Text, 103.0),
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
