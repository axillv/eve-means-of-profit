//! The Permissions window: every EVE permission the app knows, one tick row each in four cards.
//! The ticks are read once when the window opens; the window only changes its own copy until Save.

use std::cell::Cell;
use std::collections::BTreeSet;

use egui::{
    Align, Align2, Context, CornerRadius, Id, Key, Layout, Modifiers, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType, pos2, vec2,
};
use mop_esi::permissions::{GROUPS, Group, Permission};

use crate::kit::cards::{self, dialog_form_card};
use crate::kit::{ButtonKind, add_button, add_enabled_button};
use crate::permissions::defaults;
use crate::theme::{Style, height, space, text};

/// The narrowest body that still fits the four cards in one row.
const NARROW_BODY: f32 = 760.0;

/// The side of a permission's tick box, in points.
const TICK_SIZE: f32 = 14.0;

/// The space above the first and under the last tick row of a card, in points.
const CARD_PAD: f32 = 4.0;

/// What the Save button says on hover while no permission is ticked.
const TICK_ONE: &str = "Tick at least one.";

/// The window's state: one tick per permission scope, in no particular order.
#[derive(Debug)]
pub(super) struct Dialog {
    ticked: BTreeSet<&'static str>,
}

impl Dialog {
    /// A window that starts with `ticked`, as read from the store when it opens.
    pub(super) fn new(ticked: BTreeSet<&'static str>) -> Self {
        Self { ticked }
    }

    /// Ticks the defaults again, without saving anything.
    fn reset(&mut self) {
        self.ticked = defaults();
    }
}

/// What the player did with the window.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    None,
    Close,
    Save(BTreeSet<&'static str>),
}

/// Draws the window and says what the player pressed.
pub(super) fn show(ctx: &Context, style: &Style, dialog: &mut Dialog) -> Outcome {
    if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
        return Outcome::Close;
    }
    let mut reset = false;
    let mut cancel = false;
    let mut save = false;
    let any_ticked = Cell::new(!dialog.ticked.is_empty());
    let close = cards::dialog(
        ctx,
        style,
        Id::new("permissions"),
        "Permissions",
        |ui| {
            draw_cards(ui, style, dialog);
            any_ticked.set(!dialog.ticked.is_empty());
        },
        |ui| {
            if add_button(ui, style, "Reset", ButtonKind::Plain).clicked() {
                reset = true;
            }
        },
        |ui| {
            let enabled = any_ticked.get();
            let response = add_enabled_button(ui, style, enabled, "Save", ButtonKind::Primary);
            let response = if enabled {
                response
            } else {
                response.on_disabled_hover_text(TICK_ONE)
            };
            if response.clicked() {
                save = true;
            }
            if add_button(ui, style, "Cancel", ButtonKind::Plain).clicked() {
                cancel = true;
            }
        },
    );
    if close || cancel {
        return Outcome::Close;
    }
    if save {
        return Outcome::Save(dialog.ticked.clone());
    }
    if reset {
        dialog.reset();
    }
    Outcome::None
}

/// Draws the four permission cards: four equal columns, or two rows of two when the body is
/// narrower than [`NARROW_BODY`].
fn draw_cards(ui: &mut Ui, style: &Style, dialog: &mut Dialog) {
    let gap = space::M;
    let narrow = ui.available_width() < NARROW_BODY;
    let across = if narrow { 2 } else { 4 };
    let columns: f32 = if narrow { 2.0 } else { 4.0 };
    ui.spacing_mut().item_spacing = vec2(gap, gap);
    let width = (ui.available_width() - gap * (columns - 1.0)) / columns;
    for row in GROUPS.chunks(across) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for group in row {
                ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
                    card(ui, style, group, dialog);
                });
            }
        });
    }
}

