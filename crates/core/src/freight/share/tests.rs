use super::{LineShare, SharedQuote, UnitCharge, shared_quote, unit_charge};
use crate::freight::{CargoLine, FreightError, FreightQuote, RateCard};
use crate::industry::TypeId;
use crate::money::{Money, Rate};
use crate::volume::Volume;

fn isk(text: &str) -> Money {
    Money::parse_isk(text).unwrap()
}

fn m3(text: &str) -> Volume {
    Volume::parse_decimal(text).unwrap()
}

fn rate(text: &str) -> Rate {
    Rate::parse_percent(text).unwrap()
}

fn line(type_id: TypeId, units: u64, unit_volume: &str, unit_value: &str) -> CargoLine {
    CargoLine {
        type_id,
        units,
        unit_volume: m3(unit_volume),
        unit_value: isk(unit_value),
    }
}

fn share(
    type_id: TypeId,
    units: u64,
    volume: &str,
    collateral: &str,
    fixed: &str,
    total: &str,
) -> LineShare {
    LineShare {
        type_id,
        units,
        volume: isk(volume),
        collateral: isk(collateral),
        fixed: isk(fixed),
        total: isk(total),
    }
}

fn assert_lines_add_up(shared: &SharedQuote) {
    let mut total = Money::ZERO;
    for line in &shared.lines {
        let sum = line
            .volume
            .checked_add(line.collateral)
            .and_then(|part| part.checked_add(line.fixed))
            .unwrap();
        assert_eq!(sum, line.total);
        total = total.checked_add(line.total).unwrap();
    }
    assert_eq!(total, shared.quote.total);
}

#[test]
fn one_hobgoblin_costs_volume_plus_collateral() {
    // 1 Hobgoblin II: 5 m³, 762,300 ISK.
    // Card: 300 ISK/m³ and 1% collateral.
    // Volume: 300 * 5 = 1,500 ISK.
    // Collateral: 1% of 762,300 = 7,623 ISK.
    // Total: 1,500 + 7,623 = 9,123 ISK.
    let card = RateCard {
        per_m3: Some(isk("300")),
        collateral: Some(rate("1")),
        ..RateCard::default()
    };
    let expected = UnitCharge {
        volume: isk("1500"),
        collateral: isk("7623"),
        total: isk("9123"),
    };
    assert_eq!(
        unit_charge(&card, 587, m3("5"), isk("762300")),
        Ok(expected)
    );
    // Contract, jump and minimum prices do not grow with one more unit.
    let with_fixed = RateCard {
        per_m3: Some(isk("300")),
        per_jump: Some(isk("100000")),
        per_contract: Some(isk("50000")),
        collateral: Some(rate("1")),
        minimum: Some(isk("5000000")),
        ..RateCard::default()
    };
    assert_eq!(
        unit_charge(&with_fixed, 587, m3("5"), isk("762300")),
        Ok(expected)
    );
    let shared = shared_quote(&card, 0, &[line(587, 1, "5", "762300")]).unwrap();
    assert_eq!(shared.quote.total, isk("9123"));
    assert_eq!(
        shared.lines,
        vec![share(587, 1, "1500", "7623", "0", "9123")]
    );
    assert_lines_add_up(&shared);
}

#[test]
fn a_cargo_above_the_minimum_has_no_fixed_part() {
    // Card: 1,000 ISK/m³, 1% collateral, 5,000,000 ISK minimum.
    // Line 10: 1,000 units * 5 m³ = 5,000 m³, value 100,000,000 ISK.
    //   Volume 5,000 * 1,000 = 5,000,000; collateral 1% of 100,000,000 = 1,000,000;
    //   line variable = 6,000,000 ISK.
    // Line 20: 100 units * 2 m³ = 200 m³, value 5,000,000 ISK.
    //   Volume 200 * 1,000 = 200,000; collateral 1% of 5,000,000 = 50,000;
    //   line variable = 250,000 ISK.
    // Whole quote: 5,200 m³ -> 5,200,000 + 1,050,000 = 6,250,000 ISK,
    // above the 5,000,000 minimum. Fixed total = 6,250,000 - 6,250,000 = 0.
    let card = RateCard {
        per_m3: Some(isk("1000")),
        collateral: Some(rate("1")),
        minimum: Some(isk("5000000")),
        ..RateCard::default()
    };
    let cargo = [line(10, 1000, "5", "100000"), line(20, 100, "2", "50000")];
    let shared = shared_quote(&card, 0, &cargo).unwrap();
    assert_eq!(
        shared.lines,
        vec![
            share(10, 1000, "5000000", "1000000", "0", "6000000"),
            share(20, 100, "200000", "50000", "0", "250000"),
        ]
    );
    assert_eq!(shared.quote.total, isk("6250000"));
    assert_lines_add_up(&shared);
}

