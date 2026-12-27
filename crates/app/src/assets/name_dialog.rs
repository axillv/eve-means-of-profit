//! The `Name this structure` window: names a structure that EVE gives no name for, or clears the name
//! the player typed so EVE's name shows again.

use egui::{Align, Context, Key, Modifiers, Window};
use mop_esi::places;

use crate::kit::controls::text_input;
use crate::kit::{ButtonKind, add_button};
use crate::{Notice, Shared};

/// The width of the structure name field, in points.
const NAME_FIELD_WIDTH: f32 = 280.0;

/// The window's state: the structure, the text being typed, and the error of the last save.
#[derive(Debug, Clone)]
pub(super) struct Dialog {
    id: i64,
    text: String,
    error: Option<String>,
}

impl Dialog {
    pub(super) fn new(id: i64, text: String) -> Self {
        Self {
            id,
            text,
            error: None,
        }
    }
}

/// Draws the window while one is open. Save stores the name and reloads the names the session shows;
/// a save that fails keeps the window open with the error under the field. Cancel and Esc close it.
pub(super) fn show(dialog: &mut Option<Dialog>, ctx: &Context, cx: &mut Shared) {
    let style = cx.style;
    let Some(state) = dialog.as_mut() else {
        return;
    };
    let eve_name = places::place_label(state.id, None, None, cx.session.structures());
    let mut save = false;
    let mut cancel = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    Window::new("Name this structure")
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            text_input(
                ui,
                &style,
                &mut state.text,
                "Name",
                NAME_FIELD_WIDTH,
                Align::Min,
            );
            ui.colored_label(style.mute, format!("EVE's name: {eve_name}"));
            if let Some(error) = &state.error {
                ui.colored_label(style.neg, error.as_str());
            }
            ui.horizontal(|ui| {
                save = add_button(ui, &style, "Save", ButtonKind::Primary).clicked();
                cancel |= add_button(ui, &style, "Cancel", ButtonKind::Plain).clicked();
            });
        });
    if cancel {
        *dialog = None;
    } else if save {
        save_name(dialog, cx);
    }
}

/// Saves the typed name, then reloads the names. The window closes on success.
fn save_name(dialog: &mut Option<Dialog>, cx: &mut Shared) {
    let Some(state) = dialog.as_mut() else {
        return;
    };
    let now = (cx.clock)();
    if let Err(error) = cx.store.set_structure_name(state.id, &state.text, now) {
        state.error = Some(error.to_string());
        return;
    }
    match cx.store.structure_names() {
        Ok(typed) => cx.session.set_typed_names(typed),
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not reload the structure names: {error}"
        ))),
    }
    *dialog = None;
}
