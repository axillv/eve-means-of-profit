//! The table card, the setup card and the form card: the frames pages sit their content in, so no
//! page builds its own.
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
    Align, Color32, Context, CornerRadius, Frame, Id, Layout, Modal, Rect, Response, RichText,
    Sense, Shadow, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType, Window, pos2,
    vec2,
};

use super::frame::{Pair, PairHover, pairs_with_hover, pairs_with_hovers};
use super::{ButtonKind, add_button};
use crate::theme::{Style, height, space, text, width};

/// Draws a one point line across the card, exactly one point tall.
fn line(ui: &mut Ui, style: &Style) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(1.0, style.line),
    );
}

/// The width [`pairs`] needs for `numbers`, so the setup card can place them at the right end of
/// its first line before drawing them there.
fn pairs_width(ui: &Ui, style: &Style, numbers: &[Pair<'_>]) -> f32 {
    let font = text::BODY.font();
    numbers
        .iter()
        .enumerate()
        .map(|(index, pair)| {
            let gap = if index > 0 { space::XL } else { 0.0 };
            let label = super::text_galley(ui, pair.label, style.mute, font.clone(), false);
            let value = super::text_galley(ui, pair.value, style.text, font.clone(), false);
            gap + label.size().x + space::S + value.size().x
        })
        .sum()
}

/// The table card: `left` content from the left and `right` content from the right of a card
/// header, a line under it, then `body` filling the card's width. Returns what `body` returns.
/// The body ends with [`super::frame::footer`] when the card has one.
pub fn table_card<R>(
    ui: &mut Ui,
    style: &Style,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
    body: impl FnOnce(&mut Ui) -> R,
) -> R {
    // The rows and the line are exact: none of them takes the layout's item spacing.
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    // How wide the right content was in the last frame; it is only known once drawn.
    let width_id = ui.id().with("table card right width");
    let right_width: f32 = ui.data(|data| data.get_temp(width_id)).unwrap_or(0.0);
    let mut drawn_width = right_width;
    let result = super::sheet_frame(style)
        .show(ui, |ui| {
            ui.vertical(|ui| {
                let (rect, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), height::CARD_HEADER),
                    Sense::hover(),
                );
                let below = {
                    let mut row = ui.new_child(
                        UiBuilder::new()
                            .max_rect(rect.shrink2(vec2(space::L, 0.0)))
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    row.spacing_mut().item_spacing.x = space::S;
                    left(&mut row);
                    let free = rect.right() - space::L - row.min_rect().right() - space::S;
                    if right_width <= free {
                        drawn_width = row
                            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                                right(ui);
                                ui.min_rect().width()
                            })
                            .inner;
                        None
                    } else {
                        Some(right)
                    }
                };
                line(ui, style);
                // Without room beside the left content, the right content takes a row of its own.
                if let Some(right) = below {
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), height::CARD_HEADER),
                        Sense::hover(),
                    );
                    let mut row = ui.new_child(
                        UiBuilder::new()
                            .max_rect(rect.shrink2(vec2(space::L, 0.0)))
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    right(&mut row);
                    drawn_width = row.min_rect().width();
                    line(ui, style);
                }
                if (drawn_width - right_width).abs() > 0.5 {
                    ui.data_mut(|data| data.insert_temp(width_id, drawn_width));
                    ui.ctx().request_repaint();
                }
                body(ui)
            })
            .inner
        })
        .inner;
    ui.spacing_mut().item_spacing.y = spacing.y;
    result
}

/// The words of a setup card: the object the page works on, the numbers it works out and the one
/// button that changes the setup.
#[derive(Debug, Clone, Copy)]
pub struct Setup<'a> {
    /// The object the page is set up for, for example `Amamake Keepstar`.
    pub name: &'a str,
    /// The words after the name, for example `from Jita 4-4`, drawn in grey.
    pub from: Option<&'a str>,
    /// The numbers the setup works out, for example `Profit` `21.3M`.
    pub numbers: &'a [Pair<'a>],
    /// The one button that opens the setup, for example `Hub settings`.
    pub button: Option<&'a str>,
}

