//! Drawing the Net worth chart: the stacked bands, axis grid, band names, total line and hover
//! receipt.

use std::ops::Range;

use egui::epaint::Mesh;
use egui::{
    Align, Align2, Area, Color32, CornerRadius, FontId, Frame, Id, Layout, Order, Painter, Popup,
    Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use mop_core::money::Money;
use mop_core::price_history::day_of;

use crate::Shared;
use crate::kit::fmt::{self, Separators};
use crate::kit::notes::{self, DetailLine, DetailReceipt, ValueTone};
use crate::kit::numbers;
use crate::net_worth::model::{Band, Day, Model, moment_text};
use crate::orders::rows::civil_from_days;
use crate::theme::{self, space, text};

/// The height of the chart row.
const HEIGHT: f32 = 192.0;
/// The room left of the plot for the axis labels.
const LEFT: f32 = 44.0;
/// The room right of the plot for the band names.
const RIGHT: f32 = 84.0;
/// The room above the plot.
const ABOVE: f32 = 10.0;
/// The room below the plot for the day labels.
const BELOW: f32 = 22.0;
/// The gap between an axis label and the plot.
const AXIS_GAP: f32 = space::S;
/// The width of the total line.
const TOTAL_WIDTH: f32 = 2.0;
/// The strength of a recorded day's band colour.
const FULL_STRENGTH: f32 = 1.0;
/// The strength of a band's colour across days with no record.
const GAP_STRENGTH: f32 = 0.28;
/// The width of the dashed total line across days with no record.
const GAP_LINE_WIDTH: f32 = 1.5;
/// The length of one dash across days with no record.
const GAP_DASH: f32 = 5.0;
/// The length of the gap between two dashes across days with no record.
const GAP_DASH_GAP: f32 = 5.0;
/// The width of a negative day's bar when it is the only day.
const NEGATIVE_MIN_WIDTH: f32 = 6.0;
/// The greatest width of a negative day's bar.
const NEGATIVE_MAX_WIDTH: f32 = 12.0;
/// The least height of a negative day's bar.
const NEGATIVE_MIN_HEIGHT: f32 = 4.0;
/// The seconds in a day, the width of a negative day's bar's day step.
const DAY_SECS: i64 = 86_400;
/// The radius of a lone day's dot.
const DOT_RADIUS: f32 = 3.0;
/// The radius of the hover dot, its panel-coloured edge included.
const HOVER_RADIUS: f32 = 6.0;
/// The radius of the hover dot's gold middle.
const HOVER_MIDDLE: f32 = 4.0;
/// A band taller than this at the last day gets a separator line and a name.
const TALL_BAND: f32 = 8.0;
/// The least distance between two band names.
const NAME_GAP: f32 = 12.0;
/// How many steps the pixel fractions are worked out in.
const FRACTION_STEPS: i128 = 10_000;
/// The smallest width of a receipt's content.
const RECEIPT_MIN: f32 = 260.0;
/// The window edge margin for the receipt.
const WINDOW_MARGIN: f32 = 4.0;
/// The approximate height of the receipt's title row.
const TITLE_ROW: f32 = 22.0;
/// The approximate height of a source text line.
const SOURCE_ROW: f32 = 16.0;

/// The width of a point's right-click menu.
const MENU_WIDTH: f32 = 200.0;

/// Draws the chart for `model`. `menu` holds the moment of the point whose right-click menu is
/// open. Returns the moment of the point the player asked to remove.
pub fn show(ui: &mut Ui, cx: &Shared, model: &Model, menu: &mut Option<i64>) -> Option<i64> {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
    let plot = Rect::from_min_max(
        pos2(rect.min.x + LEFT, rect.min.y + ABOVE),
        pos2(
            (rect.max.x - RIGHT).max(rect.min.x + LEFT),
            (rect.max.y - BELOW).max(rect.min.y + ABOVE),
        ),
    );
    let painter = ui.painter().clone();
    let tops = tops_of(model);
    let axis_top = model
        .axis
        .last()
        .copied()
        .filter(|top| *top > Money::ZERO)
        .unwrap_or_else(|| {
            tops.iter()
                .filter_map(|held| held.last().copied())
                .max()
                .unwrap_or(Money::ZERO)
        });
    let gaps = model.gaps();
    draw_axis(&painter, plot, &style, &sep, model, axis_top);
    draw_areas(
        &painter,
        plot,
        model,
        axis_top,
        &tops,
        &model.segments,
        FULL_STRENGTH,
    );
    draw_areas(&painter, plot, model, axis_top, &tops, &gaps, GAP_STRENGTH);
    draw_band_lines(
        &painter,
        plot,
        &style,
        model,
        axis_top,
        &tops,
        &model.segments,
        FULL_STRENGTH,
    );
    draw_band_lines(
        &painter,
        plot,
        &style,
        model,
        axis_top,
        &tops,
        &gaps,
        GAP_STRENGTH,
    );
    draw_total(&painter, plot, &style, model, axis_top);
    draw_negatives(&painter, plot, &style, model, axis_top, &tops);
    draw_band_names(&painter, plot, &style, model, axis_top, &tops);
    draw_day_labels(&painter, plot, &style, model);

    let response = ui.interact(plot, ui.id().with("net_worth_chart"), Sense::click());
    response
        .widget_info(|| WidgetInfo::labeled(WidgetType::Other, ui.is_enabled(), "Net worth chart"));
    if response.secondary_clicked() {
        *menu = response.interact_pointer_pos().and_then(|pointer| {
            if gap_at(model, plot, pointer).is_some() {
                None
            } else {
                nearest(model, plot, pointer).map(|day| day.at)
            }
        });
    }
    // The menu keeps the point it was opened on, whatever the pointer passes over since.
    if let Some(day) = menu.and_then(|at| model.days.iter().find(|day| day.at == at)) {
        let now = (cx.clock)();
        let shown =
            Popup::context_menu(&response).show(|ui| point_menu(ui, &style, &sep, day, now));
        if let Some(shown) = shown {
            mark_day(&painter, plot, &style, model, axis_top, day);
            return shown.inner.then_some(day.at);
        }
    }
    *menu = None;
    // The response knows when a list or a window lies over the chart; the bare pointer does not.
    if let Some(pointer) = response.hover_pos() {
        hover(ui, &painter, plot, pointer, &style, &sep, model, axis_top);
    }
    None
}

/// The right-click menu of a point: which point it is, then the choice to remove it. Returns
/// whether that was clicked.
fn point_menu(ui: &mut Ui, style: &theme::Style, sep: &Separators, day: &Day, now: i64) -> bool {
    ui.set_width(MENU_WIDTH);
    let label = |words: String| {
        RichText::new(words)
            .font(text::LABEL.font())
            .color(style.mute)
    };
    ui.horizontal(|ui| {
        ui.label(label(moment_text(day.at, now)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(label(with_minus(fmt::short(day.total, *sep))));
        });
    });
    ui.separator();
    let clicked = ui.button("Remove point").clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// The day whose point is nearest to the pointer, going left or right.
fn nearest(model: &Model, plot: Rect, pointer: Pos2) -> Option<&Day> {
    let first_at = model.days.first().map_or(0, |day| day.at);
    let last_at = model.days.last().map_or(0, |day| day.at);
    model.days.iter().min_by(|left, right| {
        let left = (x_of(left.at, first_at, last_at, plot) - pointer.x).abs();
        let right = (x_of(right.at, first_at, last_at, plot) - pointer.x).abs();
        left.total_cmp(&right)
    })
}

/// The guide line and gold dot of one day. Returns where the line stands.
fn mark_day(
    painter: &Painter,
    plot: Rect,
    style: &theme::Style,
    model: &Model,
    axis_top: Money,
    day: &Day,
) -> f32 {
    let first_at = model.days.first().map_or(0, |day| day.at);
    let last_at = model.days.last().map_or(0, |day| day.at);
    let x = x_of(day.at, first_at, last_at, plot);
    painter.vline(x, plot.y_range(), Stroke::new(1.0, style.tick));
    let dot = pos2(x, y_of(day.total, axis_top, plot));
    painter.circle_filled(dot, HOVER_RADIUS, style.panel);
    painter.circle_filled(dot, HOVER_MIDDLE, style.accent);
    x
}

/// The cumulative tops of each band on each day.
fn tops_of(model: &Model) -> Vec<Vec<Money>> {
    model.days.iter().map(day_tops).collect()
}

/// The cumulative tops of one day's bands, only parts above zero adding height.
fn day_tops(day: &Day) -> Vec<Money> {
    let mut sum = Money::ZERO;
    let mut tops = Vec::with_capacity(day.values.len());
    for value in &day.values {
        if value.amount > Money::ZERO {
            // The model built the same checked sum when it set the axis; it cannot overflow here.
            sum = sum.checked_add(value.amount).unwrap_or(Money::ZERO);
        }
        tops.push(sum);
    }
    tops
}

/// The band's colour from the theme.
fn band_color(band: Band) -> Color32 {
    let index = Band::ALL.iter().position(|held| *held == band).unwrap_or(0);
    theme::BAND_COLORS
        .get(index)
        .copied()
        .unwrap_or(Color32::TRANSPARENT)
}

/// The grid lines and short labels of the y axis.
fn draw_axis(
    painter: &Painter,
    plot: Rect,
    style: &theme::Style,
    sep: &Separators,
    model: &Model,
    axis_top: Money,
) {
    let font = text::SMALL.font();
    for tick in &model.axis {
        let y = y_of(*tick, axis_top, plot);
        painter.hline(plot.min.x..=plot.max.x, y, Stroke::new(1.0, style.line));
        let label = fmt::short(*tick, *sep);
        painter.text(
            pos2(plot.min.x - AXIS_GAP, y),
            Align2::RIGHT_CENTER,
            label,
            font.clone(),
            style.mute,
        );
    }
}

/// Each band's area as one mesh per day range, in the colour at `strength`.
fn draw_areas(
    painter: &Painter,
    plot: Rect,
    model: &Model,
    axis_top: Money,
    tops: &[Vec<Money>],
    ranges: &[Range<usize>],
    strength: f32,
) {
    let first_at = model.days.first().map_or(0, |day| day.at);
    let last_at = model.days.last().map_or(0, |day| day.at);
    for (band_index, band) in model.bands.iter().enumerate() {
        let color = band_color(*band).gamma_multiply(strength);
        for segment in ranges {
            if segment.len() < 2 {
                continue;
            }
            let mut mesh = Mesh::default();
            let mut index = 0_u32;
            for day_index in segment.clone() {
                let Some(day) = model.days.get(day_index) else {
                    continue;
                };
                let x = x_of(day.at, first_at, last_at, plot);
                let top = tops
                    .get(day_index)
                    .and_then(|held| held.get(band_index))
                    .copied()
                    .unwrap_or(Money::ZERO);
                let bottom = if band_index == 0 {
                    Money::ZERO
                } else {
                    tops.get(day_index)
                        .and_then(|held| held.get(band_index - 1))
                        .copied()
                        .unwrap_or(Money::ZERO)
                };
                let bottom_y = y_of(bottom, axis_top, plot);
                let top_y = y_of(top, axis_top, plot);
                mesh.colored_vertex(pos2(x, bottom_y), color);
                mesh.colored_vertex(pos2(x, top_y), color);
                if day_index > segment.start {
                    let previous = index - 2;
                    mesh.add_triangle(previous, previous + 1, index + 1);
                    mesh.add_triangle(previous, index + 1, index);
                }
                index += 2;
            }
            painter.add(Shape::mesh(mesh));
        }
    }
}

/// A one point panel-coloured line along the top of each tall band, in the colour at `strength`.
#[expect(
    clippy::too_many_arguments,
    reason = "one band's line: where it is, the chart it reads, the style and the day range"
)]
fn draw_band_lines(
    painter: &Painter,
    plot: Rect,
    style: &theme::Style,
    model: &Model,
    axis_top: Money,
    tops: &[Vec<Money>],
    ranges: &[Range<usize>],
    strength: f32,
) {
    let first_at = model.days.first().map_or(0, |day| day.at);
    let last_at = model.days.last().map_or(0, |day| day.at);
    let Some(last) = model.days.len().checked_sub(1) else {
        return;
    };
    for band_index in 0..model.bands.len() {
        let last_top = tops
            .get(last)
            .and_then(|held| held.get(band_index))
            .copied()
            .unwrap_or(Money::ZERO);
        let last_bottom = if band_index == 0 {
            Money::ZERO
        } else {
            tops.get(last)
                .and_then(|held| held.get(band_index - 1))
                .copied()
                .unwrap_or(Money::ZERO)
        };
        let top_y = y_of(last_top, axis_top, plot);
        let bottom_y = y_of(last_bottom, axis_top, plot);
        if bottom_y - top_y <= TALL_BAND {
            continue;
        }
        for segment in ranges {
            if segment.len() < 2 {
                continue;
            }
            let points: Vec<Pos2> = segment
                .clone()
                .filter_map(|day_index| {
                    let day = model.days.get(day_index)?;
                    let top = tops
                        .get(day_index)
                        .and_then(|held| held.get(band_index))
                        .copied()
                        .unwrap_or(Money::ZERO);
                    Some(pos2(
                        x_of(day.at, first_at, last_at, plot),
                        y_of(top, axis_top, plot),
                    ))
                })
                .collect();
            painter.add(Shape::line(
                points,
                Stroke::new(1.0, style.panel.gamma_multiply(strength)),
            ));
        }
    }
}

