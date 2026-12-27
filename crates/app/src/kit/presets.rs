//! Presets and the preset chip.
//!
//! A Cargo or Budget chip offers a few named numbers plus a one-off number the player types. The
//! chip shows the number in force and opens a small popup to pick another one.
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
    Align, Area, CornerRadius, Frame, Id, Key, Layout, Order, Rect, Response, RichText, Sense,
    Stroke, TextEdit, Ui, UiBuilder, WidgetInfo, WidgetType, pos2, vec2,
};
use mop_core::money::Money;

use crate::kit::controls::{ChipState, chip};
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::theme::{Style, height, space, text, width};

/// Ten-thousandths of ISK in one whole ISK.
const TEN_THOUSANDTHS_PER_ISK: i64 = 10_000;
/// The smallest preset value: one whole m³ or one whole ISK.
const MIN_VALUE: i64 = 1;
/// The largest preset value: 10^14 whole m³ or ISK, past any hold or budget in the game.
const MAX_VALUE: i64 = 100_000_000_000_000;
/// The width of the one-off number's field in the popup, in points.
const OTHER_FIELD: f32 = 120.0;
/// The width of the bar down the left of the chosen row, in points.
const CHOSEN_BAR: f32 = 2.0;
/// The word a row of the default preset adds after its value.
const DEFAULT_WORD: &str = "Default";
/// The word for no budget when an ISK preset set is set to zero.
const NONE_WORD: &str = "None";
/// The link that stores the one-off number as a preset.
const SAVE_LINK: &str = "Save as preset";
/// The link that opens the presets list.
const EDIT_LINK: &str = "Edit presets";
/// The egui data key, under the chip's id, that says whether the popup is open.
const OPEN: &str = "presets-open";
/// The egui data key, under the chip's id, of the popup's last drawn rectangle.
const RECT: &str = "presets-rect";
/// The egui data key, under the chip's id, of the one-off number's text.
const OTHER: &str = "presets-other";

/// What a preset counts: whole m³ of hold, or whole ISK of budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// A hold in whole m³.
    Volume,
    /// A budget in whole ISK.
    Isk,
}

impl Unit {
    /// The unit's own text, as the popup writes it beside the one-off number.
    fn mark(self) -> &'static str {
        match self {
            Self::Volume => "m³",
            Self::Isk => "ISK",
        }
    }
}

/// One named number: what the player calls it and the whole m³ or ISK it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    /// The name the player gave it, such as `BR` or `Full hold`.
    pub name: String,
    /// Its value, in whole m³ or whole ISK.
    pub value: i64,
}

/// Which number a preset set is on: one of its presets, or a one-off the player typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The preset at this index of the list.
    Preset(usize),
    /// A number the player typed, in whole m³ or whole ISK.
    Other(i64),
}

/// The named numbers of one chip, the default it falls back to and the number in force now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presets {
    /// What the numbers count: whole m³ or whole ISK.
    pub unit: Unit,
    /// The named numbers, in the order the popup draws them.
    pub list: Vec<Preset>,
    /// The index of the preset the chip falls back to, and uses at first.
    pub default: usize,
    /// The number in force.
    pub chosen: Choice,
}

impl Presets {
    /// The number in force, or `None` when a chosen index names no preset.
    pub fn value(&self) -> Option<i64> {
        match self.chosen {
            Choice::Preset(index) => self.list.get(index).map(|preset| preset.value),
            Choice::Other(value) => Some(value),
        }
    }

    /// `value` written as this set's unit writes it: grouped m³, short ISK, or `None` for a
    /// budget of zero.
    ///
    /// A volume groups its digits with the separators' mark and gains ` m³`: `62,500 m³`. An ISK
    /// value is written short by the app's number formats: `500M`; zero is `None`. `value` is a
    /// whole number from 0 to 10^14, as every preset value is.
    pub fn text(&self, value: i64, sep: Separators) -> String {
        match self.unit {
            Unit::Volume => format!("{} m³", grouped(value, sep.group())),
            Unit::Isk => {
                if value == 0 {
                    return NONE_WORD.to_owned();
                }
                // The top of the range needs 18 digits of ten-thousandths, so this cannot
                // overflow; a value above it keeps the top of `i64` and still writes as a number.
                let ten_thousandths = value
                    .checked_mul(TEN_THOUSANDTHS_PER_ISK)
                    .unwrap_or(i64::MAX);
                fmt::short(Money::from_ten_thousandths(ten_thousandths), sep)
            }
        }
    }

