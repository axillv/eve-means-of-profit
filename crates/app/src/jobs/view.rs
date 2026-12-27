//! What the Jobs table shows: its three views, their columns, the text of each cell, the footer's
//! numbers and the hover of one job.

use std::collections::BTreeMap;

use egui::{Color32, Ui};
use mop_esi::character_data::JobStatus;

use super::rows::{Entry, PlanCell, duration, status_word};
use crate::kit::character_filter::Pick;
use crate::kit::fmt::{self, Separators};
use crate::kit::notes::{self, Receipt};
use crate::orders::rows::utc_text;
use crate::stockpiles::ago;
use crate::table::model::{Cell, Column, ColumnKind, Direction, Row};
use crate::theme::Style;

/// The jobs on show: those not over yet, those waiting to be delivered, or those that are over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum View {
    #[default]
    Active,
    Ready,
    Finished,
}

impl View {
    pub(crate) const ALL: [View; 3] = [View::Active, View::Ready, View::Finished];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Ready => "Ready",
            Self::Finished => "Finished",
        }
    }

    /// The word the view is saved under.
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Ready => "ready",
            Self::Finished => "finished",
        }
    }

    pub(crate) fn from_code(code: &str) -> Option<View> {
        Self::ALL.into_iter().find(|view| view.code() == code)
    }

    /// The sentence of the view when it holds no job.
    pub(crate) fn empty(self) -> &'static str {
        match self {
            Self::Active => "No active jobs.",
            Self::Ready => "No ready jobs.",
            Self::Finished => "No finished jobs.",
        }
    }

    fn holds(self, entry: &Entry) -> bool {
        match self {
            Self::Active => !entry.finished,
            Self::Ready => entry.ready,
            Self::Finished => entry.finished,
        }
    }
}

/// The jobs of the picked characters and activities, and how many each view holds.
pub(crate) fn picked<'a>(
    entries: &'a [Entry],
    characters: &Pick,
    activities: &Pick,
    view: View,
) -> (Vec<&'a Entry>, [usize; 3]) {
    let held: Vec<&Entry> = entries
        .iter()
        .filter(|entry| {
            characters.holds(entry.character_id) && activities.holds(u64::from(entry.activity_id))
        })
        .collect();
    let counts = View::ALL.map(|view| held.iter().filter(|entry| view.holds(entry)).count());
    let shown = held.into_iter().filter(|entry| view.holds(entry)).collect();
    (shown, counts)
}

/// The activities among the jobs, by id.
pub(crate) fn activities(entries: &[Entry]) -> BTreeMap<u32, String> {
    entries
        .iter()
        .map(|entry| (entry.activity_id, entry.activity.clone()))
        .collect()
}

/// A column of the table and the widths it has: with room to spare, and at the least.
struct Fitted {
    id: &'static str,
    label: &'static str,
    kind: ColumnKind,
    wide: f32,
    narrow: f32,
}

const fn fitted(
    id: &'static str,
    label: &'static str,
    kind: ColumnKind,
    wide: f32,
    narrow: f32,
) -> Fitted {
    Fitted {
        id,
        label,
        kind,
        wide,
        narrow,
    }
}

const GOING: [Fitted; 7] = [
    fitted("item", "Item", ColumnKind::Text, 240.0, 160.0),
    fitted("activity", "Activity", ColumnKind::Text, 124.0, 112.0),
    fitted("plan", "Plan", ColumnKind::Text, 184.0, 122.0),
    fitted("runs", "Runs", ColumnKind::Number, 58.0, 52.0),
    fitted("character", "Character", ColumnKind::Text, 114.0, 100.0),
    fitted("location", "Location", ColumnKind::Text, 160.0, 104.0),
    fitted("ends", "Ends in", ColumnKind::Number, 92.0, 88.0),
];

const OVER: [Fitted; 8] = [
    fitted("item", "Item", ColumnKind::Text, 186.0, 150.0),
    fitted("activity", "Activity", ColumnKind::Text, 124.0, 112.0),
    fitted("plan", "Plan", ColumnKind::Text, 184.0, 84.0),
    fitted("runs", "Runs", ColumnKind::Number, 58.0, 46.0),
    fitted("character", "Character", ColumnKind::Text, 114.0, 74.0),
    fitted("location", "Location", ColumnKind::Text, 164.0, 64.0),
    fitted("status", "Status", ColumnKind::Text, 84.0, 82.0),
    fitted("ended", "Ended", ColumnKind::Number, 142.0, 128.0),
];

/// The columns of `view` for a table `room` points wide. They give way together as it gets
/// narrower; the table hands room left over to the item.
pub(crate) fn columns(view: View, room: f32) -> Vec<Column> {
    let fitted: &[Fitted] = match view {
        View::Active | View::Ready => &GOING,
        View::Finished => &OVER,
    };
    let wide: f32 = fitted.iter().map(|column| column.wide).sum();
    let narrow: f32 = fitted.iter().map(|column| column.narrow).sum();
    let share = ((room - narrow) / (wide - narrow)).clamp(0.0, 1.0);
    fitted
        .iter()
        .map(|column| Column {
            id: column.id,
            label: column.label.to_owned(),
            kind: column.kind,
            width: column.narrow + (column.wide - column.narrow) * share,
        })
        .collect()
}