/// The gold total line, its lone dots.
fn draw_total(painter: &Painter, plot: Rect, style: &theme::Style, model: &Model, axis_top: Money) {
    let first_at = model.days.first().map_or(0, |day| day.at);
    let last_at = model.days.last().map_or(0, |day| day.at);
    for segment in &model.segments {
        if segment.len() == 1 {
            let Some(day) = model.days.get(segment.start) else {
                continue;
            };
            let at = pos2(
                x_of(day.at, first_at, last_at, plot),
                y_of(day.total, axis_top, plot),
            );
            painter.circle_filled(at, DOT_RADIUS, style.accent);
            continue;
        }
        let points: Vec<Pos2> = segment
            .clone()
            .filter_map(|day_index| {
                let day = model.days.get(day_index)?;
                Some(pos2(
                    x_of(day.at, first_at, last_at, plot),
                    y_of(day.total, axis_top, plot),
                ))
            })
            .collect();
        painter.add(Shape::line(points, Stroke::new(TOTAL_WIDTH, style.accent)));
    }
    for range in model.gaps() {
        let before = model.days.get(range.start);
        let after = range
            .end
            .checked_sub(1)
            .and_then(|index| model.days.get(index));
        let (Some(before), Some(after)) = (before, after) else {
            continue;
        };
        let points = [
            pos2(
                x_of(before.at, first_at, last_at, plot),
                y_of(before.total, axis_top, plot),
            ),
            pos2(
                x_of(after.at, first_at, last_at, plot),
                y_of(after.total, axis_top, plot),
            ),
        ];
        painter.extend(Shape::dashed_line(
            &points,
            Stroke::new(GAP_LINE_WIDTH, style.accent),
            GAP_DASH,
            GAP_DASH_GAP,
        ));
    }
}

