//! The Parts card: the plan as a tree, what is built and what is bought, and why.

use std::cell::Cell as Flag;
use std::collections::{BTreeMap, BTreeSet};

use egui::{
    Align, Color32, CornerRadius, Id, Label, Layout, Response, RichText, Sense, Stroke, StrokeKind,
    Ui, UiBuilder, WidgetInfo, WidgetType, vec2,
};
use mop_core::industry::{JobSplit, TypeId};
use mop_core::job_cost::JobCost;
use mop_core::money::Money;
use mop_store::{Density, InventionChoice};

use super::actions::{Action, Change};
use super::costs::InventionShown;
use super::data::{Figure, Game, PartRow, Shown, Why, count_text};
use super::page::{Look, shorten};
use crate::kit::cards::table_card;
use crate::kit::controls;
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, FooterButton, FooterClicks, Pair, ValueTone};
use crate::kit::marks::{self, Tone};
use crate::kit::notes::{self, DetailLine, DetailReceipt, ValueTone as NoteTone};
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row as TableRow};
use crate::theme::{Style, height, space, text};

/// The least width of the item column, in points.
const ITEM_WIDTH: f32 = 160.0;
/// The width of the make column, in points.
const MAKE_WIDTH: f32 = 70.0;
/// The width of the reason column, in points.
const REASON_WIDTH: f32 = 110.0;
/// The width of the need column, in points.
const NEED_WIDTH: f32 = 80.0;
/// The height of the table card's footer: its line and its row.
const FOOTER_HEIGHT: f32 = height::CARD_FOOTER + 1.0;
/// Side padding of a tag, in points, as `kit::marks` draws it.
const TAG_PAD: f32 = 7.0;
/// The corner radius of a tag, in points, as `kit::marks` draws it.
const TAG_RADIUS: u8 = 9;

/// What Need counts, in both tables.
pub(super) const NEED_MEANING: &str =
    "How many items the plan takes in total, including any already owned.";
/// What Need counts in the Parts tree.
const PART_NEED_MEANING: &str = "How many items the part above takes, including any already owned. On a top row, the plan's total.";
/// What the Make column says.
const MAKE_MEANING: &str = "Whether to build this part or buy it. Click to switch, if it can be built. Right-click for the menu.";
/// What the Reason column says.
const REASON_MEANING: &str =
    "The cheaper one wins, job fees and spare units included, unless it was set by hand.";
/// What the Make and Reason hovers say about the product row.
const PRODUCT_MEANING: &str =
    "Build cost against the market price of this plan's product. The product always builds.";
/// The same, when whole runs leave spare units.
const PRODUCT_SPARE_MEANING: &str = "Build cost against the market price of this plan's product. Spare units from whole runs are counted.";

/// What the Parts card draws with.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    look: Look,
    shown: &'a Shown,
    game: &'a Game,
}

/// One owned line of a hover receipt.
struct HoverLine {
    label: String,
    value: String,
    tone: NoteTone,
    indent: bool,
}

/// One owned detailed receipt.
struct Receipt {
    title: String,
    subtitle: &'static str,
    lines: Vec<HoverLine>,
    total_label: String,
    total_value: String,
    total_tone: NoteTone,
    source: String,
}

impl Receipt {
    fn show(self, ui: &mut Ui, style: &Style, meaning: &str) {
        let lines: Vec<DetailLine<'_>> = self
            .lines
            .iter()
            .map(|line| DetailLine {
                label: line.label.as_str(),
                value: line.value.as_str(),
                tone: line.tone,
                indent: line.indent,
            })
            .collect();
        let total = DetailLine {
            label: self.total_label.as_str(),
            value: self.total_value.as_str(),
            tone: self.total_tone,
            indent: false,
        };
        notes::explained_receipt(
            ui,
            style,
            meaning,
            &DetailReceipt {
                title: self.title.as_str(),
                subtitle: Some(self.subtitle),
                lines: &lines,
                total,
                source: self.source.as_str(),
            },
        );
    }
}

