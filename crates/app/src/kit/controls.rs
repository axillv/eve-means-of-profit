//! The setting chip ("Budget 500M ▾"), its compact form for card headers, and the filter segments
//! ("All 14 | Buy now 6"). Pages use these instead of drawing their own.

use std::sync::Arc;

use egui::epaint::PathStroke;
use egui::{
    Color32, CornerRadius, FontId, Galley, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui,
    WidgetInfo, WidgetType, pos2, vec2,
};

use crate::theme::{Style, height, space, text};

/// The three looks of a setting chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipState {
    /// The setting rests at its usual value.
    Plain,
    /// The popover behind the chip is open.
    Open,
    /// The value should change what the player does, such as a stale price.
    Warn,
}

/// The colours of one chip: its fill, its outline and its value's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipColors {
    pub fill: Color32,
    pub outline: Color32,
    pub value: Color32,
}

/// The colours of a chip in `state`: plain, open or a warning.
pub fn chip_colors(style: &Style, state: ChipState) -> ChipColors {
    match state {
        ChipState::Plain => ChipColors {
            fill: style.bg,
            outline: style.line,
            value: style.text,
        },
        ChipState::Open => ChipColors {
            fill: style.row,
            outline: style.accent,
            value: style.text,
        },
        ChipState::Warn => ChipColors {
            fill: style.bg,
            outline: style.stale,
            value: style.stale,
        },
    }
}

/// Draws a setting chip: a muted label, its value and a small drop mark, 28 points tall and
/// clickable. Its accessible name is the label and the value together.
pub fn chip(ui: &mut Ui, style: &Style, label: &str, value: &str, state: ChipState) -> Response {
    draw_chip(
        ui,
        style,
        label,
        value,
        state,
        height::CONTROL,
        text::LABEL.font(),
    )
}

/// Draws the same chip 24 points tall for a card header, in the small text.
pub fn compact_chip(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    value: &str,
    state: ChipState,
) -> Response {
    draw_chip(
        ui,
        style,
        label,
        value,
        state,
        height::COMPACT,
        text::SMALL.font(),
    )
}

/// One chip, at `height` and in `font`.
fn draw_chip(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    value: &str,
    state: ChipState,
    height: f32,
    font: FontId,
) -> Response {
    let colors = chip_colors(style, state);
    let label_galley = super::text_galley(ui, label, style.mute, font.clone(), false);
    let value_galley = super::text_galley(ui, value, colors.value, font, false);
    let pad = 10.0;
    let gap = space::XS;
    let mark = 4.0;
    let width = pad + label_galley.size().x + gap + value_galley.size().x + gap + mark + pad;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    ui.painter().rect(
        rect,
        CornerRadius::same(style.control_radius),
        colors.fill,
        Stroke::new(1.0, colors.outline),
        StrokeKind::Inside,
    );
    let y = rect.center().y;
    let mut x = rect.min.x + pad;
    for (galley, part, color) in [
        (label_galley, label, style.mute),
        (value_galley, value, colors.value),
    ] {
        let pos = pos2(x, y - galley.size().y / 2.0);
        let part_rect = Rect::from_min_size(pos, galley.size());
        // The parts stay readable on their own; only the chip itself takes the click.
        ui.interact(part_rect, response.id.with(part), Sense::hover())
            .widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), part));
        x += galley.size().x + gap;
        ui.painter().galley(pos, galley, color);
    }
    let tip = vec![
        pos2(x, y - 2.0),
        pos2(x + mark, y - 2.0),
        pos2(x + mark / 2.0, y + 2.0),
    ];
    ui.painter()
        .add(Shape::convex_polygon(tip, style.mute, PathStroke::NONE));
    // One name for the whole chip; its label and value parts stay separately readable.
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            ui.is_enabled(),
            format!("{label} {value}"),
        )
    });
    response
}

