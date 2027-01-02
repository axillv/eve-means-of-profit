//! The hub card: one trade hub's seven-day sales, fees and net, its settings button and its
//! Buy, Sell, Budget and Cargo chips.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use egui::{Context, FontId, Rect, Sense, TextStyle, Ui, pos2, vec2};
use mop_core::money::Money;
use mop_core::volume::Volume;

use crate::kit::cards::{Setup, setup_card};
use crate::kit::controls::{ChipState, chip};
use crate::kit::fmt::{self, Separators, short};
use crate::kit::frame::{Pair, ValueTone};
use crate::kit::numbers;
use crate::kit::presets::{PresetEvent, Presets, preset_chip_showing};
use crate::theme::{Style, height, space, text};

/// Ten-thousandths in one whole m³ or ISK.
const TEN_THOUSANDTHS_PER_UNIT: i64 = 10_000;

/// What the player did on the hub card this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Action {
    /// Nothing on the card was clicked.
    #[default]
    None,
    /// The Buy chip was clicked.
    Buy,
    /// The Sell chip was clicked.
    Sell,
    /// One of the preset numbers changed.
    PresetsChanged,
    /// The Hub settings button was clicked.
    HubSettings,
    /// The player asked for the presets list.
    EditPresets,
}

/// One character's share of the hub's seven-day numbers.
#[derive(Debug, Clone, Copy)]
pub struct CharacterShare<'a> {
    /// The character's name.
    pub name: &'a str,
    /// The character's sales, or `None` when its wallet was not read.
    pub sales: Option<Money>,
    /// The character's fees, or `None` when its wallet was not read.
    pub fees: Option<Money>,
    /// The character's net, or `None` when its wallet was not read.
    pub net: Option<Money>,
}

/// One of the three seven-day numbers the card shows and explains on hover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    /// Seven-day sales.
    Sales,
    /// Seven-day fees.
    Fees,
    /// Seven-day net: sales minus fees, before the cost of goods.
    Net,
}

impl Number {
    /// The label the card and its hover text use.
    fn label(self) -> &'static str {
        match self {
            Self::Sales => "7d sales",
            Self::Fees => "7d fees",
            Self::Net => "7d net",
        }
    }

    /// This number as `card` holds it.
    fn own(self, card: &Card<'_>) -> Option<Money> {
        match self {
            Self::Sales => card.sales,
            Self::Fees => card.fees,
            Self::Net => card.net,
        }
    }

    /// This number as `character` holds it.
    fn share(self, character: &CharacterShare<'_>) -> Option<Money> {
        match self {
            Self::Sales => character.sales,
            Self::Fees => character.fees,
            Self::Net => character.net,
        }
    }
}

/// Everything the hub card draws for one trade hub.
#[derive(Debug, Clone, Copy)]
pub struct Card<'a> {
    /// The hub's name.
    pub name: &'a str,
    /// The station the hub buys from.
    pub source: &'a str,
    /// Seven-day sales, or `None` when not every character's wallet is held.
    pub sales: Option<Money>,
    /// Seven-day fees paid at this hub, or `None` when not every character's wallet is held.
    pub fees: Option<Money>,
    /// Seven-day net: sales minus fees, or `None` when not every character's wallet is held.
    pub net: Option<Money>,
    /// Fees of these days that could not be tied to one station.
    pub unmatched_fees: Option<Money>,
    /// The seller's skills block shown in the 7d fees hover, when known.
    pub fee_skills: Option<&'a str>,
    /// The fee bill: each fee's label and amount.
    pub fee_bill: &'a [(&'a str, Money)],
    /// Each character's share of the numbers.
    pub characters: &'a [CharacterShare<'a>],
    /// The Buy chip's value.
    pub buy: &'a str,
    /// The Sell chip's value.
    pub sell: &'a str,
    /// The cargo as text when it is not a whole number of m³, which no preset can show.
    pub cargo_exact: Option<&'a str>,
    /// The budget as text when it is not a whole number of ISK.
    pub budget_exact: Option<&'a str>,
}

/// A pending amount as short text, or an em dash when the wallets were not all read.
fn amount_text(amount: Option<Money>, sep: Separators) -> String {
    amount.map_or_else(|| fmt::MISSING.to_owned(), |amount| short(amount, sep))
}

/// The width of `text` in `font`.
fn measure(ui: &Ui, style: &Style, text: &str, font: FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, style.text)
        .size()
        .x
}

