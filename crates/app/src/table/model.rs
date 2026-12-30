//! The table's logic, with no drawing: the columns, the rows and their cells, the sort order, the
//! rows in view, the copied text and the row heights. The widget in `table.rs` draws it.
//!
//! Rows come in tree order: a row's children follow it with one more depth. A flat table has every
//! depth 0.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use mop_core::money::Money;
use mop_store::Density;

/// How a column's values are read and aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    Text,
    Number,
    Money,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub id: &'static str,
    pub label: String,
    pub kind: ColumnKind,
    pub width: f32,
}

/// What a cell sorts by. A missing value sorts last whichever way the column is sorted.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum SortKey {
    Text(String),
    Int(i128),
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// What is drawn, such as `31,500,000.00`.
    pub text: String,
    /// A muted part drawn before `text`, such as a run's unit count.
    pub lead: Option<String>,
    /// A muted part drawn after `text`, such as a sold-a-day count.
    pub note: Option<String>,
    /// What is copied, such as `31500000`. Empty for a missing value.
    pub plain: String,
    pub key: SortKey,
}

impl Cell {
    /// A missing value: drawn as a dash, copied as an empty field.
    pub fn missing() -> Cell {
        Cell {
            text: "—".to_owned(),
            lead: None,
            note: None,
            plain: String::new(),
            key: SortKey::Missing,
        }
    }

    /// Text, sorted ignoring case.
    pub fn text(text: impl Into<String>) -> Cell {
        let text: String = text.into();
        Cell {
            key: SortKey::Text(text.to_lowercase()),
            plain: text.clone(),
            text,
            lead: None,
            note: None,
        }
    }

    /// A whole number, drawn as `shown` and copied and sorted by `value`.
    pub fn int(value: i128, shown: impl Into<String>) -> Cell {
        Cell {
            text: shown.into(),
            lead: None,
            note: None,
            plain: value.to_string(),
            key: SortKey::Int(value),
        }
    }

