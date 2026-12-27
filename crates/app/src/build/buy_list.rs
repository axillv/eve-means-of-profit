//! The buy list of a plan: what to buy, what each line costs, and what each freight service on the
//! plan's route charges to carry it. Nothing here draws.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::BTreeMap;

use mop_core::buylist::{BuyInput, BuyList, BuyListError, Delivered, LinePrice, buy_list};
use mop_core::format::group_thousands;
use mop_core::freight::{CargoLine, Contract, FreightError, FreightQuote, RateCard, quote};
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::plan::{BuyLine, Plan};
use mop_market::fuzzwork::{Refresh, Side};

use super::invention::InventionLine;
use super::prices::{self, Manual, OutOfRange, Outcome, age_text, failure_text};
use super::sources::Sources;
use super::state::{Loaded, push_error, type_name};
use crate::Shared;
use crate::status::Notice;

/// Why a buy list has no totals.
const TOO_LARGE: &str = "the buy list does not add up: an amount does not fit the supported range";

/// One freight service on the plan's route, with its quote or the reason it has none.
pub(crate) struct Offer {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) outcome: Result<FreightQuote, String>,
    card: RateCard,
}

/// What the table shows beyond a row's own numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct View {
    /// The live price per unit, when the file has one for the item on the rule's side.
    pub(crate) live: Option<Money>,
    /// When the live price was published.
    pub(crate) live_at: Option<i64>,
    /// The price the player typed, which the line uses in place of the live one.
    pub(crate) typed: Option<Manual>,
    /// Which side of the market has no orders, or why no price exists.
    pub(crate) missing: Option<&'static str>,
}

/// A buy list worked out, with its freight.
pub(crate) struct Bought {
    pub(crate) list: BuyList,
    pub(crate) views: BTreeMap<TypeId, View>,
    pub(crate) offers: Vec<Offer>,
    /// The offer that is charged, by its place in `offers`.
    pub(crate) chosen: Option<usize>,
    pub(crate) delivered: Delivered,
    /// What the totals leave out, one line each.
    pub(crate) missing: Vec<String>,
}

/// Works out the buy list of a plan: the plan's lines with the datacores and decryptors of its
/// inventions, the services on its route, and what it all costs delivered.
pub(crate) fn work(
    loaded: &Loaded,
    sources: &Sources,
    plan: &Plan,
    invention: &[InventionLine],
    left_out: &[String],
    cx: &mut Shared,
    now: i64,
) -> Result<Bought, String> {
    let (inputs, views) =
        buy_inputs(loaded, sources, plan, invention, cx).ok_or_else(|| TOO_LARGE.to_owned())?;
    let list = buy_list(inputs).map_err(|BuyListError::Overflow| TOO_LARGE.to_owned())?;
    let offers = offers(loaded, sources, &list.cargo(), cx);
    let chosen = chosen(loaded.record.service, &offers);
    let none = FreightQuote {
        contracts: Vec::new(),
        total: Money::ZERO,
    };
    let charged = if loaded.record.route.is_none() {
        Some(&none)
    } else {
        chosen
            .and_then(|index| offers.get(index))
            .and_then(|offer| offer.outcome.as_ref().ok())
    };
    let delivered = list
        .delivered(charged)
        .map_err(|BuyListError::Overflow| TOO_LARGE.to_owned())?;
    let mut missing: Vec<String> = list
        .rows
        .iter()
        .filter(|row| list.incomplete.contains(&row.type_id))
        .map(|row| match (&row.price, row.volume) {
            (LinePrice::Thin { available, .. }, _) => {
                format!("{}: only {available} on market", row.name)
            }
            (LinePrice::Missing, _) => format!("{}: no price", row.name),
            (LinePrice::Priced { .. }, _) => format!("{}: no volume", row.name),
        })
        .collect();
    missing.extend(left_out.iter().cloned());
    if charged.is_none() && !list.cargo().is_empty() {
        missing.push(match chosen.and_then(|index| offers.get(index)) {
            Some(offer) => match &offer.outcome {
                Err(reason) => format!("Freight: {} {reason}", offer.name),
                Ok(_) => "Freight not counted".to_owned(),
            },
            None => "Freight: no service on this route".to_owned(),
        });
    }
    // A price older than a day still counts, so it is named only beside what is left out.
    if let Some(at) = list.oldest_priced_at
        && now.saturating_sub(at) > prices::OLD_SECS
        && !missing.is_empty()
    {
        missing.push("Prices over a day old".to_owned());
    }
    Ok(Bought {
        list,
        views,
        offers,
        chosen,
        delivered,
        missing,
    })
}

