//! The Markets page: your trading setup on the left, trade routes on the right.
//!
//! Both cards are placeholders for now; the page gives them a frame the later work can fill.

use egui::Ui;

use crate::Shared;
use crate::card_page::{self, Card, Column};
use crate::kit::Header;

const CARDS: [Card<'static>; 2] = [
    Card {
        title: "Your setup",
        column: Column::Left,
    },
    Card {
        title: "Trade routes",
        column: Column::Right,
    },
];
const SETUP_NOTE: &str = "Your stations, cargo, budget and fees will show here; not built yet.";
const ROUTES_NOTE: &str =
    "What to buy and haul, and the profit on each, will show here; not built yet.";

/// Draws the Markets page and its two cards.
pub fn show(ui: &mut Ui, cx: &mut Shared) {
    card_page::show(
        ui,
        cx,
        "markets",
        Header {
            title: "Markets",
            sub: None,
        },
        |_ui, _cx| {},
        &CARDS,
        |ui, _cx, card| {
            let note = if card.column == Column::Left {
                SETUP_NOTE
            } else {
                ROUTES_NOTE
            };
            ui.label(note);
        },
    );
}