/// Draws the setup card: the name and where it is from on the left, `numbers` and the one button
/// on the right, then `chips` left to right under a card gap. Returns whether the button was
/// clicked.
pub fn setup_card(
    ui: &mut Ui,
    style: &Style,
    setup: Setup<'_>,
    chips: impl FnOnce(&mut Ui),
) -> bool {
    setup_card_parts(ui, style, setup, None, Some(chips))
}

/// Draws the setup card as [`setup_card`], and the numbers show `hover` while the pointer is over
/// any of them.
pub fn setup_card_with_hover(
    ui: &mut Ui,
    style: &Style,
    setup: Setup<'_>,
    hover: Option<&dyn Fn(&mut Ui)>,
    chips: impl FnOnce(&mut Ui),
) -> bool {
    setup_card_parts(ui, style, setup, hover.map(CardHover::Numbers), Some(chips))
}

/// Draws the setup card like [`setup_card`], with the value of the pair at `hover.0` showing
/// `hover.1` draws while hovered.
pub fn setup_card_with(
    ui: &mut Ui,
    style: &Style,
    setup: Setup<'_>,
    hover: Option<PairHover<'_>>,
    chips: impl FnOnce(&mut Ui),
) -> bool {
    setup_card_parts(ui, style, setup, hover.map(CardHover::Pair), Some(chips))
}

/// Draws [`setup_card`] as one line, with no chips and no gap for them.
pub fn setup_card_line(ui: &mut Ui, style: &Style, setup: Setup<'_>) -> bool {
    setup_card_parts(ui, style, setup, None, None::<fn(&mut Ui)>)
}

/// Where a setup card's hover shows.
#[derive(Clone, Copy)]
enum CardHover<'a> {
    /// Over any of the numbers.
    Numbers(&'a dyn Fn(&mut Ui)),
    /// Over the value of one pair.
    Pair(PairHover<'a>),
}

fn setup_card_parts(
    ui: &mut Ui,
    style: &Style,
    setup: Setup<'_>,
    hover: Option<CardHover<'_>>,
    chips: Option<impl FnOnce(&mut Ui)>,
) -> bool {
    // The line, the gap and the chips are exact: none of them takes the layout's item spacing.
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut clicked = false;
    super::sheet_frame(style)
        .inner_margin(vec2(space::L, space::M))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                let (rect, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), height::CONTROL),
                    Sense::hover(),
                );
                {
                    let mut row = ui.new_child(
                        UiBuilder::new()
                            .max_rect(rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    row.spacing_mut().item_spacing = Vec2::ZERO;
                    row.label(
                        RichText::new(setup.name)
                            .font(text::TITLE.font())
                            .color(style.text),
                    );
                    if let Some(from) = setup.from {
                        row.add_space(space::S);
                        row.label(
                            RichText::new(from)
                                .font(text::BODY.font())
                                .color(style.mute),
                        );
                    }
                    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(action) = setup.button {
                            clicked = add_button(ui, style, action, ButtonKind::Plain).clicked();
                        }
                        if !setup.numbers.is_empty() {
                            if setup.button.is_some() {
                                ui.add_space(space::M);
                            }
                            let width = pairs_width(ui, style, setup.numbers);
                            let pair_hover = match hover {
                                Some(CardHover::Pair(pair)) => Some(pair),
                                Some(CardHover::Numbers(_)) | None => None,
                            };
                            let drawn = ui.allocate_ui_with_layout(
                                vec2(width, height::CONTROL),
                                Layout::left_to_right(Align::Center),
                                |ui| pairs_with_hover(ui, style, setup.numbers, pair_hover),
                            );
                            if let Some(CardHover::Numbers(hover)) = hover {
                                ui.interact(
                                    drawn.response.rect,
                                    ui.id().with("setup numbers"),
                                    Sense::hover(),
                                )
                                .on_hover_ui(|ui| hover(ui));
                            }
                        }
                    });
                }
                if let Some(chips) = chips {
                    ui.add_space(space::M);
                    // Chips that do not fit in one line go on in the next.
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(space::S, space::S);
                        chips(ui);
                    });
                }
            });
        });
    ui.spacing_mut().item_spacing.y = spacing.y;
    clicked
}

