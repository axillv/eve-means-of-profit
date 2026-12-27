//! Place search and the place chip: picks a station or a player structure.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use egui::{Area, Context, Id, Key, Order, Rect, TextEdit, Ui, WidgetInfo, WidgetType, pos2, vec2};
use mop_esi::characters::Character;
use mop_esi::error::EsiError;
use mop_esi::permissions;

use crate::Shared;
use crate::kit::controls::{ChipState, chip};
use crate::kit::{ButtonKind, add_small_button, sheet_body};
use crate::session::{EveAccess, lock_eve};
use crate::status::Notice;
use crate::theme::{space, width};

/// The egui data key, shared by every place chip, that says which chip's popup is open.
const OPEN: &str = "place-chip-open";
/// The egui data key, under the chip's id, of its popup's last drawn rectangle.
const RECT: &str = "place-popup-rect";

type SearchResult = Result<Vec<(i64, String)>, String>;

/// A station or structure search: the typed text, the query asked of EVE, the structures found and
/// the running search's receiver.
#[derive(Default)]
pub struct PlaceSearch {
    pub(crate) query: String,
    asked: String,
    pub(crate) structures: Vec<(i64, String)>,
    receiver: Option<Receiver<SearchResult>>,
    focus: bool,
}

impl fmt::Debug for PlaceSearch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaceSearch")
            .field("query", &self.query)
            .field("asked", &self.asked)
            .field("structures", &self.structures)
            .field("searching", &self.receiver.is_some())
            .finish()
    }
}

impl PlaceSearch {
    /// Draws the text field and its matches, stations from the game data first and then structures
    /// found with the first character's login. Returns the clicked place and clears itself.
    pub fn show(&mut self, ui: &mut Ui, cx: &mut Shared, label: &str) -> Option<(i64, String)> {
        self.field(ui, label);
        self.results(ui, cx)
    }

    /// Draws only the text field, leaving the matches to [`Self::results`].
    pub(crate) fn field(&mut self, ui: &mut Ui, label: &str) {
        let response = ui.add(TextEdit::singleline(&mut self.query));
        let current = self.query.clone();
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), label);
            info.current_text_value = Some(current.clone());
            info
        });
        if self.focus {
            response.request_focus();
            self.focus = false;
        }
    }

    /// Draws the matches for the typed text and asks EVE for structures when needed.
    pub(crate) fn results(&mut self, ui: &mut Ui, cx: &mut Shared) -> Option<(i64, String)> {
        self.drain(cx, ui.ctx());
        let query = self.query.trim().to_owned();
        let mut picked = None;
        if !query.is_empty() {
            let style = cx.style;
            let mut matches: Vec<(i64, String)> = Vec::new();
            if let Some(sde) = cx.sde.as_ref()
                && let Ok(stations) = sde.search_stations(&query, 8)
            {
                matches.extend(stations);
            }
            let known: BTreeSet<i64> = matches.iter().map(|(id, _)| *id).collect();
            matches.extend(
                self.structures
                    .iter()
                    .filter(|(id, _)| !known.contains(id))
                    .cloned(),
            );
            if !matches.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for (id, name) in &matches {
                        if add_small_button(ui, &style, name.as_str(), ButtonKind::Plain).clicked()
                        {
                            picked = Some((*id, name.clone()));
                        }
                    }
                });
            }
        }
        if let Some(picked) = picked {
            self.reset();
            return Some(picked);
        }
        self.request(cx, ui.ctx());
        None
    }

    fn reset(&mut self) {
        self.query.clear();
        self.asked.clear();
        self.structures.clear();
        self.receiver = None;
        self.focus = false;
    }

    fn drain(&mut self, cx: &mut Shared, ctx: &Context) {
        let Some(receiver) = self.receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.receiver = None;
                if self.asked == self.query.trim() {
                    match result {
                        Ok(structures) => self.structures = structures,
                        Err(error) => cx.notices.push(Notice::error(format!(
                            "Could not search structures: {error}"
                        ))),
                    }
                }
            }
            Err(TryRecvError::Empty) => ctx.request_repaint(),
            Err(TryRecvError::Disconnected) => {
                self.receiver = None;
                cx.notices.push(Notice::error(
                    "The background worker has stopped. Restart the app.",
                ));
            }
        }
    }

    fn request(&mut self, cx: &mut Shared, ctx: &Context) {
        if self.receiver.is_some() {
            return;
        }
        let query = self.query.trim().to_owned();
        if query.chars().count() < 3 || query == self.asked {
            return;
        }
        let Some(character_id) = searcher(cx.session.characters()) else {
            return;
        };
        self.asked = query.clone();
        self.structures.clear();
        let eve = cx.session.eve();
        let now = (cx.clock)();
        let (tx, receiver) = mpsc::channel();
        let text = query;
        let job = Box::new(move || {
            let result = search_structures(&eve, character_id, &text, now);
            drop(tx.send(result));
        });
        if cx.worker.run(job) {
            self.receiver = Some(receiver);
        } else {
            cx.notices.push(Notice::error(
                "The background worker has stopped. Restart the app.",
            ));
        }
        ctx.request_repaint();
    }
}

