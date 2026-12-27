//! The Jobs page: every industry job of the login characters, when it ends and the plan it is linked
//! to. The data is in `rows.rs`, the cells and the hover in `view.rs`; this file keeps the state and
//! draws. Drawing reads only what is kept, which is worked out again when something changed.

pub(crate) mod rows;
pub(crate) mod view;

use std::collections::{BTreeMap, BTreeSet};

use egui::{Align, Color32, Id, Label, Layout, Rect, RichText, Sense, Ui, UiBuilder, vec2};

use mop_esi::character_data::JobStatus;

use crate::Shared;
use crate::build::popover::{self, Open, Which};
use crate::build::state::report;
use crate::characters::{self, short_names};
use crate::claims::PRODUCTION;
use crate::empty;
use crate::kit::cards::table_card;
use crate::kit::character_filter::{self, Entry as FilterEntry, Pick, Words};
use crate::kit::controls;
use crate::kit::fmt::Separators;
use crate::kit::frame::{self, Header, Pair, ValueTone};
use crate::kit::{notes, numbers};
use crate::rail::Page;
use crate::stockpiles::ago;
use crate::table::Table;
use crate::table::model::Row;
use crate::theme::{Style, height, space, text, width};
use crate::wallet::page::cut_cell;
use rows::{Entry, PlanCell};
use view::View;

/// The setting holding the view on show.
const VIEW_SETTING: &str = "jobs.view";
/// The setting holding the ticked characters.
const CHARACTERS_SETTING: &str = "jobs.characters";
/// The setting holding the ticked activities.
const ACTIVITIES_SETTING: &str = "jobs.activities";
/// Seconds in one day: jobs read longer ago are out of date.
const ONE_DAY: i64 = 86_400;

const CHARACTER_WORDS: Words = Words {
    chip: "Character",
    all_row: "All characters",
    all_word: "All",
};
const ACTIVITY_WORDS: Words = Words {
    chip: "Activity",
    all_row: "All activities",
    all_word: "All",
};

/// What the jobs held were read for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DataKey {
    characters: Vec<(u64, u64)>,
    /// The store's changes: a plan, a link and a typed structure name are some.
    store: u64,
    sde: bool,
    minute: i64,
}

/// Everything the Jobs page holds between frames.
#[derive(Default)]
pub struct JobsPage {
    started: bool,
    view: View,
    characters: Pick,
    activities: Pick,
    key: Option<DataKey>,
    entries: Vec<Entry>,
    /// The open list of plans.
    open: Open,
    frame: Option<u64>,
    /// A plan to show on Build, taken by the app after the page is drawn.
    pub(crate) open_plan: Option<i64>,
    /// How many times the jobs were read.
    pub reads: u64,
}

/// What the player asked for in one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Update,
    AddCharacter,
    View(View),
    Characters(Pick),
    Activities(Pick),
    Link { job: i64, plan: i64 },
    Unlink(i64),
    OpenPlan(i64),
    Select(u32),
}

/// Draws the page and does what its controls asked for.
pub fn show(ui: &mut Ui, cx: &mut Shared, page: &mut JobsPage) {
    if !page.started {
        page.started = true;
        read_settings(cx, page);
    }
    let frame = ui.ctx().cumulative_frame_nr();
    // The list of plans closes when another page was on screen since.
    if page
        .frame
        // A count of frames cannot reach the top of u64 in the life of a window.
        .is_some_and(|last| frame > last.saturating_add(1))
    {
        page.open.close();
    }
    page.frame = Some(frame);
    let now = (cx.clock)();
    refresh(page, cx, now);
    let sep = numbers::style(ui.ctx()).separators;
    let mut asked = Vec::new();
    draw(ui, cx, page, now, sep, &mut asked);
    if !asked.is_empty() {
        ui.ctx().request_repaint();
    }
    for action in asked {
        apply(action, ui, cx, page);
    }
}

fn read_settings(cx: &mut Shared, page: &mut JobsPage) {
    let mut read = |key: &str| match cx.store.setting(key) {
        Ok(text) => text,
        Err(error) => {
            report(cx, format!("Could not read the settings: {error}"));
            None
        }
    };
    if let Some(view) = read(VIEW_SETTING).and_then(|code| View::from_code(&code)) {
        page.view = view;
    }
    if let Some(text) = read(CHARACTERS_SETTING) {
        page.characters = Pick::from_text(&text);
    }
    if let Some(text) = read(ACTIVITIES_SETTING) {
        page.activities = Pick::from_text(&text);
    }
}