/// The red bars of the days with a part below zero: from the stack top down to the true total.
fn draw_negatives(
    painter: &Painter,
    plot: Rect,
    style: &theme::Style,
    model: &Model,
    axis_top: Money,
    tops: &[Vec<Money>],
) {
    let first_at = model.days.first().map_or(0, |day| day.at);
    let last_at = model.days.last().map_or(0, |day| day.at);
    let width = negative_width(first_at, last_at, plot);
    for (day_index, day) in model.days.iter().enumerate() {
        if !day.values.iter().any(|value| value.amount < Money::ZERO) {
            continue;
        }
        let stack_top = tops
            .get(day_index)
            .and_then(|held| held.last())
            .copied()
            .unwrap_or(Money::ZERO);
        let x = x_of(day.at, first_at, last_at, plot);
        let bar = negative_bar(plot, x, width, stack_top, day.total, axis_top);
        painter.rect_filled(bar, CornerRadius::ZERO, style.neg);
    }
}

/// The red bar of one day with a part below zero, kept inside the plot.
fn negative_bar(
    plot: Rect,
    x: f32,
    width: f32,
    stack_top: Money,
    total: Money,
    axis_top: Money,
) -> Rect {
    let mut top_y = y_of(stack_top, axis_top, plot);
    let mut bottom_y = y_of(total, axis_top, plot).max(top_y + NEGATIVE_MIN_HEIGHT);
    if bottom_y > plot.max.y {
        bottom_y = plot.max.y;
        top_y = bottom_y - NEGATIVE_MIN_HEIGHT;
    }
    Rect::from_min_max(
        pos2(x - width / 2.0, top_y),
        pos2(x + width / 2.0, bottom_y),
    )
}