/// Draws the Parts card with `left` in its header: the title, or the tabs of a narrow page.
#[expect(
    clippy::too_many_arguments,
    reason = "the page's look, its data, whether a reset can be undone, the filter and what is asked for"
)]
pub(crate) fn card(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    game: &Game,
    undo: bool,
    filter: &mut usize,
    left: impl FnOnce(&mut Ui),
    asked: &mut Vec<Action>,
) {
    let style = look.style;
    let initial = (*filter).min(2);
    let active = Flag::new(initial);
    // The tabs count types: one type can stand in several places of the tree.
    let listed = once_each(&shown.parts);
    let all = listed.len();
    let built = listed.iter().filter(|row| row.built).count();
    let by_you = listed.iter().filter(|row| row.by_you).count();
    ui.push_id(("build parts card", shown.id), |ui| {
        table_card(
            ui,
            &style,
            left,
            |ui| {
                let segments = [("All", all), ("Build", built), ("Set by you", by_you)];
                if let Some(index) = controls::segments(ui, &style, &segments, active.get()) {
                    active.set(index);
                }
            },
            |ui| {
                table_and_footer(ui, look, shown, game, undo, active.get(), asked);
            },
        );
    });
    *filter = active.get();
}

/// The id of the card's table for one plan.
pub(super) fn table_id(plan: i64) -> Id {
    Id::new(("build parts", plan))
}

/// Draws the Parts table and its footer.
fn table_and_footer(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    game: &Game,
    undo: bool,
    filter: usize,
    asked: &mut Vec<Action>,
) {
    let style = look.style;
    let columns = columns();
    let first_product = shown.parts.iter().position(|row| row.product);
    let folded: BTreeSet<u64> = shown
        .parts
        .iter()
        .enumerate()
        .filter(|(index, _)| has_children(&shown.parts, *index) && Some(*index) != first_product)
        .map(|(_, row)| row.key)
        .collect();
    let mut table_rows: Vec<TableRow> = Vec::new();
    let mut by_key: BTreeMap<u64, &PartRow> = BTreeMap::new();
    // The tree shows every place; a filtered list shows each type once, with the plan's whole need.
    let rows: Vec<&PartRow> = match filter {
        1 => once_each(&shown.parts)
            .into_iter()
            .filter(|row| row.built)
            .collect(),
        2 => once_each(&shown.parts)
            .into_iter()
            .filter(|row| row.by_you)
            .collect(),
        _ => shown.parts.iter().collect(),
    };
    for row in rows {
        by_key.insert(row.key, row);
        let (depth, need) = if filter == 0 {
            (row.depth, row.share)
        } else {
            (0, row.need)
        };
        table_rows.push(TableRow {
            key: row.key,
            depth,
            cells: cells(row, need),
        });
    }
    // The folds stay through a refresh; the table starts with the first product open and every
    // other row with children folded, in the order the tree gives.
    let table_id = table_id(shown.id);
    // Whether the footer took two rows in the last frame; it is only known once drawn.
    let two_rows_id = Id::new("build parts footer two rows");
    let two_rows = ui
        .data(|data| data.get_temp::<bool>(two_rows_id))
        .unwrap_or(false);
    let footer_height = FOOTER_HEIGHT + if two_rows { height::CARD_FOOTER } else { 0.0 };
    let table_height = (ui.available_height() - footer_height).max(0.0);
    let (table_rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
    let table_rect = table_rect.shrink2(vec2(space::S, 0.0));
    let ctx = Ctx {
        look: *look,
        shown,
        game,
    };
    let mut clicked: Option<TypeId> = None;
    let mut table_clicked: Option<u64> = None;
    {
        let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            let Some(row) = by_key.get(&key).copied() else {
                return false;
            };
            let need = if filter == 0 { row.share } else { row.need };
            draw_cell(ui, &ctx, row, need, column, &mut clicked, asked)
        };
        let table = Table::new(table_id, &columns).fill().start(folded, None);
        let table = if filter == 0 {
            table
        } else {
            table.no_arrows()
        };
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(table_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                let response =
                    table.show_with(ui, &style, Density::Sparse, &table_rows, None, &mut draw);
                table_clicked = response.clicked;
            },
        );
    }
    let meanings = [
        ("make", MAKE_MEANING),
        ("reason", REASON_MEANING),
        ("need", PART_NEED_MEANING),
    ];
    header_meanings(ui, &style, table_id, &columns, &meanings);
    if clicked.is_none()
        && let Some(key) = table_clicked
        && let Some(row) = by_key.get(&key)
    {
        clicked = Some(row.type_id);
    }
    if let Some(type_id) = clicked {
        asked.push(Action::Item(type_id));
    }
    let clicks = footer(ui, look, shown, undo, asked);
    if clicks.two_rows != two_rows {
        ui.data_mut(|data| data.insert_temp(two_rows_id, clicks.two_rows));
        ui.ctx().request_repaint();
    }
}

