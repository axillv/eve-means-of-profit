//! The Market data section of the Settings page: the daily sales history's regions and keep
//! period, the ages at which the Markets header marks data stale, and the disk room it takes. The
//! store is read when the section opens, after its own changes, every ten seconds while it stays
//! open and when a sales history run ends.

use std::collections::BTreeMap;

use egui::{
    Align, CornerRadius, CursorIcon, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, WidgetType, pos2, vec2,
};
use egui_phosphor::regular::X;
use mop_sde::Sde;
use mop_store::{Store, StoreError};

use super::parts;
use crate::Shared;
use crate::kit::cards::{FormRows, dialog_form_card};
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_small_button};
use crate::markets;
use crate::orders::rows::utc_text;
use crate::status::Notice;
use crate::theme::{Style, height, space, text};

/// The width the `Keep` dropdown takes, in points.
const KEEP_WIDTH: f32 = 120.0;
/// The most regions the region search offers.
const REGION_SEARCH_LIMIT: usize = 10;
/// The bytes one stored sales history row takes, measured on a busy day.
const DAY_ROW_BYTES: u64 = 37;
/// The three choices the `Keep` dropdown offers, as days and their words.
const KEEP_CHOICES: [(i64, &str); 3] = [(90, "90 days"), (365, "1 year"), (730, "2 years")];
/// The most a saved price or order book age may be, in minutes.
const MAX_AGE_MINUTES: i64 = 1_440;
/// The most a saved sales history age may be, in days.
const MAX_HISTORY_DAYS: i64 = 30;
/// The panel reads the store again after this many seconds, so new rows show up.
const RELOAD_SECS: i64 = 10;

const KEY_KEEP_DAYS: &str = "market_data.keep_days";
const KEY_ALL_REGIONS: &str = "market_data.all_regions";
const KEY_EXTRA_REGIONS: &str = "market_data.extra_regions";
const KEY_PRICE_LIMIT: &str = "market_data.price_limit_min";
const KEY_BOOK_LIMIT: &str = "market_data.book_limit_min";
const KEY_HISTORY_LIMIT: &str = "market_data.history_limit_days";
const KEY_UPDATED_AT: &str = "market_data.updated_at";
const KEY_ROWS_PER_DAY: &str = "market_data.rows_per_day";

/// The saved Market data choices. `updated_at` and `rows_per_day` are written by the daily download
/// and only read here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MarketData {
    pub(crate) keep_days: i64,
    pub(crate) all_regions: bool,
    pub(crate) price_limit_min: i64,
    pub(crate) book_limit_min: i64,
    pub(crate) history_limit_days: i64,
    pub(crate) extra_regions: Vec<u32>,
    pub(crate) updated_at: Option<i64>,
    pub(crate) rows_per_day: Option<u64>,
}

impl Default for MarketData {
    fn default() -> Self {
        Self {
            keep_days: 365,
            all_regions: false,
            price_limit_min: 30,
            book_limit_min: 15,
            history_limit_days: 2,
            extra_regions: Vec::new(),
            updated_at: None,
            rows_per_day: None,
        }
    }
}

/// One hub region's chip: its name and the short names of its hub places, each once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HubRegion {
    region_id: u32,
    name: String,
    stations: Vec<String>,
}

/// What the panel keeps between frames.
#[derive(Debug, Default)]
pub(crate) struct Panel {
    snapshot: Option<Snapshot>,
    filled: bool,
    prices: String,
    books: String,
    history: String,
    prices_error: Option<String>,
    books_error: Option<String>,
    history_error: Option<String>,
    region_search: parts::Search,
    was_running: bool,
}

/// What the section read from the store and the game data.
#[derive(Debug, Clone)]
struct Snapshot {
    data: MarketData,
    hubs: Vec<HubRegion>,
    extras: Vec<(u32, String)>,
    rows: Result<u64, String>,
    at: i64,
}

impl Panel {
    /// Reads the store again the next time the section draws. The text being typed stays.
    pub(crate) fn refresh(&mut self) {
        self.snapshot = None;
    }
}

/// What one number field changes.
struct Field {
    label: &'static str,
    key: &'static str,
    unit: &'static str,
    /// The unit as the red line names it, in full.
    unit_words: &'static str,
    low: i64,
    high: i64,
    saved: i64,
}

