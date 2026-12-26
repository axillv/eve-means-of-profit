//! Wallet ledger: journal entries summed into kinds over a period.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::collections::{BTreeMap, BTreeSet};

use crate::decimal::div_round;
use crate::money::Money;

/// Seconds in one day.
const SECONDS_PER_DAY: i64 = 86_400;
/// Tenths of a percent per whole proportion.
const SHARE_SCALE: i128 = 1000;

/// One row of the ledger, in the order shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Sales,
    Bounties,
    Purchases,
    BrokerAndRelist,
    SalesTax,
    Courier,
    BuyEscrow,
    IndustryJobs,
    OwnTransfers,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Sales,
        Kind::Bounties,
        Kind::Purchases,
        Kind::BrokerAndRelist,
        Kind::SalesTax,
        Kind::Courier,
        Kind::BuyEscrow,
        Kind::IndustryJobs,
        Kind::OwnTransfers,
        Kind::Other,
    ];
}

/// How an entry was paid. EVE books no purchase as one: a direct buy is an escrow line, and a
/// filled buy order has no line at all, since its escrow left the wallet when it was placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Booking {
    /// A journal line that stands for itself.
    #[default]
    Line,
    /// An escrow line that paid for a trade: a purchase.
    Paid,
    /// A bought trade without a journal line. Its amount, below zero, moves from the escrow row to
    /// the purchases row, so the total does not change.
    Fill,
}

/// One journal line, or a bought trade that has none, as far as the ledger needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    pub at: i64,
    pub ref_type: &'a str,
    pub amount: Option<Money>,
    pub first_party: Option<i64>,
    pub second_party: Option<i64>,
    pub booking: Booking,
}

/// The ledger kind of one journal entry.
pub fn kind_of(entry: &Entry<'_>, own: &BTreeSet<i64>) -> Kind {
    if entry.booking == Booking::Fill {
        return Kind::Purchases;
    }
    match entry.ref_type {
        "market_escrow" if entry.booking == Booking::Paid => Kind::Purchases,
        "market_transaction" => market_kind(entry.amount),
        "bounty_prizes" | "bounty_prize" | "ess_escrow_transfer" => Kind::Bounties,
        "brokers_fee" | "broker_fee" | "relist_fee" | "market_provider_tax" => {
            Kind::BrokerAndRelist
        }
        "transaction_tax" => Kind::SalesTax,
        "contract_reward"
        | "contract_reward_deposited"
        | "contract_reward_refund"
        | "contract_collateral"
        | "contract_collateral_payout"
        | "contract_collateral_refund" => Kind::Courier,
        "market_escrow" => Kind::BuyEscrow,
        "industry_job_tax"
        | "manufacturing"
        | "copying"
        | "researching_technology"
        | "researching_time_productivity"
        | "researching_material_productivity"
        | "reaction"
        | "reverse_engineering" => Kind::IndustryJobs,
        "player_donation" if is_own_transfer(entry, own) => Kind::OwnTransfers,
        _ => Kind::Other,
    }
}

fn market_kind(amount: Option<Money>) -> Kind {
    match amount {
        Some(value) if value < Money::ZERO => Kind::Purchases,
        Some(_) => Kind::Sales,
        None => Kind::Other,
    }
}

fn is_own_transfer(entry: &Entry<'_>, own: &BTreeSet<i64>) -> bool {
    let (Some(first), Some(second)) = (entry.first_party, entry.second_party) else {
        return false;
    };
    own.contains(&first) && own.contains(&second)
}

/// One ledger row for the current window and, when shown, the prior one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub entries: u64,
    pub current: Money,
    pub prior: Option<Money>,
    pub change: Option<Money>,
}

/// The ledger totals over the requested windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    pub lines: Vec<Line>,
    pub entries: u64,
    pub current: Money,
    pub prior: Option<Money>,
    pub change: Option<Money>,
    pub net_per_day: Option<Money>,
    pub fees: Money,
    pub fee_share: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerError {
    OutOfRange,
}

#[derive(Clone, Copy)]
struct Acc {
    entries: u64,
    current: Money,
    prior: Money,
}

impl Acc {
    const EMPTY: Acc = Acc {
        entries: 0,
        current: Money::ZERO,
        prior: Money::ZERO,
    };
}

struct Windows {
    current_start: i64,
    prior_start: i64,
}

struct Totals {
    entries: u64,
    current: Money,
    prior: Option<Money>,
    change: Option<Money>,
}