/// One group of permissions: its card title, then its tick rows with four points above and below.
fn card(ui: &mut Ui, style: &Style, group: &Group, dialog: &mut Dialog) {
    dialog_form_card(ui, style, group.title, |rows| {
        let ui = rows.ui();
        ui.add_space(CARD_PAD);
        for item in group.items {
            let accessible = accessible_name(group, item);
            let ticked = dialog.ticked.contains(item.scope);
            if tick_row(ui, style, item.label, &accessible, ticked).clicked() {
                if ticked {
                    dialog.ticked.remove(item.scope);
                } else {
                    dialog.ticked.insert(item.scope);
                }
            }
        }
        ui.add_space(CARD_PAD);
    });
}

/// The Corporation group's copies of a scope that is also offered elsewhere, such as
/// `Corporation: Assets`; every other tick's accessible name is its own label.
fn accessible_name(group: &Group, item: &Permission) -> String {
    if group.title != "Corporation" {
        return item.label.to_owned();
    }
    let repeated = GROUPS
        .iter()
        .filter(|other| other.title != group.title)
        .flat_map(|other| other.items.iter())
        .any(|other| other.label == item.label);
    if repeated {
        format!("{}: {}", group.title, item.label)
    } else {
        item.label.to_owned()
    }
}

/// One permission: a 28 point tick row with a 14 point box on the left and its label beside it.
fn tick_row(ui: &mut Ui, style: &Style, label: &str, accessible: &str, ticked: bool) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::click());
    let box_rect = Rect::from_center_size(
        pos2(rect.left() + space::L + TICK_SIZE / 2.0, rect.center().y),
        Vec2::splat(TICK_SIZE),
    );
    let outline = if ticked || response.hovered() {
        style.accent
    } else {
        style.tick
    };
    ui.painter().rect(
        box_rect,
        CornerRadius::same(style.icon_radius),
        style.panel,
        Stroke::new(1.0, outline),
        StrokeKind::Inside,
    );
    if ticked {
        let check = vec![
            pos2(box_rect.left() + 3.0, box_rect.center().y),
            pos2(box_rect.center().x - 0.5, box_rect.bottom() - 3.5),
            pos2(box_rect.right() - 2.5, box_rect.top() + 3.5),
        ];
        ui.painter()
            .add(Shape::line(check, Stroke::new(1.5, style.accent)));
    }
    ui.painter().text(
        pos2(box_rect.right() + space::XS, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        text::BODY.font(),
        style.text,
    );
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), ticked, accessible)
    });
    response
}

#[cfg(test)]
mod tests {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    use super::*;
    use crate::permissions::{defaults, in_order};

