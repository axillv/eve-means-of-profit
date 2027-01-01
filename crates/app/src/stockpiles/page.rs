//! The Stockpiles page: the groups list, the setup card, the contents table and its footer.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::cell::Cell as Flag;
use std::collections::{BTreeMap, BTreeSet};

use egui::{
    Align, CornerRadius, Id, Label, Layout, RichText, ScrollArea, Sense, Ui, UiBuilder, vec2,
};
use mop_core::money::Money;
use mop_core::reserve::ShortMode;
use mop_core::stockpile::Source;
use mop_store::Density;

use crate::Shared;
use crate::build::inputs::rule_name;
use crate::build::state::push_error;
use crate::characters;
use crate::kit::cards::{Setup, setup_card_line, table_card};
use crate::kit::controls;
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, FooterButton, FooterClicks, Header, Pair, ValueTone as FrameTone};
use crate::kit::marks::{self, State as MarkState, Tone};
use crate::kit::notes::{self, DetailLine, DetailReceipt, ValueTone as NoteTone};
use crate::kit::numbers;
use crate::session::lock_said;
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Direction, Row as TableRow, SortKey};
use crate::theme::{Style, height, space, text};

use super::StockpilesPage;
use super::build_short;
use super::data::{Contents, Group, ListRow, MaterialRow, PageData, Row};

/// The width of the Groups card, in points.
const GROUPS_WIDTH: f32 = 250.0;
/// The width of the gold bar beside the picked stockpile, in points.
const PICK_BAR: f32 = 3.0;
/// The bit that keeps a material row's key apart from a top-level row's key.
const MATERIAL_BIT: u64 = 1 << 63;
/// The gap under a page title and between cards, in points.
const CARD_GAP: f32 = 12.0;
/// The height of the table card's footer: its line and its row.
const FOOTER_HEIGHT: f32 = height::CARD_FOOTER + 1.0;
/// The widest the right column gets before the setup card drops its grey words.
const NARROW_RIGHT: f32 = 600.0;

/// What the page's controls asked for once the frame is drawn.
#[expect(
    clippy::struct_excessive_bools,
    reason = "one frame's independent actions, collected once while drawing"
)]
#[derive(Debug, Default)]
struct Actions {
    edit: Option<i64>,
    new: bool,
    import: bool,
    update: bool,
    build: bool,
    copy: Option<(String, usize)>,
}

/// Draws the Stockpiles page and its windows.
pub(crate) fn show(page: &mut StockpilesPage, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let ctx = ui.ctx().clone();
    if cx.sde.is_none() {
        frame::page(ui, |ui| {
            frame::page_header(
                ui,
                &style,
                Header {
                    title: "Stockpiles",
                    age: None,
                    age_stale: false,
                    age_hover: None,
                    action: Some("Update"),
                },
                |_ui| {},
            );
            notes::empty(ui, &style, "Loading game data.", None);
        });
        page.show_windows(ui, cx);
        return;
    }

    page.data.ensure(cx);
    // Pick the first stockpile in list order when none is selected.
    if page.data.contents.is_none()
        && let Some(first) = page
            .data
            .groups
            .first()
            .and_then(|group| group.stockpiles.first())
        && cx.selection.stockpile != Some(first.id)
    {
        cx.selection.stockpile = Some(first.id);
        page.data.ensure(cx);
    }

    let recipes = match cx.sde.as_ref() {
        Some(sde) => match page.recipes(sde) {
            Ok(recipes) => {
                lock_said(&cx.session.said()).recipes = false;
                Some(recipes)
            }
            Err(error) => {
                // Drawn every frame: said once, so that Dismiss removes it.
                if !std::mem::replace(&mut lock_said(&cx.session.said()).recipes, true) {
                    push_error(
                        &mut cx.notices,
                        format!("Could not read the recipes: {error}"),
                    );
                }
                None
            }
        },
        None => None,
    };

    let actions = draw(ui, cx, &page.data, recipes.as_deref());
    if actions.update {
        characters::refresh_all(cx, &ctx, true);
    }
    if actions.import {
        page.open_import();
    }
    if actions.new {
        new_stockpile(page, cx);
    }
    if let Some(id) = actions.edit {
        page.edit(id, cx);
    }
    if actions.build {
        let recipes = recipes.as_deref();
        if let Some(contents) = page.data.contents.as_ref() {
            build_short::clicked(&mut page.built, &mut page.open_plan, contents, recipes, cx);
        }
    }
    if let Some((text, lines)) = actions.copy {
        ui.ctx().copy_text(text);
        cx.notices
            .push(Notice::info(format!("Copied {lines} lines for multibuy.")));
    }
    page.show_windows(ui, cx);
}

/// Draws the page and returns the actions its controls asked for.
fn draw(
    ui: &mut Ui,
    cx: &mut Shared,
    data: &PageData,
    recipes: Option<&mop_core::industry::RecipeBook>,
) -> Actions {
    let style = cx.style;
    let now = (cx.clock)();
    let age_words = match cx.session.oldest_fetch() {
        Some(oldest) => format!("Updated {}", ago(now, oldest)),
        None => "Not updated yet".to_owned(),
    };
    let mut actions = Actions::default();
    frame::page(ui, |ui| {
        let (update, import) = frame::page_header_with_plain(
            ui,
            &style,
            Header {
                title: "Stockpiles",
                age: Some(&age_words),
                age_stale: false,
                age_hover: None,
                action: Some("Update"),
            },
            Some("Import from jEve"),
            |_ui| {},
        );
        actions.update |= update;
        actions.import |= import;

        let body_height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                vec2(GROUPS_WIDTH, body_height),
                Layout::top_down(Align::Min),
                |ui| {
                    groups_card(ui, cx, data, &mut actions);
                },
            );
            ui.add_space(style.sizes.column_gap);
            let right_width = ui.available_width();
            ui.allocate_ui_with_layout(
                vec2(right_width, body_height),
                Layout::top_down(Align::Min),
                |ui| {
                    right_side(ui, cx, data, recipes, &mut actions);
                },
            );
        });
    });
    actions
}

