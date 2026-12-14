//! The presets list for Settings.
//!
//! One card holds every preset of a Cargo or Budget chip: its name, its value, the unit and the
//! mark of the default, with a button to add a preset and one to remove each of them.

use egui::{
    Align, Id, Layout, RichText, Sense, TextEdit, Ui, UiBuilder, WidgetInfo, WidgetType, vec2,
};
use egui_phosphor::regular::X;

use super::cards::table_card;
use super::fmt::Separators;
use super::marks::icon_button;
use super::numbers;
use super::presets::{Preset, Presets, Unit};
use super::{ButtonKind, add_small_button};
use crate::theme::{Style, height, space, text};

/// The width of a preset's name field, in points.
const NAME_FIELD: f32 = 200.0;
/// The width of a preset's value field, in points.
const VALUE_FIELD: f32 = 140.0;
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
                match preset_row(ui, info, id, preset, default, only) {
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
    /// The name text changed.
    Name,
    /// The value text was read as a new value.
    Value,
    /// The radio was clicked on a row that is not the default.
    Default,
    /// The remove button was clicked.
    Remove,
}

/// Draws one preset row: its name and value fields, the unit, the default radio and the remove
/// button, all `height::FORM_ROW` tall. Returns what the player did.
fn preset_row(
    ui: &mut Ui,
    info: RowInfo<'_>,
    id: Id,
    preset: &mut Preset,
    default: bool,
    only: bool,
) -> RowChange {
    let style = info.style;
    let font = text::BODY.font();
    let mut change = RowChange::None;
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::FORM_ROW), Sense::hover());
    let inner = rect.shrink2(vec2(space::L, 0.0));
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::S;

    let name = row.add(
        TextEdit::singleline(&mut preset.name)
            .id(id.with("name"))
            .font(font.clone())
            .desired_width(NAME_FIELD)
            .min_size(vec2(NAME_FIELD, height::CONTROL)),
    );
    if name.changed() {
        change = RowChange::Name;
    }

    // The value field keeps the text being typed in temp memory while it has focus, the way the
    // buy list's price cell does, and reads it back on Enter or when it loses focus.
    let mut typed = row
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_else(|| grouped(preset.value, info.sep.group()));
    let value = row.add(
        TextEdit::singleline(&mut typed)
            .id(id.with("value"))
            .font(font.clone())
            .desired_width(VALUE_FIELD)
            .min_size(vec2(VALUE_FIELD, height::CONTROL))
            .horizontal_align(Align::Max),
    );
    if value.lost_focus()
        && let Some(new) = parse_value(&typed, info.sep.group())
        && new != preset.value
    {
        preset.value = new;
        change = RowChange::Value;
    }
    if value.has_focus() {
        row.data_mut(|data| data.insert_temp(id, typed));
    } else {
        row.data_mut(|data| data.remove::<String>(id));
    }

    row.label(
        RichText::new(unit_mark(info.unit))
            .font(font.clone())
            .color(style.mute),
    );
    let radio = row.radio(default, "");
    radio.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::RadioButton,
            true,
            default,
            format!("{DEFAULT_WORD} {}", preset.name),
        )
    });
    if radio.clicked() && !default {
        change = RowChange::Default;
    }
    if default {
        row.label(RichText::new(DEFAULT_WORD).font(font).color(style.mute));
    }
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let name = format!("Remove {}", preset.name);
        let remove = ui
            .add_enabled_ui(!only, |ui| icon_button(ui, style, X, &name))
            .inner;
        if remove.clicked() {
            change = RowChange::Remove;
        }
    });
    change
}

/// The unit's own text, as the row writes it after the value.
fn unit_mark(unit: Unit) -> &'static str {
    match unit {
        Unit::Volume => "m³",
        Unit::Isk => "ISK",
    }
}

/// The typed text as a preset value, when it reads as a whole number in range; the separators'
/// group mark and every space are allowed and skipped.
fn parse_value(typed: &str, group: char) -> Option<i64> {
    let digits: String = typed
        .chars()
        .filter(|&c| c != group && !c.is_whitespace())
        .collect();
    let value = digits.parse::<i64>().ok()?;
    (MIN_VALUE..=MAX_VALUE).contains(&value).then_some(value)
}

/// Puts `group` between every three digits of `value`, counted from the right.
fn grouped(value: i64, group: char) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(group);
        }
        out.push(digit);
    }
    out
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
