//! The Build page: the plan's setup card with its chips, its parts and its buy list. Drawing reads
//! only the kept [`PageData`]; every control asks for an [`Action`], applied after the page is drawn.

use egui::{Align, Id, Layout, RichText, ScrollArea, Ui, vec2};
use mop_core::money::Money;
use mop_store::plans::PlanStage;

use super::actions::{self, Action};
use super::data::{Economics, Figure, PageData, Shown};
use super::popover::{Chip, Open, Which};
use super::{buy_list, buys, chips, first_step, parts, plans_menu, popover};
use crate::Shared;
use crate::characters;
use crate::kit::cards::object_card;
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, Header, Pair, ValueTone};
use crate::kit::notes;
use crate::kit::numbers;
use crate::kit::tabs::view_tabs;
use crate::setup::{self, Reading};
use crate::status::Notice;
use crate::stockpiles::StockpilesPage;
use crate::table::{marked_resort_request, resort_request};
use crate::theme::{Style, space, text};

/// The least height of the two cards. A lower window scrolls the page instead.
const CARDS_HEIGHT: f32 = 300.0;
/// The narrowest page that shows the parts and the buy list side by side, in points.
const SIDE_BY_SIDE: f32 = 860.0;

/// The state of the Build page. Nothing of it is in egui's memory but the tables' own sorting and
/// folds.
#[derive(Default)]
pub struct BuildPage {
    /// The saved plan on screen.
    pub(crate) selected: Option<i64>,
    pub(crate) data: PageData,
    pub(crate) controls: Controls,
    /// The load the tables were last sorted for.
    drawn: u64,
    /// Whether the player changed the plan on screen in the last frame.
    changed: bool,
    /// The invention skills being read from a character.
    reading: Option<Reading>,
}

/// What the player has open or half typed.
#[derive(Debug, Default)]
pub(crate) struct Controls {
    pub(crate) open: Open,
    /// Whether the first step of a new plan is on screen though plans exist.
    pub(crate) new_plan: bool,
    pub(crate) first_step: first_step::State,
    pub(crate) plans_menu: plans_menu::State,
    pub(crate) chips: chips::State,
    /// The filter picked over the parts, and over the buy list.
    pub(crate) parts_filter: usize,
    pub(crate) buy_filter: usize,
    /// The card on screen when only one fits: the parts, or the buy list.
    pub(crate) card: usize,
    pub(crate) price: buys::PriceEdit,
    /// What the last Reset replaced, until the player changes something else.
    pub(crate) undo: Option<actions::Sides>,
}

/// What every part of the page draws with.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    pub(crate) style: Style,
    pub(crate) sep: Separators,
    pub(crate) now: i64,
}

impl BuildPage {
    /// Shows a saved plan.
    pub(crate) fn open_plan(&mut self, id: i64) {
        self.selected = Some(id);
        self.controls = Controls::default();
    }

    /// How many times the page was worked out.
    pub fn loads(&self) -> u64 {
        self.data.loads
    }
}

/// Draws the page and does what its controls asked for.
pub fn show(page: &mut BuildPage, stockpiles: &mut StockpilesPage, ui: &mut Ui, cx: &mut Shared) {
    // Without a plan on screen no price is on show, so a failed download is not this page's to report.
    if page.selected.is_some() {
        buy_list::show_outcomes(cx);
    }
    setup::take_invention_skills(&mut page.reading, cx);
    page.data.ensure(&mut page.selected, cx);
    if page.selected.is_none()
        && let Some(first) = page.data.plans.first()
    {
        page.selected = Some(first.id);
        page.data.ensure(&mut page.selected, cx);
    }
    let loaded = page.drawn != page.data.loads;
    page.drawn = page.data.loads;
    let by_player = std::mem::take(&mut page.changed);
    if loaded {
        sort_again(page.selected, marked_resort_request, ui);
    }
    let look = Look {
        style: cx.style,
        sep: numbers::style(ui.ctx()).separators,
        now: (cx.clock)(),
    };
    let mut asked = Vec::new();
    frame::page(ui, |ui| {
        header(ui, &look, cx, &mut asked);
        if cx.sde.is_none() {
            notes::empty(ui, &look.style, "Loading game data.", None);
            return;
        }
        if page.data.failed {
            notes::empty(ui, &look.style, "Plans failed to load.", None);
            return;
        }
        if page.data.plans.is_empty() || page.controls.new_plan {
            first_step::show(
                ui,
                &look,
                &page.data,
                &mut page.controls,
                stockpiles,
                cx,
                &mut asked,
            );
            return;
        }
        if page.data.shown.is_some() {
            let window = ui.available_height();
            ScrollArea::vertical()
                .id_salt("build page")
                .auto_shrink([false, false])
                .show(ui, |ui| plan(ui, &look, page, window, cx, &mut asked));
        }
    });
    if loaded && !by_player {
        // New prices can make other sides cheaper, so what a reset replaced is out of date.
        page.controls.undo = None;
        // The tint marks what the player's last change moved. Data that came in moved nothing of
        // theirs, so the next frame starts without it.
        sort_again(page.selected, resort_request, ui);
        ui.ctx().request_repaint();
    }
    if !asked.is_empty() {
        ui.ctx().request_repaint();
    }
    for action in asked {
        apply(page, action, ui, cx);
    }
}