#[test]
fn a_cargo_under_the_minimum_shares_the_missing_part_by_volume() {
    // Card: 1,000 ISK/m³, 5,000,000 ISK minimum.
    // Line 10: 1,000 units * 1 m³ = 1,000 m³, variable 1,000 * 1,000 = 1,000,000 ISK.
    // Line 20: 1,000 units * 3 m³ = 3,000 m³, variable 3,000 * 1,000 = 3,000,000 ISK.
    // Whole quote: variable 4,000,000 is under the minimum, so total is 5,000,000 ISK;
    // fixed total = 1,000,000 ISK.
    // Split by m³, 1,000 : 3,000 = 1 : 3:
    // Line 10 fixed 250,000 -> total 1,250,000 ISK.
    // Line 20 fixed 750,000 -> total 3,750,000 ISK.
    // 1,250,000 + 3,750,000 = 5,000,000 ISK.
    let card = RateCard {
        per_m3: Some(isk("1000")),
        minimum: Some(isk("5000000")),
        ..RateCard::default()
    };
    let cargo = [line(10, 1000, "1", "1"), line(20, 1000, "3", "1")];
    let shared = shared_quote(&card, 0, &cargo).unwrap();
    assert_eq!(
        shared.lines,
        vec![
            share(10, 1000, "1000000", "0", "250000", "1250000"),
            share(20, 1000, "3000000", "0", "750000", "3750000"),
        ]
    );
    assert_eq!(shared.quote.total, isk("5000000"));
    assert_lines_add_up(&shared);
}

#[test]
fn jumps_and_contract_price_are_split_by_volume() {
    // Card: 1,000 ISK/m³, 100,000 ISK per jump, 50,000 ISK per contract; 10 jumps.
    // Line 10: 1 unit * 2 m³ = 2 m³, variable 2,000 ISK.
    // Line 20: 1 unit * 6 m³ = 6 m³, variable 6,000 ISK.
    // One contract: volume 8 * 1,000 = 8,000; jumps 10 * 100,000 = 1,000,000;
    // contract price 50,000; total 1,058,000 ISK.
    // Fixed total = 1,058,000 - 8,000 = 1,050,000 ISK, split by m³ 2 : 6 = 1 : 3:
    // Line 10 fixed 262,500 -> total 264,500 ISK.
    // Line 20 fixed 787,500 -> total 793,500 ISK.
    // 264,500 + 793,500 = 1,058,000 ISK.
    let card = RateCard {
        per_m3: Some(isk("1000")),
        per_jump: Some(isk("100000")),
        per_contract: Some(isk("50000")),
        ..RateCard::default()
    };
    let cargo = [line(10, 1, "2", "1"), line(20, 1, "6", "1")];
    let shared = shared_quote(&card, 10, &cargo).unwrap();
    assert_eq!(
        shared.lines,
        vec![
            share(10, 1, "2000", "0", "262500", "264500"),
            share(20, 1, "6000", "0", "787500", "793500"),
        ]
    );
    assert_eq!(shared.quote.total, isk("1058000"));
    assert_lines_add_up(&shared);
}

#[test]
fn a_total_not_divisible_by_the_lines_still_adds_up() {
    // Card: 100 ISK minimum, no other charges.
    // Three lines, each 1 m³, types 10, 20 and 30.
    // Whole quote: one contract, linear 0, so minimum 100 ISK = 1,000,000 ten-thousandths.
    // Fixed total 1,000,000 over three equal m³ shares:
    // each floor is 333,333 ten-thousandths with remainder 1; the one rest goes to
    // the lower type id, type 10.
    // Fixed: type 10 = 33.3334 ISK; types 20 and 30 = 33.3333 ISK each.
    // 33.3334 + 33.3333 + 33.3333 = 100.0000 ISK.
    let card = RateCard {
        minimum: Some(isk("100")),
        ..RateCard::default()
    };
    let cargo = [
        line(10, 1, "1", "0"),
        line(20, 1, "1", "0"),
        line(30, 1, "1", "0"),
    ];
    let shared = shared_quote(&card, 0, &cargo).unwrap();
    assert_eq!(
        shared.lines,
        vec![
            share(10, 1, "0", "0", "33.3334", "33.3334"),
            share(20, 1, "0", "0", "33.3333", "33.3333"),
            share(30, 1, "0", "0", "33.3333", "33.3333"),
        ]
    );
    assert_eq!(shared.quote.total, isk("100"));
    assert_lines_add_up(&shared);
}

