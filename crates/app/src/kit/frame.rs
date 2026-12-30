//! The page frame, the page header and the card footer: the parts every rebuilt page shares.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use egui::{
    Align, Color32, Frame, Layout, Rect, RichText, Sense, Stroke, TextStyle, Ui, UiBuilder, Vec2,
    pos2, vec2,
};

use super::{ButtonKind, add_button, add_enabled_button};
use crate::theme::{Style, height, space, text};

/// The page frame: no fill, the page margin around `add`, laid out downwards.
pub fn page<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .inner_margin(space::L)
        .show(ui, |ui| ui.vertical(add).inner)
        .inner
}

/// The words of a page's title row.
#[derive(Debug, Clone, Copy)]
pub struct Header<'a> {
    /// The page title, in the page text size.
    pub title: &'a str,
    /// When the page was refreshed, for example `Updated 4 min ago`; the whole text.
    pub age: Option<&'a str>,
    /// Whether the age has passed its saved limit and is drawn in the stale colour.
    pub age_stale: bool,
    /// What the age label shows while hovered, such as the old files it counts.
    pub age_hover: Option<&'a str>,
    /// The one action of the page, drawn as an outlined button at the right end.
    pub action: Option<&'a str>,
}

/// Draws the title row of a page: the title, the gap and `tabs` on the left, the age and the
/// action on the right, then exactly one card gap under it. Returns whether the action was
/// clicked. A page has at most one action, and it lives here.
pub fn page_header(
    ui: &mut Ui,
    style: &Style,
    header: Header<'_>,
    tabs: impl FnOnce(&mut Ui),
) -> bool {
    page_header_buttons(ui, style, header, None, tabs).0
}

/// Draws [`page_header`] with a plain button left of the action. Returns whether the action and
/// the plain button were clicked.
pub fn page_header_with_plain(
    ui: &mut Ui,
    style: &Style,
    header: Header<'_>,
    plain: Option<&str>,
    tabs: impl FnOnce(&mut Ui),
) -> (bool, bool) {
    page_header_buttons(ui, style, header, plain, tabs)
}

fn page_header_buttons(
    ui: &mut Ui,
    style: &Style,
    header: Header<'_>,
    plain: Option<&str>,
    tabs: impl FnOnce(&mut Ui),
) -> (bool, bool) {
    // The row and its gap are exact: neither inserts the layout's item spacing.
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::PAGE_HEADER),
        Sense::hover(),
    );
    let mut clicked = false;
    let mut plain_clicked = false;
    {
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.spacing_mut().item_spacing = Vec2::ZERO;
        row.label(
            RichText::new(header.title)
                .font(text::PAGE.font())
                .color(style.text),
        );
        row.add_space(space::L);
        tabs(&mut row);
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(action) = header.action {
                clicked = add_button(ui, style, action, ButtonKind::Act).clicked();
            }
            if let Some(plain) = plain {
                if header.action.is_some() {
                    ui.add_space(space::M);
                }
                plain_clicked = add_button(ui, style, plain, ButtonKind::Plain).clicked();
            }
            if let Some(age) = header.age {
                if header.action.is_some() || plain.is_some() {
                    ui.add_space(space::M);
                }
                let color = if header.age_stale {
                    style.stale
                } else {
                    style.mute
                };
                let label = ui.label(RichText::new(age).font(text::BODY.font()).color(color));
                if let Some(hover) = header.age_hover {
                    label.on_hover_text(hover);
                }
            }
        });
    }
    ui.add_space(space::M);
    ui.spacing_mut().item_spacing.y = spacing.y;
    (clicked, plain_clicked)
}

/// The tone a footer value is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueTone {
    /// The theme's text colour.
    Plain,
    /// The theme's good colour, green.
    Good,
    /// The theme's bad colour, red.
    Bad,
    /// The theme's stale colour, orange.
    Stale,
}

/// A label and its value in a footer.
#[derive(Debug, Clone, Copy)]
pub struct Pair<'a> {
    /// The grey words before the value, for example `Items`.
    pub label: &'a str,
    /// The value itself, for example `6`.
    pub value: &'a str,
    /// The colour the value is drawn in.
    pub tone: ValueTone,
}

