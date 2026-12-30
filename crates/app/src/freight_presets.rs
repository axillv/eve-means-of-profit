//! Well known hauling services, with the rates they publish, that a player can add to a route.

use mop_core::freight::RateCard;
use mop_core::money::Money;
use mop_core::volume::Volume;
use mop_sde::RouteKind;

/// A hauling service the app knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub card: RateCard,
    pub route_kind: RouteKind,
    /// The price as a menu shows it.
    pub price: &'static str,
    /// The tooltip.
    pub tip: &'static str,
}

// Published rates at pushx.net/rates.php, read 29 Dec 2026. The carrier charges per warp, one more
// than the jumps, which `per_jump` with `per_contract` gives. Above 1.5B ISK collateral its rates
// change, and the freighter's rate changes from 31 warps.
pub const PRESETS: [Preset; 2] = [
    Preset {
        name: "PushX",
        card: RateCard {
            per_m3: None,
            per_jump: Some(Money::from_ten_thousandths(15_000_000_000)),
            per_contract: Some(Money::from_ten_thousandths(15_000_000_000)),
            collateral: None,
            minimum: Some(Money::from_ten_thousandths(45_000_000_000)),
            max_m3: Some(Volume::from_ten_thousandths(625_000_000)),
            max_collateral: Some(Money::from_ten_thousandths(15_000_000_000_000)),
        },
        route_kind: RouteKind::HighSecOnly,
        price: "1.5M/warp",
        tip: "Up to 62,500 m³ in high sec. Rates from pushx.net, 29 Dec 2026. Check above 1.5B collateral.",
    },
    Preset {
        name: "PushX Freighter",
        card: RateCard {
            per_m3: None,
            per_jump: Some(Money::from_ten_thousandths(22_500_000_000)),
            per_contract: Some(Money::from_ten_thousandths(22_500_000_000)),
            collateral: None,
            minimum: Some(Money::from_ten_thousandths(45_000_000_000)),
            max_m3: Some(Volume::from_ten_thousandths(9_500_000_000)),
            max_collateral: Some(Money::from_ten_thousandths(15_000_000_000_000)),
        },
        route_kind: RouteKind::HighSecOnly,
        price: "2.25M/warp",
        tip: "Bulk loads up to 950,000 m³ in high sec. Rates from pushx.net, 29 Dec 2026. Check above 1.5B collateral or 30 warps.",
    },
];

#[cfg(test)]
mod tests {
    use mop_core::freight::{CargoLine, FreightError, Packing, quote};

    use super::*;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn one_unit(value: &str) -> [CargoLine; 1] {
        [CargoLine {
            type_id: 34,
            units: 1,
            unit_volume: Volume::parse_decimal("100").expect("a volume"),
            unit_value: isk(value),
        }]
    }

    fn charge(preset: &Preset, jumps: u32) -> Money {
        quote(&preset.card, jumps, &one_unit("1,000,000"), Packing::TopUp)
            .expect("a quote")
            .total
    }

    #[test]
    fn the_courier_charges_per_warp_with_a_least_charge() {
        let [courier, _] = &PRESETS;
        assert_eq!(courier.name, "PushX");
        assert_eq!(charge(courier, 42), isk("64,500,000.00"));
        assert_eq!(charge(courier, 1), isk("4,500,000.00"));
        assert_eq!(charge(courier, 2), isk("4,500,000.00"));
        assert_eq!(courier.route_kind, RouteKind::HighSecOnly);
        assert_eq!(
            courier.card.max_m3,
            Some(Volume::parse_decimal("62500").expect("a volume"))
        );
    }

    #[test]
    fn the_freighter_charges_per_warp_with_a_least_charge() {
        let [_, freighter] = &PRESETS;
        assert_eq!(freighter.name, "PushX Freighter");
        assert_eq!(charge(freighter, 42), isk("96,750,000.00"));
        assert_eq!(charge(freighter, 2), isk("6,750,000.00"));
        assert_eq!(freighter.route_kind, RouteKind::HighSecOnly);
        assert_eq!(
            freighter.card.max_m3,
            Some(Volume::parse_decimal("950000").expect("a volume"))
        );
    }

    #[test]
    fn a_load_over_the_collateral_cap_is_refused() {
        for preset in &PRESETS {
            assert_eq!(preset.card.max_collateral, Some(isk("1,500,000,000.00")));
            quote(
                &preset.card,
                2,
                &one_unit("1,500,000,000.00"),
                Packing::TopUp,
            )
            .expect("a load at the cap");
            assert_eq!(
                quote(
                    &preset.card,
                    2,
                    &one_unit("1,500,000,000.01"),
                    Packing::TopUp
                ),
                Err(FreightError::CannotCarry(34))
            );
        }
    }

    #[test]
    fn every_tip_is_short_and_does_not_repeat_the_name() {
        for preset in &PRESETS {
            assert!(
                preset.tip.split_whitespace().count() <= 25,
                "{}",
                preset.tip
            );
            assert!(!preset.tip.contains(preset.name), "{}", preset.tip);
            assert!(preset.tip.contains("pushx.net"), "{}", preset.tip);
            assert!(preset.tip.contains("29 Dec 2026"), "{}", preset.tip);
        }
    }
}
