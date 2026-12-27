//! The Markets page and the helpers its modules share.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use crate::Shared;

pub mod books;
pub mod buy_style;
pub mod data;
pub mod explore_view;
pub mod flags;
pub mod footer;
pub mod freight;
pub mod freight_chip;
pub mod history_import;
pub mod hover;
pub mod hub_card;
pub mod hub_job;
pub mod hub_settings;
pub mod hub_update;
pub mod inputs;
pub mod page;
pub mod place;
pub mod restock_view;
pub mod sell_ways;
pub mod settings_store;
pub mod week_sales;

/// The words for an age and whether it is past its limit.
pub fn header_age(age: i64, limit: i64) -> (String, bool) {
    let seconds = age.max(0);
    let text = if seconds < 60 {
        "just now".to_owned()
    } else if seconds < 3_600 {
        format!("{} min old", seconds.div_euclid(60))
    } else {
        format!("{} h old", seconds.div_euclid(3_600))
    };
    (text, seconds > limit)
}

/// The region the destination station sits in, when the game data holds it.
fn region_name(cx: &Shared, station_id: i64) -> String {
    let Some(sde) = cx.sde.as_ref() else {
        return String::new();
    };
    sde.station(station_id)
        .ok()
        .flatten()
        .and_then(|station| sde.system(station.system_id).ok().flatten())
        .map_or_else(String::new, |system| system.region_name)
}

/// The short station name: the part before the first dash, bracketed parts dropped. A moon station
/// uses arabic numbers, as `Jita IV - Moon 4 - …` becomes `Jita 4-4`.
pub(super) fn short_station(name: &str) -> String {
    let unbracketed = without_brackets(name);
    let words: Vec<&str> = unbracketed.split_whitespace().collect();
    let plain = words.join(" ");
    let parts: Vec<&str> = plain.split(" - ").collect();
    let first = parts.first().copied().unwrap_or("");
    if let Some(moon) = parts.get(1).and_then(|part| part.strip_prefix("Moon "))
        && let Some((head, numeral)) = first.rsplit_once(' ')
        && let Some(planet) = roman(numeral)
    {
        return format!("{head} {planet}-{moon}");
    }
    first.to_owned()
}

/// Drops the bracketed parts of a station name, including the spaces around them.
fn without_brackets(name: &str) -> String {
    let mut depth = 0_u32;
    let mut kept = String::new();
    for character in name.chars() {
        match character {
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => kept.push(character),
            _ => {}
        }
    }
    kept
}

/// A roman numeral made of the usual letters, or `None` for anything else.
fn roman(word: &str) -> Option<u32> {
    let digit = |letter| match letter {
        'I' => 1_i32,
        'V' => 5,
        'X' => 10,
        'L' => 50,
        'C' => 100,
        'D' => 500,
        'M' => 1_000,
        _ => 0,
    };
    let mut total = 0_i32;
    let mut previous = 0_i32;
    for letter in word.chars().rev() {
        let value = digit(letter);
        if value == 0 {
            return None;
        }
        if value < previous {
            total = total.checked_sub(value)?;
        } else {
            total = total.checked_add(value)?;
            previous = value;
        }
    }
    u32::try_from(total).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_age_reads_in_whole_units_and_turns_amber_past_its_limit() {
        assert_eq!(header_age(0, 900), ("just now".to_owned(), false));
        assert_eq!(header_age(59, 900), ("just now".to_owned(), false));
        assert_eq!(header_age(60, 900), ("1 min old".to_owned(), false));
        assert_eq!(header_age(120, 900), ("2 min old".to_owned(), false));
        assert_eq!(header_age(900, 900), ("15 min old".to_owned(), false));
        assert_eq!(header_age(901, 900), ("15 min old".to_owned(), true));
        assert_eq!(header_age(1_860, 1_800), ("31 min old".to_owned(), true));
        assert_eq!(header_age(7_200, 900), ("2 h old".to_owned(), true));
        assert_eq!(header_age(-5, 900), ("just now".to_owned(), false));
    }

    #[test]
    fn short_station_names() {
        assert_eq!(
            short_station("Jita IV - Moon 4 - Caldari Navy Assembly Plant"),
            "Jita 4-4"
        );
        assert_eq!(
            short_station("Amarr VIII (Oris) - Emperor Family Academy"),
            "Amarr VIII"
        );
        assert_eq!(
            short_station("Amarr VIII (FromOris) - Emperor Family Academy"),
            "Amarr VIII"
        );
        assert_eq!(
            short_station("Jita IV - Moon 4 - [something] Plant"),
            "Jita 4-4"
        );
    }
}
