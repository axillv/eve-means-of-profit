//! The Characters filter: a chip and a popover of character ticks.
//!
//! Pages that sum over characters use it to choose which of them count.

use std::collections::BTreeSet;

use egui::{
    Area, Color32, CornerRadius, Frame, Id, Key, Order, Pos2, Rect, Response, RichText, ScrollArea,
    Sense, Shape, Stroke, StrokeKind, TextWrapMode, Ui, WidgetInfo, WidgetText, WidgetType, pos2,
    vec2,
};

use crate::kit::controls::{ChipState, chip, compact_chip};
use crate::theme::{Style, height, space, text, width};

/// The label on the chip.
const CHIP_LABEL: &str = "Characters";
/// The label of the first row, which ticks every listed character.
const ALL_ROW: &str = "All characters";
/// The value shown when every listed character is counted.
const ALL_WORD: &str = "All";
/// The stored text for every character.
const ALL_TEXT: &str = "all";
/// The stored text for no character.
const NONE_TEXT: &str = "none";
/// The egui data key, under the chip's id, that says whether the popover is open.
const OPEN: &str = "character-filter-open";
/// The egui data key, under the chip's id, of the frame the popover was last drawn.
const SEEN: &str = "character-filter-seen";
/// The egui data key, under the chip's id, of the popover's last drawn rectangle.
const RECT: &str = "character-filter-rect";
/// The popover's id suffix.
const POPUP_ID: &str = "character-filter-popup";
/// The side length of a row's tick box, in points.
const TICK_SIZE: f32 = 14.0;
/// How far a tick box starts from a row's left edge, in points.
const TICK_LEFT: f32 = 12.0;
/// The gap between a tick box and a character's name, in points.
const NAME_GAP: f32 = 6.0;
/// How far a row's value ends from its right edge, in points.
const VALUE_RIGHT: f32 = 12.0;
/// The stroke width of the frame, tick box and separator, in points.
const LINE: f32 = 1.0;
/// The stroke width of a tick mark, in points.
const TICK_STROKE: f32 = 1.5;
/// The tick mark's points relative to the tick box's centre, in points.
const TICK_POINTS: [(f32, f32); 3] = [(-3.5, 0.5), (-0.5, 3.5), (4.0, -2.5)];
/// The number of entries shown before the list scrolls.
const MAX_ROWS: usize = 12;
/// The height of the one point line between the All row and the entries, in points.
const RULE: f32 = 1.0;
/// The gap kept between the popover and the window edge, in points.
const WINDOW_MARGIN: f32 = 4.0;
/// The frame's padding around its content: its margin and stroke on both sides.
const FRAME_PAD: f32 = 2.0 * space::XS + 2.0 * LINE;
/// The fixed content height above the entries: the All row and the separator.
const HEADER: f32 = height::CONTROL + 2.0 * space::XS + RULE;

/// Which characters a page counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Pick {
    /// Every character, including ones added later.
    #[default]
    All,
    /// Only these characters.
    Only(BTreeSet<u64>),
}

impl Pick {
    /// Whether `id` is counted by this pick.
    pub fn holds(&self, id: u64) -> bool {
        match self {
            Self::All => true,
            Self::Only(ids) => ids.contains(&id),
        }
    }

    /// `all`, or the ids in rising order joined with commas; nothing ticked is `none`.
    pub fn to_text(&self) -> String {
        match self {
            Self::All => ALL_TEXT.to_owned(),
            Self::Only(ids) if ids.is_empty() => NONE_TEXT.to_owned(),
            Self::Only(ids) => ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
        }
    }

    /// Reads `to_text` back; text it does not know is `All`.
    pub fn from_text(text: &str) -> Pick {
        match text {
            ALL_TEXT => return Pick::All,
            NONE_TEXT => return Pick::Only(BTreeSet::new()),
            _ => {}
        }
        let mut ids = BTreeSet::new();
        for part in text.split(',') {
            let Ok(id) = part.parse::<u64>() else {
                return Pick::All;
            };
            ids.insert(id);
        }
        Pick::Only(ids)
    }

    /// The pick after the player clicks one character's tick, given every character listed.
    pub fn toggled(&self, id: u64, listed: &[u64]) -> Pick {
        let mut ids = match self {
            Self::All => listed.iter().copied().collect::<BTreeSet<_>>(),
            Self::Only(ids) => ids.clone(),
        };
        if !ids.remove(&id) {
            ids.insert(id);
        }
        if listed.iter().all(|listed_id| ids.contains(listed_id)) {
            Pick::All
        } else {
            Pick::Only(ids)
        }
    }