/// Draws the Groups card with its scrolling list.
fn groups_card(ui: &mut Ui, cx: &mut Shared, data: &PageData, actions: &mut Actions) {
    let style = cx.style;
    let body_height = ui.available_height();
    let list_height = (body_height - height::CARD_HEADER - 1.0).max(0.0);
    ui.push_id("stockpiles groups card", |ui| {
        table_card(
            ui,
            &style,
            |ui| {
                ui.label(
                    RichText::new("Groups")
                        .font(text::TITLE.font())
                        .color(style.text),
                );
            },
            |ui| {
                if crate::kit::add_small_button(
                    ui,
                    &style,
                    "+ Stockpile",
                    crate::kit::ButtonKind::Plain,
                )
                .clicked()
                {
                    actions.new = true;
                }
            },
            |ui| {
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), list_height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ScrollArea::vertical()
                            .id_salt("stockpiles groups")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for group in &data.groups {
                                    group_rows(ui, cx, group);
                                }
                            });
                    },
                );
            },
        );
    });
}

/// Draws one group header and, while open, its stockpiles.
fn group_rows(ui: &mut Ui, cx: &mut Shared, group: &Group) {
    let style = cx.style;
    let name = group.name.as_deref().unwrap_or("No group");
    let key = Id::new(("stockpiles group open", group.name.clone()));
    let open = ui.data(|data| data.get_temp::<bool>(key)).unwrap_or(true);
    if group_row(ui, &style, name, open) {
        ui.data_mut(|data| data.insert_temp(key, !open));
        ui.ctx().request_repaint();
    }
    if open {
        for stockpile in &group.stockpiles {
            stockpile_row(ui, cx, stockpile);
        }
    }
}

/// Draws one group header row; returns whether it was clicked.
fn group_row(ui: &mut Ui, style: &Style, name: &str, open: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::ROW_ROOMY),
        Sense::click(),
    );
    let content = inner_row_rect(rect);
    let arrow_rect = egui::Rect::from_min_size(content.min, vec2(space::L, content.height()));
    crate::table::fold_mark(ui, arrow_rect, !open, style.mute);
    row_line(ui, rect, style);
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;
    row.add_space(space::L);
    row.add(
        Label::new(
            RichText::new(name)
                .font(text::BODY.font())
                .color(style.mute),
        )
        .selectable(false),
    );
    response.clicked()
}

/// Draws one stockpile row; a click selects it.
fn stockpile_row(ui: &mut Ui, cx: &mut Shared, stockpile: &ListRow) {
    let style = cx.style;
    let selected = cx.selection.stockpile == Some(stockpile.id);
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::ROW_ROOMY),
        Sense::click(),
    );
    row_line(ui, rect, &style);
    if selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.sel);
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.min, vec2(PICK_BAR, rect.height())),
            CornerRadius::ZERO,
            style.accent,
        );
    }
    let content = inner_row_rect(rect);
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;
    row.add_space(space::L);
    row.add(
        Label::new(
            RichText::new(&stockpile.name)
                .font(text::BODY.font())
                .color(style.text),
        )
        .selectable(false),
    );
    if stockpile.multiplier > 1 {
        row.add_space(space::XS);
        row.add(
            Label::new(
                RichText::new(format!("×{}", stockpile.multiplier))
                    .font(text::BODY.font())
                    .color(style.mute),
            )
            .selectable(false),
        );
    }
    let (full_text, full_color) = match stockpile.full {
        Some(percent) => {
            let color = if percent == 100 {
                style.mute
            } else if stockpile.low {
                style.stale
            } else {
                style.text
            };
            (format!("{percent}%"), color)
        }
        None => (fmt::MISSING.to_owned(), style.mute),
    };
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add(
            Label::new(
                RichText::new(full_text)
                    .font(text::BODY.font())
                    .color(full_color),
            )
            .selectable(false),
        );
    });
    if response.clicked() {
        cx.selection.stockpile = Some(stockpile.id);
    }
}

/// The padded inside of a non-table row.
fn inner_row_rect(rect: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(rect.left() + space::L, rect.top()),
        egui::pos2(rect.right() - space::L, rect.bottom()),
    )
}

/// Draws the thin line under a row of the Groups card.
fn row_line(ui: &Ui, rect: egui::Rect, style: &Style) {
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0, style.line),
    );
}

/// Draws the right column: setup, contents, empty states.
fn right_side(
    ui: &mut Ui,
    cx: &mut Shared,
    data: &PageData,
    recipes: Option<&mop_core::industry::RecipeBook>,
    actions: &mut Actions,
) {
    let style = cx.style;
    let Some(contents) = data.contents.as_ref() else {
        if notes::empty(ui, &style, "No stockpiles yet.", Some("+ Stockpile")) {
            actions.new = true;
        }
        return;
    };
    let sep = numbers::style(ui.ctx()).separators;
    let lowest_low = contents.full.is_some_and(|full| full < contents.warn_under);
    let target_value = fmt::short(contents.target_value, sep);
    let target_tone = if contents.unpriced_targets > 0 {
        FrameTone::Stale
    } else {
        FrameTone::Plain
    };
    let lowest = contents
        .full
        .map_or_else(|| fmt::MISSING.to_owned(), |full| format!("{full}%"));
    let lowest_tone = if lowest_low {
        FrameTone::Stale
    } else {
        FrameTone::Plain
    };
    let numbers = [
        Pair {
            label: "Target value",
            value: &target_value,
            tone: target_tone,
        },
        Pair {
            label: "Lowest",
            value: &lowest,
            tone: lowest_tone,
        },
    ];
    let narrow = ui.available_width() < NARROW_RIGHT;
    let setup = Setup {
        name: &contents.name,
        from: (!narrow && !contents.about.is_empty()).then_some(contents.about.as_str()),
        numbers: &numbers,
        button: Some("Edit"),
    };
    if setup_card_line(ui, &style, setup) {
        actions.edit = Some(contents.id);
    }
    ui.add_space(CARD_GAP);
    contents_card(ui, cx, contents, recipes, actions);
}

