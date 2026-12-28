//! The Price history section of the Settings page: the readings kept for each market, how long they
//! are kept and how much room they take, with the settings that change them. Sizes are estimates;
//! the card footer shows the database file's real size.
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

use egui::{Align, Id, Response, RichText, Ui};
use mop_core::price_history::{Retention, RetentionError, estimated_bytes, readings_kept};
use mop_market::fuzzwork::FORGE;
use mop_store::StoreError;
use mop_store::price_history::{HistoryMarket, HistorySettings, MarketKind, MarketUsage};

use super::market_data;
use super::parts;
use super::store_text;
use crate::Shared;
use crate::kit::cards::{dialog_footer, dialog_form_card, dialog_form_card_with};
use crate::kit::controls::{FIELD_WIDTH, text_input};
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, Pair, ValueTone};
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_button, add_enabled_button};
use crate::markets;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row};
use crate::theme::{Style, space, text};

const ZERO_DAILY: &str = "Daily days must be 1 or more";
/// The most market rows the table shows before it scrolls.
const TABLE_ROWS: usize = 6;
/// The panel reads the store again after this many seconds, so new readings show up.
const RELOAD_SECS: i64 = 10;
/// The forecast looks this many days ahead.
const YEAR_DAYS: u32 = 365;

/// The unit of the size limit. Decimal, as the sizes are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Unit {
    Kb,
    #[default]
    Mb,
    Gb,
}

impl Unit {
    fn bytes(self) -> u64 {
        match self {
            Self::Kb => 1_000,
            Self::Mb => 1_000_000,
            Self::Gb => 1_000_000_000,
        }
    }
}

/// The width of the unit list beside the Max size field, in points.
const UNIT_WIDTH: f32 = 80.0;

/// What the panel reads from the store, kept between frames for [`RELOAD_SECS`].
#[derive(Debug, Clone)]
struct Snapshot {
    markets: Vec<HistoryMarket>,
    usage: Vec<MarketUsage>,
    /// Each market's shown name, by market id.
    names: BTreeMap<i64, String>,
    database: u64,
    /// The saved history settings, including the size limit.
    settings: HistorySettings,
    /// The net worth price copies: how many, and how many price rows they hold.
    copies: (u64, u64),
    at: i64,
}

/// Put in the egui context's temporary memory (under `Id::NULL`) to leave the database file size
/// out of the footer line. UI tests use it: the size changes with every schema change.
#[derive(Debug, Clone, Copy)]
pub struct HideDatabaseSize;

/// What the panel keeps between frames.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one question or field of the section, open on its own"
)]
#[derive(Debug, Clone, Default)]
pub(super) struct Panel {
    snapshot: Option<Snapshot>,
    /// When the last load failed, and its words, so a failed store is not tried every frame.
    load_error: Option<(i64, String)>,
    selected: Option<i64>,
    /// The market the rule fields below were filled in for.
    form_for: Option<i64>,
    daily: String,
    weekly: String,
    limit: String,
    unit: Unit,
    limit_filled: bool,
    /// A size limit waiting for the player to agree to dropping older readings.
    limit_confirm: Option<u64>,
    /// A retention change waiting for the player to agree to dropping older readings.
    confirm_save: Option<Retention>,
    /// Whether removing the selected market is waiting for the player to agree.
    confirm_remove: bool,
    /// The line under the selected market card: `true` for an error.
    message: Option<(bool, String)>,
    was_running: bool,
    /// The Max size field was left and its value is not saved yet.
    limit_left: bool,
}

impl Panel {
    /// Reads the store again the next time the section draws. The text being typed stays.
    pub(super) fn refresh(&mut self) {
        self.snapshot = None;
        self.load_error = None;
    }
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let now = (cx.clock)();
    let running = markets::history_import::running(ui.ctx());
    let ended = panel.was_running && !running;
    panel.was_running = running;
    let age_due = panel.snapshot.as_ref().is_none_or(|snapshot| {
        now.checked_sub(snapshot.at)
            .is_none_or(|age| age >= RELOAD_SECS)
    });
    let error_due = panel
        .load_error
        .as_ref()
        .is_none_or(|(at, _)| now.checked_sub(*at).is_none_or(|age| age >= RELOAD_SECS));
    let stale = ended
        || if panel.snapshot.is_some() {
            age_due
        } else {
            error_due
        };
    if stale {
        match load_snapshot(cx, now) {
            Ok(snapshot) => {
                panel.snapshot = Some(snapshot);
                panel.load_error = None;
            }
            Err(error) => {
                panel.snapshot = None;
                panel.load_error = Some((now, store_text(&error)));
            }
        }
    }
    if let Some((_, error)) = &panel.load_error
        && panel.snapshot.is_none()
    {
        ui.label(
            RichText::new(error.as_str())
                .font(text::BODY.font())
                .color(cx.style.neg),
        );
        return;
    }
    draw(panel, ui, cx);
}

