//! Spike and Dip flags for a market row: each side's price against its own region's 30-day
//! middle.
//!
//! Every flag carries the sides that moved and by what percent; the words live here.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use crate::decimal::div_round;
use crate::money::{Money, Rate};

/// How far over or under its middle a price must be to earn a flag.
pub const DEFAULT_LIMIT: Rate = Rate::from_ppm(200_000);

/// Which side of the trade a price is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Source,
    Hub,
}

impl Side {
    /// The side's word in a hover sentence.
    pub fn word(self) -> &'static str {
        match self {
            Side::Source => "source",
            Side::Hub => "hub",
        }
    }
}

/// Whether a price is far over or far under its middle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Spike,
    Dip,
}

impl Kind {
    /// The kind's word, as the tag and hover show it.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Spike => "Spike",
            Kind::Dip => "Dip",
        }
    }
}

/// How far a side has to move to earn each kind of flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub spike: Rate,
    pub dip: Rate,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            spike: DEFAULT_LIMIT,
            dip: DEFAULT_LIMIT,
        }
    }
}

/// One side's chosen price and its region's 30-day middle, when history is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    pub price: Money,
    pub middle: Option<Money>,
}

/// One side that moved past its limit, and the percent it moved by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    pub side: Side,
    pub percent: i64,
}

/// One kind of flag with the sides that earned it, in Source then Hub order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flag {
    pub kind: Kind,
    pub moved: Vec<Moved>,
}

impl Flag {
    /// The tag the row shows.
    pub fn tag(&self) -> &'static str {
        self.kind.word()
    }

    /// The sentence shown on hover: `"Spike: source 25%, hub 31%"`.
    pub fn hover(&self) -> String {
        let parts: Vec<String> = self
            .moved
            .iter()
            .map(|moved| format!("{} {}%", moved.side.word(), moved.percent))
            .collect();
        format!("{}: {}", self.tag(), parts.join(", "))
    }
}

/// The flags the prices earn, a Spike first then a Dip, at most one of each kind.
pub fn flags(source: Quote, hub: Quote, limits: Limits) -> Vec<Flag> {
    let mut found = Vec::new();
    for (kind, limit) in [(Kind::Spike, limits.spike), (Kind::Dip, limits.dip)] {
        let mut moved = Vec::new();
        for (side, quote) in [(Side::Source, source), (Side::Hub, hub)] {
            if let Some(side_moved) = moved_side(side, quote, limit, kind) {
                moved.push(side_moved);
            }
        }
        if !moved.is_empty() {
            found.push(Flag { kind, moved });
        }
    }
    found
}

/// One side's move past the limit, or `None` when it is quiet or does not count.
fn moved_side(side: Side, quote: Quote, limit: Rate, kind: Kind) -> Option<Moved> {
    let middle = quote.middle?;
    if middle <= Money::ZERO {
        return None;
    }
    let price = i128::from(quote.price.ten_thousandths());
    let middle = i128::from(middle.ten_thousandths());
    let away = match kind {
        Kind::Spike => price.checked_sub(middle)?,
        Kind::Dip => middle.checked_sub(price)?,
    };
    if away <= 0 {
        return None;
    }
    let moved = away.checked_mul(1_000_000)?;
    let limit = middle.checked_mul(i128::from(limit.ppm()))?;
    if moved <= limit {
        return None;
    }
    let percent = div_round(away.checked_mul(100)?, middle)?;
    let percent = i64::try_from(percent).ok()?;
    Some(Moved { side, percent })
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_LIMIT, Flag, Kind, Limits, Moved, Quote, Side, flags};
    use crate::money::{Money, Rate};

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an amount")
    }

    fn quote(price: &str, middle: Option<&str>) -> Quote {
        Quote {
            price: isk(price),
            middle: middle.map(isk),
        }
    }

    #[test]
    fn a_source_spike_is_one_flag() {
        let found = flags(
            quote("125.00", Some("100.00")),
            quote("100.00", Some("100.00")),
            Limits::default(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tag(), "Spike");
        assert_eq!(found[0].hover(), "Spike: source 25%");
        assert_eq!(found[0].kind, Kind::Spike);
        assert_eq!(
            found[0].moved,
            vec![Moved {
                side: Side::Source,
                percent: 25
            }]
        );
    }

    #[test]
    fn a_hub_dip_is_one_flag() {
        let found = flags(
            quote("100.00", Some("100.00")),
            quote("75.00", Some("100.00")),
            Limits::default(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tag(), "Dip");
        assert_eq!(found[0].hover(), "Dip: hub 25%");
        assert_eq!(found[0].kind, Kind::Dip);
        assert_eq!(
            found[0].moved,
            vec![Moved {
                side: Side::Hub,
                percent: 25
            }]
        );
    }

    #[test]
    fn both_sides_moved_make_one_tag() {
        let found = flags(
            quote("125.00", Some("100.00")),
            quote("131.00", Some("100.00")),
            Limits::default(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0],
            Flag {
                kind: Kind::Spike,
                moved: vec![
                    Moved {
                        side: Side::Source,
                        percent: 25
                    },
                    Moved {
                        side: Side::Hub,
                        percent: 31
                    }
                ]
            }
        );
        assert_eq!(found[0].hover(), "Spike: source 25%, hub 31%");
    }

    #[test]
    fn exactly_the_limit_and_missing_or_zero_middles_are_quiet() {
        assert!(
            flags(
                quote("120.00", Some("100.00")),
                quote("100.00", Some("100.00")),
                Limits::default(),
            )
            .is_empty(),
            "exactly twenty percent over is quiet"
        );
        assert!(
            flags(
                quote("100.00", Some("100.00")),
                quote("80.00", Some("100.00")),
                Limits::default(),
            )
            .is_empty(),
            "exactly twenty percent under is quiet"
        );
        assert!(
            flags(
                quote("200.00", Some("0")),
                quote("200.00", None),
                Limits::default(),
            )
            .is_empty(),
            "no positive middle means no flag"
        );
    }

    #[test]
    fn custom_limits_move_the_threshold() {
        let source = quote("115.00", Some("100.00"));
        let hub = quote("100.00", Some("100.00"));
        assert!(flags(source, hub, Limits::default()).is_empty());
        let found = flags(
            source,
            hub,
            Limits {
                spike: Rate::from_ppm(100_000),
                dip: DEFAULT_LIMIT,
            },
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, Kind::Spike);
        assert_eq!(found[0].hover(), "Spike: source 15%");
    }
}