/// Draws the Contents card.
fn contents_card(
    ui: &mut Ui,
    cx: &mut Shared,
    contents: &Contents,
    recipes: Option<&mop_core::industry::RecipeBook>,
    actions: &mut Actions,
) {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let filter_id = Id::new(("stockpiles filter", contents.id));
    let initial = ui
        .data(|data| data.get_temp::<usize>(filter_id))
        .unwrap_or(0)
        .min(2);
    let active = Flag::new(initial);
    let mut picked = None;
    let all = contents.rows.len();
    let short = contents.rows.iter().filter(|row| row.short > 0).count();
    let low = contents.rows.iter().filter(|row| row.low).count();
    let short_label = if contents.follows { "Short" } else { "To buy" };
    ui.push_id(("stockpiles contents card", contents.id), |ui| {
        table_card(
            ui,
            &style,
            |ui| {
                ui.label(
                    RichText::new("Contents")
                        .font(text::TITLE.font())
                        .color(style.text),
                );
            },
            |ui| {
                let segments = [("All", all), (short_label, short), ("Low", low)];
                if let Some(index) = controls::segments(ui, &style, &segments, active.get()) {
                    picked = Some(index);
                }
            },
            |ui| {
                let chosen = active.get();
                if contents.rows.is_empty() {
                    if notes::empty(ui, &style, "No targets yet.", Some("Edit")) {
                        actions.edit = Some(contents.id);
                    }
                    return;
                }
                if contents.no_filters {
                    if notes::empty(ui, &style, "Nothing is counted yet.", Some("Edit")) {
                        actions.edit = Some(contents.id);
                    }
                    return;
                }
                table_and_footer(ui, cx, contents, recipes, chosen, sep, actions);
            },
        );
    });
    if let Some(index) = picked
        && index != initial
    {
        ui.data_mut(|data| data.insert_temp(filter_id, index));
        ui.ctx().request_repaint();
    }
}

/// Draws the Contents table and its footer.
#[expect(
    clippy::too_many_lines,
    reason = "one pass builds the columns, rows, cell drawing and footer"
)]
fn table_and_footer(
    ui: &mut Ui,
    cx: &mut Shared,
    contents: &Contents,
    recipes: Option<&mop_core::industry::RecipeBook>,
    filter: usize,
    sep: Separators,
    actions: &mut Actions,
) {
    let style = cx.style;
    let columns = columns(contents);
    let full_index = columns
        .iter()
        .position(|column| column.id == "full")
        .unwrap_or(0);
    let show = |row: &&Row| match filter {
        1 => row.short > 0,
        2 => row.low,
        _ => true,
    };
    let mut table_rows: Vec<TableRow> = Vec::new();
    let mut entries: BTreeMap<u64, Entry> = BTreeMap::new();
    let mut has_children = false;
    for (row_index, row) in contents
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| show(row))
    {
        let key = u64::from(row.type_id);
        entries.insert(key, Entry::Top(row_index));
        table_rows.push(TableRow {
            key,
            depth: 0,
            cells: top_cells(row, contents, sep),
        });
        if row.build && !row.materials.is_empty() {
            has_children = true;
            for (material_index, material) in row.materials.iter().enumerate() {
                let mkey = material_key(row.type_id, material.type_id);
                entries.insert(mkey, Entry::Material(row_index, material_index));
                table_rows.push(TableRow {
                    key: mkey,
                    depth: 1,
                    cells: material_cells(material, contents, sep),
                });
            }
        }
    }
    // The folds and the sort stay through a refresh. Other Build rows start the table anew, so a
    // newly ticked row starts folded too.
    let build_rows: Vec<u32> = contents
        .rows
        .iter()
        .filter(|row| row.build && !row.materials.is_empty())
        .map(|row| row.type_id)
        .collect();
    let table_id = Id::new(("stockpiles contents", contents.id, &build_rows));
    let folded: BTreeSet<u64> = build_rows.iter().copied().map(u64::from).collect();
    // Whether the footer took two rows in the last frame; it is only known once drawn.
    let two_rows_id = Id::new("stockpiles footer two rows");
    let two_rows = ui
        .data(|data| data.get_temp::<bool>(two_rows_id))
        .unwrap_or(false);
    let footer_height = FOOTER_HEIGHT + if two_rows { height::CARD_FOOTER } else { 0.0 };
    let table_height = (ui.available_height() - footer_height).max(0.0);
    let (table_rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
    let table_rect = table_rect.shrink2(vec2(space::S, 0.0));
    let style_copy = style;
    let sep_copy = sep;
    let now = (cx.clock)();
    let mut clicked = None;
    {
        let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            let Some(entry) = entries.get(&key) else {
                return false;
            };
            match entry {
                Entry::Top(index) => {
                    let Some(row) = contents.rows.get(*index) else {
                        return false;
                    };
                    draw_top_cell(ui, &style_copy, row, contents, column, sep_copy, now)
                }
                Entry::Material(index, material) => {
                    let Some(row) = contents.rows.get(*index) else {
                        return false;
                    };
                    let Some(material) = row.materials.get(*material) else {
                        return false;
                    };
                    draw_material_cell(ui, &style_copy, material, contents, column, sep_copy, now)
                }
            }
        };
        let table = Table::new(table_id, &columns);
        let table = if has_children {
            table
        } else {
            table.no_arrows()
        };
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(table_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                let response = table
                    .start(folded.clone(), Some((full_index, Direction::Ascending)))
                    .fill()
                    .show_with(
                        ui,
                        &style_copy,
                        Density::Sparse,
                        &table_rows,
                        None,
                        &mut draw,
                    );
                if response.clicked.is_some() {
                    clicked = response.clicked;
                }
            },
        );
    }
    if let Some(key) = clicked
        && let Some(entry) = entries.get(&key)
    {
        match entry {
            Entry::Top(index) => {
                if let Some(row) = contents.rows.get(*index) {
                    if row.build && !row.materials.is_empty() {
                        crate::table::toggle_row(ui.ctx(), table_id, key);
                    } else {
                        cx.selection.item = Some(row.type_id);
                    }
                }
            }
            Entry::Material(row_index, material_index) => {
                if let Some(material) = contents
                    .rows
                    .get(*row_index)
                    .and_then(|row| row.materials.get(*material_index))
                {
                    cx.selection.item = Some(material.type_id);
                }
            }
        }
    }
    let footer = footer(ui, cx, contents, recipes, sep);
    if footer.two_rows != two_rows {
        ui.data_mut(|data| data.insert_temp(two_rows_id, footer.two_rows));
        ui.ctx().request_repaint();
    }
    if footer.build {
        actions.build = true;
    }
    if let Some(copy) = footer.copy {
        actions.copy = Some(copy);
    }
}

#[derive(Debug, Clone, Copy)]
enum Entry {
    Top(usize),
    Material(usize, usize),
}