/// Formats a size in decimal units: `<n> B` under 1 kB, then one decimal, rounded down.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1_000, "kB"), (1_000_000, "MB"), (1_000_000_000, "GB")];
    if bytes < 1_000 {
        return format!("{bytes} B");
    }
    let (unit, label) = UNITS
        .iter()
        .rev()
        .find(|(unit, _)| bytes >= *unit)
        .copied()
        .unwrap_or(UNITS[0]);
    // Ten times any u64 fits u128.
    let tenths = u128::from(bytes)
        .saturating_mul(10)
        .div_euclid(u128::from(unit));
    format!(
        "{}.{} {label}",
        tenths.div_euclid(10),
        tenths.rem_euclid(10)
    )
}

/// Draws the Price history card, the selected market's card and the Limits card.
fn draw(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let Some(snapshot) = panel.snapshot.clone() else {
        return;
    };
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    if !panel.limit_filled {
        panel.limit_filled = true;
        set_limit_fields(panel, snapshot.settings.limit_bytes, sep);
    }
    let before = panel.selected;
    if !panel
        .selected
        .is_some_and(|id| snapshot.markets.iter().any(|market| market.id == id))
    {
        panel.selected = snapshot.markets.first().map(|market| market.id);
    }
    if panel.selected != before {
        panel.form_for = None;
        panel.confirm_save = None;
        panel.confirm_remove = false;
    }
    let mut changed = false;
    selected_table_card(panel, ui, cx, &snapshot, sep, &mut changed);
    if let Some(market) = panel
        .selected
        .and_then(|id| snapshot.markets.iter().find(|market| market.id == id))
    {
        if panel.form_for != Some(market.id) {
            panel.form_for = Some(market.id);
            fill_retention_fields(panel, market.retention, sep);
            panel.confirm_save = None;
            panel.confirm_remove = false;
        }
        ui.add_space(space::M);
        selected_market_card(panel, ui, cx, &snapshot, market, sep, &mut changed);
    }
    if let Some((is_error, message)) = &panel.message {
        ui.add_space(space::S);
        let color = if *is_error { style.neg } else { style.mute };
        ui.label(
            RichText::new(message.as_str())
                .font(text::BODY.font())
                .color(color),
        );
    }
    ui.add_space(space::M);
    limits_card(panel, ui, cx, &snapshot, sep, &mut changed);
    if changed {
        panel.snapshot = None;
    }
}

/// Reads the markets, their usage, names and the settings from the store.
fn load_snapshot(cx: &mut Shared, now: i64) -> Result<Snapshot, StoreError> {
    let markets = cx.store.history_markets()?;
    let usage = cx.store.history_usage()?;
    let settings = cx.store.history_settings()?;
    let database = cx.store.database_bytes()?;
    let copies = cx.store.point_prices_size()?;
    let region_ids: Vec<u32> = markets
        .iter()
        .filter(|market| market.kind == MarketKind::Region && market.place != u64::from(FORGE))
        .filter_map(|market| u32::try_from(market.place).ok())
        .collect();
    let regions = market_data::region_names(cx.sde.as_ref(), &region_ids);
    let mut names = BTreeMap::new();
    for market in &markets {
        let name = match market.kind {
            MarketKind::Region => {
                if market.place == u64::from(FORGE) {
                    "The Forge".to_owned()
                } else {
                    u32::try_from(market.place)
                        .ok()
                        .and_then(|region| regions.get(&region).cloned())
                        .unwrap_or_else(|| market.place.to_string())
                }
            }
            MarketKind::System | MarketKind::Station | MarketKind::Structure => {
                let id = i64::try_from(market.place).unwrap_or(i64::MAX);
                cx.session.place_label(id, cx.sde.as_ref())
            }
        };
        names.insert(market.id, name);
    }
    Ok(Snapshot {
        markets,
        usage,
        names,
        database,
        settings,
        copies,
        at: now,
    })
}