/// Draws a setup card whose first line holds controls: `left` content, then `numbers` at the right
/// end with one hover each, then `chips` under a card gap. Numbers that do not fit beside the left
/// content take a line of their own.
pub fn object_card(
    ui: &mut Ui,
    style: &Style,
    left: impl FnOnce(&mut Ui),
    numbers: &[Pair<'_>],
    hovers: &[Option<&str>],
    chips: impl FnOnce(&mut Ui),
) {
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    super::sheet_frame(style)
        .inner_margin(vec2(space::L, space::M))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                let row_size = vec2(ui.available_width(), height::CONTROL);
                let (rect, _) = ui.allocate_exact_size(row_size, Sense::hover());
                let mut row = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                row.spacing_mut().item_spacing.x = space::M;
                left(&mut row);
                let width = pairs_width(ui, style, numbers);
                let free = rect.right() - row.min_rect().right() - space::XL;
                let (line, from) = if width <= free {
                    (rect, rect.right() - width)
                } else {
                    ui.add_space(space::S);
                    let (line, _) = ui.allocate_exact_size(row_size, Sense::hover());
                    (line, line.left())
                };
                let mut row = ui.new_child(
                    UiBuilder::new()
                        .max_rect(Rect::from_min_max(pos2(from, line.top()), line.max))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                row.spacing_mut().item_spacing = Vec2::ZERO;
                pairs_with_hovers(&mut row, style, numbers, hovers, space::XL);
                ui.add_space(space::M);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(space::S, space::S);
                    chips(ui);
                });
            });
        });
    ui.spacing_mut().item_spacing.y = spacing.y;
}

/// The width of the Hub settings dialog, in points.
pub const DIALOG_WIDTH: f32 = 940.0;
/// The width of a dialog that only asks a question, in points.
const QUESTION_WIDTH: f32 = 420.0;

/// The smallest a resizable window can be made, in points.
const SMALLEST_WINDOW: Vec2 = vec2(360.0, 240.0);

/// The label column of a form card's narrow rows, in points.
pub const NARROW_LABEL: f32 = 130.0;

/// The label column of the tightest form row, in points.
pub const THIN_LABEL: f32 = 84.0;

/// The gap between a form row's label and its control, in points.
const LABEL_GAP: f32 = 12.0;

/// Draws the form card: a title row, a line under it, then `rows`, each a [`form_row`].
pub fn form_card(ui: &mut Ui, style: &Style, title: &str, rows: impl FnOnce(&mut Ui)) {
    form_card_with(ui, style, title, |_| {}, rows);
}

/// Draws the form card like [`form_card`], with `right` content at the right of its title row.
pub fn form_card_with(
    ui: &mut Ui,
    style: &Style,
    title: &str,
    right: impl FnOnce(&mut Ui),
    rows: impl FnOnce(&mut Ui),
) {
    // The title row, the line and the rows are exact: none of them takes the layout's item spacing.
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    super::sheet_frame(style).show(ui, |ui| {
        ui.vertical(|ui| {
            let (rect, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), height::CARD_HEADER),
                Sense::hover(),
            );
            {
                let mut row = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rect.shrink2(vec2(space::L, 0.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                row.spacing_mut().item_spacing = Vec2::ZERO;
                row.label(
                    RichText::new(title)
                        .font(text::TITLE.font())
                        .color(style.text),
                );
                row.with_layout(Layout::right_to_left(Align::Center), |ui| right(ui));
            }
            line(ui, style);
            rows(ui);
        });
    });
    ui.spacing_mut().item_spacing.y = spacing.y;
}

/// Draws one row of a form: `label` in grey in a column a form label wide, then `control` in the
/// rest of the row.
pub fn form_row(ui: &mut Ui, style: &Style, label: &str, control: impl FnOnce(&mut Ui)) {
    form_row_at(ui, style, label, width::FORM_LABEL, 0.0, control);
}