#[test]
fn rounding_ties_go_to_the_lower_type_id_then_the_earlier_line() {
    // Minimum 0.0001 ISK = 1 ten-thousandth, two equal 1 m³ lines.
    // Each half is 0.5 ten-thousandths, so the one rest goes to the lower type id
    // even though type 10 is the later line.
    let card = RateCard {
        minimum: Some(Money::from_ten_thousandths(1)),
        ..RateCard::default()
    };
    let by_type = shared_quote(&card, 0, &[line(30, 1, "1", "0"), line(10, 1, "1", "0")]).unwrap();
    assert_eq!(
        by_type.lines,
        vec![
            share(30, 1, "0", "0", "0", "0"),
            share(10, 1, "0", "0", "0.0001", "0.0001"),
        ]
    );
    assert_lines_add_up(&by_type);
    // With the same type id on both lines, the earlier line gets the rest.
    let by_line = shared_quote(&card, 0, &[line(5, 1, "1", "0"), line(5, 1, "1", "0")]).unwrap();
    assert_eq!(
        by_line.lines,
        vec![
            share(5, 1, "0", "0", "0.0001", "0.0001"),
            share(5, 1, "0", "0", "0", "0"),
        ]
    );
    assert_lines_add_up(&by_line);
}

#[test]
fn several_contracts_add_each_contract_price_to_the_fixed_part() {
    // Card: 1,000 ISK/m³, 50,000 ISK per contract, 1,000 m³ per contract.
    // Line 20: 100 units * 10 m³ = 1,000 m³, variable 1,000,000 ISK.
    // Line 10: 200 units * 5 m³ = 1,000 m³, variable 1,000,000 ISK.
    // The 10 m³ line fills contract 1 (1,000 m³); the 5 m³ line fills contract 2.
    // Each contract: 1,000,000 + 50,000 = 1,050,000 ISK; whole quote 2,100,000 ISK.
    // Fixed total = 2,100,000 - 2,000,000 = 100,000 ISK, split by equal m³:
    // 50,000 each. Each line total 1,050,000 ISK; sum 2,100,000 ISK.
    let card = RateCard {
        per_m3: Some(isk("1000")),
        per_contract: Some(isk("50000")),
        max_m3: Some(m3("1000")),
        ..RateCard::default()
    };
    let cargo = [line(10, 200, "5", "1"), line(20, 100, "10", "1")];
    let shared = shared_quote(&card, 0, &cargo).unwrap();
    assert_eq!(shared.quote.contracts.len(), 2);
    assert_eq!(
        shared.lines,
        vec![
            share(10, 200, "1000000", "0", "50000", "1050000"),
            share(20, 100, "1000000", "0", "50000", "1050000"),
        ]
    );
    assert_eq!(shared.quote.total, isk("2100000"));
    assert_lines_add_up(&shared);
}

#[test]
fn zero_volume_lines_share_the_fixed_part_by_units() {
    // Card: 1,000 ISK/m³, 50,000 ISK per contract.
    // Line 10: 1 unit of 0 m³; line 20: 3 units of 0 m³.
    // Whole quote: 0 m³, so one contract costs its 50,000 ISK price; fixed total 50,000.
    // No line has volume, so split by units 1 : 3:
    // Line 10 fixed 12,500 -> total 12,500 ISK.
    // Line 20 fixed 37,500 -> total 37,500 ISK.
    // 12,500 + 37,500 = 50,000 ISK.
    let card = RateCard {
        per_m3: Some(isk("1000")),
        per_contract: Some(isk("50000")),
        ..RateCard::default()
    };
    let cargo = [line(10, 1, "0", "1"), line(20, 3, "0", "1")];
    let shared = shared_quote(&card, 0, &cargo).unwrap();
    assert_eq!(
        shared.lines,
        vec![
            share(10, 1, "0", "0", "12500", "12500"),
            share(20, 3, "0", "0", "37500", "37500"),
        ]
    );
    assert_eq!(shared.quote.total, isk("50000"));
    assert_lines_add_up(&shared);
}