/// Saves the panel asks the store for this frame.
#[derive(Default)]
struct Saves {
    keep: Option<i64>,
    all_regions: Option<bool>,
    extras: Option<Vec<u32>>,
    ages: Vec<(&'static str, i64)>,
}

/// What the Updated row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Updated {
    text: String,
    tone: UpdatedTone,
    hover: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdatedTone {
    Text,
    Mute,
    Stale,
}

/// Reads the saved choices. A value that cannot be used gives one error naming its key, is cleared
/// so the notice cannot repeat, and leaves the default in its place.
pub(crate) fn load(store: &mut Store, notices: &mut Vec<Notice>) -> MarketData {
    let default = MarketData::default();
    MarketData {
        keep_days: read_keep_days(store, notices).unwrap_or(default.keep_days),
        all_regions: read_flag(store, notices, KEY_ALL_REGIONS, default.all_regions),
        price_limit_min: read_whole(
            store,
            notices,
            KEY_PRICE_LIMIT,
            default.price_limit_min,
            1,
            MAX_AGE_MINUTES,
        ),
        book_limit_min: read_whole(
            store,
            notices,
            KEY_BOOK_LIMIT,
            default.book_limit_min,
            1,
            MAX_AGE_MINUTES,
        ),
        history_limit_days: read_whole(
            store,
            notices,
            KEY_HISTORY_LIMIT,
            default.history_limit_days,
            1,
            MAX_HISTORY_DAYS,
        ),
        extra_regions: read_extra_regions(store, notices),
        updated_at: read_optional(store, notices, KEY_UPDATED_AT),
        rows_per_day: read_optional(store, notices, KEY_ROWS_PER_DAY),
    }
}

/// The region ids the player added to the daily sales history, skipping any that do not parse.
pub(crate) fn extra_regions(store: &mut Store) -> Result<Vec<u32>, StoreError> {
    Ok(store
        .setting(KEY_EXTRA_REGIONS)?
        .map_or_else(Vec::new, |text| parse_extra_regions(&text)))
}

/// The ids a saved `market_data.extra_regions` value names, in order, without repeats. Parts that
/// do not parse are skipped.
fn parse_extra_regions(text: &str) -> Vec<u32> {
    let mut regions: Vec<u32> = Vec::new();
    for part in text.split(',') {
        if let Ok(region) = part.trim().parse::<u32>()
            && !regions.contains(&region)
        {
            regions.push(region);
        }
    }
    regions
}

/// Reads the extra regions, showing a notice when the store cannot be read.
fn read_extra_regions(store: &mut Store, notices: &mut Vec<Notice>) -> Vec<u32> {
    stored(store, notices, KEY_EXTRA_REGIONS)
        .map_or_else(Vec::new, |text| parse_extra_regions(&text))
}

/// Draws the three cards of the Market data section.
pub(crate) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let now = (cx.clock)();
    let running = markets::history_import::running(ui.ctx());
    let ended = panel.was_running && !running;
    panel.was_running = running;
    let stale = ended
        || panel.snapshot.as_ref().is_none_or(|snapshot| {
            now.checked_sub(snapshot.at)
                .is_none_or(|age| age >= RELOAD_SECS)
        });
    if stale {
        load_snapshot(panel, cx, now);
    }
    let Some(snapshot) = panel.snapshot.clone() else {
        return;
    };
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    if !panel.filled {
        panel.filled = true;
        panel.prices = fmt::field(&snapshot.data.price_limit_min.to_string(), sep);
        panel.books = fmt::field(&snapshot.data.book_limit_min.to_string(), sep);
        panel.history = fmt::field(&snapshot.data.history_limit_days.to_string(), sep);
    }
    let mut saves = Saves::default();
    let mut update_clicked = false;
    sales_card(
        ui,
        &style,
        cx.sde.as_ref(),
        panel,
        &snapshot,
        running,
        &mut saves,
        &mut update_clicked,
    );
    ui.add_space(space::M);
    age_card(ui, &style, panel, &snapshot, sep, &mut saves);
    ui.add_space(space::M);
    disk_card(ui, &style, &snapshot);
    if update_clicked {
        markets::history_import::request(ui.ctx());
    }
    if apply_saves(&mut saves, cx) {
        panel.snapshot = None;
    }
}

