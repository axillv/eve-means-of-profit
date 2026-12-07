//! The Market data section of the Settings page: how old prices, order books and sales history may
//! be before the Markets header marks them stale, which regions the daily sales history covers, and
//! how long it is kept. The daily download itself is a later step; everything here is saved at once
//! or when its field is confirmed.

use egui::{
    Align, ComboBox, CornerRadius, FontFamily, FontId, Frame, Id, Margin, Rect, Response, RichText,
    Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, WidgetType, epaint::PathStroke,
    pos2, vec2,
};
use mop_store::Store;

use crate::Shared;
use crate::markets;
use crate::orders::rows::utc_text;
use crate::status::Notice;
use crate::theme::{SEMIBOLD, Style};

/// The name the sales history download's own switch is known by.
const ALL_REGIONS_LABEL: &str = "All regions, all items";
/// The bytes one stored sales history row takes, measured on a busy day.
const DAY_ROW_BYTES: u64 = 37;
/// The three choices the `Keep` combo offers, as days and their words.
const KEEP_CHOICES: [(i64, &str); 3] = [(90, "90 days"), (365, "1 year"), (730, "2 years")];
/// The most a saved price or order book age may be, in minutes.
const MAX_AGE_MINUTES: i64 = 1_440;
/// The most a saved sales history age may be, in days.
const MAX_HISTORY_DAYS: i64 = 30;

const KEY_KEEP_DAYS: &str = "market_data.keep_days";
const KEY_ALL_REGIONS: &str = "market_data.all_regions";
const KEY_PRICE_LIMIT: &str = "market_data.price_limit_min";
const KEY_BOOK_LIMIT: &str = "market_data.book_limit_min";
const KEY_HISTORY_LIMIT: &str = "market_data.history_limit_days";
const KEY_UPDATED_AT: &str = "market_data.updated_at";
const KEY_ROWS_PER_DAY: &str = "market_data.rows_per_day";

/// The saved Market data choices. `updated_at` and `rows_per_day` are written by the daily download
/// and only read here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MarketData {
    pub(crate) keep_days: i64,
    pub(crate) all_regions: bool,
    pub(crate) price_limit_min: i64,
    pub(crate) book_limit_min: i64,
    pub(crate) history_limit_days: i64,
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
            updated_at: None,
            rows_per_day: None,
        }
    }
}

/// The text of one field, and the red line under it when its last confirmation was refused.
#[derive(Debug, Clone, Default)]
struct Panel {
    filled: bool,
    prices: String,
    books: String,
    history: String,
    prices_error: Option<String>,
    books_error: Option<String>,
    history_error: Option<String>,
}

/// What one number field changes.
struct Field<'a> {
    label: &'a str,
    key: &'a str,
    unit: &'a str,
    /// The unit as the red line names it, in full.
    unit_words: &'a str,
    low: i64,
    high: i64,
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
        updated_at: read_optional(store, notices, KEY_UPDATED_AT),
        rows_per_day: read_optional(store, notices, KEY_ROWS_PER_DAY),
    }
}

/// Draws the three cards of the Market data section.
pub(crate) fn show(ui: &mut Ui, cx: &mut Shared) {
    let id = Id::new("setup market data panel");
    let mut panel = ui
        .data(|data| data.get_temp::<Panel>(id))
        .unwrap_or_default();
    let data = load(&mut cx.store, &mut cx.notices);
    draw(&mut panel, ui, cx, data);
    ui.data_mut(|data| data.insert_temp(id, panel));
}

fn draw(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared, data: MarketData) {
    if !panel.filled {
        panel.filled = true;
        panel.prices = data.price_limit_min.to_string();
        panel.books = data.book_limit_min.to_string();
        panel.history = data.history_limit_days.to_string();
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    sales_card(ui, cx, data);
    ui.add_space(12.0);
    age_card(panel, ui, cx, data);
    ui.add_space(12.0);
    disk_card(ui, cx, data);
}

/// The first card: what the daily sales history is, the regions it covers, how long it is kept and
/// when it was last fetched.
fn sales_card(ui: &mut Ui, cx: &mut Shared, data: MarketData) {
    let style = cx.style;
    card(ui, &style, "Sales history", |ui| {
        ui.label(
            RichText::new("How much of each item sold per day, from EVE Ref. Fetched once a day.")
                .size(13.0)
                .color(style.mute),
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new("Regions").size(13.0).color(style.text));
            ui.spacing_mut().item_spacing.x = 6.0;
            if data.all_regions {
                region_chip(ui, &style, "All regions", None);
            } else {
                for (region, station) in regions(cx) {
                    region_chip(ui, &style, &region, Some(&station));
                }
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let caption = ui.label(RichText::new("Keep").size(13.0).color(style.text));
            let (keep, response) = keep_combo(ui, &style, data.keep_days);
            response.labelled_by(caption.id);
            if let Some(keep) = keep {
                save_text(
                    &mut cx.store,
                    &mut cx.notices,
                    KEY_KEEP_DAYS,
                    &keep.to_string(),
                );
            }
        });
        let mut all = data.all_regions;
        let switch = switch(ui, &style, &mut all, ALL_REGIONS_LABEL);
        if switch.clicked() {
            let value = if all { "1" } else { "0" };
            save_text(&mut cx.store, &mut cx.notices, KEY_ALL_REGIONS, value);
        }
        let progress = markets::history_import::progress(ui.ctx());
        let failure = markets::history_import::failure(ui.ctx());
        ui.label(
            RichText::new(last_update_line(
                data.updated_at,
                (cx.clock)(),
                progress,
                failure,
            ))
            .size(13.0)
            .color(style.mute),
        );
    });
}