/// Draws one row of a form with a narrow label column and the gap the settings window draws.
pub fn form_row_narrow(ui: &mut Ui, style: &Style, label: &str, control: impl FnOnce(&mut Ui)) {
    form_row_at(ui, style, label, NARROW_LABEL, LABEL_GAP, control);
}

/// Draws one row of a form with the tightest label column and the settings window's gap.
pub fn form_row_thin(ui: &mut Ui, style: &Style, label: &str, control: impl FnOnce(&mut Ui)) {
    form_row_at(ui, style, label, THIN_LABEL, LABEL_GAP, control);
}

fn form_row_at(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    label_width: f32,
    gap: f32,
    control: impl FnOnce(&mut Ui),
) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::FORM_ROW), Sense::hover());
    form_row_in(
        ui,
        style,
        row_rect(rect, 0.0),
        label,
        label_width,
        gap,
        control,
    );
}

fn row_rect(rect: Rect, cut_bottom: f32) -> Rect {
    Rect::from_min_max(
        pos2(rect.left() + space::L, rect.top()),
        pos2(rect.right() - space::L, rect.bottom() - cut_bottom),
    )
}

fn form_row_in(
    ui: &mut Ui,
    style: &Style,
    rect: Rect,
    label: &str,
    label_width: f32,
    gap: f32,
    control: impl FnOnce(&mut Ui),
) {
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;
    let drawn = row
        .label(
            RichText::new(label)
                .font(text::BODY.font())
                .color(style.mute),
        )
        .rect;
    // A long label takes more than the column, and the control follows it rather than overlap it.
    row.add_space((label_width - drawn.width()).max(0.0) + gap);
    control(&mut row);
}

/// The rows of a dialog form card: each row is 36 points tall with its bottom line inside, and a
/// line sits at the top of every row after the first.
pub struct FormRows<'a> {
    ui: &'a mut Ui,
    style: &'a Style,
    drawn: usize,
}

impl FormRows<'_> {
    /// Draws one row with a narrow label column, as the settings cards do.
    pub fn narrow(&mut self, label: &str, control: impl FnOnce(&mut Ui)) {
        self.row(label, NARROW_LABEL, LABEL_GAP, control);
    }

    /// Draws one row with the tightest label column.
    pub fn thin(&mut self, label: &str, control: impl FnOnce(&mut Ui)) {
        self.row(label, THIN_LABEL, LABEL_GAP, control);
    }

    /// Draws one row with a label column `label_width` points wide.
    pub fn at(&mut self, label: &str, label_width: f32, control: impl FnOnce(&mut Ui)) {
        self.row(label, label_width, LABEL_GAP, control);
    }

    /// The row's Ui, for a popover that sits at the window's own coordinates.
    pub fn ui(&mut self) -> &mut Ui {
        self.ui
    }

    fn row(&mut self, label: &str, label_width: f32, gap: f32, control: impl FnOnce(&mut Ui)) {
        let (rect, _) = self.ui.allocate_exact_size(
            vec2(self.ui.available_width(), height::FORM_ROW),
            Sense::hover(),
        );
        if self.drawn > 0 {
            // The line is the last point of the row above it.
            self.ui.painter().hline(
                rect.left()..=rect.right(),
                rect.top() - 0.5,
                Stroke::new(1.0, self.style.row),
            );
        }
        // Counts rows of one form in memory, far from the top of usize.
        self.drawn = self.drawn.saturating_add(1);
        form_row_in(
            self.ui,
            self.style,
            row_rect(rect, 1.0),
            label,
            label_width,
            gap,
            control,
        );
    }
}