/// Reads the snapshot: the saved choices, the hub regions and extra regions, and the stored rows.
fn load_snapshot(panel: &mut Panel, cx: &mut Shared, now: i64) {
    let data = load(&mut cx.store, &mut cx.notices);
    let hubs = hub_regions(cx);
    let extra_ids: Vec<u32> = data
        .extra_regions
        .iter()
        .copied()
        .filter(|region| !hubs.iter().any(|hub| hub.region_id == *region))
        .collect();
    let names = region_names(cx.sde.as_ref(), &extra_ids);
    let extras: Vec<(u32, String)> = extra_ids
        .iter()
        .filter_map(|id| names.get(id).map(|name| (*id, name.clone())))
        .collect();
    let rows = cx
        .store
        .day_history_rows()
        .map_err(|error| error.to_string());
    panel.snapshot = Some(Snapshot {
        data,
        hubs,
        extras,
        rows,
        at: now,
    });
}

/// The names of the regions with these ids. A region the game data does not name is left out.
pub(super) fn region_names(sde: Option<&Sde>, ids: &[u32]) -> BTreeMap<u32, String> {
    ids.iter()
        .filter_map(|id| Some((*id, sde?.region_name(*id).ok().flatten()?)))
        .collect()
}

/// The first card: the daily sales history's regions, keep period and last update.
#[expect(
    clippy::too_many_arguments,
    reason = "the card's data, panel, shared state and the saves it collects"
)]
fn sales_card(
    ui: &mut Ui,
    style: &Style,
    sde: Option<&Sde>,
    panel: &mut Panel,
    snapshot: &Snapshot,
    running: bool,
    saves: &mut Saves,
    update_clicked: &mut bool,
) {
    let data = &snapshot.data;
    let mut picked = None;
    let mut removed = None;
    dialog_form_card(ui, style, "Sales history", |rows| {
        regions_row(
            rows,
            style,
            snapshot,
            &mut panel.region_search,
            sde,
            &mut picked,
            &mut removed,
        );
        rows.narrow("Keep", |ui| {
            let options: Vec<(i64, String)> = KEEP_CHOICES
                .iter()
                .map(|(days, words)| (*days, (*words).to_owned()))
                .collect();
            if let Some(days) = parts::dropdown(
                ui,
                style,
                "Keep",
                KEEP_WIDTH,
                Some(data.keep_days),
                "1 year",
                &options,
            ) && days != data.keep_days
            {
                saves.keep = Some(days);
            }
        });
        rows.narrow("All regions", |ui| {
            if parts::check(ui, style, "All regions", "On", data.all_regions) {
                saves.all_regions = Some(!data.all_regions);
            }
            ui.add_space(space::M);
            parts::mute(ui, style, "every item, more disk space");
        });
        rows.narrow("Updated", |ui| {
            let updated = updated_view(
                data.updated_at,
                markets::history_import::progress(ui.ctx()),
                markets::history_import::failure(ui.ctx()).as_deref(),
            );
            let color = match updated.tone {
                UpdatedTone::Text => style.text,
                UpdatedTone::Mute => style.mute,
                UpdatedTone::Stale => style.stale,
            };
            let response = ui.label(
                RichText::new(updated.text)
                    .font(text::BODY.font())
                    .color(color),
            );
            if let Some(reason) = updated.hover {
                response.on_hover_text(reason);
            }
            parts::from_right(ui, |ui| {
                let clicked = ui
                    .add_enabled_ui(!running, |ui| parts::small(ui, style, "Update"))
                    .inner;
                if clicked && !running {
                    *update_clicked = true;
                }
            });
        });
    });
    if let Some((id, _name)) = picked {
        if !data.extra_regions.contains(&id) {
            let mut ids = data.extra_regions.clone();
            ids.push(id);
            saves.extras = Some(ids);
        }
        panel.region_search = parts::Search::default();
    }
    if let Some(id) = removed {
        let ids: Vec<u32> = data
            .extra_regions
            .iter()
            .copied()
            .filter(|held| *held != id)
            .collect();
        saves.extras = Some(ids);
    }
}