/// The Keep choice as a small combo: 24 px high, 8 px side padding and a 4 px mute down-triangle
/// right after its text. Returns the newly picked days when the choice changed, with the combo's
/// response for its caption.
fn keep_combo(ui: &mut Ui, style: &Style, keep_days: i64) -> (Option<i64>, Response) {
    let mut keep = keep_days;
    let mute = style.mute;
    let picked = ui
        .scope(|ui| {
            let spacing = ui.spacing_mut();
            spacing.interact_size.y = 24.0;
            spacing.button_padding = vec2(8.0, 2.5);
            spacing.icon_width = 4.0;
            spacing.icon_spacing = 8.0;
            let widgets = &mut ui.visuals_mut().widgets;
            for widget in [
                &mut widgets.noninteractive,
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                widget.bg_fill = style.bg;
                widget.weak_bg_fill = style.bg;
                widget.bg_stroke = Stroke::new(1.0, style.line);
                widget.fg_stroke = Stroke::new(1.0, style.text);
                widget.corner_radius = CornerRadius::same(2);
                widget.expansion = 0.0;
            }
            ComboBox::from_id_salt("market data keep")
                .width(0.0)
                .selected_text(keep_label(keep_days))
                .icon(move |ui, rect, _visuals, _open| {
                    ui.painter().add(Shape::convex_polygon(
                        vec![
                            pos2(rect.left(), rect.top()),
                            pos2(rect.right(), rect.top()),
                            pos2(rect.center().x, rect.bottom()),
                        ],
                        mute,
                        PathStroke::NONE,
                    ));
                })
                .show_ui(ui, |ui| {
                    for (days, label) in KEEP_CHOICES {
                        ui.selectable_value(&mut keep, days, label);
                    }
                })
        })
        .inner;
    ((keep != keep_days).then_some(keep), picked.response)
}

/// The second card: how old a price, an order book or a sales history day may be before it is
/// marked stale.
fn age_card(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared, data: MarketData) {
    let style = cx.style;
    card(ui, &style, "Mark as old after", |ui| {
        let prices = Field {
            label: "Prices",
            key: KEY_PRICE_LIMIT,
            unit: "min",
            unit_words: "minutes",
            low: 1,
            high: MAX_AGE_MINUTES,
        };
        let books = Field {
            label: "Order books",
            key: KEY_BOOK_LIMIT,
            unit: "min",
            unit_words: "minutes",
            low: 1,
            high: MAX_AGE_MINUTES,
        };
        let history = Field {
            label: "Sales history",
            key: KEY_HISTORY_LIMIT,
            unit: "days",
            unit_words: "days",
            low: 1,
            high: MAX_HISTORY_DAYS,
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            number_field(
                ui,
                &style,
                cx,
                &prices,
                &mut panel.prices,
                &mut panel.prices_error,
                data.price_limit_min,
            );
            separator(ui, &style);
            number_field(
                ui,
                &style,
                cx,
                &books,
                &mut panel.books,
                &mut panel.books_error,
                data.book_limit_min,
            );
            separator(ui, &style);
            number_field(
                ui,
                &style,
                cx,
                &history,
                &mut panel.history,
                &mut panel.history_error,
                data.history_limit_days,
            );
        });
        for error in [
            panel.prices_error.as_deref(),
            panel.books_error.as_deref(),
            panel.history_error.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            ui.label(RichText::new(error).size(13.0).color(style.neg));
        }
    });
}

