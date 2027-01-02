//! The Owned table and the Running jobs table of the Item panel: who holds the selected item and
//! where, and what the running jobs will deliver. Neither changes the stock.

use std::collections::BTreeMap;

use egui::{Context, Id, Label, RichText, Ui};
use mop_core::industry::TypeId;
use mop_core::stock::{CharacterId, LocationId, resolve};
use mop_esi::character_data::JobStatus;
use mop_sde::Sde;

use super::grouped;
use crate::Shared;
use crate::build::prices::age_text;
use crate::characters::short_names;
use crate::session::Source;
use crate::table::Table;
use crate::table::layout::ColumnLayout;
use crate::table::model::{Cell, Column, ColumnKind, Row, row_height};

/// The Item panel's title, on both the Build and the Assets pages.
const PANEL: &str = "Item";

/// One row of the Owned table: a character's units of the item in one place.
struct Holding {
    owner: String,
    place: String,
    units: u64,
    counted: u64,
}

/// One row of the Running jobs table.
struct Running {
    owner: String,
    place: String,
    units: u64,
    end: i64,
}

/// The most rows a table shows before it scrolls, on a screen with room for them.
const ROWS: u16 = 8;
/// About how tall the window is without the rows of its tables, and with its Running jobs table.
const AROUND_ROWS: f32 = 320.0;
const AROUND_JOBS: f32 = 50.0;

pub(super) fn show(ui: &mut Ui, cx: &mut Shared, type_id: TypeId) {
    let holdings = holdings(ui.ctx(), cx, type_id);
    let running = running(ui.ctx(), cx, type_id);
    let pulled = pulled_height(ui);
    let (owned_rows, job_rows) = row_caps(
        ui.ctx().content_rect().height(),
        row_height(cx.density),
        pulled,
        holdings.as_ref().map_or(0, Vec::len),
        running.as_ref().map_or(0, Vec::len),
    );
    owned(ui, cx, holdings, owned_rows);
    jobs(ui, cx, running, job_rows);
}

/// How far the player has dragged the window's bottom edge, in points, since the app started.
/// The window follows what it holds, so a drag changes how many rows its tables show.
fn pulled_height(ui: &Ui) -> f32 {
    let handles = Id::new(ui.layer_id()).with("edge_drag");
    let dragged = ["bottom", "right_bottom", "left_bottom"]
        .iter()
        .any(|side| {
            ui.ctx()
                .read_response(handles.with(*side))
                .is_some_and(|response| response.dragged())
        });
    let key = Id::new("item panel pulled");
    let mut pulled = ui.data(|data| data.get_temp::<f32>(key)).unwrap_or(0.0);
    if dragged {
        // Kept within one screen either way, so a long drag is not owed back.
        let screen = ui.ctx().content_rect().height();
        pulled = (pulled + ui.input(|input| input.pointer.delta().y)).clamp(-screen, screen);
        ui.data_mut(|data| data.insert_temp(key, pulled));
    }
    pulled
}

/// The most rows the Owned and the Running jobs tables show on a screen `screen` points tall, with
/// rows `row` points tall and the window dragged by `pulled`. Both tables together leave room for
/// the prices and the plans under them.
fn row_caps(screen: f32, row: f32, pulled: f32, owned: usize, jobs: usize) -> (usize, usize) {
    let around = if jobs == 0 {
        AROUND_ROWS
    } else {
        AROUND_ROWS + AROUND_JOBS
    };
    let room = rows_in(screen - around, row).max(2);
    // Dragged shorter, a table keeps at least one row; taller, it takes what the screen has.
    let wanted = if pulled < 0.0 {
        ROWS.saturating_sub(rows_in(-pulled, row)).max(1) // cannot go below 1
    } else {
        ROWS.saturating_add(rows_in(pulled, row)) // a screen holds far fewer than u16::MAX
    };
    let wanted = usize::from(wanted);
    let jobs_wanted = jobs.min(wanted);
    if owned.min(wanted).saturating_add(jobs_wanted) <= usize::from(room) {
        return (wanted, wanted);
    }
    // Too many for the screen: the jobs get up to half, the owned rows the rest. Both are at least
    // 1, and `room` is at least 2.
    let job_rows = jobs_wanted.min(usize::from(room / 2));
    let owned_rows = usize::from(room)
        .saturating_sub(job_rows)
        .min(wanted)
        .max(1);
    (owned_rows, job_rows.max(1))
}

/// How many whole rows `row` points tall fit in `height`.
fn rows_in(height: f32, row: f32) -> u16 {
    (1..=200u16)
        .take_while(|rows| f32::from(*rows) * row <= height)
        .last()
        .unwrap_or(0)
}

