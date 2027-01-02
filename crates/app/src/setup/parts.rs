//! The controls the Settings sections share: dropdowns, a dropdown with a search in it, tick boxes,
//! number fields with their unit or error, and the card with a button in its title row.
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
    Align, CornerRadius, CursorIcon, Hyperlink, Label, Layout, Popup, PopupCloseBehavior, Rect,
    Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType, pos2,
    vec2,
};
use egui_phosphor::regular::CHECK;

use crate::kit::cards::{FormRows, table_card};
use crate::kit::controls::{FIELD_WIDTH, choices, dropdown_field, text_input, unit};
use crate::kit::fmt::Separators;
use crate::kit::{ButtonKind, add_small_button};
use crate::theme::{Style, height, space, text, width};

/// The side of a tick box, in points.
const CHECK_SIDE: f32 = 14.0;
/// The tallest a dropdown's list grows before it scrolls, in points.
const LIST_HEIGHT: f32 = 280.0;

/// A text in the body size and the theme's text colour, as a row shows a value.
pub(crate) fn value(ui: &mut Ui, style: &Style, words: &str) -> Response {
    ui.label(
        RichText::new(words)
            .font(text::BODY.font())
            .color(style.text),
    )
}

/// A size such as `17.5 MB` with the player's own decimal mark.
pub(crate) fn sized(text: &str, sep: Separators) -> String {
    text.replace('.', &sep.decimal().to_string())
}

/// A grey text in the body size.
pub(crate) fn mute(ui: &mut Ui, style: &Style, words: &str) -> Response {
    unit(ui, style, words)
}

/// An underlined link in the accent colour.
pub(crate) fn link(ui: &mut Ui, style: &Style, words: &str, url: &str) -> Response {
    ui.add(Hyperlink::from_label_and_url(
        RichText::new(words)
            .font(text::BODY.font())
            .color(style.accent)
            .underline(),
        url,
    ))
}

/// Draws `add` from the right end of a row leftwards, a card gap between its parts.
pub(crate) fn from_right(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = space::M;
        add(ui);
    });
}

/// A small plain button, as the rows and card titles use it.
pub(crate) fn small(ui: &mut Ui, style: &Style, words: &str) -> bool {
    add_small_button(ui, style, words, ButtonKind::Plain).clicked()
}

/// Draws a tick box with `word` after it. `name` is what it switches, for screen readers. Returns
/// whether it was clicked; the caller flips its own value.
pub(crate) fn check(ui: &mut Ui, style: &Style, name: &str, word: &str, on: bool) -> bool {
    let galley = ui
        .painter()
        .layout_no_wrap(word.to_owned(), text::BODY.font(), style.text);
    let size = vec2(
        CHECK_SIDE + space::S + galley.size().x,
        height::COMPACT.max(galley.size().y),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let square = Rect::from_center_size(
        pos2(rect.left() + CHECK_SIDE / 2.0, rect.center().y),
        vec2(CHECK_SIDE, CHECK_SIDE),
    );
    let outline = if on || response.hovered() {
        style.accent
    } else {
        style.tick
    };
    ui.painter().rect(
        square,
        CornerRadius::same(style.icon_radius),
        style.bg,
        Stroke::new(1.0, outline),
        StrokeKind::Inside,
    );
    if on {
        let mark = ui
            .painter()
            .layout_no_wrap(CHECK.to_owned(), text::SMALL.font(), style.accent);
        ui.painter().galley(
            pos2(
                square.center().x - mark.size().x / 2.0,
                square.center().y - mark.size().y / 2.0,
            ),
            mark,
            style.accent,
        );
    }
    ui.painter().galley(
        pos2(
            square.right() + space::S,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        style.text,
    );
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), on, name));
    response.clicked()
}

/// Draws one row with a number field: the text aligned right, then its unit in grey, or in its
/// place what is wrong with the text. Returns the field's response.
pub(crate) fn number_row(
    rows: &mut FormRows<'_>,
    style: &Style,
    label: &str,
    field: &mut String,
    after: &str,
    error: Option<&str>,
) -> Option<Response> {
    let mut response = None;
    rows.narrow(label, |ui| {
        response = Some(text_input(ui, style, field, label, FIELD_WIDTH, Align::Max));
        ui.add_space(space::M);
        after_field(ui, style, after, error);
    });
    response
}

/// The levels of a skill, 0 to 5, with `level` marked. Returns the level the player picked.
pub(crate) fn level_choices(ui: &mut Ui, style: &Style, skill: &str, level: u8) -> Option<u8> {
    const LEVELS: [&str; 6] = ["0", "1", "2", "3", "4", "5"];
    ui.push_id(skill, |ui| {
        choices(ui, style, &LEVELS, usize::from(level))
            .and_then(|index| u8::try_from(index).ok())
            .filter(|picked| *picked != level)
    })
    .inner
}

/// The unit after a field, or the error in its place, cut to the room the row has left.
pub(crate) fn after_field(ui: &mut Ui, style: &Style, after: &str, error: Option<&str>) {
    let (words, color) = error.map_or((after, style.mute), |error| (error, style.neg));
    ui.add(Label::new(RichText::new(words).font(text::BODY.font()).color(color)).truncate());
}

/// Whether the player is done with a field: they pressed Enter in it or left it.
pub(crate) fn committed(response: Option<&Response>) -> bool {
    response.is_some_and(Response::lost_focus)
}