/// The Regions row: one chip per hub region or extra region, wrapping when the window is narrow,
/// then the button that searches for another region. With all regions chosen it is one chip.
fn regions_row(
    rows: &mut FormRows<'_>,
    style: &Style,
    snapshot: &Snapshot,
    search: &mut parts::Search,
    sde: Option<&Sde>,
    picked: &mut Option<(u32, String)>,
    removed: &mut Option<u32>,
) {
    wrapped_row(rows, style, "Regions", |ui| {
        if snapshot.data.all_regions {
            region_chip(ui, style, "All regions", &[], false);
            return;
        }
        for hub in &snapshot.hubs {
            region_chip(ui, style, &hub.name, &hub.stations, false);
        }
        for (id, name) in &snapshot.extras {
            if region_chip(ui, style, name, &[], true) {
                *removed = Some(*id);
            }
        }
        let button = add_small_button(ui, style, "+ Region", ButtonKind::Plain);
        let mut find = |query: &str| match sde {
            Some(sde) => sde
                .search_regions(query, REGION_SEARCH_LIMIT)
                .map_err(|error| format!("Could not search the regions: {error}")),
            None => Ok(Vec::new()),
        };
        if let Some(found) = parts::search_popup(
            style,
            &button,
            "Region",
            crate::theme::width::POPOVER,
            search,
            &mut find,
        ) {
            *picked = Some(found);
        }
    });
}

/// A form row whose content wraps when the row is not wide enough, growing downwards.
fn wrapped_row(rows: &mut FormRows<'_>, style: &Style, label: &str, content: impl FnOnce(&mut Ui)) {
    let ui = rows.ui();
    let width = ui.available_width();
    let left = ui.cursor().left();
    ui.allocate_ui_with_layout(
        vec2(width, height::FORM_ROW),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(space::L);
            ui.allocate_ui_with_layout(
                vec2(crate::kit::cards::NARROW_LABEL, height::FORM_ROW),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(crate::kit::cards::NARROW_LABEL);
                    ui.label(
                        RichText::new(label)
                            .font(text::BODY.font())
                            .color(style.mute),
                    );
                },
            );
            ui.add_space(space::M);
            let right =
                (width - space::L - crate::kit::cards::NARROW_LABEL - space::M - space::L).max(0.0);
            ui.allocate_ui_with_layout(
                vec2(right, height::FORM_ROW),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(space::S, space::S);
                        content(ui);
                    });
                },
            );
            ui.add_space(space::L);
        },
    );
    let bottom = ui.cursor().top();
    ui.painter().hline(
        left..=left + width,
        bottom - 0.5,
        Stroke::new(1.0, style.row),
    );
}

/// One region chip: the region's name in grey, its hubs' short names after it, and when the player
/// added the region a small remove mark at the end. Returns whether the remove mark was clicked.
fn region_chip(
    ui: &mut Ui,
    style: &Style,
    region: &str,
    stations: &[String],
    removable: bool,
) -> bool {
    let font = text::LABEL.font();
    let region_galley = ui
        .painter()
        .layout_no_wrap(region.to_owned(), font.clone(), style.mute);
    let region_size = region_galley.size();
    let stations_text = stations.join(", ");
    let stations_galley =
        ui.painter()
            .layout_no_wrap(stations_text.clone(), font.clone(), style.text);
    let stations_size = stations_galley.size();
    let mark_galley = ui.painter().layout_no_wrap(X.to_owned(), font, style.mute);
    let mark_size = mark_galley.size();
    let pad = space::S;
    let gap = space::S;
    let mut width = 2.0 * pad + region_size.x;
    let has_stations = !stations_text.is_empty();
    if has_stations {
        width += gap + stations_size.x;
    }
    if removable {
        width += gap + mark_size.x;
    }
    let (rect, response) = ui.allocate_exact_size(vec2(width, height::COMPACT), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(style.control_radius),
        style.bg,
        Stroke::new(1.0, style.line),
        StrokeKind::Inside,
    );
    let y = rect.center().y;
    let mut x = rect.left() + pad;
    let region_rect = Rect::from_min_size(pos2(x, y - region_size.y / 2.0), region_size);
    ui.painter()
        .galley(region_rect.min, region_galley, style.mute);
    x += region_size.x;
    if has_stations {
        x += gap;
        let stations_rect = Rect::from_min_size(pos2(x, y - stations_size.y / 2.0), stations_size);
        ui.painter()
            .galley(stations_rect.min, stations_galley, style.text);
        ui.interact(stations_rect, response.id.with("stations"), Sense::hover())
            .widget_info(|| {
                WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), stations_text.as_str())
            });
        x += stations_size.x;
    }
    if has_stations {
        ui.interact(region_rect, response.id.with("region"), Sense::hover())
            .widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), region));
    }
    let mut removed = false;
    if removable {
        x += gap;
        let mark_rect = Rect::from_min_size(pos2(x, y - mark_size.y / 2.0), mark_size);
        let mark = ui
            .interact(mark_rect, response.id.with("remove"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let name = format!("Remove {region}");
        mark.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name.as_str())
        });
        let color = if mark.hovered() {
            style.accent
        } else {
            style.mute
        };
        ui.painter().galley(mark_rect.min, mark_galley, color);
        if mark.clicked() {
            removed = true;
        }
    }
    let combined = if has_stations {
        format!("{region} {stations_text}")
    } else {
        region.to_owned()
    };
    response
        .widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), combined.as_str()));
    removed
}

