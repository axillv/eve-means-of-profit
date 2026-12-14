//! Tags, one-word states and the icon button: the small marks of the kit.

use egui::{
    Color32, CornerRadius, Response, Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType, vec2,
};

use crate::theme::{Style, height, text};

/// The corner radius of a tag, in points.
const TAG_RADIUS: u8 = 9;

/// Side padding of a tag, in points.
const TAG_PAD: f32 = 7.0;

/// The four tones of a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Neutral context.
    Plain,
    /// A warning, such as a spike.
    Warn,
    /// Something good.
    Good,
    /// Something bad.
    Bad,
}

/// A tag's outline and text colours for `tone`.
pub fn tag_colors(style: &Style, tone: Tone) -> (Color32, Color32) {
    match tone {
        Tone::Plain => (style.tick, style.mute),
        Tone::Warn => (style.stale, style.stale),
        Tone::Good => (style.pos, style.pos),
        Tone::Bad => (style.neg, style.neg),
    }
}

/// Draws `text` as a round 18 px tag of `tone`, with a one point outline and no fill. A tag
/// hovers but does not click.
pub fn tag(ui: &mut Ui, style: &Style, text: &str, tone: Tone) -> Response {
    let (outline, color) = tag_colors(style, tone);
    let galley = super::text_galley(ui, text, color, text::SMALL.font(), false);
    let size = vec2(galley.size().x + 2.0 * TAG_PAD, height::TAG);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(TAG_RADIUS),
        Color32::TRANSPARENT,
        Stroke::new(1.0, outline),
        StrokeKind::Inside,
    );
    super::paint_centered(ui, rect, galley, color);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), text));
    response
}

/// The one words a cell can show in place of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nothing is listed to buy.
    SoldOut,
    /// Someone else lists the item cheaper.
    Undercut,
    /// The price is too old to trust.
    Stale,
    /// The order or job has run out.
    Expired,
    /// The order has reached its ISK limit.
    Capped,
    /// The figure is not known.
    Missing,
}

impl State {
    /// The word the cell shows for this state.
    pub fn word(self) -> &'static str {
        match self {
            State::SoldOut => "Sold out",
            State::Undercut => "Undercut",
            State::Stale => "Stale",
            State::Expired => "Expired",
            State::Capped => "Capped",
            State::Missing => "Missing",
        }
    }

    /// The colour the word is drawn in.
    pub fn color(self, style: &Style) -> Color32 {
        match self {
            State::SoldOut | State::Undercut | State::Stale | State::Expired => style.stale,
            State::Capped | State::Missing => style.mute,
        }
    }
}

/// Draws the word of `state` as plain text in its colour, without a box. `small` sets it in the
/// small text size instead of the body one.
pub fn state(ui: &mut Ui, style: &Style, state: State, small: bool) -> Response {
    let word = state.word();
    let color = state.color(style);
    let font = if small {
        text::SMALL.font()
    } else {
        text::BODY.font()
    };
    let galley = super::text_galley(ui, word, color, font, false);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    super::paint_centered(ui, rect, galley, color);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), word));
    response
}

/// Draws `icon` as a clickable 24 by 24 square with `name` as its tooltip and accessible name.
pub fn icon_button(ui: &mut Ui, style: &Style, icon: &str, name: &str) -> Response {
    let galley = super::text_galley(ui, icon, style.text, text::LABEL.font(), false);
    let (rect, response) =
        ui.allocate_exact_size(vec2(height::COMPACT, height::COMPACT), Sense::click());
    // The kit keeps egui's accent outline on hover; the resting outline is the theme's line.
    let stroke = if response.hovered() {
        ui.visuals().widgets.hovered.bg_stroke
    } else {
        Stroke::new(1.0, style.line)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(style.control_radius),
        style.row,
        stroke,
        StrokeKind::Inside,
    );
    super::paint_centered(ui, rect, galley, style.text);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name));
    response.on_hover_text(name)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use egui_phosphor::regular::COPY;

    use super::*;

    fn tag_harness(clicks: Rc<Cell<usize>>) -> Harness<'static> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if tag(ui, &style, "Spike", Tone::Warn).clicked() {
                    clicks.set(clicks.get() + 1);
                }
            })
    }

    fn icon_harness(clicks: Rc<Cell<usize>>) -> Harness<'static> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if icon_button(ui, &style, COPY, "Copy name").clicked() {
                    clicks.set(clicks.get() + 1);
                }
            })
    }

    #[test]
    fn the_tag_tones_map_onto_the_theme_colours() {
        let style = Style::eve_dense();
        assert_eq!(tag_colors(&style, Tone::Plain), (style.tick, style.mute));
        assert_eq!(tag_colors(&style, Tone::Warn), (style.stale, style.stale));
        assert_eq!(tag_colors(&style, Tone::Good), (style.pos, style.pos));
        assert_eq!(tag_colors(&style, Tone::Bad), (style.neg, style.neg));
    }

    #[test]
    fn a_tag_is_18_px_high_and_does_not_click() {
        let clicks = Rc::new(Cell::new(0));
        let mut harness = tag_harness(Rc::clone(&clicks));
        harness.run_steps(2);
        assert!(harness.query_by_label("Spike").is_some());
        assert_eq!(harness.get_by_label("Spike").rect().height(), 18.0);
        harness.get_by_label("Spike").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), 0);
    }

    #[test]
    fn the_states_say_their_words_and_take_their_colours() {
        let style = Style::eve_dense();
        let words = [
            State::SoldOut,
            State::Undercut,
            State::Stale,
            State::Expired,
            State::Capped,
            State::Missing,
        ];
        assert_eq!(
            words.map(State::word),
            [
                "Sold out", "Undercut", "Stale", "Expired", "Capped", "Missing",
            ]
        );
        assert_eq!(State::Undercut.color(&style), style.stale);
        assert_eq!(State::Capped.color(&style), style.mute);
        assert_eq!(State::Missing.color(&style), style.mute);
    }

    #[test]
    fn an_icon_button_is_24_px_and_clicks() {
        let clicks = Rc::new(Cell::new(0));
        let mut harness = icon_harness(Rc::clone(&clicks));
        harness.run_steps(2);
        let rect = harness.get_by_label("Copy name").rect();
        assert_eq!(rect.width(), 24.0);
        assert_eq!(rect.height(), 24.0);
        harness.get_by_label("Copy name").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), 1);
    }
}
