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

/// A price rule in full, as Settings and the value pages name it.
pub(crate) fn price_text(rule: PriceRule) -> &'static str {
    match rule {
        PriceRule::WalkSell | PriceRule::SellFivePercent => "Forge sell, 5% price",
        PriceRule::LowestSell => "Forge sell, cheapest",
        PriceRule::SellWeightedAverage => "Forge sell, weighted average",
        PriceRule::SellMedian => "Forge sell, middle",
        PriceRule::HighestBuy => "Forge buy, highest",
        PriceRule::BuyFivePercent => "Forge buy, 5% price",
        PriceRule::BuyWeightedAverage => "Forge buy, weighted average",
        PriceRule::BuyMedian => "Forge buy, middle",
    }
}

/// A price rule as a chip shows it.
pub(crate) fn price_word(rule: PriceRule) -> &'static str {
    match rule {
        PriceRule::WalkSell | PriceRule::SellFivePercent => "Forge sell 5%",
        PriceRule::LowestSell => "Forge sell cheapest",
        PriceRule::SellWeightedAverage => "Forge sell average",
        PriceRule::SellMedian => "Forge sell middle",
        PriceRule::HighestBuy => "Forge buy highest",
        PriceRule::BuyFivePercent => "Forge buy 5%",
        PriceRule::BuyWeightedAverage => "Forge buy average",
        PriceRule::BuyMedian => "Forge buy middle",
    }
}