/// The Updated row's value: the day a run is fetching, a failed run, the saved time or not yet.
fn updated_view(
    updated_at: Option<i64>,
    progress: Option<(usize, usize)>,
    failure: Option<&str>,
) -> Updated {
    if let Some((day, total)) = progress {
        return Updated {
            text: format!("Day {day} of {total}"),
            tone: UpdatedTone::Text,
            hover: None,
        };
    }
    if let Some(reason) = failure {
        return Updated {
            text: "Failed".to_owned(),
            tone: UpdatedTone::Stale,
            hover: Some(reason.to_owned()),
        };
    }
    match updated_at {
        Some(at) => Updated {
            text: utc_text(at),
            tone: UpdatedTone::Text,
            hover: None,
        },
        None => Updated {
            text: "Not yet".to_owned(),
            tone: UpdatedTone::Mute,
            hover: None,
        },
    }
}

/// The second card: how old a price, an order book or a sales history day may be before it is
/// marked stale.
fn age_card(
    ui: &mut Ui,
    style: &Style,
    panel: &mut Panel,
    snapshot: &Snapshot,
    sep: Separators,
    saves: &mut Saves,
) {
    let data = &snapshot.data;
    dialog_form_card(ui, style, "Stale after", |rows| {
        let prices = Field {
            label: "Prices",
            key: KEY_PRICE_LIMIT,
            unit: "min",
            unit_words: "minutes",
            low: 1,
            high: MAX_AGE_MINUTES,
            saved: data.price_limit_min,
        };
        age_row(
            rows,
            style,
            &prices,
            &mut panel.prices,
            &mut panel.prices_error,
            sep,
            saves,
        );
        let books = Field {
            label: "Order books",
            key: KEY_BOOK_LIMIT,
            unit: "min",
            unit_words: "minutes",
            low: 1,
            high: MAX_AGE_MINUTES,
            saved: data.book_limit_min,
        };
        age_row(
            rows,
            style,
            &books,
            &mut panel.books,
            &mut panel.books_error,
            sep,
            saves,
        );
        let history = Field {
            label: "Sales history",
            key: KEY_HISTORY_LIMIT,
            unit: "days",
            unit_words: "days",
            low: 1,
            high: MAX_HISTORY_DAYS,
            saved: data.history_limit_days,
        };
        age_row(
            rows,
            style,
            &history,
            &mut panel.history,
            &mut panel.history_error,
            sep,
            saves,
        );
    });
}

/// One age field: shows its error beside it, and asks to save when the field is left.
fn age_row(
    rows: &mut FormRows<'_>,
    style: &Style,
    field: &Field,
    text: &mut String,
    error: &mut Option<String>,
    sep: Separators,
    saves: &mut Saves,
) {
    let parsed =
        parse_whole_i64(text, sep).filter(|value| (field.low..=field.high).contains(value));
    *error = match parsed {
        Some(_) => None,
        None => Some(format!(
            "{}: enter whole {} from {} to {}.",
            field.label,
            field.unit_words,
            field.low,
            fmt::field(&field.high.to_string(), sep)
        )),
    };
    let response = parts::number_row(rows, style, field.label, text, field.unit, error.as_deref());
    if parts::committed(response.as_ref())
        && let Some(value) = parsed
        && value != field.saved
    {
        saves.ages.push((field.key, value));
    }
}

