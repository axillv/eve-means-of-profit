//! The setting chip ("Budget 500M ▾"), its compact form for card headers, and the filter segments
//! ("All 14 | Buy now 6"). Pages use these instead of drawing their own.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::sync::Arc;

use egui::epaint::PathStroke;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Galley, Key, Layout, Margin,
    Modifiers, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, TextEdit, TextWrapMode,
    Ui, UiBuilder, WidgetInfo, WidgetText, WidgetType, pos2, vec2,
};

use crate::theme::{Style, height, space, text};

/// The width of a numeric form field, in points.
pub const FIELD_WIDTH: f32 = 120.0;
/// The side padding of a form field's text, in points.
const FIELD_PAD: f32 = 8.0;
/// The room a clearable search field keeps at its right end for the clear mark, in points.
const CLEAR_WIDTH: f32 = 24.0;
/// The right text margin of a clearable search field, leaving the clear mark clear of the text.
const CLEAR_TEXT_RIGHT: i8 = 28;
/// Half the width of a dropdown field's mark, in points.
const DROP_HALF: f32 = 4.0;
/// Half the height of a dropdown field's mark, in points.
const DROP_HEIGHT: f32 = 2.0;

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
    // A chip without a label starts at its value.
    let label_gap = if label.is_empty() { 0.0 } else { gap };
    let mark = 4.0;
    let width = pad + label_galley.size().x + label_gap + value_galley.size().x + gap + mark + pad;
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
    for (galley, part, color, after) in [
        (label_galley, label, style.mute, label_gap),
        (value_galley, value, colors.value, gap),
    ] {
        let pos = pos2(x, y - galley.size().y / 2.0);
        let part_rect = Rect::from_min_size(pos, galley.size());
        // The parts stay readable on their own; only the chip itself takes the click.
        ui.interact(part_rect, response.id.with(part), Sense::hover())
            .widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), part));
        x += galley.size().x + after;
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
            format!("{label} {value}").trim_start(),
        )
    });
    response
}

/// Draws a text field as the form rows show it: 28 points tall, background and outline from the
/// theme, `width` wide and its text aligned as `align` asks. Returns the field's response.
pub fn text_input(
    ui: &mut Ui,
    style: &Style,
    text: &mut String,
    label: &str,
    width: f32,
    align: Align,
) -> Response {
    input_field(
        ui,
        style,
        text,
        label,
        None,
        width,
        height::CONTROL,
        text::BODY,
        align,
        false,
    )
}

/// Draws a search field: a text field with `hint` in grey while it is empty. Its accessible name
/// is the hint. `compact` draws it 24 points tall in the small text.
pub fn search_input(
    ui: &mut Ui,
    style: &Style,
    text: &mut String,
    hint: &str,
    width: f32,
    compact: bool,
) -> Response {
    let (field_height, font) = if compact {
        (height::COMPACT, text::LABEL)
    } else {
        (height::CONTROL, text::BODY)
    };
    input_field(
        ui,
        style,
        text,
        hint,
        Some(hint),
        width,
        field_height,
        font,
        Align::Min,
        false,
    )
}

/// Draws a search field like [`search_input`] with an x at its right end while it holds text.
/// Clicking the x empties the field and leaves the cursor in it. Escape in a focused field empties
/// it and is consumed, so nothing else reacts to the key.
pub fn clearable_search_input(
    ui: &mut Ui,
    style: &Style,
    text: &mut String,
    hint: &str,
    width: f32,
    compact: bool,
) -> Response {
    let (field_height, font) = if compact {
        (height::COMPACT, text::LABEL)
    } else {
        (height::CONTROL, text::BODY)
    };
    input_field(
        ui,
        style,
        text,
        hint,
        Some(hint),
        width,
        field_height,
        font,
        Align::Min,
        true,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "one field: its text, names, optional hint, width, height, font, alignment and clear mark"
)]
fn input_field(
    ui: &mut Ui,
    style: &Style,
    text: &mut String,
    label: &str,
    hint: Option<&str>,
    width: f32,
    field_height: f32,
    font: text::Text,
    align: Align,
    clearable: bool,
) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(width, field_height), Sense::hover());
    paint_field(ui, style, rect, style.line);
    if let Some(hint) = hint
        && text.is_empty()
    {
        let rich = RichText::new(hint).font(font.font()).color(style.mute);
        let max_text = (rect.width() - 2.0 * FIELD_PAD).max(0.0);
        let galley = WidgetText::from(rich).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            max_text,
            font.font(),
        );
        let pos = pos2(
            rect.left() + FIELD_PAD,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, style.mute);
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let current = text.clone();
    let margin = if clearable {
        Margin {
            left: 8,
            right: CLEAR_TEXT_RIGHT,
            top: 0,
            bottom: 0,
        }
    } else {
        Margin::symmetric(8, 0)
    };
    let mut response = child.add(
        TextEdit::singleline(text)
            .font(font.font())
            .text_color(style.text)
            .frame(Frame::NONE.inner_margin(margin))
            .desired_width(rect.width())
            .min_size(vec2(rect.width(), rect.height()))
            .horizontal_align(align)
            .vertical_align(Align::Center),
    );
    if response.has_focus() {
        paint_field_outline(ui, style, rect, style.accent);
    } else if response.hovered() {
        paint_field_outline(ui, style, rect, style.tick);
    }
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), label);
        info.current_text_value = Some(current.clone());
        info
    });
    if clearable {
        if !text.is_empty() {
            let clear_rect =
                Rect::from_min_max(pos2(rect.right() - CLEAR_WIDTH, rect.top()), rect.max);
            let galley = super::text_galley(
                ui,
                egui_phosphor::regular::X,
                style.mute,
                font.font(),
                false,
            );
            super::paint_centered(ui, clear_rect, galley, style.mute);
            let clear = ui
                .interact(clear_rect, response.id.with("clear"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Clear");
            clear.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), "Clear search")
            });
            if clear.clicked() {
                text.clear();
                response.mark_changed();
                response.request_focus();
            }
        }
        let has_keyboard = response.has_focus() || response.lost_focus();
        if has_keyboard
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
            && !text.is_empty()
        {
            text.clear();
            response.mark_changed();
        }
    }
    response
}