/// Says what a column means while the pointer rests on its header. The table draws its own headers,
/// so each one's response is read back by the id the table gave it, its column id. Replace this
/// when the shared column descriptions move the hover into the table.
pub(super) fn header_meanings(
    ui: &Ui,
    style: &Style,
    table: Id,
    columns: &[Column],
    meanings: &[(&str, &str)],
) {
    for column in columns {
        let Some((_, meaning)) = meanings.iter().find(|(id, _)| *id == column.id) else {
            continue;
        };
        if let Some(response) = ui.ctx().read_response(table.with(("head", column.id))) {
            response.on_hover_ui(|ui| notes::explanation(ui, style, meaning, None));
        }
    }
}

/// The first row of each type, in tree order.
fn once_each(parts: &[PartRow]) -> Vec<&PartRow> {
    let mut listed = BTreeSet::new();
    parts
        .iter()
        .filter(|row| listed.insert(row.type_id))
        .collect()
}

/// Whether a part row has children in the tree order.
fn has_children(parts: &[PartRow], index: usize) -> bool {
    match (parts.get(index), parts.get(index + 1)) {
        (Some(row), Some(next)) => next.depth > row.depth,
        _ => false,
    }
}

/// The Parts table columns.
fn columns() -> Vec<Column> {
    vec![
        column("item", "Item", ColumnKind::Text, ITEM_WIDTH),
        column("make", "Make", ColumnKind::Text, MAKE_WIDTH),
        column("reason", "Reason", ColumnKind::Text, REASON_WIDTH),
        column("need", "Need", ColumnKind::Number, NEED_WIDTH),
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

fn cells(row: &PartRow, need: u64) -> Vec<Cell> {
    vec![
        Cell::text(row.name.as_str()),
        Cell::text(make_word(row.built)),
        Cell::text(reason_text(&row.why)),
        Cell::int(i128::from(need), count_text(need)),
    ]
}

/// The Make word of a row: `Build` or `Buy`.
fn make_word(built: bool) -> &'static str {
    if built { "Build" } else { "Buy" }
}

/// The Reason column's words.
fn reason_text(why: &Why) -> String {
    match why {
        Why::Product => "Product".to_owned(),
        Why::Cheaper(0) => "<1% cheaper".to_owned(),
        Why::Cheaper(percent) => format!("{percent}% cheaper"),
        Why::ByYou => "Set by you".to_owned(),
        Why::Dearer(0) => "<1% dearer".to_owned(),
        Why::Dearer(percent) => format!("{percent}% dearer"),
        Why::Word(words) => words.clone(),
    }
}

/// The jobs of a run split: `2 × 10 runs + 1 × 3 runs`, with zero parts left out.
fn jobs_text(jobs: &JobSplit) -> String {
    let mut parts = Vec::new();
    if jobs.full_jobs != 0 {
        parts.push(job_part(jobs.full_jobs, jobs.runs_per_full_job));
    }
    if jobs.last_job_runs != 0 {
        parts.push(job_part(1, jobs.last_job_runs));
    }
    parts.join(" + ")
}

fn job_part(jobs: u64, runs: u64) -> String {
    let run = if runs == 1 { "run" } else { "runs" };
    format!("{} × {} {run}", count_text(jobs), count_text(runs))
}

/// The copies and runs of one invented copy: `2 × 10 runs`.
fn copies_text(copies: u64, runs: u64) -> String {
    let run = if runs == 1 { "run" } else { "runs" };
    format!("{} × {} {run}", count_text(copies), count_text(runs))
}

/// Draws one cell of a row. Returns whether it drew the cell.
fn draw_cell(
    ui: &mut Ui,
    ctx: &Ctx<'_>,
    row: &PartRow,
    need: u64,
    column: &'static str,
    clicked: &mut Option<TypeId>,
    asked: &mut Vec<Action>,
) -> bool {
    let look = ctx.look;
    let style = look.style;
    let cell_id = Id::new(("build parts cell", row.key, column));
    match column {
        "item" => {
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                *clicked = Some(row.type_id);
            }
            cell_menu(&response, ctx, row, asked);
            item_name(ui, &style, row.type_id, &row.name);
            true
        }
        "make" => {
            if row.built {
                build_tag(ui, &style);
            } else {
                marks::tag(ui, &style, "Buy", Tone::Plain);
            }
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                if row.can_switch {
                    asked.push(Action::Plan(Change::Make(row.type_id, !row.built)));
                } else {
                    *clicked = Some(row.type_id);
                }
            }
            let response = if row.can_switch {
                response.on_hover_cursor(egui::CursorIcon::PointingHand)
            } else {
                response
            };
            let response = response.on_hover_ui(|ui| make_hover(ui, ctx, row, MAKE_MEANING));
            cell_menu(&response, ctx, row, asked);
            true
        }
        "reason" => {
            let color = match row.why {
                Why::ByYou => style.text,
                Why::Dearer(_) => style.stale,
                Why::Product | Why::Cheaper(_) | Why::Word(_) => style.mute,
            };
            draw_text(ui, &reason_text(&row.why), color);
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                *clicked = Some(row.type_id);
            }
            let response = response.on_hover_ui(|ui| make_hover(ui, ctx, row, REASON_MEANING));
            cell_menu(&response, ctx, row, asked);
            true
        }
        "need" => {
            draw_text(ui, &count_text(need), style.text);
            let response = ui.interact(ui.max_rect(), cell_id, Sense::click());
            if response.clicked() {
                *clicked = Some(row.type_id);
            }
            let response = response
                .on_hover_ui(|ui| need_receipt(row, look).show(ui, &style, PART_NEED_MEANING));
            cell_menu(&response, ctx, row, asked);
            true
        }
        _ => false,
    }
}