/// The footer's outcome for the page.
#[derive(Debug, Default)]
struct FooterOutcome {
    build: bool,
    two_rows: bool,
    copy: Option<(String, usize)>,
}

/// The footer's freight value, its tone and its hover.
fn freight_words(
    freight: &super::data::FreightCost,
    missing_text: &str,
    sep: Separators,
) -> (String, FrameTone, Option<String>) {
    match freight {
        super::data::FreightCost::NotCounted => ("Not counted".to_owned(), FrameTone::Stale, None),
        super::data::FreightCost::Known(amount) => {
            (fmt::short(*amount, sep), FrameTone::Plain, None)
        }
        super::data::FreightCost::Partial(amount) => (
            fmt::short(*amount, sep),
            FrameTone::Stale,
            Some(missing_text.to_owned()),
        ),
        super::data::FreightCost::Unknown(reason) => (
            fmt::MISSING.to_owned(),
            FrameTone::Plain,
            Some(reason.clone()),
        ),
    }
}

/// Draws the footer pairs and buttons.
fn footer(
    ui: &mut Ui,
    cx: &mut Shared,
    contents: &Contents,
    recipes: Option<&mop_core::industry::RecipeBook>,
    sep: Separators,
) -> FooterOutcome {
    let style = cx.style;
    let buy = &contents.footer.buy;
    let lines = buy.rows.iter().filter(|row| row.to_buy > 0).count();
    let unknown = contents.footer.unknown_materials;
    let incomplete = buy.incomplete.len().saturating_add(unknown);
    let missing_text = if incomplete == 1 {
        "1 item without a price".to_owned()
    } else {
        format!("{incomplete} items without a price")
    };
    let count_text = super::count_text(u64::try_from(lines).unwrap_or(u64::MAX));
    let (first_label, first_value) = if contents.follows {
        ("To buy", count_text)
    } else {
        ("Items", count_text)
    };
    let unread = contents.rows.iter().filter(|row| row.unread).count();
    let unread_hover = match unread {
        0 => None,
        1 => Some("1 target not read".to_owned()),
        many => Some(format!("{many} targets not read")),
    };
    let volume_value = format!("{} m³", fmt::volume(buy.volume, sep));
    let cost_value = fmt::short(buy.value, sep);
    let (freight_value, freight_tone, freight_hover) =
        freight_words(&contents.footer.freight, &missing_text, sep);
    let (volume_tone, cost_tone) = if incomplete > 0 {
        (FrameTone::Stale, FrameTone::Stale)
    } else {
        (FrameTone::Plain, FrameTone::Plain)
    };
    let pairs = [
        Pair {
            label: first_label,
            value: &first_value,
            tone: if unread > 0 {
                FrameTone::Stale
            } else {
                FrameTone::Plain
            },
        },
        Pair {
            label: "Volume",
            value: &volume_value,
            tone: volume_tone,
        },
        Pair {
            label: "Cost",
            value: &cost_value,
            tone: cost_tone,
        },
        Pair {
            label: "Freight",
            value: &freight_value,
            tone: freight_tone,
        },
    ];
    let missing_hover = (incomplete > 0).then_some(missing_text.as_str());
    let hovers = [
        unread_hover.as_deref(),
        missing_hover,
        missing_hover,
        freight_hover.as_deref(),
    ];
    let split = recipes.map(|recipes| build_short::split(&contents.rows, recipes));
    let build_enabled = split
        .as_ref()
        .is_some_and(|split| !split.products.is_empty());
    let build_hover = match (&split, recipes) {
        (_, None) => "The game data's recipes could not be read.".to_owned(),
        (Some(split), Some(_)) if !split.left_out.is_empty() => {
            format!("Left out: {}", split.left_out.join(", "))
        }
        _ => "Puts every short row the app can build in one plan.".to_owned(),
    };
    let copy_text = buy.multibuy_text();
    let copy_enabled = lines > 0;
    let plain = FooterButton {
        label: "Build what is short",
        kind: crate::kit::ButtonKind::Plain,
        enabled: build_enabled,
        hover: Some(&build_hover),
    };
    let primary = FooterButton {
        label: "Copy multibuy",
        kind: crate::kit::ButtonKind::Primary,
        enabled: copy_enabled,
        hover: Some("One line per item: name, tab, quantity. Paste into EVE's multibuy window."),
    };
    let clicks: FooterClicks =
        frame::footer_actions(ui, &style, &pairs, &hovers, Some(plain), Some(primary));
    FooterOutcome {
        build: clicks.plain && build_enabled,
        two_rows: clicks.two_rows,
        copy: (clicks.primary && copy_enabled).then_some((copy_text, lines)),
    }
}