/// The rate card of the service the buy list is charged at: none when the plan has no route. The
/// build-or-buy decision reads it, so a bought part's freight is the one the buy list charges.
pub(crate) fn chosen_card(
    loaded: &Loaded,
    sources: &Sources,
    plan: &Plan,
    invention: &[InventionLine],
    cx: &mut Shared,
) -> Result<Option<RateCard>, String> {
    if loaded.record.route.is_none() {
        return Ok(None);
    }
    let (inputs, _) =
        buy_inputs(loaded, sources, plan, invention, cx).ok_or_else(|| TOO_LARGE.to_owned())?;
    let list = buy_list(inputs).map_err(|BuyListError::Overflow| TOO_LARGE.to_owned())?;
    let offers = offers(loaded, sources, &list.cargo(), cx);
    let chosen = chosen(loaded.record.service, &offers);
    Ok(chosen
        .and_then(|index| offers.into_iter().nth(index))
        .map(|offer| offer.card))
}

/// Shows what the refreshes answered since the last call: a failure always, and a too-soon answer
/// through [`too_soon_notice`].
pub(crate) fn show_outcomes(cx: &mut Shared) {
    let now = (cx.clock)();
    for Outcome { explicit, result } in cx.market.take_outcomes() {
        match result {
            Err(error) => push_error(&mut cx.notices, failure_text(&error)),
            Ok(refresh) => {
                let published = cx.market.published_at();
                if let Some(text) = too_soon_notice(explicit, &refresh, published, now) {
                    cx.notices.push(Notice::info(text));
                }
            }
        }
    }
}

/// The notice for a refresh the market answered as too soon. It is shown only when the player asked
/// for the refresh: a timer refresh that is too soon stays quiet. `published` is when the file held
/// was made.
pub(crate) fn too_soon_notice(
    explicit: bool,
    refresh: &Refresh,
    published: Option<i64>,
    now: i64,
) -> Option<String> {
    let Refresh::TooSoon { next_at } = refresh else {
        return None;
    };
    if !explicit {
        return None;
    }
    // A floor at 0 is meant here: a publish time after `now` (clock skew) shows as an age of zero.
    let age = published.map_or(0, |at| now.saturating_sub(at));
    Some(format!(
        "Prices are {} old; next refresh in {}",
        age_text(age),
        // A floor at 0 is meant here: a refresh time already past shows as zero seconds left.
        age_text(next_at.saturating_sub(now)),
    ))
}

/// Adds the datacores and decryptors of the whole attempts of every invented part to the plan's
/// buy lines. Equal types from several parts share one line. Stock the plan did not use covers the
/// added amount. `None` when the amounts do not fit the supported range.
fn with_invention(
    lines: &[BuyLine],
    invention: &[InventionLine],
    unused_stock: &[(TypeId, u64)],
) -> Option<Vec<BuyLine>> {
    let mut added: BTreeMap<TypeId, u64> = BTreeMap::new();
    for line in invention {
        for (type_id, quantity) in &line.materials {
            let amount = quantity.checked_mul(line.need.attempts)?;
            let total = added.entry(*type_id).or_insert(0);
            *total = total.checked_add(amount)?;
        }
        if let Some(decryptor) = line.decryptor {
            let total = added.entry(decryptor).or_insert(0);
            *total = total.checked_add(line.need.attempts)?;
        }
    }
    let mut result = lines.to_vec();
    for (type_id, amount) in added {
        let stock = unused_stock
            .iter()
            .find(|(id, _)| *id == type_id)
            .map_or(0, |(_, stock)| *stock);
        let from_stock = amount.min(stock);
        if let Some(line) = result.iter_mut().find(|line| line.type_id == type_id) {
            line.needed = line.needed.checked_add(amount)?;
            line.from_stock = line.from_stock.checked_add(from_stock)?;
            line.to_buy = line.needed.checked_sub(line.from_stock)?;
        } else {
            result.push(BuyLine {
                type_id,
                depth: 0,
                needed: amount,
                from_stock,
                to_buy: amount.checked_sub(from_stock)?,
            });
        }
    }
    Some(result)
}