/// The third card: the room the sales history takes now and the most these settings allow.
fn disk_card(ui: &mut Ui, style: &Style, snapshot: &Snapshot) {
    let sep = numbers::style(ui.ctx()).separators;
    dialog_form_card(ui, style, "Disk space", |rows| {
        rows.narrow("Now", |ui| match &snapshot.rows {
            Ok(rows) => match rows.checked_mul(DAY_ROW_BYTES) {
                Some(bytes) => {
                    parts::value(ui, style, &parts::sized(&size_text(bytes), sep));
                }
                None => {
                    parts::mute(ui, style, fmt::MISSING);
                }
            },
            Err(error) => {
                ui.label(
                    RichText::new(error.as_str())
                        .font(text::BODY.font())
                        .color(style.neg),
                );
            }
        });
        rows.narrow("At most", |ui| {
            let now = snapshot
                .rows
                .as_ref()
                .ok()
                .and_then(|rows| rows.checked_mul(DAY_ROW_BYTES));
            let planned = snapshot
                .data
                .rows_per_day
                .and_then(|per_day| planned_bytes(per_day, snapshot.data.keep_days));
            match planned.map(|future| now.map_or(future, |bytes| future.max(bytes))) {
                Some(bytes) => {
                    parts::value(ui, style, &parts::sized(&size_text(bytes), sep));
                }
                None => {
                    parts::mute(ui, style, fmt::MISSING);
                }
            }
        });
    });
}

/// Saves the values the cards collected, returning whether any was saved.
fn apply_saves(saves: &mut Saves, cx: &mut Shared) -> bool {
    let mut changed = false;
    if let Some(days) = saves.keep
        && save_text(
            &mut cx.store,
            &mut cx.notices,
            KEY_KEEP_DAYS,
            &days.to_string(),
        )
    {
        changed = true;
    }
    if let Some(on) = saves.all_regions {
        let value = if on { "1" } else { "0" };
        if save_text(&mut cx.store, &mut cx.notices, KEY_ALL_REGIONS, value) {
            changed = true;
        }
    }
    if let Some(ids) = &saves.extras
        && save_extra_regions(&mut cx.store, &mut cx.notices, ids)
    {
        changed = true;
    }
    for (key, value) in saves.ages.drain(..) {
        if save_text(&mut cx.store, &mut cx.notices, key, &value.to_string()) {
            changed = true;
        }
    }
    changed
}

/// Saves the extra region ids joined with commas; an empty list clears the setting.
fn save_extra_regions(store: &mut Store, notices: &mut Vec<Notice>, ids: &[u32]) -> bool {
    if ids.is_empty() {
        match store.clear_setting(KEY_EXTRA_REGIONS) {
            Ok(()) => true,
            Err(error) => {
                notices.push(Notice::error(format!(
                    "Market data: could not clear {KEY_EXTRA_REGIONS}: {error}"
                )));
                false
            }
        }
    } else {
        let text = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        save_text(store, notices, KEY_EXTRA_REGIONS, &text)
    }
}

/// The saved hubs' From and To, or the old Main run route's two stations when no hub is saved.
fn saved_hub_stations(store: &mut Store) -> Result<Vec<i64>, StoreError> {
    let hubs = store.hubs()?;
    if hubs.is_empty() {
        let setup = store.trade_route_setup("Main run")?;
        return Ok(vec![setup.from_station, setup.to_station]);
    }
    let mut stations = Vec::new();
    for hub in hubs {
        stations.push(hub.from_station);
        stations.push(hub.to_station);
    }
    Ok(stations)
}

