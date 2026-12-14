//! The empty card, the error line and the receipt: one short sentence with one button, the orange
//! line a failed load leaves above the last good data, and the hover explanation of one number.

use egui::{
    CornerRadius, Frame, Id, Margin, Rect, RichText, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};

use crate::theme::{Style, height, space, text};

use super::{ButtonKind, add_button, add_small_button};

/// The least width of a receipt's content, in points.
const RECEIPT_WIDTH: f32 = 260.0;

/// The inside margin of a card: `x` points at its sides, `y` at its top and bottom.
fn margin(x: f32, y: f32) -> Margin {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the kit's spaces are whole points well inside i8's range"
    )]
    Margin::symmetric(x as i8, y as i8)
}

/// The body text in the semibold face.
fn body_semibold() -> text::Text {
    text::Text {
        semibold: true,
        ..text::BODY
    }
}

/// Draws one short sentence in a card and, when `action` is set, its one primary button. The
/// caller passes the whole message: this adds no second line. Returns whether the button was
/// clicked.
pub fn empty(ui: &mut Ui, style: &Style, sentence: &str, action: Option<&str>) -> bool {
    let mut clicked = false;
    Frame::new()
        .inner_margin(margin(space::L, space::XL))
        .show(ui, |ui| {
            let width = ui.available_width();
            if width.is_finite() {
                ui.set_min_width(width);
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(
                RichText::new(sentence)
                    .font(text::BODY.font())
                    .color(style.text),
            );
            if let Some(action) = action {
                ui.add_space(space::M);
                if add_button(ui, style, action, ButtonKind::Primary).clicked() {
                    clicked = true;
                }
            }
        });
    clicked
}

/// Draws the orange line of a failed load and its `Retry` button. The caller places it above the
/// table it last loaded. Returns whether `Retry` was clicked.
pub fn error_line(ui: &mut Ui, style: &Style, what: &str) -> bool {
    let mut clicked = false;
    Frame::new()
        .inner_margin(margin(space::L, space::S))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S;
                ui.label(
                    RichText::new(what)
                        .font(text::BODY.font())
                        .color(style.stale),
                );
                if add_small_button(ui, style, "Retry", ButtonKind::Plain).clicked() {
                    clicked = true;
                }
            });
        });
    clicked
}

/// The words of one hover receipt: what the number is, its parts and where they come from.
#[derive(Debug, Clone, Copy)]
pub struct Receipt<'a> {
    /// The name of the thing the number is about, such as an item.
    pub title: &'a str,
    /// One word for what the number is, such as `To buy`.
    pub subtitle: Option<&'a str>,
    /// The parts behind the number, each a label and its value.
    pub lines: &'a [(&'a str, &'a str)],
    /// The number itself: its label and its value.
    pub total: (&'a str, &'a str),
    /// Where the values come from, such as the market and the age of the data.
    pub source: &'a str,
}

/// Draws a hover receipt: the title and subtitle, one row per line, a rule, the total row and the
/// source. The caller shows it inside a hover, for example with `response.on_hover_ui`.
pub fn receipt(ui: &mut Ui, style: &Style, receipt: &Receipt<'_>) {
    Frame::new()
        .inner_margin(margin(space::M, space::S))
        .show(ui, |ui| {
            ui.set_min_width(RECEIPT_WIDTH);
            ui.spacing_mut().item_spacing.y = 0.0;
            title(ui, style, receipt);
            ui.add_space(space::S);
            for (label, value) in receipt.lines {
                row(ui, style, label, value, false);
            }
            ui.add_space(space::XS);
            let (rule, _) = ui.allocate_exact_size(vec2(RECEIPT_WIDTH, 1.0), Sense::hover());
            ui.painter()
                .rect_filled(rule, CornerRadius::ZERO, style.line);
            ui.add_space(space::XS);
            row(ui, style, receipt.total.0, receipt.total.1, true);
            ui.add_space(space::XS);
            ui.label(
                RichText::new(receipt.source)
                    .font(text::SMALL.font())
                    .color(style.mute),
            );
        });
}

/// The title line: the title in semibold, then the subtitle in the mute colour.
fn title(ui: &mut Ui, style: &Style, receipt: &Receipt<'_>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S;
        ui.label(
            RichText::new(receipt.title)
                .font(body_semibold().font())
                .color(style.text),
        );
        if let Some(subtitle) = receipt.subtitle {
            ui.label(
                RichText::new(subtitle)
                    .font(text::BODY.font())
                    .color(style.mute),
            );
        }
    });
}

/// One `RECEIPT_ROW` tall row: its label on the left, its value against the right edge.
fn row(ui: &mut Ui, style: &Style, label: &str, value: &str, strong: bool) {
    let font = if strong {
        body_semibold().font()
    } else {
        text::SMALL.font()
    };
    let label_galley = super::text_galley(ui, label, style.text, font.clone(), false);
    let value_galley = super::text_galley(ui, value, style.text, font, false);
    let label_size = label_galley.size();
    let value_size = value_galley.size();
    let (rect, response) =
        ui.allocate_exact_size(vec2(RECEIPT_WIDTH, height::RECEIPT_ROW), Sense::hover());
    let label_rect = Rect::from_min_size(rect.min, vec2(label_size.x, rect.height()));
    let value_rect = Rect::from_min_size(
        pos2(rect.max.x - value_size.x, rect.min.y),
        vec2(value_size.x, rect.height()),
    );
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - label_size.y / 2.0),
        label_galley,
        style.text,
    );
    ui.painter().galley(
        pos2(value_rect.left(), rect.center().y - value_size.y / 2.0),
        value_galley,
        style.text,
    );
    name(ui, label_rect, response.id, label);
    name(ui, value_rect, response.id, value);
}

