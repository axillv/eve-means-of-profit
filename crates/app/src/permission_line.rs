//! The orange line above a page when a login character lacks a permission the page uses.

use egui::{Align, Frame, Label, Layout, Margin, Panel, RichText, Ui};

use crate::Shared;
use crate::kit::{ButtonKind, add_small_button};
use crate::permissions;
use crate::rail::Page;
use crate::theme;

/// Draws the line of missing permissions above `page` and returns whether the `Permissions`
/// button was clicked. Nothing is drawn and no room is taken when nothing is missing.
pub fn show(ui: &mut Ui, cx: &Shared, page: Page) -> bool {
    let missing = permissions::missing(page, cx.session.characters());
    let Some(text) = permissions::missing_text(&missing) else {
        return false;
    };
    let style = &cx.style;
    let mut clicked = false;
    let frame = Frame::NONE
        .fill(style.bg)
        .inner_margin(Margin::symmetric(16, 8));
    Panel::top("missing permissions")
        .frame(frame)
        .show_separator_line(false)
        .show(ui, |ui| {
            let width = ui.available_width();
            if width.is_finite() {
                ui.set_min_width(width);
            }
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if add_small_button(ui, style, "Permissions", ButtonKind::Plain).clicked() {
                        clicked = true;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let available = ui.available_width();
                        if available.is_finite() {
                            ui.set_min_width(available);
                        }
                        let font = theme::text::BODY.font();
                        let full = ui
                            .painter()
                            .layout_no_wrap(text.clone(), font.clone(), style.stale)
                            .size()
                            .x;
                        let response = ui.add(
                            Label::new(RichText::new(&text).font(font).color(style.stale))
                                .truncate(),
                        );
                        if full > available {
                            response.on_hover_text(&text);
                        }
                    });
                });
            });
        });
    clicked
}