/// The width of a negative day's bar: one day step across the plot, within the least and greatest.
fn negative_width(first_at: i64, last_at: i64, plot: Rect) -> f32 {
    let Some(span) = last_at.checked_sub(first_at) else {
        return NEGATIVE_MIN_WIDTH;
    };
    if span <= 0 {
        return NEGATIVE_MIN_WIDTH;
    }
    (fraction(DAY_SECS, span) * plot.width()).min(NEGATIVE_MAX_WIDTH)
}

/// The band names to the right of the plot.
fn draw_band_names(
    painter: &Painter,
    plot: Rect,
    style: &theme::Style,
    model: &Model,
    axis_top: Money,
    tops: &[Vec<Money>],
) {
    let Some(last) = model.days.len().checked_sub(1) else {
        return;
    };
    let mut below_y: Option<f32> = None;
    for (band_index, band) in model.bands.iter().enumerate() {
        let last_top = tops
            .get(last)
            .and_then(|held| held.get(band_index))
            .copied()
            .unwrap_or(Money::ZERO);
        let last_bottom = if band_index == 0 {
            Money::ZERO
        } else {
            tops.get(last)
                .and_then(|held| held.get(band_index - 1))
                .copied()
                .unwrap_or(Money::ZERO)
        };
        let top_y = y_of(last_top, axis_top, plot);
        let bottom_y = y_of(last_bottom, axis_top, plot);
        if bottom_y - top_y <= TALL_BAND {
            continue;
        }
        let y = (top_y + bottom_y) / 2.0;
        if let Some(below) = below_y
            && below - y < NAME_GAP
        {
            continue;
        }
        painter.text(
            pos2(plot.max.x + space::S, y),
            Align2::LEFT_CENTER,
            band.label(),
            text::SMALL.font(),
            style.text,
        );
        below_y = Some(y);
    }
}