/// The third card: the room the history takes now and the room these settings would allow.
fn disk_card(ui: &mut Ui, cx: &mut Shared, data: MarketData) {
    let style = cx.style;
    card(ui, &style, "Disk space", |ui| {
        let rows = match cx.store.day_history_rows() {
            Ok(rows) => rows,
            Err(error) => {
                ui.label(RichText::new(error.to_string()).size(13.0).color(style.neg));
                return;
            }
        };
        if rows == 0 {
            ui.label(
                RichText::new("Nothing stored yet")
                    .size(13.0)
                    .color(style.text),
            );
            return;
        }
        let Some(bytes) = rows.checked_mul(DAY_ROW_BYTES) else {
            ui.label(RichText::new("— now").size(13.0).color(style.text));
            return;
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.label(
                RichText::new(format!("{} now", size_text(bytes)))
                    .size(13.0)
                    .color(style.text),
            );
            if let Some(per_day) = data.rows_per_day
                && let Some(future) = planned_bytes(per_day, data.keep_days)
            {
                let future = future.max(bytes);
                ui.label(RichText::new(" · ").size(13.0).color(style.mute));
                ui.label(
                    RichText::new(format!("up to {} with these settings", size_text(future)))
                        .size(13.0)
                        .color(style.text),
                );
            }
        });
    });
}

/// A card: the panel fill, a line around it and the picture's padding.
fn card(ui: &mut Ui, style: &Style, title: &str, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(style.panel)
        .stroke(Stroke::new(1.0, style.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin {
            left: 14,
            right: 14,
            top: 12,
            bottom: 12,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
            ui.label(
                RichText::new(title)
                    .size(14.0)
                    .family(FontFamily::Name(SEMIBOLD.into()))
                    .color(style.text),
            );
            add(ui);
        });
}

/// One whole-number field with its unit. The value is saved when the field loses focus, and a value
/// outside its range shows a red line and saves nothing.
fn number_field(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    field: &Field<'_>,
    text: &mut String,
    error: &mut Option<String>,
    saved: i64,
) {
    let caption = ui.label(RichText::new(field.label).size(13.0).color(style.text));
    let response = ui
        .add(
            TextEdit::singleline(text)
                .desired_width(48.0)
                .horizontal_align(Align::RIGHT)
                .margin(vec2(6.0, 3.0)),
        )
        .labelled_by(caption.id);
    ui.label(RichText::new(field.unit).size(13.0).color(style.text));
    if !response.lost_focus() {
        return;
    }
    match text.trim().parse::<i64>() {
        Ok(value) if (field.low..=field.high).contains(&value) => {
            *error = None;
            if value != saved {
                save_text(
                    &mut cx.store,
                    &mut cx.notices,
                    field.key,
                    &value.to_string(),
                );
            }
        }
        _ => {
            *error = Some(format!(
                "{}: enter whole {} from {} to {}.",
                field.label, field.unit_words, field.low, field.high
            ));
        }
    }
}

/// The mute dot between two age groups.
fn separator(ui: &mut Ui, style: &Style) {
    ui.label(RichText::new("·").size(13.0).color(style.mute));
}

/// The switch: a rounded track with a knob, its label after it. Clicking it flips the value.
fn switch(ui: &mut Ui, style: &Style, on: &mut bool, label: &str) -> Response {
    let font = FontId::proportional(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, style.text);
    let gap = 8.0;
    let width = 30.0 + gap + galley.size().x;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 16.0), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let track = Rect::from_min_size(pos2(rect.left(), rect.center().y - 8.0), vec2(30.0, 16.0));
    ui.painter().rect_filled(
        track,
        CornerRadius::same(8),
        if *on { style.accent } else { style.line },
    );
    let radius = 6.0;
    let knob = if *on {
        track.right() - 2.0 - radius
    } else {
        track.left() + 2.0 + radius
    };
    ui.painter().circle_filled(
        pos2(knob, track.center().y),
        radius,
        if *on { style.on_accent } else { style.mute },
    );
    let at = pos2(track.right() + gap, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, style.text);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *on, label));
    response
}

/// One region the daily sales history covers: the region in the text colour and the station after
/// a mute dot.
fn region_chip(ui: &mut Ui, style: &Style, region: &str, station: Option<&str>) {
    let font = FontId::proportional(13.0);
    let region_galley = ui
        .painter()
        .layout_no_wrap(region.to_owned(), font.clone(), style.text);
    let station_text = station
        .map(|station| format!(" · {station}"))
        .unwrap_or_default();
    let station_galley = ui
        .painter()
        .layout_no_wrap(station_text.clone(), font, style.mute);
    let region_width = region_galley.size().x;
    let width = 18.0 + region_width + station_galley.size().x;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(3),
        style.bg,
        Stroke::new(1.0, style.line),
        StrokeKind::Inside,
    );
    let at = pos2(
        rect.left() + 9.0,
        rect.center().y - region_galley.size().y / 2.0,
    );
    ui.painter().galley(at, region_galley, style.text);
    let at = pos2(
        rect.left() + 9.0 + region_width,
        rect.center().y - station_galley.size().y / 2.0,
    );
    ui.painter().galley(at, station_galley, style.mute);
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Label,
            ui.is_enabled(),
            format!("{region}{station_text}"),
        )
    });
}