/// The Price history card with its table of markets and its footer totals.
fn selected_table_card(
    panel: &mut Panel,
    ui: &mut Ui,
    cx: &mut Shared,
    snapshot: &Snapshot,
    sep: Separators,
    changed: &mut bool,
) {
    let style = cx.style;
    let rows: Vec<Row> = snapshot
        .markets
        .iter()
        .map(|market| market_row(market, snapshot, sep))
        .collect();
    let total = snapshot
        .usage
        .iter()
        .try_fold(0u64, |sum, usage| sum.checked_add(usage.estimated_bytes));
    let estimate = total.map_or_else(
        || fmt::MISSING.to_owned(),
        |bytes| parts::sized(&format_bytes(bytes), sep),
    );
    let file = parts::sized(&format_bytes(snapshot.database), sep);
    let hidden = ui.data(|data| data.get_temp::<HideDatabaseSize>(Id::NULL).is_some());
    let mut toggled: Option<(i64, bool)> = None;
    parts::button_card(ui, &style, "Price history", None, |ui| {
        let response = Table::new(Id::new(super::SetupPanel::PriceHistory.title()), &columns())
            .in_card()
            .fit_rows(TABLE_ROWS)
            .selected(panel.selected.and_then(|id| u64::try_from(id).ok()))
            .show_with(
                ui,
                &style,
                cx.density,
                &rows,
                None,
                &mut |ui, key, column| {
                    if column != "record" {
                        return false;
                    }
                    let Some(market) = snapshot
                        .markets
                        .iter()
                        .find(|market| u64::try_from(market.id).ok() == Some(key))
                    else {
                        return false;
                    };
                    let name = snapshot
                        .names
                        .get(&market.id)
                        .cloned()
                        .unwrap_or_else(|| market.place.to_string());
                    let label = format!("Record {name}");
                    let word = if market.enabled { "On" } else { "Off" };
                    if parts::check(ui, &style, &label, word, market.enabled) {
                        toggled = Some((market.id, !market.enabled));
                    }
                    true
                },
            );
        if let Some(key) = response.clicked
            && let Ok(id) = i64::try_from(key)
        {
            panel.selected = Some(id);
        }
        let mut pairs = vec![Pair {
            label: "Estimate",
            value: estimate.as_str(),
            tone: ValueTone::Plain,
        }];
        if !hidden {
            pairs.push(Pair {
                label: "File",
                value: file.as_str(),
                tone: ValueTone::Plain,
            });
        }
        frame::footer(ui, &style, &pairs, None);
    });
    if let Some((market, enabled)) = toggled {
        match cx.store.set_history_enabled(market, enabled) {
            Ok(()) => *changed = true,
            Err(error) => panel.message = Some((true, store_text(&error))),
        }
    }
}

fn columns() -> Vec<Column> {
    vec![
        column("market", "Market", 120.0, ColumnKind::Text),
        column("readings", "Readings", 80.0, ColumnKind::Number),
        column("since", "Since", 130.0, ColumnKind::Number),
        column("daily", "Daily", 110.0, ColumnKind::Number),
        column("weekly", "Weekly", 110.0, ColumnKind::Number),
        column("size", "Size", 100.0, ColumnKind::Number),
        column("record", "Record", 87.0, ColumnKind::Text),
    ]
}