/// Draws a dropdown field: a muted arrow at the right of a field-shaped button. `accessible` is
/// the widget's name; `value` is what it shows.
pub fn dropdown_field(
    ui: &mut Ui,
    style: &Style,
    accessible: &str,
    value: &str,
    width: f32,
    open: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, height::CONTROL), Sense::click());
    let outline = if open {
        style.accent
    } else if response.hovered() {
        style.tick
    } else {
        style.line
    };
    paint_field(ui, style, rect, outline);
    let font = text::BODY.font();
    let max_text = (rect.width() - 2.0 * FIELD_PAD - space::M - DROP_HALF).max(0.0);
    let rich = RichText::new(value).font(font.clone()).color(style.text);
    let galley =
        WidgetText::from(rich).into_galley(ui, Some(TextWrapMode::Truncate), max_text, font);
    let text_pos = pos2(
        rect.left() + FIELD_PAD,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(text_pos, galley, style.text);
    let arrow_x = rect.right() - space::M;
    let arrow_y = rect.center().y;
    let tip = vec![
        pos2(arrow_x - DROP_HALF, arrow_y - DROP_HEIGHT),
        pos2(arrow_x + DROP_HALF, arrow_y - DROP_HEIGHT),
        pos2(arrow_x, arrow_y + DROP_HEIGHT),
    ];
    ui.painter()
        .add(Shape::convex_polygon(tip, style.mute, PathStroke::NONE));
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), accessible));
    response
}

/// Draws a muted unit after a field, in the body text.
pub fn unit(ui: &mut Ui, style: &Style, text: &str) -> Response {
    ui.label(
        RichText::new(text)
            .font(text::BODY.font())
            .color(style.mute),
    )
}

fn paint_field(ui: &Ui, style: &Style, rect: Rect, outline: Color32) {
    ui.painter().rect(
        rect,
        CornerRadius::same(style.icon_radius),
        style.bg,
        Stroke::new(1.0, outline),
        StrokeKind::Inside,
    );
}

fn paint_field_outline(ui: &Ui, style: &Style, rect: Rect, outline: Color32) {
    ui.painter().rect(
        rect,
        CornerRadius::same(style.icon_radius),
        Color32::TRANSPARENT,
        Stroke::new(1.0, outline),
        StrokeKind::Inside,
    );
}

/// Draws a row of choice segments such as "Sell orders | Buy order", with `selected` filled.
/// Returns the index of the cell clicked this frame, if any.
pub fn choices(ui: &mut Ui, style: &Style, labels: &[&str], selected: usize) -> Option<usize> {
    let names: Vec<String> = labels.iter().map(|label| (*label).to_owned()).collect();
    draw_segments(ui, style, &names, selected, None)
}

/// Draws [`choices`] whose last cell is greyed out and says why on hover, when `last_off` has the
/// words.
pub fn choices_last_off(
    ui: &mut Ui,
    style: &Style,
    labels: &[&str],
    selected: usize,
    last_off: Option<&str>,
) -> Option<usize> {
    let names: Vec<String> = labels.iter().map(|label| (*label).to_owned()).collect();
    draw_segments(ui, style, &names, selected, last_off)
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
    let names: Vec<String> = items
        .iter()
        .map(|(label, count)| format!("{label} {count}"))
        .collect();
    draw_segments(ui, style, &names, selected, None)
}

