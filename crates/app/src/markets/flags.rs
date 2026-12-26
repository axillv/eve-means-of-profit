//! One-word tags for hub supply, the bid choice and price movements.

use mop_core::fees::{BrokerFee, instant_sell, sell_order_per_unit};
use mop_core::market_flags::{Flag, Kind};
use mop_store::FeeSettings;
use mop_store::hub_reads::{HubRead, NORMAL_READS};

use crate::kit::marks::Tone;
use crate::orders::rows::grouped;

use super::books::{Book, broker_rate, sales_rate};

/// A one-word tag with its tone and the sentence its hover shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub word: &'static str,
    pub tone: Tone,
    pub hover: String,
}

/// Reads for one hub/item, oldest first; last is current.
pub fn supply(reads: &[HubRead]) -> Option<Tag> {
    let (current, prior) = reads.split_last()?;
    if prior.len() < NORMAL_READS {
        return None;
    }
    let mut listed: Vec<i128> = prior
        .iter()
        .map(|read| i128::from(read.listed_units))
        .collect();
    listed.sort_unstable();
    let middle = listed.len().checked_div(2)?;
    let twice_median = if listed.len().checked_rem(2)? == 1 {
        listed.get(middle)?.checked_mul(2)?
    } else {
        let left = middle.checked_sub(1).and_then(|index| listed.get(index))?;
        left.checked_add(*listed.get(middle)?)?
    };
    let current_units = i128::from(current.listed_units);
    let four_current = current_units.checked_mul(4)?;
    let (word, tone) = if four_current < twice_median {
        ("Dry", Tone::Good)
    } else if current_units > twice_median {
        ("Flooded", Tone::Warn)
    } else {
        return None;
    };
    let usual = u64::try_from(twice_median.checked_div(2)?).ok()?;
    Some(Tag {
        word,
        tone,
        hover: format!(
            "{word}: {} listed, usually {} (from {} reads)",
            grouped(current.listed_units),
            grouped(usual),
            prior.len()
        ),
    })
}

/// Hub bid/ask after fees.
pub fn bid(book: &Book, fees: &FeeSettings) -> Option<Tag> {
    let best_bid = book
        .buy
        .iter()
        .filter(|order| order.units > 0)
        .map(|order| order.price)
        .max()?;
    let ask = book.best_ask?;
    let tax = sales_rate(fees);
    let broker = BrokerFee::Npc(broker_rate(fees));
    let sell_now = instant_sell(best_bid, tax).ok()?.net;
    let list_net = sell_order_per_unit(ask, broker, tax).ok()?.net;
    if sell_now < list_net {
        return None;
    }
    Some(Tag {
        word: "Bid",
        tone: Tone::Good,
        hover: format!(
            "Bid: sell now {}, listing {}",
            sell_now.format_isk(),
            list_net.format_isk()
        ),
    })
}