fn column(id: &'static str, label: &str, width: f32, kind: ColumnKind) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

fn market_row(market: &HistoryMarket, snapshot: &Snapshot, sep: Separators) -> Row {
    let usage = usage_of(snapshot, market.id);
    let days = usage.map_or(0, |usage| usage.days);
    let since = usage
        .and_then(|usage| usage.first_day)
        .and_then(date_text)
        .unwrap_or_else(|| fmt::MISSING.to_owned());
    let weekly = match market.retention.total_days {
        None => "Forever".to_owned(),
        Some(365) => "1 year".to_owned(),
        Some(days) => format!("{} days", fmt::field(&days.to_string(), sep)),
    };
    let name = snapshot
        .names
        .get(&market.id)
        .cloned()
        .unwrap_or_else(|| market.place.to_string());
    Row {
        key: u64::try_from(market.id).unwrap_or_default(),
        depth: 0,
        cells: vec![
            Cell::text(name),
            Cell::int(i128::from(days), fmt::field(&days.to_string(), sep)),
            Cell::text(since),
            Cell::text(format!(
                "{} days",
                fmt::field(&market.retention.daily_days.to_string(), sep)
            )),
            Cell::text(weekly),
            Cell::text(parts::sized(
                &format_bytes(usage.map_or(0, |usage| usage.estimated_bytes)),
                sep,
            )),
            Cell::text(""),
        ],
    }
}

fn usage_of(snapshot: &Snapshot, market: i64) -> Option<&MarketUsage> {
    snapshot.usage.iter().find(|usage| usage.market == market)
}

/// The selected market's card: its forecast in the title row, the Daily and Weekly rows, and
/// the footer with Remove market, Cancel and Save. A save that would drop readings asks first.
#[expect(
    clippy::too_many_lines,
    reason = "one market card draws its forecast, rule fields and confirm footer"
)]
fn selected_market_card(
    panel: &mut Panel,
    ui: &mut Ui,
    cx: &mut Shared,
    snapshot: &Snapshot,
    market: &HistoryMarket,
    sep: Separators,
    changed: &mut bool,
) {
    let style = cx.style;
    let name = snapshot
        .names
        .get(&market.id)
        .cloned()
        .unwrap_or_else(|| market.place.to_string());
    let usage = usage_of(snapshot, market.id);
    let forecast = parts::sized(&forecast_text(market, usage), sep);
    let days = usage.map_or(0, |usage| usage.days);
    let daily = daily_value(&panel.daily, sep);
    let weekly = weekly_value(&panel.weekly, sep);
    let retention = match (&daily, &weekly) {
        (Ok(daily), Ok(weekly)) => Some(retention_of(*daily, *weekly)),
        _ => None,
    };
    let daily_error = match &daily {
        Err(error) => Some(error.as_str()),
        Ok(0) => Some(ZERO_DAILY),
        Ok(_) => None,
    };
    let weekly_error = weekly.as_ref().err().map(String::as_str).or_else(|| {
        retention
            .as_ref()
            .and_then(|retention| retention.as_ref().err())
            .map(String::as_str)
            .filter(|_| !matches!(&daily, Ok(0)))
    });
    let save_valid = matches!(&retention, Some(Ok(_)));
    let confirming_save = panel.confirm_save.is_some();
    let confirming_remove = panel.confirm_remove;
    let mut save_clicked = false;
    let mut remove_clicked = false;
    let mut cancel_clicked = false;
    let mut delete_save = false;
    let mut keep_save = false;
    let mut delete_remove = false;
    let mut keep_remove = false;
    dialog_form_card_with(
        ui,
        &style,
        &name,
        |ui| {
            ui.label(
                RichText::new(forecast.as_str())
                    .font(text::BODY.font())
                    .color(style.mute),
            );
        },
        |rows| {
            parts::number_row(rows, &style, "Daily", &mut panel.daily, "days", daily_error);
            parts::number_row(
                rows,
                &style,
                "Weekly",
                &mut panel.weekly,
                "days",
                weekly_error,
            );
            dialog_footer(
                rows.ui(),
                &style,
                |ui| {
                    if confirming_save {
                        parts::value(ui, &style, "Delete older readings?");
                    } else if confirming_remove {
                        parts::value(ui, &style, &format!("Delete {days} readings?"));
                    } else if add_button(ui, &style, "Remove market", ButtonKind::Plain).clicked() {
                        remove_clicked = true;
                    }
                },
                |ui| {
                    if confirming_save || confirming_remove {
                        if add_button(ui, &style, "Delete", ButtonKind::Plain).clicked() {
                            if confirming_save {
                                delete_save = true;
                            } else {
                                delete_remove = true;
                            }
                        }
                        if add_button(ui, &style, "Keep", ButtonKind::Plain).clicked() {
                            if confirming_save {
                                keep_save = true;
                            } else {
                                keep_remove = true;
                            }
                        }
                    } else {
                        if add_enabled_button(ui, &style, save_valid, "Save", ButtonKind::Primary)
                            .clicked()
                        {
                            save_clicked = true;
                        }
                        if add_button(ui, &style, "Cancel", ButtonKind::Plain).clicked() {
                            cancel_clicked = true;
                        }
                    }
                },
            );
        },
    );
    if confirming_save {
        if delete_save && let Some(retention) = panel.confirm_save {
            apply_retention(panel, cx, market.id, retention, changed);
        } else if keep_save {
            panel.confirm_save = None;
            fill_retention_fields(panel, market.retention, sep);
        }
    } else if confirming_remove {
        if delete_remove {
            remove_market(panel, cx, market, &name, changed);
        } else if keep_remove {
            panel.confirm_remove = false;
        }
    } else if remove_clicked {
        panel.confirm_remove = true;
    } else if cancel_clicked {
        fill_retention_fields(panel, market.retention, sep);
        panel.confirm_save = None;
        panel.confirm_remove = false;
    } else if save_clicked && let Some(Ok(retention)) = retention {
        match cx.store.retention_drops(market.id, retention) {
            Ok(0) => apply_retention(panel, cx, market.id, retention, changed),
            Ok(_) => panel.confirm_save = Some(retention),
            Err(error) => panel.message = Some((true, store_text(&error))),
        }
    }
}

