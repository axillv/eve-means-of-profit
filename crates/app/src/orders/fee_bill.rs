//! The fee bill: what the market charged over a period, from the kept wallet journal.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::ledger::{Kind, Ledger, LedgerError};
use mop_core::money::Money;

use crate::kit::character_filter::Pick;
use crate::wallet::data::History;
use crate::wallet::model::{Period, Totals, totals};

/// One character's broker and sales tax fees, positive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub id: u64,
    pub name: String,
    pub broker: Money,
    pub tax: Money,
}

/// What the market charged the ticked characters over the period, with the prior window when
/// history covers it and what the kept history lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeBill {
    pub sales: Money,
    pub broker: Money,
    pub tax: Money,
    pub total: Money,
    pub share_tenths: Option<i64>,
    pub prior: Option<Money>,
    pub by_character: Vec<Share>,
    pub late: Option<String>,
    pub partial: Option<String>,
    pub read_at: Option<i64>,
}

/// Builds the fee bill for the ticked characters. Fees are positive here: the journal writes
/// them below zero.
pub fn build(
    history: &History,
    pick: &Pick,
    period: Period,
    now: i64,
    balances: &BTreeMap<u64, Money>,
) -> Result<FeeBill, LedgerError> {
    let whole = totals(&Totals {
        history,
        pick,
        period,
        now,
        balances,
    })?;
    let sales = current(&whole.ledger, Kind::Sales);
    let broker = fee(&whole.ledger, Kind::BrokerAndRelist)?;
    let tax = fee(&whole.ledger, Kind::SalesTax)?;
    let total = broker.checked_add(tax).ok_or(LedgerError::OutOfRange)?;
    let prior = prior_of(&whole.ledger)?;
    let mut by_character = Vec::new();
    for character in history
        .characters
        .iter()
        .filter(|character| pick.holds(character.id))
    {
        let only = Pick::Only(BTreeSet::from([character.id]));
        let part = totals(&Totals {
            history,
            pick: &only,
            period,
            now,
            balances,
        })?;
        let share_broker = fee(&part.ledger, Kind::BrokerAndRelist)?;
        let share_tax = fee(&part.ledger, Kind::SalesTax)?;
        if share_broker != Money::ZERO || share_tax != Money::ZERO {
            by_character.push(Share {
                id: character.id,
                name: character.name.clone(),
                broker: share_broker,
                tax: share_tax,
            });
        }
    }
    let read_at = history
        .characters
        .iter()
        .filter(|character| pick.holds(character.id))
        .filter_map(|character| character.fetched_at)
        .min();
    Ok(FeeBill {
        sales,
        broker,
        tax,
        total,
        share_tenths: whole.ledger.fee_share,
        prior,
        by_character,
        late: whole.late,
        partial: whole.partial,
        read_at,
    })
}

fn current(ledger: &Ledger, kind: Kind) -> Money {
    ledger
        .lines
        .iter()
        .find(|line| line.kind == kind)
        .map_or(Money::ZERO, |line| line.current)
}

/// The positive fee a ledger line sums to.
fn fee(ledger: &Ledger, kind: Kind) -> Result<Money, LedgerError> {
    Money::ZERO
        .checked_sub(current(ledger, kind))
        .ok_or(LedgerError::OutOfRange)
}