/// Draws an item's picture and its name, cut with an ellipsis where the column ends. The whole name
/// shows on hover then.
pub(super) fn item_name(ui: &mut Ui, style: &Style, type_id: TypeId, name: &str) {
    crate::table::cell_icon(ui, height::ROW_ROOMY, type_id);
    let words = RichText::new(name)
        .font(text::BODY.font())
        .color(style.text);
    ui.add(Label::new(words).selectable(false).truncate());
}

fn draw_text(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(Label::new(RichText::new(text).font(text::BODY.font()).color(color)).selectable(false));
}

/// The Build tag, with the same outline and size as `kit::marks::tag` but in the text colour.
fn build_tag(ui: &mut Ui, style: &Style) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap("Build".to_owned(), text::SMALL.font(), style.text);
    let size = vec2(galley.size().x + 2.0 * TAG_PAD, height::TAG);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(TAG_RADIUS),
        Color32::TRANSPARENT,
        Stroke::new(1.0, style.tick),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, style.text);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), "Build"));
    response
}

/// Whether a row has the Make receipt: a part with a recipe and something known about its ways.
fn has_make_receipt(row: &PartRow) -> bool {
    row.ways.build.is_some() || row.ways.buy.is_some() || row.ways.note.is_some()
}

/// The hover of a Make or Reason cell: what the column means, then the two ways when they are known.
/// The product row says what its build cost is set against instead.
fn make_hover(ui: &mut Ui, ctx: &Ctx<'_>, row: &PartRow, meaning: &str) {
    let style = ctx.look.style;
    let meaning = match (row.product, row.ways.spare > 0) {
        (false, _) => meaning,
        (true, false) => PRODUCT_MEANING,
        (true, true) => PRODUCT_SPARE_MEANING,
    };
    if has_make_receipt(row) {
        make_receipt(row, ctx.shown, ctx.look).show(ui, &style, meaning);
    } else {
        notes::explanation(ui, &style, meaning, None);
    }
}

/// The right-click menu of a row, attached to a cell response.
fn cell_menu(response: &Response, ctx: &Ctx<'_>, row: &PartRow, asked: &mut Vec<Action>) {
    if !has_menu(row) {
        return;
    }
    let game = ctx.game;
    response.context_menu(|ui| row_menu(ui, row, game, asked));
}

/// Whether a row has anything in its right-click menu.
fn has_menu(row: &PartRow) -> bool {
    row.can_switch || row.me.is_some() || row.invention.is_some()
}

/// One row's right-click menu: its Make switch, Blueprint ME and invention.
fn row_menu(ui: &mut Ui, row: &PartRow, game: &Game, asked: &mut Vec<Action>) {
    if row.can_switch {
        let label = if row.built {
            "Buy instead"
        } else {
            "Build instead"
        };
        if ui.button(label).clicked() {
            asked.push(Action::Plan(Change::Make(row.type_id, !row.built)));
            ui.close();
        }
    }
    if let Some(current) = row.me {
        ui.menu_button("Blueprint ME", |ui| {
            for me in 0..=10_u8 {
                if ui.selectable_label(me == current, me.to_string()).clicked() {
                    asked.push(Action::Plan(Change::Me(row.type_id, me)));
                    ui.close();
                }
            }
        });
    }
    if let Some(invention) = &row.invention {
        let choice = invention.choice;
        let mut invent = choice.invent;
        if ui.checkbox(&mut invent, "Invent").changed() {
            let decryptor = if invent { choice.decryptor } else { None };
            asked.push(Action::Plan(Change::Invention(
                row.type_id,
                InventionChoice { invent, decryptor },
            )));
            ui.close();
        }
        if choice.invent {
            ui.menu_button("Decryptor", |ui| {
                if ui
                    .selectable_label(choice.decryptor.is_none(), "None")
                    .clicked()
                {
                    asked.push(Action::Plan(Change::Invention(
                        row.type_id,
                        InventionChoice {
                            invent: true,
                            decryptor: None,
                        },
                    )));
                    ui.close();
                }
                for (id, name) in &game.decryptors {
                    if ui
                        .selectable_label(choice.decryptor == Some(*id), name)
                        .clicked()
                    {
                        asked.push(Action::Plan(Change::Invention(
                            row.type_id,
                            InventionChoice {
                                invent: true,
                                decryptor: Some(*id),
                            },
                        )));
                        ui.close();
                    }
                }
            });
        }
    }
}