/// Fills the Daily and Weekly fields with a saved retention.
fn fill_retention_fields(panel: &mut Panel, retention: Retention, sep: Separators) {
    panel.daily = fmt::field(&retention.daily_days.to_string(), sep);
    panel.weekly = retention.total_days.map_or_else(
        || "Forever".to_owned(),
        |days| fmt::field(&days.to_string(), sep),
    );
}

/// Saves a new daily and weekly rule, reporting the days it dropped.
fn apply_retention(
    panel: &mut Panel,
    cx: &mut Shared,
    market: i64,
    retention: Retention,
    changed: &mut bool,
) {
    panel.confirm_save = None;
    match cx.store.set_retention(market, retention) {
        Ok(outcome) => {
            panel.message = Some((false, format!("Dropped {} days", outcome.days_dropped)));
            *changed = true;
        }
        Err(error) => panel.message = Some((true, store_text(&error))),
    }
}

/// Deletes a market and all its readings, once the player has confirmed it.
fn remove_market(
    panel: &mut Panel,
    cx: &mut Shared,
    market: &HistoryMarket,
    name: &str,
    changed: &mut bool,
) {
    match cx.store.forget_market(market.id) {
        Ok(()) => {
            panel.message = Some((false, format!("Removed {name}")));
            panel.selected = None;
            panel.form_for = None;
            panel.confirm_remove = false;
            panel.confirm_save = None;
            *changed = true;
        }
        Err(error) => {
            panel.message = Some((true, store_text(&error)));
            panel.confirm_remove = false;
        }
    }
}

