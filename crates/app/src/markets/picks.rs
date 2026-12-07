//! The trade routes table's pins and hides, saved as one setting.
//!
//! One value holds both lists, so a change is saved whole or not at all. The "Show hidden" toggle
//! is not saved: it only decides whether the hidden rows are drawn this run.

use egui::{Context, Id};
use mop_core::industry::TypeId;

use crate::Shared;
use crate::status::Notice;

/// The one saved setting: `pinned:34,36;hidden:35`.
pub const KEY: &str = "trade_routes.picks";

/// The items kept on the table whatever their profit, and the ones left out of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Picks {
    /// Ascending type ids.
    pub pinned: Vec<TypeId>,
    /// Ascending type ids.
    pub hidden: Vec<TypeId>,
}

/// Which of the two lists a click changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Pin,
    Hide,
}

fn cache_key() -> Id {
    Id::new("markets picks")
}

fn toggle_key() -> Id {
    Id::new("markets show hidden")
}

/// Drops the kept lists, so the next load reads the store again. A job start calls it.
pub fn reload(ctx: &Context) {
    ctx.data_mut(|data| data.remove_temp::<Picks>(cache_key()));
}

/// The saved lists, read once per run. A text that does not parse is one error and counts as none,
/// and the broken key is cleared.
pub fn load(cx: &mut Shared, ctx: &Context) -> Picks {
    if let Some(kept) = ctx.data(|data| data.get_temp::<Picks>(cache_key())) {
        return kept;
    }
    let picks = match cx.store.setting(KEY) {
        Ok(Some(text)) if !text.is_empty() => match parse(&text) {
            Some(picks) => picks,
            None => {
                cx.notices.push(Notice::error(
                    "Could not read the saved pins and hides; they were cleared.",
                ));
                if let Err(error) = cx.store.clear_setting(KEY) {
                    cx.notices.push(Notice::error(format!(
                        "Could not clear the saved pins and hides: {error}"
                    )));
                }
                Picks::default()
            }
        },
        Ok(Some(_) | None) => Picks::default(),
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the saved pins and hides: {error}"
            )));
            Picks::default()
        }
    };
    ctx.data_mut(|data| data.insert_temp(cache_key(), picks.clone()));
    picks
}

/// Turns `pinned:34,36;hidden:35` into the two lists. `None` for anything else.
fn parse(text: &str) -> Option<Picks> {
    let mut picks = Picks::default();
    let mut seen_pinned = false;
    let mut seen_hidden = false;
    for part in text.split(';') {
        let (key, ids) = part.split_once(':')?;
        let list = match key {
            "pinned" if !seen_pinned => {
                seen_pinned = true;
                &mut picks.pinned
            }
            "hidden" if !seen_hidden => {
                seen_hidden = true;
                &mut picks.hidden
            }
            _ => return None,
        };
        if ids.is_empty() {
            continue;
        }
        for id in ids.split(',') {
            list.push(id.parse::<TypeId>().ok()?);
        }
    }
    if !seen_pinned && !seen_hidden {
        return None;
    }
    normalise(&mut picks.pinned);
    normalise(&mut picks.hidden);
    Some(picks)
}

/// The setting's text for these lists: ascending ids, either list may be empty.
fn text(picks: &Picks) -> String {
    let ids = |list: &[TypeId]| {
        list.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "pinned:{};hidden:{}",
        ids(&picks.pinned),
        ids(&picks.hidden)
    )
}

fn normalise(list: &mut Vec<TypeId>) {
    list.sort_unstable();
    list.dedup();
}

/// Whether the hidden rows are drawn this run. Not saved.
pub fn show_hidden(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(toggle_key()))
        .unwrap_or(false)
}

/// Flips whether the hidden rows are drawn.
pub fn toggle_show_hidden(ctx: &Context) {
    let on = !show_hidden(ctx);
    ctx.data_mut(|data| data.insert_temp(toggle_key(), on));
}

/// Pins or hides `type_id`, saving at once. Pin and hide exclude each other. A failed save leaves
/// the lists as they were and shows one error.
pub fn change(cx: &mut Shared, ctx: &Context, pick: Pick, type_id: TypeId, on: bool) {
    let before = load(cx, ctx);
    let mut after = before.clone();
    match pick {
        Pick::Pin => {
            if on {
                after.hidden.retain(|id| *id != type_id);
                if !after.pinned.contains(&type_id) {
                    after.pinned.push(type_id);
                }
            } else {
                after.pinned.retain(|id| *id != type_id);
            }
        }
        Pick::Hide => {
            if on {
                after.pinned.retain(|id| *id != type_id);
                if !after.hidden.contains(&type_id) {
                    after.hidden.push(type_id);
                }
            } else {
                after.hidden.retain(|id| *id != type_id);
            }
        }
    }
    normalise(&mut after.pinned);
    normalise(&mut after.hidden);
    if after == before {
        return;
    }
    match cx.store.set_setting(KEY, &text(&after)) {
        Ok(()) => {
            ctx.data_mut(|data| data.insert_temp(cache_key(), after));
        }
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not save the pins and hides: {error}"
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Picks, parse, text};

    #[test]
    fn the_pick_text_round_trips_and_empty_lists_are_fine() {
        let picks = parse("pinned:34,36;hidden:35").expect("a pick list");
        assert_eq!(picks.pinned, vec![34, 36]);
        assert_eq!(picks.hidden, vec![35]);
        assert_eq!(text(&picks), "pinned:34,36;hidden:35");

        let empty = parse("pinned:;hidden:").expect("empty lists");
        assert_eq!(empty, Picks::default());
        assert_eq!(text(&empty), "pinned:;hidden:");
    }

    #[test]
    fn a_text_that_does_not_parse_is_refused() {
        for text in [
            "pinned:abc",
            "pinned:1;",
            "hidden:1;hidden:2",
            "other:1",
            "pinned:1,2,",
            "1,2",
            "",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_list_is_kept_in_ascending_order_without_repeats() {
        let picks = parse("hidden:36,34,36").expect("a pick list");
        assert_eq!(picks.hidden, vec![34, 36]);
    }
}