fn push_line(lines: &mut Vec<HoverLine>, label: impl Into<String>, value: impl Into<String>) {
    lines.push(HoverLine {
        label: label.into(),
        value: value.into(),
        tone: NoteTone::Plain,
        indent: false,
    });
}

fn push_toned(
    lines: &mut Vec<HoverLine>,
    label: impl Into<String>,
    value: impl Into<String>,
    tone: NoteTone,
    indent: bool,
) {
    lines.push(HoverLine {
        label: label.into(),
        value: value.into(),
        tone,
        indent,
    });
}

/// The Make hover of a row: its two ways, what it saves and the price source.
fn make_receipt(row: &PartRow, shown: &Shown, look: Look) -> Receipt {
    let sep = look.sep;
    let ways = &row.ways;
    let mut lines = Vec::new();
    if let Some(materials) = ways.materials {
        push_line(&mut lines, "Materials/unit", fmt::isk(materials, sep));
    }
    if let Some(job) = ways.job {
        push_line(&mut lines, "Job cost/unit", fmt::isk(job, sep));
    }
    if let Some(invention) = ways.invention {
        push_line(&mut lines, "Invention/unit", fmt::isk(invention, sep));
    }
    append_spare(&mut lines, ways.spare, ways.spare_value, sep);
    if let Some(build) = ways.build {
        let label = if row.product { "Build/unit" } else { "Build" };
        push_line(&mut lines, label, fmt::isk(build, sep));
    }
    if let Some(buy) = ways.buy {
        push_line(
            &mut lines,
            super::rule_name(shown.price_rule),
            fmt::isk(buy, sep),
        );
    }
    if let (Some(build), Some(buy)) = (ways.build, ways.buy) {
        let (builds, value) = saving(build, buy, sep);
        let label = if builds {
            "Build saves/unit"
        } else {
            "Buying saves/unit"
        };
        push_toned(&mut lines, label, value, NoteTone::Good, false);
    }
    if let Some(note) = &ways.note {
        push_toned(
            &mut lines,
            super::stock::sentence(note),
            String::new(),
            NoteTone::Stale,
            false,
        );
    }
    if row.needs_reactions {
        push_toned(
            &mut lines,
            "Reactions facility",
            "Not set",
            NoteTone::Stale,
            false,
        );
    } else if row.can_switch {
        let switch = if row.built {
            "Buy instead"
        } else {
            "Build instead"
        };
        push_toned(&mut lines, "Click", switch, NoteTone::Mute, true);
    } else if row.product {
        push_toned(
            &mut lines,
            "Plan product",
            "Always Build",
            NoteTone::Mute,
            true,
        );
    }
    append_invention(&mut lines, row, look);
    let (total_label, total_value, total_tone) = make_total(row, sep);
    Receipt {
        title: row.name.clone(),
        subtitle: "Make",
        lines,
        total_label,
        total_value,
        total_tone,
        source: price_source(shown, look),
    }
}

/// The Make hover's total: the saving of the cheaper way, or the one known price.
fn make_total(row: &PartRow, sep: Separators) -> (String, String, NoteTone) {
    if let (Some(build), Some(buy)) = (row.ways.build_total, row.ways.buy_total) {
        let (builds, value) = saving(build, buy, sep);
        let label = if builds {
            "Build saves"
        } else {
            "Buying saves"
        };
        return (label.to_owned(), value, NoteTone::Good);
    }
    match (row.ways.build, row.ways.buy) {
        (Some(build), Some(buy)) => {
            let (builds, value) = saving(build, buy, sep);
            let label = if builds {
                "Build saves/unit"
            } else {
                "Buying saves/unit"
            };
            (label.to_owned(), value, NoteTone::Good)
        }
        (Some(build), None) => (
            "Build/unit".to_owned(),
            fmt::isk(build, sep),
            NoteTone::Plain,
        ),
        (None, Some(buy)) => ("Buy/unit".to_owned(), fmt::isk(buy, sep), NoteTone::Plain),
        (None, None) => (
            format!("{}/unit", make_word(row.built)),
            fmt::MISSING.to_owned(),
            NoteTone::Plain,
        ),
    }
}