/// Sorts both tables with the values just worked out, by the request key `request` gives. A table
/// keeps its order while values change under it, but here they change only when the player or an
/// update asked for it.
fn sort_again(plan: Option<i64>, request: fn(Id) -> Id, ui: &Ui) {
    let Some(plan) = plan else {
        return;
    };
    for table in [parts::table_id(plan), buys::table_id(plan)] {
        ui.data_mut(|data| data.insert_temp(request(table), true));
    }
}

/// The title row: when the prices were made, and Update.
fn header(ui: &mut Ui, look: &Look, cx: &Shared, asked: &mut Vec<Action>) {
    let published = cx.market.published_at();
    let age = match published {
        _ if cx.market.running() => "Updating".to_owned(),
        Some(at) => format!("Updated {}", crate::stockpiles::ago(look.now, at)),
        None => "Not updated yet".to_owned(),
    };
    let stale = published.is_some_and(|at| look.now.saturating_sub(at) > super::prices::STALE_SECS);
    let header = Header {
        title: "Build",
        age: Some(&age),
        age_stale: stale,
        age_hover: cx
            .market
            .stopped()
            .then_some("Prices cannot refresh until the app restarts."),
        action: Some("Update"),
    };
    if frame::page_header(ui, &look.style, header, |_| {}) {
        asked.push(Action::Update);
    }
}

/// The plan on screen: its setup card, then its parts and its buy list, in a part of the window
/// `window` points high.
fn plan(
    ui: &mut Ui,
    look: &Look,
    page: &mut BuildPage,
    window: f32,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    let top = ui.next_widget_position().y;
    setup_card(ui, look, page, cx, asked);
    let BuildPage { data, controls, .. } = page;
    let Some(shown) = data.shown.as_ref() else {
        return;
    };
    ui.add_space(space::M);
    if let Some(error) = &shown.error {
        let sentence = format!("Could not work out the plan: {error}");
        notes::empty(ui, &look.style, &sentence, None);
        return;
    }
    // The cards take what the setup card leaves of the window, wherever the page is scrolled to.
    let above = ui.next_widget_position().y - top;
    let size = vec2(ui.available_width(), (window - above).max(CARDS_HEIGHT));
    let undo = controls
        .undo
        .as_ref()
        .is_some_and(|sides| sides.plan == shown.id);
    if size.x < SIDE_BY_SIDE {
        let mut picked = None;
        let current = controls.card.min(1);
        let tabs = |ui: &mut Ui| {
            picked = view_tabs(ui, &look.style, &["Parts", "Buy list"], current);
        };
        let column = Layout::top_down(Align::Min);
        ui.allocate_ui_with_layout(size, column, |ui| {
            if current == 0 {
                let filter = &mut controls.parts_filter;
                parts::card(ui, look, shown, &data.game, undo, filter, tabs, asked);
            } else {
                let filter = &mut controls.buy_filter;
                buys::card(ui, look, shown, filter, &mut controls.price, tabs, asked);
            }
        });
        if let Some(card) = picked {
            controls.card = card;
            ui.ctx().request_repaint();
        }
        return;
    }
    let half = (size.x - space::M) / 2.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let column = Layout::top_down(Align::Min);
        ui.allocate_ui_with_layout(vec2(half, size.y), column, |ui| {
            let title = |ui: &mut Ui| card_title(ui, look, "Parts");
            parts::card(
                ui,
                look,
                shown,
                &data.game,
                undo,
                &mut controls.parts_filter,
                title,
                asked,
            );
        });
        ui.add_space(space::M);
        ui.allocate_ui_with_layout(vec2(half, size.y), column, |ui| {
            let title = |ui: &mut Ui| card_title(ui, look, "Buy list");
            buys::card(
                ui,
                look,
                shown,
                &mut controls.buy_filter,
                &mut controls.price,
                title,
                asked,
            );
        });
    });
}

fn card_title(ui: &mut Ui, look: &Look, title: &str) {
    ui.label(
        RichText::new(title)
            .font(text::TITLE.font())
            .color(look.style.text),
    );
}