/// Every saved hub's places grouped by region, each region once in the order first seen, with its
/// places' short names each once. A structure uses its known system's region. Without hubs, the
/// old Main run route. A place the game data does not name is left out.
fn hub_regions(cx: &mut Shared) -> Vec<HubRegion> {
    let firsts =
        match markets::history_import::route_places(&mut cx.store, cx.sde.as_ref(), &cx.session) {
            Ok(places) => places,
            Err(error) => {
                cx.notices.push(Notice::error(format!(
                    "Market data: could not read the saved hubs: {error}"
                )));
                return Vec::new();
            }
        };
    let mut regions: Vec<HubRegion> = Vec::new();
    for place in &firsts {
        let label = cx.session.place_label(place.place, cx.sde.as_ref());
        regions.push(HubRegion {
            region_id: place.region_id,
            name: place.region_name.clone(),
            stations: vec![markets::short_station(&label)],
        });
    }
    let stations = match saved_hub_stations(&mut cx.store) {
        Ok(stations) => stations,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Market data: could not read the saved hubs: {error}"
            )));
            return Vec::new();
        }
    };
    let Some(sde) = cx.sde.as_ref() else {
        return Vec::new();
    };
    for place in stations {
        let Some(system_id) = markets::freight::place_system(place, Some(sde), &cx.session) else {
            continue;
        };
        let Ok(Some(system)) = sde.system(system_id) else {
            continue;
        };
        let label = cx.session.place_label(place, Some(sde));
        let station = markets::short_station(&label);
        if let Some(region) = regions
            .iter_mut()
            .find(|region| region.region_id == system.region_id)
        {
            if !region.stations.contains(&station) {
                region.stations.push(station);
            }
        } else {
            regions.push(HubRegion {
                region_id: system.region_id,
                name: system.region_name,
                stations: vec![station],
            });
        }
    }
    regions
}

/// The rows a day times the days kept, times a row's bytes, when none of it overflows.
fn planned_bytes(rows_per_day: u64, keep_days: i64) -> Option<u64> {
    let keep = u64::try_from(keep_days).ok()?;
    rows_per_day.checked_mul(keep)?.checked_mul(DAY_ROW_BYTES)
}

/// A size in decimal units, one decimal dropped when it is zero.
pub(super) fn size_text(bytes: u64) -> String {
    const KB: u64 = 1_000;
    const MB: u64 = 1_000_000;
    const GB: u64 = 1_000_000_000;
    if bytes < KB {
        return format!("{bytes} B");
    }
    let (unit, label) = if bytes >= GB {
        (GB, "GB")
    } else if bytes >= MB {
        (MB, "MB")
    } else {
        (KB, "kB")
    };
    let tenths = u128::from(bytes) * 10 / u128::from(unit);
    let whole = tenths / 10;
    let part = tenths % 10;
    if part == 0 {
        format!("{whole} {label}")
    } else {
        format!("{whole}.{part} {label}")
    }
}

/// A whole number typed with the player's separators, without a decimal part.
fn parse_whole_i64(text: &str, sep: Separators) -> Option<i64> {
    fmt::whole(text, sep).and_then(|value| i64::try_from(value).ok())
}

/// The saved text under `key`, or `None` when none was saved. A read that fails shows a notice.
fn stored(store: &mut Store, notices: &mut Vec<Notice>, key: &str) -> Option<String> {
    match store.setting(key) {
        Ok(value) => value,
        Err(error) => {
            notices.push(Notice::error(format!(
                "Market data: could not read {key}: {error}"
            )));
            None
        }
    }
}

/// Clears a saved value that cannot be used and says which key it was.
fn bad_value(store: &mut Store, notices: &mut Vec<Notice>, key: &str) {
    if let Err(error) = store.clear_setting(key) {
        notices.push(Notice::error(format!(
            "Market data: could not clear {key}: {error}"
        )));
    }
    notices.push(Notice::error(format!(
        "Market data: {key} has a value this page cannot use; using the default."
    )));
}

/// A saved whole number from `low` to `high`, or the default when it is missing or bad.
fn read_whole(
    store: &mut Store,
    notices: &mut Vec<Notice>,
    key: &str,
    default: i64,
    low: i64,
    high: i64,
) -> i64 {
    let Some(text) = stored(store, notices, key) else {
        return default;
    };
    match text.parse::<i64>() {
        Ok(value) if (low..=high).contains(&value) => value,
        _ => {
            bad_value(store, notices, key);
            default
        }
    }
}

/// A saved keep choice, or `None` when it is missing or bad.
fn read_keep_days(store: &mut Store, notices: &mut Vec<Notice>) -> Option<i64> {
    let text = stored(store, notices, KEY_KEEP_DAYS)?;
    match text.parse::<i64>() {
        Ok(value) if KEEP_CHOICES.iter().any(|(days, _)| *days == value) => Some(value),
        _ => {
            bad_value(store, notices, KEY_KEEP_DAYS);
            None
        }
    }
}