/// Draws form rows on their own, without a card around them: a card with two columns of rows calls
/// this once for each column.
pub fn form_rows(ui: &mut Ui, style: &Style, rows: impl FnOnce(&mut FormRows<'_>)) {
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    rows(&mut FormRows {
        ui,
        style,
        drawn: 0,
    });
    ui.spacing_mut().item_spacing.y = spacing.y;
}

/// Draws the form card of a dialog window: the title row, its line inside the row, then each row
/// 36 points tall with its line inside.
pub fn dialog_form_card(
    ui: &mut Ui,
    style: &Style,
    title: &str,
    rows: impl FnOnce(&mut FormRows<'_>),
) {
    dialog_form_card_with(ui, style, title, |_| {}, rows);
}

/// Draws [`dialog_form_card`] with `right` content at the right of its title row.
pub fn dialog_form_card_with(
    ui: &mut Ui,
    style: &Style,
    title: &str,
    right: impl FnOnce(&mut Ui),
    rows: impl FnOnce(&mut FormRows<'_>),
) {
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    super::sheet_frame(style).show(ui, |ui| {
        ui.vertical(|ui| {
            let (rect, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), height::CARD_HEADER),
                Sense::hover(),
            );
            {
                let mut row = ui.new_child(
                    UiBuilder::new()
                        .max_rect(row_rect(rect, 1.0))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                row.spacing_mut().item_spacing = Vec2::ZERO;
                row.label(
                    RichText::new(title)
                        .font(text::TITLE.font())
                        .color(style.text),
                );
                row.with_layout(Layout::right_to_left(Align::Center), |ui| right(ui));
            }
            ui.painter().hline(
                rect.left()..=rect.right(),
                rect.bottom() - 0.5,
                Stroke::new(1.0, style.line),
            );
            let mut drawn = FormRows {
                ui,
                style,
                drawn: 0,
            };
            rows(&mut drawn);
        });
    });
    ui.spacing_mut().item_spacing.y = spacing.y;
}

/// Draws the small print at the foot of a card: a line, then `lines` in grey small text, wrapped to
/// the card's width.
pub fn note(ui: &mut Ui, style: &Style, lines: &[&str]) {
    line(ui, style);
    Frame::new()
        .inner_margin(vec2(space::L, space::M))
        .show(ui, |ui| {
            for words in lines {
                ui.add(
                    egui::Label::new(
                        RichText::new(*words)
                            .font(text::SMALL.font())
                            .color(style.mute),
                    )
                    .wrap(),
                );
            }
        });
}

/// Draws the footer of the dialog window: a line along its top edge, the left content at the left
/// and the right content at the right, both in a 48 point row padded 16 points at the sides.
pub fn dialog_footer(
    ui: &mut Ui,
    style: &Style,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::CARD_FOOTER),
        Sense::hover(),
    );
    ui.painter().rect_filled(
        rect,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: style.radius,
            se: style.radius,
        },
        style.panel,
    );
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.top() + 0.5,
        Stroke::new(1.0, style.line),
    );
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::L, rect.top() + 1.0),
        pos2(rect.right() - space::L, rect.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::S;
    left(&mut row);
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = space::S;
        right(ui);
    });
    ui.spacing_mut().item_spacing.y = spacing.y;
}

/// Draws the modal dialog window: a dimmed backdrop that takes clicks, the title row in the panel
/// colour with its close box, a body that scrolls only when the window cannot be as tall as its
/// content, and the footer row always in view. Returns whether the close box was clicked.
pub fn dialog(
    ctx: &Context,
    style: &Style,
    id: Id,
    title: &str,
    body: impl FnOnce(&mut Ui),
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) -> bool {
    dialog_of(ctx, style, id, title, DIALOG_WIDTH, body, left, right)
}

/// Draws the modal [`dialog`] `width` points wide, for windows narrower than Hub settings.
#[expect(
    clippy::too_many_arguments,
    reason = "same arguments as dialog, plus the width it differs in"
)]
pub fn dialog_width(
    ctx: &Context,
    style: &Style,
    id: Id,
    title: &str,
    width: f32,
    body: impl FnOnce(&mut Ui),
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) -> bool {
    dialog_of(ctx, style, id, title, width, body, left, right)
}

/// Draws the small [`dialog`] that asks before something is done, with only `right` in its footer.
pub fn question(
    ctx: &Context,
    style: &Style,
    id: Id,
    title: &str,
    body: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) -> bool {
    dialog_of(ctx, style, id, title, QUESTION_WIDTH, body, |_| {}, right)
}