#[test]
fn empty_cargo_has_zero_total_and_no_lines() {
    let card = RateCard {
        per_m3: Some(isk("300")),
        per_jump: Some(isk("100000")),
        minimum: Some(isk("5000000")),
        ..RateCard::default()
    };
    let expected = SharedQuote {
        quote: FreightQuote {
            contracts: Vec::new(),
            total: Money::ZERO,
        },
        lines: Vec::new(),
    };
    assert_eq!(shared_quote(&card, 10, &[]), Ok(expected));
}

#[test]
fn a_line_too_big_for_one_contract_is_refused() {
    let card = RateCard {
        max_m3: Some(m3("1000")),
        ..RateCard::default()
    };
    assert_eq!(
        shared_quote(&card, 0, &[line(587, 1, "2500", "1")]),
        Err(FreightError::CannotCarry(587))
    );
}

#[test]
fn unit_charge_refuses_items_a_contract_cannot_hold_and_negative_rates() {
    let by_volume = RateCard {
        max_m3: Some(m3("1000")),
        ..RateCard::default()
    };
    assert_eq!(
        unit_charge(&by_volume, 587, m3("2500"), isk("1")),
        Err(FreightError::CannotCarry(587))
    );
    let by_value = RateCard {
        max_collateral: Some(isk("1000000000")),
        ..RateCard::default()
    };
    assert_eq!(
        unit_charge(&by_value, 40, m3("10"), isk("1000000001")),
        Err(FreightError::CannotCarry(40))
    );
    let negative_unit = unit_charge(&by_volume, 34, Volume::from_ten_thousandths(-100), isk("1"));
    assert_eq!(negative_unit, Err(FreightError::CannotCarry(34)));
    let negative_rate = RateCard {
        per_m3: Some(isk("-1")),
        ..RateCard::default()
    };
    assert_eq!(
        unit_charge(&negative_rate, 34, m3("1"), isk("1")),
        Err(FreightError::NegativeRate)
    );
    let at_limit = RateCard {
        max_m3: Some(m3("1000")),
        max_collateral: Some(isk("1000")),
        ..RateCard::default()
    };
    assert_eq!(
        unit_charge(&at_limit, 1, m3("1000"), isk("1000")),
        Ok(UnitCharge {
            volume: Money::ZERO,
            collateral: Money::ZERO,
            total: Money::ZERO,
        })
    );
}

#[test]
fn unit_charge_allows_zero_volume_and_value_and_refuses_negative_value() {
    let card = RateCard {
        per_m3: Some(isk("300")),
        collateral: Some(rate("1")),
        ..RateCard::default()
    };
    assert_eq!(
        unit_charge(&card, 34, Volume::default(), Money::ZERO),
        Ok(UnitCharge {
            volume: Money::ZERO,
            collateral: Money::ZERO,
            total: Money::ZERO,
        })
    );
    assert_eq!(
        unit_charge(&card, 34, m3("1"), isk("-1")),
        Err(FreightError::CannotCarry(34))
    );
}

#[test]
fn lines_with_zero_units_are_left_out_of_the_split() {
    let card = RateCard {
        minimum: Some(isk("100")),
        ..RateCard::default()
    };
    let shared = shared_quote(&card, 0, &[line(10, 0, "1", "1"), line(20, 1, "1", "0")]).unwrap();
    assert_eq!(shared.lines, vec![share(20, 1, "0", "0", "100", "100")]);
    assert_lines_add_up(&shared);
}

#[test]
fn allocate_fixed_splits_a_negative_total_with_negative_sign() {
    use super::{Weight, allocate_fixed};

    let weights = [
        Weight {
            type_id: 10,
            size: 1,
        },
        Weight {
            type_id: 20,
            size: 1,
        },
    ];
    assert_eq!(
        allocate_fixed(isk("-100.00"), &weights),
        Ok(vec![isk("-50.00"), isk("-50.00")])
    );
    assert_eq!(
        allocate_fixed(Money::ZERO, &weights),
        Ok(vec![Money::ZERO, Money::ZERO])
    );
}

#[test]
fn overflowing_charges_are_an_error() {
    let card = RateCard {
        per_m3: Some(isk("922337203685477")),
        ..RateCard::default()
    };
    let cargo = [line(34, 1_000_000, "0.01", "1")];
    assert_eq!(shared_quote(&card, 0, &cargo), Err(FreightError::Overflow));
    assert_eq!(
        unit_charge(&card, 34, m3("2"), isk("1")),
        Err(FreightError::Overflow)
    );
}