/// The table columns for a stockpile that follows hubs or holds a build row, or for a typed one.
fn columns(contents: &Contents) -> Vec<Column> {
    let mut columns = vec![column("item", "Item", ColumnKind::Text, 190.0)];
    if contents.follows {
        columns.extend([
            column("follows", "Follows", ColumnKind::Text, 92.0),
            column("target", "Target", ColumnKind::Number, 96.0),
            column("have", "Have", ColumnKind::Number, 96.0),
            column("full", "Full", ColumnKind::Number, 68.0),
            column("short", "Short", ColumnKind::Number, 92.0),
            column("cost", "Cost", ColumnKind::Money, 86.0),
        ]);
    } else {
        columns.extend([
            column("target", "Target", ColumnKind::Number, 96.0),
            column("have", "Have", ColumnKind::Number, 74.0),
            column("full", "Full", ColumnKind::Number, 58.0),
            column("short", "Short", ColumnKind::Number, 72.0),
            column("m3", "m³", ColumnKind::Number, 70.0),
            column(
                "rule",
                rule_name(contents.price_rule),
                ColumnKind::Money,
                124.0,
            ),
            column("cost", "Cost", ColumnKind::Money, 76.0),
        ]);
    }
    columns
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

/// The key of a material's row: the same however the rows are ordered, so the table never takes one
/// material's numbers for another's. Item ids stay below 2^31, so the parts never meet.
fn material_key(product: u32, material: u32) -> u64 {
    MATERIAL_BIT | (u64::from(product) << 32) | u64::from(material)
}

fn text_cell(value: impl Into<String>) -> Cell {
    let value = value.into();
    Cell {
        key: SortKey::Text(value.to_lowercase()),
        plain: value.clone(),
        text: value,
        lead: None,
        note: None,
    }
}

fn int_cell(value: i128, shown: impl Into<String>) -> Cell {
    Cell {
        text: shown.into(),
        lead: None,
        note: None,
        plain: value.to_string(),
        key: SortKey::Int(value),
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

fn follows_text(row: &Row) -> String {
    if !row.follows.is_empty() {
        row.follows.join(", ")
    } else if row.typed {
        "Typed".to_owned()
    } else {
        String::new()
    }
}

fn top_cells(row: &Row, contents: &Contents, sep: Separators) -> Vec<Cell> {
    let mut cells = vec![text_cell(row.name.clone())];
    if contents.follows {
        cells.push(text_cell(follows_text(row)));
    }
    cells.push(match row.target {
        Some(target) => int_cell(i128::from(target), super::count_text(target)),
        None => missing_cell(),
    });
    cells.push(match row.target {
        Some(_) if row.have == 0 && contents.follows => missing_cell(),
        _ => int_cell(i128::from(row.have), super::count_text(row.have)),
    });
    cells.push(match row.full {
        Some(percent) => int_cell(i128::from(percent), format!("{percent}%")),
        None => missing_cell(),
    });
    cells.push(if row.short > 0 {
        int_cell(i128::from(row.short), super::count_text(row.short))
    } else {
        missing_cell()
    });
    if !contents.follows {
        cells.push(match row.volume {
            Some(volume) if row.short > 0 => int_cell(
                i128::from(volume.ten_thousandths()),
                fmt::volume(volume, sep),
            ),
            _ => missing_cell(),
        });
        cells.push(match row.price {
            Some(price) => int_cell(i128::from(price.ten_thousandths()), fmt::isk(price, sep)),
            None => missing_cell(),
        });
    }
    cells.push(match row.cost {
        Some(cost) if row.short > 0 => {
            int_cell(i128::from(cost.ten_thousandths()), fmt::short(cost, sep))
        }
        _ => missing_cell(),
    });
    cells
}

fn material_cells(material: &MaterialRow, contents: &Contents, sep: Separators) -> Vec<Cell> {
    let mut cells = vec![text_cell(material.name.clone())];
    if contents.follows {
        cells.push(text_cell(""));
    }
    cells.push(int_cell(
        i128::from(material.target),
        super::count_text(material.target),
    ));
    cells.push(if material.have == 0 && contents.follows {
        missing_cell()
    } else {
        int_cell(i128::from(material.have), super::count_text(material.have))
    });
    cells.push(match material.full {
        Some(percent) => int_cell(i128::from(percent), format!("{percent}%")),
        None => missing_cell(),
    });
    cells.push(if material.short > 0 {
        int_cell(
            i128::from(material.short),
            super::count_text(material.short),
        )
    } else {
        missing_cell()
    });
    if !contents.follows {
        cells.push(match material.volume {
            Some(volume) if material.short > 0 => int_cell(
                i128::from(volume.ten_thousandths()),
                fmt::volume(volume, sep),
            ),
            _ => missing_cell(),
        });
        cells.push(match material.price {
            Some(price) => int_cell(i128::from(price.ten_thousandths()), fmt::isk(price, sep)),
            None => missing_cell(),
        });
    }
    cells.push(match material.cost {
        Some(cost) if material.short > 0 => {
            int_cell(i128::from(cost.ten_thousandths()), fmt::short(cost, sep))
        }
        _ => missing_cell(),
    });
    cells
}

/// Draws one cell of a top-level row. Returns true when it drew the cell.
#[expect(
    clippy::too_many_lines,
    reason = "one match draws every column of a row with its colour and hover"
)]
fn draw_top_cell(
    ui: &mut Ui,
    style: &Style,
    row: &Row,
    contents: &Contents,
    column: &'static str,
    sep: Separators,
    now: i64,
) -> bool {
    match column {
        "item" => {
            ui.spacing_mut().item_spacing.x = space::XS;
            crate::table::cell_icon(ui, ui.max_rect().height(), row.type_id);
            ui.add(
                Label::new(
                    RichText::new(&row.name)
                        .font(text::BODY.font())
                        .color(style.text),
                )
                .selectable(false),
            );
            if row.build {
                marks::tag(ui, style, "Build", Tone::Plain);
            }
            true
        }
        "follows" => {
            let text = follows_text(row);
            if text.is_empty() {
                return true;
            }
            let color = if row.follows.is_empty() {
                style.mute
            } else {
                style.text
            };
            ui.add(
                Label::new(RichText::new(text).font(text::BODY.font()).color(color))
                    .selectable(false),
            );
            true
        }
        "target" => {
            // Part of the target is not known yet: the amount shown may still grow.
            let color = if row.unread && row.target.is_some() {
                style.stale
            } else {
                style.text
            };
            let response = draw_value(ui, style, &target_text(row.target), color);
            let receipt = row_receipt(row, contents, sep, now);
            response.on_hover_ui(move |ui| receipt.show(ui, style));
            true
        }
        "have" => {
            let shown = have_look(row, contents, style);
            let response = draw_have(ui, style, shown);
            let receipt = row_receipt(row, contents, sep, now);
            response.on_hover_ui(move |ui| receipt.show(ui, style));
            true
        }
        "full" => {
            let (text, color) = full_look(row.full, row.low, contents.warn_under, style);
            let response = draw_value(ui, style, &text, color);
            let receipt = row_receipt(row, contents, sep, now);
            response.on_hover_ui(move |ui| receipt.show(ui, style));
            true
        }
        "short" => {
            let text = if row.short > 0 {
                super::count_text(row.short)
            } else {
                fmt::MISSING.to_owned()
            };
            let color = if row.short > 0 {
                style.text
            } else {
                style.mute
            };
            let response = draw_value(ui, style, &text, color);
            let receipt = row_receipt(row, contents, sep, now);
            response.on_hover_ui(move |ui| receipt.show(ui, style));
            true
        }
        "m3" => {
            let (text, color) = match row.volume {
                Some(volume) if row.short > 0 => (fmt::volume(volume, sep), style.text),
                _ => (fmt::MISSING.to_owned(), style.mute),
            };
            draw_value(ui, style, &text, color);
            true
        }
        "rule" => {
            let (text, color) = match row.price {
                Some(price) => (fmt::isk(price, sep), style.text),
                None => (fmt::MISSING.to_owned(), style.mute),
            };
            draw_value(ui, style, &text, color);
            true
        }
        "cost" => {
            if row.short == 0 {
                draw_value(ui, style, fmt::MISSING, style.mute);
                return true;
            }
            match row.cost {
                Some(cost) => {
                    let response = draw_value(ui, style, &fmt::short(cost, sep), style.text);
                    let receipt = if row.build {
                        build_cost_receipt(row, cost, contents, sep, now)
                    } else {
                        cost_receipt(
                            &row.name,
                            row.short,
                            row.price,
                            Some(cost),
                            contents,
                            sep,
                            now,
                        )
                    };
                    response.on_hover_ui(move |ui| receipt.show(ui, style));
                }
                None => {
                    marks::state(ui, style, MarkState::Missing, false);
                }
            }
            true
        }
        _ => false,
    }
}

/// Draws one cell of a material row.
fn draw_material_cell(
    ui: &mut Ui,
    style: &Style,
    material: &MaterialRow,
    contents: &Contents,
    column: &'static str,
    sep: Separators,
    now: i64,
) -> bool {
    match column {
        "item" => {
            ui.spacing_mut().item_spacing.x = space::XS;
            crate::table::cell_icon(ui, ui.max_rect().height(), material.type_id);
            ui.add(
                Label::new(
                    RichText::new(&material.name)
                        .font(text::BODY.font())
                        .color(style.text),
                )
                .selectable(false),
            );
            true
        }
        "follows" => true,
        "target" => {
            draw_value(ui, style, &super::count_text(material.target), style.text);
            true
        }
        "have" => {
            if material.have == 0 && contents.follows {
                draw_value(ui, style, fmt::MISSING, style.mute);
            } else {
                draw_value(ui, style, &super::count_text(material.have), style.text);
            }
            true
        }
        "full" => {
            let (text, color) = full_look(material.full, material.low, contents.warn_under, style);
            draw_value(ui, style, &text, color);
            true
        }
        "short" => {
            let (text, color) = if material.short > 0 {
                (super::count_text(material.short), style.text)
            } else {
                (fmt::MISSING.to_owned(), style.mute)
            };
            draw_value(ui, style, &text, color);
            true
        }
        "m3" => {
            let (text, color) = match material.volume {
                Some(volume) if material.short > 0 => (fmt::volume(volume, sep), style.text),
                _ => (fmt::MISSING.to_owned(), style.mute),
            };
            draw_value(ui, style, &text, color);
            true
        }
        "rule" => {
            let (text, color) = match material.price {
                Some(price) => (fmt::isk(price, sep), style.text),
                None => (fmt::MISSING.to_owned(), style.mute),
            };
            draw_value(ui, style, &text, color);
            true
        }
        "cost" => {
            if material.short == 0 {
                draw_value(ui, style, fmt::MISSING, style.mute);
                return true;
            }
            match material.cost {
                Some(cost) => {
                    let response = draw_value(ui, style, &fmt::short(cost, sep), style.text);
                    let receipt = cost_receipt(
                        &material.name,
                        material.short,
                        material.price,
                        Some(cost),
                        contents,
                        sep,
                        now,
                    );
                    response.on_hover_ui(move |ui| receipt.show(ui, style));
                }
                None => {
                    marks::state(ui, style, MarkState::Missing, false);
                }
            }
            true
        }
        _ => false,
    }
}

fn draw_value(ui: &mut Ui, _style: &Style, text: &str, color: egui::Color32) -> egui::Response {
    ui.add(Label::new(RichText::new(text).font(text::BODY.font()).color(color)).selectable(false))
}

enum HaveLook {
    Dash,
    Missing,
    Count(String),
}

fn have_look(row: &Row, contents: &Contents, _style: &Style) -> HaveLook {
    if row.have == 0 && row.target.is_some() {
        if contents.follows {
            HaveLook::Dash
        } else {
            HaveLook::Missing
        }
    } else if row.target.is_none() && row.have == 0 {
        HaveLook::Dash
    } else {
        HaveLook::Count(super::count_text(row.have))
    }
}

fn draw_have(ui: &mut Ui, style: &Style, look: HaveLook) -> egui::Response {
    match look {
        HaveLook::Dash => draw_value(ui, style, fmt::MISSING, style.mute),
        HaveLook::Missing => draw_value(ui, style, "Missing", style.stale),
        HaveLook::Count(text) => draw_value(ui, style, &text, style.text),
    }
}

fn target_text(target: Option<u64>) -> String {
    target.map_or_else(|| fmt::MISSING.to_owned(), super::count_text)
}

fn full_look(
    full: Option<u8>,
    low: bool,
    warn_under: u8,
    style: &Style,
) -> (String, egui::Color32) {
    match full {
        Some(percent) => {
            let color = if percent == 100 {
                style.mute
            } else if low || percent < warn_under {
                style.stale
            } else {
                style.text
            };
            (format!("{percent}%"), color)
        }
        None => (fmt::MISSING.to_owned(), style.mute),
    }
}

/// One owned line of a receipt, so the hover closure can hold it.
struct OwnedLine {
    label: String,
    value: String,
    tone: NoteTone,
    indent: bool,
}

/// One owned detailed receipt.
struct OwnedReceipt {
    title: String,
    subtitle: Option<&'static str>,
    lines: Vec<OwnedLine>,
    total_label: &'static str,
    total_value: String,
    total_tone: NoteTone,
    source: String,
}

impl OwnedReceipt {
    fn show(self, ui: &mut Ui, style: &Style) {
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
            label: self.total_label,
            value: self.total_value.as_str(),
            tone: self.total_tone,
            indent: false,
        };
        notes::detailed_receipt(
            ui,
            style,
            &DetailReceipt {
                title: self.title.as_str(),
                subtitle: self.subtitle,
                lines: &lines,
                total,
                source: self.source.as_str(),
            },
        );
    }
}