fn save_setting(cx: &mut Shared, key: &str, value: &str) {
    if let Err(error) = cx.store.set_setting(key, value) {
        report(cx, format!("Could not save the settings: {error}"));
    }
}

fn data_key(cx: &Shared, now: i64) -> DataKey {
    DataKey {
        characters: cx
            .session
            .characters()
            .iter()
            .map(|character| (character.id, cx.session.revision(character.id)))
            .collect(),
        store: cx.store.revision(),
        sde: cx.sde.is_some(),
        minute: now.div_euclid(60),
    }
}

/// Reads the jobs and their plans again when something they show changed.
fn refresh(page: &mut JobsPage, cx: &mut Shared, now: i64) {
    if page.key.as_ref() == Some(&data_key(cx, now)) {
        return;
    }
    rows::advance_stages(cx);
    page.entries = rows::entries(cx, now);
    // Nor can a count of reads.
    page.reads = page.reads.saturating_add(1);
    // Taken after the read: raising a stage is a change of the store too.
    page.key = Some(data_key(cx, now));
}

fn apply(action: Action, ui: &Ui, cx: &mut Shared, page: &mut JobsPage) {
    match action {
        Action::Update => characters::refresh_all(cx, ui.ctx(), true),
        Action::AddCharacter => empty::request(ui.ctx(), Page::Characters),
        Action::View(view) => {
            page.view = view;
            page.open.close();
            save_setting(cx, VIEW_SETTING, view.code());
        }
        Action::Characters(pick) => {
            page.characters = pick;
            save_setting(cx, CHARACTERS_SETTING, &page.characters.to_text());
        }
        Action::Activities(pick) => {
            page.activities = pick;
            save_setting(cx, ACTIVITIES_SETTING, &page.activities.to_text());
        }
        Action::Link { job, plan } => {
            page.open.close();
            let now = (cx.clock)();
            match cx.store.assign_job(job, plan, now) {
                Ok(()) => cx.claims.mark_stale(),
                Err(error) => report(cx, format!("Could not link the job: {error}")),
            }
        }
        Action::Unlink(job) => {
            page.open.close();
            match cx.store.unassign_job(job) {
                Ok(()) => cx.claims.mark_stale(),
                Err(error) => report(cx, format!("Could not unlink the job: {error}")),
            }
        }
        Action::OpenPlan(plan) => {
            page.open.close();
            page.open_plan = Some(plan);
        }
        Action::Select(type_id) => cx.selection.item = Some(type_id),
    }
}

/// The age of the oldest jobs on show, and whether they are out of date.
fn age(cx: &Shared, page: &JobsPage, now: i64) -> (String, bool) {
    let oldest = cx
        .session
        .characters()
        .iter()
        .filter(|character| page.characters.holds(character.id))
        .filter_map(|character| cx.session.character_data(character.id)?.jobs.as_ref())
        .map(|jobs| jobs.fetched_at)
        .min();
    match oldest {
        // Two times in seconds since 1970 are never so far apart that this caps.
        Some(at) => (
            format!("Updated {}", ago(now, at)),
            now.saturating_sub(at) > ONE_DAY,
        ),
        None => ("Not updated yet".to_owned(), false),
    }
}

fn draw(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &mut JobsPage,
    now: i64,
    sep: Separators,
    asked: &mut Vec<Action>,
) {
    let style = cx.style;
    let (age, age_stale) = age(cx, page, now);
    let updating = characters::refreshing(ui.ctx());
    let header = Header {
        title: "Jobs",
        age: Some(&age),
        age_stale,
        age_hover: None,
        action: Some(if updating { "Updating…" } else { "Update" }),
    };
    if frame::page_header(ui, &style, header, |_| {}) && !updating {
        asked.push(Action::Update);
    }
    let (shown, counts) =
        view::picked(&page.entries, &page.characters, &page.activities, page.view);
    let (view, open) = (page.view, &mut page.open);
    let (characters, activities) = (&page.characters, &page.activities);
    let any = !page.entries.is_empty();
    let names: Vec<(u64, String)> = cx
        .session
        .characters()
        .iter()
        .map(|character| (character.id, character.name.clone()))
        .collect();
    let mut picked = Vec::new();
    let mut new_view = None;
    table_card(
        ui,
        &style,
        |ui| {
            if any {
                picked = filters(ui, &style, &names, characters, activities, &page.entries);
            }
        },
        |ui| {
            if any {
                let items: Vec<(&str, usize)> = View::ALL
                    .into_iter()
                    .zip(counts)
                    .map(|(view, count)| (view.label(), count))
                    .collect();
                let at = View::ALL.iter().position(|shown| *shown == view);
                let clicked = controls::segments(ui, &style, &items, at.unwrap_or(0));
                new_view = clicked.and_then(|index| View::ALL.get(index).copied());
            }
        },
        |ui| {
            if !any {
                nothing(ui, &style, cx, asked);
            } else if shown.is_empty() {
                notes::empty(ui, &style, view.empty(), None);
            } else {
                table(ui, cx, &shown, view, now, sep, open, asked);
            }
        },
    );
    asked.append(&mut picked);
    asked.extend(new_view.map(Action::View));
}