    /// Appends a preset, and gives its index so the caller can choose it.
    pub fn add(&mut self, name: &str, value: i64) -> usize {
        let index = self.list.len();
        self.list.push(Preset {
            name: name.to_owned(),
            value,
        });
        index
    }

    /// Removes the preset at `index`, and reports whether the list changed.
    ///
    /// The last preset cannot be removed, nor can an index the list does not hold. Removing the
    /// default preset makes the first one the default. Removing the chosen preset chooses the
    /// default; otherwise a later chosen preset moves down one place with the presets above it.
    pub fn remove(&mut self, index: usize) -> bool {
        if self.list.len() <= 1 || index >= self.list.len() {
            return false;
        }
        self.list.remove(index);
        self.default = match self.default.cmp(&index) {
            std::cmp::Ordering::Less => self.default,
            std::cmp::Ordering::Equal => 0,
            // Greater than `index`, so at least one and the count cannot go below zero.
            std::cmp::Ordering::Greater => self.default.saturating_sub(1),
        };
        self.chosen = match self.chosen {
            Choice::Preset(chosen) if chosen == index => Choice::Preset(self.default),
            // Greater than `index`, so at least one and the count cannot go below zero.
            Choice::Preset(chosen) if chosen > index => Choice::Preset(chosen.saturating_sub(1)),
            Choice::Preset(chosen) => Choice::Preset(chosen),
            Choice::Other(value) => Choice::Other(value),
        };
        true
    }

    /// Makes the preset at `index` the default, ignoring an index the list does not hold.
    pub fn set_default(&mut self, index: usize) {
        if index < self.list.len() {
            self.default = index;
        }
    }
}

/// What the player did in the preset popup this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetEvent {
    /// Nothing happened, or the popup was only opened or closed.
    None,
    /// The number in force changed.
    Changed,
    /// The player asked for the presets list.
    EditPresets,
}

/// Draws the preset chip: its label and the number in force, opening a popup of presets and a
/// one-off number. Returns what the player did.
pub fn preset_chip(ui: &mut Ui, style: &Style, label: &str, presets: &mut Presets) -> PresetEvent {
    preset_chip_showing(ui, style, label, presets, None)
}

/// The preset chip showing `exact` as its value: an amount with a fraction, which no whole preset
/// can stand for. Its popup marks no preset until the player picks one.
pub fn preset_chip_showing(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    presets: &mut Presets,
    exact: Option<&str>,
) -> PresetEvent {
    // The chip's own id: read before drawing, so its popup's state is known while it draws.
    let id = ui.next_auto_id();
    let sep = numbers::style(ui.ctx()).separators;
    let value = match exact {
        Some(exact) => exact.to_owned(),
        None => presets
            .value()
            .map_or_else(String::new, |value| presets.text(value, sep)),
    };
    let mut open = ui
        .data(|data| data.get_temp::<bool>(id.with(OPEN)))
        .unwrap_or(false);
    let state = if open {
        ChipState::Open
    } else {
        ChipState::Plain
    };
    let anchor = chip(ui, style, label, &value, state);
    if anchor.clicked() {
        open = !open;
        ui.data_mut(|data| data.insert_temp(id.with(OPEN), open));
        if open {
            let typed = match presets.chosen {
                Choice::Other(value) if value >= MIN_VALUE => grouped(value, sep.group()),
                Choice::Other(_) | Choice::Preset(_) => String::new(),
            };
            ui.data_mut(|data| data.insert_temp(id.with(OTHER), typed));
        }
    }
    if !open {
        return PresetEvent::None;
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
        ui.data_mut(|data| data.insert_temp(id.with(OPEN), false));
        return PresetEvent::None;
    }
    let mut typed = ui
        .data(|data| data.get_temp::<String>(id.with(OTHER)))
        .unwrap_or_default();
    let shown = Area::new(id.with("presets-popup"))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.rect.left(), anchor.rect.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            popup_body(ui, style, presets, sep, id, &mut typed)
        });
    let (event, close) = shown.inner;
    ui.data_mut(|data| {
        data.insert_temp(id.with(RECT), shown.response.rect);
        data.insert_temp(id.with(OTHER), typed);
        if close {
            data.insert_temp(id.with(OPEN), false);
        }
    });
    event
}

