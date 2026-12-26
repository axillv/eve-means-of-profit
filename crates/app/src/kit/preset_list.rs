//! The presets list for Settings.
//!
//! One card holds every preset of a Cargo or Budget chip: its name, its value, the unit and the
//! mark of the default, with a button to add a preset and one to remove each of them.

use egui::{
    Align, CursorIcon, Id, Layout, Rect, Response, RichText, Sense, Stroke, Ui, UiBuilder,
    WidgetInfo, WidgetType, pos2, vec2,
};
use egui_phosphor::regular::X;

use super::cards::table_card;
use super::controls::{text_input, unit};
use super::fmt::{self, Separators};
use super::marks::icon_button;
use super::numbers;
use super::presets::{Preset, Presets, Unit};
use super::{ButtonKind, add_small_button};
use crate::theme::{Style, height, space, text};

/// The width of a preset's name field, in points.
const NAME_FIELD: f32 = 200.0;
/// The width of a preset's value field, in points.
const VALUE_FIELD: f32 = 140.0;
/// The side of the default radio's circle, in points.
const RADIO_SIDE: f32 = 14.0;
/// The radius of the dot inside the default radio, in points.
const RADIO_DOT: f32 = 4.0;
/// The place the word `Default` keeps on every row, in points, so the radios line up.
const DEFAULT_SLOT: f32 = 52.0;
/// The name a preset added from the button starts with.
const NEW_NAME: &str = "New";
/// The word of the button that adds a preset.
const ADD_WORD: &str = "+ Preset";
/// The word beside the radio of the default preset.
const DEFAULT_WORD: &str = "Default";
/// The smallest preset value: one whole m³ or one whole ISK.
const MIN_VALUE: i64 = 1;
/// The largest preset value: 10^14 whole m³ or ISK, past any hold or budget in the game.
const MAX_VALUE: i64 = 100_000_000_000_000;

/// Draws the presets list of one chip as a card: `title` on the left, the add button on the right
/// and one row per preset under them. Returns true when a name, value, default, add or remove
/// changed `presets`, so the page saves it.
pub fn preset_list(ui: &mut Ui, style: &Style, title: &str, presets: &mut Presets) -> bool {
    let sep = numbers::style(ui.ctx()).separators;
    let mut add = false;
    let mut changed = table_card(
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
            add = add_small_button(ui, style, ADD_WORD, ButtonKind::Plain).clicked();
        },
        |ui| {
            let mut changed = false;
            let mut make_default = None;
            let mut remove = None;
            let info = RowInfo {
                style,
                unit: presets.unit,
                sep,
            };
            let default_index = presets.default;
            let only = presets.list.len() == 1;
            for (index, preset) in presets.list.iter_mut().enumerate() {
                let id = ui.make_persistent_id(("preset_list", title)).with(index);
                let default = index == default_index;
                let row = ui
                    .push_id(id, |ui| {
                        preset_row(ui, info, id, preset, default, only, index > 0)
                    })
                    .inner;
                match row {
                    RowChange::None => {}
                    RowChange::Name | RowChange::Value => changed = true,
                    RowChange::Default => {
                        make_default = Some(index);
                        changed = true;
                    }
                    RowChange::Remove => {
                        remove = Some(index);
                        changed = true;
                    }
                }
            }
            if let Some(index) = make_default {
                presets.set_default(index);
            }
            if let Some(index) = remove {
                changed &= presets.remove(index);
            }
            changed
        },
    );
    if add {
        let value = presets.list.last().map_or(0, |preset| preset.value);
        presets.add(NEW_NAME, value);
        changed = true;
    }
    changed
}

/// What one row needs to know about its list: the colours, the unit and the separators.
#[derive(Clone, Copy)]
struct RowInfo<'a> {
    /// The colours and sizes the list draws with.
    style: &'a Style,
    /// What the presets count: whole m³ or whole ISK.
    unit: Unit,
    /// The digits' separators.
    sep: Separators,
}

/// What the player did in one preset's row this frame.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum RowChange {
    /// Nothing happened.
    #[default]
    None,
    /// The name was left with a new, non-empty text.
    Name,
    /// The value text was left with a new value.
    Value,
    /// The radio was clicked on a row that is not the default.
    Default,
    /// The remove button was clicked.
    Remove,
}