/// The day labels under the plot.
fn draw_day_labels(painter: &Painter, plot: Rect, style: &theme::Style, model: &Model) {
    let first_at = model.days.first().map_or(0, |day| day.at);
    let last_at = model.days.last().map_or(0, |day| day.at);
    let font = text::SMALL.font();
    let count = model.day_ticks.len();
    for (index, (at, label)) in model.day_ticks.iter().enumerate() {
        // The label of the last day belongs to the last point, at the plot's edge.
        let x = if count > 1 && index + 1 == count {
            plot.max.x
        } else {
            x_of(*at, first_at, last_at, plot).clamp(plot.min.x, plot.max.x)
        };
        let align = if count == 1 || index == 0 {
            Align2::LEFT_TOP
        } else if index + 1 == count {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        painter.text(
            pos2(x, plot.max.y + space::XS),
            align,
            label.clone(),
            font.clone(),
            style.mute,
        );
    }
}

/// The guide, gold dot and receipt of the nearest day under the pointer.
#[expect(
    clippy::too_many_arguments,
    reason = "one hover: where it is, the chart it reads and the style it draws in"
)]
fn hover(
    ui: &Ui,
    painter: &Painter,
    plot: Rect,
    pointer: Pos2,
    style: &theme::Style,
    sep: &Separators,
    model: &Model,
    axis_top: Money,
) {
    if let Some((before, after)) = gap_at(model, plot, pointer) {
        hover_gap(ui, painter, plot, pointer, style, sep, model, before, after);
        return;
    }
    let Some(day) = nearest(model, plot, pointer) else {
        return;
    };
    let x = mark_day(painter, plot, style, model, axis_top, day);

    let mut rows: Vec<(&str, String, ValueTone)> = Vec::new();
    for (index, band) in model.bands.iter().enumerate() {
        let Some(value) = day.values.get(index) else {
            continue;
        };
        if value.amount == Money::ZERO && !value.incomplete {
            continue;
        }
        let shown = if value.amount == Money::ZERO {
            fmt::MISSING.to_owned()
        } else {
            with_minus(fmt::isk(value.amount, *sep))
        };
        let tone = if value.amount < Money::ZERO {
            ValueTone::Bad
        } else {
            ValueTone::Plain
        };
        rows.push((band.label(), shown, tone));
    }
    let lines: Vec<DetailLine<'_>> = rows
        .iter()
        .map(|(label, value, tone)| DetailLine {
            label,
            value: value.as_str(),
            tone: *tone,
            indent: false,
        })
        .collect();
    let total_text = with_minus(fmt::isk(day.total, *sep));
    let mut source = day.source.clone();
    if !day.older.is_empty() {
        source.push_str("\nOlder data: ");
        source.push_str(&day.older.join(", "));
    }
    let title = day_title(day.at);
    let total = DetailLine {
        label: "Total",
        value: total_text.as_str(),
        tone: ValueTone::Plain,
        indent: false,
    };
    let receipt = DetailReceipt {
        title: &title,
        subtitle: Some("Net worth"),
        lines: &lines,
        total,
        source: source.as_str(),
    };
    let (width, height) = receipt_size(ui, style, &receipt, lines.len());
    hover_box(ui, x, pointer.y, width, height, |ui| {
        notes::detailed_receipt(ui, style, &receipt);
    });
}

