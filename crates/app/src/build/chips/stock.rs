//! The Stock chip and its popover: where the plan takes its stock from.

use std::collections::BTreeSet;

use egui::{
    CursorIcon, Label, Rect, Response, RichText, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use mop_core::stock::{CharacterId, LocationId, Places, StockScope};
use mop_store::reservations::PlanStock;

use crate::Shared;
use crate::build::actions::{Action, Change};
use crate::build::data::{Shown, from_characters};
use crate::build::page::Look;
use crate::build::popover::{self, Chip, Open, Which};
use crate::build::stock::StockChoice;
use crate::kit::character_filter;
use crate::kit::controls;
use crate::theme::{Style, height, space, text, width};

/// The one point frame of the choice row, in points.
const BORDER: f32 = 1.0;
/// The number of rows the pasted stock field shows.
const PASTED_ROWS: usize = 8;
/// The placeholder of the pasted stock field.
const PASTE_HINT: &str = "Paste what you own";
/// The hover on the Characters choice while there is no stock data.
const NO_CHARACTERS: &str = "No character data yet.";
/// The hover on the Reserve tick.
const RESERVE_HOVER: &str =
    "Plans that reserve take stock in list order. Later plans see what is left.";

/// What is half typed in the Stock popover.
#[derive(Debug, Default)]
pub(crate) struct State {
    open: bool,
    was_pasted: bool,
    pasted: String,
}

/// The chip's value and whether it warns.
fn value(stock: &StockChoice) -> (String, bool) {
    (stock.summary(), false)
}

/// The scope with all of `characters` and all places.
fn all_characters_scope(characters: impl IntoIterator<Item = CharacterId>) -> StockScope {
    StockScope {
        characters: characters.into_iter().collect(),
        places: Places::All,
    }
}

/// The scope after one character's tick changes.
fn toggle_character(scope: &StockScope, id: CharacterId) -> StockScope {
    let mut next = scope.clone();
    if !next.characters.remove(&id) {
        next.characters.insert(id);
    }
    next
}

/// The scope with every character in `characters` ticked.
fn all_characters(
    scope: &StockScope,
    characters: impl IntoIterator<Item = CharacterId>,
) -> StockScope {
    let mut next = scope.clone();
    next.characters = characters.into_iter().collect();
    next
}

/// The scope with no character ticked.
fn clear_characters(scope: &StockScope) -> StockScope {
    let mut next = scope.clone();
    next.characters.clear();
    next
}

/// The scope after the All places tick changes, or `None` when it is already all places.
fn toggle_all_places(scope: &StockScope) -> Option<StockScope> {
    match scope.places {
        Places::All => None,
        Places::Only(_) => {
            let mut next = scope.clone();
            next.places = Places::All;
            Some(next)
        }
    }
}

/// The scope with every place ticked.
fn all_places(scope: &StockScope) -> Option<StockScope> {
    toggle_all_places(scope)
}

/// The scope with no place ticked.
fn clear_places(scope: &StockScope) -> StockScope {
    let mut next = scope.clone();
    next.places = Places::Only(BTreeSet::new());
    next
}

/// The scope after one place's tick changes: a tick while all places switches to only that place.
fn toggle_place(scope: &StockScope, id: LocationId) -> StockScope {
    let mut next = scope.clone();
    match &scope.places {
        Places::All => {
            next.places = Places::Only([id].into_iter().collect());
        }
        Places::Only(places) => {
            let mut ticked = places.clone();
            if !ticked.remove(&id) {
                ticked.insert(id);
            }
            next.places = Places::Only(ticked);
        }
    }
    next
}

/// A grey popover heading with `All` and `Clear` links at its right.
fn heading_links(ui: &mut Ui, style: &Style, words: &str) -> (bool, bool) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::COMPACT), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(space::S, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::M;
    row.label(
        RichText::new(words)
            .font(text::SMALL.font())
            .color(style.mute),
    );
    let mut all = false;
    let mut clear = false;
    row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = space::M;
        if heading_link(ui, style, "Clear").clicked() {
            clear = true;
        }
        if heading_link(ui, style, "All").clicked() {
            all = true;
        }
    });
    (all, clear)
}