/// Draws a card with a table or rows in it: `title` on the left of its title row and, when `button`
/// names one, a small button on the right. Returns whether the button was clicked.
pub(crate) fn button_card(
    ui: &mut Ui,
    style: &Style,
    title: &str,
    button: Option<&str>,
    body: impl FnOnce(&mut Ui),
) -> bool {
    let mut clicked = false;
    table_card(
        ui,
        style,
        |ui| {
            ui.label(
                RichText::new(title)
                    .font(text::TITLE.font())
                    .color(style.text),
            );
        },
        |ui| {
            if let Some(button) = button {
                clicked = small(ui, style, button);
            }
        },
        body,
    );
    clicked
}

/// Draws a dropdown of `options` and returns the one the player picked this frame, when it is not
/// the current one. `empty` shows while nothing is picked. Its accessible name is the label and the
/// shown option together, such as `Keep 1 year`.
pub(crate) fn dropdown<T: Copy + PartialEq>(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    field_width: f32,
    current: Option<T>,
    empty: &str,
    options: &[(T, String)],
) -> Option<T> {
    dropdown_with_hover(ui, style, label, field_width, current, empty, options, "")
}

/// Draws a [`dropdown`] that shows `hover` while the pointer rests on it, when it is not empty.
#[expect(
    clippy::too_many_arguments,
    reason = "a dropdown's own arguments, plus the words it shows on hover"
)]
pub(crate) fn dropdown_with_hover<T: Copy + PartialEq>(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    field_width: f32,
    current: Option<T>,
    empty: &str,
    options: &[(T, String)],
    hover: &str,
) -> Option<T> {
    let shown = current
        .and_then(|current| options.iter().find(|(option, _)| *option == current))
        .map_or(empty, |(_, words)| words.as_str());
    let mut picked = None;
    ui.push_id(("settings dropdown", label), |ui| {
        let mut field = field(ui, style, label, shown, field_width);
        if !hover.is_empty() {
            field = field.on_hover_text(hover);
        }
        Popup::menu(&field)
            .width(field_width)
            .gap(space::XS)
            .show(|ui| {
                ui.set_min_width(field_width);
                ScrollArea::vertical()
                    .max_height(LIST_HEIGHT)
                    .show(ui, |ui| {
                        ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                            for (option, words) in options {
                                let on = current == Some(*option);
                                if ui.selectable_label(on, words).clicked() && !on {
                                    picked = Some(*option);
                                }
                            }
                        });
                    });
            });
    });
    picked
}

/// The dropdown field, drawn open while its popup is.
fn field(ui: &mut Ui, style: &Style, label: &str, shown: &str, field_width: f32) -> Response {
    let open = Popup::is_id_open(ui.ctx(), ui.next_auto_id().with("popup"));
    let name = format!("{label} {shown}");
    dropdown_field(ui, style, name.trim_end(), shown, field_width, open)
}

/// The search inside a dropdown: what is typed, and what it found. The search runs when the text
/// changes, not in every frame.
#[derive(Debug, Clone, Default)]
pub(crate) struct Search {
    typed: String,
    asked: String,
    found: Vec<(u32, String)>,
    error: Option<String>,
}

/// Finds the names that match a text, best first, with their ids.
pub(crate) type Find<'a> = &'a mut dyn FnMut(&str) -> Result<Vec<(u32, String)>, String>;

/// Draws a dropdown that opens a search. Returns the id and name the player picked this frame.
pub(crate) fn search_dropdown(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    field_width: f32,
    shown: &str,
    search: &mut Search,
    find: Find<'_>,
) -> Option<(u32, String)> {
    search_dropdown_with_hover(ui, style, label, field_width, shown, search, find, "")
}

/// A [`search_dropdown`] that shows `hover` while the pointer rests on its field.
#[expect(
    clippy::too_many_arguments,
    reason = "a search dropdown's own arguments, plus the words it shows on hover"
)]
pub(crate) fn search_dropdown_with_hover(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    field_width: f32,
    shown: &str,
    search: &mut Search,
    find: Find<'_>,
    hover: &str,
) -> Option<(u32, String)> {
    ui.push_id(("settings search", label), |ui| {
        let mut field = field(ui, style, label, shown, field_width);
        if !hover.is_empty() {
            field = field.on_hover_text(hover);
        }
        search_popup(
            style,
            &field,
            label,
            field_width.min(width::POPOVER),
            search,
            find,
        )
    })
    .inner
}

/// The search popup under `anchor`, a field or a button that opens it. Returns the pick.
pub(crate) fn search_popup(
    style: &Style,
    anchor: &Response,
    label: &str,
    popup_width: f32,
    search: &mut Search,
    find: Find<'_>,
) -> Option<(u32, String)> {
    if anchor.clicked() {
        *search = Search::default();
    }
    let opened = anchor.clicked();
    let mut picked = None;
    Popup::menu(anchor)
        .width(popup_width)
        .gap(space::XS)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(popup_width);
            let name = format!("Search {label}");
            let field = text_input(ui, style, &mut search.typed, &name, popup_width, Align::Min);
            if opened {
                field.request_focus();
            }
            if search.typed.trim() != search.asked {
                search.asked = search.typed.trim().to_owned();
                match find_names(&search.asked, find) {
                    Ok(found) => {
                        search.found = found;
                        search.error = None;
                    }
                    Err(error) => {
                        search.found.clear();
                        search.error = Some(error);
                    }
                }
            }
            if let Some(error) = &search.error {
                ui.label(RichText::new(error).color(style.neg));
            } else if search.found.is_empty() && !search.asked.is_empty() {
                ui.label(RichText::new("No match").color(style.mute));
            }
            ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                for (id, name) in &search.found {
                    if ui.selectable_label(false, name).clicked() {
                        picked = Some((*id, name.clone()));
                    }
                }
            });
            if picked.is_some() {
                ui.close();
            }
        });
    picked
}

/// The names that match `text`, and none for an empty text.
fn find_names(text: &str, find: Find<'_>) -> Result<Vec<(u32, String)>, String> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    find(text)
}