/// The two records around the gap whose interior holds `pointer`: more than `HOVER_RADIUS` right
/// of the record before and more than `HOVER_RADIUS` left of the record after.
fn gap_at(model: &Model, plot: Rect, pointer: Pos2) -> Option<(usize, usize)> {
    let first_at = model.days.first().map_or(0, |day| day.at);
    let last_at = model.days.last().map_or(0, |day| day.at);
    for range in model.gaps() {
        let before = range.start;
        let Some(after) = range.end.checked_sub(1) else {
            continue;
        };
        let (Some(before_day), Some(after_day)) = (model.days.get(before), model.days.get(after))
        else {
            continue;
        };
        let left = x_of(before_day.at, first_at, last_at, plot) + HOVER_RADIUS;
        let right = x_of(after_day.at, first_at, last_at, plot) - HOVER_RADIUS;
        if pointer.x > left && pointer.x < right {
            return Some((before, after));
        }
    }
    None
}

/// The guide line and box of a pointer inside a gap between two records.
#[expect(
    clippy::too_many_arguments,
    reason = "one hover in a gap: where it is, the chart it reads and the style it draws in"
)]
fn hover_gap(
    ui: &Ui,
    painter: &Painter,
    plot: Rect,
    pointer: Pos2,
    style: &theme::Style,
    sep: &Separators,
    model: &Model,
    before_index: usize,
    after_index: usize,
) {
    let (Some(before), Some(after)) = (model.days.get(before_index), model.days.get(after_index))
    else {
        return;
    };
    let (Some(first_missing), Some(last_missing)) = (
        day_of(before.at).checked_add(1),
        day_of(after.at).checked_sub(1),
    ) else {
        return;
    };
    painter.vline(pointer.x, plot.y_range(), Stroke::new(1.0, style.tick));
    let subtitle = format!(
        "{} to {}",
        day_title_of(first_missing),
        day_title_of(last_missing)
    );
    let before_label = day_title(before.at);
    let after_label = day_title(after.at);
    let before_value = with_minus(fmt::isk(before.total, *sep));
    let after_value = with_minus(fmt::isk(after.total, *sep));
    let rows = [
        (before_label.as_str(), before_value.as_str()),
        (after_label.as_str(), after_value.as_str()),
    ];
    let source = "The dashed line is not a value";
    let (width, height) = gap_box_size(ui, style, "No record", Some(&subtitle), &rows, source);
    hover_box(ui, pointer.x, pointer.y, width, height, |ui| {
        notes::list_with_subtitle(ui, style, "No record", Some(&subtitle), &rows, source);
    });
}

/// Places a hover box beside `x`, at `pointer_y` and kept inside the window.
fn hover_box(
    ui: &Ui,
    x: f32,
    pointer_y: f32,
    width: f32,
    height: f32,
    content: impl FnOnce(&mut Ui),
) {
    let screen = ui.ctx().content_rect();
    let mut left = x + space::M;
    if left + width > screen.right() - WINDOW_MARGIN {
        left = x - space::M - width;
    }
    left = left.max(screen.left() + WINDOW_MARGIN);
    let top_limit = screen.top() + WINDOW_MARGIN;
    let bottom_limit = (screen.bottom() - height - WINDOW_MARGIN).max(top_limit);
    let top = (pointer_y - space::M).clamp(top_limit, bottom_limit);
    Area::new(Id::new("net_worth_receipt"))
        .order(Order::Foreground)
        .fixed_pos(pos2(left, top))
        .interactable(false)
        .show(ui.ctx(), |ui| {
            Frame::popup(ui.style()).inner_margin(0.0).show(ui, content);
        });
}

/// The width and approximate height of a gap's hover box.
fn gap_box_size(
    ui: &Ui,
    style: &theme::Style,
    title_text: &str,
    subtitle: Option<&str>,
    lines: &[(&str, &str)],
    source: &str,
) -> (f32, f32) {
    let small = text::SMALL.font();
    let body = text::BODY.font();
    let strong = text::Text {
        semibold: true,
        ..text::BODY
    }
    .font();
    let width_of = |content: &str, font: FontId| -> f32 {
        ui.painter()
            .layout_no_wrap(content.to_owned(), font, style.text)
            .size()
            .x
    };
    let mut width = RECEIPT_MIN;
    let title_width = width_of(title_text, strong);
    width = width.max(title_width);
    if let Some(subtitle) = subtitle {
        width = width.max(title_width + space::S + width_of(subtitle, body));
    }
    for (label, value) in lines {
        width =
            width.max(width_of(label, small.clone()) + width_of(value, small.clone()) + space::L);
    }
    for line in source.split('\n') {
        width = width.max(width_of(line, small.clone()));
    }
    let source_lines = source.split('\n').count().max(1);
    let height = 2.0 * space::S
        + TITLE_ROW
        + space::S
        + f32::from(u16::try_from(lines.len()).unwrap_or(u16::MAX)) * theme::height::RECEIPT_ROW
        + space::XS
        + f32::from(u16::try_from(source_lines).unwrap_or(u16::MAX)) * SOURCE_ROW;
    (width + 2.0 * space::M + 2.0, height + 2.0 * space::S)
}

