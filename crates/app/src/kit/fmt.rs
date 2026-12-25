//! Number formats: separators, full ISK, short ISK and counts.
//!
//! Every number the pages show comes through here, so a page never formats ISK, a count or a
//! rate itself and every page follows the player's chosen separators.

use mop_core::money::Money;
use mop_core::volume::Volume;

/// Ten-thousandths of ISK in one whole ISK.
const TEN_THOUSANDTHS_PER_ISK: u128 = 10_000;
/// Ten-thousandths of a m³ in one whole m³.
const TEN_THOUSANDTHS_PER_M3: u128 = 10_000;
/// The smallest volume shown in whole m³, in ten-thousandths of a m³.
const WHOLE_M3_FROM: i128 = 1_000 * 10_000;
/// The smallest amount shown in whole ISK, in ten-thousandths of ISK.
const WHOLE_ISK_FROM: u128 = 1_000 * TEN_THOUSANDTHS_PER_ISK;
/// Ten-thousandths of ISK in one million ISK: the size at which the short form starts.
const MILLION_TEN_THOUSANDTHS: u128 = 1_000_000 * TEN_THOUSANDTHS_PER_ISK;
/// The units of the short form, smallest first: its letter, its size in ten-thousandths of ISK,
/// and its decimals as a factor of ten (`10` for one decimal, `100` for two).
const SHORT_UNITS: [(char, u128, u128); 3] = [
    ('M', 1_000_000 * TEN_THOUSANDTHS_PER_ISK, 10),
    ('B', 1_000_000_000 * TEN_THOUSANDTHS_PER_ISK, 100),
    ('T', 1_000_000_000_000 * TEN_THOUSANDTHS_PER_ISK, 100),
];

/// How digits are grouped and decimals are marked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Separators {
    /// A comma between groups and a dot before the decimals: `1,089,000.00`.
    #[default]
    CommaDot,
    /// A dot between groups and a comma before the decimals: `1.089.000,00`.
    DotComma,
    /// A narrow no-break space between groups and a comma before the decimals: `1 089 000,00`.
    SpaceComma,
}

impl Separators {
    /// The character between groups of three digits.
    pub fn group(self) -> char {
        match self {
            Self::CommaDot => ',',
            Self::DotComma => '.',
            Self::SpaceComma => '\u{202F}',
        }
    }

    /// The character before the decimals.
    pub fn decimal(self) -> char {
        match self {
            Self::CommaDot => '.',
            Self::DotComma | Self::SpaceComma => ',',
        }
    }
}

/// The amount rounded to 0.01 ISK, grouped by thousands, always with two decimals.
///
/// A leading `-` marks a negative amount; an amount that rounds to zero has no sign.
pub fn isk(amount: Money, sep: Separators) -> String {
    let raw = i128::from(amount.ten_thousandths());
    let cents = round_half_away(raw.unsigned_abs(), 100);
    let sign = if raw < 0 && cents != 0 { "-" } else { "" };
    let whole = group_digits(&(cents / 100).to_string(), sep.group());
    let part = cents % 100;
    format!("{sign}{whole}{}{part:02}", sep.decimal())
}

/// The amount for a headline or an axis, short enough to fit a narrow column.
///
/// Under one million ISK it shows whole ISK, grouped and with no decimals. From there it uses
/// `M`, `B` or `T` with one or two decimals, dropping trailing zeros, and moves up a unit when
/// rounding reaches a thousand of it. A value that rounds to zero is `0`.
pub fn short(amount: Money, sep: Separators) -> String {
    let raw = i128::from(amount.ten_thousandths());
    let a = raw.unsigned_abs();
    let sign = if raw < 0 { "-" } else { "" };
    if a < MILLION_TEN_THOUSANDTHS {
        let whole = round_half_away(a, TEN_THOUSANDTHS_PER_ISK);
        if whole == 0 {
            return "0".to_owned();
        }
        return format!("{sign}{}", group_digits(&whole.to_string(), sep.group()));
    }
    let mut index = SHORT_UNITS
        .iter()
        .rposition(|&(_, size, _)| a >= size)
        .unwrap_or(0);
    while let Some(&(letter, size, factor)) = SHORT_UNITS.get(index) {
        let scaled = round_half_away(a * factor, size);
        if scaled < 1000 * factor {
            return format_unit(sign, scaled, factor, letter, sep);
        }
        index += 1;
    }
    // No `i64` amount reaches 1,000 T, so this only keeps a value from being lost if one ever did.
    SHORT_UNITS.last().map_or_else(
        || sign.to_owned(),
        |&(letter, size, factor)| {
            format_unit(sign, round_half_away(a * factor, size), factor, letter, sep)
        },
    )
}