/// The size limit and net worth prices card.
fn limits_card(
    panel: &mut Panel,
    ui: &mut Ui,
    cx: &mut Shared,
    snapshot: &Snapshot,
    sep: Separators,
    changed: &mut bool,
) {
    let style = cx.style;
    let saved_limit = snapshot.settings.limit_bytes;
    let shown_parsed = limit_bytes(&panel.limit, panel.unit, sep);
    let error = shown_parsed.as_ref().err().map(String::as_str);
    let mut commit = false;
    let mut delete_confirm = false;
    let mut keep_confirm = false;
    dialog_form_card(ui, &style, "Limits", |rows| {
        rows.narrow("Max size", |ui| {
            if panel.limit_confirm.is_some() {
                parts::value(ui, &style, "Delete older readings?");
                ui.add_space(space::M);
                if parts::small(ui, &style, "Keep") {
                    keep_confirm = true;
                }
                if parts::small(ui, &style, "Delete") {
                    delete_confirm = true;
                }
            } else {
                let field = text_input(
                    ui,
                    &style,
                    &mut panel.limit,
                    "Max size",
                    FIELD_WIDTH,
                    Align::Max,
                );
                if panel.limit.trim().is_empty() {
                    paint_hint(ui, &style, &field, "No limit");
                }
                ui.add_space(space::M);
                let options = [(Unit::Kb, "kB"), (Unit::Mb, "MB"), (Unit::Gb, "GB")]
                    .map(|(unit, words)| (unit, words.to_owned()));
                if let Some(unit) = parts::dropdown(
                    ui,
                    &style,
                    "Unit",
                    UNIT_WIDTH,
                    Some(panel.unit),
                    "MB",
                    &options,
                ) && unit != panel.unit
                {
                    panel.unit = unit;
                    commit = true;
                }
                // Leaving the field for the unit list is not the end of the entry: `1` on its way
                // to GB must not be saved as 1 MB.
                let unit_field = egui::Rect::from_min_size(
                    egui::pos2(field.rect.right() + space::M, field.rect.top()),
                    egui::vec2(UNIT_WIDTH, field.rect.height()),
                );
                if field.has_focus() {
                    panel.limit_left = false;
                } else if parts::committed(Some(&field)) {
                    panel.limit_left = true;
                    commit = ui.input(|input| input.key_pressed(egui::Key::Enter));
                }
                if panel.limit_left
                    && !ui.rect_contains_pointer(unit_field)
                    && !egui::Popup::is_any_open(ui.ctx())
                {
                    commit = true;
                }
                if let Some(error) = error {
                    ui.add_space(space::M);
                    parts::after_field(ui, &style, "", Some(error));
                }
            }
        });
        rows.narrow("Net worth prices", |ui| {
            parts::value(
                ui,
                &style,
                &parts::sized(&net_worth_size_text(snapshot.copies.1), sep),
            );
            ui.add_space(space::M);
            parts::mute(ui, &style, "Kept forever");
        });
    });
    if commit {
        panel.limit_left = false;
    }
    if delete_confirm {
        if let Some(bytes) = panel.limit_confirm.take() {
            apply_limit_save(panel, cx, Some(bytes), changed);
        }
    } else if keep_confirm {
        panel.limit_confirm = None;
        set_limit_fields(panel, saved_limit, sep);
    } else if commit && panel.limit_confirm.is_none() {
        match limit_bytes(&panel.limit, panel.unit, sep) {
            Err(_) => {}
            Ok(new) if new == saved_limit => {}
            Ok(Some(bytes)) if would_drop_limit(snapshot, bytes) => {
                panel.limit_confirm = Some(bytes);
            }
            Ok(new) => apply_limit_save(panel, cx, new, changed),
        }
    }
}

/// Draws a hint at the right end of an empty field.
fn paint_hint(ui: &Ui, style: &Style, field: &Response, hint: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(hint.to_owned(), text::BODY.font(), style.mute);
    let pos = egui::pos2(
        field.rect.right() - space::S - galley.size().x,
        field.rect.center().y - galley.size().y / 2.0,
    );
    let rect = egui::Rect::from_min_size(pos, galley.size());
    ui.painter().galley(pos, galley, style.mute);
    ui.interact(rect, field.id.with("hint"), egui::Sense::hover())
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), hint));
}

/// Whether a new size limit would make the store delete at least one day's reading.
fn would_drop_limit(snapshot: &Snapshot, limit: u64) -> bool {
    let total: u128 = snapshot
        .usage
        .iter()
        .map(|usage| u128::from(usage.estimated_bytes))
        .sum();
    total > u128::from(limit) && snapshot.usage.iter().any(|usage| usage.days > 1)
}

/// Sets the Max size field and unit to show `limit`: an empty field and MB for no limit.
fn set_limit_fields(panel: &mut Panel, limit: Option<u64>, sep: Separators) {
    match limit {
        Some(bytes) => {
            let unit = [Unit::Gb, Unit::Mb, Unit::Kb]
                .into_iter()
                .find(|unit| bytes.checked_rem(unit.bytes()) == Some(0))
                .unwrap_or(Unit::Kb);
            panel.unit = unit;
            panel.limit = fmt::field(&bytes.div_euclid(unit.bytes()).to_string(), sep);
        }
        None => {
            panel.unit = Unit::Mb;
            panel.limit.clear();
        }
    }
}