/// Sums journal entries into the ten ledger lines.
///
/// `period` is the current window in seconds; `None` sums the whole history up to `now`. `oldest`
/// is the first kept line of any counted character: when it is later than the start of the
/// current window, the daily average covers the shorter span. `covered_from` is the latest of the
/// counted characters' own first lines, from which all of them have history: the prior window and
/// change are given only when it is at or before the prior window's start. Entries after `now`
/// are ignored.
pub fn ledger(
    entries: &[Entry<'_>],
    own: &BTreeSet<i64>,
    now: i64,
    period: Option<i64>,
    oldest: Option<i64>,
    covered_from: Option<i64>,
) -> Result<Ledger, LedgerError> {
    let windows = if let Some(length) = period {
        if length <= 0 {
            return Err(LedgerError::OutOfRange);
        }
        Some(window_bounds(now, length)?)
    } else {
        None
    };
    let show_prior = windows
        .as_ref()
        .is_some_and(|w| covered_from.is_some_and(|from| from <= w.prior_start));
    let accs = accumulate(entries, own, now, windows.as_ref(), show_prior)?;
    let lines = build_lines(accs, show_prior)?;
    let totals = sum_totals(&lines, show_prior)?;
    let net_per_day = daily_average(totals.current, now, period, oldest, windows.as_ref())?;
    let (fees, fee_share) = fees_and_share(&lines)?;
    Ok(Ledger {
        lines,
        entries: totals.entries,
        current: totals.current,
        prior: totals.prior,
        change: totals.change,
        net_per_day,
        fees,
        fee_share,
    })
}

fn window_bounds(now: i64, period: i64) -> Result<Windows, LedgerError> {
    let double = period.checked_mul(2).ok_or(LedgerError::OutOfRange)?;
    Ok(Windows {
        current_start: now.checked_sub(period).ok_or(LedgerError::OutOfRange)?,
        prior_start: now.checked_sub(double).ok_or(LedgerError::OutOfRange)?,
    })
}

fn accumulate(
    entries: &[Entry<'_>],
    own: &BTreeSet<i64>,
    now: i64,
    windows: Option<&Windows>,
    show_prior: bool,
) -> Result<BTreeMap<Kind, Acc>, LedgerError> {
    let mut accs: BTreeMap<Kind, Acc> = Kind::ALL
        .into_iter()
        .map(|kind| (kind, Acc::EMPTY))
        .collect();
    for entry in entries {
        let kind = kind_of(entry, own);
        let in_current = match windows {
            Some(window) => entry.at <= now && entry.at > window.current_start,
            None => entry.at <= now,
        };
        let in_prior = windows.is_some_and(|window| {
            entry.at <= window.current_start && entry.at > window.prior_start
        });
        if in_current {
            let acc = accs.get_mut(&kind).ok_or(LedgerError::OutOfRange)?;
            acc.entries = acc.entries.checked_add(1).ok_or(LedgerError::OutOfRange)?;
            if let Some(amount) = entry.amount {
                acc.current = acc
                    .current
                    .checked_add(amount)
                    .ok_or(LedgerError::OutOfRange)?;
            }
        }
        if show_prior
            && in_prior
            && let Some(amount) = entry.amount
        {
            let acc = accs.get_mut(&kind).ok_or(LedgerError::OutOfRange)?;
            acc.prior = acc
                .prior
                .checked_add(amount)
                .ok_or(LedgerError::OutOfRange)?;
        }
        if entry.booking == Booking::Fill
            && let Some(amount) = entry.amount
        {
            let escrow = accs
                .get_mut(&Kind::BuyEscrow)
                .ok_or(LedgerError::OutOfRange)?;
            if in_current {
                escrow.current = escrow
                    .current
                    .checked_sub(amount)
                    .ok_or(LedgerError::OutOfRange)?;
            }
            if show_prior && in_prior {
                escrow.prior = escrow
                    .prior
                    .checked_sub(amount)
                    .ok_or(LedgerError::OutOfRange)?;
            }
        }
    }
    Ok(accs)
}

fn build_lines(mut accs: BTreeMap<Kind, Acc>, show_prior: bool) -> Result<Vec<Line>, LedgerError> {
    let mut lines = Vec::with_capacity(Kind::ALL.len());
    for kind in Kind::ALL {
        let acc = accs.remove(&kind).ok_or(LedgerError::OutOfRange)?;
        let prior = if show_prior { Some(acc.prior) } else { None };
        let change = match prior {
            Some(value) => Some(
                acc.current
                    .checked_sub(value)
                    .ok_or(LedgerError::OutOfRange)?,
            ),
            None => None,
        };
        lines.push(Line {
            kind,
            entries: acc.entries,
            current: acc.current,
            prior,
            change,
        });
    }
    Ok(lines)
}

fn sum_totals(lines: &[Line], show_prior: bool) -> Result<Totals, LedgerError> {
    let mut entries: u64 = 0;
    let mut current = Money::ZERO;
    let mut prior = Money::ZERO;
    for line in lines {
        entries = entries
            .checked_add(line.entries)
            .ok_or(LedgerError::OutOfRange)?;
        current = current
            .checked_add(line.current)
            .ok_or(LedgerError::OutOfRange)?;
        if let Some(value) = line.prior {
            prior = prior.checked_add(value).ok_or(LedgerError::OutOfRange)?;
        }
    }
    if show_prior {
        let change = current.checked_sub(prior).ok_or(LedgerError::OutOfRange)?;
        Ok(Totals {
            entries,
            current,
            prior: Some(prior),
            change: Some(change),
        })
    } else {
        Ok(Totals {
            entries,
            current,
            prior: None,
            change: None,
        })
    }
}

fn daily_average(
    current: Money,
    now: i64,
    period: Option<i64>,
    oldest: Option<i64>,
    windows: Option<&Windows>,
) -> Result<Option<Money>, LedgerError> {
    let Some(oldest) = oldest else {
        return Ok(None);
    };
    let raw_length = if let (Some(length), Some(window)) = (period, windows) {
        if oldest > window.current_start {
            now.checked_sub(oldest).ok_or(LedgerError::OutOfRange)?
        } else {
            length
        }
    } else {
        now.checked_sub(oldest).ok_or(LedgerError::OutOfRange)?
    };
    let length = if raw_length < SECONDS_PER_DAY {
        SECONDS_PER_DAY
    } else {
        raw_length
    };
    let product = i128::from(current.ten_thousandths())
        .checked_mul(i128::from(SECONDS_PER_DAY))
        .ok_or(LedgerError::OutOfRange)?;
    let rounded = div_round(product, i128::from(length)).ok_or(LedgerError::OutOfRange)?;
    let amount = i64::try_from(rounded).ok().ok_or(LedgerError::OutOfRange)?;
    Ok(Some(Money::from_ten_thousandths(amount)))
}

fn fees_and_share(lines: &[Line]) -> Result<(Money, Option<i64>), LedgerError> {
    let mut paid = Money::ZERO;
    let mut sales = Money::ZERO;
    for line in lines {
        if line.kind == Kind::BrokerAndRelist || line.kind == Kind::SalesTax {
            paid = paid
                .checked_add(line.current)
                .ok_or(LedgerError::OutOfRange)?;
        }
        if line.kind == Kind::Sales {
            sales = line.current;
        }
    }
    let fees = Money::ZERO
        .checked_sub(paid)
        .ok_or(LedgerError::OutOfRange)?;
    let share = if sales <= Money::ZERO {
        None
    } else {
        Some(share_tenths(fees, sales)?)
    };
    Ok((fees, share))
}

fn share_tenths(fees: Money, sales: Money) -> Result<i64, LedgerError> {
    let numerator = i128::from(fees.ten_thousandths())
        .checked_mul(SHARE_SCALE)
        .ok_or(LedgerError::OutOfRange)?;
    let denominator = i128::from(sales.ten_thousandths());
    let quotient = numerator
        .checked_div_euclid(denominator)
        .ok_or(LedgerError::OutOfRange)?;
    let remainder = numerator
        .checked_rem_euclid(denominator)
        .ok_or(LedgerError::OutOfRange)?;
    let doubled = remainder.checked_mul(2).ok_or(LedgerError::OutOfRange)?;
    let rounded = if doubled >= denominator {
        quotient.checked_add(1).ok_or(LedgerError::OutOfRange)?
    } else {
        quotient
    };
    i64::try_from(rounded).ok().ok_or(LedgerError::OutOfRange)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{Booking, Entry, Kind, Ledger, LedgerError, Line, kind_of, ledger};
    use crate::money::Money;

    const NOW: i64 = 1_700_000_000;
    const DAY: i64 = 86_400;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).unwrap()
    }

    fn days(count: i64) -> i64 {
        count.checked_mul(DAY).unwrap()
    }

    fn ago(now: i64, secs: i64) -> i64 {
        now.checked_sub(secs).unwrap()
    }

    fn entry<'a>(at: i64, ref_type: &'a str, amount: Option<Money>) -> Entry<'a> {
        Entry {
            at,
            ref_type,
            amount,
            first_party: None,
            second_party: None,
            booking: Booking::Line,
        }
    }

    fn journal<'a>(ref_type: &'a str, amount: Option<Money>) -> Entry<'a> {
        entry(0, ref_type, amount)
    }

    fn donation(first_party: Option<i64>, second_party: Option<i64>) -> Entry<'static> {
        Entry {
            at: 0,
            ref_type: "player_donation",
            amount: Some(isk("1.00")),
            first_party,
            second_party,
            booking: Booking::Line,
        }
    }

    fn line(out: &Ledger, kind: Kind) -> &Line {
        out.lines.iter().find(|line| line.kind == kind).unwrap()
    }

    fn own() -> BTreeSet<i64> {
        BTreeSet::from([1, 2])
    }

    #[test]
    fn market_kinds_use_ref_type_and_amount_sign() {
        let own = own();
        assert_eq!(
            kind_of(&journal("market_transaction", Some(isk("1.00"))), &own),
            Kind::Sales
        );
        assert_eq!(
            kind_of(&journal("market_transaction", Some(Money::ZERO)), &own),
            Kind::Sales
        );
        assert_eq!(
            kind_of(&journal("market_transaction", Some(isk("-1.00"))), &own),
            Kind::Purchases
        );
        assert_eq!(
            kind_of(&journal("market_transaction", None), &own),
            Kind::Other
        );
        assert_eq!(
            kind_of(&journal("player_trading", Some(isk("1.00"))), &own),
            Kind::Other
        );
        assert_eq!(
            kind_of(&journal("player_trading", Some(isk("-1.00"))), &own),
            Kind::Other
        );
    }

    #[test]
    fn kind_of_maps_bounty_fee_tax_and_escrow_types() {
        let own = own();
        for ref_type in ["bounty_prizes", "bounty_prize", "ess_escrow_transfer"] {
            assert_eq!(
                kind_of(&journal(ref_type, Some(isk("-1.00"))), &own),
                Kind::Bounties,
                "{ref_type}"
            );
        }
        for ref_type in [
            "brokers_fee",
            "broker_fee",
            "relist_fee",
            "market_provider_tax",
        ] {
            assert_eq!(
                kind_of(&journal(ref_type, Some(isk("-1.00"))), &own),
                Kind::BrokerAndRelist,
                "{ref_type}"
            );
        }
        assert_eq!(
            kind_of(&journal("transaction_tax", Some(isk("-1.00"))), &own),
            Kind::SalesTax
        );
        assert_eq!(
            kind_of(&journal("market_escrow", Some(isk("-1.00"))), &own),
            Kind::BuyEscrow
        );
        assert_eq!(
            kind_of(&journal("player_deposit", Some(isk("1.00"))), &own),
            Kind::Other
        );
    }

    #[test]
    fn kind_of_maps_courier_and_industry_types() {
        let own = own();
        for ref_type in [
            "contract_reward",
            "contract_reward_deposited",
            "contract_reward_refund",
            "contract_collateral",
            "contract_collateral_payout",
            "contract_collateral_refund",
        ] {
            assert_eq!(
                kind_of(&journal(ref_type, Some(isk("1.00"))), &own),
                Kind::Courier,
                "{ref_type}"
            );
        }
        for ref_type in ["contract_price", "contract_bid", "contract_other"] {
            assert_eq!(
                kind_of(&journal(ref_type, Some(isk("-1.00"))), &own),
                Kind::Other,
                "{ref_type}"
            );
        }
        for ref_type in [
            "industry_job_tax",
            "manufacturing",
            "copying",
            "researching_technology",
            "researching_time_productivity",
            "researching_material_productivity",
            "reaction",
            "reverse_engineering",
        ] {
            assert_eq!(
                kind_of(&journal(ref_type, Some(isk("-1.00"))), &own),
                Kind::IndustryJobs,
                "{ref_type}"
            );
        }
    }

    #[test]
    fn own_transfers_need_both_parties_in_own() {
        let own = own();
        assert_eq!(
            kind_of(&donation(Some(1), Some(2)), &own),
            Kind::OwnTransfers
        );
        assert_eq!(kind_of(&donation(Some(1), Some(3)), &own), Kind::Other);
        assert_eq!(kind_of(&donation(Some(3), Some(2)), &own), Kind::Other);
        assert_eq!(kind_of(&donation(Some(1), None), &own), Kind::Other);
        assert_eq!(kind_of(&donation(None, Some(2)), &own), Kind::Other);
        assert_eq!(kind_of(&donation(None, None), &own), Kind::Other);
    }

    #[test]
    fn own_transfers_sum_from_both_sides_and_one_side() {
        let own = BTreeSet::from([10, 20]);
        let out_entry = Entry {
            at: 1_000_000,
            ref_type: "player_donation",
            amount: Some(isk("-150,000,000.00")),
            first_party: Some(10),
            second_party: Some(20),
            booking: Booking::Line,
        };
        let in_entry = Entry {
            at: 1_000_000,
            ref_type: "player_donation",
            amount: Some(isk("150,000,000.00")),
            first_party: Some(20),
            second_party: Some(10),
            booking: Booking::Line,
        };
        let both = ledger(&[out_entry, in_entry], &own, 1_000_000, None, None, None).unwrap();
        let transfers = line(&both, Kind::OwnTransfers);
        assert_eq!(transfers.entries, 2);
        assert_eq!(transfers.current, Money::ZERO);
        assert_eq!(both.entries, 2);
        assert_eq!(both.current, Money::ZERO);

        let one = ledger(&[out_entry], &own, 1_000_000, None, None, None).unwrap();
        let transfers = line(&one, Kind::OwnTransfers);
        assert_eq!(transfers.entries, 1);
        assert_eq!(transfers.current, isk("-150,000,000.00"));
        assert_eq!(one.entries, 1);
        assert_eq!(one.current, isk("-150,000,000.00"));
    }

    #[test]
    fn windows_include_the_current_and_prior_edges_exactly() {
        let own = BTreeSet::new();
        let entries = [
            entry(1_000_001, "bounty_prizes", Some(isk("5.00"))),
            entry(1_000_000, "bounty_prizes", Some(isk("10.00"))),
            entry(999_950, "bounty_prizes", None),
            entry(999_901, "bounty_prizes", Some(isk("1.00"))),
            entry(999_900, "bounty_prizes", Some(isk("100.00"))),
            entry(999_801, "bounty_prizes", Some(isk("20.00"))),
            entry(999_800, "bounty_prizes", Some(isk("1,000.00"))),
            entry(999_799, "bounty_prizes", Some(isk("-1,000.00"))),
        ];
        let out = ledger(&entries, &own, 1_000_000, Some(100), None, Some(999_800)).unwrap();
        let bounties = line(&out, Kind::Bounties);
        assert_eq!(bounties.entries, 3);
        assert_eq!(bounties.current, isk("11.00"));
        assert_eq!(bounties.prior, Some(isk("120.00")));
        assert_eq!(bounties.change, Some(isk("-109.00")));
        assert_eq!(out.entries, 3);
        assert_eq!(out.current, isk("11.00"));
        assert_eq!(out.prior, Some(isk("120.00")));
        assert_eq!(out.change, Some(isk("-109.00")));
        let sales = line(&out, Kind::Sales);
        assert_eq!(sales.entries, 0);
        assert_eq!(sales.current, Money::ZERO);
        assert_eq!(sales.prior, Some(Money::ZERO));
        assert_eq!(sales.change, Some(Money::ZERO));
    }

    #[test]
    fn whole_history_counts_entries_up_to_now_without_prior() {
        let own = BTreeSet::new();
        let entries = [
            entry(1_000_001, "market_transaction", Some(isk("5.00"))),
            entry(1_000_000, "market_transaction", Some(isk("10.00"))),
            entry(-500, "market_transaction", Some(isk("2.00"))),
            entry(999_999, "market_transaction", None),
        ];
        let out = ledger(&entries, &own, 1_000_000, None, None, Some(0)).unwrap();
        let sales = line(&out, Kind::Sales);
        assert_eq!(sales.entries, 2);
        assert_eq!(sales.current, isk("12.00"));
        assert_eq!(sales.prior, None);
        assert_eq!(sales.change, None);
        let no_amount = line(&out, Kind::Other);
        assert_eq!(no_amount.entries, 1);
        assert_eq!(no_amount.current, Money::ZERO);
        assert_eq!(out.entries, 3);
        assert_eq!(out.current, isk("12.00"));
        assert_eq!(out.prior, None);
        assert_eq!(out.change, None);
    }

    #[test]
    fn prior_needs_coverage_from_at_least_two_periods_back() {
        let own = BTreeSet::new();
        let entries = [
            entry(1_000_000, "bounty_prizes", Some(isk("50.00"))),
            entry(999_850, "bounty_prizes", Some(isk("30.00"))),
        ];
        let late = ledger(&entries, &own, 1_000_000, Some(100), None, Some(999_801)).unwrap();
        assert_eq!(line(&late, Kind::Bounties).prior, None);
        assert_eq!(line(&late, Kind::Bounties).change, None);
        assert_eq!(late.prior, None);
        assert_eq!(late.change, None);
        assert_eq!(late.current, isk("50.00"));
        assert_eq!(late.entries, 1);

        let on_time = ledger(&entries, &own, 1_000_000, Some(100), None, Some(999_800)).unwrap();
        assert_eq!(line(&on_time, Kind::Bounties).prior, Some(isk("30.00")));
        assert_eq!(line(&on_time, Kind::Bounties).change, Some(isk("20.00")));
        assert_eq!(on_time.prior, Some(isk("30.00")));
        assert_eq!(on_time.change, Some(isk("20.00")));

        let unknown = ledger(&entries, &own, 1_000_000, Some(100), None, None).unwrap();
        assert_eq!(unknown.prior, None);
        assert_eq!(unknown.change, None);

        let whole = ledger(&entries, &own, 1_000_000, None, None, Some(999_800)).unwrap();
        assert_eq!(whole.prior, None);
        assert_eq!(whole.change, None);
    }

    #[test]
    fn every_ledger_lists_all_ten_lines_in_order() {
        let own = BTreeSet::new();
        let out = ledger(&[], &own, 1_000_000, None, None, None).unwrap();
        assert_eq!(out.lines.len(), 10);
        for (line, kind) in out.lines.iter().zip(Kind::ALL) {
            assert_eq!(line.kind, kind);
            assert_eq!(line.entries, 0);
            assert_eq!(line.current, Money::ZERO);
            assert_eq!(line.prior, None);
            assert_eq!(line.change, None);
        }
        assert_eq!(out.entries, 0);
        assert_eq!(out.current, Money::ZERO);
        assert_eq!(out.prior, None);
        assert_eq!(out.change, None);
        assert_eq!(out.net_per_day, None);
        assert_eq!(out.fees, Money::ZERO);
        assert_eq!(out.fee_share, None);
    }

    #[test]
    fn net_per_day_uses_period_or_shorter_history() {
        let own = BTreeSet::new();
        let month = days(30);
        let thirty = [entry(NOW, "market_transaction", Some(isk("30,000.00")))];

        let full = ledger(
            &thirty,
            &own,
            NOW,
            Some(month),
            Some(ago(NOW, days(40))),
            None,
        )
        .unwrap();
        assert_eq!(full.net_per_day, Some(isk("1,000.00")));

        let exact = ledger(&thirty, &own, NOW, Some(month), Some(ago(NOW, month)), None).unwrap();
        assert_eq!(exact.net_per_day, Some(isk("1,000.00")));

        let no_oldest = ledger(&thirty, &own, NOW, Some(month), None, None).unwrap();
        assert_eq!(no_oldest.net_per_day, None);

        let twelve = [entry(NOW, "market_transaction", Some(isk("12,000.00")))];
        let short = ledger(
            &twelve,
            &own,
            NOW,
            Some(month),
            Some(ago(NOW, days(12))),
            None,
        )
        .unwrap();
        assert_eq!(short.net_per_day, Some(isk("1,000.00")));
    }

    #[test]
    fn net_per_day_clamps_to_one_day_and_rounds_away_from_zero() {
        let own = BTreeSet::new();
        let month = days(30);
        let hundred = [entry(NOW, "market_transaction", Some(isk("100.00")))];

        let clamped = ledger(&hundred, &own, NOW, Some(month), Some(ago(NOW, 100)), None).unwrap();
        assert_eq!(clamped.net_per_day, Some(isk("100.00")));

        let whole = ledger(&hundred, &own, NOW, None, Some(ago(NOW, days(5))), None).unwrap();
        assert_eq!(whole.net_per_day, Some(isk("20.00")));

        let one_hour = ledger(
            &hundred,
            &own,
            NOW,
            Some(3_600),
            Some(ago(NOW, days(10))),
            None,
        )
        .unwrap();
        assert_eq!(one_hour.net_per_day, Some(isk("100.00")));

        let two_days = days(2);
        let half = [entry(
            NOW,
            "market_transaction",
            Some(Money::from_ten_thousandths(1)),
        )];
        let up = ledger(
            &half,
            &own,
            NOW,
            Some(two_days),
            Some(ago(NOW, days(10))),
            None,
        )
        .unwrap();
        assert_eq!(up.net_per_day, Some(Money::from_ten_thousandths(1)));

        let negative_half = [entry(
            NOW,
            "market_transaction",
            Some(Money::from_ten_thousandths(-1)),
        )];
        let away = ledger(
            &negative_half,
            &own,
            NOW,
            Some(two_days),
            Some(ago(NOW, days(10))),
            None,
        )
        .unwrap();
        assert_eq!(away.net_per_day, Some(Money::from_ten_thousandths(-1)));
    }

    #[test]
    fn fees_are_paid_costs_and_share_rounds_half_up() {
        let own = BTreeSet::new();
        let at_half = [
            entry(NOW, "market_transaction", Some(isk("1.00"))),
            entry(NOW, "brokers_fee", Some(isk("-0.0005"))),
        ];
        let half = ledger(&at_half, &own, NOW, None, None, None).unwrap();
        assert_eq!(half.fees, isk("0.0005"));
        assert_eq!(half.fee_share, Some(1));

        let below_half = [
            entry(NOW, "market_transaction", Some(isk("1.00"))),
            entry(NOW, "brokers_fee", Some(isk("-0.0004"))),
        ];
        let below = ledger(&below_half, &own, NOW, None, None, None).unwrap();
        assert_eq!(below.fees, isk("0.0004"));
        assert_eq!(below.fee_share, Some(0));

        let no_sales = [entry(NOW, "brokers_fee", Some(isk("-10.00")))];
        let none = ledger(&no_sales, &own, NOW, None, None, None).unwrap();
        assert_eq!(none.fees, isk("10.00"));
        assert_eq!(none.fee_share, None);

        let zero_sale = [
            entry(NOW, "market_transaction", Some(Money::ZERO)),
            entry(NOW, "brokers_fee", Some(isk("-10.00"))),
        ];
        let zero = ledger(&zero_sale, &own, NOW, None, None, None).unwrap();
        assert_eq!(zero.fee_share, None);

        let purchase_only = [
            entry(NOW, "market_transaction", Some(isk("-1.00"))),
            entry(NOW, "brokers_fee", Some(isk("-10.00"))),
        ];
        let purchase = ledger(&purchase_only, &own, NOW, None, None, None).unwrap();
        assert_eq!(purchase.fee_share, None);
    }

    #[test]
    fn full_month_table_sums_lines_net_fees_and_share() {
        let own = BTreeSet::new();
        let when = ago(NOW, 100);
        let entries = [
            entry(when, "market_transaction", Some(isk("1,119,522,658.40"))),
            entry(when, "bounty_prizes", Some(isk("24,318,400.00"))),
            entry(when, "market_transaction", Some(isk("-950,525,230.50"))),
            entry(when, "brokers_fee", Some(isk("-13,453,646.68"))),
            entry(when, "transaction_tax", Some(isk("-37,727,913.59"))),
            entry(when, "contract_reward", Some(isk("-18,420,000.00"))),
            entry(when, "market_escrow", Some(isk("-4,180,200.00"))),
            entry(when, "industry_job_tax", Some(isk("-6,204,115.00"))),
            entry(when, "player_trading", Some(isk("-1,600,000.00"))),
        ];
        let month = days(30);
        let out = ledger(
            &entries,
            &own,
            NOW,
            Some(month),
            Some(ago(NOW, month)),
            None,
        )
        .unwrap();
        assert_eq!(out.lines.len(), 10);
        assert_eq!(line(&out, Kind::Sales).current, isk("1,119,522,658.40"));
        assert_eq!(line(&out, Kind::Bounties).current, isk("24,318,400.00"));
        assert_eq!(line(&out, Kind::Purchases).current, isk("-950,525,230.50"));
        assert_eq!(
            line(&out, Kind::BrokerAndRelist).current,
            isk("-13,453,646.68")
        );
        assert_eq!(line(&out, Kind::SalesTax).current, isk("-37,727,913.59"));
        assert_eq!(line(&out, Kind::Courier).current, isk("-18,420,000.00"));
        assert_eq!(line(&out, Kind::BuyEscrow).current, isk("-4,180,200.00"));
        assert_eq!(line(&out, Kind::IndustryJobs).current, isk("-6,204,115.00"));
        assert_eq!(line(&out, Kind::OwnTransfers).current, Money::ZERO);
        assert_eq!(line(&out, Kind::OwnTransfers).entries, 0);
        assert_eq!(line(&out, Kind::Other).current, isk("-1,600,000.00"));
        assert_eq!(out.entries, 9);
        assert_eq!(out.current, isk("111,729,952.63"));
        assert_eq!(out.prior, None);
        assert_eq!(out.change, None);
        assert_eq!(out.net_per_day, Some(isk("3,724,331.7543")));
        assert_eq!(out.fees, isk("51,181,560.27"));
        assert_eq!(out.fee_share, Some(46));
    }

    #[test]
    fn period_must_be_positive() {
        let own = BTreeSet::new();
        for bad in [0, -1, i64::MIN] {
            assert_eq!(
                ledger(&[], &own, NOW, Some(bad), None, None),
                Err(LedgerError::OutOfRange),
                "{bad}"
            );
        }
    }

    #[test]
    fn time_arithmetic_overflow_is_out_of_range() {
        let own = BTreeSet::new();
        assert_eq!(
            ledger(&[], &own, i64::MIN, Some(1), None, None),
            Err(LedgerError::OutOfRange)
        );
        assert_eq!(
            ledger(&[], &own, 0, Some(i64::MAX), None, None),
            Err(LedgerError::OutOfRange)
        );
        assert_eq!(
            ledger(&[], &own, i64::MAX, None, Some(i64::MIN), None),
            Err(LedgerError::OutOfRange)
        );
    }

    #[test]
    fn sum_and_change_overflow_is_out_of_range() {
        let own = BTreeSet::new();
        let max = Money::from_ten_thousandths(i64::MAX);
        let one = Money::from_ten_thousandths(1);

        let line_sum = [
            entry(0, "bounty_prizes", Some(max)),
            entry(0, "bounty_prizes", Some(one)),
        ];
        assert_eq!(
            ledger(&line_sum, &own, 10, None, None, None),
            Err(LedgerError::OutOfRange)
        );

        let across_lines = [
            entry(0, "market_transaction", Some(max)),
            entry(0, "bounty_prizes", Some(one)),
        ];
        assert_eq!(
            ledger(&across_lines, &own, 10, None, None, None),
            Err(LedgerError::OutOfRange)
        );

        let change = [
            entry(1_000, "market_transaction", Some(max)),
            entry(
                850,
                "market_transaction",
                Some(Money::from_ten_thousandths(-1)),
            ),
        ];
        assert_eq!(
            ledger(&change, &own, 1_000, Some(100), None, Some(800)),
            Err(LedgerError::OutOfRange)
        );
    }

    #[test]
    fn fee_and_share_overflow_is_out_of_range() {
        let own = BTreeSet::new();
        let min_fee = [entry(
            0,
            "brokers_fee",
            Some(Money::from_ten_thousandths(i64::MIN)),
        )];
        assert_eq!(
            ledger(&min_fee, &own, 10, None, None, None),
            Err(LedgerError::OutOfRange)
        );

        let huge_fee = [
            entry(
                0,
                "market_transaction",
                Some(Money::from_ten_thousandths(1)),
            ),
            entry(
                0,
                "brokers_fee",
                Some(Money::from_ten_thousandths(i64::MAX)),
            ),
        ];
        assert_eq!(
            ledger(&huge_fee, &own, 10, None, None, None),
            Err(LedgerError::OutOfRange)
        );
    }

    /// Placing a buy order for 100 units at 10.00 takes 1,000.00; 60 of them fill later, and 5
    /// units are bought directly for 55.00.
    #[test]
    fn a_filled_buy_order_moves_from_escrow_to_purchases_and_the_total_stays() {
        let own = BTreeSet::new();
        let line = |at, amount: &str, booking| Entry {
            at,
            ref_type: "market_escrow",
            amount: Some(isk(amount)),
            first_party: None,
            second_party: None,
            booking,
        };
        let entries = [
            line(850, "-1,000.00", Booking::Line),
            line(950, "-55.00", Booking::Paid),
            line(960, "-600.00", Booking::Fill),
        ];
        let row = |out: &Ledger, kind| *out.lines.iter().find(|line| line.kind == kind).unwrap();

        let whole = ledger(&entries, &own, 1_000, None, None, None).unwrap();
        assert_eq!(row(&whole, Kind::Purchases).current, isk("-655.00"));
        assert_eq!(row(&whole, Kind::Purchases).entries, 2);
        assert_eq!(row(&whole, Kind::BuyEscrow).current, isk("-400.00"));
        assert_eq!(row(&whole, Kind::BuyEscrow).entries, 1);
        assert_eq!(whole.current, isk("-1,055.00"));

        // The order was placed in the prior window and filled in this one.
        let split = ledger(&entries, &own, 1_000, Some(100), None, Some(800)).unwrap();
        let escrow = row(&split, Kind::BuyEscrow);
        assert_eq!(escrow.current, isk("600.00"));
        assert_eq!(escrow.entries, 0);
        assert_eq!(escrow.prior, Some(isk("-1,000.00")));
        assert_eq!(row(&split, Kind::Purchases).current, isk("-655.00"));
        assert_eq!(row(&split, Kind::Purchases).prior, Some(Money::ZERO));
        assert_eq!(split.current, isk("-55.00"));
        assert_eq!(split.prior, Some(isk("-1,000.00")));

        // A fill in the prior window moves the prior amounts.
        let earlier = [
            line(840, "-1,000.00", Booking::Line),
            line(860, "-600.00", Booking::Fill),
        ];
        let prior = ledger(&earlier, &own, 1_000, Some(100), None, Some(800)).unwrap();
        assert_eq!(row(&prior, Kind::BuyEscrow).prior, Some(isk("-400.00")));
        assert_eq!(row(&prior, Kind::Purchases).prior, Some(isk("-600.00")));
        assert_eq!(prior.prior, Some(isk("-1,000.00")));
        assert_eq!(prior.current, Money::ZERO);
    }
}