    /// An amount of ISK, drawn grouped to 0.01 and copied exactly.
    pub fn money(amount: Money) -> Cell {
        Cell {
            text: amount.format_isk(),
            lead: None,
            note: None,
            plain: amount.to_plain(),
            key: SortKey::Int(i128::from(amount.ten_thousandths())),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: u64,
    pub depth: u32,
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Ascending,
    Descending,
}

/// The row indices in the order to show them. `None` keeps the given order.
///
/// Siblings are sorted under their parent, so children stay under it. The sort is stable.
pub fn sort_order(rows: &[Row], column: Option<usize>, direction: Direction) -> Vec<usize> {
    let Some(column) = column else {
        return (0..rows.len()).collect();
    };
    let (roots, children) = tree(rows);
    let mut order = Vec::with_capacity(rows.len());
    sorted_walk(&roots, &children, rows, column, direction, &mut order);
    order
}

/// The top-level rows, and for each row its children, both in the given order.
fn tree(rows: &[Row]) -> (Vec<usize>, Vec<Vec<usize>>) {
    let mut roots = Vec::new();
    let mut children = vec![Vec::new(); rows.len()];
    // The rows above the current one that can still be its parents, shallowest first.
    let mut open: Vec<usize> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        while open
            .last()
            .and_then(|&parent| rows.get(parent))
            .is_some_and(|parent| parent.depth >= row.depth)
        {
            open.pop();
        }
        match open.last().and_then(|&parent| children.get_mut(parent)) {
            Some(list) => list.push(index),
            None => roots.push(index),
        }
        open.push(index);
    }
    (roots, children)
}

fn sorted_walk(
    siblings: &[usize],
    children: &[Vec<usize>],
    rows: &[Row],
    column: usize,
    direction: Direction,
    out: &mut Vec<usize>,
) {
    let mut siblings = siblings.to_vec();
    siblings.sort_by(|&a, &b| order(key(rows, a, column), key(rows, b, column), direction));
    for index in siblings {
        out.push(index);
        if let Some(kids) = children.get(index) {
            sorted_walk(kids, children, rows, column, direction, out);
        }
    }
}

static MISSING: SortKey = SortKey::Missing;

fn key(rows: &[Row], index: usize, column: usize) -> &SortKey {
    rows.get(index)
        .and_then(|row| row.cells.get(column))
        .map_or(&MISSING, |cell| &cell.key)
}

/// Missing values go last in both directions; the rest compare by direction.
fn order(a: &SortKey, b: &SortKey, direction: Direction) -> Ordering {
    match (a, b) {
        (SortKey::Missing, SortKey::Missing) => Ordering::Equal,
        (SortKey::Missing, _) => Ordering::Greater,
        (_, SortKey::Missing) => Ordering::Less,
        _ => match direction {
            Direction::Ascending => a.cmp(b),
            Direction::Descending => b.cmp(a),
        },
    }
}

/// The shown rows of `order`, without the descendants of the collapsed rows.
pub fn visible(rows: &[Row], order: &[usize], collapsed: &BTreeSet<u64>) -> Vec<usize> {
    let mut shown = Vec::with_capacity(order.len());
    // The depth of the collapsed row whose descendants are being skipped.
    let mut hiding: Option<u32> = None;
    for &index in order {
        let Some(row) = rows.get(index) else {
            continue;
        };
        if hiding.is_some_and(|depth| row.depth > depth) {
            continue;
        }
        hiding = collapsed.contains(&row.key).then_some(row.depth);
        shown.push(index);
    }
    shown
}

/// Each cell's [`Cell::plain`] by row key and column.
pub fn cell_values(rows: &[Row]) -> BTreeMap<(u64, usize), String> {
    let mut values = BTreeMap::new();
    for row in rows {
        for (position, cell) in row.cells.iter().enumerate() {
            values.insert((row.key, position), cell.plain.clone());
        }
    }
    values
}

/// The cells of `rows` whose [`Cell::plain`] differs from `seen`. A cell of a row `seen` does not
/// know is not marked: a new row has no old value to differ from.
pub fn changed_cells(
    rows: &[Row],
    seen: &BTreeMap<(u64, usize), String>,
) -> BTreeSet<(u64, usize)> {
    let mut changed = BTreeSet::new();
    for row in rows {
        let known = seen
            .range((row.key, 0)..=(row.key, usize::MAX))
            .next()
            .is_some();
        if !known {
            continue;
        }
        for (position, cell) in row.cells.iter().enumerate() {
            if seen.get(&(row.key, position)) != Some(&cell.plain) {
                changed.insert((row.key, position));
            }
        }
    }
    changed
}

/// The row indices in the order that keeps the keys of `frozen`, followed by the keys `fresh` has
/// that `frozen` does not. A new key deeper than a root row has no place in a flat kept order, so
/// the whole order is `None` then.
pub fn frozen_order(rows: &[Row], fresh: &[usize], frozen: &[u64]) -> Option<Vec<usize>> {
    let mut by_key = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        by_key.insert(row.key, index);
    }
    let kept: BTreeSet<u64> = frozen.iter().copied().collect();
    let mut order = Vec::with_capacity(rows.len());
    for key in frozen {
        if let Some(&index) = by_key.get(key) {
            order.push(index);
        }
    }
    for &index in fresh {
        let Some(row) = rows.get(index) else {
            continue;
        };
        if kept.contains(&row.key) {
            continue;
        }
        if row.depth > 0 {
            return None;
        }
        order.push(index);
    }
    Some(order)
}

/// How many keys of `frozen` sit at another rank in `fresh`: the rows a kept order moved.
pub fn moved_rows(rows: &[Row], fresh: &[usize], frozen: &[u64]) -> usize {
    let ranks: BTreeMap<u64, usize> = fresh
        .iter()
        .enumerate()
        .filter_map(|(rank, &index)| rows.get(index).map(|row| (row.key, rank)))
        .collect();
    frozen
        .iter()
        .enumerate()
        .filter(|(rank, key)| ranks.get(*key).is_some_and(|fresh| fresh != rank))
        .count()
}

/// The rows that touch the view, one above and one below, and where they sit.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    /// The rows to lay out.
    pub rows: Range<usize>,
    /// The top of the first of them, from the top of the content.
    pub top: f32,
    /// The height of all the rows, so the scroll bar covers them.
    pub total: f32,
}