/// Saves the size limit and enforces it when one is set, reporting the days dropped.
fn apply_limit_save(panel: &mut Panel, cx: &mut Shared, limit: Option<u64>, changed: &mut bool) {
    let saved = change_settings(panel, cx, |settings| settings.limit_bytes = limit);
    if !saved {
        return;
    }
    *changed = true;
    if let Some(bytes) = limit {
        match cx.store.enforce_limit(bytes) {
            Ok(dropped) => panel.message = Some((false, format!("Dropped {dropped} days"))),
            Err(error) => panel.message = Some((true, store_text(&error))),
        }
    }
}

/// Changes the saved history settings. Returns whether the change was saved.
fn change_settings(
    panel: &mut Panel,
    cx: &mut Shared,
    change: impl FnOnce(&mut HistorySettings),
) -> bool {
    let saved = cx.store.history_settings().and_then(|mut settings| {
        change(&mut settings);
        cx.store.save_history_settings(&settings)
    });
    match saved {
        Ok(()) => true,
        Err(error) => {
            panel.message = Some((true, store_text(&error)));
            false
        }
    }
}

/// The daily days the text says, or why it is not a whole number.
fn daily_value(text: &str, sep: Separators) -> Result<u32, String> {
    parse_whole_u32(text, sep).ok_or_else(|| "Daily days must be a whole number.".to_owned())
}

/// The weekly days the text says, `None` for `Forever` or an empty field, or why it is neither.
fn weekly_value(text: &str, sep: Separators) -> Result<Option<u32>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("forever") {
        return Ok(None);
    }
    parse_whole_u32(trimmed, sep)
        .map(Some)
        .ok_or_else(|| "The weekly days must be a whole number, or forever.".to_owned())
}

/// A whole number of days typed with the player's separators.
fn parse_whole_u32(text: &str, sep: Separators) -> Option<u32> {
    fmt::whole(text, sep).and_then(|days| u32::try_from(days).ok())
}

/// The retention a parsed pair makes, or why it cannot be used.
fn retention_of(daily: u32, weekly: Option<u32>) -> Result<Retention, String> {
    Retention::new(daily, weekly).map_err(|error| match error {
        RetentionError::ZeroDaily => ZERO_DAILY.to_owned(),
        RetentionError::TotalBelowDaily => {
            "The weekly part cannot be shorter than the daily part".to_owned()
        }
        RetentionError::Overflow => RetentionError::Overflow.to_string(),
    })
}

/// The size limit the text says, `None` for an empty field, or why it is not a whole number.
fn limit_bytes(text: &str, unit: Unit, sep: Separators) -> Result<Option<u64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let amount =
        fmt::whole(text, sep).ok_or_else(|| "Max size must be a whole number.".to_owned())?;
    amount
        .checked_mul(unit.bytes())
        .map(Some)
        .ok_or_else(|| "Max size is too large.".to_owned())
}

/// The selected market's one-year forecast at the saved rule: readings times rows per reading.
fn forecast_text(market: &HistoryMarket, usage: Option<&MarketUsage>) -> String {
    let readings = u64::from(readings_kept(&market.retention, YEAR_DAYS));
    let rows_per_reading = usage
        .and_then(|usage| usage.rows.checked_div(u64::from(usage.days)))
        .unwrap_or(0);
    let size = estimated_bytes(rows_per_reading, readings)
        .map_or_else(|_| fmt::MISSING.to_owned(), market_data::size_text);
    format!("1 year: {size}")
}

/// How much room the net worth price copies take, from their rows.
fn net_worth_size_text(rows: u64) -> String {
    estimated_bytes(rows, 1).map_or_else(|_| fmt::MISSING.to_owned(), format_bytes)
}