    /// The pick after the player clicks the All tick: nothing when all are ticked, else All.
    pub fn all_toggled(&self, listed: &[u64]) -> Pick {
        if listed.iter().all(|id| self.holds(*id)) {
            Pick::Only(BTreeSet::new())
        } else {
            Pick::All
        }
    }

    /// How many of the listed characters are counted.
    pub fn count(&self, listed: &[u64]) -> usize {
        listed.iter().filter(|id| self.holds(**id)).count()
    }
}

/// The words a tick filter chip and its All row use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Words {
    /// The label on the chip.
    pub chip: &'static str,
    /// The label of the first row, which ticks every listed entry.
    pub all_row: &'static str,
    /// The value shown when every listed entry is counted.
    pub all_word: &'static str,
}

/// The words of the Characters filter.
const CHARACTERS: Words = Words {
    chip: CHIP_LABEL,
    all_row: ALL_ROW,
    all_word: ALL_WORD,
};

/// One character the popover lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The character's id.
    pub id: u64,
    /// The character's name.
    pub name: &'a str,
    /// Shown at the right end, for example the balance.
    pub value: Option<&'a str>,
}

/// Draws the chip and, while open, its list. Returns the new pick when the player changed it.
/// The list stays open so several can be ticked, and closes when it was not drawn in the frame
/// before. `salt` keeps two filters from sharing their open state.
pub fn character_filter(
    ui: &mut Ui,
    style: &Style,
    salt: impl std::hash::Hash,
    pick: &Pick,
    entries: &[Entry<'_>],
    all_value: Option<&str>,
) -> Option<Pick> {
    tick_filter(ui, style, CHARACTERS, salt, pick, entries, all_value)
}

/// Draws a filter chip and its popover of ticks, using `words` for the chip and All row.
pub fn tick_filter(
    ui: &mut Ui,
    style: &Style,
    words: Words,
    salt: impl std::hash::Hash,
    pick: &Pick,
    entries: &[Entry<'_>],
    all_value: Option<&str>,
) -> Option<Pick> {
    filter(ui, style, words, salt, pick, entries, all_value, chip)
}

/// Draws the same filter with the small chip of a card header.
pub fn compact_filter(
    ui: &mut Ui,
    style: &Style,
    words: Words,
    salt: impl std::hash::Hash,
    pick: &Pick,
    entries: &[Entry<'_>],
) -> Option<Pick> {
    filter(ui, style, words, salt, pick, entries, None, compact_chip)
}

/// How a chip is drawn: with its label, value and state.
type DrawChip = fn(&mut Ui, &Style, &str, &str, ChipState) -> Response;

#[expect(
    clippy::too_many_arguments,
    reason = "the arguments of `tick_filter`, and which chip opens it"
)]
fn filter(
    ui: &mut Ui,
    style: &Style,
    words: Words,
    salt: impl std::hash::Hash,
    pick: &Pick,
    entries: &[Entry<'_>],
    all_value: Option<&str>,
    draw_chip: DrawChip,
) -> Option<Pick> {
    let frame = ui.ctx().cumulative_frame_nr();
    let id = filter_id(ui, salt);
    let listed: Vec<u64> = entries.iter().map(|entry| entry.id).collect();
    let value = chip_value(pick, &listed, words.all_word);
    let mut open = ui
        .data(|data| data.get_temp::<bool>(id.with(OPEN)))
        .unwrap_or(false);
    if open {
        let seen = ui
            .data(|data| data.get_temp::<u64>(id.with(SEEN)))
            .unwrap_or(frame);
        if frame > seen.saturating_add(1) {
            open = false;
            ui.data_mut(|data| data.insert_temp(id.with(OPEN), false));
        }
    }
    let state = if open {
        ChipState::Open
    } else {
        ChipState::Plain
    };
    let anchor = draw_chip(ui, style, words.chip, &value, state);
    if anchor.clicked() {
        open = !open;
        ui.data_mut(|data| data.insert_temp(id.with(OPEN), open));
    }
    if !open {
        return None;
    }
    ui.data_mut(|data| data.insert_temp(id.with(SEEN), frame));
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
        ui.data_mut(|data| data.insert_temp(id.with(OPEN), false));
        return None;
    }
    let screen = ui.ctx().content_rect();
    let (y, scroll_max) = placement(anchor.rect, entries.len(), screen);
    let shown = Area::new(id.with(POPUP_ID))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.rect.left(), y))
        .show(ui.ctx(), |ui| {
            popup_body(ui, style, words, pick, entries, all_value, scroll_max)
        });
    ui.data_mut(|data| data.insert_temp(id.with(RECT), shown.response.rect));
    shown.inner
}