/// The span of the rows in view. The scroll position comes in points; row numbers are whole.
pub fn span(scroll_y: f32, view_height: f32, row_height: f32, count: usize) -> Span {
    if count == 0 || row_height <= 0.0 {
        return Span {
            rows: 0..0,
            top: 0.0,
            total: 0.0,
        };
    }
    let top_edge = scroll_y.max(0.0);
    let bottom_edge = top_edge + view_height.max(0.0);
    // Row tops sit at whole multiples of the row height, so a point position divides into rows.
    // Counted in f64, whole-point heights stay exact below 2^24 points, far beyond any list here.
    let row = f64::from(row_height);
    let first = row_index((f64::from(top_edge) / row).floor()).min(count);
    let last = row_index((f64::from(bottom_edge) / row).ceil()).min(count);
    // One row below the last one in view, and never past the last row.
    let end = (last + 1).min(count);
    // One row above the first one in view, and never before the first row.
    let start = (first.max(1) - 1).min(end);
    #[expect(
        clippy::cast_precision_loss,
        reason = "a row number stays far below 2^24, where f32 holds whole points exactly"
    )]
    let (start_f, count_f) = (start as f32, count as f32);
    Span {
        rows: start..end,
        top: start_f * row_height,
        total: count_f * row_height,
    }
}

/// A whole row number from a point position, for [`span`]. The position is already divided by the
/// row height and rounded, so the cast drops nothing.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is a whole row number from zero upwards, so the cast neither truncates nor loses a sign"
)]
fn row_index(value: f64) -> usize {
    value as usize
}

/// The rows in view; see [`span`].
pub fn row_range(scroll_y: f32, view_height: f32, row_height: f32, count: usize) -> Range<usize> {
    span(scroll_y, view_height, row_height, count).rows
}

/// The copied text: a header line of labels, one line per shown row, then the footer if any.
/// Fields are joined by tabs and lines by newlines, with no trailing newline. Tree rows are not
/// indented.
pub fn to_tsv(
    columns: &[Column],
    rows: &[Row],
    shown: &[usize],
    footer: Option<&[Cell]>,
) -> String {
    let order: Vec<usize> = (0..columns.len()).collect();
    to_tsv_ordered(columns, &order, rows, shown, footer)
}

/// The copied text with only the columns at `order`, in that order, and their cells in the same
/// positions of each row and the footer. See [`to_tsv`].
pub fn to_tsv_ordered(
    columns: &[Column],
    order: &[usize],
    rows: &[Row],
    shown: &[usize],
    footer: Option<&[Cell]>,
) -> String {
    let mut lines =
        vec![line(order.iter().filter_map(|&at| {
            columns.get(at).map(|column| column.label.as_str())
        }))];
    for &index in shown {
        if let Some(row) = rows.get(index) {
            lines.push(line(order.iter().filter_map(|&at| {
                row.cells.get(at).map(|cell| cell.plain.as_str())
            })));
        }
    }
    if let Some(cells) = footer {
        lines.push(line(
            order
                .iter()
                .filter_map(|&at| cells.get(at).map(|cell| cell.plain.as_str())),
        ));
    }
    lines.join("\n")
}

fn line<'a>(fields: impl Iterator<Item = &'a str>) -> String {
    fields.map(field).collect::<Vec<_>>().join("\t")
}