/// The dash shown for a missing number on the Markets page.
pub const MISSING: &str = "–";

/// The amount as a Markets table cell writes it: cents under 1,000 ISK, whole grouped ISK up to
/// a million, then the short form.
pub fn cell(amount: Money, sep: Separators) -> String {
    let raw = i128::from(amount.ten_thousandths());
    let magnitude = raw.unsigned_abs();
    if magnitude < WHOLE_ISK_FROM {
        return isk(amount, sep);
    }
    if magnitude < MILLION_TEN_THOUSANDTHS {
        let whole = round_half_away(magnitude, TEN_THOUSANDTHS_PER_ISK);
        let sign = if raw < 0 && whole != 0 { "-" } else { "" };
        return format!("{sign}{}", group_digits(&whole.to_string(), sep.group()));
    }
    short(amount, sep)
}

/// A volume for a footer: whole grouped m³ from 1,000 m³ up, else the exact value.
pub fn volume(volume: Volume, sep: Separators) -> String {
    let raw = i128::from(volume.ten_thousandths());
    if raw >= WHOLE_M3_FROM {
        let whole = round_half_away(raw.unsigned_abs(), TEN_THOUSANDTHS_PER_M3);
        return group_digits(&whole.to_string(), sep.group());
    }
    let exact = volume.to_plain();
    if sep.decimal() == '.' {
        exact
    } else {
        exact.replace('.', &sep.decimal().to_string())
    }
}

/// A count of things, grouped, followed by the noun: `1 item`, `0 items`, `1,204 stacks`.
///
/// The noun takes a plain `s` in the plural; callers pass nouns that do.
pub fn count(n: u64, noun: &str, sep: Separators) -> String {
    let number = group_digits(&n.to_string(), sep.group());
    let plural = if n == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}

/// The number of units sold a day, with no unit in the text: `6.2`, `45`, `1,204`.
///
/// It is rounded half away from zero to one decimal first; a value under 10 keeps that decimal
/// and a larger one is rounded to a whole number and grouped. Zero, a negative rate and a rate
/// that is not finite are all `0`.
pub fn per_day(rate: f64, sep: Separators) -> String {
    if !rate.is_finite() || rate < 0.0 {
        return "0".to_owned();
    }
    let tenths = round_half_away_float(rate * 10.0);
    if tenths < 100.0 {
        if tenths < 1.0 {
            return "0".to_owned();
        }
        let digits = format!("{tenths:.0}");
        let (whole, part) = digits
            .as_str()
            .split_at_checked(digits.len().saturating_sub(1))
            .unwrap_or(("0", ""));
        let whole = if whole.is_empty() { "0" } else { whole };
        return format!("{whole}{}{part}", sep.decimal());
    }
    let whole = round_half_away_float(tenths / 10.0);
    group_digits(&format!("{whole:.0}"), sep.group())
}

/// Rounds `value / scale` half away from zero, for a non-negative `value` and a positive `scale`.
fn round_half_away(value: u128, scale: u128) -> u128 {
    (value + scale / 2) / scale
}

/// Rounds a non-negative float half away from zero to a whole number.
fn round_half_away_float(value: f64) -> f64 {
    if value < 0.0 {
        -((-value + 0.5).floor())
    } else {
        (value + 0.5).floor()
    }
}