/// The setup card: the Plans chip, the plan's name and stage, its money, and the chips.
fn setup_card(
    ui: &mut Ui,
    look: &Look,
    page: &mut BuildPage,
    cx: &mut Shared,
    asked: &mut Vec<Action>,
) {
    let profits = plans_menu::profits(page, cx);
    let BuildPage { data, controls, .. } = page;
    let Some(shown) = data.shown.as_ref() else {
        return;
    };
    let money = Numbers::new(&shown.economics, shown.price_rule, look.sep);
    let hovers = money.hovers();
    let hovers: [Option<&str>; 3] = [
        hovers[0].as_deref(),
        hovers[1].as_deref(),
        hovers[2].as_deref(),
    ];
    let Controls {
        open,
        chips: chip_state,
        plans_menu: menu_state,
        ..
    } = controls;
    let asked_left = std::cell::RefCell::new(Vec::new());
    let open_cell = std::cell::RefCell::new(open);
    object_card(
        ui,
        &look.style,
        |ui| {
            let mut asked = asked_left.borrow_mut();
            let mut open = open_cell.borrow_mut();
            plans_menu::chip(
                ui,
                look,
                &data.plans,
                shown,
                &profits,
                &mut open,
                menu_state,
                &mut asked,
            );
            ui.label(
                RichText::new(&shown.name)
                    .font(text::TITLE.font())
                    .color(look.style.text),
            );
            stage_chip(ui, look, shown, &mut open, &mut asked);
        },
        &money.pairs(),
        &hovers,
        |ui| {
            let mut asked = asked_left.borrow_mut();
            let mut open = open_cell.borrow_mut();
            chips::row(ui, look, data, shown, &mut open, chip_state, cx, &mut asked);
        },
    );
    asked.append(&mut asked_left.into_inner());
}

/// The three numbers of the setup card, as text.
struct Numbers<'a> {
    economics: &'a Economics,
    texts: [String; 3],
    sell_label: &'static str,
    sep: Separators,
}

impl<'a> Numbers<'a> {
    fn new(economics: &'a Economics, rule: mop_market::book::PriceRule, sep: Separators) -> Self {
        let text = |figure: &Figure| {
            figure
                .value
                .map_or_else(|| fmt::MISSING.to_owned(), |value| fmt::short(value, sep))
        };
        Self {
            economics,
            texts: [
                text(&economics.cost),
                text(&economics.sell),
                text(&economics.profit),
            ],
            sell_label: match super::prices::rule_source(rule).0 {
                mop_market::fuzzwork::Side::Sell => "Forge sell value",
                mop_market::fuzzwork::Side::Buy => "Forge buy value",
            },
            sep,
        }
    }

    fn pairs(&self) -> [Pair<'_>; 3] {
        let tone = |figure: &Figure| {
            if figure.missing.is_empty() {
                ValueTone::Plain
            } else {
                ValueTone::Stale
            }
        };
        let profit = &self.economics.profit;
        let profit_tone = match (tone(profit), profit.value) {
            (ValueTone::Plain, Some(value)) if value > Money::ZERO => ValueTone::Good,
            (ValueTone::Plain, Some(value)) if value < Money::ZERO => ValueTone::Bad,
            (tone, _) => tone,
        };
        [
            Pair {
                label: "Cost",
                value: &self.texts[0],
                tone: tone(&self.economics.cost),
            },
            Pair {
                label: self.sell_label,
                value: &self.texts[1],
                tone: tone(&self.economics.sell),
            },
            Pair {
                label: "Profit (excl. fees)",
                value: &self.texts[2],
                tone: profit_tone,
            },
        ]
    }

    /// The hover of each number: its parts, then what it leaves out.
    fn hovers(&self) -> [Option<String>; 3] {
        let missing = |figure: &Figure| {
            (!figure.missing.is_empty())
                .then(|| format!("Not counted:\n{}", shorten(&figure.missing).join("\n")))
        };
        let parts = &self.economics.parts;
        let mut cost: Vec<String> = [
            ("To buy", parts.to_buy),
            ("Freight", parts.freight),
            ("Job cost", parts.jobs),
            ("Invention fees", parts.invention),
            ("From stock", parts.from_stock),
        ]
        .into_iter()
        .filter(|(_, amount)| *amount != Money::ZERO)
        .map(|(label, amount)| format!("{label} {}", fmt::isk(amount, self.sep)))
        .collect();
        if parts.leftover != Money::ZERO {
            cost.push(format!(
                "Leftover \u{2212}{}",
                fmt::isk(parts.leftover, self.sep)
            ));
        }
        cost.extend(missing(&self.economics.cost));
        [
            (!cost.is_empty()).then(|| cost.join("\n")),
            missing(&self.economics.sell),
            missing(&self.economics.profit),
        ]
    }
}

/// The first lines of a long list, and how many more there are.
pub(crate) fn shorten(lines: &[String]) -> Vec<String> {
    const SHOWN: usize = 8;
    let mut shown: Vec<String> = lines.iter().take(SHOWN).cloned().collect();
    if let Some(more) = lines.len().checked_sub(SHOWN).filter(|more| *more > 0) {
        shown.push(format!("{more} more"));
    }
    shown
}