/// The persistent id of the filter with `salt`.
fn filter_id(ui: &Ui, salt: impl std::hash::Hash) -> Id {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher as _;
    let mut hasher = DefaultHasher::new();
    salt.hash(&mut hasher);
    ui.make_persistent_id(("character-filter", hasher.finish()))
}

/// `All` when every listed character is counted, else the counted over the listed count.
fn chip_value(pick: &Pick, listed: &[u64], all_word: &str) -> String {
    let count = pick.count(listed);
    let total = listed.len();
    if count == total {
        all_word.to_owned()
    } else {
        format!("{count}/{total}")
    }
}

/// Whether every listed character is counted.
fn every_counted(pick: &Pick, listed: &[u64]) -> bool {
    pick.count(listed) == listed.len()
}

/// The height of at most twelve rows.
fn rows_height(entries: usize) -> f32 {
    let mut total = 0.0;
    for _ in 0..entries.min(MAX_ROWS) {
        total += height::CONTROL;
    }
    total
}

/// The popover's top, four under the chip when it fits, and the most the rows may take.
fn placement(anchor: Rect, entries: usize, screen: Rect) -> (f32, f32) {
    let rows = rows_height(entries);
    let desired = FRAME_PAD + HEADER + rows;
    let below = anchor.bottom() + space::XS;
    let below_room = (screen.bottom() - WINDOW_MARGIN - below).max(0.0);
    if desired <= below_room {
        return (below, rows);
    }
    let above_bottom = anchor.top() - space::XS;
    let above_room = (above_bottom - screen.top() - WINDOW_MARGIN).max(0.0);
    if desired <= above_room {
        return (above_bottom - desired, rows);
    }
    let room = below_room.max(above_room);
    let scroll = (room - FRAME_PAD - HEADER).max(0.0);
    if below_room >= above_room {
        (below, scroll)
    } else {
        (above_bottom - (FRAME_PAD + HEADER + scroll), scroll)
    }
}

/// The popup frame: the panel fill, a one point outline and the popup radius.
fn popup_frame(style: &Style) -> Frame {
    Frame::new()
        .fill(style.panel)
        .stroke(Stroke::new(LINE, style.line))
        .corner_radius(CornerRadius::same(style.radius))
        .inner_margin(space::XS)
}

/// One frame of the popover: the All row, the separator and the entries.
fn popup_body(
    ui: &mut Ui,
    style: &Style,
    words: Words,
    pick: &Pick,
    entries: &[Entry<'_>],
    all_value: Option<&str>,
    scroll_max: f32,
) -> Option<Pick> {
    let mut changed = None;
    let listed: Vec<u64> = entries.iter().map(|entry| entry.id).collect();
    popup_frame(style).show(ui, |ui| {
        ui.set_width(width::POPOVER);
        ui.spacing_mut().item_spacing.y = 0.0;
        let all_ticked = every_counted(pick, &listed);
        if row(ui, style, words.all_row, all_value, all_ticked) {
            changed = Some(pick.all_toggled(&listed));
        }
        ui.add_space(space::XS);
        separator(ui, style);
        ui.add_space(space::XS);
        if !entries.is_empty() {
            ScrollArea::vertical()
                .max_height(scroll_max)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for entry in entries {
                        let ticked = pick.holds(entry.id);
                        if row(ui, style, entry.name, entry.value, ticked) {
                            changed = Some(pick.toggled(entry.id, &listed));
                        }
                    }
                });
        }
    });
    changed
}

/// One row of the list: a tick box, a name and an optional value. Returns whether it was clicked.
pub(crate) fn row(
    ui: &mut Ui,
    style: &Style,
    name: &str,
    value: Option<&str>,
    ticked: bool,
) -> bool {
    row_inner(ui, style, name, value, ticked, true)
}

/// A row with a tick box and a name, or drawn muted and not clickable when `enabled` is false.
pub(crate) fn tick_row(
    ui: &mut Ui,
    style: &Style,
    name: &str,
    ticked: bool,
    enabled: bool,
) -> bool {
    row_inner(ui, style, name, None, ticked, enabled)
}