/// Gives one part of a row its accessible name, so a test can find it and its rect.
fn name(ui: &Ui, rect: Rect, id: Id, text: &str) {
    let part = ui.interact(rect, id.with(text), Sense::hover());
    part.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), text));
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn harness(build: impl FnMut(&mut Ui) + 'static) -> Harness<'static> {
        let style = Style::eve_dense();
        let mut build = build;
        // The bundled fonts, the semibold face among them, take effect on the pass after the
        // one that asks for them, so the first frame only sets the theme up.
        let mut first = true;
        let harness = Harness::builder()
            .with_size(vec2(400.0, 300.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if first {
                    first = false;
                    return;
                }
                build(ui);
            });
        Style::eve_dense().apply(&harness.ctx);
        harness
    }

    fn empty_harness(action: Option<&'static str>, clicks: Rc<Cell<usize>>) -> Harness<'static> {
        harness(move |ui| {
            let style = Style::eve_dense();
            if empty(ui, &style, "No hubs yet.", action) {
                clicks.set(clicks.get() + 1);
            }
        })
    }

    fn error_harness(clicks: Rc<Cell<usize>>) -> Harness<'static> {
        harness(move |ui| {
            let style = Style::eve_dense();
            if error_line(ui, &style, "Order books failed to load.") {
                clicks.set(clicks.get() + 1);
            }
        })
    }

    fn receipt_harness(receipt: Receipt<'static>) -> Harness<'static> {
        harness(move |ui| {
            let style = Style::eve_dense();
            super::receipt(ui, &style, &receipt);
        })
    }

    fn sample_receipt() -> Receipt<'static> {
        Receipt {
            title: "Hobgoblin II",
            subtitle: Some("To buy"),
            lines: &[("Sold/day", "45"), ("Stock", "7 days"), ("Listed", "−22")],
            total: ("To buy", "262"),
            source: "Forge sell, ESI, 4 min ago",
        }
    }

    #[test]
    fn the_empty_card_draws_its_sentence_and_its_one_button() {
        let clicks = Rc::new(Cell::new(0));
        let mut with_action = empty_harness(Some("Add hub"), Rc::clone(&clicks));
        with_action.run_steps(2);
        let sentence = with_action.get_by_label("No hubs yet.").rect();
        let button = with_action.get_by_label("Add hub").rect();
        assert!(with_action.query_by_label("No hubs yet.").is_some());
        assert_eq!(button.height(), 28.0);
        assert!((button.top() - sentence.bottom() - space::M).abs() < 0.5);
        with_action.get_by_label("Add hub").click();
        with_action.run_steps(2);
        assert_eq!(clicks.get(), 1);

        let none = Rc::new(Cell::new(0));
        let mut without_action = empty_harness(None, Rc::clone(&none));
        without_action.run_steps(2);
        assert!(without_action.query_by_label("No hubs yet.").is_some());
        assert!(without_action.query_by_label("Add hub").is_none());
        assert_eq!(none.get(), 0);
    }

    #[test]
    fn the_error_line_draws_the_what_and_a_retry_that_clicks() {
        let clicks = Rc::new(Cell::new(0));
        let mut harness = error_harness(Rc::clone(&clicks));
        harness.run_steps(2);
        assert!(
            harness
                .query_by_label("Order books failed to load.")
                .is_some()
        );
        assert_eq!(harness.get_by_label("Retry").rect().height(), 24.0);
        harness.get_by_label("Retry").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn the_receipt_shows_every_text_and_20_px_rows() {
        let mut harness = receipt_harness(sample_receipt());
        harness.run_steps(2);
        for text in [
            "Hobgoblin II",
            "Sold/day",
            "45",
            "Stock",
            "7 days",
            "Listed",
            "−22",
            "262",
            "Forge sell, ESI, 4 min ago",
        ] {
            assert!(
                harness.query_by_label(text).is_some(),
                "missing {text:?} in the receipt"
            );
        }
        assert_eq!(harness.query_all_by_label("To buy").count(), 2);
        for label in ["Sold/day", "Stock", "Listed"] {
            assert!(
                (harness.get_by_label(label).rect().height() - height::RECEIPT_ROW).abs() < 0.5
            );
        }
    }

    #[test]
    fn the_receipt_values_share_one_right_edge_and_the_receipt_is_wide_enough() {
        let mut harness = receipt_harness(sample_receipt());
        harness.run_steps(2);
        let values = ["45", "7 days", "−22"].map(|value| harness.get_by_label(value).rect());
        assert!((values[1].max.x - values[0].max.x).abs() < 0.5);
        assert!((values[2].max.x - values[0].max.x).abs() < 0.5);
        let title = harness.get_by_label("Hobgoblin II").rect();
        assert!(values[0].max.x - title.left() >= 260.0);
        let total = harness.get_by_label("262").rect();
        assert!((total.max.x - values[0].max.x).abs() < 0.5);
    }
}