/// A saved on or off switch, or the default when it is missing or bad.
fn read_flag(store: &mut Store, notices: &mut Vec<Notice>, key: &str, default: bool) -> bool {
    let Some(text) = stored(store, notices, key) else {
        return default;
    };
    match text.as_str() {
        "1" => true,
        "0" => false,
        _ => {
            bad_value(store, notices, key);
            default
        }
    }
}

/// A saved number the page only reads, or `None` when it is missing or bad.
fn read_optional<T: std::str::FromStr>(
    store: &mut Store,
    notices: &mut Vec<Notice>,
    key: &str,
) -> Option<T> {
    let text = stored(store, notices, key)?;
    match text.parse::<T>() {
        Ok(value) => Some(value),
        Err(_) => {
            bad_value(store, notices, key);
            None
        }
    }
}

/// Saves a value, showing a notice when it cannot be saved. Returns whether it was saved.
fn save_text(store: &mut Store, notices: &mut Vec<Notice>, key: &str, value: &str) -> bool {
    match store.set_setting(key, value) {
        Ok(()) => true,
        Err(error) => {
            notices.push(Notice::error(format!(
                "Market data: could not save {key}: {error}"
            )));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        KEY_EXTRA_REGIONS, UpdatedTone, parse_extra_regions, parse_whole_i64, planned_bytes,
        size_text, updated_view,
    };
    use crate::kit::fmt::Separators;

    const NOW: i64 = 1_000_000;

    #[test]
    fn the_updated_value_names_the_day_a_run_fetches_or_why_it_failed() {
        let not_yet = updated_view(None, None, None);
        assert_eq!(not_yet.text, "Not yet");
        assert_eq!(not_yet.tone, UpdatedTone::Mute);
        assert_eq!(not_yet.hover, None);

        let saved = updated_view(Some(NOW - 3_600), None, None);
        assert_eq!(saved.text, "1970-01-12 12:46");
        assert_eq!(saved.tone, UpdatedTone::Text);

        let running = updated_view(Some(NOW - 3_600), Some((3, 365)), None);
        assert_eq!(running.text, "Day 3 of 365");
        assert_eq!(running.tone, UpdatedTone::Text);

        let failed = updated_view(None, None, Some("ESI answered with status 500"));
        assert_eq!(failed.text, "Failed");
        assert_eq!(failed.tone, UpdatedTone::Stale);
        assert_eq!(
            failed.hover.as_deref(),
            Some("ESI answered with status 500")
        );
    }

    #[test]
    fn extra_regions_skip_parts_that_do_not_parse() {
        assert_eq!(KEY_EXTRA_REGIONS, "market_data.extra_regions");
        assert_eq!(parse_extra_regions(""), Vec::<u32>::new());
        assert_eq!(parse_extra_regions("10000043"), vec![10_000_043]);
        assert_eq!(
            parse_extra_regions("abc, 10000043, ,10000032,10000043,!"),
            vec![10_000_043, 10_000_032]
        );
    }

    #[test]
    fn sizes_and_limits_are_whole_decimal_numbers() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(999), "999 B");
        assert_eq!(size_text(17_500_001), "17.5 MB");
        assert_eq!(size_text(21_000_275), "21 MB");
        assert_eq!(planned_bytes(1_555, 365), Some(21_000_275));
        assert_eq!(planned_bytes(1, -1), None);
    }

    #[test]
    fn typed_whole_numbers_follow_the_players_separators() {
        assert_eq!(parse_whole_i64("45", Separators::CommaDot), Some(45));
        assert_eq!(parse_whole_i64(" 1,440 ", Separators::CommaDot), Some(1440));
        assert_eq!(parse_whole_i64("1.440", Separators::DotComma), Some(1440));
        assert_eq!(parse_whole_i64("1 440", Separators::SpaceComma), Some(1440));
        assert_eq!(parse_whole_i64("1.5", Separators::CommaDot), None);
        assert_eq!(parse_whole_i64("-30", Separators::CommaDot), None);
        assert_eq!(parse_whole_i64("abc", Separators::CommaDot), None);
    }
}
