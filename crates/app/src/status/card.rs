//! The message card over the page: the newest unread error, or every message when opened from
//! the line. It sits just above the status line, right-aligned, and scrolls past the window top.

use std::sync::Arc;

use egui::text::LayoutJob;
use egui::{
    Align, Area, Color32, Context, CornerRadius, Frame, Galley, Id, Label, LayerId, Layout, Order,
    Rect, Sense, Shadow, Stroke, Ui, UiBuilder, WidgetText, pos2, vec2,
};

use super::{
    BTN_GAP, BUTTON_HEIGHT, ButtonOf, Click, Notice, PAD_X, PAD_Y, ROW_GAP, STRIP, TAG_HEIGHT,
    TOP_ROW, button_at, button_text, button_width, kit, level_color, level_label, plain_label,
    set_click, tag_width, text_width,
};
use crate::theme::{Style, space, text};

pub(super) const CARD_ID: &str = "status card";
const SCROLL_ID: &str = "status card scroll";
const TOP_ID: &str = "status card to top";
/// How long after the last scroll event a scroll may still go on, in seconds.
const SCROLL_REST: f32 = 0.2;
const MAX_WIDTH: f32 = 480.0;
const INSET: f32 = space::M;
const BORDER: f32 = 1.0;
const LINE_HEIGHT: f32 = 20.0;
const SHADOW_Y: i8 = 8;
const SHADOW_BLUR: u8 = 24;
const SHADOW_ALPHA: u8 = 140;

/// How the card is to be shown this frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Showing {
    /// Whether there is an error the player has not seen: the card starts at its top.
    pub new_error: bool,
    /// Whether a dialog is open: the card stands above it, and the messages' own actions wait,
    /// because a restart would lose what the dialog has not saved.
    pub above_dialog: bool,
}

/// Makes the next card start at its first message.
pub(crate) fn start_at_top(ctx: &Context) {
    ctx.data_mut(|data| data.insert_temp(Id::new(TOP_ID), true));
}

/// Draws the card for `indices` of `notices`, scrolled to its top when there is a new error.
/// Returns its layer and whether this frame was the very first, which egui does not paint.
pub(crate) fn show(
    ctx: &Context,
    style: &Style,
    notices: &[Notice],
    indices: &[usize],
    showing: Showing,
    click: &mut Option<Click>,
) -> (LayerId, bool) {
    let asked = ctx.data_mut(|data| data.remove_temp::<bool>(Id::new(TOP_ID)));
    let to_top = showing.new_error || asked.unwrap_or(false);
    // A scroll that is still going on would move the list away again: hold the top until it ends.
    if to_top
        && ctx.input(|input| {
            input.smooth_scroll_delta().y != 0.0
                || input.time_since_last_scroll() < SCROLL_REST
                || input.pointer.primary_down()
        })
    {
        start_at_top(ctx);
        ctx.request_repaint();
    }
    let screen = ctx.content_rect();
    let width = (screen.width() - 2.0 * INSET).clamp(0.0, MAX_WIDTH);
    let max_outer = (screen.height() - style.sizes.status_height - 2.0 * INSET).max(0.0);
    let content_width = (width - 2.0 * BORDER).max(0.0);
    let max_height = (max_outer - 2.0 * BORDER).max(0.0);
    let content_height = measure_height(ctx, style, notices, indices, content_width, max_height);
    let card_height = content_height + 2.0 * BORDER;
    let position = pos2(
        screen.right() - INSET - width,
        screen.bottom() - style.sizes.status_height - INSET - card_height,
    );
    // The size is measured above, so the card is placed right even in the frame it changes in.
    let area = Area::new(Id::new(CARD_ID))
        .order(if showing.above_dialog {
            Order::Tooltip
        } else {
            Order::Foreground
        })
        .fade_in(false)
        .constrain(false)
        .fixed_pos(position);
    let layer = area.layer();
    let mut sizing = false;
    area.show(ctx, |parent| {
        sizing = parent.is_sizing_pass();
        let card = Rect::from_min_size(position, vec2(width, card_height));
        let mut ui = parent.new_child(UiBuilder::new().max_rect(card));
        frame(style).show(&mut ui, |ui| {
            ui.set_width(content_width);
            let mut scroll = egui::ScrollArea::vertical().id_salt(SCROLL_ID);
            if to_top {
                scroll = scroll.vertical_scroll_offset(0.0);
            }
            scroll
                .max_height(max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let inner_width = content_width;
                    ui.set_width(inner_width);
                    for (position, &index) in indices.iter().enumerate() {
                        let Some(notice) = notices.get(index) else {
                            continue;
                        };
                        if position > 0 {
                            let (line, _) =
                                ui.allocate_exact_size(vec2(inner_width, BORDER), Sense::hover());
                            ui.painter().hline(
                                line.x_range(),
                                line.center().y,
                                Stroke::new(BORDER, style.line),
                            );
                        }
                        let at = Place {
                            index,
                            actions_wait: showing.above_dialog,
                        };
                        draw_message(ui, style, notice, at, inner_width, click);
                    }
                });
        });
        // The area takes the card's own size, which keeps clicks off the page under it.
        parent.allocate_rect(card, Sense::hover());
    });
    (layer, sizing)
}

