//! The Price rules card: the price rule new plans start with, and the price the app values assets
//! and net worth at. Saved at once; plans made later keep the Build rule they start with.

use egui::{RichText, Ui};
use mop_market::book::PriceRule;

use super::parts::{dropdown_with_hover, mute};
use crate::Shared;
use crate::build::inputs::PRICE_RULES;
use crate::kit::cards::dialog_form_card;
use crate::status::Notice;
use crate::theme::{Style, space, text};

/// Width of a price rule dropdown, in points.
const RULE_WIDTH: f32 = 220.0;
/// The hover on the Build rule.
const BUILD_HOVER: &str = "New plans start with this. Existing plans keep their own.";
/// The hover on the Assets, net worth rule.
const VALUE_HOVER: &str = "Changing this re-prices the whole net worth chart.";

/// What the Price rules card keeps between frames.
#[derive(Debug, Default)]
pub(super) struct Panel {
    tried: bool,
    build: Option<PriceRule>,
    value: Option<PriceRule>,
    error: Option<String>,
}

impl Panel {
    /// Reads the store again the next time the section draws.
    pub(super) fn refresh(&mut self) {
        self.tried = false;
        self.build = None;
        self.value = None;
        self.error = None;
    }
}

/// One price rule's name, as this page writes it. `WalkSell` is the old code for the default.
pub(super) fn rule_name(rule: PriceRule) -> &'static str {
    match rule {
        PriceRule::WalkSell | PriceRule::SellFivePercent => "Forge sell 5%",
        PriceRule::LowestSell => "Forge sell min",
        PriceRule::SellWeightedAverage => "Forge sell average",
        PriceRule::SellMedian => "Forge sell median",
        PriceRule::HighestBuy => "Forge buy max",
        PriceRule::BuyFivePercent => "Forge buy 5%",
        PriceRule::BuyWeightedAverage => "Forge buy average",
        PriceRule::BuyMedian => "Forge buy median",
    }
}

/// What a price rule means, in a few words after its dropdown.
fn rule_words(rule: PriceRule) -> &'static str {
    match rule {
        PriceRule::WalkSell | PriceRule::SellFivePercent => "cheapest 5% of sell volume",
        PriceRule::LowestSell => "lowest sell order",
        PriceRule::SellWeightedAverage => "sell average by volume",
        PriceRule::SellMedian => "sell median",
        PriceRule::HighestBuy => "highest buy order",
        PriceRule::BuyFivePercent => "highest 5% of buy volume",
        PriceRule::BuyWeightedAverage => "buy average by volume",
        PriceRule::BuyMedian => "buy median",
    }
}

/// The rule as the page shows it: `WalkSell` reads as the default plan rule.
fn shown_rule(rule: PriceRule) -> PriceRule {
    if rule == PriceRule::WalkSell {
        PriceRule::SellFivePercent
    } else {
        rule
    }
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    if !panel.tried {
        load(panel, cx);
    }
    let style = cx.style;
    if let Some(error) = &panel.error {
        ui.label(
            RichText::new(error.as_str())
                .font(text::BODY.font())
                .color(style.neg),
        );
        return;
    }
    let (Some(build), Some(value)) = (panel.build, panel.value) else {
        return;
    };
    let mut build_pick = None;
    let mut value_pick = None;
    dialog_form_card(ui, &style, "Price rules", |rows| {
        rows.narrow("Build", |ui| {
            let shown = shown_rule(build);
            let picked = rule_dropdown(ui, &style, "Build", shown, BUILD_HOVER);
            ui.add_space(space::M);
            mute(ui, &style, rule_words(build));
            build_pick = picked;
        });
        rows.narrow("Assets, net worth", |ui| {
            let shown = shown_rule(value);
            let picked = rule_dropdown(ui, &style, "Assets, net worth", shown, VALUE_HOVER);
            ui.add_space(space::M);
            mute(ui, &style, rule_words(value));
            value_pick = picked;
        });
    });
    if let Some(picked) = build_pick
        && cx.change_settings(|settings| settings.default_price_rule = picked)
    {
        panel.build = Some(picked);
    }
    if let Some(picked) = value_pick {
        match cx.store.set_value_price(picked) {
            Ok(()) => panel.value = Some(picked),
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not save the value price: {error}"
            ))),
        }
    }
}

/// Reads the two rules once. A failure shows in the card and is not read again until refresh.
fn load(panel: &mut Panel, cx: &mut Shared) {
    panel.tried = true;
    let build = cx
        .store
        .settings()
        .map(|settings| settings.default_price_rule);
    let value = cx.store.value_price();
    match (build, value) {
        (Ok(build), Ok(value)) => {
            panel.build = Some(build);
            panel.value = Some(value);
            panel.error = None;
        }
        (Err(error), _) | (_, Err(error)) => {
            panel.error = Some(format!("Could not read the price rules: {error}"));
        }
    }
}

/// The rule dropdown of one row: its accessible name is the row label and the shown rule.
fn rule_dropdown(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    current: PriceRule,
    hover: &str,
) -> Option<PriceRule> {
    let options = PRICE_RULES.map(|rule| (rule, rule_name(rule).to_owned()));
    dropdown_with_hover(
        ui,
        style,
        label,
        RULE_WIDTH,
        Some(current),
        "",
        &options,
        hover,
    )
}

#[cfg(test)]
mod tests {
    use mop_market::book::PriceRule;

    use super::{PRICE_RULES, rule_name, rule_words, shown_rule};

    #[test]
    fn every_price_rule_has_the_page_name_and_words() {
        let expected = [
            (
                PriceRule::SellFivePercent,
                "Forge sell 5%",
                "cheapest 5% of sell volume",
            ),
            (PriceRule::LowestSell, "Forge sell min", "lowest sell order"),
            (
                PriceRule::SellWeightedAverage,
                "Forge sell average",
                "sell average by volume",
            ),
            (PriceRule::SellMedian, "Forge sell median", "sell median"),
            (PriceRule::HighestBuy, "Forge buy max", "highest buy order"),
            (
                PriceRule::BuyFivePercent,
                "Forge buy 5%",
                "highest 5% of buy volume",
            ),
            (
                PriceRule::BuyWeightedAverage,
                "Forge buy average",
                "buy average by volume",
            ),
            (PriceRule::BuyMedian, "Forge buy median", "buy median"),
        ];
        assert_eq!(PRICE_RULES.len(), expected.len());
        for (rule, name, words) in expected {
            assert_eq!(rule_name(rule), name);
            assert_eq!(rule_words(rule), words);
            assert!(PRICE_RULES.contains(&rule));
        }
    }

    #[test]
    fn walk_sell_reads_as_the_default_plan_rule() {
        assert_eq!(rule_name(PriceRule::WalkSell), "Forge sell 5%");
        assert_eq!(
            rule_words(PriceRule::WalkSell),
            "cheapest 5% of sell volume"
        );
        assert_eq!(shown_rule(PriceRule::WalkSell), PriceRule::SellFivePercent);
        assert_eq!(shown_rule(PriceRule::BuyMedian), PriceRule::BuyMedian);
    }
}
