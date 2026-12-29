//! What the player chose for one table: the column order, the hidden columns and the widths set by
//! hand. The logic is pure; the widget in `table.rs` draws it.

use std::collections::{BTreeMap, BTreeSet};

use super::hidden_from_text;
use super::model::Column;

/// The narrowest a column may be resized to, in points.
pub const MIN_WIDTH: f32 = 40.0;
/// The widest a column may be resized to, in points.
pub const MAX_WIDTH: f32 = 1200.0;

/// The width limits in tenths of a point, matching `MIN_WIDTH` and `MAX_WIDTH`.
const MIN_TENTHS: u32 = 400;
const MAX_TENTHS: u32 = 12_000;

/// One column to draw: its position in the table's own columns and its width in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub index: usize,
    pub width: f32,
}

/// What a player chose for one table. The default is nothing chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnLayout {
    /// Column ids in the chosen order; empty when the columns were never moved.
    pub order: Vec<String>,
    /// Column ids the player hid.
    pub hidden: BTreeSet<String>,
    /// Column ids that are off by default and that the player showed.
    pub shown: BTreeSet<String>,
    /// Widths set by hand, in tenths of a point, by column id.
    pub widths: BTreeMap<String, u32>,
}

/// Whether an id can be written in the saved text: not empty and free of the four marks.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(|ch| matches!(ch, '=' | ';' | ':' | ','))
}

/// Keeps a saved width in tenths between the narrowest and widest a column may be.
fn clamp_tenths(tenths: u32) -> u32 {
    tenths.clamp(MIN_TENTHS, MAX_TENTHS)
}

/// The width in points of a width saved in tenths.
fn saved_width(tenths: u32) -> f32 {
    let tenths = u16::try_from(clamp_tenths(tenths)).unwrap_or(u16::MAX);
    f32::from(tenths) / 10.0
}

/// Converts clamped points to a whole number of tenths.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "points are clamped to 40..1200, so their rounded tenths are whole and 400..12000"
)]
fn tenths_from_points(points: f32) -> u32 {
    (points * 10.0).round() as u32
}

impl ColumnLayout {
    /// The column indices in the chosen order, including hidden columns and columns added since.
    fn column_order(&self, columns: &[Column]) -> Vec<usize> {
        let mut ordered = Vec::new();
        for id in &self.order {
            if let Some(index) = columns.iter().position(|column| column.id == id.as_str())
                && !ordered.contains(&index)
            {
                ordered.push(index);
            }
        }
        let mut previous: Option<&str> = None;
        for (index, column) in columns.iter().enumerate() {
            if !ordered.contains(&index) {
                if let Some(previous) = previous {
                    let after = ordered
                        .iter()
                        .position(|&placed| {
                            columns
                                .get(placed)
                                .is_some_and(|found| found.id == previous)
                        })
                        .map_or(ordered.len(), |position| position + 1);
                    ordered.insert(after, index);
                } else {
                    ordered.insert(0, index);
                }
            }
            previous = Some(column.id);
        }
        ordered
    }

    /// The full order of ids, including hidden columns and ids the table lacks at present.
    fn full_order(&self, columns: &[Column]) -> Vec<String> {
        let mut full: Vec<String> = self
            .column_order(columns)
            .into_iter()
            .filter_map(|index| columns.get(index).map(|column| column.id.to_owned()))
            .collect();
        for id in &self.order {
            if !full.contains(id) {
                full.push(id.clone());
            }
        }
        full
    }

    /// Whether the column at `index` is shown, given the ids `off` by default.
    fn column_shown(&self, index: usize, column: &Column, off: &[&str]) -> bool {
        if index == 0 {
            return true;
        }
        if off.contains(&column.id) {
            self.shown.contains(column.id)
        } else {
            !self.hidden.contains(column.id)
        }
    }

    /// The columns to draw, left to right: their index in `columns` and their width in points.
    pub fn placed(&self, columns: &[Column], off: &[&str]) -> Vec<Placed> {
        let mut placed = Vec::new();
        for index in self.column_order(columns) {
            let Some(column) = columns.get(index) else {
                continue;
            };
            if !self.column_shown(index, column, off) {
                continue;
            }
            let width = self
                .widths
                .get(column.id)
                .map_or(column.width, |&tenths| saved_width(tenths));
            placed.push(Placed { index, width });
        }
        placed
    }

    /// Every column in the order to show them in a menu, with whether it is shown.
    pub fn every(&self, columns: &[Column], off: &[&str]) -> Vec<(usize, bool)> {
        self.column_order(columns)
            .into_iter()
            .filter_map(|index| {
                let column = columns.get(index)?;
                let shown = self.column_shown(index, column, off);
                Some((index, shown))
            })
            .collect()
    }

