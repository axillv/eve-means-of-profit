//! The Prices chip and its popover: the plan's price rule.

use egui::Ui;
use mop_market::book::PriceRule;

use crate::build::actions::{Action, Change};
use crate::build::data::Shown;
use crate::build::page::Look;
use crate::build::popover::{self, Chip, Open, Which};
use crate::build::{PRICE_RULES, price_text, price_word};
use crate::theme::width;

/// The chip's value and whether it warns.
fn value(rule: PriceRule) -> (&'static str, bool) {
    (price_word(rule), false)
}

/// Whether `rule` is the same rule the chip shows, counting the old default as the new one.
fn same_rule(saved: PriceRule, listed: PriceRule) -> bool {
    saved == listed || (saved == PriceRule::WalkSell && listed == PriceRule::SellFivePercent)
}

/// The Prices chip and, while open, the price rules.
pub(super) fn chip(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    open: &mut Open,
    asked: &mut Vec<Action>,
) {
    let (value, warn) = value(shown.price_rule);
    let look_of = Chip {
        label: "Prices",
        value,
        warn,
        small: false,
    };
    let (_, picked) = popover::chip(
        ui,
        &look.style,
        open,
        Which::Prices,
        look_of,
        width::POPOVER,
        |ui| {
            let mut picked = None;
            for rule in PRICE_RULES {
                let marked = same_rule(shown.price_rule, rule);
                if popover::option_row(ui, &look.style, price_text(rule), "", marked).clicked() {
                    picked = Some(rule);
                }
            }
            picked
        },
    );
    if let Some(rule) = picked.flatten() {
        open.close();
        asked.push(Action::Plan(Change::PriceRule(rule)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_price_rule_names_the_chip_without_a_warning() {
        let expected = [
            (PriceRule::WalkSell, "Forge sell 5%"),
            (PriceRule::SellFivePercent, "Forge sell 5%"),
            (PriceRule::LowestSell, "Forge sell cheapest"),
            (PriceRule::SellWeightedAverage, "Forge sell average"),
            (PriceRule::SellMedian, "Forge sell middle"),
            (PriceRule::HighestBuy, "Forge buy highest"),
            (PriceRule::BuyFivePercent, "Forge buy 5%"),
            (PriceRule::BuyWeightedAverage, "Forge buy average"),
            (PriceRule::BuyMedian, "Forge buy middle"),
        ];
        for (rule, word) in expected {
            assert_eq!(value(rule), (word, false));
        }
    }

    #[test]
    fn the_old_default_rule_marks_the_listed_default() {
        assert!(same_rule(
            PriceRule::SellFivePercent,
            PriceRule::SellFivePercent
        ));
        assert!(same_rule(PriceRule::WalkSell, PriceRule::SellFivePercent));
        assert!(!same_rule(
            PriceRule::LowestSell,
            PriceRule::SellFivePercent
        ));
        assert!(!same_rule(PriceRule::WalkSell, PriceRule::LowestSell));
    }
}
