//! The list of points taken off the Net worth chart: a chip with their count and a popover that
//! puts each one back.

use egui::{Align, Area, Key, Layout, Order, Rect, RichText, ScrollArea, Ui, pos2, vec2};

use crate::kit::controls::{self, ChipState};
use crate::kit::fmt::{self, Separators};
use crate::kit::{self, ButtonKind};
use crate::net_worth::model::HiddenRow;
use crate::net_worth::plot::with_minus;
use crate::theme::{Style, space, text};

/// The label on the chip.
pub const CHIP_LABEL: &str = "Removed points";
/// The width of the popover's content.
const LIST_WIDTH: f32 = 322.0;
/// The height of one row.
const ROW_HEIGHT: f32 = 32.0;
/// The width of the date column, so the sources stand under each other.
const WHEN_WIDTH: f32 = 92.0;
/// The number of rows shown before the list scrolls.
const MAX_ROWS: u8 = 8;

/// Draws the chip and, while open, the list. Returns the moment of the point to put back.
/// `popup` holds the list's last drawn rectangle. The list stays open, so several can be put back.
pub fn list(
    ui: &mut Ui,
    style: &Style,
    sep: Separators,
    rows: &[HiddenRow],
    open: &mut bool,
    popup: &mut Option<Rect>,
) -> Option<i64> {
    let state = if *open {
        ChipState::Open
    } else {
        ChipState::Plain
    };
    let anchor = controls::chip(ui, style, CHIP_LABEL, &rows.len().to_string(), state);
    if anchor.clicked() {
        *open = !*open;
    }
    if !*open {
        return None;
    }
    let drawn = popup.unwrap_or(Rect::NOTHING);
    let outside = ui.input(|input| {
        input.key_pressed(Key::Escape)
            || (input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|at| !drawn.contains(at) && !anchor.rect.contains(at)))
    });
    if outside {
        *open = false;
        return None;
    }
    let shown = Area::new(ui.make_persistent_id("net worth removed points"))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.rect.left(), anchor.rect.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(LIST_WIDTH);
                ui.spacing_mut().item_spacing = vec2(space::S, 0.0);
                ScrollArea::vertical()
                    .max_height(ROW_HEIGHT * f32::from(MAX_ROWS))
                    .show(ui, |ui| {
                        let mut picked = None;
                        for held in rows {
                            if row(ui, style, sep, held) {
                                picked = Some(held.at);
                            }
                        }
                        picked
                    })
                    .inner
            })
        });
    popup.replace(shown.response.rect);
    shown.inner
}

/// One point: when it was recorded, its source when it is jEve, its total and the button that puts
/// it back. Returns whether the button was clicked.
fn row(ui: &mut Ui, style: &Style, sep: Separators, held: &HiddenRow) -> bool {
    let words = |words: &str| RichText::new(words).font(text::LABEL.font());
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), ROW_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_height(ROW_HEIGHT);
            ui.add_space(space::S);
            let when = ui.label(words(&held.when).color(style.text));
            ui.add_space((WHEN_WIDTH - when.rect.width()).max(0.0));
            if held.imported {
                ui.label(words("jEve").color(style.mute));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(space::S);
                let clicked =
                    kit::add_small_button(ui, style, "Bring back", ButtonKind::Plain).clicked();
                let total = held.total.map_or_else(
                    || fmt::MISSING.to_owned(),
                    |total| with_minus(fmt::short(total, sep)),
                );
                ui.label(words(&total).color(style.text));
                clicked
            })
            .inner
        },
    )
    .inner
}