/// The positive fees of the prior window, only when both fee lines have it.
fn prior_of(ledger: &Ledger) -> Result<Option<Money>, LedgerError> {
    let prior = |kind: Kind| {
        ledger
            .lines
            .iter()
            .find(|line| line.kind == kind)
            .and_then(|line| line.prior)
    };
    let (Some(broker), Some(tax)) = (prior(Kind::BrokerAndRelist), prior(Kind::SalesTax)) else {
        return Ok(None);
    };
    let paid = broker.checked_add(tax).ok_or(LedgerError::OutOfRange)?;
    Ok(Some(
        Money::ZERO
            .checked_sub(paid)
            .ok_or(LedgerError::OutOfRange)?,
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use mop_store::wallet::JournalRow;

    use super::*;
    use crate::kit::fmt::Separators;
    use crate::wallet::data::CharacterHistory;
    use crate::wallet::model::{self, Flow, Input, Side};

    const NOW: i64 = 1_800_043_200;
    const DAY: i64 = 86_400;
    const KESSA: u64 = 101;
    const TAMO: u64 = 102;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn journal(id: i64, at: i64, ref_type: &str, amount: &str) -> JournalRow {
        JournalRow {
            id,
            at,
            ref_type: ref_type.to_owned(),
            ref_id: None,
            first_party_id: None,
            second_party_id: None,
            amount: Some(isk(amount)),
            balance: None,
            reason: None,
            tax: None,
            tax_receiver_id: None,
            context_id: None,
            context_id_type: None,
            description: format!("EVE {id}"),
        }
    }

    fn character(
        id: u64,
        name: &str,
        fetched_at: Option<i64>,
        journal: Vec<JournalRow>,
    ) -> CharacterHistory {
        CharacterHistory {
            id,
            name: name.to_owned(),
            journal,
            fetched_at,
            transactions: Vec::new(),
            placements: Vec::new(),
        }
    }

    /// Two characters with a full prior window of broker and tax fees behind the current one.
    fn two_characters() -> History {
        let prior_at = NOW - 3 * DAY / 2;
        let current_at = NOW - 3_600;
        let kessa = character(
            KESSA,
            "Kessa Dorn",
            Some(NOW - 1_000),
            vec![
                journal(1, NOW - 3 * DAY, "bounty_prizes", "0.00"),
                journal(2, current_at, "market_transaction", "640,000,000.00"),
                journal(3, current_at, "brokers_fee", "-9,841,206.18"),
                journal(4, current_at, "transaction_tax", "-27,384,758.79"),
                journal(5, prior_at, "brokers_fee", "-20,000,000.00"),
                journal(6, prior_at, "transaction_tax", "-8,000,000.00"),
            ],
        );
        let tamo = character(
            TAMO,
            "Tamo Rhul",
            Some(NOW - 200),
            vec![
                journal(1, NOW - 3 * DAY, "bounty_prizes", "0.00"),
                journal(2, current_at, "market_transaction", "480,000,000.00"),
                journal(3, current_at, "brokers_fee", "-3,612,440.50"),
                journal(4, current_at, "transaction_tax", "-10,343,154.80"),
                journal(5, prior_at, "brokers_fee", "-15,000,000.00"),
                journal(6, prior_at, "transaction_tax", "-5,178,675.28"),
            ],
        );
        History {
            characters: vec![kessa, tamo],
        }
    }

    #[test]
    fn two_characters_split_the_bill_and_the_prior() {
        let history = two_characters();
        let balances = BTreeMap::new();
        let bill = build(&history, &Pick::All, Period::Day, NOW, &balances).expect("bill");
        assert_eq!(bill.sales, isk("1,120,000,000.00"));
        assert_eq!(bill.broker, isk("13,453,646.68"));
        assert_eq!(bill.tax, isk("37,727,913.59"));
        assert_eq!(bill.total, isk("51,181,560.27"));
        assert_eq!(bill.share_tenths, Some(46));
        assert_eq!(bill.prior, Some(isk("48,178,675.28")));
        assert_eq!(bill.late, None);
        assert_eq!(bill.partial, None);
        assert_eq!(bill.read_at, Some(NOW - 1_000));
        assert_eq!(
            bill.by_character,
            vec![
                Share {
                    id: KESSA,
                    name: "Kessa Dorn".to_owned(),
                    broker: isk("9,841,206.18"),
                    tax: isk("27,384,758.79"),
                },
                Share {
                    id: TAMO,
                    name: "Tamo Rhul".to_owned(),
                    broker: isk("3,612,440.50"),
                    tax: isk("10,343,154.80"),
                },
            ]
        );
        let sum = |values: Vec<Money>| {
            values
                .into_iter()
                .try_fold(Money::ZERO, |total, value| total.checked_add(value))
                .expect("the sum")
        };
        assert_eq!(
            sum(bill.by_character.iter().map(|share| share.broker).collect()),
            bill.broker
        );
        assert_eq!(
            sum(bill.by_character.iter().map(|share| share.tax).collect()),
            bill.tax
        );
    }

    #[test]
    fn an_unticked_character_is_left_out_of_the_bill() {
        let history = two_characters();
        let balances = BTreeMap::new();
        let pick = Pick::Only(BTreeSet::from([TAMO]));
        let bill = build(&history, &pick, Period::Day, NOW, &balances).expect("bill");
        assert_eq!(bill.sales, isk("480,000,000.00"));
        assert_eq!(bill.broker, isk("3,612,440.50"));
        assert_eq!(bill.tax, isk("10,343,154.80"));
        assert_eq!(bill.total, isk("13,955,595.30"));
        assert_eq!(bill.share_tenths, Some(29));
        assert_eq!(bill.prior, Some(isk("20,178,675.28")));
        assert_eq!(bill.read_at, Some(NOW - 200));
        assert_eq!(
            bill.by_character,
            vec![Share {
                id: TAMO,
                name: "Tamo Rhul".to_owned(),
                broker: isk("3,612,440.50"),
                tax: isk("10,343,154.80"),
            }]
        );
    }

    #[test]
    fn no_sales_gives_no_fee_share() {
        let history = History {
            characters: vec![character(
                KESSA,
                "Kessa Dorn",
                Some(NOW),
                vec![
                    journal(1, NOW - 3 * DAY, "bounty_prizes", "0.00"),
                    journal(2, NOW - 3_600, "brokers_fee", "-1,000.00"),
                    journal(3, NOW - 3_600, "transaction_tax", "-500.00"),
                ],
            )],
        };
        let balances = BTreeMap::new();
        let bill = build(&history, &Pick::All, Period::Day, NOW, &balances).expect("bill");
        assert_eq!(bill.sales, Money::ZERO);
        assert_eq!(bill.broker, isk("1,000.00"));
        assert_eq!(bill.tax, isk("500.00"));
        assert_eq!(bill.total, isk("1,500.00"));
        assert_eq!(bill.share_tenths, None);
        assert_eq!(bill.by_character.len(), 1);
    }

    #[test]
    fn a_refund_line_lowers_the_bill() {
        let history = History {
            characters: vec![character(
                KESSA,
                "Kessa Dorn",
                Some(NOW),
                vec![
                    journal(1, NOW - 3 * DAY, "bounty_prizes", "0.00"),
                    journal(2, NOW - 3_600, "market_transaction", "25,000.00"),
                    journal(3, NOW - 3_600, "brokers_fee", "-1,000.00"),
                    journal(4, NOW - 3_600, "brokers_fee", "200.00"),
                    journal(5, NOW - 3_600, "transaction_tax", "-500.00"),
                    journal(6, NOW - 3_600, "transaction_tax", "50.00"),
                ],
            )],
        };
        let balances = BTreeMap::new();
        let bill = build(&history, &Pick::All, Period::Day, NOW, &balances).expect("bill");
        assert_eq!(bill.broker, isk("800.00"));
        assert_eq!(bill.tax, isk("450.00"));
        assert_eq!(bill.total, isk("1,250.00"));
        assert_eq!(bill.share_tenths, Some(50));
        assert_eq!(
            bill.by_character,
            vec![Share {
                id: KESSA,
                name: "Kessa Dorn".to_owned(),
                broker: isk("800.00"),
                tax: isk("450.00"),
            }]
        );
    }

    #[test]
    fn prior_is_none_with_a_reason_when_history_starts_inside_the_prior_window() {
        let history = History {
            characters: vec![character(
                KESSA,
                "Kessa Dorn",
                None,
                vec![
                    journal(1, NOW - 3 * DAY / 2, "brokers_fee", "-200.00"),
                    journal(2, NOW - 3_600, "brokers_fee", "-1,000.00"),
                    journal(3, NOW - 3_600, "transaction_tax", "-500.00"),
                ],
            )],
        };
        let balances = BTreeMap::new();
        let bill = build(&history, &Pick::All, Period::Day, NOW, &balances).expect("bill");
        assert_eq!(bill.prior, None);
        assert_eq!(
            bill.late.as_deref(),
            Some("History of Kessa Dorn starts 2027-01-14")
        );
        assert_eq!(bill.partial, None);
        assert_eq!(bill.total, isk("1,500.00"));
    }

    #[test]
    fn period_all_has_no_prior() {
        let history = History {
            characters: vec![character(
                KESSA,
                "Kessa Dorn",
                Some(NOW),
                vec![
                    journal(1, NOW - 3 * DAY, "bounty_prizes", "0.00"),
                    journal(2, NOW - 3_600, "market_transaction", "100,000,000.00"),
                    journal(3, NOW - 3_600, "brokers_fee", "-1,000.00"),
                    journal(4, NOW - 3_600, "transaction_tax", "-500.00"),
                ],
            )],
        };
        let balances = BTreeMap::new();
        let bill = build(&history, &Pick::All, Period::All, NOW, &balances).expect("bill");
        assert_eq!(bill.prior, None);
        assert_eq!(bill.late, None);
        assert_eq!(bill.partial, None);
        assert_eq!(bill.sales, isk("100,000,000.00"));
        assert_eq!(bill.total, isk("1,500.00"));
    }

    #[test]
    fn nobody_ticked_gives_an_empty_bill() {
        let history = two_characters();
        let balances = BTreeMap::new();
        let pick = Pick::Only(BTreeSet::new());
        let bill = build(&history, &pick, Period::Day, NOW, &balances).expect("bill");
        assert_eq!(bill.sales, Money::ZERO);
        assert_eq!(bill.broker, Money::ZERO);
        assert_eq!(bill.tax, Money::ZERO);
        assert_eq!(bill.total, Money::ZERO);
        assert_eq!(bill.share_tenths, None);
        assert_eq!(bill.prior, None);
        assert!(bill.by_character.is_empty());
        assert_eq!(bill.late, None);
        assert_eq!(bill.partial, None);
        assert_eq!(bill.read_at, None);
    }

    #[test]
    fn out_of_range_is_an_error() {
        let history = two_characters();
        let balances = BTreeMap::new();
        assert_eq!(
            build(&history, &Pick::All, Period::Day, i64::MIN, &balances),
            Err(LedgerError::OutOfRange)
        );
        let mut row = journal(1, NOW - 3_600, "brokers_fee", "0.00");
        row.amount = Some(Money::from_ten_thousandths(i64::MIN));
        let overflow = History {
            characters: vec![character(KESSA, "Kessa Dorn", Some(NOW), vec![row])],
        };
        assert_eq!(
            build(&overflow, &Pick::All, Period::All, NOW, &balances),
            Err(LedgerError::OutOfRange)
        );
    }

    #[test]
    fn totals_and_build_of_the_wallet_model_agree() {
        let history = two_characters();
        let balances = BTreeMap::new();
        let pick = Pick::All;
        let part = totals(&Totals {
            history: &history,
            pick: &pick,
            period: Period::Day,
            now: NOW,
            balances: &balances,
        })
        .expect("totals");
        let items = BTreeMap::new();
        let places = BTreeMap::new();
        let hubs = BTreeMap::new();
        let parties = BTreeMap::new();
        let input = Input {
            history: &history,
            pick: &pick,
            period: Period::Day,
            now: NOW,
            items: &items,
            places: &places,
            hubs: &hubs,
            balances: &balances,
            parties: &parties,
            side: Side::All,
            flow: Flow::All,
            kind: None,
            sep: Separators::CommaDot,
        };
        let model = model::build(&input).expect("model");
        assert_eq!(part.ledger, model.ledger);
        assert_eq!(part.since, model.since);
        assert_eq!(part.late, model.late);
        assert_eq!(part.partial, model.partial);
    }
}