/// One frame of the popup: the presets, the one-off row and the two links. Returns the event and
/// whether the popup should close.
fn popup_body(
    ui: &mut Ui,
    style: &Style,
    presets: &mut Presets,
    sep: Separators,
    id: Id,
    typed: &mut String,
) -> (PresetEvent, bool) {
    let mut event = PresetEvent::None;
    let mut close = false;
    popup_frame(style).show(ui, |ui| {
        ui.set_width(width::POPOVER);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut clicked = None;
        let none = presets.chosen == Choice::Other(0);
        if presets.unit == Unit::Isk && none_row(ui, style, none) {
            presets.chosen = Choice::Other(0);
            event = PresetEvent::Changed;
            close = true;
        }
        for (index, preset) in presets.list.iter().enumerate() {
            let value = presets.text(preset.value, sep);
            let chosen = presets.chosen == Choice::Preset(index);
            let default = index == presets.default;
            if preset_row(ui, style, preset, &value, chosen, default) {
                clicked = Some(index);
            }
        }
        if let Some(index) = clicked {
            presets.chosen = Choice::Preset(index);
            event = PresetEvent::Changed;
            close = true;
        }
        if other_row(ui, style, presets.unit, typed, id)
            && let Some(value) = parse_value(typed, sep.group())
        {
            presets.chosen = Choice::Other(value);
            event = PresetEvent::Changed;
        }
        let other = match presets.chosen {
            Choice::Other(value) if value >= MIN_VALUE => Some(value),
            Choice::Other(_) | Choice::Preset(_) => None,
        };
        let (save, edit) = links_row(ui, style, other.is_some());
        if save && let Some(value) = other {
            let index = presets.add(&presets.text(value, sep), value);
            presets.chosen = Choice::Preset(index);
            event = PresetEvent::Changed;
            close = true;
        }
        if edit {
            event = PresetEvent::EditPresets;
            close = true;
        }
    });
    (event, close)
}

/// The popup's frame: the panel fill, a one point outline and the popup radius.
fn popup_frame(style: &Style) -> Frame {
    Frame::new()
        .fill(style.panel)
        .stroke(Stroke::new(1.0, style.line))
        .corner_radius(CornerRadius::same(style.radius))
        .inner_margin(space::XS)
}

/// The row that clears a budget: its word on the left, filled and barred when chosen. Returns
/// whether it was clicked.
fn none_row(ui: &mut Ui, style: &Style, chosen: bool) -> bool {
    let font = text::LABEL.font();
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::click());
    if chosen {
        ui.painter().rect_filled(rect, 0.0, style.sel);
        let bar = Rect::from_min_size(rect.min, vec2(CHOSEN_BAR, rect.height()));
        ui.painter().rect_filled(bar, 0.0, style.accent);
    }
    let middle = rect.center().y;
    let galley = super::text_galley(ui, NONE_WORD, style.text, font, false);
    let pos = pos2(rect.left() + space::S, middle - galley.size().y / 2.0);
    part(ui, response.id, "none", pos, galley.size(), NONE_WORD);
    ui.painter().galley(pos, galley, style.text);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), NONE_WORD));
    response.clicked()
}

/// One preset row: its name on the left and its value on the right, marked as the default and
/// filled when chosen. Returns whether it was clicked.
fn preset_row(
    ui: &mut Ui,
    style: &Style,
    preset: &Preset,
    value: &str,
    chosen: bool,
    default: bool,
) -> bool {
    let font = text::LABEL.font();
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::click());
    if chosen {
        ui.painter().rect_filled(rect, 0.0, style.sel);
        let bar = Rect::from_min_size(rect.min, vec2(CHOSEN_BAR, rect.height()));
        ui.painter().rect_filled(bar, 0.0, style.accent);
    }
    let middle = rect.center().y;
    let name = super::text_galley(ui, &preset.name, style.text, font.clone(), false);
    let name_pos = pos2(rect.left() + space::S, middle - name.size().y / 2.0);
    part(ui, response.id, "name", name_pos, name.size(), &preset.name);
    ui.painter().galley(name_pos, name, style.text);
    let value_galley = super::text_galley(ui, value, style.text, font.clone(), false);
    let mut right = rect.right() - space::S;
    if default {
        let word = super::text_galley(ui, DEFAULT_WORD, style.mute, font, false);
        right -= word.size().x;
        let word_pos = pos2(right, middle - word.size().y / 2.0);
        part(
            ui,
            response.id,
            "default",
            word_pos,
            word.size(),
            DEFAULT_WORD,
        );
        ui.painter().galley(word_pos, word, style.mute);
        right -= space::XS;
    }
    let value_pos = pos2(
        right - value_galley.size().x,
        middle - value_galley.size().y / 2.0,
    );
    part(
        ui,
        response.id,
        "value",
        value_pos,
        value_galley.size(),
        value,
    );
    ui.painter().galley(value_pos, value_galley, style.text);
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            ui.is_enabled(),
            format!("{} {value}", preset.name),
        )
    });
    response.clicked()
}