fn push_line(lines: &mut Vec<OwnedLine>, label: impl Into<String>, value: impl Into<String>) {
    lines.push(OwnedLine {
        label: label.into(),
        value: value.into(),
        tone: NoteTone::Plain,
        indent: false,
    });
}

fn push_indented(lines: &mut Vec<OwnedLine>, label: impl Into<String>, value: impl Into<String>) {
    lines.push(OwnedLine {
        label: label.into(),
        value: value.into(),
        tone: NoteTone::Plain,
        indent: true,
    });
}

fn minus(value: u64) -> String {
    if value == 0 {
        return "0".to_owned();
    }
    format!("−{}", super::count_text(value))
}

#[expect(
    clippy::cast_precision_loss,
    clippy::as_conversions,
    reason = "a week's units sold stays far below 2^53, where f64 counts whole units exactly"
)]
fn sold_per_day(week: u64) -> f64 {
    week as f64 / 7.0
}

/// The receipt of a row's Target, Have, Full or Short cell.
fn row_receipt(row: &Row, contents: &Contents, sep: Separators, now: i64) -> OwnedReceipt {
    let followed = !row.follows.is_empty() || !row.needs.is_empty();
    let mut lines = Vec::new();
    let mut source = "Stockpile".to_owned();
    if followed {
        let several = row.needs.len() > 1 || row.typed;
        let mut sources = Vec::new();
        let mut hubs_need = Some(0_u64);
        for need in &row.needs {
            let hub_name = &need.hub_name;
            let sold_text = match need.sold_a_week {
                Some(week) => fmt::per_day(sold_per_day(week), sep),
                None => "Not read".to_owned(),
            };
            push_line(&mut lines, format!("Sold/day at {hub_name}"), sold_text);
            if need.sold_a_week.is_some() {
                push_line(&mut lines, "Stock", format!("{} days", need.stock_days));
                push_line(&mut lines, "Wanted", super::count_text(need.wanted));
                push_line(&mut lines, "Listed", minus(need.listed));
                hubs_need = hubs_need.and_then(|sum| sum.checked_add(need.short));
                if several {
                    push_line(
                        &mut lines,
                        format!("Short at {hub_name}"),
                        super::count_text(need.short),
                    );
                }
            }
            sources.push(match need.read_at {
                Some(at) => format!("{hub_name} hub, {}", ago(now, at)),
                None => format!("{hub_name} hub"),
            });
        }
        if row.typed
            && let Some(typed) = row
                .target
                .zip(hubs_need)
                .and_then(|(target, hubs)| target.checked_sub(hubs))
        {
            push_line(&mut lines, "Typed", super::count_text(typed));
        }
        push_line(&mut lines, "Target", target_text(row.target));
        if !sources.is_empty() {
            source = sources.join("; ");
        }
    } else {
        push_line(&mut lines, "Target", target_text(row.target));
    }
    push_held_lines(&mut lines, row.by_source, contents);
    if row.reserved > 0 && contents.mode == ShortMode::AfterPlans {
        push_line(&mut lines, "Reserved", minus(row.reserved));
        for (plan, units) in &row.reserved_by {
            push_indented(&mut lines, plan.clone(), minus(*units));
        }
    }
    let (total_value, total_tone) = if row.target.is_none() {
        (fmt::MISSING.to_owned(), NoteTone::Plain)
    } else if row.short > 0 {
        (super::count_text(row.short), NoteTone::Stale)
    } else {
        (super::count_text(row.short), NoteTone::Plain)
    };
    OwnedReceipt {
        title: row.name.clone(),
        subtitle: Some("Target"),
        lines,
        total_label: "Short",
        total_value,
        total_tone,
        source,
    }
}

