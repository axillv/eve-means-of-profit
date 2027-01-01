//! The chips of the setup card and their popovers.

mod blueprints;
mod build_at;
mod freight;
mod prices;
mod products;
mod skills;
mod stock;

use egui::{Rect, Ui};

use super::actions::Action;
use super::data::{PageData, Shown};
use super::page::Look;
use super::popover::Open;
use crate::Shared;

/// What is half typed in the popovers.
#[derive(Debug, Default)]
pub(crate) struct State {
    products: products::State,
    stock: stock::State,
    blueprints: blueprints::State,
}

/// Draws the chips left to right.
#[expect(
    clippy::too_many_arguments,
    reason = "the page's look, its data, what is open and typed, and what is asked for"
)]
pub(crate) fn row(
    ui: &mut Ui,
    look: &Look,
    data: &PageData,
    shown: &Shown,
    open: &mut Open,
    state: &mut State,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    products::chip(ui, look, data, shown, open, &mut state.products, cx, asked);
    prices::chip(ui, look, shown, open, asked);
    build_at::chip(ui, look, data, shown, open, asked);
    stock::chip(ui, look, shown, open, &mut state.stock, cx, asked);
    skills::chip(ui, look, shown, open, asked);
    blueprints::chip(ui, look, shown, open, &mut state.blueprints, asked);
    freight::chip(ui, look, shown, open, asked);
}

/// Shows `words` beside the pointer while it rests on `rect`.
pub(super) fn hover_tooltip(ui: &Ui, salt: &'static str, rect: Rect, words: &str) {
    if !ui.rect_contains_pointer(rect) {
        return;
    }
    let tooltip = egui::Tooltip::always_open(
        ui.ctx().clone(),
        ui.layer_id(),
        ui.id().with(salt),
        egui::PopupAnchor::Pointer,
    );
    // The tooltip asks for the frames it needs while it opens; the pointer moving asks for the rest.
    tooltip.show(|ui| {
        ui.label(words);
    });
}