/// The buy inputs of the plan's buy lines and the invention's datacores and decryptors, and what the
/// table shows for each. `None` when the amounts do not fit the supported range.
fn buy_inputs(
    loaded: &Loaded,
    sources: &Sources,
    plan: &Plan,
    invention: &[InventionLine],
    cx: &mut Shared,
) -> Option<(Vec<BuyInput>, BTreeMap<TypeId, View>)> {
    let lines = with_invention(&plan.buy, invention, &plan.unused_stock)?;
    let mut inputs = Vec::with_capacity(lines.len());
    let mut views = BTreeMap::new();
    for line in &lines {
        let (input, view) = buy_input(line, loaded, sources, cx);
        views.insert(line.type_id, view);
        inputs.push(input);
    }
    Some((inputs, views))
}

/// What one buy line asks for, what it costs and what the table shows of it.
fn buy_input(
    line: &BuyLine,
    loaded: &Loaded,
    sources: &Sources,
    cx: &mut Shared,
) -> (BuyInput, View) {
    let rule = loaded.record.price_rule;
    let name = type_name(line.type_id, cx.sde.as_ref(), &mut cx.notices);
    let unit_volume = cx
        .sde
        .as_ref()
        .and_then(|sde| sde.item(line.type_id).ok().flatten())
        .and_then(|item| item.haul_volume());
    let live = prices::live(&sources.held, line.type_id, rule);
    let typed = loaded.typed.get(&line.type_id).copied();
    let (price, overflow) = if line.to_buy == 0 {
        (LinePrice::Missing, false)
    } else {
        match prices::line_price(live.as_ref(), typed, line.to_buy) {
            Ok(price) => (price, false),
            Err(OutOfRange) => (LinePrice::Missing, true),
        }
    };
    let missing = if overflow {
        Some("Price out of range")
    } else if line.to_buy > 0 && matches!(price, LinePrice::Missing) {
        Some(if sources.held.published_at.is_none() {
            "Prices not loaded"
        } else {
            match prices::rule_source(rule).0 {
                Side::Sell => "No Forge sell orders",
                Side::Buy => "No Forge buy orders",
            }
        })
    } else {
        None
    };
    let view = View {
        live: live.map(|live| live.per_unit),
        live_at: live.map(|live| live.published_at),
        typed,
        missing,
    };
    let input = BuyInput {
        type_id: line.type_id,
        name,
        needed: line.needed,
        from_stock: line.from_stock,
        to_buy: line.to_buy,
        unit_volume,
        price,
    };
    (input, view)
}

/// One freight offer per service on the plan's route, in the order they were saved.
fn offers(loaded: &Loaded, sources: &Sources, cargo: &[CargoLine], cx: &mut Shared) -> Vec<Offer> {
    let legs = loaded
        .record
        .route
        .and_then(|route| sources.legs.get(&route))
        .map_or(&[][..], Vec::as_slice);
    legs.iter()
        .map(|leg| {
            let outcome = match &leg.jumps {
                Ok(Some(jumps)) => quote(&leg.card, *jumps, cargo, loaded.record.packing)
                    .map_err(|error| freight_reason(&error, cx)),
                Ok(None) => Err("no route".to_owned()),
                Err(error) => Err(error.clone()),
            };
            Offer {
                id: leg.id,
                name: leg.name.clone(),
                outcome,
                card: leg.card.clone(),
            }
        })
        .collect()
}

/// The index of the service that is charged: the saved one when it is still on the route, else the
/// cheapest that can carry the cargo.
fn chosen(service: Option<i64>, offers: &[Offer]) -> Option<usize> {
    if let Some(id) = service
        && let Some(index) = offers.iter().position(|offer| offer.id == id)
    {
        return Some(index);
    }
    cheapest(offers)
}