/// The action a preset chip event asks for.
fn preset_action(event: PresetEvent) -> Option<Action> {
    match event {
        PresetEvent::None => None,
        PresetEvent::Changed => Some(Action::PresetsChanged),
        PresetEvent::EditPresets => Some(Action::EditPresets),
    }
}

/// The exact cargo text when the volume is not a whole m³, else `None`.
pub fn cargo_exact(volume: Volume, ctx: &Context) -> Option<String> {
    if volume
        .ten_thousandths()
        .checked_rem(TEN_THOUSANDTHS_PER_UNIT)
        == Some(0)
    {
        return None;
    }
    let sep = numbers::style(ctx).separators;
    Some(format!("{} m³", grouped_plain(&volume.to_plain(), sep)))
}

/// The exact budget text when the budget is not a whole number of ISK, else `None`.
pub fn budget_exact(budget: Option<Money>, ctx: &Context) -> Option<String> {
    let budget = budget?;
    if budget
        .ten_thousandths()
        .checked_rem(TEN_THOUSANDTHS_PER_UNIT)
        == Some(0)
    {
        return None;
    }
    let sep = numbers::style(ctx).separators;
    Some(grouped_plain(&budget.to_plain(), sep))
}

/// Writes an ungrouped exact decimal with the player's separators.
fn grouped_plain(plain: &str, sep: Separators) -> String {
    let (whole, fraction) = plain.split_once('.').unwrap_or((plain, ""));
    let negative = whole.starts_with('-');
    let digits = whole.strip_prefix('-').unwrap_or(whole);
    let len = digits.len();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0
            && len
                .checked_sub(index)
                .is_some_and(|left| left.is_multiple_of(3))
        {
            out.push(sep.group());
        }
        out.push(digit);
    }
    if !fraction.is_empty() {
        out.push(sep.decimal());
        out.push_str(fraction);
    }
    out
}

/// Draws the hub card: the hub's name and source, its three seven-day numbers, the Hub settings
/// button and the Buy, Sell, Budget and Cargo chips. Returns what the player clicked.
pub fn show(
    ui: &mut Ui,
    style: &Style,
    card: &Card<'_>,
    budget: &mut Presets,
    cargo: &mut Presets,
    freight: &mut dyn FnMut(&mut Ui),
) -> Action {
    let sep = numbers::style(ui.ctx()).separators;
    let top = ui.cursor().min;
    let width = ui.available_width();
    let sales = amount_text(card.sales, sep);
    let fees = amount_text(card.fees, sep);
    let net = amount_text(card.net, sep);
    let pairs = [
        Pair {
            label: Number::Sales.label(),
            value: sales.as_str(),
            tone: ValueTone::Plain,
        },
        Pair {
            label: Number::Fees.label(),
            value: fees.as_str(),
            tone: ValueTone::Plain,
        },
        Pair {
            label: Number::Net.label(),
            value: net.as_str(),
            tone: ValueTone::Plain,
        },
    ];
    let source = card.source;
    let from = format!("from {source}");
    let mut action = Action::None;
    let clicked = setup_card(
        ui,
        style,
        Setup {
            name: card.name,
            from: Some(&from),
            numbers: &pairs,
            button: Some("Hub settings"),
        },
        |ui| {
            if chip(ui, style, "Buy", card.buy, ChipState::Plain).clicked() {
                action = Action::Buy;
            }
            if chip(ui, style, "Sell", card.sell, ChipState::Plain).clicked() {
                action = Action::Sell;
            }
            if let Some(next) = preset_action(preset_chip_showing(
                ui,
                style,
                "Budget",
                budget,
                card.budget_exact,
            )) {
                action = next;
            }
            if let Some(next) = preset_action(preset_chip_showing(
                ui,
                style,
                "Cargo",
                cargo,
                card.cargo_exact,
            )) {
                action = next;
            }
            freight(ui);
        },
    );
    let body = text::BODY.font();
    let button = measure(
        ui,
        style,
        "Hub settings",
        TextStyle::Button.resolve(ui.style()),
    ) + 2.0 * space::M;
    let mut right = top.x + width - space::L - button - space::M;
    let y = top.y + space::M;
    let numbers = [
        (Number::Net, net.as_str()),
        (Number::Fees, fees.as_str()),
        (Number::Sales, sales.as_str()),
    ];
    for (index, (number, value)) in numbers.into_iter().enumerate() {
        let label = number.label();
        let pair_width = measure(ui, style, label, body.clone())
            + space::S
            + measure(ui, style, value, body.clone());
        let rect = Rect::from_min_size(
            pos2(right - pair_width, y),
            vec2(pair_width, height::CONTROL),
        );
        ui.interact(rect, ui.id().with((card.name, index)), Sense::hover())
            .on_hover_text(number_hover(number, card, sep));
        right -= pair_width + space::XL;
    }
    if clicked {
        return Action::HubSettings;
    }
    action
}