/// The colour of a value of `tone`.
fn tone_color(style: &Style, tone: ValueTone) -> Color32 {
    match tone {
        ValueTone::Plain => style.text,
        ValueTone::Good => style.pos,
        ValueTone::Bad => style.neg,
        ValueTone::Stale => style.stale,
    }
}

/// Draws `pairs` left to right: each label in grey, a small gap, then its value in its tone, and
/// a large gap between pairs. Each label and value is its own label node. When `hover` names a
/// pair index, that value shows its reason while the pointer is over it.
pub fn pairs(ui: &mut Ui, style: &Style, pairs: &[Pair<'_>]) {
    pairs_with_hover(ui, style, pairs, None);
}

/// The hover a pair shows: the pair's index and the closure that draws the hover.
pub type PairHover<'a> = (usize, &'a dyn Fn(&mut Ui));

/// Draws `pairs`, with the value of the pair at `hover.0` showing the hover `hover.1` draws.
pub fn pairs_with_hover(
    ui: &mut Ui,
    style: &Style,
    pairs: &[Pair<'_>],
    hover: Option<PairHover<'_>>,
) {
    for (index, pair) in pairs.iter().enumerate() {
        if index > 0 {
            ui.add_space(space::XL);
        }
        ui.label(
            RichText::new(pair.label)
                .font(text::BODY.font())
                .color(style.mute),
        );
        ui.add_space(space::S);
        let value = ui.label(
            RichText::new(pair.value)
                .font(text::BODY.font())
                .color(tone_color(style, pair.tone)),
        );
        if let Some((at, draw)) = hover
            && at == index
        {
            value.on_hover_ui(|ui| draw(ui));
        }
    }
}

/// Draws the footer of a card: a line along its top edge, then a row of `pairs` on the left and
/// the one main `action` on the right. Returns whether the action was clicked. A page has at most
/// one filled main button, and it is here.
pub fn footer(ui: &mut Ui, style: &Style, pairs: &[Pair<'_>], action: Option<&str>) -> bool {
    footer_with_hover(ui, style, pairs, action, None)
}

/// Draws the footer as [`footer`], and the value of the pair at `hover.0` shows `hover.1` on
/// hover.
pub fn footer_with_hover(
    ui: &mut Ui,
    style: &Style,
    pairs: &[Pair<'_>],
    action: Option<&str>,
    hover: Option<(usize, &str)>,
) -> bool {
    // The line and the row are exact: neither inserts the layout's item spacing.
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        line.left()..=line.right(),
        line.center().y,
        Stroke::new(1.0, style.line),
    );
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::CARD_FOOTER),
        Sense::hover(),
    );
    let inner = Rect::from_min_max(
        pos2(rect.min.x + space::L, rect.min.y),
        pos2(rect.max.x - space::L, rect.max.y),
    );
    let mut clicked = false;
    {
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.spacing_mut().item_spacing = Vec2::ZERO;
        if let Some((at, reason)) = hover {
            let draw = |ui: &mut Ui| {
                ui.label(reason);
            };
            pairs_with_hover(&mut row, style, pairs, Some((at, &draw)));
        } else {
            pairs_with_hover(&mut row, style, pairs, None);
        }
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(action) = action {
                clicked = add_button(ui, style, action, ButtonKind::Primary).clicked();
            }
        });
    }
    ui.spacing_mut().item_spacing.y = spacing.y;
    clicked
}

/// One button of a footer row.
#[derive(Debug, Clone, Copy)]
pub struct FooterButton<'a> {
    pub label: &'a str,
    pub kind: ButtonKind,
    pub enabled: bool,
    /// Text shown while the pointer rests on the button.
    pub hover: Option<&'a str>,
}

/// Which of a footer's buttons were clicked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FooterClicks {
    pub plain: bool,
    pub primary: bool,
    /// Whether the buttons took a row of their own.
    pub two_rows: bool,
}