fn push_held_lines(
    lines: &mut Vec<OwnedLine>,
    have: mop_core::stockpile::Have,
    contents: &Contents,
) {
    let entries = [
        (Source::Assets, "In assets", have.assets),
        (Source::SellOrders, "In sell orders", have.sell_orders),
        (Source::BuyOrders, "In buy orders", have.buy_orders),
        (Source::Jobs, "In jobs", have.jobs),
    ];
    for (source, label, units) in entries {
        if units != 0 || contents.computed.contains(&source) {
            push_line(lines, label, super::count_text(units));
        }
    }
}

/// The receipt of the Cost cell of a row that is built: what its missing materials cost.
fn build_cost_receipt(
    row: &Row,
    cost: Money,
    contents: &Contents,
    sep: Separators,
    now: i64,
) -> OwnedReceipt {
    let mut receipt = cost_receipt(&row.name, row.short, None, Some(cost), contents, sep, now);
    receipt.lines.clear();
    for material in row.materials.iter().filter(|material| material.short > 0) {
        let value = material
            .cost
            .map_or_else(|| fmt::MISSING.to_owned(), |cost| fmt::short(cost, sep));
        push_line(&mut receipt.lines, material.name.clone(), value);
    }
    receipt
}

fn cost_receipt(
    name: &str,
    short: u64,
    price: Option<Money>,
    cost: Option<Money>,
    contents: &Contents,
    sep: Separators,
    now: i64,
) -> OwnedReceipt {
    let mut lines = Vec::new();
    push_line(&mut lines, "Short", super::count_text(short));
    let price_text = price.map_or_else(|| fmt::MISSING.to_owned(), |price| fmt::isk(price, sep));
    push_line(&mut lines, "Price", price_text);
    let total = cost.map_or_else(|| fmt::MISSING.to_owned(), |cost| fmt::short(cost, sep));
    let rule = rule_name(contents.price_rule);
    let source = match contents.published_at {
        Some(at) => format!("{rule}, {}", ago(now, at)),
        None => rule.to_owned(),
    };
    OwnedReceipt {
        title: name.to_owned(),
        subtitle: Some("Cost"),
        lines,
        total_label: "Total",
        total_value: total,
        total_tone: NoteTone::Plain,
        source,
    }
}

/// An age word such as `just now`, `4 min ago`, `2 h ago` or `3 d ago`.
pub(crate) fn ago(now: i64, at: i64) -> String {
    let seconds = now.saturating_sub(at).max(0);
    if seconds < 60 {
        "just now".to_owned()
    } else if seconds < 3_600 {
        format!("{} min ago", seconds.div_euclid(60))
    } else if seconds < 86_400 {
        format!("{} h ago", seconds.div_euclid(3_600))
    } else {
        format!("{} d ago", seconds.div_euclid(86_400))
    }
}

