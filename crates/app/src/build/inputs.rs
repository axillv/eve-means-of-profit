//! The price rules a plan can use, and their names.

use mop_market::book::PriceRule;

/// The price rules a player can pick, in the order they are listed.
pub(crate) const PRICE_RULES: [PriceRule; 8] = [
    PriceRule::SellFivePercent,
    PriceRule::LowestSell,
    PriceRule::SellWeightedAverage,
    PriceRule::SellMedian,
    PriceRule::HighestBuy,
    PriceRule::BuyFivePercent,
    PriceRule::BuyWeightedAverage,
    PriceRule::BuyMedian,
];

/// A price rule's name, the same on every page. `WalkSell` is the old code for the default.
pub(crate) const fn rule_name(rule: PriceRule) -> &'static str {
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

#[cfg(test)]
mod tests {
    use mop_market::book::PriceRule;

    use super::{PRICE_RULES, rule_name};

    #[test]
    fn every_price_rule_has_one_name() {
        let expected = [
            (PriceRule::SellFivePercent, "Forge sell 5%"),
            (PriceRule::LowestSell, "Forge sell min"),
            (PriceRule::SellWeightedAverage, "Forge sell average"),
            (PriceRule::SellMedian, "Forge sell median"),
            (PriceRule::HighestBuy, "Forge buy max"),
            (PriceRule::BuyFivePercent, "Forge buy 5%"),
            (PriceRule::BuyWeightedAverage, "Forge buy average"),
            (PriceRule::BuyMedian, "Forge buy median"),
        ];
        assert_eq!(PRICE_RULES, expected.map(|(rule, _)| rule));
        for (rule, name) in expected {
            assert_eq!(rule_name(rule), name, "{rule:?}");
        }
        assert_eq!(rule_name(PriceRule::WalkSell), "Forge sell 5%");
    }
}