/// One contract in the hover of the contracts: its number, volume, collateral and charge, and
/// whether the charge is the service's minimum.
pub(crate) fn contract_line(number: usize, contract: &Contract) -> String {
    let minimum = if contract.pays_minimum {
        ", minimum"
    } else {
        ""
    };
    format!(
        "{number}: {} m³, {} collateral, {}{minimum}",
        contract.volume.format_m3(),
        contract.value.format_isk(),
        contract.charge.format_isk(),
    )
}

/// Why a service cannot carry the cargo, in words the panel shows.
fn freight_reason(error: &FreightError, cx: &mut Shared) -> String {
    match error {
        FreightError::CannotCarry(type_id) => format!(
            "cannot carry {}",
            type_name(*type_id, cx.sde.as_ref(), &mut cx.notices)
        ),
        FreightError::NegativeRate | FreightError::Overflow => error.to_string(),
    }
}

/// The cheapest offer that has a quote; the earlier one wins a tie.
fn cheapest(offers: &[Offer]) -> Option<usize> {
    let mut best: Option<(usize, Money)> = None;
    for (index, offer) in offers.iter().enumerate() {
        let Ok(quote) = &offer.outcome else { continue };
        if best.is_none_or(|(_, so_far)| quote.total < so_far) {
            best = Some((index, quote.total));
        }
    }
    best.map(|(index, _)| index)
}

/// The typed price against the live one, in whole percent with a sign, rounded down. Empty
/// without both, or when the live price is zero.
pub(crate) fn diff_text(manual: Option<Manual>, live: Option<Money>) -> String {
    let (Some(manual), Some(live)) = (manual, live) else {
        return String::new();
    };
    if live.ten_thousandths() <= 0 {
        return String::new();
    }
    let Some(change) = i128::from(manual.per_unit.ten_thousandths())
        .checked_sub(i128::from(live.ten_thousandths()))
        .and_then(|change| change.checked_mul(100))
    else {
        return String::new();
    };
    let percent = change.div_euclid(i128::from(live.ten_thousandths()));
    let sign = if percent < 0 { '-' } else { '+' };
    let size = match i64::try_from(percent.abs()) {
        Ok(size) => group_thousands(size),
        Err(_) => percent.abs().to_string(),
    };
    format!("{sign}{size}%")
}