/// Draws one preset row, 36 points tall with its bottom line inside: its name and value fields,
/// the unit, the default radio and the remove button. Returns what the player did.
fn preset_row(
    ui: &mut Ui,
    info: RowInfo<'_>,
    id: Id,
    preset: &mut Preset,
    default: bool,
    only: bool,
    line: bool,
) -> RowChange {
    let style = info.style;
    let mut change = RowChange::None;
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::FORM_ROW), Sense::hover());
    if line {
        ui.painter().hline(
            rect.left()..=rect.right(),
            rect.top() - 0.5,
            Stroke::new(1.0, style.row),
        );
    }
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::L, rect.top()),
        pos2(rect.right() - space::L, rect.bottom() - 1.0),
    );
    let unit_text = unit_mark(info.unit);
    let unit_width = super::text_galley(ui, unit_text, style.mute, text::BODY.font(), false)
        .size()
        .x;
    let right_width = height::COMPACT + space::M + DEFAULT_SLOT + space::XS + RADIO_SIDE;
    let fixed = unit_width + 4.0 * space::M + right_width;
    let fields = (inner.width() - fixed).max(0.0);
    let (name_width, value_width) = if fields >= NAME_FIELD + VALUE_FIELD {
        (NAME_FIELD, VALUE_FIELD)
    } else {
        let name = (fields * NAME_FIELD / (NAME_FIELD + VALUE_FIELD)).floor();
        (name, (fields - name).max(0.0))
    };
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;

    // The name keeps the text being typed while it has focus and reads it on Enter or when the
    // field is left. An empty name is refused and the saved one comes back.
    let mut typed_name = row
        .data(|data| data.get_temp::<String>(id.with("name")))
        .unwrap_or_else(|| preset.name.clone());
    let name = text_input(
        &mut row,
        style,
        &mut typed_name,
        "Name",
        name_width,
        Align::Min,
    );
    if name.lost_focus() && !typed_name.trim().is_empty() && typed_name != preset.name {
        preset.name = typed_name.clone();
        change = RowChange::Name;
    }
    if name.has_focus() {
        row.data_mut(|data| data.insert_temp(id.with("name"), typed_name));
    } else {
        row.data_mut(|data| data.remove::<String>(id.with("name")));
    }
    row.add_space(space::M);

    // The value field keeps the text being typed in temp memory while it has focus, the way the
    // buy list's price cell does, and reads it back on Enter or when it loses focus.
    let mut typed_value = row
        .data(|data| data.get_temp::<String>(id.with("value")))
        .unwrap_or_else(|| fmt::field(&preset.value.to_string(), info.sep));
    let value = text_input(
        &mut row,
        style,
        &mut typed_value,
        "Value",
        value_width,
        Align::Max,
    );
    if value.lost_focus()
        && let Some(new) = parse_value(&typed_value, info.sep)
        && new != preset.value
    {
        preset.value = new;
        change = RowChange::Value;
    }
    if value.has_focus() {
        row.data_mut(|data| data.insert_temp(id.with("value"), typed_value));
    } else {
        row.data_mut(|data| data.remove::<String>(id.with("value")));
    }
    row.add_space(space::M);

    unit(&mut row, style, unit_text);
    row.add_space(space::M);

    let right = row
        .with_layout(Layout::right_to_left(Align::Center), |ui| {
            right_controls(ui, style, &preset.name, default, only)
        })
        .inner;
    if right != RowChange::None {
        change = right;
    }
    change
}

/// Draws the right end of a preset row: the remove button, then the default word and radio.
fn right_controls(ui: &mut Ui, style: &Style, name: &str, default: bool, only: bool) -> RowChange {
    let font = text::BODY.font();
    let mut change = RowChange::None;
    ui.spacing_mut().item_spacing.x = 0.0;
    let remove_name = format!("Remove {name}");
    let remove = ui
        .add_enabled_ui(!only, |ui| icon_button(ui, style, X, &remove_name))
        .inner;
    if remove.clicked() {
        change = RowChange::Remove;
    }
    ui.add_space(space::M);
    ui.allocate_ui_with_layout(
        vec2(DEFAULT_SLOT, height::COMPACT),
        Layout::left_to_right(Align::Center),
        |ui| {
            if default {
                ui.label(RichText::new(DEFAULT_WORD).font(font).color(style.mute));
            }
        },
    );
    ui.add_space(space::XS);
    let radio = radio(ui, style, default, &format!("{DEFAULT_WORD} {name}"));
    if radio.clicked() && !default {
        change = RowChange::Default;
    }
    change
}