#[expect(
    clippy::too_many_arguments,
    reason = "a dialog's own arguments and the width its two kinds differ in"
)]
fn dialog_of(
    ctx: &Context,
    style: &Style,
    id: Id,
    title: &str,
    full_width: f32,
    body: impl FnOnce(&mut Ui),
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) -> bool {
    let chrome = 2.0 * BORDER + height::CARD_HEADER + 2.0 * space::L + height::CARD_FOOTER;
    let screen = ctx.content_rect();
    let max_panel = (screen.height() - 2.0 * space::M).max(0.0);
    let max_body = (max_panel - chrome).max(0.0);
    let mut close = false;
    Modal::new(id)
        .backdrop_color(Color32::from_rgba_unmultiplied(8, 9, 10, 158))
        .frame(dialog_frame(style))
        .show(ctx, |ui| {
            // On a small or zoomed window the dialog is as wide as the screen allows.
            let width = full_width.min(screen.width() - 2.0 * space::M);
            ui.set_width(width - 2.0 * BORDER);
            ui.spacing_mut().item_spacing.y = 0.0;
            close = title_row(ui, style, title);
            Frame::new()
                .inner_margin(vec2(space::L, space::L))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(id)
                        .animated(false)
                        .max_height(max_body)
                        .auto_shrink([false, true])
                        .show(ui, body);
                });
            dialog_footer(ui, style, left, right);
        });
    close
}

/// The width of a dialog's outline.
const BORDER: f32 = 1.0;

/// The frame of a dialog window: its fill, outline and shadow.
fn dialog_frame(style: &Style) -> Frame {
    Frame::new()
        .fill(style.bg)
        .stroke(Stroke::new(BORDER, style.tick))
        .corner_radius(CornerRadius::same(style.radius))
        .inner_margin(0.0)
        .shadow(Shadow {
            offset: [0, 12],
            blur: 40,
            spread: 0,
            color: Color32::from_black_alpha(153),
        })
}

/// The title row of a dialog window, in the panel colour, with its close box. Returns whether
/// the close box was clicked.
fn title_row(ui: &mut Ui, style: &Style, title: &str) -> bool {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::CARD_HEADER),
        Sense::hover(),
    );
    ui.painter().rect_filled(
        rect,
        CornerRadius {
            nw: style.radius,
            ne: style.radius,
            sw: 0,
            se: 0,
        },
        style.panel,
    );
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, style.line),
    );
    let mut close = false;
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(row_rect(rect, 1.0))
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing = Vec2::ZERO;
    row.label(
        RichText::new(title)
            .font(text::TITLE.font())
            .color(style.text),
    );
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        close = close_button(ui, style, "Close").clicked();
    });
    close
}

/// Draws a window in the [`dialog`]'s look that the player can move and resize, without a
/// backdrop. It opens `size` points large in the middle of the screen and is never larger than
/// the screen. The body fills it and scrolls; the footer stays in view. Returns whether the close
/// box was clicked.
pub fn sized_window(
    ctx: &Context,
    style: &Style,
    id: Id,
    title: &str,
    size: Vec2,
    body: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) -> bool {
    let screen = ctx.content_rect();
    let largest = vec2(
        (screen.width() - 2.0 * space::M).max(0.0),
        (screen.height() - 2.0 * space::M).max(0.0),
    );
    let size = size.min(largest);
    let corner = pos2(
        screen.center().x - size.x / 2.0,
        screen.center().y - size.y / 2.0,
    );
    let mut close = false;
    Window::new(title)
        .id(id)
        .title_bar(false)
        .collapsible(false)
        .resizable(true)
        .default_size(size)
        .min_size(SMALLEST_WINDOW.min(largest))
        .max_size(largest)
        .default_pos(corner)
        .frame(dialog_frame(style))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            close = title_row(ui, style, title);
            let room = (ui.available_height() - height::CARD_FOOTER).max(0.0);
            let inside = (room - 2.0 * space::L).max(0.0);
            Frame::new()
                .inner_margin(vec2(space::L, space::L))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(id)
                        .animated(false)
                        .min_scrolled_height(inside)
                        .max_height(inside)
                        .auto_shrink([false, false])
                        .show(ui, body);
                });
            dialog_footer(ui, style, |_| {}, right);
        });
    close
}