/// The width and approximate height of a receipt.
fn receipt_size(
    ui: &Ui,
    style: &theme::Style,
    receipt: &DetailReceipt<'_>,
    lines: usize,
) -> (f32, f32) {
    let small = text::SMALL.font();
    let body = text::BODY.font();
    let strong = text::Text {
        semibold: true,
        ..text::BODY
    }
    .font();
    let width_of = |content: &str, font: FontId| -> f32 {
        ui.painter()
            .layout_no_wrap(content.to_owned(), font, style.text)
            .size()
            .x
    };
    let mut width = RECEIPT_MIN;
    let title = width_of(receipt.title, strong.clone());
    let subtitle = receipt
        .subtitle
        .map_or(0.0, |sub| space::S + width_of(sub, body));
    width = width.max(title + subtitle);
    for line in receipt.lines {
        width = width.max(
            width_of(line.label, small.clone()) + width_of(line.value, small.clone()) + space::L,
        );
    }
    width = width.max(
        width_of(receipt.total.label, strong.clone())
            + width_of(receipt.total.value, strong)
            + space::L,
    );
    for line in receipt.source.split('\n') {
        width = width.max(width_of(line, small.clone()));
    }
    let source_lines = receipt.source.split('\n').count().max(1);
    let height = 2.0 * space::S
        + TITLE_ROW
        + space::S
        + f32::from(u16::try_from(lines).unwrap_or(u16::MAX)) * theme::height::RECEIPT_ROW
        + space::XS
        + 1.0
        + space::XS
        + theme::height::RECEIPT_ROW
        + space::XS
        + f32::from(u16::try_from(source_lines).unwrap_or(u16::MAX)) * SOURCE_ROW;
    (width + 2.0 * space::M + 2.0, height + 2.0 * space::S)
}

/// A moment's short day, such as `23 Nov`.
fn day_title(at: i64) -> String {
    day_title_of(day_of(at))
}

/// A calendar day number as `23 Nov`.
fn day_title_of(day: i64) -> String {
    let (year, month, date) = civil_from_days(day);
    match month_name(month) {
        "" => format!("{year:04}-{month:02}-{date:02}"),
        name => format!("{date} {name}"),
    }
}

fn month_name(month: i64) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

/// Replaces a leading ASCII minus with the typographic minus.
pub(super) fn with_minus(text: String) -> String {
    match text.strip_prefix('-') {
        Some(rest) => format!("−{rest}"),
        None => text,
    }
}

/// Where a moment sits across the plot. One moment, or a range of none, sits in the middle.
fn x_of(at: i64, first_at: i64, last_at: i64, plot: Rect) -> f32 {
    let span = last_at.saturating_sub(first_at);
    if span <= 0 {
        return plot.center().x;
    }
    let offset = at.saturating_sub(first_at);
    plot.min.x + fraction(offset, span) * plot.width()
}

/// Where an amount sits up the plot, from zero at the foot to `top` at the head.
fn y_of(amount: Money, top: Money, plot: Rect) -> f32 {
    let top = top.ten_thousandths();
    if top <= 0 {
        return plot.max.y;
    }
    let ratio = fraction(amount.ten_thousandths(), top);
    plot.max.y - ratio * plot.height()
}