/// The card's one sentence when no character has a job, and what fills it.
fn nothing(ui: &mut Ui, style: &Style, cx: &Shared, asked: &mut Vec<Action>) {
    if !cx.session.loaded() {
        notes::empty(ui, style, "Loading character data.", None);
        return;
    }
    let characters = cx.session.characters();
    if characters.is_empty() {
        if notes::empty(ui, style, "No characters yet.", Some("Add character")) {
            asked.push(Action::AddCharacter);
        }
        return;
    }
    let read = characters.iter().any(|character| {
        cx.session
            .character_data(character.id)
            .is_some_and(|data| data.jobs.is_some())
    });
    if read {
        notes::empty(ui, style, "No jobs.", None);
    } else if notes::empty(ui, style, "No jobs yet.", Some("Update")) {
        asked.push(Action::Update);
    }
}

/// The two filter chips of the card header.
fn filters(
    ui: &mut Ui,
    style: &Style,
    names: &[(u64, String)],
    characters: &Pick,
    activities: &Pick,
    entries: &[Entry],
) -> Vec<Action> {
    let mut asked = Vec::new();
    let names: Vec<FilterEntry<'_>> = names
        .iter()
        .map(|(id, name)| FilterEntry {
            id: *id,
            name,
            value: None,
        })
        .collect();
    if let Some(pick) = character_filter::compact_filter(
        ui,
        style,
        CHARACTER_WORDS,
        CHARACTERS_SETTING,
        characters,
        &names,
    ) {
        asked.push(Action::Characters(pick));
    }
    let kinds = view::activities(entries);
    let kinds: Vec<FilterEntry<'_>> = kinds
        .iter()
        .map(|(id, name)| FilterEntry {
            id: u64::from(*id),
            name,
            value: None,
        })
        .collect();
    if let Some(pick) = character_filter::compact_filter(
        ui,
        style,
        ACTIVITY_WORDS,
        ACTIVITIES_SETTING,
        activities,
        &kinds,
    ) {
        asked.push(Action::Activities(pick));
    }
    asked
}