/// The 24 point close box of a dialog title row: the page colour, the line outline and a muted X.
fn close_button(ui: &mut Ui, style: &Style, name: &str) -> Response {
    let galley = super::text_galley(
        ui,
        egui_phosphor::regular::X,
        style.mute,
        text::LABEL.font(),
        false,
    );
    let (rect, response) =
        ui.allocate_exact_size(vec2(height::COMPACT, height::COMPACT), Sense::click());
    let stroke = if response.hovered() {
        ui.visuals().widgets.hovered.bg_stroke
    } else {
        Stroke::new(1.0, style.line)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(style.icon_radius),
        style.bg,
        stroke,
        StrokeKind::Inside,
    );
    super::paint_centered(ui, rect, galley, style.mute);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name));
    response.on_hover_text(name)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::kit::frame::ValueTone;

    /// Builds a harness that draws `add` once the theme's fonts are in place: egui takes new
    /// fonts one frame later.
    fn harness(add: impl FnMut(&mut Ui) + 'static) -> Harness<'static> {
        let style = Style::eve_dense();
        let ready = Rc::new(Cell::new(false));
        let mut add = add;
        Harness::builder()
            .with_size(vec2(520.0, 320.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if ready.replace(true) {
                    add(ui);
                }
            })
    }

    #[test]
    fn table_card_puts_its_body_39_points_under_the_header_top() {
        let style = Style::eve_dense();
        let header = Rc::new(Cell::new(0.0));
        let body = Rc::new(Cell::new(0.0));
        let header_out = Rc::clone(&header);
        let body_out = Rc::clone(&body);
        let mut harness = harness(move |ui| {
            table_card(
                ui,
                &style,
                |ui| {
                    header_out.set(ui.cursor().top());
                    ui.label(
                        RichText::new("Restock")
                            .font(text::BODY.font())
                            .color(style.text),
                    );
                },
                |_| {},
                |ui| {
                    body_out.set(ui.cursor().top());
                    ui.label(
                        RichText::new("Hobgoblin II")
                            .font(text::BODY.font())
                            .color(style.text),
                    );
                },
            );
        });
        harness.run_steps(2);
        assert!(
            (body.get() - header.get() - (height::CARD_HEADER + 1.0)).abs() < 0.01,
            "the body starts at {} below the header top",
            body.get() - header.get()
        );
        let restock = harness.get_by_label("Restock").rect();
        assert!(
            restock.top() >= header.get() && restock.bottom() <= header.get() + height::CARD_HEADER,
            "the label sits inside the header row"
        );
        assert_eq!(
            harness.get_by_label("Hobgoblin II").rect().top(),
            body.get()
        );
    }

    #[test]
    fn setup_card_shows_its_line_its_numbers_and_its_chips() {
        let style = Style::eve_dense();
        let clicked = Rc::new(Cell::new(false));
        let clicked_out = Rc::clone(&clicked);
        let numbers = [Pair {
            label: "Profit",
            value: "21.3M",
            tone: ValueTone::Plain,
        }];
        let mut harness = harness(move |ui| {
            let hit = setup_card(
                ui,
                &style,
                Setup {
                    name: "Amamake Keepstar",
                    from: Some("from Jita 4-4"),
                    numbers: &numbers,
                    button: Some("Hub settings"),
                },
                |ui| {
                    ui.label(
                        RichText::new("Budget 500M")
                            .font(text::LABEL.font())
                            .color(style.text),
                    );
                },
            );
            clicked_out.set(clicked_out.get() || hit);
        });
        harness.run_steps(2);
        for label in [
            "Amamake Keepstar",
            "from Jita 4-4",
            "Profit",
            "21.3M",
            "Hub settings",
            "Budget 500M",
        ] {
            assert!(harness.query_by_label(label).is_some(), "{label}");
        }
        let button = harness.get_by_label("Hub settings").rect();
        assert!((button.height() - height::CONTROL).abs() < 0.01);
        let chip = harness.get_by_label("Budget 500M").rect();
        assert!(
            (chip.top() - button.bottom() - space::M).abs() < 0.01,
            "the chips sit M below the name line, not {}",
            chip.top() - button.bottom()
        );

        harness.get_by_label("Hub settings").click();
        harness.run_steps(2);
        assert!(clicked.get());
    }

    #[test]
    fn form_card_draws_a_form_row_tall_row_with_its_control_a_label_width_right() {
        let style = Style::eve_dense();
        let row_height = Rc::new(Cell::new(0.0));
        let row_height_out = Rc::clone(&row_height);
        let mut harness = harness(move |ui| {
            form_card(ui, &style, "About", |ui| {
                let top = ui.cursor().top();
                form_row(ui, &style, "Version", |ui| {
                    ui.label(
                        RichText::new("0.1.0")
                            .font(text::BODY.font())
                            .color(style.text),
                    );
                });
                row_height_out.set(ui.cursor().top() - top);
            });
        });
        harness.run_steps(2);
        assert!(harness.query_by_label("About").is_some());
        assert!(
            (row_height.get() - height::FORM_ROW).abs() < 0.01,
            "the row is {} tall",
            row_height.get()
        );
        let label = harness.get_by_label("Version").rect();
        let control = harness.get_by_label("0.1.0").rect();
        assert!(
            control.left() - label.left() >= width::FORM_LABEL,
            "the control starts {} right of the label",
            control.left() - label.left()
        );
    }

    #[test]
    fn form_card_with_draws_its_right_action_in_the_title_row() {
        let style = Style::eve_dense();
        let mut harness = harness(move |ui| {
            form_card_with(
                ui,
                &style,
                "Freight",
                |ui| {
                    add_button(ui, &style, "Save as service", ButtonKind::Plain);
                },
                |ui| {
                    form_row_narrow(ui, &style, "Rate", |ui| {
                        ui.label("300");
                    });
                },
            );
        });
        harness.run_steps(2);
        assert!(harness.query_by_label("Freight").is_some());
        assert!(harness.query_by_label("Rate").is_some());
        let title = harness.get_by_label("Freight").rect();
        let action = harness.get_by_label("Save as service").rect();
        assert!(
            action.left() > title.right(),
            "the action sits at the right"
        );
        assert!(action.right() <= title.left() + 520.0);
    }

    #[test]
    fn a_narrow_form_row_puts_its_control_a_label_column_and_gap_right() {
        let style = Style::eve_dense();
        let mut harness = harness(move |ui| {
            form_card(ui, &style, "Limits", |ui| {
                form_row_narrow(ui, &style, "Stock", |ui| {
                    ui.label("7");
                });
            });
        });
        harness.run_steps(2);
        let label = harness.get_by_label("Stock").rect();
        let control = harness.get_by_label("7").rect();
        assert!(
            (control.left() - label.left() - (NARROW_LABEL + LABEL_GAP)).abs() < 1.5,
            "{}",
            control.left() - label.left()
        );
    }

    #[test]
    fn a_dialog_footer_puts_left_and_right_content_at_the_two_ends() {
        let style = Style::eve_dense();
        let mut harness = harness(move |ui| {
            dialog_footer(
                ui,
                &style,
                |ui| {
                    add_button(ui, &style, "Delete hub", ButtonKind::Plain);
                },
                |ui| {
                    add_button(ui, &style, "Save", ButtonKind::Primary);
                    add_button(ui, &style, "Cancel", ButtonKind::Plain);
                },
            );
        });
        harness.run_steps(2);
        let delete = harness.get_by_label("Delete hub").rect();
        let cancel = harness.get_by_label("Cancel").rect();
        let save = harness.get_by_label("Save").rect();
        assert!(delete.right() < cancel.left());
        assert!(cancel.right() < save.left());
        assert!((delete.height() - height::CONTROL).abs() < 0.01);
    }
}
