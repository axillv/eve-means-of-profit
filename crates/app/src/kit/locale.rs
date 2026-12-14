//! A number's style from the computer's region.
//!
//! A new player sees numbers the way their computer writes them, until they choose a style in
//! Settings. The region picks the separators only; how far a number may be shortened is the app's
//! own choice.

use crate::kit::fmt::Separators;
use crate::kit::numbers::{Compact, NumberStyle};

/// The separators a region writes numbers with, from a BCP 47 tag such as `de-DE`, `en_US` or `fr`.
///
/// The language is the part before the first `-` or `_`, in any case; the region is the part after
/// it, which may be missing. A tag that says nothing readable, such as an empty string or `???`,
/// gets [`Separators::CommaDot`].
pub fn separators_for(tag: &str) -> Separators {
    let mut parts = tag.split(['-', '_']);
    let language = parts.next().unwrap_or_default().to_lowercase();
    let region = parts.next().unwrap_or_default().to_uppercase();
    // Swiss and Liechtenstein numbers group with an apostrophe and take a dot before the decimals;
    // of the three the app writes, comma-dot is the nearest.
    if region == "CH" || region == "LI" {
        return Separators::CommaDot;
    }
    // European Portuguese groups with a space, while Brazilian Portuguese uses a dot.
    if language == "pt" && region == "PT" {
        return Separators::SpaceComma;
    }
    match language.as_str() {
        "de" | "nl" | "it" | "es" | "pt" | "da" | "id" | "tr" | "el" | "ro" | "hr" | "sl"
        | "sr" | "vi" => Separators::DotComma,
        "fr" | "ru" | "pl" | "cs" | "sk" | "sv" | "nb" | "nn" | "no" | "fi" | "uk" | "hu"
        | "bg" | "lt" | "lv" | "et" | "be" | "kk" => Separators::SpaceComma,
        // English, Japanese, Chinese, Korean and every region the app does not know.
        _ => Separators::CommaDot,
    }
}

/// The computer's style: the separators its region writes numbers with, and numbers that shorten
/// only when they do not fit. The region is unknown, or says nothing readable, on many machines;
/// that gives the app's default, [`Separators::CommaDot`].
pub fn from_computer() -> NumberStyle {
    NumberStyle {
        separators: separators_for(&sys_locale::get_locale().unwrap_or_default()),
        compact: Compact::Auto,
    }
}

#[cfg(test)]
mod tests {
    use super::{from_computer, separators_for};
    use crate::kit::fmt::Separators::{self, CommaDot, DotComma, SpaceComma};
    use crate::kit::numbers::Compact;

    fn tags_give(tags: &[&str], expected: Separators) {
        for tag in tags {
            assert_eq!(separators_for(tag), expected, "{tag}");
        }
    }

    #[test]
    fn a_dot_groups_the_thousands_in_most_of_europe() {
        tags_give(
            &[
                "de-DE", "de", "nl", "nl-NL", "es_ES", "es", "pt-BR", "it-IT",
            ],
            DotComma,
        );
    }

    #[test]
    fn a_space_groups_the_thousands_in_the_north_and_the_east() {
        tags_give(
            &[
                "fr-FR", "sv-SE", "ru", "ru-RU", "pt-PT", "pl-PL", "nb-NO", "fi",
            ],
            SpaceComma,
        );
    }

    #[test]
    fn a_comma_groups_the_thousands_everywhere_else() {
        tags_give(
            &["en-US", "en-GB", "ja-JP", "zh-CN", "ko-KR", "", "???", "en"],
            CommaDot,
        );
    }

    #[test]
    fn swiss_and_liechtenstein_numbers_read_comma_dot_whatever_the_language() {
        tags_give(&["de-CH", "fr-CH", "it-CH", "de-LI"], CommaDot);
    }

    #[test]
    fn the_computers_style_lets_numbers_shorten_when_they_do_not_fit() {
        assert_eq!(from_computer().compact, Compact::Auto);
    }
}