fn row_inner(
    ui: &mut Ui,
    style: &Style,
    name: &str,
    value: Option<&str>,
    ticked: bool,
    enabled: bool,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), sense);
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 0.0, style.row);
    }
    let middle = rect.center().y;
    let tick = Rect::from_min_size(
        pos2(rect.left() + TICK_LEFT, middle - TICK_SIZE / 2.0),
        vec2(TICK_SIZE, TICK_SIZE),
    );
    let outline = if ticked && enabled {
        style.accent
    } else {
        style.tick
    };
    ui.painter().rect(
        tick,
        CornerRadius::same(style.icon_radius),
        Color32::TRANSPARENT,
        Stroke::new(LINE, outline),
        StrokeKind::Inside,
    );
    if ticked {
        let points: Vec<Pos2> = TICK_POINTS
            .iter()
            .map(|&(dx, dy)| pos2(tick.center().x + dx, tick.center().y + dy))
            .collect();
        let stroke = if enabled { style.accent } else { style.tick };
        ui.painter()
            .add(Shape::line(points, Stroke::new(TICK_STROKE, stroke)));
    }
    let font = text::LABEL.font();
    let name_x = tick.right() + NAME_GAP;
    let value_galley = value.map(|value| {
        ui.painter()
            .layout_no_wrap(value.to_owned(), font.clone(), style.text)
    });
    let right_edge = rect.right() - VALUE_RIGHT;
    let value_width = value_galley.as_ref().map_or(0.0, |galley| galley.size().x);
    let name_limit = if value_galley.is_some() {
        right_edge - space::S - value_width - name_x
    } else {
        right_edge - name_x
    };
    let color = if enabled { style.text } else { style.mute };
    let rich = RichText::new(name).font(font.clone()).color(color);
    let name_galley = WidgetText::from(rich).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        name_limit.max(0.0),
        font,
    );
    let elided = name_galley.elided;
    let name_pos = pos2(name_x, middle - name_galley.size().y / 2.0);
    ui.painter().galley(name_pos, name_galley, color);
    if let Some(value_galley) = value_galley {
        let pos = pos2(
            right_edge - value_galley.size().x,
            middle - value_galley.size().y / 2.0,
        );
        ui.painter().galley(pos, value_galley, style.text);
    }
    let response = if elided {
        response.on_hover_text(name)
    } else {
        response
    };
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            enabled && ui.is_enabled(),
            ticked,
            name,
        )
    });
    enabled && response.clicked()
}