fn draw_segments(
    ui: &mut Ui,
    style: &Style,
    names: &[String],
    selected: usize,
    last_off: Option<&str>,
) -> Option<usize> {
    if names.is_empty() {
        return None;
    }
    let font = text::LABEL.font();
    let colors: Vec<Color32> = (0..names.len())
        .map(|index| {
            if index == selected {
                style.text
            } else if last_off.is_some() && index.checked_add(1) == Some(names.len()) {
                style.mute.gamma_multiply(0.5)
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
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "a segment count stays far below 2^24, where f32 holds whole points exactly"
    )]
    let gaps = divider * names.len().saturating_sub(1) as f32;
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
        let at_end = index.checked_add(1) == Some(names.len());
        let cell = Rect::from_min_size(
            pos2(x, inner.min.y),
            vec2(galley.size().x + 2.0 * pad, inner.height()),
        );
        if index == selected {
            ui.painter()
                .rect_filled(cell, CornerRadius::ZERO, style.row);
        }
        let off = last_off.filter(|_| at_end);
        let sense = if off.is_some() {
            Sense::hover()
        } else {
            Sense::click()
        };
        let response = ui.interact(cell, row.id.with(index), sense);
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Button,
                ui.is_enabled() && off.is_none(),
                index == selected,
                name.as_str(),
            )
        });
        super::paint_centered(ui, cell, Arc::clone(galley), *color);
        if response.clicked() {
            clicked = Some(index);
        }
        if let Some(why) = off {
            response.on_hover_text(why);
        }
        x += cell.width();
        if !at_end {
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

    #[test]
    fn choice_segments_name_each_choice_and_return_the_clicked_one() {
        let clicks = Rc::new(Cell::new(None));
        let clicks_out = Rc::clone(&clicks);
        let style = Style::eve_dense();
        let mut harness = Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if let Some(index) = choices(ui, &style, &["Sell orders", "Buy order"], 0) {
                    clicks_out.set(Some(index));
                }
            });
        harness.run_steps(2);
        for name in ["Sell orders", "Buy order"] {
            let node = harness.get_by_label(name);
            assert_eq!(node.rect().height(), 26.0, "{name}");
        }
        harness.get_by_label("Buy order").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), Some(1));
    }

    #[test]
    fn a_text_input_keeps_the_control_height_and_takes_its_text() {
        use std::cell::RefCell;
        let text = Rc::new(RefCell::new(String::new()));
        let text_out = Rc::clone(&text);
        let style = Style::eve_dense();
        let mut harness = Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                let mut held = text_out.borrow_mut();
                text_input(ui, &style, &mut held, "Name", FIELD_WIDTH, Align::Max);
            });
        harness.run_steps(2);
        let field = harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Name");
        assert_eq!(field.rect().height(), 28.0);
        assert!((field.rect().width() - FIELD_WIDTH).abs() < 0.01);
        *text.borrow_mut() = "typed".to_owned();
        harness.run_steps(2);
        assert!(harness.query_by_label("Name").is_some());
    }

    #[test]
    fn a_dropdown_field_names_itself_and_keeps_the_control_height() {
        let style = Style::eve_dense();
        let mut harness = Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                dropdown_field(ui, &style, "From Jita 4-4", "Jita 4-4", 220.0, false);
            });
        harness.run_steps(2);
        let node = harness.get_by_role_and_label(egui::accesskit::Role::Button, "From Jita 4-4");
        assert_eq!(node.rect().height(), 28.0);
        assert!((node.rect().width() - 220.0).abs() < 0.01);
    }

    #[test]
    fn a_long_dropdown_value_ends_in_an_ellipsis_inside_the_field() {
        const LONG: &str =
            "Jita Trade Fortress of the Caldari Navy Assembly Plant and Shipyard Number One";
        fn collect(shape: &Shape, text: &str, found: &mut Vec<(Rect, bool, String)>) {
            match shape {
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, text, found);
                    }
                }
                Shape::Text(shown) => {
                    if shown.galley.text() == text {
                        found.push((
                            Rect::from_min_size(shown.pos, shown.galley.size()),
                            shown.galley.elided,
                            shown.galley.rows[0].text(),
                        ));
                    }
                }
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
        let style = Style::eve_dense();
        let mut harness = Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                let accessible = format!("From {LONG}");
                dropdown_field(ui, &style, &accessible, LONG, 220.0, false);
            });
        harness.run_steps(2);
        let accessible = format!("From {LONG}");
        let field = harness
            .get_by_role_and_label(egui::accesskit::Role::Button, accessible.as_str())
            .rect();
        let mut found = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, LONG, &mut found);
        }
        assert_eq!(found.len(), 1, "the value is drawn once");
        let (text_rect, elided, row) = &found[0];
        assert!(*elided, "the value is truncated");
        assert!(
            row.ends_with('…'),
            "the truncated value ends in an ellipsis: {row}"
        );
        assert!(
            field.contains_rect(*text_rect),
            "the text {text_rect:?} stays inside its box {field:?}"
        );
    }
}