fn owned(ui: &mut Ui, cx: &mut Shared, holdings: Option<Vec<Holding>>, max_rows: usize) {
    ui.label(RichText::new("Owned").color(cx.style.mute));
    let Some(mut holdings) = holdings else {
        ui.label(RichText::new("Could not add up the stock.").color(cx.style.neg));
        return;
    };
    if holdings.is_empty() {
        ui.label(RichText::new("None owned.").color(cx.style.mute));
        return;
    }
    holdings.sort_by(|left, right| {
        right
            .units
            .cmp(&left.units)
            .then_with(|| left.owner.cmp(&right.owner))
            .then_with(|| left.place.cmp(&right.place))
    });

    let style = cx.style;
    let density = cx.density;
    let columns = vec![
        column("owner", "Character", ColumnKind::Text, OWNER_WIDTH),
        column("place", "Place", ColumnKind::Text, place_width(ui)),
        column("units", "Units", ColumnKind::Number, NUMBER_WIDTH),
        column("counted", "Counted", ColumnKind::Number, NUMBER_WIDTH),
    ];
    let owned_id = Id::new("item panel owned");
    ui.horizontal(|ui| {
        let response = ui.add(egui::Button::new("Columns"));
        let _shown = egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(200.0);
                crate::table::columns_menu(ui, &style, owned_id, &columns, &[]);
            });
    });
    let rows: Vec<Row> = holdings
        .iter()
        .enumerate()
        .map(|(index, holding)| Row {
            key: u64::try_from(index).unwrap_or(u64::MAX),
            depth: 0,
            cells: vec![
                Cell::text(&holding.owner),
                Cell::text(&holding.place),
                Cell::int(i128::from(holding.units), grouped(holding.units)),
                Cell::int(i128::from(holding.counted), grouped(holding.counted)),
            ],
        })
        .collect();
    let Some((units, counted)) = totals(&holdings) else {
        ui.label(RichText::new("Could not add up the stock.").color(cx.style.neg));
        return;
    };
    let footer = vec![
        Cell::text("Total"),
        Cell::text(""),
        Cell::int(i128::from(units), grouped(units)),
        Cell::int(i128::from(counted), grouped(counted)),
    ];
    // The Character cell's short name takes `&mut Shared`, so the table draws with its own style.
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let Some(holding) = usize::try_from(key).ok().and_then(|key| holdings.get(key)) else {
            return false;
        };
        match column {
            "owner" => short_names::label(ui, cx, holding.owner.as_str()),
            "place" => cut_label(ui, &holding.place),
            _ => false,
        }
    };
    Table::new(owned_id, &columns)
        .panel(Id::new(PANEL))
        .fill()
        .fit_rows(max_rows)
        .tight()
        .older_columns("columns.item_owned", ColumnLayout::from_hidden)
        .show_with(ui, &style, density, &rows, Some(&footer), &mut draw);
}

/// The units and the counted units over every holding, or `None` when the sum does not fit.
fn totals(holdings: &[Holding]) -> Option<(u64, u64)> {
    holdings
        .iter()
        .try_fold((0u64, 0u64), |(units, counted), holding| {
            Some((
                units.checked_add(holding.units)?,
                counted.checked_add(holding.counted)?,
            ))
        })
}

/// Units and counted units by character and place.
type Sums = BTreeMap<(CharacterId, LocationId), (u64, u64)>;

/// What was read for an item, kept while the item and the stock stay the same: adding up a large
/// stock or reading every recipe again on each frame makes the whole app slow.
#[derive(Clone)]
struct Kept<T> {
    key: (u64, Option<u64>, TypeId),
    value: T,
}

/// The value kept under `name` for this item, stock and game data, else what `read` gives now.
fn kept<T: Clone + Send + Sync + 'static>(
    ctx: &Context,
    cx: &Shared,
    name: &'static str,
    type_id: TypeId,
    read: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let id = Id::new(name);
    let game_data = cx.sde.as_ref().map(Sde::opened);
    let key = (cx.session.stock_revision(), game_data, type_id);
    let held = ctx.data(|data| data.get_temp::<Kept<T>>(id));
    if let Some(held) = held.filter(|held| held.key == key) {
        return Some(held.value);
    }
    let value = read()?;
    let stored = Kept {
        key,
        value: value.clone(),
    };
    ctx.data_mut(|data| data.insert_temp(id, stored));
    Some(value)
}

/// The units of the item by character and place, or `None` when a sum does not fit.
fn sums(cx: &Shared, type_id: TypeId) -> Option<Sums> {
    let mut sums = Sums::new();
    for row in resolve(&cx.session.stock()).assets {
        if row.asset.type_id != type_id || row.asset.quantity == 0 {
            continue;
        }
        let sum = sums.entry((row.character_id, row.place)).or_insert((0, 0));
        sum.0 = sum.0.checked_add(row.asset.quantity)?;
        if row.counts_as_stock {
            sum.1 = sum.1.checked_add(row.asset.quantity)?;
        }
    }
    Some(sums)
}

/// The holdings of the item: one per character and place, from the stock the pages count.
fn holdings(ctx: &Context, cx: &Shared, type_id: TypeId) -> Option<Vec<Holding>> {
    let sde = cx.sde.as_ref();
    let sums = kept(ctx, cx, "item panel sums", type_id, || sums(cx, type_id))?;
    Some(
        sums.into_iter()
            .map(|((character, place), (units, counted))| Holding {
                owner: owner_name(cx, character),
                place: cx.session.place_label(place, sde),
                units,
                counted,
            })
            .collect(),
    )
}