/// The width a pair takes on one row.
fn pair_width(ui: &mut Ui, style: &Style, pair: &Pair<'_>) -> f32 {
    let font = text::BODY.font();
    let label = super::text_galley(ui, pair.label, style.mute, font.clone(), false);
    let value = super::text_galley(ui, pair.value, style.text, font, false);
    label.size().x + space::S + value.size().x
}

/// The width a footer button takes.
fn button_width(ui: &mut Ui, style: &Style, button: &FooterButton<'_>) -> f32 {
    let font = TextStyle::Button.resolve(ui.style());
    let galley = super::text_galley(
        ui,
        button.label,
        style.text,
        font,
        button.kind == ButtonKind::Primary,
    );
    galley.size().x + 2.0 * 12.0
}

/// Draws a footer like [`footer_with_hover`] with one hover per pair and a plain button left of
/// the gold one. When both do not fit in one row, the buttons take a second one
/// and the pairs stand closer.
pub fn footer_actions(
    ui: &mut Ui,
    style: &Style,
    pairs: &[Pair<'_>],
    hovers: &[Option<&str>],
    plain: Option<FooterButton<'_>>,
    primary: Option<FooterButton<'_>>,
) -> FooterClicks {
    let inner_width = (ui.available_width() - 2.0 * space::L).max(0.0);
    let mut buttons_width = 0.0;
    if let Some(button) = &primary {
        buttons_width += button_width(ui, style, button);
    }
    if let Some(button) = &plain {
        if primary.is_some() {
            buttons_width += space::M;
        }
        buttons_width += button_width(ui, style, button);
    }
    let pairs_width: f32 = pairs
        .iter()
        .enumerate()
        .map(|(index, pair)| pair_width(ui, style, pair) + if index > 0 { space::XL } else { 0.0 })
        .sum();
    let two_rows = pairs_width + space::M + buttons_width > inner_width;
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        line.left()..=line.right(),
        line.center().y,
        Stroke::new(1.0, style.line),
    );
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::CARD_FOOTER),
        Sense::hover(),
    );
    let inner = Rect::from_min_max(
        pos2(rect.min.x + space::L, rect.min.y),
        pos2(rect.max.x - space::L, rect.max.y),
    );
    let mut clicks = FooterClicks {
        two_rows,
        ..FooterClicks::default()
    };
    {
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.spacing_mut().item_spacing = Vec2::ZERO;
        let gap = if two_rows { space::M } else { space::XL };
        pairs_with_hovers(&mut row, style, pairs, hovers, gap);
        if two_rows {
            let (rect, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), height::CARD_FOOTER),
                Sense::hover(),
            );
            row = ui.new_child(
                UiBuilder::new()
                    .max_rect(rect.shrink2(vec2(space::L, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            row.spacing_mut().item_spacing = Vec2::ZERO;
        }
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(button) = primary {
                let response =
                    add_enabled_button(ui, style, button.enabled, button.label, button.kind);
                let response = if let Some(hover) = button.hover {
                    if button.enabled {
                        response.on_hover_text(hover)
                    } else {
                        response.on_disabled_hover_text(hover)
                    }
                } else {
                    response
                };
                clicks.primary = response.clicked();
            }
            if let Some(button) = plain {
                if primary.is_some() {
                    ui.add_space(space::M);
                }
                let response =
                    add_enabled_button(ui, style, button.enabled, button.label, button.kind);
                let response = if let Some(hover) = button.hover {
                    if button.enabled {
                        response.on_hover_text(hover)
                    } else {
                        response.on_disabled_hover_text(hover)
                    }
                } else {
                    response
                };
                clicks.plain = response.clicked();
            }
        });
    }
    ui.spacing_mut().item_spacing.y = spacing.y;
    clicks
}