/// A field with its tabs and line breaks turned into spaces, so it stays in its cell.
fn field(text: &str) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\r') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// The height of one row, in points, at each density.
pub fn row_height(density: Density) -> f32 {
    match density {
        Density::Sparse => 28.0,
        Density::Normal => 24.0,
        Density::Dense => 20.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row with an item name and a plain number in the second column.
    fn row(key: u64, depth: u32, value: i128) -> Row {
        Row {
            key,
            depth,
            cells: vec![
                Cell::text(format!("row {key}")),
                Cell::int(value, value.to_string()),
            ],
        }
    }

    fn keys(rows: &[Row]) -> Vec<u64> {
        rows.iter().map(|row| row.key).collect()
    }

    #[test]
    fn a_cell_draws_its_lead_and_note_but_copy_and_sort_ignore_them() {
        let cell = Cell {
            lead: Some("140,000".to_owned()),
            note: Some("2m".to_owned()),
            ..Cell::int(13_975, "13,975.00")
        };
        let text = to_tsv(
            &[Column {
                id: "run",
                label: "Run".to_owned(),
                kind: ColumnKind::Number,
                width: 100.0,
            }],
            &[Row {
                key: 1,
                depth: 0,
                cells: vec![cell.clone()],
            }],
            &[0],
            None,
        );
        assert!(text.contains("13975"), "the exact value is copied");
        assert!(!text.contains("140,000"), "the lead is not copied");
        assert!(!text.contains("2m"), "the note is not copied");
        assert_eq!(cell.key, SortKey::Int(13_975));
        assert_eq!(cell.plain, "13975");
        assert_eq!(cell.lead.as_deref(), Some("140,000"));
        assert_eq!(cell.note.as_deref(), Some("2m"));
    }

    #[test]
    fn cell_values_keys_each_cell_by_its_row_and_column() {
        let rows = vec![row(1, 0, 10), row(2, 0, 20)];
        let values = cell_values(&rows);
        assert_eq!(values.get(&(1, 0)).map(String::as_str), Some("row 1"));
        assert_eq!(values.get(&(1, 1)).map(String::as_str), Some("10"));
        assert_eq!(values.get(&(2, 1)).map(String::as_str), Some("20"));
        assert_eq!(values.len(), 4);
    }

    #[test]
    fn changed_cells_marks_a_changed_value_but_not_a_new_row() {
        let before = vec![row(1, 0, 10), row(2, 0, 20)];
        let after = vec![row(1, 0, 10), row(2, 0, 30), row(3, 0, 40)];
        let changed = changed_cells(&after, &cell_values(&before));
        assert_eq!(changed, BTreeSet::from([(2, 1)]));
    }

    #[test]
    fn frozen_order_keeps_the_frozen_keys_and_appends_new_root_rows() {
        let rows = vec![row(1, 0, 10), row(2, 0, 20), row(3, 0, 30)];
        let fresh = vec![0, 1, 2];
        assert_eq!(
            frozen_order(&rows, &fresh, &keys(&rows)),
            Some(vec![0, 1, 2])
        );
        // A frozen order that is not the given one is kept as it is.
        assert_eq!(frozen_order(&rows, &fresh, &[2, 1, 3]), Some(vec![1, 0, 2]));

        let grown = vec![row(1, 0, 10), row(2, 0, 20), row(3, 0, 30), row(4, 0, 40)];
        assert_eq!(
            frozen_order(&grown, &[0, 1, 2, 3], &[1, 2, 3]),
            Some(vec![0, 1, 2, 3])
        );
    }

    #[test]
    fn frozen_order_gives_none_when_a_new_key_is_a_child() {
        let rows = vec![row(1, 0, 10), row(2, 0, 20), row(3, 0, 30), row(4, 1, 40)];
        assert_eq!(frozen_order(&rows, &[0, 1, 2, 3], &[1, 2, 3]), None);
    }

    #[test]
    fn span_past_the_end_and_above_the_top_keep_the_same_rows() {
        let past = span(1_100_000.0, 600.0, 22.0, 50_000);
        assert_eq!(past.rows, 49_999..50_000);
        assert_eq!(past.top, 1_099_978.0);
        assert_eq!(past.total, 1_100_000.0);
        assert_eq!(
            span(-5.0, 600.0, 22.0, 50_000),
            span(0.0, 600.0, 22.0, 50_000)
        );
        assert_eq!(span(2_200.0, 0.0, 22.0, 50_000).rows, 99..101);
    }

    #[test]
    fn moved_rows_counts_the_rows_that_changed_rank() {
        let rows = vec![row(1, 0, 10), row(2, 0, 20), row(3, 0, 30)];
        assert_eq!(moved_rows(&rows, &[1, 0, 2], &[1, 2, 3]), 2);
        assert_eq!(moved_rows(&rows, &[0, 1, 2], &[1, 2, 3]), 0);
        assert_eq!(moved_rows(&rows, &[1, 0, 2], &[2, 1, 3]), 0);
        // A row that has left the table is not a row that moved.
        assert_eq!(moved_rows(&rows, &[0, 1, 2], &[1, 2, 3, 9]), 0);
    }
}