/// The cheaper way and its saving: true when building is the cheaper one.
/// The saving is the gap between the two, or the missing-value text when the gap does not fit.
fn saving(build: Money, buy: Money, sep: Separators) -> (bool, String) {
    let builds = build <= buy;
    let (dearer, cheaper) = if builds { (buy, build) } else { (build, buy) };
    let value = dearer
        .checked_sub(cheaper)
        .map_or_else(|| fmt::MISSING.to_owned(), |diff| fmt::isk(diff, sep));
    (builds, value)
}

/// The spare units of a row, with their value, or a stale line when no price is known.
fn append_spare(lines: &mut Vec<HoverLine>, spare: u64, value: Option<Money>, sep: Separators) {
    if spare == 0 {
        return;
    }
    push_line(lines, "Spare", count_text(spare));
    match value {
        Some(value) => push_line(lines, "Spare value", fmt::isk(value, sep)),
        None => push_toned(
            lines,
            "Spare: no price",
            String::new(),
            NoteTone::Stale,
            false,
        ),
    }
}

/// The age of the newest price used by the buy list, for the Make hover's source.
fn price_source(shown: &Shown, look: Look) -> String {
    let newest = shown.buy.iter().filter_map(|row| row.live_at).max();
    match newest {
        Some(at) => format!(
            "{}, {}",
            super::rule_name(shown.price_rule),
            crate::stockpiles::ago(look.now, at)
        ),
        None => "Prices not loaded".to_owned(),
    }
}

/// The Need hover of a row: what it needs, what is owned, built and spare.
fn need_receipt(row: &PartRow, look: Look) -> Receipt {
    let mut lines = Vec::new();
    let total = total_label(row.share, row.need, row.split.len());
    push_line(&mut lines, total, count_text(row.need));
    append_split(&mut lines, &row.split);
    if row.own > 0 {
        push_line(&mut lines, "Own", count_text(row.own));
    }
    if row.running > 0 {
        push_toned(
            &mut lines,
            "Running jobs",
            count_text(row.running),
            NoteTone::Plain,
            true,
        );
    }
    if let Some(me) = row.me {
        push_line(&mut lines, "Blueprint", format!("ME {me}"));
    }
    if row.built {
        push_line(&mut lines, "Runs", count_text(row.runs));
        if let Some(jobs) = &row.jobs {
            let text = jobs_text(jobs);
            if !text.is_empty() {
                push_line(&mut lines, "Jobs", text);
            }
        }
    }
    append_spare(&mut lines, row.spare, row.spare_value, look.sep);
    if let Some(cost) = &row.job_cost {
        append_job_cost(&mut lines, cost, look.sep);
    }
    append_invention(&mut lines, row, look);
    let total_label = if row.built { "To build" } else { "To buy" }.to_owned();
    Receipt {
        title: row.name.clone(),
        subtitle: "Need",
        lines,
        total_label,
        total_value: count_text(row.left),
        total_tone: NoteTone::Plain,
        source: format!("{}, {}", make_word(row.built), reason_text(&row.why)),
    }
}

/// What the Need hover calls the plan's need. A row that shows only some of it, or a type with
/// several takers, says it is the whole.
fn total_label(share: u64, need: u64, takers: usize) -> &'static str {
    if share == need && takers == 0 {
        "Need"
    } else {
        "Whole plan"
    }
}

/// The most takers of a shared type a hover names.
const NAMED_TAKERS: usize = 8;

/// Who takes the need of a type that several parts use, most first.
fn append_split(lines: &mut Vec<HoverLine>, split: &[(String, u64)]) {
    for (name, units) in split.iter().take(NAMED_TAKERS) {
        push_toned(
            lines,
            name.as_str(),
            count_text(*units),
            NoteTone::Mute,
            true,
        );
    }
    let rest = split.iter().skip(NAMED_TAKERS);
    let more = rest.len();
    if more > 0 {
        // The parts of a need add up to it, so the sum stays in range.
        let units = rest.fold(0_u64, |sum, (_, units)| sum.saturating_add(*units));
        push_toned(
            lines,
            format!("{more} more"),
            count_text(units),
            NoteTone::Mute,
            true,
        );
    }
}