    /// The 22 non-default scopes, in group order, as a set.
    fn other_scopes() -> BTreeSet<&'static str> {
        let defaults = defaults();
        GROUPS
            .iter()
            .flat_map(|group| group.items.iter())
            .map(|item| item.scope)
            .filter(|scope| !defaults.contains(scope))
            .collect()
    }

    struct Screen {
        dialog: Dialog,
        outcome: Option<Outcome>,
        ready: bool,
    }

    fn screen(ticked: BTreeSet<&'static str>, size: Vec2) -> Harness<'static, Screen> {
        let style = Style::eve_dense();
        Harness::builder().with_size(size).build_ui_state(
            move |ui, screen: &mut Screen| {
                style.apply(ui.ctx());
                if !screen.ready {
                    screen.ready = true;
                    return;
                }
                let outcome = show(ui.ctx(), &style, &mut screen.dialog);
                if outcome != Outcome::None {
                    screen.outcome = Some(outcome);
                }
            },
            Screen {
                dialog: Dialog::new(ticked),
                outcome: None,
                ready: false,
            },
        )
    }

    fn wide(ticked: BTreeSet<&'static str>) -> Harness<'static, Screen> {
        screen(ticked, vec2(1280.0, 720.0))
    }

    fn accessible_names() -> Vec<String> {
        GROUPS
            .iter()
            .flat_map(|group| {
                group
                    .items
                    .iter()
                    .map(move |item| accessible_name(group, item))
            })
            .collect()
    }

    fn toggled(harness: &Harness<'static, Screen>, label: &str) -> Option<Toggled> {
        harness.get_by_label(label).accesskit_node().toggled()
    }

    #[test]
    fn the_window_shows_every_scope_once_and_names_repeats_by_group() {
        let mut harness = wide(defaults());
        harness.run_steps(2);
        for title in ["Used now", "Not used yet", "Corporation", "In-game actions"] {
            assert!(harness.query_by_label(title).is_some(), "{title}");
        }
        assert_eq!(
            harness.get_all_by_role(Role::CheckBox).count(),
            GROUPS.iter().map(|group| group.items.len()).sum::<usize>()
        );
        for name in [
            "Corporation: Assets",
            "Corporation: Blueprints",
            "Corporation: Jobs",
            "Corporation: Contracts",
        ] {
            assert!(harness.query_by_label(name).is_some(), "{name}");
        }
        assert!(harness.query_by_label("Assets").is_some());
        assert!(harness.query_by_label("Corporation: Wallets").is_none());
        let names = accessible_names();
        assert_eq!(names.len(), 32);
        let unique: BTreeSet<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), 32);
        for group in &GROUPS {
            for item in group.items {
                let name = accessible_name(group, item);
                let expected = if defaults().contains(item.scope) {
                    Toggled::True
                } else {
                    Toggled::False
                };
                assert_eq!(toggled(&harness, &name), Some(expected), "{name}");
            }
        }
    }

    #[test]
    fn every_tick_can_be_changed_with_no_locked_group() {
        let mut harness = wide(BTreeSet::new());
        harness.run_steps(2);
        for group in &GROUPS {
            for item in group.items {
                let name = accessible_name(group, item);
                harness.get_by_label(&name).click();
                harness.run_steps(1);
                assert!(harness.state().dialog.ticked.contains(item.scope), "{name}");
            }
        }
        assert_eq!(harness.state().dialog.ticked.len(), 32);
        for group in &GROUPS {
            for item in group.items {
                let name = accessible_name(group, item);
                harness.get_by_label(&name).click();
                harness.run_steps(1);
                assert!(
                    !harness.state().dialog.ticked.contains(item.scope),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn cards_are_four_equal_columns_on_a_wide_body_and_two_on_a_narrow_one() {
        let mut wide_harness = wide(defaults());
        wide_harness.run_steps(2);
        let titles: Vec<Rect> = ["Used now", "Not used yet", "Corporation", "In-game actions"]
            .iter()
            .map(|title| wide_harness.get_by_label(title).rect())
            .collect();
        for pair in titles.windows(2) {
            assert!((pair[0].top() - pair[1].top()).abs() < 0.5);
            assert!(pair[0].left() < pair[1].left());
        }
        let rows: Vec<Rect> = ["Assets", "Waypoints", "Corporation: Assets", "Item windows"]
            .iter()
            .map(|name| wide_harness.get_by_label(name).rect())
            .collect();
        for row in &rows {
            assert!((row.height() - height::CONTROL).abs() < 0.01);
        }
        for pair in rows.windows(2) {
            assert!((pair[0].width() - pair[1].width()).abs() < 0.5);
            // The row rects sit one point inside each card's border, so the cards are M apart.
            assert!((pair[1].left() - pair[0].right() - (space::M + 2.0)).abs() < 0.5);
        }
        let second = wide_harness.get_by_label("Roles").rect();
        let first = wide_harness.get_by_label("Assets").rect();
        assert!((second.top() - first.top()).abs() < 0.5);

        // Rows are 28 high with no gap between them.
        let assets = wide_harness.get_by_label("Assets").rect();
        let structure = wide_harness.get_by_label("Structure names").rect();
        assert!((structure.top() - assets.bottom()).abs() < 0.5);

        let mut narrow = screen(defaults(), vec2(700.0, 720.0));
        narrow.run_steps(2);
        let used = narrow.get_by_label("Used now").rect();
        let not_yet = narrow.get_by_label("Not used yet").rect();
        let corporation = narrow.get_by_label("Corporation").rect();
        let actions = narrow.get_by_label("In-game actions").rect();
        assert!((used.top() - not_yet.top()).abs() < 0.5);
        assert!(used.left() < not_yet.left());
        assert!(corporation.top() > used.bottom());
        assert!((corporation.left() - used.left()).abs() < 0.5);
        assert!((actions.top() - corporation.top()).abs() < 0.5);
        assert!((actions.left() - not_yet.left()).abs() < 0.5);
        let a = narrow.get_by_label("Assets").rect();
        let b = narrow.get_by_label("Waypoints").rect();
        assert!((a.width() - b.width()).abs() < 0.5);
        assert!((b.left() - a.right() - (space::M + 2.0)).abs() < 0.5);
    }

    #[test]
    fn save_is_off_with_nothing_ticked_and_on_with_one() {
        let mut harness = wide(BTreeSet::new());
        harness.run_steps(2);
        let save = harness.get_by_label("Save").accesskit_node().is_disabled();
        assert!(save);
        harness.get_by_label("Save").hover();
        harness.run_steps(4);
        assert!(harness.query_by_label(TICK_ONE).is_some());

        harness.get_by_label("Assets").click();
        harness.run_steps(2);
        assert!(!harness.get_by_label("Save").accesskit_node().is_disabled());
        harness.get_by_label("Save").click();
        harness.run_steps(2);
        let expected: BTreeSet<&str> = ["esi-assets.read_assets.v1"].into_iter().collect();
        assert_eq!(harness.state().outcome, Some(Outcome::Save(expected)));
    }

    #[test]
    fn reset_ticks_the_defaults_without_saving_and_the_closers_save_nothing() {
        let mut harness = wide(other_scopes());
        harness.run_steps(2);
        assert_eq!(toggled(&harness, "Waypoints"), Some(Toggled::True));
        harness.get_by_label("Reset").click();
        harness.run_steps(2);
        assert_eq!(harness.state().dialog.ticked, defaults());
        assert_eq!(toggled(&harness, "Assets"), Some(Toggled::True));
        assert_eq!(toggled(&harness, "Waypoints"), Some(Toggled::False));
        assert!(harness.state().outcome.is_none());

        // Ticking something else, then closing with Cancel, leaves no Save outcome.
        harness.get_by_label("Waypoints").click();
        harness.run_steps(2);
        harness.get_by_label("Cancel").click();
        harness.run_steps(2);
        assert_eq!(harness.state().outcome, Some(Outcome::Close));

        let mut close = wide(other_scopes());
        close.run_steps(2);
        close.get_by_label("Reset").click();
        close.run_steps(2);
        close.get_by_label("Close").click();
        close.run_steps(2);
        assert_eq!(close.state().outcome, Some(Outcome::Close));

        let mut escape = wide(other_scopes());
        escape.run_steps(2);
        escape.get_by_label("Reset").click();
        escape.run_steps(2);
        escape.key_press(Key::Escape);
        escape.run_steps(2);
        assert_eq!(escape.state().outcome, Some(Outcome::Close));
    }

    #[test]
    fn reset_then_save_returns_the_default_scopes_and_save_keeps_group_order() {
        let mut harness = wide(other_scopes());
        harness.run_steps(2);
        harness.get_by_label("Reset").click();
        harness.run_steps(2);
        harness.get_by_label("Save").click();
        harness.run_steps(2);
        assert_eq!(
            harness.state().outcome,
            Some(Outcome::Save(defaults().clone()))
        );

        let mut picked = wide(BTreeSet::new());
        picked.run_steps(2);
        for name in ["Item windows", "Wallet", "Assets"] {
            picked.get_by_label(name).click();
            picked.run_steps(1);
        }
        picked.get_by_label("Save").click();
        picked.run_steps(2);
        let Some(Outcome::Save(ticked)) = &picked.state().outcome else {
            panic!("Save was not pressed");
        };
        assert_eq!(
            in_order(ticked),
            vec![
                "esi-assets.read_assets.v1",
                "esi-wallet.read_character_wallet.v1",
                "esi-ui.open_window.v1",
            ]
        );
    }
}