/// Writes one short-form unit: the grouped whole, the decimals that are not zero, then the letter.
fn format_unit(sign: &str, scaled: u128, factor: u128, letter: char, sep: Separators) -> String {
    let whole = group_digits(&(scaled / factor).to_string(), sep.group());
    let part = scaled % factor;
    if part == 0 {
        return format!("{sign}{whole}{letter}");
    }
    let width = factor.to_string().len().saturating_sub(1);
    let mut digits = format!("{part:0width$}");
    while digits.ends_with('0') {
        digits.pop();
    }
    format!("{sign}{whole}{}{digits}{letter}", sep.decimal())
}

/// Puts `group` between every three digits of `digits`, counted from the right.
fn group_digits(digits: &str, group: char) -> String {
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3 + 1);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(group);
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use mop_core::money::Money;
    use mop_core::volume::Volume;

    use super::Separators::{CommaDot, DotComma, SpaceComma};
    use super::{cell, count, isk, per_day, short, volume};

    fn tt(count: i64) -> Money {
        Money::from_ten_thousandths(count)
    }

    fn whole_isk(amount: i64) -> Money {
        tt(amount * 10_000)
    }

    fn isk_amount(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn m3(text: &str) -> Volume {
        Volume::parse_decimal(text).expect("a volume")
    }

    #[test]
    fn isk_rounds_to_cents_and_groups_in_each_style() {
        let amount = whole_isk(1_089_000);
        assert_eq!(isk(amount, CommaDot), "1,089,000.00");
        assert_eq!(isk(amount, DotComma), "1.089.000,00");
        assert_eq!(isk(amount, SpaceComma), "1\u{202F}089\u{202F}000,00");
        assert_eq!(isk(tt(-100), CommaDot), "-0.01");
    }

    #[test]
    fn isk_rounds_half_away_from_zero() {
        assert_eq!(isk(tt(21_250), CommaDot), "2.13");
        assert_eq!(isk(tt(-21_250), CommaDot), "-2.13");
        assert_eq!(isk(tt(-49), CommaDot), "0.00");
        assert_eq!(isk(tt(-50), CommaDot), "-0.01");
        assert_eq!(isk(tt(0), CommaDot), "0.00");
        assert_eq!(isk(tt(i64::MAX), CommaDot), "922,337,203,685,477.58");
        assert_eq!(isk(tt(i64::MIN), DotComma), "-922.337.203.685.477,58");
    }

    #[test]
    fn short_shows_whole_isk_under_a_million() {
        assert_eq!(short(whole_isk(16_350), CommaDot), "16,350");
        assert_eq!(short(whole_isk(16_350), DotComma), "16.350");
        assert_eq!(short(whole_isk(-950), CommaDot), "-950");
        assert_eq!(short(whole_isk(999_999), CommaDot), "999,999");
        assert_eq!(short(tt(-49), CommaDot), "0");
        assert_eq!(short(tt(0), CommaDot), "0");
    }

    #[test]
    fn short_millions_use_one_decimal() {
        assert_eq!(short(whole_isk(186_400_000), CommaDot), "186.4M");
        assert_eq!(short(whole_isk(186_400_000), DotComma), "186,4M");
        assert_eq!(short(whole_isk(4_100_000), CommaDot), "4.1M");
        assert_eq!(short(whole_isk(1_000_000), CommaDot), "1M");
        assert_eq!(short(whole_isk(21_349_999), CommaDot), "21.3M");
        assert_eq!(short(whole_isk(500_000_000), CommaDot), "500M");
        assert_eq!(short(whole_isk(-4_100_000), CommaDot), "-4.1M");
    }

    #[test]
    fn short_moves_up_a_unit_when_rounding_reaches_a_thousand() {
        assert_eq!(short(whole_isk(999_960_000), CommaDot), "1B");
        assert_eq!(short(whole_isk(999_999_999_999), CommaDot), "1T");
    }

    #[test]
    fn short_billions_and_trillions_use_two_decimals() {
        assert_eq!(short(whole_isk(1_250_000_000), CommaDot), "1.25B");
        assert_eq!(short(whole_isk(1_200_000_000), CommaDot), "1.2B");
        assert_eq!(short(whole_isk(2_500_000_000_000), CommaDot), "2.5T");
    }

    #[test]
    fn count_groups_and_pluralises() {
        assert_eq!(count(1, "item", CommaDot), "1 item");
        assert_eq!(count(0, "item", CommaDot), "0 items");
        assert_eq!(count(1204, "stack", CommaDot), "1,204 stacks");
        assert_eq!(count(1204, "stack", DotComma), "1.204 stacks");
        assert_eq!(count(1204, "stack", SpaceComma), "1\u{202F}204 stacks");
        assert_eq!(
            count(u64::MAX, "stack", CommaDot),
            "18,446,744,073,709,551,615 stacks"
        );
    }

    #[test]
    fn per_day_keeps_one_decimal_under_ten() {
        assert_eq!(per_day(6.24, CommaDot), "6.2");
        assert_eq!(per_day(6.24, DotComma), "6,2");
        assert_eq!(per_day(6.25, CommaDot), "6.3");
        assert_eq!(per_day(0.5, CommaDot), "0.5");
        assert_eq!(per_day(9.9, CommaDot), "9.9");
    }

    #[test]
    fn per_day_is_whole_and_grouped_from_ten() {
        assert_eq!(per_day(45.4, CommaDot), "45");
        assert_eq!(per_day(9.96, CommaDot), "10");
        assert_eq!(per_day(1204.4, CommaDot), "1,204");
        assert_eq!(per_day(1204.4, DotComma), "1.204");
    }

    #[test]
    fn per_day_zero_negative_and_non_finite_are_zero() {
        assert_eq!(per_day(0.0, CommaDot), "0");
        assert_eq!(per_day(-3.0, CommaDot), "0");
        assert_eq!(per_day(f64::NAN, CommaDot), "0");
        assert_eq!(per_day(f64::INFINITY, CommaDot), "0");
        assert_eq!(per_day(0.04, CommaDot), "0");
    }

    #[test]
    fn cell_cents_under_a_thousand_whole_to_a_million_then_short() {
        assert_eq!(cell(isk_amount("291.56"), CommaDot), "291.56");
        assert_eq!(cell(isk_amount("4.10"), CommaDot), "4.10");
        assert_eq!(cell(isk_amount("850.00"), CommaDot), "850.00");
        assert_eq!(cell(isk_amount("526.84"), CommaDot), "526.84");
        assert_eq!(cell(isk_amount("104.70"), CommaDot), "104.70");
        assert_eq!(cell(isk_amount("4.10"), DotComma), "4,10");
        assert_eq!(cell(isk_amount("999.99"), CommaDot), "999.99");
        assert_eq!(cell(isk_amount("1000"), CommaDot), "1,000");
        assert_eq!(cell(isk_amount("1000"), DotComma), "1.000");
        assert_eq!(cell(isk_amount("39,967"), CommaDot), "39,967");
        assert_eq!(cell(isk_amount("999,999"), CommaDot), "999,999");
        assert_eq!(cell(isk_amount("1,000,000"), CommaDot), "1M");
        assert_eq!(cell(isk_amount("39,700,000"), CommaDot), "39.7M");
        assert_eq!(cell(isk_amount("297,136"), CommaDot), "297,136");
        assert_eq!(cell(whole_isk(-4_100_000), CommaDot), "-4.1M");
        assert_eq!(cell(whole_isk(-291_600), CommaDot), "-291,600");
        assert_eq!(cell(isk_amount("-4.10"), CommaDot), "-4.10");
    }

    #[test]
    fn volume_is_whole_grouped_from_a_thousand_and_exact_below() {
        assert_eq!(volume(m3("0"), CommaDot), "0");
        assert_eq!(volume(m3("50"), CommaDot), "50");
        assert_eq!(volume(m3("999.5"), CommaDot), "999.5");
        assert_eq!(volume(m3("999.5"), DotComma), "999,5");
        assert_eq!(volume(m3("1000"), CommaDot), "1,000");
        assert_eq!(volume(m3("27818.10"), CommaDot), "27,818");
        assert_eq!(volume(m3("27818.50"), CommaDot), "27,819");
        assert_eq!(volume(m3("27818"), DotComma), "27.818");
    }
}