/// The two ends of the saved trade route, as the region each station sits in and the station's short
/// name. A station the game data does not name is left out.
fn regions(cx: &mut Shared) -> Vec<(String, String)> {
    let setup = match cx.store.trade_route_setup("Main run") {
        Ok(setup) => setup,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Market data: could not read the trade route: {error}"
            )));
            return Vec::new();
        }
    };
    let mut chips: Vec<(String, String)> = Vec::new();
    for station_id in [setup.from_station, setup.to_station] {
        let Some(sde) = cx.sde.as_ref() else {
            break;
        };
        let Ok(Some(station)) = sde.station(station_id) else {
            continue;
        };
        let Ok(Some(system)) = sde.system(station.system_id) else {
            continue;
        };
        let label = cx.session.place_label(station_id, cx.sde.as_ref());
        let chip = (system.region_name, markets::short_station(&label));
        if !chips.contains(&chip) {
            chips.push(chip);
        }
    }
    chips
}

/// The rows a day times the days kept, times a row's bytes, when none of it overflows.
fn planned_bytes(rows_per_day: u64, keep_days: i64) -> Option<u64> {
    let keep = u64::try_from(keep_days).ok()?;
    rows_per_day.checked_mul(keep)?.checked_mul(DAY_ROW_BYTES)
}

/// A size in decimal units, one decimal dropped when it is zero.
fn size_text(bytes: u64) -> String {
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

/// The last update, named from the clock's UTC day.
fn last_update_text(updated_at: Option<i64>, now: i64) -> String {
    let Some(at) = updated_at else {
        return "Not fetched yet".to_owned();
    };
    let text = utc_text(at);
    let Some((date, time)) = text.split_once(' ') else {
        return format!("Last update {text}");
    };
    let today = now.div_euclid(86_400);
    let day = at.div_euclid(86_400);
    if day == today {
        format!("Last update today at {time}")
    } else {
        format!("Last update {date} at {time}")
    }
}

/// The last update line, with the day being fetched while a run goes, or the last failure when
/// one ended the run.
fn last_update_line(
    updated_at: Option<i64>,
    now: i64,
    progress: Option<(usize, usize)>,
    failure: Option<String>,
) -> String {
    let mut text = last_update_text(updated_at, now);
    if let Some((day, total)) = progress {
        text.push_str(&format!(" · fetching day {day} of {total}"));
    } else if let Some(error) = failure {
        text.push_str(&format!(
            " · the last try failed: {error}. Next try within the hour."
        ));
    }
    text
}

/// The words for a saved keep choice.
fn keep_label(days: i64) -> &'static str {
    KEEP_CHOICES
        .iter()
        .find(|(value, _)| *value == days)
        .map_or("1 year", |(_, label)| label)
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
    use super::{last_update_line, last_update_text};

    const NOW: i64 = 1_000_000;

    #[test]
    fn the_last_update_names_today_or_its_day() {
        assert_eq!(last_update_text(None, NOW), "Not fetched yet");
        assert_eq!(
            last_update_text(Some(NOW - 3_600), NOW),
            "Last update today at 12:46"
        );
        assert_eq!(
            last_update_text(Some(NOW - 2 * 86_400), NOW),
            "Last update 1970-01-10 at 13:46"
        );
        assert_eq!(
            last_update_text(Some(NOW - 86_400), NOW),
            "Last update 1970-01-11 at 13:46"
        );
    }

    #[test]
    fn the_last_update_line_says_when_a_fetch_runs_or_failed() {
        assert_eq!(
            last_update_line(Some(NOW - 3_600), NOW, Some((3, 7)), None),
            "Last update today at 12:46 · fetching day 3 of 7"
        );
        assert_eq!(
            last_update_line(
                None,
                NOW,
                None,
                Some("ESI answered with status 500".to_owned())
            ),
            "Not fetched yet · the last try failed: ESI answered with status 500. Next try within the hour."
        );
        assert_eq!(
            last_update_line(Some(NOW - 3_600), NOW, None, None),
            "Last update today at 12:46"
        );
    }
}