/// Draws the place chip: its label and value, opening a popup under it with the search field
/// focused. A pick, Escape or a click outside closes it and clears the search.
pub fn place_chip(
    ui: &mut Ui,
    cx: &mut Shared,
    label: &str,
    value: &str,
    search: &mut PlaceSearch,
) -> Option<(i64, String)> {
    let style = cx.style;
    let id = ui.next_auto_id();
    let open_key = Id::new(OPEN);
    let open: Option<Id> = ui
        .data(|data| data.get_temp::<Option<Id>>(open_key))
        .flatten();
    let is_open = open == Some(id);
    let state = if is_open {
        ChipState::Open
    } else {
        ChipState::Plain
    };
    let anchor = chip(ui, &style, label, value, state);
    if !is_open {
        search.reset();
    }
    let mut now_open = is_open;
    if anchor.clicked() {
        if is_open {
            ui.data_mut(|data| data.insert_temp(open_key, None::<Id>));
            now_open = false;
            search.reset();
        } else {
            ui.data_mut(|data| data.insert_temp(open_key, Some(id)));
            now_open = true;
            search.reset();
            search.focus = true;
        }
    }
    if !now_open {
        return None;
    }
    let popup = ui
        .data(|data| data.get_temp::<Rect>(id.with(RECT)))
        .unwrap_or(Rect::NOTHING);
    let outside = ui.input(|input| {
        input.key_pressed(Key::Escape)
            || (input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|at| !popup.contains(at) && !anchor.rect.contains(at)))
    });
    if outside {
        ui.data_mut(|data| data.insert_temp(open_key, None::<Id>));
        search.reset();
        return None;
    }
    let mut picked = None;
    let shown = Area::new(id.with("place-popup"))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.rect.left(), anchor.rect.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            sheet_body(ui, &style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(width::POPOVER);
                ui.spacing_mut().item_spacing.y = 0.0;
                picked = search.show(ui, cx, label);
            });
        });
    ui.data_mut(|data| data.insert_temp(id.with(RECT), shown.response.rect));
    if let Some(pair) = picked {
        ui.data_mut(|data| data.insert_temp(open_key, None::<Id>));
        search.reset();
        return Some(pair);
    }
    None
}

/// The character to search with: the first that may both search structures and read their names,
/// else the first one, whose refusal then says what is missing.
fn searcher(characters: &[Character]) -> Option<u64> {
    characters
        .iter()
        .find(|character| {
            character.permits(permissions::STRUCTURE_SEARCH)
                && character.permits(permissions::STRUCTURE_NAMES)
        })
        .or_else(|| characters.first())
        .map(|character| character.id)
}

fn search_structures(
    eve: &Arc<Mutex<Box<dyn EveAccess>>>,
    character_id: u64,
    query: &str,
    now: i64,
) -> Result<Vec<(i64, String)>, String> {
    let mut login = lock_eve(eve);
    let ids = login
        .search_structures(character_id, query, now)
        .map_err(|error| error.to_string())?;
    let mut found = Vec::new();
    for id in ids.into_iter().take(8) {
        match login.structure_info(character_id, id, now) {
            Ok(Some(info)) => found.push((id, info.name)),
            // Without the permission every name is refused, so the player is told once.
            Err(error @ EsiError::NoPermission { .. }) => return Err(error.to_string()),
            Ok(None) | Err(_) => {}
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use mop_esi::characters::Login;

    use super::*;

    fn login(id: u64, scopes: &[&str]) -> Character {
        Character {
            id,
            name: format!("Character {id}"),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
            added_at: 0,
            login: Login::Ok,
        }
    }

    #[test]
    fn the_search_uses_a_character_that_may_also_read_the_names() {
        let search = permissions::STRUCTURE_SEARCH;
        let names = permissions::STRUCTURE_NAMES;
        let kessa = login(1, &[search]);
        let tamo = login(2, &[search, names]);
        assert_eq!(searcher(&[kessa.clone(), tamo]), Some(2));
        assert_eq!(searcher(&[kessa, login(3, &[names])]), Some(1));
        assert_eq!(searcher(&[]), None);
    }
}
