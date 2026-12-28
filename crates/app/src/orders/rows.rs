//! The data of the Orders table: every market order of the login characters, with how it stands
//! against The Forge's best price. Nothing here draws or asks the network.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use mop_core::format::group_thousands;
use mop_core::money::Money;
use mop_market::fuzzwork::{Side, Stat};

use crate::Shared;
use crate::build::state::type_name;

/// One market order, as the table shows it.
pub(crate) struct Entry {
    pub sell: bool,
    pub corporation: bool,
    pub item: String,
    pub character: String,
    pub price: Money,
    /// Seconds until the order ends; zero or less when it has ended.
    pub expires_in: Option<i64>,
    /// The Forge's best price on the order's side, when the file has the type.
    pub forge_best: Option<Money>,
    /// How far the order is behind `forge_best`, when it is behind it.
    pub beaten_by: Option<Money>,
}

/// Every order of every login character, sells first, then by item name.
pub(crate) fn entries(cx: &mut Shared, now: i64) -> Vec<Entry> {
    let held = cx.market.held();
    let sde = cx.sde.as_ref();
    let mut entries = Vec::new();
    for character in cx.session.characters() {
        let Some(fetched) = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.orders.as_ref())
        else {
            continue;
        };
        for order in &fetched.data {
            let side = if order.is_buy { Side::Buy } else { Side::Sell };
            let forge_best = held
                .rows
                .get(&(order.type_id, side))
                .map(|row| row.price(side, Stat::Best));
            let beaten_by = forge_best.and_then(|best| {
                let (worse, gap) = if order.is_buy {
                    (order.price < best, best.checked_sub(order.price))
                } else {
                    (order.price > best, order.price.checked_sub(best))
                };
                if worse { gap } else { None }
            });
            entries.push(Entry {
                sell: !order.is_buy,
                corporation: order.is_corporation,
                item: type_name(order.type_id, sde, &mut cx.notices),
                character: character.name.clone(),
                price: order.price,
                expires_in: order.expires.checked_sub(now),
                forge_best,
                beaten_by,
            });
        }
    }
    entries.sort_by(|left, right| {
        right
            .sell
            .cmp(&left.sell)
            .then_with(|| left.item.to_lowercase().cmp(&right.item.to_lowercase()))
            .then_with(|| left.corporation.cmp(&right.corporation))
    });
    entries
}

/// A count with thousands grouped, such as `1,234`.
pub(crate) fn grouped(value: u64) -> String {
    i64::try_from(value).map_or_else(|_| value.to_string(), group_thousands)
}

/// A UTC time as EVE shows it, such as `2026-10-19 14:05`.
pub(crate) fn utc_text(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let within = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        within.div_euclid(3_600),
        within.rem_euclid(3_600).div_euclid(60),
    )
}

/// The year, month and day of a count of days since 1970-01-01 (Howard Hinnant's civil calendar).
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    // Every i64 day count stays far inside i128 and its year fits i64.
    fn checked(days: i64) -> Option<(i64, i64, i64)> {
        let days = i128::from(days);
        let shifted = days.checked_add(719_468)?;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.checked_sub(era.checked_mul(146_097)?)?;
        let year_of_era = day_of_era
            .checked_sub(day_of_era.checked_div(1_460)?)?
            .checked_add(day_of_era.checked_div(36_524)?)?
            .checked_sub(day_of_era.checked_div(146_096)?)?
            .checked_div(365)?;
        let day_of_year = day_of_era.checked_sub(
            year_of_era
                .checked_mul(365)?
                .checked_add(year_of_era.checked_div(4)?)?
                .checked_sub(year_of_era.checked_div(100)?)?,
        )?;
        let month_index = day_of_year
            .checked_mul(5)?
            .checked_add(2)?
            .checked_div(153)?;
        let day = day_of_year
            .checked_sub(
                month_index
                    .checked_mul(153)?
                    .checked_add(2)?
                    .checked_div(5)?,
            )?
            .checked_add(1)?;
        let month = if month_index < 10 {
            month_index.checked_add(3)?
        } else {
            month_index.checked_sub(9)?
        };
        let year = year_of_era.checked_add(era.checked_mul(400)?)?;
        let year = if month <= 2 {
            year.checked_add(1)?
        } else {
            year
        };
        Some((
            i64::try_from(year).ok()?,
            i64::try_from(month).ok()?,
            i64::try_from(day).ok()?,
        ))
    }
    checked(days).unwrap_or((1970, 1, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_times_and_civil_days_read_as_eve_shows_them() {
        assert_eq!(utc_text(0), "1970-01-01 00:00");
        assert_eq!(utc_text(900_000), "1970-01-11 10:00");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
    }

    #[test]
    fn counts_group_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_234), "1,234");
        assert_eq!(grouped(u64::MAX), u64::MAX.to_string());
    }
}