fn heading_link(ui: &mut Ui, style: &Style, words: &str) -> Response {
    ui.add(
        Label::new(
            RichText::new(words)
                .font(text::SMALL.font())
                .color(style.accent)
                .underline(),
        )
        .selectable(false)
        .sense(Sense::click()),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
}

/// The Stock chip and, while open, its scopes and pasted stock.
pub(super) fn chip(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    open: &mut Open,
    state: &mut State,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    let stock = &shown.stock;
    let (value, warn) = value(stock);
    let look_of = Chip {
        label: "Stock",
        value: &value,
        warn,
        small: false,
    };
    let stock_width = width::POPOVER + 2.0 * space::XL;
    popover::chip(
        ui,
        &look.style,
        open,
        Which::Stock,
        look_of,
        stock_width,
        |ui| body(ui, look, stock, state, cx, asked),
    );
    if !open.is(Which::Stock) {
        if state.open && state.was_pasted && state.pasted != shown.stock.pasted {
            asked.push(Action::Plan(Change::Pasted(state.pasted.clone())));
        }
        *state = State::default();
    }
}

fn body(
    ui: &mut Ui,
    look: &Look,
    stock: &StockChoice,
    state: &mut State,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    let style = &look.style;
    if !state.open {
        state.open = true;
        state.was_pasted = false;
        state.pasted = stock.pasted.clone();
    }
    let characters_mode = from_characters(&stock.saved);
    state.was_pasted = !characters_mode;
    let row_start = ui.cursor().min;
    let picked = controls::choices(
        ui,
        style,
        &["Characters", "Pasted"],
        if characters_mode { 0 } else { 1 },
    );
    if !stock.has_characters {
        let galley =
            ui.painter()
                .layout_no_wrap("Characters".to_owned(), text::LABEL.font(), style.text);
        let cell = Rect::from_min_size(
            pos2(row_start.x + BORDER, row_start.y),
            vec2(galley.size().x + 2.0 * space::M, height::CONTROL),
        );
        super::hover_tooltip(ui, "characters-disabled", cell, NO_CHARACTERS);
    }
    if let Some(index) = picked {
        match index {
            0 if stock.has_characters && !characters_mode => {
                let characters: Vec<CharacterId> = cx
                    .session
                    .stock()
                    .iter()
                    .map(|owned| owned.character_id)
                    .collect();
                if !characters.is_empty() {
                    let scope = all_characters_scope(characters);
                    asked.push(Action::Plan(Change::Stock(PlanStock::Characters(scope))));
                }
            }
            1 if characters_mode => {
                asked.push(Action::Plan(Change::Stock(PlanStock::Pasted)));
            }
            _ => {}
        }
    }
    if characters_mode {
        characters_ui(ui, look, stock, asked);
    } else {
        pasted_ui(ui, look, stock, state, asked);
    }
}

fn characters_ui(ui: &mut Ui, look: &Look, stock: &StockChoice, asked: &mut Vec<Action>) {
    let style = &look.style;
    let PlanStock::Characters(scope) = &stock.saved else {
        return;
    };
    let propose = |next: StockScope, asked: &mut Vec<Action>| {
        if next != *scope {
            asked.push(Action::Plan(Change::Stock(PlanStock::Characters(next))));
        }
    };
    let (all, clear) = heading_links(ui, style, "Characters");
    if all {
        propose(
            all_characters(scope, stock.characters.iter().map(|(id, _, _)| *id)),
            asked,
        );
    }
    if clear {
        propose(clear_characters(scope), asked);
    }
    for (id, name, ticked) in &stock.characters {
        if character_filter::row(ui, style, name, None, *ticked) {
            propose(toggle_character(scope, *id), asked);
        }
    }
    let (all, clear) = heading_links(ui, style, "Places");
    if all && let Some(next) = all_places(scope) {
        propose(next, asked);
    }
    if clear {
        propose(clear_places(scope), asked);
    }
    let all_ticked = matches!(scope.places, Places::All);
    if character_filter::row(ui, style, "All places", None, all_ticked)
        && let Some(next) = toggle_all_places(scope)
    {
        propose(next, asked);
    }
    for (id, name, _) in &stock.places {
        let ticked = match &scope.places {
            Places::All => false,
            Places::Only(ticked) => ticked.contains(id),
        };
        if character_filter::row(ui, style, name, None, ticked) {
            propose(toggle_place(scope, *id), asked);
        }
    }
    popover::separator(ui, style);
    let reserve_start = ui.cursor().min;
    let reserve_width = ui.available_width();
    if character_filter::row(ui, style, "Reserve", None, stock.reserves) {
        asked.push(Action::Plan(Change::Reserve(!stock.reserves)));
    }
    let reserve_rect = Rect::from_min_size(reserve_start, vec2(reserve_width, height::CONTROL));
    super::hover_tooltip(ui, "reserve", reserve_rect, RESERVE_HOVER);
    if !stock.claimed.is_empty() {
        popover::heading(ui, style, "Held by other plans");
        for line in &stock.claimed {
            ui.label(
                RichText::new(line.as_str())
                    .font(text::SMALL.font())
                    .color(style.mute),
            );
        }
    }
}

fn pasted_ui(
    ui: &mut Ui,
    look: &Look,
    stock: &StockChoice,
    state: &mut State,
    asked: &mut Vec<Action>,
) {
    let style = &look.style;
    let current = state.pasted.clone();
    let response = ui.add(
        egui::TextEdit::multiline(&mut state.pasted)
            .desired_rows(PASTED_ROWS)
            .hint_text(PASTE_HINT)
            .font(text::BODY.font())
            .text_color(style.text)
            .desired_width(f32::INFINITY),
    );
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), PASTE_HINT);
        info.current_text_value = Some(current.clone());
        info
    });
    if response.lost_focus() && state.pasted != stock.pasted {
        asked.push(Action::Plan(Change::Pasted(state.pasted.clone())));
    }
    if !stock.problems.is_empty() {
        popover::heading(ui, style, "Not read");
        for line in &stock.problems {
            ui.label(
                RichText::new(line.as_str())
                    .font(text::SMALL.font())
                    .color(style.neg),
            );
        }
    }
    if !stock.unused.is_empty() {
        popover::heading(ui, style, "Not used");
        for line in &stock.unused {
            ui.label(
                RichText::new(line.as_str())
                    .font(text::SMALL.font())
                    .color(style.mute),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: CharacterId = 2_112_000_001;
    const ALT: CharacterId = 2_112_000_002;
    const P1: LocationId = 60_003_760;
    const P2: LocationId = 1_035_466_617_946;

    fn scope(characters: &[CharacterId], places: Places) -> StockScope {
        StockScope {
            characters: characters.iter().copied().collect(),
            places,
        }
    }

    fn stock(saved: PlanStock, pasted: &str) -> StockChoice {
        StockChoice {
            saved,
            has_characters: true,
            characters: Vec::new(),
            places: Vec::new(),
            reserves: false,
            claimed: Vec::new(),
            pasted: pasted.to_owned(),
            problems: Vec::new(),
            unused: Vec::new(),
        }
    }

    #[test]
    fn the_stock_chip_summarises_the_saved_stock() {
        let jita = "Jita IV - Moon 4 - Caldari Navy Assembly Plant".to_owned();
        let amarr = "Amarr - Home Station".to_owned();
        let bosena = "Bosena - Home Tatara".to_owned();

        let all = stock(PlanStock::Characters(scope(&[MAIN], Places::All)), "");
        assert_eq!(value(&all), ("All places".to_owned(), false));

        let mut one = stock(
            PlanStock::Characters(scope(&[MAIN], Places::Only([P1].into()))),
            "",
        );
        one.places = vec![(P1, jita.clone(), true)];
        assert_eq!(value(&one), ("Jita".to_owned(), false));

        let mut none = stock(
            PlanStock::Characters(scope(&[MAIN], Places::Only([P1].into()))),
            "",
        );
        none.places = vec![(P1, jita.clone(), false)];
        assert_eq!(value(&none), ("None".to_owned(), false));

        let mut two = stock(
            PlanStock::Characters(scope(&[MAIN], Places::Only([P1, P2].into()))),
            "",
        );
        two.places = vec![(P1, jita.clone(), true), (P2, amarr.clone(), true)];
        assert_eq!(value(&two), ("Jita, Amarr".to_owned(), false));

        let p3: LocationId = 1_034_889_553_392;
        let mut three = stock(
            PlanStock::Characters(scope(&[MAIN], Places::Only([P1, P2, p3].into()))),
            "",
        );
        three.places = vec![(P1, jita, true), (P2, amarr, true), (p3, bosena, true)];
        assert_eq!(value(&three), ("3 places".to_owned(), false));

        assert_eq!(
            value(&stock(PlanStock::Characters(scope(&[], Places::All)), "")),
            ("None".to_owned(), false)
        );
        assert_eq!(
            value(&stock(
                PlanStock::Characters(scope(&[MAIN], Places::Only(BTreeSet::new()))),
                ""
            )),
            ("None".to_owned(), false)
        );
        assert_eq!(
            value(&stock(PlanStock::Pasted, "")),
            ("None".to_owned(), false)
        );
        assert_eq!(
            value(&stock(PlanStock::Pasted, "  ")),
            ("None".to_owned(), false)
        );
        assert_eq!(
            value(&stock(PlanStock::Pasted, "Tritanium 500")),
            ("Pasted".to_owned(), false)
        );
    }

    #[test]
    fn every_character_ticked_with_all_places_is_the_characters_scope() {
        assert_eq!(
            all_characters_scope([MAIN, ALT]),
            scope(&[MAIN, ALT], Places::All)
        );
    }

    #[test]
    fn a_character_tick_toggles_and_the_last_one_can_be_unticked() {
        let both = scope(&[MAIN, ALT], Places::All);
        assert_eq!(toggle_character(&both, MAIN), scope(&[ALT], Places::All));
        let one = scope(&[MAIN], Places::All);
        assert_eq!(toggle_character(&one, MAIN), scope(&[], Places::All));
        assert_eq!(
            toggle_character(&one, ALT),
            scope(&[MAIN, ALT], Places::All)
        );
    }

    #[test]
    fn all_and_clear_set_every_character_or_place() {
        let only = scope(&[MAIN], Places::Only([P1].into()));
        assert_eq!(
            all_characters(&only, [MAIN, ALT]),
            scope(&[MAIN, ALT], Places::Only([P1].into()))
        );
        assert_eq!(
            clear_characters(&only),
            scope(&[], Places::Only([P1].into()))
        );
        assert_eq!(
            all_places(&scope(&[MAIN], Places::Only([P2].into()))),
            Some(scope(&[MAIN], Places::All))
        );
        assert_eq!(all_places(&scope(&[MAIN], Places::All)), None);
        assert_eq!(
            clear_places(&scope(&[MAIN], Places::All)),
            scope(&[MAIN], Places::Only(BTreeSet::new()))
        );
    }

    #[test]
    fn the_all_places_tick_returns_from_only_places_and_does_nothing_already_all() {
        let only = scope(&[MAIN], Places::Only([P1].into()));
        assert_eq!(toggle_all_places(&only), Some(scope(&[MAIN], Places::All)));
        let all = scope(&[MAIN], Places::All);
        assert_eq!(toggle_all_places(&all), None);
    }

    #[test]
    fn a_place_tick_switches_from_all_and_can_untick_the_last() {
        let all = scope(&[MAIN], Places::All);
        assert_eq!(
            toggle_place(&all, P1),
            scope(&[MAIN], Places::Only([P1].into()))
        );

        let one = scope(&[MAIN], Places::Only([P1].into()));
        assert_eq!(
            toggle_place(&one, P1),
            scope(&[MAIN], Places::Only(BTreeSet::new()))
        );
        assert_eq!(
            toggle_place(&one, P2),
            scope(&[MAIN], Places::Only([P1, P2].into()))
        );

        let both = scope(&[MAIN], Places::Only([P1, P2].into()));
        assert_eq!(
            toggle_place(&both, P1),
            scope(&[MAIN], Places::Only([P2].into()))
        );
    }
}