    /// Puts `id` before `before`, or last for `None`.
    pub fn move_to(&mut self, columns: &[Column], id: &str, before: Option<&str>) {
        let Some(column) = columns.iter().find(|column| column.id == id) else {
            return;
        };
        let moving = column.id.to_owned();
        let before = match before {
            Some(before) => match columns.iter().find(|column| column.id == before) {
                Some(column) => Some(column.id.to_owned()),
                None => return,
            },
            None => None,
        };
        let old = self.full_order(columns);
        let mut moved = old.clone();
        if let Some(position) = moved.iter().position(|entry| entry == &moving) {
            moved.remove(position);
        }
        match &before {
            Some(before) => {
                if before == &moving {
                    return;
                }
                let Some(position) = moved.iter().position(|entry| entry == before) else {
                    return;
                };
                moved.insert(position, moving);
            }
            None => moved.push(moving),
        }
        if moved == old {
            return;
        }
        let plain = moved.len() == columns.len()
            && moved
                .iter()
                .zip(columns)
                .all(|(entry, column)| entry == column.id);
        if plain {
            self.order.clear();
        } else {
            self.order = moved;
        }
    }

    /// Sets the width of `id` in points, rounded to a tenth and held to the limits.
    pub fn set_width(&mut self, id: &str, points: f32) {
        if !points.is_finite() {
            return;
        }
        let tenths = tenths_from_points(points.clamp(MIN_WIDTH, MAX_WIDTH));
        self.widths.insert(id.to_owned(), clamp_tenths(tenths));
    }

    /// Shows or hides `id`. The first column of `columns` is never hidden. A column in `off` is
    /// off by default unless it is in `shown`.
    pub fn set_shown(&mut self, columns: &[Column], id: &str, shown: bool, off: &[&str]) {
        let first = columns.first().is_some_and(|column| column.id == id);
        if first {
            if shown {
                self.hidden.remove(id);
            }
            return;
        }
        let off_by_default = off.contains(&id);
        if shown {
            self.hidden.remove(id);
            if off_by_default {
                self.shown.insert(id.to_owned());
            } else {
                self.shown.remove(id);
            }
        } else {
            self.shown.remove(id);
            if off_by_default {
                self.hidden.remove(id);
            } else {
                self.hidden.insert(id.to_owned());
            }
        }
    }

    /// Returns to the default: every column in the table's order, shown at its own width, and
    /// the columns off by default hidden.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether nothing has been chosen.
    pub fn is_default(&self) -> bool {
        self.order.is_empty()
            && self.hidden.is_empty()
            && self.shown.is_empty()
            && self.widths.is_empty()
    }

    /// The saved text, such as
    /// `order=item,price;hidden=side;shown=share;width=item:2400,price:1305`.
    pub fn to_text(&self) -> String {
        let mut parts = Vec::new();
        let order: Vec<&str> = self
            .order
            .iter()
            .map(String::as_str)
            .filter(|id| valid_id(id))
            .collect();
        if !order.is_empty() {
            parts.push(format!("order={}", order.join(",")));
        }
        let hidden: Vec<&str> = self
            .hidden
            .iter()
            .map(String::as_str)
            .filter(|id| valid_id(id))
            .collect();
        if !hidden.is_empty() {
            parts.push(format!("hidden={}", hidden.join(",")));
        }
        let shown: Vec<&str> = self
            .shown
            .iter()
            .map(String::as_str)
            .filter(|id| valid_id(id))
            .collect();
        if !shown.is_empty() {
            parts.push(format!("shown={}", shown.join(",")));
        }
        let widths: Vec<String> = self
            .widths
            .iter()
            .filter(|(id, _)| valid_id(id))
            .map(|(id, tenths)| format!("{id}:{tenths}"))
            .collect();
        if !widths.is_empty() {
            parts.push(format!("width={}", widths.join(",")));
        }
        parts.join(";")
    }

    /// Reads a saved text. Anything malformed is skipped and the rest is kept.
    pub fn from_text(text: &str) -> ColumnLayout {
        let mut layout = ColumnLayout::default();
        for part in text.split(';') {
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            match key {
                "order" => {
                    for id in value.split(',').filter(|id| valid_id(id)) {
                        if !layout.order.iter().any(|entry| entry.as_str() == id) {
                            layout.order.push(id.to_owned());
                        }
                    }
                }
                "hidden" => {
                    for id in value.split(',').filter(|id| valid_id(id)) {
                        layout.hidden.insert(id.to_owned());
                    }
                }
                "shown" => {
                    for id in value.split(',').filter(|id| valid_id(id)) {
                        layout.shown.insert(id.to_owned());
                    }
                }
                "width" => {
                    for entry in value.split(',') {
                        let Some((id, tenths)) = entry.split_once(':') else {
                            continue;
                        };
                        if !valid_id(id)
                            || tenths.is_empty()
                            || !tenths.bytes().all(|byte| byte.is_ascii_digit())
                        {
                            continue;
                        }
                        let Ok(tenths) = tenths.parse::<u32>() else {
                            continue;
                        };
                        layout.widths.insert(id.to_owned(), clamp_tenths(tenths));
                    }
                }
                _ => {}
            }
        }
        layout
    }

    /// Reads the older saved form of hidden columns: the ids joined with commas.
    pub fn from_hidden(text: &str) -> ColumnLayout {
        ColumnLayout {
            hidden: hidden_from_text(text)
                .into_iter()
                .filter(|id| valid_id(id))
                .collect(),
            ..ColumnLayout::default()
        }
    }
}