/// Draws the default radio: a 14 point circle outlined in `tick`, and in `accent` with an accent
/// dot when `on`. Returns whether it was clicked.
fn radio(ui: &mut Ui, style: &Style, on: bool, name: &str) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(RADIO_SIDE, height::COMPACT), Sense::click());
    let center = pos2(rect.left() + RADIO_SIDE / 2.0, rect.center().y);
    let outline = if on { style.accent } else { style.tick };
    ui.painter()
        .circle_stroke(center, RADIO_SIDE / 2.0 - 0.5, Stroke::new(1.0, outline));
    if on {
        ui.painter().circle_filled(center, RADIO_DOT, style.accent);
    }
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response
        .widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), on, name));
    response
}

/// The unit's own text, as the row writes it after the value.
fn unit_mark(unit: Unit) -> &'static str {
    match unit {
        Unit::Volume => "m³",
        Unit::Isk => "ISK",
    }
}

/// The typed text as a preset value, when it reads as a whole number in range.
fn parse_value(typed: &str, sep: Separators) -> Option<i64> {
    let value = i64::try_from(fmt::whole(typed, sep)?).ok()?;
    (MIN_VALUE..=MAX_VALUE).contains(&value).then_some(value)
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use egui::Key;
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::kit::presets::Choice;

    /// The cargo hold's three presets, with the middle one the default.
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

    /// A drawn presets list, the presets it changes and the value it returned each frame.
    struct List {
        harness: Harness<'static>,
        presets: Rc<RefCell<Presets>>,
        frames: Rc<RefCell<Vec<bool>>>,
    }

    fn list_harness(presets: Presets) -> List {
        let style = Style::eve_dense();
        let state = Rc::new(RefCell::new(presets));
        let frames = Rc::new(RefCell::new(Vec::new()));
        let state_out = Rc::clone(&state);
        let frames_out = Rc::clone(&frames);
        // egui takes the theme's fonts one frame after they are set, so the first frame only
        // installs them.
        let ready = Rc::new(Cell::new(false));
        let harness = Harness::builder()
            .with_size(vec2(640.0, 400.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if !ready.replace(true) {
                    return;
                }
                let mut presets = state_out.borrow_mut();
                let changed = preset_list(ui, &style, "Cargo presets", &mut presets);
                frames_out.borrow_mut().push(changed);
            });
        List {
            harness,
            presets: state,
            frames,
        }
    }

    /// The single-line box whose text is `value`.
    fn field<'h>(harness: &'h Harness<'static>, value: &'h str) -> egui_kittest::Node<'h> {
        harness
            .get_by(|node| node.role() == Role::TextInput && node.value().as_deref() == Some(value))
    }

    /// How many single-line boxes hold `value`.
    fn fields_with(harness: &Harness<'static>, value: &str) -> usize {
        harness
            .query_all_by(|node| {
                node.role() == Role::TextInput && node.value().as_deref() == Some(value)
            })
            .count()
    }

    /// Whether any frame of the list returned true since the last `frames` clear.
    fn returned_true(list: &List) -> bool {
        list.frames.borrow().iter().any(|&changed| changed)
    }

    #[test]
    fn the_list_shows_three_named_fields_a_default_and_three_remove_buttons() {
        let mut list = list_harness(volume());
        list.harness.run_steps(2);
        let names = ["BR", "DST", "JF"];
        let mut tops = Vec::new();
        for name in names {
            assert_eq!(fields_with(&list.harness, name), 1, "{name}");
            tops.push(field(&list.harness, name).rect().top());
        }
        assert_eq!(list.harness.query_all_by_label(DEFAULT_WORD).count(), 1);
        for name in names {
            assert_eq!(
                list.harness
                    .query_all_by_label(&format!("Remove {name}"))
                    .count(),
                1,
                "{name}"
            );
        }
        assert!(
            (tops[1] - tops[0] - height::FORM_ROW).abs() < 0.01,
            "the first two name fields are {} apart",
            tops[1] - tops[0]
        );
        assert!(
            (tops[2] - tops[1] - height::FORM_ROW).abs() < 0.01,
            "the last two name fields are {} apart",
            tops[2] - tops[1]
        );
        assert!(!returned_true(&list));
    }

    #[test]
    fn an_isk_list_writes_the_whole_number_and_its_unit() {
        let presets = Presets {
            unit: Unit::Isk,
            list: vec![Preset {
                name: "500M".to_owned(),
                value: 500_000_000,
            }],
            default: 0,
            chosen: Choice::Other(500_000_000),
        };
        let mut list = list_harness(presets);
        list.harness.run_steps(2);
        assert_eq!(fields_with(&list.harness, "500,000,000"), 1);
        assert_eq!(list.harness.query_all_by_label("ISK").count(), 1);
        assert_eq!(list.harness.query_all_by_label("Remove 500M").count(), 1);
    }

    #[test]
    fn the_add_button_appends_a_new_preset_with_the_last_value() {
        let mut list = list_harness(volume());
        list.harness.run_steps(2);
        list.harness.get_by_label(ADD_WORD).click();
        list.harness.run_steps(2);
        let presets = list.presets.borrow();
        assert_eq!(presets.list.len(), 4);
        let added = presets.list.last().expect("the added preset");
        assert_eq!(added.name, NEW_NAME);
        assert_eq!(added.value, 360_000);
        assert!(returned_true(&list));
    }

    #[test]
    fn removing_a_preset_leaves_the_others_and_a_lone_preset_cannot_go() {
        let mut list = list_harness(volume());
        list.harness.run_steps(2);
        list.frames.borrow_mut().clear();
        list.harness.get_by_label("Remove BR").click();
        list.harness.run_steps(2);
        let names: Vec<String> = list
            .presets
            .borrow()
            .list
            .iter()
            .map(|preset| preset.name.clone())
            .collect();
        assert_eq!(names, ["DST", "JF"]);
        assert!(returned_true(&list));

        list.presets.borrow_mut().list.truncate(1);
        list.harness.run_steps(2);
        list.harness.get_by_label("Remove DST").click();
        list.harness.run_steps(2);
        assert_eq!(list.presets.borrow().list.len(), 1);
    }

    #[test]
    fn a_default_click_moves_the_default_and_a_quiet_frame_returns_false() {
        let mut list = list_harness(volume());
        list.harness.run_steps(2);
        list.frames.borrow_mut().clear();
        list.harness.run_steps(2);
        assert!(!returned_true(&list), "a frame with no input returned true");

        list.harness.get_by_label("Default JF").click();
        list.harness.run_steps(2);
        assert_eq!(list.presets.borrow().default, 2);
        assert!(returned_true(&list));
    }

    #[test]
    fn typing_a_name_renames_the_preset_and_keeps_its_value() {
        let mut list = list_harness(volume());
        list.harness.run_steps(2);
        list.frames.borrow_mut().clear();
        field(&list.harness, "BR").click();
        list.harness.run_steps(2);
        list.harness
            .key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        list.harness.event(egui::Event::Text("Hold".to_owned()));
        list.harness.key_press(Key::Enter);
        list.harness.run_steps(2);
        let presets = list.presets.borrow();
        assert_eq!(presets.list[0].name, "Hold");
        assert_eq!(presets.list[0].value, 12_500);
        assert!(returned_true(&list));
    }

    #[test]
    fn an_empty_name_puts_the_old_name_back_and_changes_nothing() {
        let mut list = list_harness(volume());
        list.harness.run_steps(2);
        list.frames.borrow_mut().clear();
        field(&list.harness, "BR").click();
        list.harness.run_steps(2);
        list.harness
            .key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        list.harness.key_press(Key::Backspace);
        list.harness.key_press(Key::Enter);
        list.harness.run_steps(2);
        assert_eq!(list.presets.borrow().list[0].name, "BR");
        assert_eq!(fields_with(&list.harness, "BR"), 1);
        assert!(!returned_true(&list), "an empty name must not be saved");
    }

    #[test]
    fn the_value_field_reads_a_grouped_number_and_keeps_the_old_one_on_junk() {
        let mut list = list_harness(volume());
        list.harness.run_steps(2);

        let box_of_br = field(&list.harness, "12,500");
        box_of_br.click();
        list.harness.run_steps(2);
        list.harness
            .key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        list.harness.event(egui::Event::Text("80,000".to_owned()));
        list.harness.key_press(Key::Enter);
        list.harness.run_steps(2);
        assert_eq!(list.presets.borrow().list[0].value, 80_000);
        assert_eq!(fields_with(&list.harness, "80,000"), 1);

        field(&list.harness, "80,000").click();
        list.harness.run_steps(2);
        list.harness
            .key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        list.harness.event(egui::Event::Text("abc".to_owned()));
        list.harness.key_press(Key::Enter);
        list.harness.run_steps(2);
        assert_eq!(list.presets.borrow().list[0].value, 80_000);
        assert_eq!(fields_with(&list.harness, "80,000"), 1);
    }
}