/// Draws `pairs` with one optional hover text per pair, sharing the pair drawing.
pub(super) fn pairs_with_hovers(
    ui: &mut Ui,
    style: &Style,
    pairs: &[Pair<'_>],
    hovers: &[Option<&str>],
    gap: f32,
) {
    for (index, pair) in pairs.iter().enumerate() {
        if index > 0 {
            ui.add_space(gap);
        }
        ui.label(
            RichText::new(pair.label)
                .font(text::BODY.font())
                .color(style.mute),
        );
        ui.add_space(space::S);
        let value = ui.label(
            RichText::new(pair.value)
                .font(text::BODY.font())
                .color(tone_color(style, pair.tone)),
        );
        if let Some(Some(reason)) = hovers.get(index) {
            value.on_hover_text(*reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use egui::Pos2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    /// Builds a harness that draws `add` once the theme's fonts are in place: egui takes new
    /// fonts one frame later, and the page title is set in the bundled semibold face.
    fn harness(add: impl FnMut(&mut Ui) + 'static) -> Harness<'static> {
        let style = Style::eve_dense();
        let ready = Rc::new(Cell::new(false));
        let mut add = add;
        Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if ready.replace(true) {
                    add(ui);
                }
            })
    }

    #[test]
    fn page_pads_its_content_by_l_on_every_side() {
        let corner = Rc::new(Cell::new(Pos2::ZERO));
        let label = Rc::new(Cell::new(Pos2::ZERO));
        let corner_out = Rc::clone(&corner);
        let label_out = Rc::clone(&label);
        let mut harness = harness(move |ui| {
            corner_out.set(ui.min_rect().min);
            page(ui, |ui| {
                label_out.set(ui.label("Content").rect.min);
            });
        });
        harness.run_steps(2);
        let offset = label.get() - corner.get();
        assert_eq!(offset, vec2(16.0, 16.0));
    }

    #[test]
    fn page_header_shows_its_three_parts_and_keeps_its_exact_height() {
        let style = Style::eve_dense();
        let clicked = Rc::new(Cell::new(false));
        let top = Rc::new(Cell::new(0.0));
        let below = Rc::new(Cell::new(0.0));
        let clicked_out = Rc::clone(&clicked);
        let top_out = Rc::clone(&top);
        let below_out = Rc::clone(&below);
        let mut harness = harness(move |ui| {
            top_out.set(ui.cursor().min.y);
            let hit = page_header(
                ui,
                &style,
                Header {
                    title: "Markets",
                    age: Some("Updated 4 min ago"),
                    age_stale: false,
                    age_hover: None,
                    action: Some("Update"),
                },
                |_| {},
            );
            clicked_out.set(clicked_out.get() || hit);
            below_out.set(ui.label("Below the header").rect.top());
        });
        harness.run_steps(2);
        assert!(harness.query_by_label("Markets").is_some());
        assert!(harness.query_by_label("Updated 4 min ago").is_some());
        assert_eq!(harness.get_by_label("Update").rect().height(), 28.0);
        assert_eq!(below.get() - top.get(), 46.0);

        harness.get_by_label("Update").click();
        harness.run_steps(2);
        assert!(clicked.get());
    }

    #[test]
    fn footer_draws_its_pairs_and_reports_the_action() {
        let style = Style::eve_dense();
        let clicked = Rc::new(Cell::new(false));
        let drawn = Rc::new(Cell::new(0.0));
        let clicked_out = Rc::clone(&clicked);
        let drawn_out = Rc::clone(&drawn);
        let mut harness = harness(move |ui| {
            let top = ui.min_rect().top();
            let items = [
                Pair {
                    label: "Items",
                    value: "6",
                    tone: ValueTone::Plain,
                },
                Pair {
                    label: "Profit",
                    value: "31.2M",
                    tone: ValueTone::Good,
                },
            ];
            let hit = footer(ui, &style, &items, Some("Copy multibuy"));
            clicked_out.set(clicked_out.get() || hit);
            drawn_out.set(ui.min_rect().bottom() - top);
        });
        harness.run_steps(2);
        assert_eq!(drawn.get(), 49.0);
        for label in ["Items", "6", "Profit", "31.2M"] {
            assert!(harness.query_by_label(label).is_some(), "{label}");
        }

        harness.get_by_label("Copy multibuy").click();
        harness.run_steps(2);
        assert!(clicked.get());
    }
}