/// `value / top` from 0 to 1, worked out in whole steps so no money becomes a float.
fn fraction(value: i64, top: i64) -> f32 {
    if top <= 0 {
        return 0.0;
    }
    let steps = i128::from(value.max(0)) * FRACTION_STEPS / i128::from(top);
    let steps = u16::try_from(steps.min(FRACTION_STEPS)).unwrap_or(10_000);
    f32::from(steps) / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plot() -> Rect {
        Rect::from_min_size(pos2(10.0, 20.0), vec2(120.0, 200.0))
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a test amount")
    }

    #[test]
    fn a_lone_moment_sits_in_the_middle_and_a_range_spreads_across_the_plot() {
        let plot = plot();
        assert!((x_of(7, 7, 7, plot) - plot.center().x).abs() < 0.01);
        assert!((x_of(100, 100, 200, plot) - plot.min.x).abs() < 0.01);
        assert!((x_of(200, 100, 200, plot) - plot.max.x).abs() < 0.01);
        assert!((x_of(150, 100, 200, plot) - plot.center().x).abs() < 0.01);
    }

    #[test]
    fn zero_is_at_the_foot_and_the_top_is_at_the_head() {
        let plot = plot();
        assert!((y_of(Money::ZERO, isk("12,050,000.00"), plot) - plot.max.y).abs() < 0.01);
        assert!((y_of(isk("12,050,000.00"), isk("12,050,000.00"), plot) - plot.min.y).abs() < 0.01);
        assert!(
            (y_of(isk("6,025,000.00"), isk("12,050,000.00"), plot) - plot.center().y).abs() < 0.01
        );
        assert!((y_of(isk("1,000.00"), Money::ZERO, plot) - plot.max.y).abs() < 0.01);
    }

    #[test]
    fn a_part_below_zero_adds_no_stack_height() {
        let day = Day {
            at: 0,
            total: isk("5,500,000,000.00"),
            values: vec![
                crate::net_worth::model::Value {
                    amount: isk("4,450,000,000.00"),
                    incomplete: false,
                },
                crate::net_worth::model::Value {
                    amount: isk("1,200,000,000.00"),
                    incomplete: false,
                },
                crate::net_worth::model::Value {
                    amount: isk("-150,000,000.00"),
                    incomplete: false,
                },
            ],
            older: Vec::new(),
            source: "jEve".to_owned(),
        };
        assert_eq!(
            day_tops(&day),
            vec![
                isk("4,450,000,000.00"),
                isk("5,650,000,000.00"),
                isk("5,650,000,000.00"),
            ]
        );
    }

    #[test]
    fn a_lone_day_bar_has_the_least_width() {
        let plot = plot();
        assert!((negative_width(7, 7, plot) - NEGATIVE_MIN_WIDTH).abs() < 0.01);
        assert!((negative_width(10, 5, plot) - NEGATIVE_MIN_WIDTH).abs() < 0.01);
    }

    #[test]
    fn a_short_range_bar_keeps_the_greatest_width() {
        let plot = plot();
        assert!((negative_width(0, 1_800, plot) - NEGATIVE_MAX_WIDTH).abs() < 0.01);
    }

    #[test]
    fn a_ninety_day_bar_keeps_its_one_day_step() {
        let plot = plot();
        let span = 90 * DAY_SECS;
        let step = fraction(DAY_SECS, span) * plot.width();
        assert!(step <= NEGATIVE_MAX_WIDTH);
        assert!((negative_width(0, span, plot) - step).abs() < 0.01);
    }

    #[test]
    fn a_negative_day_bar_starts_inside_the_plot() {
        let plot = plot();
        let day = Day {
            at: 0,
            total: isk("-150,000,000.00"),
            values: vec![crate::net_worth::model::Value {
                amount: isk("-150,000,000.00"),
                incomplete: false,
            }],
            older: Vec::new(),
            source: "jEve".to_owned(),
        };
        let tops = day_tops(&day);
        let stack_top = tops.last().copied().unwrap_or(Money::ZERO);
        let width = negative_width(0, DAY_SECS, plot);
        let bar = negative_bar(
            plot,
            plot.center().x,
            width,
            stack_top,
            day.total,
            isk("5,000,000,000.00"),
        );
        assert!((bar.max.y - plot.max.y).abs() < 0.01);
        assert!((bar.height() - NEGATIVE_MIN_HEIGHT).abs() < 0.01);
    }

    #[test]
    fn a_day_is_written_as_its_short_date() {
        assert_eq!(day_title(1_000_000_000), "9 Sep");
        assert_eq!(day_title(0), "1 Jan");
    }

    #[test]
    fn band_colors_stay_in_all_order() {
        assert_eq!(theme::BAND_COLORS.len(), Band::ALL.len());
        assert_eq!(
            band_color(Band::Part(mop_core::net_worth::Part::Assets)),
            theme::BAND_COLORS[0]
        );
        assert_eq!(band_color(Band::Plex), theme::BAND_COLORS[3]);
        assert_eq!(
            band_color(Band::Part(mop_core::net_worth::Part::Implants)),
            theme::BAND_COLORS[8]
        );
    }
}