/// The price typed in a cell: `Ok(None)` for an empty cell, which clears the typed price. A
/// negative or unreadable text is an error.
pub(crate) fn typed_price(text: &str) -> Result<Option<Money>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match Money::parse_isk(text) {
        Ok(price) if price.ten_thousandths() >= 0 => Ok(Some(price)),
        _ => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use mop_core::money::Money;
    use mop_market::fuzzwork::Refresh;

    use mop_core::freight::Contract;
    use mop_core::invention_cost::InventionNeed;
    use mop_core::plan::BuyLine;
    use mop_core::volume::Volume;

    use super::{InventionLine, Manual, contract_line, diff_text, too_soon_notice, with_invention};

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a price")
    }

    fn need(attempts: u64) -> InventionNeed {
        InventionNeed {
            copies: 1,
            attempts,
            cost_per_copy: Money::ZERO,
            carried: Money::ZERO,
            spare_runs: 0,
        }
    }

    fn invention(
        materials: Vec<(u32, u64)>,
        decryptor: Option<u32>,
        attempts: u64,
    ) -> InventionLine {
        InventionLine {
            type_id: 2456,
            need: need(attempts),
            attempt_cost: Money::ZERO,
            materials,
            decryptor,
        }
    }

    fn plan_line(type_id: u32, depth: u32, needed: u64, from_stock: u64) -> BuyLine {
        BuyLine {
            type_id,
            depth,
            needed,
            from_stock,
            to_buy: needed - from_stock,
        }
    }

    #[test]
    fn every_whole_attempt_buys_its_materials_and_decryptor() {
        let parts = [invention(vec![(20418, 1), (20419, 1)], Some(34202), 3)];
        let lines = with_invention(&[], &parts, &[]).expect("the lines add up");
        assert_eq!(
            lines,
            [
                plan_line(20418, 0, 3, 0),
                plan_line(20419, 0, 3, 0),
                plan_line(34202, 0, 3, 0),
            ]
        );
    }

    #[test]
    fn equal_types_from_several_parts_share_a_line_the_plan_already_has() {
        let parts = [
            invention(vec![(20418, 2)], None, 2),
            invention(vec![(20418, 3)], None, 2),
        ];
        let plan = [plan_line(20418, 1, 5, 1)];
        // The parts need 4 + 6 = 10, and the unused stock of 4 covers part of it.
        let lines = with_invention(&plan, &parts, &[(20418, 4)]).expect("the lines add up");
        assert_eq!(lines, [plan_line(20418, 1, 15, 5)]);
    }

    #[test]
    fn unused_stock_covers_no_more_than_the_added_amount() {
        let parts = [invention(vec![(20418, 1)], None, 3)];
        let lines = with_invention(&[], &parts, &[(20418, 5)]).expect("the lines add up");
        assert_eq!(lines, [plan_line(20418, 0, 3, 3)]);
    }

    #[test]
    fn amounts_that_do_not_fit_the_supported_range_give_no_lines() {
        let parts = [invention(vec![(20418, 2)], None, u64::MAX)];
        assert_eq!(with_invention(&[], &parts, &[]), None);

        let parts = [
            invention(vec![(20418, u64::MAX)], None, 1),
            invention(vec![(20418, 1)], None, 1),
        ];
        assert_eq!(with_invention(&[], &parts, &[]), None);
    }

    fn typed(text: &str) -> Manual {
        Manual {
            per_unit: isk(text),
            set_at: 0,
        }
    }

    #[test]
    fn the_diff_is_a_whole_percent_with_a_sign() {
        let live = Some(isk("100.00"));
        assert_eq!(diff_text(Some(typed("200.00")), live), "+100%");
        assert_eq!(diff_text(Some(typed("50.00")), live), "-50%");
        assert_eq!(diff_text(Some(typed("199.99")), live), "+99%");
        assert_eq!(diff_text(Some(typed("100.00")), live), "+0%");
    }

    #[test]
    fn the_diff_needs_a_typed_price_and_a_live_one() {
        assert_eq!(diff_text(None, Some(isk("100.00"))), "");
        assert_eq!(diff_text(Some(typed("200.00")), None), "");
        assert_eq!(diff_text(Some(typed("200.00")), Some(Money::ZERO)), "");
    }

    #[test]
    fn a_timer_refresh_that_is_too_soon_stays_quiet() {
        let refresh = Refresh::TooSoon { next_at: 2_000_600 };
        assert_eq!(
            too_soon_notice(false, &refresh, Some(1_999_460), 2_000_000),
            None
        );
    }

    #[test]
    fn a_refresh_the_player_asked_for_says_how_old_the_prices_are() {
        let refresh = Refresh::TooSoon { next_at: 2_000_600 };
        assert_eq!(
            too_soon_notice(true, &refresh, Some(1_999_460), 2_000_000).as_deref(),
            Some("Prices are 9m old; next refresh in 10m")
        );
    }

    #[test]
    fn a_contract_at_its_minimum_says_so_in_its_hover() {
        let contract = Contract {
            pieces: Vec::new(),
            volume: Volume::from_ten_thousandths(1_205_000),
            value: isk("1114686.00"),
            charge: isk("200000000.00"),
            pays_minimum: true,
        };
        assert_eq!(
            contract_line(1, &contract),
            "1: 120.50 m³, 1,114,686.00 collateral, 200,000,000.00, minimum"
        );
    }

    #[test]
    fn a_contract_above_its_minimum_does_not_say_so() {
        let contract = Contract {
            pieces: Vec::new(),
            volume: Volume::from_ten_thousandths(1_205_000),
            value: isk("1114686.00"),
            charge: isk("107998.43"),
            pays_minimum: false,
        };
        assert_eq!(
            contract_line(2, &contract),
            "2: 120.50 m³, 1,114,686.00 collateral, 107,998.43"
        );
    }

    #[test]
    fn an_answer_that_is_not_too_soon_gives_no_notice() {
        assert_eq!(
            too_soon_notice(true, &Refresh::Downloaded, Some(1_999_460), 2_000_000),
            None
        );
        assert_eq!(
            too_soon_notice(true, &Refresh::NotModified, Some(1_999_460), 2_000_000),
            None
        );
    }
}