/// The table's name for its kept sort: the finished jobs have other columns, so a sort of their own.
fn table_id(view: View) -> Id {
    match view {
        View::Active | View::Ready => Id::new("Jobs"),
        View::Finished => Id::new("Jobs finished"),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one table: its rows, view, clock, number style, open list and what was asked"
)]
fn table(
    ui: &mut Ui,
    cx: &mut Shared,
    shown: &[&Entry],
    view: View,
    now: i64,
    sep: Separators,
    open: &mut Open,
    asked: &mut Vec<Action>,
) {
    let style = cx.style;
    let density = cx.density;
    let table_rows: Vec<Row> = view::rows(shown, view, now, sep);
    let by_key: BTreeMap<u64, &Entry> = shown
        .iter()
        .map(|entry| (entry.job_id.cast_unsigned(), *entry))
        .collect();
    let texts: BTreeMap<u64, &Row> = table_rows.iter().map(|row| (row.key, row)).collect();
    let room = ui.available_width();
    // The table keeps the card's side padding outside its cells.
    let columns = view::columns(view, room - space::L);
    let at: BTreeMap<&str, usize> = columns
        .iter()
        .enumerate()
        .map(|(index, column)| (column.id, index))
        .collect();
    let (sorted, direction) = view::start_sort(view);
    let start = at.get(sorted).map(|index| (*index, direction));
    let table_height = (ui.available_height() - (height::CARD_FOOTER + 1.0)).max(0.0);
    let (rect, _) = ui.allocate_exact_size(vec2(room, table_height), Sense::hover());
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let Some(entry) = by_key.get(&key).copied() else {
            return false;
        };
        let words = texts
            .get(&key)
            .and_then(|row| row.cells.get(*at.get(column)?))
            .map_or("", |cell| cell.text.as_str());
        let cell = ui.max_rect();
        match column {
            "item" => {
                crate::table::cell_icon(ui, cell.height(), entry.type_id);
                cut_cell(ui, words, style.text);
            }
            "plan" => {
                plan_cell(ui, &style, entry, words, open, asked);
                return true;
            }
            "character" => {
                let short =
                    short_names::current(ui.ctx(), cx, entry.character_id, &entry.character);
                let (response, cut) = cut_cell(ui, &short, style.text);
                if cut || short != entry.character {
                    response.on_hover_text(&entry.character);
                }
                return true;
            }
            "location" => {
                let (response, cut) = cut_cell(ui, words, style.text);
                if cut || entry.location != entry.location_full {
                    response.on_hover_text(&entry.location_full);
                }
                return true;
            }
            "ends" => plain(ui, words, view::ends_color(&style, entry)),
            _ => plain(ui, words, style.text),
        }
        ui.interact(cell, Id::new(("jobs cell", key, column)), Sense::hover())
            .on_hover_ui(|ui| view::receipt(ui, &style, entry, now, sep));
        true
    };
    let clicked = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                Table::new(table_id(view), &columns)
                    .in_card()
                    .start(BTreeSet::new(), start)
                    .show_with(ui, &style, density, &table_rows, None, &mut draw)
                    .clicked
            },
        )
        .inner;
    if let Some(entry) = clicked.and_then(|key| by_key.get(&key)) {
        asked.push(Action::Select(entry.type_id));
    }
    let numbers = view::footer(shown, view, now);
    let pairs: Vec<Pair<'_>> = numbers
        .iter()
        .map(|(label, value)| Pair {
            label,
            value,
            tone: if *label == "Ready" && value != "0" {
                ValueTone::Good
            } else {
                ValueTone::Plain
            },
        })
        .collect();
    frame::footer(ui, &style, &pairs, None);
}

fn plain(ui: &mut Ui, words: &str, color: Color32) {
    ui.add(Label::new(RichText::new(words).font(text::BODY.font()).color(color)).selectable(false));
}

/// The Plan cell: the plan the job is linked to, or None, with the list that changes it.
fn plan_cell(
    ui: &mut Ui,
    style: &Style,
    entry: &Entry,
    words: &str,
    open: &mut Open,
    asked: &mut Vec<Action>,
) {
    let cell: Rect = ui.max_rect();
    let linked = match &entry.plan {
        PlanCell::Linked { plan_id, .. } => Some(*plan_id),
        PlanCell::None | PlanCell::Open(_) => None,
    };
    let color = if linked.is_some() {
        style.text
    } else {
        style.mute
    };
    let (_, cut) = cut_cell(ui, words, color);
    let id = Id::new(("jobs plan", entry.job_id));
    let choices = match &entry.plan {
        PlanCell::None => {
            if PRODUCTION.contains(&entry.activity_id)
                && !entry.finished
                && entry.status != JobStatus::Paused
            {
                ui.interact(cell, id, Sense::hover())
                    .on_hover_text("No plan builds this item.");
            }
            return;
        }
        PlanCell::Open(choices) | PlanCell::Linked { choices, .. } => choices,
    };
    let which = Which::Job(entry.job_id);
    let anchor = ui.interact(cell, id, Sense::click());
    anchor.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("Plan of {}: {words}", entry.product),
        )
    });
    if anchor.clicked() {
        open.toggle(which);
    }
    let anchor = if cut && !open.is(which) {
        anchor.on_hover_text(words)
    } else {
        anchor
    };
    popover::popover(ui, style, open, which, &anchor, width::POPOVER, |ui| {
        if popover::option_row(ui, style, "None", "", linked.is_none()).clicked() {
            asked.push(Action::Unlink(entry.job_id));
        }
        popover::separator(ui, style);
        for choice in choices {
            let picked = linked == Some(choice.plan_id);
            let row = popover::option_row(ui, style, &choice.name, choice.stage.label(), picked);
            if row.clicked() {
                asked.push(Action::Link {
                    job: entry.job_id,
                    plan: choice.plan_id,
                });
            }
        }
        if let Some(plan) = linked {
            popover::separator(ui, style);
            if popover::option_row(ui, style, "Open plan", "", false).clicked() {
                asked.push(Action::OpenPlan(plan));
            }
        }
    });
}