/// What the Stage chip says.
pub(super) const STAGE_MEANING: &str = "How far along the plan is, from Planned to Sold. Updates by itself and never goes back. Click to set it by hand.";

/// The Stage chip's choices: the name, what it picks and what it means.
pub(super) const STAGE_CHOICES: [(&str, Option<PlanStage>, &str); 6] = [
    (
        "Automatic",
        None,
        "Stock, running jobs and sell orders decide. It never goes back.",
    ),
    (
        "Planned",
        Some(PlanStage::Planned),
        "No materials in stock and no job linked yet.",
    ),
    (
        "Buying",
        Some(PlanStage::Buying),
        "Some materials are in stock. No job is linked yet.",
    ),
    (
        "Building",
        Some(PlanStage::Building),
        "A running job is linked to this plan.",
    ),
    (
        "Done",
        Some(PlanStage::Done),
        "Stock holds the full amount of every product.",
    ),
    (
        "Sold",
        Some(PlanStage::Sold),
        "A product has a live sell order, after the plan reached Done.",
    ),
];

/// The Stage chip: the stage the game shows, or the one the player picked.
fn stage_chip(ui: &mut Ui, look: &Look, shown: &Shown, open: &mut Open, asked: &mut Vec<Action>) {
    let look_of = Chip {
        label: "Stage",
        value: shown.stage.label(),
        warn: false,
        small: true,
    };
    let (response, picked) = popover::chip(
        ui,
        &look.style,
        open,
        Which::Stage,
        look_of,
        crate::theme::width::POPOVER,
        |ui| {
            let mut picked = None;
            for (label, stage, meaning) in STAGE_CHOICES {
                let marked = stage == shown.stage_override;
                let row = popover::option_row(ui, &look.style, label, "", marked);
                // Beside the list, so that it covers no other choice.
                let mut tooltip = egui::Tooltip::for_enabled(&row);
                tooltip.popup = tooltip.popup.align(egui::RectAlign::RIGHT_START);
                tooltip.show(|ui| notes::explanation(ui, &look.style, meaning, None));
                if row.clicked() {
                    picked = Some(stage);
                }
            }
            picked
        },
    );
    if !open.is(Which::Stage) {
        let now = if shown.stage_override.is_some() {
            "Set by you. Automatic follows the game again."
        } else {
            "Follows your stock, jobs and orders."
        };
        response.on_hover_ui(|ui| notes::explanation(ui, &look.style, STAGE_MEANING, Some(now)));
    }
    if let Some(stage) = picked.flatten() {
        open.close();
        asked.push(Action::Stage(shown.id, stage));
    }
}

/// Does what one control asked for.
fn apply(page: &mut BuildPage, action: Action, ui: &Ui, cx: &mut Shared) {
    match action {
        Action::Select(id) => page.open_plan(id),
        Action::NewPlan(on) => {
            page.controls = Controls {
                new_plan: on,
                ..Controls::default()
            };
        }
        Action::Create(product) => {
            if let Some(id) = actions::create(product, &page.data.game, cx) {
                page.open_plan(id);
            }
        }
        Action::Rename(id, name) => actions::rename(id, &name, cx),
        Action::Duplicate(id) => {
            if let Some(copy) = actions::duplicate(id, cx) {
                page.open_plan(copy);
            }
        }
        Action::Delete(id) => actions::delete(id, cx),
        Action::Order(ids) => actions::order(&ids, cx),
        Action::Stage(id, stage) => actions::stage(id, stage, cx),
        Action::Plan(change) => {
            if let Some(id) = page.selected {
                page.controls.undo = if change == actions::Change::Reset {
                    actions::sides(id, cx)
                } else {
                    None
                };
                actions::change(id, change, &page.data.game, cx);
                page.changed = true;
            }
        }
        Action::UndoReset => {
            if let Some(sides) = page.controls.undo.take() {
                actions::restore(&sides, cx);
                page.changed = true;
            }
        }
        Action::ReadSkills(id) => {
            setup::read_invention_skills(id, &mut page.reading, cx, ui.ctx());
        }
        Action::OpenSettings(section) => {
            setup::request_section(ui.ctx(), section);
            crate::empty::request(ui.ctx(), crate::rail::Page::Setup);
        }
        Action::Item(type_id) => cx.selection.item = Some(type_id),
        Action::Copy(text, lines) => {
            ui.ctx().copy_text(text);
            cx.notices
                .push(Notice::info(format!("Copied {lines} lines for multibuy.")));
        }
        Action::Update => {
            crate::table::resort_all(ui.ctx());
            let ctx = ui.ctx().clone();
            characters::refresh_all(cx, &ctx, true);
        }
    }
}