/// Registers one hover-only part of a row so it stays readable on its own; the row takes the click.
fn part(ui: &Ui, row: Id, salt: &str, pos: egui::Pos2, size: egui::Vec2, label: &str) {
    let rect = Rect::from_min_size(pos, size);
    ui.interact(rect, row.with(salt), Sense::hover())
        .widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), label));
}

/// The one-off row: the word `Other`, a field for a number and the unit. Returns whether Enter
/// asked for the typed number.
fn other_row(ui: &mut Ui, style: &Style, unit: Unit, typed: &mut String, id: Id) -> bool {
    let font = text::LABEL.font();
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::S, rect.top()),
        pos2(rect.right() - space::S, rect.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::right_to_left(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::XS;
    row.label(
        RichText::new(unit.mark())
            .font(font.clone())
            .color(style.mute),
    );
    let field = row.add(
        TextEdit::singleline(typed)
            .id(id.with("presets-other-field"))
            .font(font.clone())
            .desired_width(OTHER_FIELD)
            .horizontal_align(Align::Max),
    );
    let caption = row.label(RichText::new("Other").font(font).color(style.mute));
    let field = field.labelled_by(caption.id);
    field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))
}

/// The bottom row of the popup: `Save as preset` on the left while a one-off number is in force,
/// `Edit presets` on the right. Returns whether each was clicked.
fn links_row(ui: &mut Ui, style: &Style, save: bool) -> (bool, bool) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::S;
    let saved = save && link(&mut row, style, SAVE_LINK).clicked();
    let mut edited = false;
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        edited = link(ui, style, EDIT_LINK).clicked();
    });
    (saved, edited)
}

/// One underlined amber link in the popup, as the card title rows draw them.
fn link(ui: &mut Ui, style: &Style, text: &str) -> Response {
    let response = ui.add(
        egui::Label::new(
            RichText::new(text)
                .size(13.0)
                .color(style.accent)
                .underline(),
        )
        .sense(Sense::click()),
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Link, ui.is_enabled(), text));
    response
}

/// The typed text as a preset value, when it reads as a whole number in range; the separators'
/// group mark is allowed and skipped.
fn parse_value(typed: &str, group: char) -> Option<i64> {
    let digits: String = typed.trim().chars().filter(|&c| c != group).collect();
    let value = digits.parse::<i64>().ok()?;
    (MIN_VALUE..=MAX_VALUE).contains(&value).then_some(value)
}