/// Makes `New stockpile`, or the first free `New stockpile N`, selects it and opens its editor.
fn new_stockpile(page: &mut StockpilesPage, cx: &mut Shared) {
    let taken = match cx.store.stockpiles() {
        Ok(list) => list
            .into_iter()
            .map(|stockpile| stockpile.name)
            .collect::<Vec<_>>(),
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the stockpiles: {error}"),
            );
            return;
        }
    };
    let name = free_name(&taken);
    match cx.store.create_stockpile(&name, None) {
        Ok(id) => {
            cx.selection.stockpile = Some(id);
            page.edit(id, cx);
        }
        Err(error) => push_error(
            &mut cx.notices,
            format!("Could not make the stockpile: {error}"),
        ),
    }
}

/// `New stockpile`, then `New stockpile 2`, `New stockpile 3`… the first one no saved stockpile has.
fn free_name(taken: &[String]) -> String {
    let mut number = 1_u32;
    loop {
        let candidate = if number == 1 {
            "New stockpile".to_owned()
        } else {
            format!("New stockpile {number}")
        };
        if !taken.contains(&candidate) {
            return candidate;
        }
        // Each saved stockpile takes far more than one byte, so the list cannot hold 4 billion names.
        number = number.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use mop_core::stockpile::{Have, Place};
    use mop_market::book::PriceRule;

    use super::*;
    use crate::stockpiles::data::{Footer, FreightCost};
    use crate::stockpiles::hub_needs::HubNeed;

    const NOW: i64 = 1_000_000;

    fn need(hub: &str, wanted: u64, listed: u64, short: u64) -> HubNeed {
        HubNeed {
            hub_name: hub.to_owned(),
            sold_a_week: Some(wanted),
            stock_days: 7,
            wanted,
            listed,
            short,
            read_at: Some(NOW - 240),
        }
    }

    fn row(target: u64, needs: Vec<HubNeed>, typed: bool) -> Row {
        Row {
            type_id: 34,
            name: "Tritanium".to_owned(),
            build: false,
            follows: needs.iter().map(|need| need.hub_name.clone()).collect(),
            typed,
            target: Some(target),
            unread: false,
            have: 0,
            by_source: Have::default(),
            reserved: 0,
            reserved_by: Vec::new(),
            full: Some(0),
            low: true,
            short: target,
            volume: None,
            price: None,
            cost: None,
            needs,
            materials: Vec::new(),
        }
    }

    fn contents(mode: ShortMode) -> Contents {
        Contents {
            id: 1,
            name: "Kit".to_owned(),
            about: String::new(),
            mode,
            no_filters: false,
            warn_under: 50,
            follows: true,
            computed: BTreeSet::new(),
            target_value: Money::ZERO,
            unpriced_targets: 0,
            full: Some(0),
            price_rule: PriceRule::default(),
            published_at: None,
            materials_at: Place::Everywhere,
            rows: Vec::new(),
            footer: Footer {
                buy: mop_core::buylist::BuyList {
                    rows: Vec::new(),
                    volume: mop_core::volume::Volume::default(),
                    value: Money::ZERO,
                    incomplete: Vec::new(),
                    oldest_priced_at: None,
                },
                freight: FreightCost::NotCounted,
                unknown_materials: 0,
            },
        }
    }

    #[test]
    fn the_price_column_and_the_cost_hover_use_the_name_from_settings() {
        for (rule, name) in [
            (PriceRule::LowestSell, "Forge sell min"),
            (PriceRule::SellWeightedAverage, "Forge sell average"),
            (PriceRule::BuyMedian, "Forge buy median"),
        ] {
            let mut contents = contents(ShortMode::AfterPlans);
            contents.follows = false;
            contents.price_rule = rule;
            let columns = columns(&contents);
            let price = columns.iter().find(|column| column.id == "rule");
            assert_eq!(price.map(|column| column.label.as_str()), Some(name));
            let receipt = cost_receipt(
                "Tritanium",
                1,
                None,
                None,
                &contents,
                Separators::CommaDot,
                NOW,
            );
            assert_eq!(receipt.source, name);
        }
    }

    #[test]
    fn material_rows_have_their_own_keys_under_each_product() {
        let keys = BTreeSet::from([
            material_key(587, 34),
            material_key(587, 35),
            material_key(588, 34),
            34,
            587,
        ]);
        assert_eq!(keys.len(), 5);
    }

    fn words(receipt: &OwnedReceipt) -> Vec<(&str, &str)> {
        receipt
            .lines
            .iter()
            .map(|line| (line.label.as_str(), line.value.as_str()))
            .collect()
    }

    #[test]
    fn the_hover_adds_up_two_hubs_and_a_typed_part_and_its_age_goes_on() {
        let row = row(
            73,
            vec![need("Amamake", 14, 5, 9), need("Rens", 4, 0, 4)],
            true,
        );
        let contents = contents(ShortMode::AfterPlans);
        let receipt = row_receipt(&row, &contents, Separators::default(), NOW);
        assert_eq!(
            words(&receipt),
            [
                ("Sold/day at Amamake", "2.0"),
                ("Stock", "7 days"),
                ("Wanted", "14"),
                ("Listed", "−5"),
                ("Short at Amamake", "9"),
                ("Sold/day at Rens", "0.6"),
                ("Stock", "7 days"),
                ("Wanted", "4"),
                ("Listed", "0"),
                ("Short at Rens", "4"),
                ("Typed", "60"),
                ("Target", "73"),
            ]
        );
        assert_eq!(
            receipt.source,
            "Amamake hub, 4 min ago; Rens hub, 4 min ago"
        );
        let later = row_receipt(&row, &contents, Separators::default(), NOW + 3_600);
        assert_eq!(later.source, "Amamake hub, 1 h ago; Rens hub, 1 h ago");
    }

    #[test]
    fn reserved_units_are_in_the_hover_only_when_they_are_left_out() {
        let mut row = row(100, Vec::new(), true);
        row.by_source.assets = 100;
        row.reserved = 40;
        row.reserved_by = vec![("Plan".to_owned(), 40)];
        let left_out = row_receipt(
            &row,
            &contents(ShortMode::AfterPlans),
            Separators::default(),
            NOW,
        );
        assert_eq!(
            words(&left_out),
            [
                ("Target", "100"),
                ("In assets", "100"),
                ("Reserved", "−40"),
                ("Plan", "−40"),
            ]
        );
        let counted = row_receipt(
            &row,
            &contents(ShortMode::RightNow),
            Separators::default(),
            NOW,
        );
        assert_eq!(words(&counted), [("Target", "100"), ("In assets", "100")]);
    }
}