/// Draws a row of filter segments such as "All 14 | Buy now 6", with `selected` filled. Returns
/// the index of the cell clicked this frame, if any.
pub fn segments(
    ui: &mut Ui,
    style: &Style,
    items: &[(&str, usize)],
    selected: usize,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let font = text::LABEL.font();
    let names: Vec<String> = items
        .iter()
        .map(|(label, count)| format!("{label} {count}"))
        .collect();
    let colors: Vec<Color32> = (0..names.len())
        .map(|index| {
            if index == selected {
                style.text
            } else {
                style.mute
            }
        })
        .collect();
    let galleys: Vec<Arc<Galley>> = names
        .iter()
        .zip(&colors)
        .map(|(name, color)| super::text_galley(ui, name, *color, font.clone(), false))
        .collect();
    let pad = 12.0;
    let divider = 1.0;
    let cells: f32 = galleys
        .iter()
        .map(|galley| galley.size().x + 2.0 * pad)
        .sum();
    #[expect(
        clippy::cast_precision_loss,
        reason = "a segment count stays far below 2^24, where f32 holds whole points exactly"
    )]
    let gaps = divider * items.len().saturating_sub(1) as f32;
    let width = 2.0 + cells + gaps;
    let (rect, row) = ui.allocate_exact_size(vec2(width, height::CONTROL), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(style.control_radius),
        Color32::TRANSPARENT,
        Stroke::new(1.0, style.line),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(1.0);
    let mut x = inner.min.x;
    let mut clicked = None;
    let mut dividers = Vec::new();
    let parts = names.iter().zip(&galleys).zip(&colors);
    for (index, ((name, galley), color)) in parts.enumerate() {
        let cell = Rect::from_min_size(
            pos2(x, inner.min.y),
            vec2(galley.size().x + 2.0 * pad, inner.height()),
        );
        if index == selected {
            ui.painter()
                .rect_filled(cell, CornerRadius::ZERO, style.row);
        }
        let response = ui.interact(cell, row.id.with(index), Sense::click());
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name.as_str())
        });
        super::paint_centered(ui, cell, Arc::clone(galley), *color);
        if response.clicked() {
            clicked = Some(index);
        }
        x += cell.width();
        if index + 1 < items.len() {
            dividers.push(x);
            x += divider;
        }
    }
    for x in dividers {
        ui.painter()
            .vline(x, inner.y_range(), Stroke::new(1.0, style.line));
    }
    clicked
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use egui::Shape;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn chip_harness(
        label: &'static str,
        value: &'static str,
        state: ChipState,
        compact: bool,
        clicks: Rc<Cell<usize>>,
    ) -> Harness<'static> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                let response = if compact {
                    compact_chip(ui, &style, label, value, state)
                } else {
                    chip(ui, &style, label, value, state)
                };
                if response.clicked() {
                    clicks.set(clicks.get() + 1);
                }
            })
    }

    fn segments_harness(clicks: Rc<Cell<Option<usize>>>) -> Harness<'static> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                let items = [("All", 14), ("Buy now", 6), ("Flagged", 4)];
                if let Some(index) = segments(ui, &style, &items, 0) {
                    clicks.set(Some(index));
                }
            })
    }

    /// Every laid out text and the colour it is painted in.
    fn text_fallbacks(harness: &Harness<'static>) -> Vec<(String, Color32)> {
        fn collect(shape: &Shape, out: &mut Vec<(String, Color32)>) {
            match shape {
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                Shape::Text(text) => out.push((text.galley.text().to_owned(), text.fallback_color)),
                Shape::Noop
                | Shape::Circle(_)
                | Shape::Ellipse(_)
                | Shape::LineSegment { .. }
                | Shape::Path(_)
                | Shape::Rect(_)
                | Shape::Mesh(_)
                | Shape::QuadraticBezier(_)
                | Shape::CubicBezier(_)
                | Shape::Callback(_) => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn the_chip_states_map_onto_the_theme_colours() {
        let style = Style::eve_dense();
        assert_eq!(
            chip_colors(&style, ChipState::Plain),
            ChipColors {
                fill: style.bg,
                outline: style.line,
                value: style.text,
            }
        );
        assert_eq!(
            chip_colors(&style, ChipState::Open),
            ChipColors {
                fill: style.row,
                outline: style.accent,
                value: style.text,
            }
        );
        assert_eq!(
            chip_colors(&style, ChipState::Warn),
            ChipColors {
                fill: style.bg,
                outline: style.stale,
                value: style.stale,
            }
        );
    }

    #[test]
    fn a_chip_names_its_parts_and_keeps_the_control_height() {
        let mut plain = chip_harness(
            "Budget",
            "500M",
            ChipState::Plain,
            false,
            Rc::new(Cell::new(0)),
        );
        plain.run_steps(2);
        assert_eq!(plain.query_all_by_label("Budget 500M").count(), 1);
        assert_eq!(plain.query_all_by_label("Budget").count(), 1);
        assert_eq!(plain.query_all_by_label("500M").count(), 1);
        assert_eq!(plain.get_by_label("Budget 500M").rect().height(), 28.0);

        let mut compact = chip_harness(
            "Budget",
            "500M",
            ChipState::Plain,
            true,
            Rc::new(Cell::new(0)),
        );
        compact.run_steps(2);
        assert_eq!(compact.query_all_by_label("Budget 500M").count(), 1);
        assert_eq!(compact.get_by_label("Budget 500M").rect().height(), 24.0);
    }

    #[test]
    fn a_chip_click_is_counted_once() {
        let clicks = Rc::new(Cell::new(0));
        let mut harness = chip_harness(
            "Budget",
            "500M",
            ChipState::Plain,
            false,
            Rc::clone(&clicks),
        );
        harness.run_steps(2);
        harness.get_by_label("Budget 500M").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn a_warn_chip_paints_its_value_in_the_stale_colour() {
        let style = Style::eve_dense();
        let mut harness = chip_harness(
            "Prices",
            "Stale",
            ChipState::Warn,
            false,
            Rc::new(Cell::new(0)),
        );
        harness.run_steps(2);
        let texts = text_fallbacks(&harness);
        let (_, color) = texts
            .iter()
            .find(|(text, _)| text == "Stale")
            .expect("the value is drawn");
        assert_eq!(*color, style.stale);
        let (_, color) = texts
            .iter()
            .find(|(text, _)| text == "Prices")
            .expect("the label is drawn");
        assert_eq!(*color, style.mute);
    }

    #[test]
    fn the_segments_name_each_cell_and_return_the_clicked_one() {
        let clicks = Rc::new(Cell::new(None));
        let mut harness = segments_harness(Rc::clone(&clicks));
        harness.run_steps(2);
        for name in ["All 14", "Buy now 6", "Flagged 4"] {
            assert_eq!(harness.query_all_by_label(name).count(), 1, "{name}");
            assert_eq!(harness.get_by_label(name).rect().height(), 26.0, "{name}");
        }
        harness.get_by_label("Buy now 6").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), Some(1));
    }
}