/// One tag per flag, in order.
pub fn movement_tags(flags: &[Flag]) -> Vec<Tag> {
    flags
        .iter()
        .map(|flag| Tag {
            word: flag.tag(),
            tone: match flag.kind {
                Kind::Spike => Tone::Warn,
                Kind::Dip => Tone::Plain,
            },
            hover: flag.hover(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use mop_core::market_flags::{Limits, Quote, flags};
    use mop_core::money::{Money, Rate};
    use mop_core::trade_route::Order;
    use mop_core::volume::Volume;

    use super::*;

    fn read(listed_units: u64) -> HubRead {
        HubRead {
            hub: 1,
            type_id: 34,
            at: 1_000,
            listed_units,
            seller_count: 1,
            your_7d_units: 0,
            region_7d_units: 0,
        }
    }

    fn reads(listed: &[u64]) -> Vec<HubRead> {
        listed.iter().map(|&units| read(units)).collect()
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an amount")
    }

    fn book(bid: Option<Money>, ask: Option<Money>) -> Book {
        Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
            sold_a_day: None,
            source_sold_a_day: None,
            best_bid: None,
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: bid
                .map(|price| {
                    vec![Order {
                        price,
                        units: 1_000,
                    }]
                })
                .unwrap_or_default(),
            best_ask: ask,
        }
    }

    #[test]
    fn supply_is_dry_below_half_the_usual_listing() {
        let mut short = vec![read(100); 6];
        short.push(read(0));
        assert_eq!(supply(&short), None);

        let mut dry = vec![read(100); 7];
        dry.push(read(49));
        assert_eq!(
            supply(&dry),
            Some(Tag {
                word: "Dry",
                tone: Tone::Good,
                hover: "Dry: 49 listed, usually 100 (from 7 reads)".to_owned(),
            })
        );

        let mut at_limit = vec![read(100); 7];
        at_limit.push(read(50));
        assert_eq!(supply(&at_limit), None);
    }

    #[test]
    fn supply_is_flooded_above_twice_the_usual_listing() {
        let mut normal = vec![read(100); 7];
        normal.push(read(200));
        assert_eq!(supply(&normal), None);

        let mut flooded = vec![read(100); 7];
        flooded.push(read(201));
        assert_eq!(
            supply(&flooded),
            Some(Tag {
                word: "Flooded",
                tone: Tone::Warn,
                hover: "Flooded: 201 listed, usually 100 (from 7 reads)".to_owned(),
            })
        );

        let mut even = reads(&[100, 100, 100, 100, 200, 200, 200, 200]);
        even.push(read(301));
        assert_eq!(
            supply(&even),
            Some(Tag {
                word: "Flooded",
                tone: Tone::Warn,
                hover: "Flooded: 301 listed, usually 150 (from 8 reads)".to_owned(),
            })
        );

        let mut large = vec![read(5_000); 7];
        large.push(read(12_500));
        assert_eq!(
            supply(&large),
            Some(Tag {
                word: "Flooded",
                tone: Tone::Warn,
                hover: "Flooded: 12,500 listed, usually 5,000 (from 7 reads)".to_owned(),
            })
        );
    }

    #[test]
    fn bid_speaks_when_selling_now_beats_listing() {
        let fees = FeeSettings {
            accounting: 0,
            broker_override: Some(Rate::from_ppm(25_000)),
            ..FeeSettings::default()
        };
        let bid_high = Money::from_ten_thousandths(3_600_000_000);
        let ask = Money::from_ten_thousandths(3_700_000_000);
        assert_eq!(
            bid(&book(Some(bid_high), Some(ask)), &fees),
            Some(Tag {
                word: "Bid",
                tone: Tone::Good,
                hover: "Bid: sell now 333,000.00, listing 333,000.00".to_owned(),
            })
        );

        let bid_low = Money::from_ten_thousandths(3_599_990_000);
        assert_eq!(bid(&book(Some(bid_low), Some(ask)), &fees), None);
        assert_eq!(bid(&book(Some(bid_high), None), &fees), None);
    }

    #[test]
    fn bid_uses_the_broker_rate_not_the_order_minimum() {
        let fees = FeeSettings {
            accounting: 5,
            broker_override: Some(Rate::from_ppm(10_000)),
            ..FeeSettings::default()
        };
        // Selling now at 12.00 nets 11.60; listing at 12.50 pays 0.13 broker and 0.42 tax,
        // netting 11.95, so there is no bid hint. A 100.00 ISK order minimum would have
        // made listing look like a loss and wrongly tagged it.
        assert_eq!(
            bid(&book(Some(isk("12.00")), Some(isk("12.50"))), &fees),
            None
        );
    }

    #[test]
    fn movement_tags_cover_a_spike_on_both_sides() {
        let found = flags(
            Quote {
                price: isk("125.00"),
                middle: Some(isk("100.00")),
            },
            Quote {
                price: isk("131.00"),
                middle: Some(isk("100.00")),
            },
            Limits::default(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            movement_tags(&found),
            vec![Tag {
                word: "Spike",
                tone: Tone::Warn,
                hover: "Spike: source 25%, hub 31%".to_owned(),
            }]
        );
    }

    #[test]
    fn movement_tags_cover_a_dip() {
        let found = flags(
            Quote {
                price: isk("100.00"),
                middle: Some(isk("100.00")),
            },
            Quote {
                price: isk("75.00"),
                middle: Some(isk("100.00")),
            },
            Limits::default(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            movement_tags(&found),
            vec![Tag {
                word: "Dip",
                tone: Tone::Plain,
                hover: "Dip: hub 25%".to_owned(),
            }]
        );
    }
}