/// The cost of a row's jobs, then what EVE makes it up from.
fn append_job_cost(lines: &mut Vec<HoverLine>, cost: &JobCost, sep: Separators) {
    push_line(lines, "Job cost", fmt::isk(cost.total, sep));
    let bonus = if cost.structure_bonus == Money::ZERO {
        fmt::isk(Money::ZERO, sep)
    } else {
        format!("−{}", fmt::isk(cost.structure_bonus, sep))
    };
    for (label, value) in [
        ("Item value", fmt::isk(cost.item_value, sep)),
        ("System cost", fmt::isk(cost.system_cost, sep)),
        ("Structure bonus", bonus),
        ("Facility tax", fmt::isk(cost.facility_tax, sep)),
        ("SCC surcharge", fmt::isk(cost.scc, sep)),
    ] {
        push_toned(lines, label, value, NoteTone::Mute, true);
    }
}

/// The invention lines both hovers show for a T2 part.
fn append_invention(lines: &mut Vec<HoverLine>, row: &PartRow, look: Look) {
    let Some(invention) = &row.invention else {
        return;
    };
    match &invention.shown {
        InventionShown::Not => push_line(lines, "Invention", "Not needed"),
        InventionShown::Unavailable(text) => {
            push_toned(lines, text.clone(), String::new(), NoteTone::Stale, false);
        }
        InventionShown::Counted {
            numbers,
            fee,
            fee_note,
            ..
        } => {
            let decryptor = invention
                .decryptor
                .clone()
                .unwrap_or_else(|| "None".to_owned());
            push_line(lines, "Decryptor", decryptor);
            push_line(
                lines,
                "Chance",
                format!("{}%", numbers.chance.percent_string()),
            );
            push_line(
                lines,
                "Copies",
                copies_text(numbers.need.copies, u64::from(numbers.copy.runs)),
            );
            push_line(lines, "Attempts", count_text(numbers.need.attempts));
            push_line(lines, "Fee/attempt", fmt::isk(*fee, look.sep));
            push_line(
                lines,
                "Cost/copy",
                fmt::isk(numbers.need.cost_per_copy, look.sep),
            );
            push_line(lines, "Cost used", fmt::isk(numbers.need.carried, look.sep));
            if numbers.need.spare_runs > 0 {
                push_line(lines, "Runs left", count_text(numbers.need.spare_runs));
            }
            if let Some(note) = fee_note {
                push_toned(lines, note.clone(), String::new(), NoteTone::Stale, false);
            }
        }
    }
}

/// Draws the footer pairs and Reset choices button.
fn footer(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    undo: bool,
    asked: &mut Vec<Action>,
) -> FooterClicks {
    let style = &look.style;
    let sep = look.sep;
    let job_text = figure_text(&shown.job_cost, sep);
    let job_tone = figure_tone(&shown.job_cost);
    let job_hover = figure_hover(&shown.job_cost);
    let invention = shown.invention_fees.as_ref().map(|figure| {
        let text = figure_text(figure, sep);
        let tone = figure_tone(figure);
        let mut hover = "Job fees. Datacores are in the buy list.".to_owned();
        if !figure.missing.is_empty() {
            hover.push('\n');
            hover.push_str(&shorten(&figure.missing).join("\n"));
        }
        (text, tone, hover)
    });
    let mut pairs = vec![Pair {
        label: "Job cost",
        value: &job_text,
        tone: job_tone,
    }];
    let mut hovers: Vec<Option<&str>> = vec![job_hover.as_deref()];
    if let Some((text, tone, hover)) = &invention {
        pairs.push(Pair {
            label: "Invention",
            value: text,
            tone: *tone,
        });
        hovers.push(Some(hover.as_str()));
    }
    let plain = if undo {
        FooterButton {
            label: "Undo reset",
            kind: crate::kit::ButtonKind::Plain,
            enabled: true,
            hover: Some("Brings back the choices the reset replaced."),
        }
    } else {
        FooterButton {
            label: "Reset choices",
            kind: crate::kit::ButtonKind::Plain,
            enabled: shown.can_reset,
            hover: Some("Takes the cheaper way for every part."),
        }
    };
    let clicks = frame::footer_actions(ui, style, &pairs, &hovers, Some(plain), None);
    if clicks.plain && undo {
        asked.push(Action::UndoReset);
    } else if clicks.plain && shown.can_reset {
        asked.push(Action::Plan(Change::Reset));
    }
    clicks
}