/// The one point line between the All row and the entries.
fn separator(ui: &mut Ui, style: &Style) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), RULE), Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(LINE, style.line),
    );
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use egui::Vec2;
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    const SALT: &str = "test";

    fn ids(values: &[u64]) -> BTreeSet<u64> {
        values.iter().copied().collect()
    }

    fn two_entries() -> Vec<Entry<'static>> {
        vec![
            Entry {
                id: 1,
                name: "Alice",
                value: Some("120M"),
            },
            Entry {
                id: 2,
                name: "Bob",
                value: Some("45M"),
            },
        ]
    }

    struct Shown {
        harness: Harness<'static>,
        pick: Rc<RefCell<Pick>>,
        events: Rc<RefCell<Vec<Pick>>>,
        popup: Rc<Cell<Rect>>,
    }

    fn shown(
        pick: Pick,
        entries: Vec<Entry<'static>>,
        all_value: Option<&'static str>,
        size: Vec2,
        top: f32,
    ) -> Shown {
        let style = Style::eve_dense();
        let state = Rc::new(RefCell::new(pick));
        let events = Rc::new(RefCell::new(Vec::new()));
        let popup = Rc::new(Cell::new(Rect::NOTHING));
        let state_out = Rc::clone(&state);
        let events_out = Rc::clone(&events);
        let popup_out = Rc::clone(&popup);
        let harness = Harness::builder().with_size(size).build_ui(move |ui| {
            style.apply(ui.ctx());
            if top > 0.0 {
                ui.add_space(top);
            }
            let id = filter_id(ui, SALT);
            let current = state_out.borrow().clone();
            if let Some(new) = character_filter(ui, &style, SALT, &current, &entries, all_value) {
                events_out.borrow_mut().push(new.clone());
                *state_out.borrow_mut() = new;
            }
            if let Some(rect) = ui.data(|data| data.get_temp::<Rect>(id.with(RECT))) {
                popup_out.set(rect);
            }
        });
        Shown {
            harness,
            pick: state,
            events,
            popup,
        }
    }

    fn open(shown: &mut Shown, chip_label: &str) {
        shown.harness.run_steps(2);
        shown.harness.get_by_label(chip_label).click();
        shown.harness.run_steps(2);
    }

    fn drawn_texts(harness: &Harness<'static>) -> Vec<String> {
        fn collect(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                Shape::Text(text) => out.push(text.galley.text().to_owned()),
                Shape::Noop
                | Shape::Circle(_)
                | Shape::Ellipse(_)
                | Shape::LineSegment { .. }
                | Shape::Path(_)
                | Shape::Rect(_)
                | Shape::Mesh(_)
                | Shape::QuadraticBezier(_)
                | Shape::CubicBezier(_)
                | Shape::Callback(_) => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    fn find_text(shape: &Shape, wanted: &str, out: &mut Vec<(bool, Rect, String)>) {
        match shape {
            Shape::Vec(shapes) => {
                for shape in shapes {
                    find_text(shape, wanted, out);
                }
            }
            Shape::Text(text) => {
                if text.galley.text() == wanted {
                    out.push((
                        text.galley.elided,
                        Rect::from_min_size(text.pos, text.galley.size()),
                        text.galley.rows[0].text(),
                    ));
                }
            }
            Shape::Noop
            | Shape::Circle(_)
            | Shape::Ellipse(_)
            | Shape::LineSegment { .. }
            | Shape::Path(_)
            | Shape::Rect(_)
            | Shape::Mesh(_)
            | Shape::QuadraticBezier(_)
            | Shape::CubicBezier(_)
            | Shape::Callback(_) => {}
        }
    }

    #[test]
    fn pick_holds_and_counts_only_its_ids_and_defaults_to_all() {
        assert_eq!(Pick::default(), Pick::All);
        let all = Pick::All;
        assert!(all.holds(7));
        assert!(all.holds(0));
        assert_eq!(all.count(&[7, 2, 5]), 3);
        assert_eq!(all.count(&[]), 0);

        let only = Pick::Only(ids(&[2, 5]));
        assert!(only.holds(2));
        assert!(only.holds(5));
        assert!(!only.holds(7));
        assert_eq!(only.count(&[7, 2, 5]), 2);
        assert_eq!(only.count(&[7]), 0);
    }

    #[test]
    fn pick_text_round_trips_and_unknown_text_is_all() {
        for pick in [
            Pick::All,
            Pick::Only(BTreeSet::new()),
            Pick::Only(ids(&[2, 11])),
        ] {
            assert_eq!(Pick::from_text(&pick.to_text()), pick);
        }
        assert_eq!(Pick::All.to_text(), "all");
        assert_eq!(Pick::Only(BTreeSet::new()).to_text(), "none");
        assert_eq!(Pick::Only(ids(&[2, 11])).to_text(), "2,11");
        assert_eq!(Pick::Only(ids(&[11, 2])).to_text(), "2,11");

        for rubbish in ["", "two", "2,x", "none,2", " 2", "2 ", "all,2"] {
            assert_eq!(Pick::from_text(rubbish), Pick::All, "{rubbish:?}");
        }
    }

    #[test]
    fn toggling_from_all_unticks_only_that_listed_id() {
        assert_eq!(Pick::All.toggled(2, &[1, 2, 3]), Pick::Only(ids(&[1, 3])));
    }

    #[test]
    fn ticking_the_last_missing_listed_id_becomes_all() {
        assert_eq!(Pick::Only(ids(&[1, 3])).toggled(2, &[1, 2, 3]), Pick::All);
        assert_eq!(Pick::Only(BTreeSet::new()).toggled(1, &[1]), Pick::All);
    }

    #[test]
    fn unticking_the_last_ticked_id_leaves_an_empty_only() {
        assert_eq!(
            Pick::Only(ids(&[2])).toggled(2, &[1, 2]),
            Pick::Only(BTreeSet::new())
        );
        assert_eq!(Pick::All.toggled(1, &[1]), Pick::Only(BTreeSet::new()));
    }

    #[test]
    fn ids_no_longer_listed_stay_in_only_and_are_not_counted() {
        let pick = Pick::Only(ids(&[2, 99]));
        assert_eq!(pick.count(&[1, 2]), 1);
        assert!(pick.holds(99));
        assert_eq!(pick.toggled(2, &[1, 2]), Pick::Only(ids(&[99])));
        assert_eq!(pick.toggled(1, &[1, 2]), Pick::All);
        let covered = Pick::Only(ids(&[1, 2, 99]));
        assert_eq!(covered.count(&[1, 2]), 2);
        assert_eq!(covered.all_toggled(&[1, 2]), Pick::Only(BTreeSet::new()));
    }

    #[test]
    fn all_toggled_clears_when_every_listed_id_is_ticked_and_ticks_all_otherwise() {
        assert_eq!(Pick::All.all_toggled(&[1, 2]), Pick::Only(BTreeSet::new()));
        assert_eq!(
            Pick::Only(ids(&[1, 2])).all_toggled(&[1, 2]),
            Pick::Only(BTreeSet::new())
        );
        assert_eq!(Pick::Only(ids(&[1])).all_toggled(&[1, 2]), Pick::All);
        assert_eq!(Pick::Only(BTreeSet::new()).all_toggled(&[1, 2]), Pick::All);
        assert_eq!(Pick::All.all_toggled(&[]), Pick::Only(BTreeSet::new()));
    }

    #[test]
    fn the_chip_reads_all_or_the_count_over_the_listed() {
        let mut all = shown(
            Pick::All,
            two_entries(),
            Some("1.2B"),
            vec2(400.0, 400.0),
            0.0,
        );
        all.harness.run_steps(2);
        assert_eq!(all.harness.query_all_by_label("Characters All").count(), 1);
        assert!(all.harness.query_by_label("All characters").is_none());

        let mut half = shown(
            Pick::Only(ids(&[1])),
            two_entries(),
            Some("1.2B"),
            vec2(400.0, 400.0),
            0.0,
        );
        half.harness.run_steps(2);
        assert_eq!(half.harness.query_all_by_label("Characters 1/2").count(), 1);

        let mut extra = shown(
            Pick::Only(ids(&[2, 99])),
            two_entries(),
            Some("1.2B"),
            vec2(400.0, 400.0),
            0.0,
        );
        extra.harness.run_steps(2);
        assert_eq!(
            extra.harness.query_all_by_label("Characters 1/2").count(),
            1
        );

        let mut none = shown(
            Pick::Only(BTreeSet::new()),
            two_entries(),
            Some("1.2B"),
            vec2(400.0, 400.0),
            0.0,
        );
        none.harness.run_steps(2);
        assert_eq!(none.harness.query_all_by_label("Characters 0/2").count(), 1);

        let mut empty = shown(
            Pick::Only(BTreeSet::new()),
            Vec::new(),
            Some("0"),
            vec2(400.0, 400.0),
            0.0,
        );
        empty.harness.run_steps(2);
        assert_eq!(
            empty.harness.query_all_by_label("Characters All").count(),
            1
        );
    }

    #[test]
    fn opening_shows_each_name_and_value_under_the_all_row() {
        let mut view = shown(
            Pick::All,
            two_entries(),
            Some("1.2B"),
            vec2(400.0, 400.0),
            0.0,
        );
        open(&mut view, "Characters All");
        let all = view
            .harness
            .get_by_role_and_label(Role::CheckBox, "All characters");
        let alice = view.harness.get_by_role_and_label(Role::CheckBox, "Alice");
        let bob = view.harness.get_by_role_and_label(Role::CheckBox, "Bob");
        assert_eq!(all.rect().height(), 28.0);
        assert_eq!(alice.rect().height(), 28.0);
        assert_eq!(bob.rect().height(), 28.0);
        assert_eq!(alice.rect().top() - all.rect().bottom(), 9.0);
        assert_eq!(bob.rect().top() - alice.rect().bottom(), 0.0);

        let texts = drawn_texts(&view.harness);
        for expected in ["All characters", "1.2B", "Alice", "120M", "Bob", "45M"] {
            assert!(
                texts.iter().any(|text| text == expected),
                "{expected} was not drawn"
            );
        }
    }

    #[test]
    fn clicking_a_row_changes_the_pick_and_keeps_the_list_open() {
        let mut view = shown(
            Pick::All,
            two_entries(),
            Some("1.2B"),
            vec2(400.0, 400.0),
            0.0,
        );
        open(&mut view, "Characters All");
        view.harness.get_by_label("Alice").click();
        view.harness.run_steps(2);
        assert_eq!(view.events.borrow().last(), Some(&Pick::Only(ids(&[2]))));
        assert_eq!(*view.pick.borrow(), Pick::Only(ids(&[2])));
        assert_eq!(view.harness.query_all_by_label("Characters 1/2").count(), 1);
        assert!(view.harness.query_by_label("Bob").is_some());

        view.harness
            .get_by_role_and_label(Role::CheckBox, "Bob")
            .click();
        view.harness.run_steps(2);
        assert_eq!(
            view.events.borrow().last(),
            Some(&Pick::Only(BTreeSet::new()))
        );
        assert_eq!(view.harness.query_all_by_label("Characters 0/2").count(), 1);
        assert!(view.harness.query_by_label("All characters").is_some());

        view.harness
            .get_by_role_and_label(Role::CheckBox, "All characters")
            .click();
        view.harness.run_steps(2);
        assert_eq!(view.events.borrow().last(), Some(&Pick::All));
        assert_eq!(view.harness.query_all_by_label("Characters All").count(), 1);
        assert!(view.harness.query_by_label("Alice").is_some());
    }

    #[test]
    fn escape_and_a_click_outside_close_the_list() {
        let mut view = shown(
            Pick::All,
            two_entries(),
            Some("1.2B"),
            vec2(400.0, 400.0),
            0.0,
        );
        open(&mut view, "Characters All");
        assert!(view.harness.query_by_label("All characters").is_some());
        view.harness.key_press(Key::Escape);
        view.harness.run_steps(2);
        assert!(view.harness.query_by_label("All characters").is_none());
        assert_eq!(view.harness.query_all_by_label("Characters All").count(), 1);

        open(&mut view, "Characters All");
        assert!(view.harness.query_by_label("All characters").is_some());
        let below = pos2(380.0, 380.0);
        for pressed in [true, false] {
            view.harness
                .input_mut()
                .events
                .push(egui::Event::PointerButton {
                    pos: below,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
        }
        view.harness.run_steps(2);
        assert!(view.harness.query_by_label("All characters").is_none());
    }

    #[test]
    fn the_popover_is_300_wide_plus_its_frame_and_rows_are_28_tall() {
        let mut view = shown(
            Pick::All,
            two_entries(),
            Some("1.2B"),
            vec2(400.0, 400.0),
            0.0,
        );
        open(&mut view, "Characters All");
        let popup = view.popup.get();
        let chip = view.harness.get_by_label("Characters All").rect();
        assert_eq!(popup.width(), 310.0);
        assert!((popup.top() - (chip.bottom() + 4.0)).abs() < 0.01);
        assert!((popup.left() - chip.left()).abs() < 0.01);
        for name in ["All characters", "Alice", "Bob"] {
            let node = view.harness.get_by_role_and_label(Role::CheckBox, name);
            assert_eq!(node.rect().height(), 28.0, "{name}");
            assert_eq!(node.rect().width(), 300.0, "{name}");
        }
    }

    const PILOTS: [&str; 20] = [
        "Pilot 01", "Pilot 02", "Pilot 03", "Pilot 04", "Pilot 05", "Pilot 06", "Pilot 07",
        "Pilot 08", "Pilot 09", "Pilot 10", "Pilot 11", "Pilot 12", "Pilot 13", "Pilot 14",
        "Pilot 15", "Pilot 16", "Pilot 17", "Pilot 18", "Pilot 19", "Pilot 20",
    ];

    fn twenty_entries() -> Vec<Entry<'static>> {
        PILOTS
            .iter()
            .enumerate()
            .map(|(index, &name)| Entry {
                id: u64::try_from(index).expect("a pilot index fits in u64") + 1,
                name,
                value: Some("15M"),
            })
            .collect()
    }

    #[test]
    fn twenty_entries_scroll_inside_the_popover_and_stay_in_a_720_tall_window() {
        let mut view = shown(
            Pick::All,
            twenty_entries(),
            Some("300M"),
            vec2(400.0, 720.0),
            0.0,
        );
        open(&mut view, "Characters All");
        let popup = view.popup.get();
        assert_eq!(popup.width(), 310.0);
        assert_eq!(popup.height(), 383.0);
        assert!(popup.top() >= 0.0);
        assert!(popup.bottom() <= 720.0);

        let first = view
            .harness
            .get_by_role_and_label(Role::CheckBox, "Pilot 01");
        let twelfth = view
            .harness
            .get_by_role_and_label(Role::CheckBox, "Pilot 12");
        assert!(popup.contains_rect(first.rect()));
        assert!(popup.contains_rect(twelfth.rect()));

        let before = view
            .harness
            .get_by_role_and_label(Role::CheckBox, "Pilot 20")
            .rect();
        assert!(before.top() > popup.bottom(), "Pilot 20 starts out of view");
        view.harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(popup.center()));
        view.harness
            .input_mut()
            .events
            .push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -400.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::default(),
            });
        view.harness.run_steps(3);
        let last = view
            .harness
            .get_by_role_and_label(Role::CheckBox, "Pilot 20");
        assert!(
            popup.contains_rect(last.rect()),
            "popup {popup:?} last {:?}",
            last.rect()
        );
        assert!(last.rect().top() < before.top(), "the list scrolled");
    }

    #[test]
    fn a_chip_near_the_bottom_keeps_its_popover_inside_a_720_tall_window() {
        let mut view = shown(
            Pick::All,
            twenty_entries(),
            Some("300M"),
            vec2(400.0, 720.0),
            600.0,
        );
        open(&mut view, "Characters All");
        let popup = view.popup.get();
        assert!(popup.top() >= 0.0, "{popup:?}");
        assert!(popup.bottom() <= 720.0, "{popup:?}");
    }

    #[test]
    fn a_long_name_is_cut_before_its_value_and_keeps_the_full_name_for_hover() {
        const LONG: &str = "A Very Long Character Name That Does Not Fit Beside The Balance";
        let entries = vec![Entry {
            id: 1,
            name: LONG,
            value: Some("120M"),
        }];
        let mut view = shown(Pick::All, entries, Some("1.2B"), vec2(400.0, 400.0), 0.0);
        open(&mut view, "Characters All");
        assert!(
            view.harness
                .query_by_role_and_label(Role::CheckBox, LONG)
                .is_some()
        );

        let mut found = Vec::new();
        for clipped in &view.harness.output().shapes {
            find_text(&clipped.shape, LONG, &mut found);
        }
        assert_eq!(found.len(), 1);
        let (elided, name_rect, row) = &found[0];
        assert!(*elided);
        assert!(row.ends_with('…'), "{row}");

        let mut values = Vec::new();
        for clipped in &view.harness.output().shapes {
            find_text(&clipped.shape, "120M", &mut values);
        }
        assert_eq!(values.len(), 1);
        assert!(name_rect.right() <= values[0].1.left());

        view.harness
            .get_by_role_and_label(Role::CheckBox, LONG)
            .hover();
        view.harness.run_steps(40);
        let texts = drawn_texts(&view.harness);
        let times = texts.iter().filter(|text| text.as_str() == LONG).count();
        assert!(times >= 2, "the full name is shown on hover, saw {texts:?}");
    }

    #[test]
    fn a_list_closes_when_the_filter_is_not_drawn_for_a_frame() {
        let style = Style::eve_dense();
        let drawn = Rc::new(Cell::new(true));
        let drawn_out = Rc::clone(&drawn);
        let mut harness = Harness::builder()
            .with_size(vec2(400.0, 400.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if drawn_out.get() {
                    drop(character_filter(
                        ui,
                        &style,
                        SALT,
                        &Pick::All,
                        &two_entries(),
                        Some("1.2B"),
                    ));
                }
            });
        harness.run_steps(2);
        harness.get_by_label("Characters All").click();
        harness.run_steps(2);
        assert!(harness.query_by_label("All characters").is_some());

        drawn.set(false);
        harness.run_steps(2);
        drawn.set(true);
        harness.run_steps(2);

        assert!(harness.query_by_label("All characters").is_none());
    }

    #[test]
    fn two_filters_with_different_salts_have_separate_open_state() {
        let style = Style::eve_dense();
        let mut harness = Harness::builder()
            .with_size(vec2(400.0, 400.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                drop(character_filter(
                    ui,
                    &style,
                    "first",
                    &Pick::All,
                    &two_entries(),
                    Some("1.2B"),
                ));
                drop(character_filter(
                    ui,
                    &style,
                    "second",
                    &Pick::All,
                    &two_entries(),
                    Some("1.2B"),
                ));
            });
        harness.run_steps(2);
        harness
            .query_all_by_label("Characters All")
            .next()
            .expect("a filter")
            .click();
        harness.run_steps(2);
        assert_eq!(harness.query_all_by_label("Characters All").count(), 2);
        assert_eq!(harness.query_all_by_label("All characters").count(), 1);
    }
}