/// The day number as `YYYY-MM-DD`, counted from 1970-01-01. `None` when the day is out of range.
fn date_text(day: i64) -> Option<String> {
    // Civil date from a day count, after Howard Hinnant's algorithm.
    let z = day.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = doe
        .checked_sub(doe.checked_div(1460)?)?
        .checked_add(doe.checked_div(36_524)?)?
        .checked_sub(doe.checked_div(146_096)?)?
        .checked_div(365)?;
    let offset = yoe
        .checked_mul(365)?
        .checked_add(yoe.checked_div(4)?)?
        .checked_sub(yoe.checked_div(100)?)?;
    let doy = doe.checked_sub(offset)?;
    let mp = doy.checked_mul(5)?.checked_add(2)?.checked_div(153)?;
    let d = doy
        .checked_sub(mp.checked_mul(153)?.checked_add(2)?.checked_div(5)?)?
        .checked_add(1)?;
    let m = if mp < 10 {
        mp.checked_add(3)?
    } else {
        mp.checked_sub(9)?
    };
    let y = yoe
        .checked_add(era.checked_mul(400)?)?
        .checked_add(i64::from(m <= 2))?;
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

#[cfg(test)]
mod tests {
    use super::{
        Unit, daily_value, format_bytes, limit_bytes, net_worth_size_text, parts, retention_of,
        weekly_value,
    };
    use crate::kit::fmt::Separators;
    use mop_core::price_history::Retention;

    #[test]
    fn sizes_are_decimal_and_the_footer_keeps_one_decimal() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1_000), "1.0 kB");
        assert_eq!(format_bytes(39_000), "39.0 kB");
        assert_eq!(format_bytes(153_100), "153.1 kB");
        assert_eq!(format_bytes(134_200_000), "134.2 MB");
        assert_eq!(format_bytes(161_000_000), "161.0 MB");
    }

    #[test]
    fn the_rule_values_are_checked_with_their_own_words() {
        let sep = Separators::CommaDot;
        assert_eq!(daily_value(" 12 ", sep), Ok(12));
        assert_eq!(daily_value("0", sep), Ok(0));
        assert_eq!(
            daily_value("twelve", sep),
            Err("Daily days must be a whole number.".to_owned())
        );
        assert_eq!(weekly_value("forever", sep), Ok(None));
        assert_eq!(weekly_value("Forever", sep), Ok(None));
        assert_eq!(weekly_value("  ", sep), Ok(None));
        assert_eq!(weekly_value(" 30 ", sep), Ok(Some(30)));
        assert_eq!(weekly_value("1,000", sep), Ok(Some(1_000)));
        assert_eq!(
            weekly_value("soon", sep),
            Err("The weekly days must be a whole number, or forever.".to_owned())
        );
        assert_eq!(
            retention_of(0, None),
            Err("Daily days must be 1 or more".to_owned())
        );
        assert_eq!(
            retention_of(30, Some(20)),
            Err("The weekly part cannot be shorter than the daily part".to_owned())
        );
        assert_eq!(retention_of(90, None), Ok(Retention::DEFAULT));
        assert_eq!(
            retention_of(30, Some(40)),
            Ok(Retention {
                daily_days: 30,
                total_days: Some(40),
            })
        );
    }

    #[test]
    fn the_limit_value_is_checked_in_its_unit() {
        let sep = Separators::CommaDot;
        assert_eq!(limit_bytes("", Unit::Kb, sep), Ok(None));
        assert_eq!(limit_bytes(" 10 ", Unit::Kb, sep), Ok(Some(10_000)));
        assert_eq!(limit_bytes("2", Unit::Mb, sep), Ok(Some(2_000_000)));
        assert_eq!(limit_bytes("1,000", Unit::Kb, sep), Ok(Some(1_000_000)));
        assert_eq!(
            limit_bytes("abc", Unit::Kb, sep),
            Err("Max size must be a whole number.".to_owned())
        );
        assert_eq!(
            limit_bytes("18446744073709551615", Unit::Gb, sep),
            Err("Max size is too large.".to_owned())
        );
    }

    #[test]
    fn the_net_worth_size_is_its_rows_bytes() {
        assert_eq!(net_worth_size_text(0), "0 B");
        assert_eq!(net_worth_size_text(1), "100 B");
        assert_eq!(net_worth_size_text(3), "300 B");
        assert_eq!(net_worth_size_text(1_000), "100.0 kB");
        assert_eq!(net_worth_size_text(u64::MAX), "–");
    }

    #[test]
    fn a_size_has_the_players_decimal_mark() {
        let shown = |sep| parts::sized(&format_bytes(134_200_000), sep);
        assert_eq!(shown(Separators::CommaDot), "134.2 MB");
        assert_eq!(shown(Separators::DotComma), "134,2 MB");
        assert_eq!(shown(Separators::SpaceComma), "134,2 MB");
    }
}
