//! A one-of chip and its list popover: the chip shows the chosen option and the popover lists
//! every option, with the chosen row filled and marked by an amber bar.

use std::hash::Hash;

use egui::{Area, CornerRadius, Key, Order, Rect, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2};

use crate::kit::{
    self,
    controls::{self, ChipState},
};
use crate::theme::{Style, height, space, text, width};

/// The width of the chosen row's amber bar in a one-of popup.
const CHOSEN_BAR: f32 = 2.0;

/// One row of a one-of popup, its word in the body face and the chosen row filled with an amber bar.
pub fn option_row(ui: &mut Ui, style: &Style, label: &str, chosen: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::click());
    if chosen {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.sel);
        let bar = Rect::from_min_size(rect.min, vec2(CHOSEN_BAR, rect.height()));
        ui.painter()
            .rect_filled(bar, CornerRadius::ZERO, style.accent);
    }
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), text::LABEL.font(), style.text);
    let pos = pos2(
        rect.left() + space::S,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, style.text);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    response.clicked()
}

/// Draws a one-of chip and its list popover. Returns the option clicked this frame. `salt` keeps
/// two popups apart. `hover` is shown while the chip itself is hovered.
#[expect(
    clippy::too_many_arguments,
    reason = "one popover: its salt, chip words, options, open flag, last rectangle, chip size and hover"
)]
pub fn one_of<T: Copy + PartialEq>(
    ui: &mut Ui,
    style: &Style,
    salt: impl Hash + std::fmt::Debug,
    label: &str,
    value: &str,
    options: &[(T, &str)],
    open: &mut bool,
    popup_rect: &mut Option<Rect>,
    compact: bool,
    hover: Option<&str>,
) -> Option<T> {
    let state = if *open {
        ChipState::Open
    } else {
        ChipState::Plain
    };
    let anchor = if compact {
        controls::compact_chip(ui, style, label, value, state)
    } else {
        controls::chip(ui, style, label, value, state)
    };
    let anchor = match hover {
        Some(text) => anchor.on_hover_text(text),
        None => anchor,
    };
    if anchor.clicked() {
        *open = !*open;
    }
    if !*open {
        return None;
    }
    let popup = popup_rect.unwrap_or(Rect::NOTHING);
    let outside = ui.input(|input| {
        input.key_pressed(Key::Escape)
            || (input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|at| !popup.contains(at) && !anchor.rect.contains(at)))
    });
    if outside {
        *open = false;
        return None;
    }
    let id = ui.make_persistent_id((salt, "one of", label));
    let shown = Area::new(id.with("popup"))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.rect.left(), anchor.rect.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            let mut picked = None;
            kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(width::POPOVER);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (option, option_label) in options {
                    if option_row(ui, style, option_label, *option_label == value) {
                        picked = Some(*option);
                    }
                }
            });
            picked
        });
    popup_rect.replace(shown.response.rect);
    let picked = shown.inner;
    if picked.is_some() {
        *open = false;
    }
    picked
}