/// Puts `group` between every three digits of `value`, counted from the right, keeping its sign.
fn grouped(value: i64, group: char) -> String {
    let digits = value.unsigned_abs().to_string();
    let len = digits.len();
    // The longest i64 has 19 digits, six commas and a sign.
    let mut out = String::with_capacity(26);
    if value < 0 {
        out.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0
            && len
                .checked_sub(index)
                .is_some_and(|left| left.is_multiple_of(3))
        {
            out.push(group);
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use egui::Key;
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    use super::Separators::{CommaDot, DotComma};
    use super::*;

    /// The cargo hold's three presets, with the middle one in force.
    fn volume() -> Presets {
        Presets {
            unit: Unit::Volume,
            list: vec![
                Preset {
                    name: "BR".to_owned(),
                    value: 12_500,
                },
                Preset {
                    name: "DST".to_owned(),
                    value: 62_500,
                },
                Preset {
                    name: "JF".to_owned(),
                    value: 360_000,
                },
            ],
            default: 1,
            chosen: Choice::Preset(1),
        }
    }

    fn isk() -> Presets {
        Presets {
            unit: Unit::Isk,
            list: vec![Preset {
                name: "500M".to_owned(),
                value: 500_000_000,
            }],
            default: 0,
            chosen: Choice::Other(500_000_000),
        }
    }

    /// A drawn preset chip with the stream of events it returned.
    struct Chip {
        harness: Harness<'static>,
        state: Rc<RefCell<Presets>>,
        events: Rc<RefCell<Vec<PresetEvent>>>,
    }

    fn chip_harness(presets: Presets) -> Chip {
        let style = Style::eve_dense();
        let state = Rc::new(RefCell::new(presets));
        let events = Rc::new(RefCell::new(Vec::new()));
        let state_out = Rc::clone(&state);
        let events_out = Rc::clone(&events);
        let harness = Harness::builder()
            .with_size(vec2(400.0, 400.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                let mut presets = state_out.borrow_mut();
                let event = preset_chip(ui, &style, "Cargo", &mut presets);
                if event != PresetEvent::None {
                    events_out.borrow_mut().push(event);
                }
            });
        Chip {
            harness,
            state,
            events,
        }
    }

    fn other_field<'h>(harness: &'h Harness<'static>) -> egui_kittest::Node<'h> {
        harness
            .query_all_by_label("Other")
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .expect("the one-off field is captioned Other")
    }

    #[test]
    fn the_chosen_number_is_the_value_and_the_text_follows_the_unit() {
        let mut presets = volume();
        presets.chosen = Choice::Preset(1);
        assert_eq!(presets.value(), Some(62_500));
        presets.chosen = Choice::Other(80_000);
        assert_eq!(presets.value(), Some(80_000));
        presets.chosen = Choice::Preset(7);
        assert_eq!(presets.value(), None);
        assert_eq!(presets.text(62_500, CommaDot), "62,500 m³");
        assert_eq!(presets.text(62_500, DotComma), "62.500 m³");
        let isk = isk();
        assert_eq!(isk.text(500_000_000, CommaDot), "500M");
        assert_eq!(isk.value(), Some(500_000_000));
    }

    #[test]
    fn zero_budget_shows_none_and_the_menu_offers_it() {
        let mut presets = isk();
        presets.chosen = Choice::Other(0);
        assert_eq!(presets.value(), Some(0));
        assert_eq!(presets.text(0, CommaDot), "None");
        let mut shown = chip_harness(presets);
        shown.harness.run_steps(2);
        assert_eq!(shown.harness.query_all_by_label("Cargo None").count(), 1);
        shown.harness.get_by_label("Cargo None").click();
        shown.harness.run_steps(2);
        assert_eq!(
            shown
                .harness
                .query_all_by_label("None")
                .filter(|node| node.accesskit_node().role() == Role::Button)
                .count(),
            1
        );
        assert!(shown.harness.query_by_label("500M 500M").is_some());

        let mut chosen = isk();
        chosen.chosen = Choice::Preset(0);
        let mut chip = chip_harness(chosen);
        chip.harness.run_steps(2);
        chip.harness.get_by_label("Cargo 500M").click();
        chip.harness.run_steps(2);
        chip.harness
            .query_all_by_label("None")
            .find(|node| node.accesskit_node().role() == Role::Button)
            .expect("the None row")
            .click();
        chip.harness.run_steps(2);
        assert_eq!(chip.state.borrow().chosen, Choice::Other(0));
        assert_eq!(chip.events.borrow().as_slice(), [PresetEvent::Changed]);
        assert_eq!(chip.harness.query_all_by_label("Cargo None").count(), 1);
    }

    #[test]
    fn removing_a_preset_moves_the_default_and_the_choice_down() {
        let mut presets = volume();
        assert!(presets.remove(1));
        let names: Vec<&str> = presets
            .list
            .iter()
            .map(|preset| preset.name.as_str())
            .collect();
        assert_eq!(names, ["BR", "JF"]);
        assert_eq!(presets.default, 0);
        assert_eq!(presets.chosen, Choice::Preset(0));
        assert_eq!(presets.value(), Some(12_500));
    }

    #[test]
    fn the_last_preset_stays_and_a_bad_index_is_ignored() {
        let mut presets = volume();
        assert!(!presets.remove(9));
        assert_eq!(presets.list.len(), 3);
        presets.list.truncate(1);
        presets.default = 0;
        presets.chosen = Choice::Preset(0);
        assert!(!presets.remove(0));
        assert_eq!(presets.list.len(), 1);
    }

    #[test]
    fn a_later_default_moves_down_when_an_earlier_preset_goes() {
        let mut presets = volume();
        presets.set_default(2);
        presets.set_default(9);
        assert_eq!(presets.default, 2);
        presets.chosen = Choice::Preset(2);
        assert!(presets.remove(0));
        assert_eq!(presets.default, 1);
        assert_eq!(presets.chosen, Choice::Preset(1));
        assert_eq!(presets.value(), Some(360_000));
    }

    #[test]
    fn a_one_off_number_survives_a_removal_and_a_preset_is_appended() {
        let mut presets = volume();
        presets.chosen = Choice::Other(80_000);
        assert!(presets.remove(0));
        assert_eq!(presets.chosen, Choice::Other(80_000));
        let index = presets.add("80,000 m³", 80_000);
        assert_eq!(index, 2);
        assert_eq!(presets.list[index].name, "80,000 m³");
    }

    #[test]
    fn the_chip_shows_the_chosen_value_and_picking_a_row_changes_it() {
        let mut chip = chip_harness(volume());
        chip.harness.run_steps(2);
        assert_eq!(
            chip.harness.query_all_by_label("Cargo 62,500 m³").count(),
            1
        );

        chip.harness.get_by_label("Cargo 62,500 m³").click();
        chip.harness.run_steps(2);
        for row in ["BR", "DST", "JF", "Edit presets"] {
            assert_eq!(chip.harness.query_all_by_label(row).count(), 1, "{row}");
        }
        assert!(chip.harness.query_all_by_label("Other").count() >= 1);

        chip.harness.get_by_label("JF").click();
        chip.harness.run_steps(2);
        assert_eq!(chip.events.borrow().as_slice(), [PresetEvent::Changed]);
        assert_eq!(chip.state.borrow().chosen, Choice::Preset(2));
        assert!(chip.harness.query_by_label("Edit presets").is_none());
        assert_eq!(
            chip.harness.query_all_by_label("Cargo 360,000 m³").count(),
            1
        );
    }

    #[test]
    fn a_typed_number_enters_and_then_saves_as_a_preset() {
        let mut chip = chip_harness(volume());
        chip.harness.run_steps(2);
        chip.harness.get_by_label("Cargo 62,500 m³").click();
        chip.harness.run_steps(2);

        let field = other_field(&chip.harness);
        field.click();
        chip.harness.run_steps(2);
        other_field(&chip.harness).type_text("80,000");
        chip.harness.run_steps(2);
        assert_eq!(chip.events.borrow().len(), 0);

        chip.harness.key_press(Key::Enter);
        chip.harness.run_steps(2);
        assert_eq!(chip.events.borrow().as_slice(), [PresetEvent::Changed]);
        assert_eq!(chip.state.borrow().chosen, Choice::Other(80_000));
        assert_eq!(chip.state.borrow().value(), Some(80_000));

        chip.harness.get_by_label("Save as preset").click();
        chip.harness.run_steps(2);
        let presets = chip.state.borrow();
        assert_eq!(presets.chosen, Choice::Preset(3));
        assert_eq!(
            presets.list.last().map(|preset| preset.name.as_str()),
            Some("80,000 m³")
        );
        assert!(chip.harness.query_by_label("Save as preset").is_none());
    }

    #[test]
    fn edit_presets_closes_the_popup_and_asks_for_the_list() {
        let mut chip = chip_harness(volume());
        chip.harness.run_steps(2);
        chip.harness.get_by_label("Cargo 62,500 m³").click();
        chip.harness.run_steps(2);
        chip.harness.get_by_label("Edit presets").click();
        chip.harness.run_steps(2);
        assert_eq!(chip.events.borrow().as_slice(), [PresetEvent::EditPresets]);
        assert!(chip.harness.query_by_label("Edit presets").is_none());
    }

    #[test]
    fn escape_and_a_click_outside_close_the_popup() {
        let mut chip = chip_harness(volume());
        chip.harness.run_steps(2);
        chip.harness.get_by_label("Cargo 62,500 m³").click();
        chip.harness.run_steps(2);
        assert!(chip.harness.query_by_label("Edit presets").is_some());
        chip.harness.key_press(Key::Escape);
        chip.harness.run_steps(2);
        assert!(chip.harness.query_by_label("Edit presets").is_none());
        assert_eq!(chip.state.borrow().chosen, Choice::Preset(1));

        chip.harness.get_by_label("Cargo 62,500 m³").click();
        chip.harness.run_steps(2);
        assert!(chip.harness.query_by_label("Edit presets").is_some());
        let below = pos2(200.0, 380.0);
        for pressed in [true, false] {
            chip.harness
                .input_mut()
                .events
                .push(egui::Event::PointerButton {
                    pos: below,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
        }
        chip.harness.run_steps(2);
        assert!(chip.harness.query_by_label("Edit presets").is_none());
        assert_eq!(chip.state.borrow().chosen, Choice::Preset(1));
    }
}