fn frame(style: &Style) -> Frame {
    Frame::NONE
        .fill(style.panel)
        .stroke(Stroke::new(BORDER, style.tick))
        .corner_radius(CornerRadius::same(style.radius))
        .shadow(Shadow {
            offset: [0, SHADOW_Y],
            blur: SHADOW_BLUR,
            spread: 0,
            color: Color32::from_black_alpha(SHADOW_ALPHA),
        })
}

/// Which message a card row shows, and whether its own action waits for a dialog to close.
#[derive(Debug, Clone, Copy)]
struct Place {
    index: usize,
    actions_wait: bool,
}

fn draw_message(
    ui: &mut Ui,
    style: &Style,
    notice: &Notice,
    at: Place,
    inner_width: f32,
    click: &mut Option<Click>,
) {
    let content_width = (inner_width - 2.0 * PAD_X).max(0.0);
    let galley = wrapped_galley(ui.ctx(), style, &notice.text, content_width);
    let text_height = galley.size().y;
    let height = PAD_Y + TOP_ROW + ROW_GAP + text_height + PAD_Y;
    let (rect, _) = ui.allocate_exact_size(vec2(inner_width, height), Sense::hover());
    if notice.level == super::Level::Error {
        let strip = Rect::from_min_max(
            pos2(rect.left(), rect.top()),
            pos2(rect.left() + STRIP, rect.bottom()),
        );
        ui.painter()
            .rect_filled(strip, CornerRadius::ZERO, style.neg);
    }
    let row = Rect::from_min_size(
        pos2(rect.left() + PAD_X, rect.top() + PAD_Y),
        vec2(content_width, TOP_ROW),
    );
    draw_top_row(ui, style, notice, at, row, click);
    let text_rect = Rect::from_min_size(
        pos2(rect.left() + PAD_X, row.bottom() + ROW_GAP),
        vec2(content_width, text_height),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Min)),
    );
    child.add(Label::new(WidgetText::Galley(galley)));
}

fn measure_height(
    ctx: &Context,
    style: &Style,
    notices: &[Notice],
    indices: &[usize],
    content_width: f32,
    max_height: f32,
) -> f32 {
    let text_width = (content_width - 2.0 * PAD_X).max(0.0);
    let mut height = 0.0;
    for (position, &index) in indices.iter().enumerate() {
        let Some(notice) = notices.get(index) else {
            continue;
        };
        if position > 0 {
            height += BORDER;
        }
        let galley = wrapped_galley(ctx, style, &notice.text, text_width);
        height += PAD_Y + TOP_ROW + ROW_GAP + galley.size().y + PAD_Y;
    }
    height.min(max_height)
}

pub(super) fn wrapped_galley(
    ctx: &Context,
    style: &Style,
    text_value: &str,
    width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple(
        text_value.to_owned(),
        text::LABEL.font(),
        style.text,
        width.max(0.0),
    );
    for section in &mut job.sections {
        section.format.line_height = Some(LINE_HEIGHT);
    }
    ctx.fonts_mut(|fonts| fonts.layout_job(job))
}

fn draw_top_row(
    ui: &mut Ui,
    style: &Style,
    notice: &Notice,
    at: Place,
    row: Rect,
    click: &mut Option<Click>,
) {
    let label = level_label(notice.level);
    let color = level_color(style, notice.level);
    let level_width = text_width(ui, label, text::LABEL.font(), color);
    let level_rect = Rect::from_min_size(row.left_top(), vec2(level_width, BUTTON_HEIGHT));
    plain_label(ui, level_rect, label, color);
    if notice.times > 1 {
        let tag = format!("×{}", notice.times);
        let width = tag_width(ui, style, &tag);
        let rect = Rect::from_min_size(
            pos2(
                row.left() + level_width + BTN_GAP,
                row.center().y - TAG_HEIGHT * 0.5,
            ),
            vec2(width, TAG_HEIGHT),
        );
        let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
        kit::tag(&mut child, style, &tag, kit::Tone::Plain);
    }
    let dismiss_width = button_width(ui, style, "Dismiss");
    let dismiss_rect = Rect::from_min_size(
        pos2(row.right() - dismiss_width, row.top()),
        vec2(dismiss_width, BUTTON_HEIGHT),
    );
    if let Some(action) = notice.action {
        let label = button_text(action);
        let width = button_width(ui, style, label);
        let rect = Rect::from_min_size(
            pos2(dismiss_rect.left() - BTN_GAP - width, row.top()),
            vec2(width, BUTTON_HEIGHT),
        );
        let mut place = ui.new_child(UiBuilder::new().max_rect(rect));
        if at.actions_wait {
            place.disable();
        }
        if button_at(&mut place, style, rect, label, ButtonOf::Action(notice.id)).clicked() {
            let index = at.index;
            set_click(click, Click::MessageAction { index, action });
        }
    }
    if button_at(
        ui,
        style,
        dismiss_rect,
        "Dismiss",
        ButtonOf::Dismiss(notice.id),
    )
    .clicked()
    {
        set_click(click, Click::Dismiss { index: at.index });
    }
}