/// The sort a view starts with: what ends first, or what ended last.
pub(crate) fn start_sort(view: View) -> (&'static str, Direction) {
    match view {
        View::Active | View::Ready => ("ends", Direction::Ascending),
        View::Finished => ("ended", Direction::Descending),
    }
}

/// One table row per job, with its cells in the order of the view's columns.
pub(crate) fn rows(shown: &[&Entry], view: View, now: i64, sep: Separators) -> Vec<Row> {
    let columns = columns(view, 0.0);
    shown
        .iter()
        .map(|entry| Row {
            key: entry.job_id.cast_unsigned(),
            depth: 0,
            cells: columns
                .iter()
                .map(|column| cell(entry, column.id, now, sep))
                .collect(),
        })
        .collect()
}

fn cell(entry: &Entry, column: &str, now: i64, sep: Separators) -> Cell {
    match column {
        "item" => Cell::text(&entry.product),
        "activity" => Cell::text(&entry.activity),
        "plan" => Cell::text(plan_word(&entry.plan)),
        "runs" => Cell::int(i128::from(entry.runs), count(entry.runs, sep)),
        "character" => Cell::text(&entry.character),
        "location" => Cell::text(&entry.location),
        "status" => Cell::text(status_word(entry.status)),
        "ends" => {
            // A paused job has no end until it goes on, so it sorts after every other.
            let order = if entry.status == JobStatus::Paused {
                i128::MAX
            } else {
                i128::from(entry.end)
            };
            Cell::int(order, ends_word(entry, now))
        }
        "ended" => Cell::int(i128::from(entry.end), utc_text(entry.end)),
        _ => Cell::missing(),
    }
}

/// The plan's name, `None` where a plan could take the job, or a dash.
pub(crate) fn plan_word(plan: &PlanCell) -> &str {
    match plan {
        PlanCell::None => fmt::MISSING,
        PlanCell::Open(_) => "None",
        PlanCell::Linked { name, .. } => name,
    }
}

/// The seconds from one time to a later one. Times in seconds since 1970 are never so far apart that
/// this caps.
fn between(from: i64, to: i64) -> i64 {
    to.saturating_sub(from)
}

fn ends_word(entry: &Entry, now: i64) -> String {
    if entry.ready {
        "Ready".to_owned()
    } else if entry.status == JobStatus::Paused {
        "Paused".to_owned()
    } else {
        duration(between(now, entry.end))
    }
}

/// The colour of the Ends in cell: green for a job to deliver, orange for one that stands still.
pub(crate) fn ends_color(style: &Style, entry: &Entry) -> Color32 {
    if entry.ready {
        style.pos
    } else if entry.status == JobStatus::Paused {
        style.stale
    } else {
        style.text
    }
}

fn count(runs: u32, sep: Separators) -> String {
    fmt::field(&runs.to_string(), sep)
}

/// The footer's labels and values for the jobs shown.
pub(crate) fn footer(shown: &[&Entry], view: View, now: i64) -> Vec<(&'static str, String)> {
    let of = |status: JobStatus| shown.iter().filter(|entry| entry.status == status).count();
    let mut pairs = vec![("Jobs", shown.len().to_string())];
    match view {
        View::Active => {
            let ready = shown.iter().filter(|entry| entry.ready).count();
            let next = shown
                .iter()
                .filter(|entry| entry.status == JobStatus::Active && !entry.ready)
                .map(|entry| entry.end)
                .min();
            pairs.push(("Ready", ready.to_string()));
            pairs.push((
                "Next",
                next.map_or_else(
                    || fmt::MISSING.to_owned(),
                    |end| duration(between(now, end)),
                ),
            ));
        }
        View::Ready => {}
        View::Finished => {
            pairs.push(("Delivered", of(JobStatus::Delivered).to_string()));
            pairs.push(("Cancelled", of(JobStatus::Cancelled).to_string()));
            let reverted = of(JobStatus::Reverted);
            if reverted > 0 {
                pairs.push(("Reverted", reverted.to_string()));
            }
        }
    }
    pairs
}

/// The lines of one job's hover: its blueprint, runs and times.
fn receipt_lines(entry: &Entry, sep: Separators) -> [(&'static str, String); 5] {
    let paused = entry.status == JobStatus::Paused;
    [
        ("Blueprint", entry.blueprint.clone()),
        ("Runs", count(entry.runs, sep)),
        ("Started", utc_text(entry.start)),
        (
            if entry.finished || entry.ready {
                "Ended"
            } else {
                "Ends"
            },
            if paused {
                "Paused".to_owned()
            } else {
                utc_text(entry.end)
            },
        ),
        ("Duration", duration(between(entry.start, entry.end))),
    ]
}

/// Draws the hover of one job.
pub(crate) fn receipt(ui: &mut Ui, style: &Style, entry: &Entry, now: i64, sep: Separators) {
    let lines = receipt_lines(entry, sep);
    let lines: Vec<(&str, &str)> = lines
        .iter()
        .map(|(label, value)| (*label, value.as_str()))
        .collect();
    let cost = entry
        .cost
        .map_or_else(|| fmt::MISSING.to_owned(), |cost| fmt::isk(cost, sep));
    let source = format!("ESI, {}", ago(now, entry.read_at));
    notes::receipt(
        ui,
        style,
        &Receipt {
            title: &entry.product,
            subtitle: Some(&entry.activity),
            lines: &lines,
            total: ("Job cost", &cost),
            source: &source,
        },
    );
}