/// The login's name for a login character. Otherwise jEve's name with ` (jEve)` after it.
fn owner_name(cx: &Shared, character: CharacterId) -> String {
    if let Ok(id) = u64::try_from(character)
        && matches!(cx.session.source(id), Some(Source::Login))
        && let Some(login) = cx.session.characters().iter().find(|saved| saved.id == id)
    {
        return login.name.clone();
    }
    let jeve = cx.session.jeve().and_then(|jeve| {
        jeve.characters
            .iter()
            .find(|held| held.character_id == character)
    });
    match jeve {
        Some(held) => format!("{} (jEve)", held.name),
        None => character.to_string(),
    }
}

/// The running jobs of every login character that make the item: status Active, Paused or Ready.
/// Hidden when there are none.
fn jobs(ui: &mut Ui, cx: &mut Shared, running: Option<Vec<Running>>, max_rows: usize) {
    let Some(jobs) = running else {
        ui.label(RichText::new("Could not add up the running jobs.").color(cx.style.neg));
        return;
    };
    if jobs.is_empty() {
        return;
    }
    let now = (cx.clock)();
    ui.label(RichText::new("Running jobs").color(cx.style.mute));
    let columns = [
        column("owner", "Character", ColumnKind::Text, OWNER_WIDTH),
        column("place", "Place", ColumnKind::Text, place_width(ui)),
        column("units", "Units", ColumnKind::Number, NUMBER_WIDTH),
        column("ends", "Ends", ColumnKind::Text, NUMBER_WIDTH),
    ];
    let rows: Vec<Row> = jobs
        .iter()
        .enumerate()
        .map(|(index, job)| Row {
            key: u64::try_from(index).unwrap_or(u64::MAX),
            depth: 0,
            cells: vec![
                Cell::text(&job.owner),
                Cell::text(&job.place),
                Cell::int(i128::from(job.units), grouped(job.units)),
                Cell::text(ends_text(job.end, now)),
            ],
        })
        .collect();
    // The Character cell's short name takes `&mut Shared`, so the table draws with its own style.
    let style = cx.style;
    let density = cx.density;
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let Some(job) = usize::try_from(key).ok().and_then(|key| jobs.get(key)) else {
            return false;
        };
        match column {
            "owner" => short_names::label(ui, cx, job.owner.as_str()),
            "place" => cut_label(ui, &job.place),
            _ => false,
        }
    };
    Table::new(Id::new("item panel jobs"), &columns)
        .panel(Id::new(PANEL))
        .fill()
        .fit_rows(max_rows)
        .tight()
        .show_with(ui, &style, density, &rows, None, &mut draw);
}

/// When a job ends: `in <age>`, or `ready` once the end time has passed.
fn ends_text(end: i64, now: i64) -> String {
    match end.checked_sub(now) {
        Some(left) if left > 0 => format!("in {}", age_text(left)),
        _ => "ready".to_owned(),
    }
}

/// The running jobs for the item, or `None` when the recipe or a units count does not work out.
fn running(ctx: &Context, cx: &Shared, type_id: TypeId) -> Option<Vec<Running>> {
    let mut found = Vec::new();
    for character in cx.session.characters() {
        let Some(fetched) = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.jobs.as_ref())
        else {
            continue;
        };
        for job in &fetched.data {
            let running = matches!(
                job.status,
                JobStatus::Active | JobStatus::Paused | JobStatus::Ready
            );
            if running && job.product_type_id == Some(type_id) {
                found.push((character.name.as_str(), job));
            }
        }
    }
    if found.is_empty() {
        return Some(Vec::new());
    }
    let sde = cx.sde.as_ref()?;
    let output = kept(ctx, cx, "item panel output per run", type_id, || {
        Some(sde.recipe_book().ok()?.get(type_id)?.output_per_run)
    })?;
    found
        .into_iter()
        .map(|(owner, job)| {
            Some(Running {
                owner: owner.to_owned(),
                place: cx.session.place_label(job.facility_id, Some(sde)),
                units: u64::from(job.runs).checked_mul(output)?,
                end: job.end,
            })
        })
        .collect()
}

/// A cell's text cut to the column with `…`; hovering it shows the whole text.
fn cut_label(ui: &mut Ui, text: &str) -> bool {
    ui.add(Label::new(text).selectable(false).truncate());
    true
}

const OWNER_WIDTH: f32 = 140.0;
const NUMBER_WIDTH: f32 = 80.0;
/// The least width of the Place column; in a wider window it takes what the others leave.
const PLACE_WIDTH: f32 = 120.0;

fn place_width(ui: &Ui) -> f32 {
    (ui.available_width() - OWNER_WIDTH - 2.0 * NUMBER_WIDTH).max(PLACE_WIDTH)
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}