fn figure_text(figure: &Figure, sep: Separators) -> String {
    figure
        .value
        .map_or_else(|| fmt::MISSING.to_owned(), |value| fmt::short(value, sep))
}

fn figure_tone(figure: &Figure) -> ValueTone {
    if figure.missing.is_empty() {
        ValueTone::Plain
    } else {
        ValueTone::Stale
    }
}

fn figure_hover(figure: &Figure) -> Option<String> {
    (!figure.missing.is_empty()).then(|| shorten(&figure.missing).join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meaning_is_short_and_does_not_repeat_its_label() {
        for (label, meaning) in [
            ("need", NEED_MEANING),
            ("need", PART_NEED_MEANING),
            ("stage", crate::build::page::STAGE_MEANING),
            ("make", MAKE_MEANING),
            ("reason", REASON_MEANING),
        ]
        .into_iter()
        .chain(
            crate::build::page::STAGE_CHOICES
                .iter()
                .map(|(label, _, meaning)| (*label, *meaning)),
        ) {
            let words: Vec<String> = meaning
                .split_whitespace()
                .map(|word| word.trim_matches(['.', ',']).to_lowercase())
                .collect();
            assert!(words.len() <= 25, "{label}: {} words", words.len());
            let label = label.to_lowercase();
            assert!(!words.contains(&label), "{label}");
        }
    }

    #[test]
    fn the_reason_words_read_as_they_are_shown() {
        assert_eq!(reason_text(&Why::Product), "Product");
        assert_eq!(reason_text(&Why::Cheaper(0)), "<1% cheaper");
        assert_eq!(reason_text(&Why::Cheaper(23)), "23% cheaper");
        assert_eq!(reason_text(&Why::ByYou), "Set by you");
        assert_eq!(
            reason_text(&Why::Word("No job cost".to_owned())),
            "No job cost"
        );
    }

    #[test]
    fn the_job_split_reads_full_jobs_and_the_last_job() {
        assert_eq!(
            jobs_text(&JobSplit {
                full_jobs: 2,
                runs_per_full_job: 10,
                last_job_runs: 3,
            }),
            "2 × 10 runs + 1 × 3 runs"
        );
        assert_eq!(
            jobs_text(&JobSplit {
                full_jobs: 0,
                runs_per_full_job: 10,
                last_job_runs: 1,
            }),
            "1 × 1 run"
        );
        assert_eq!(
            jobs_text(&JobSplit {
                full_jobs: 2,
                runs_per_full_job: 10,
                last_job_runs: 0,
            }),
            "2 × 10 runs"
        );
        assert_eq!(
            jobs_text(&JobSplit {
                full_jobs: 2,
                runs_per_full_job: 1,
                last_job_runs: 0,
            }),
            "2 × 1 run"
        );
        assert_eq!(
            jobs_text(&JobSplit {
                full_jobs: 0,
                runs_per_full_job: 10,
                last_job_runs: 0,
            }),
            ""
        );
    }

    #[test]
    fn a_row_with_part_of_the_need_names_the_whole() {
        assert_eq!(total_label(1_000, 1_000, 0), "Need");
        // One type takes it, from two places: 555 here of 1,000.
        assert_eq!(total_label(555, 1_000, 0), "Whole plan");
        assert_eq!(total_label(1_000, 1_000, 2), "Whole plan");
    }

    #[test]
    fn copies_keep_their_singular_run() {
        assert_eq!(copies_text(2, 10), "2 × 10 runs");
        assert_eq!(copies_text(1, 1), "1 × 1 run");
    }

    #[test]
    fn the_job_cost_is_followed_by_what_it_is_made_of() {
        let isk = |amount: i64| Money::from_ten_thousandths(amount * 10_000);
        let cost = JobCost {
            item_value: isk(1_000_000),
            system_cost: isk(50_000),
            structure_bonus: isk(2_000),
            facility_tax: isk(10_000),
            scc: isk(40_000),
            total: isk(98_000),
        };
        let mut lines = Vec::new();
        append_job_cost(&mut lines, &cost, Separators::CommaDot);
        let read: Vec<(&str, &str, bool)> = lines
            .iter()
            .map(|line| (line.label.as_str(), line.value.as_str(), line.indent))
            .collect();
        assert_eq!(
            read,
            [
                ("Job cost", "98,000.00", false),
                ("Item value", "1,000,000.00", true),
                ("System cost", "50,000.00", true),
                ("Structure bonus", "−2,000.00", true),
                ("Facility tax", "10,000.00", true),
                ("SCC surcharge", "40,000.00", true),
            ]
        );
    }
}