/// The hover text of one seven-day number: its total, each character's share, the fees that could
/// not be tied to a station, the fee bill, and the note when a wallet was not read.
pub fn number_hover(number: Number, card: &Card<'_>, sep: Separators) -> String {
    let label = number.label();
    let mut text = format!("{label} by character");
    for character in card.characters {
        let name = character.name;
        let value = amount_text(number.share(character), sep);
        text.push_str(&format!("\n{name}: {value}"));
    }
    if matches!(number, Number::Fees | Number::Net)
        && let Some(unmatched) = card.unmatched_fees
        && unmatched > Money::ZERO
    {
        let value = short(unmatched, sep);
        text.push_str(&format!("\n\nNot tied to a market: {value}"));
    }
    if number == Number::Fees
        && let Some(skills) = card.fee_skills
    {
        text.push_str("\n\n");
        text.push_str(skills);
    }
    if number == Number::Fees && !card.fee_bill.is_empty() {
        text.push_str("\n\nFee bill");
        for &(label, amount) in card.fee_bill {
            let value = short(amount, sep);
            text.push_str(&format!("\n{label}: {value}"));
        }
    }
    if number.own(card).is_none() {
        text.push_str("\n\nSome wallets have not been read yet.");
    }
    text
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use egui::{Pos2, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    use super::*;
    use crate::kit::presets::{Choice, Preset, Unit};

    fn whole_isk(amount: i64) -> Money {
        Money::from_ten_thousandths(amount * 10_000)
    }

    fn budget_presets() -> Presets {
        Presets {
            unit: Unit::Isk,
            list: vec![Preset {
                name: "500M".to_owned(),
                value: 500_000_000,
            }],
            default: 0,
            chosen: Choice::Preset(0),
        }
    }

    fn cargo_presets() -> Presets {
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

    fn sample_card<'a>() -> Card<'a> {
        Card {
            name: "Amamake Keepstar",
            source: "Jita 4-4",
            sales: Some(whole_isk(186_400_000)),
            fees: Some(whole_isk(4_100_000)),
            net: Some(whole_isk(182_300_000)),
            unmatched_fees: None,
            fee_skills: None,
            fee_bill: &[],
            characters: &[],
            buy: "Sell orders",
            sell: "into buy orders",
            cargo_exact: None,
            budget_exact: None,
        }
    }

    fn labels<S>(harness: &Harness<'_, S>) -> Vec<String> {
        harness
            .root()
            .children_recursive()
            .filter_map(|node| {
                let node = node.accesskit_node();
                node.label().or_else(|| node.value())
            })
            .collect()
    }

    fn new_labels(before: &[String], now: &[String]) -> Vec<String> {
        let count = |list: &[String], label: &str| {
            list.iter().filter(|text| text.as_str() == label).count()
        };
        let mut found = Vec::new();
        for label in now {
            if count(now, label) > count(before, label) && !found.contains(label) {
                found.push(label.clone());
            }
        }
        found
    }

    fn hover_tip<S>(harness: &mut Harness<'_, S>, at: Pos2) -> Vec<String> {
        let before = labels(harness);
        harness.hover_at(at);
        for _ in 0..8 {
            harness.step();
            let now = labels(harness);
            if !new_labels(&before, &now).is_empty() {
                harness.step();
                let now = labels(harness);
                return new_labels(&before, &now);
            }
        }
        Vec::new()
    }

    #[test]
    fn the_card_shows_its_name_numbers_and_chips() {
        let style = Style::eve_dense();
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let budget = Rc::new(RefCell::new(budget_presets()));
        let cargo = Rc::new(RefCell::new(cargo_presets()));
        let budget_out = Rc::clone(&budget);
        let cargo_out = Rc::clone(&cargo);
        let mut harness = Harness::builder()
            .with_size(vec2(780.0, 260.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if !ready_out.replace(true) {
                    return;
                }
                let card = sample_card();
                let mut budget = budget_out.borrow_mut();
                let mut cargo = cargo_out.borrow_mut();
                show(ui, &style, &card, &mut budget, &mut cargo, &mut |_| {});
            });
        harness.run_steps(2);
        for label in [
            "Amamake Keepstar",
            "from Jita 4-4",
            "7d sales",
            "186.4M",
            "7d fees",
            "4.1M",
            "7d net",
            "182.3M",
            "Hub settings",
            "Buy Sell orders",
            "Sell into buy orders",
            "Budget 500M",
            "Cargo 62,500 m³",
        ] {
            assert!(harness.query_by_label(label).is_some(), "{label}");
        }
        for label in labels(&harness) {
            assert!(!label.contains("Profit"), "unexpected profit text: {label}");
        }
    }

    #[test]
    fn choosing_a_cargo_preset_changes_only_that_cards_cargo() {
        let style = Style::eve_dense();
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let budget = Rc::new(RefCell::new(budget_presets()));
        let cargo = Rc::new(RefCell::new(cargo_presets()));
        let mut second_cargo = cargo_presets();
        second_cargo.chosen = Choice::Preset(0);
        let second_cargo = Rc::new(RefCell::new(second_cargo));
        let action = Rc::new(Cell::new(Action::None));
        let budget_out = Rc::clone(&budget);
        let cargo_out = Rc::clone(&cargo);
        let second_out = Rc::clone(&second_cargo);
        let action_out = Rc::clone(&action);
        let mut harness = Harness::builder()
            .with_size(vec2(780.0, 300.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if !ready_out.replace(true) {
                    return;
                }
                let first = sample_card();
                let mut budget = budget_out.borrow_mut();
                let mut cargo = cargo_out.borrow_mut();
                let first_action = show(ui, &style, &first, &mut budget, &mut cargo, &mut |_| {});
                let second = Card {
                    name: "Rens",
                    ..first
                };
                let mut second_cargo = second_out.borrow_mut();
                let second_action = show(
                    ui,
                    &style,
                    &second,
                    &mut budget,
                    &mut second_cargo,
                    &mut |_| {},
                );
                let next = if first_action == Action::None {
                    second_action
                } else {
                    first_action
                };
                if next != Action::None {
                    action_out.set(next);
                }
            });
        harness.run_steps(2);
        harness.get_by_label("Cargo 62,500 m³").click();
        harness.run_steps(2);
        harness.get_by_label("JF").click();
        harness.run_steps(2);
        assert_eq!(action.get(), Action::PresetsChanged);
        assert_eq!(cargo.borrow().chosen, Choice::Preset(2));
        assert_eq!(*budget.borrow(), budget_presets());
        assert_eq!(*second_cargo.borrow(), {
            let mut expected = cargo_presets();
            expected.chosen = Choice::Preset(0);
            expected
        });
    }

    #[test]
    fn the_hub_settings_button_and_buy_and_sell_chips_report_their_actions() {
        let style = Style::eve_dense();
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let action = Rc::new(Cell::new(Action::None));
        let action_out = Rc::clone(&action);
        let mut harness = Harness::builder()
            .with_size(vec2(780.0, 260.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if !ready_out.replace(true) {
                    return;
                }
                let card = sample_card();
                let mut budget = budget_presets();
                let mut cargo = cargo_presets();
                let next = show(ui, &style, &card, &mut budget, &mut cargo, &mut |_| {});
                if next != Action::None {
                    action_out.set(next);
                }
            });
        harness.run_steps(2);
        harness.get_by_label("Hub settings").click();
        harness.run_steps(2);
        assert_eq!(action.get(), Action::HubSettings);

        harness.get_by_label("Buy Sell orders").click();
        harness.run_steps(2);
        assert_eq!(action.get(), Action::Buy);

        harness.get_by_label("Sell into buy orders").click();
        harness.run_steps(2);
        assert_eq!(action.get(), Action::Sell);
    }

    #[test]
    fn the_fees_hover_adds_the_seller_skills_before_the_fee_bill() {
        let mut card = sample_card();
        let skills = "Skills: Kessa Dorn (Best skilled)\n\
            Accounting V, Broker Relations V\n\
            Amarr Empire 2.00, Emperor Family 0.00";
        card.fee_skills = Some(skills);
        let characters = [CharacterShare {
            name: "Kessa Dorn",
            sales: Some(whole_isk(3_200_000)),
            fees: Some(whole_isk(3_200_000)),
            net: None,
        }];
        let bill = [("Sales tax", whole_isk(2_700_000))];
        card.characters = &characters;
        card.fee_bill = &bill;
        assert_eq!(
            number_hover(Number::Fees, &card, Separators::CommaDot),
            "7d fees by character\nKessa Dorn: 3.2M\n\n\
             Skills: Kessa Dorn (Best skilled)\n\
             Accounting V, Broker Relations V\n\
             Amarr Empire 2.00, Emperor Family 0.00\n\n\
             Fee bill\nSales tax: 2.7M"
        );
        assert_eq!(
            number_hover(Number::Sales, &card, Separators::CommaDot),
            "7d sales by character\nKessa Dorn: 3.2M",
            "the skills are only on the 7d fees hover"
        );
    }

    #[test]
    fn the_net_hover_names_unmatched_fees_only_when_above_zero() {
        let mut card = sample_card();
        card.unmatched_fees = Some(whole_isk(1_000_000));
        assert!(
            number_hover(Number::Net, &card, Separators::CommaDot)
                .ends_with("\n\nNot tied to a market: 1M")
        );
        assert!(
            number_hover(Number::Fees, &card, Separators::CommaDot)
                .contains("\n\nNot tied to a market: 1M")
        );
        card.unmatched_fees = Some(Money::ZERO);
        assert!(
            !number_hover(Number::Net, &card, Separators::CommaDot)
                .contains("Not tied to a market")
        );
        card.unmatched_fees = None;
        assert!(
            !number_hover(Number::Net, &card, Separators::CommaDot)
                .contains("Not tied to a market")
        );
    }

    #[test]
    fn a_missing_wallet_shows_a_dash_and_says_so_in_the_hover() {
        let style = Style::eve_dense();
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let mut card = sample_card();
        card.sales = None;
        let mut harness = Harness::builder()
            .with_size(vec2(780.0, 260.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if !ready_out.replace(true) {
                    return;
                }
                let mut budget = budget_presets();
                let mut cargo = cargo_presets();
                show(ui, &style, &card, &mut budget, &mut cargo, &mut |_| {});
            });
        harness.run_steps(2);
        assert_eq!(harness.query_all_by_label("–").count(), 1);
        let at = harness.get_by_label("7d sales").rect().center();
        let tips = hover_tip(&mut harness, at);
        assert!(
            tips.iter()
                .any(|tip| tip.ends_with("\n\nSome wallets have not been read yet.")),
            "{tips:?}"
        );
    }

    #[test]
    fn the_fees_hover_lists_characters_and_the_fee_bill() {
        let style = Style::eve_dense();
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let mut card = sample_card();
        let characters = [
            CharacterShare {
                name: "Axillv",
                sales: Some(whole_isk(13_000_000)),
                fees: Some(whole_isk(3_200_000)),
                net: None,
            },
            CharacterShare {
                name: "Rin",
                sales: Some(whole_isk(8_300_000)),
                fees: Some(whole_isk(900_000)),
                net: None,
            },
        ];
        let bill = [
            ("Sales tax", whole_isk(2_700_000)),
            ("Broker fee", whole_isk(1_400_000)),
        ];
        card.characters = &characters;
        card.fee_bill = &bill;
        assert_eq!(
            number_hover(Number::Sales, &card, Separators::CommaDot),
            "7d sales by character\nAxillv: 13M\nRin: 8.3M"
        );
        let mut harness = Harness::builder()
            .with_size(vec2(780.0, 260.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if !ready_out.replace(true) {
                    return;
                }
                let mut budget = budget_presets();
                let mut cargo = cargo_presets();
                show(ui, &style, &card, &mut budget, &mut cargo, &mut |_| {});
            });
        harness.run_steps(2);
        let at = harness.get_by_label("7d fees").rect().center();
        let tips = hover_tip(&mut harness, at);
        assert_eq!(
            tips,
            vec![
                "7d fees by character\nAxillv: 3.2M\nRin: 900,000\n\nFee bill\nSales tax: 2.7M\nBroker fee: 1.4M"
            ]
        );
    }
}
