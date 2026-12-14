//! A number's style: full or short to fit, and the style the app holds.
//!
//! A column shows its numbers in full while they fit and only shortens them when they do not,
//! so a narrow table stays readable and a wide one loses nothing. The player can also ask for
//! the short or the full form everywhere.

use egui::{Color32, Context, FontId, Id, Ui};
use mop_core::money::Money;

use crate::kit::fmt::{self, Separators};

/// The id the app's number style is kept under in egui's memory.
const STYLE_ID: &str = "kit_number_style";

/// Whether a number may be shortened to fit its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Compact {
    /// Full when it fits, short only when it does not.
    #[default]
    Auto,
    /// Always short, however much room there is.
    Always,
    /// Always full, however little room there is.
    Never,
}

/// How every number in the app is written: its separators and whether it may be short.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NumberStyle {
    /// The digits' separators.
    pub separators: Separators,
    /// Whether a number may be shortened.
    pub compact: Compact,
}

/// The text for `amount` in a space `room` points wide.
///
/// [`Compact::Never`] gives the full form and [`Compact::Always`] the short one;
/// [`Compact::Auto`] gives the full form when `width_of` measures it as no wider than `room` and
/// the short form otherwise. `width_of` measures a text in the cell's font.
pub fn fit(amount: Money, style: NumberStyle, room: f32, width_of: impl Fn(&str) -> f32) -> String {
    match style.compact {
        Compact::Never => fmt::isk(amount, style.separators),
        Compact::Always => fmt::short(amount, style.separators),
        Compact::Auto => {
            let full = fmt::isk(amount, style.separators);
            if width_of(&full) <= room {
                full
            } else {
                fmt::short(amount, style.separators)
            }
        }
    }
}

/// Sets the style this app window uses, kept in egui's memory for the whole context.
pub fn set_style(ctx: &Context, style: NumberStyle) {
    ctx.data_mut(|data| data.insert_temp(Id::new(STYLE_ID), style));
}

/// The style this app window uses, the default when none was set.
pub fn style(ctx: &Context) -> NumberStyle {
    ctx.data(|data| data.get_temp(Id::new(STYLE_ID)))
        .unwrap_or_default()
}

/// [`fit`] with the app's style and the width of `text` in `font`, measured with `ctx.fonts_mut`.
#[expect(
    clippy::needless_pass_by_value,
    reason = "a caller holds one font for several numbers and hands it over; the measure copies it"
)]
pub fn fit_in(ui: &Ui, amount: Money, room: f32, font: FontId) -> String {
    let width_of = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
    };
    fit(amount, style(ui.ctx()), room, width_of)
}

#[cfg(test)]
mod tests {
    use mop_core::money::Money;

    use super::Compact::{Always, Auto, Never};
    use super::Separators::{CommaDot, DotComma};
    use super::{Compact, NumberStyle, Separators, fit, set_style, style};

    /// Eight points for every character, as a narrow table cell might measure.
    fn eight_points(text: &str) -> f32 {
        #[expect(
            clippy::cast_precision_loss,
            reason = "a test string holds far fewer characters than 2^24, so f32 counts them exactly"
        )]
        let chars = text.chars().count() as f32;
        chars * 8.0
    }

    fn whole_isk(amount: i64) -> Money {
        Money::from_ten_thousandths(amount * 10_000)
    }

    fn with(compact: Compact, separators: Separators) -> NumberStyle {
        NumberStyle {
            separators,
            compact,
        }
    }

    #[test]
    fn auto_shows_full_when_it_fits_and_short_when_it_does_not() {
        let amount = whole_isk(1_089_000);
        assert_eq!(
            fit(amount, with(Auto, CommaDot), 200.0, eight_points),
            "1,089,000.00"
        );
        assert_eq!(
            fit(amount, with(Auto, CommaDot), 40.0, eight_points),
            "1.1M"
        );
    }

    #[test]
    fn always_and_never_ignore_the_room() {
        let amount = whole_isk(1_089_000);
        assert_eq!(
            fit(amount, with(Always, CommaDot), 200.0, eight_points),
            "1.1M"
        );
        assert_eq!(
            fit(amount, with(Never, CommaDot), 10.0, eight_points),
            "1,089,000.00"
        );
    }

    #[test]
    fn fit_writes_the_style_separators() {
        let amount = whole_isk(1_089_000);
        assert_eq!(
            fit(amount, with(Auto, DotComma), 200.0, eight_points),
            "1.089.000,00"
        );
        assert_eq!(
            fit(amount, with(Always, DotComma), 200.0, eight_points),
            "1,1M"
        );
    }

    #[test]
    fn a_number_exactly_as_wide_as_the_room_is_full() {
        let amount = whole_isk(1_089_000);
        let width = eight_points("1,089,000.00");
        assert_eq!(
            fit(amount, with(Auto, CommaDot), width, eight_points),
            "1,089,000.00"
        );
        assert_eq!(
            fit(amount, with(Auto, CommaDot), width - 1.0, eight_points),
            "1.1M"
        );
    }

    #[test]
    fn the_default_style_is_comma_dot_and_auto() {
        let default = NumberStyle::default();
        assert_eq!(default.separators, CommaDot);
        assert_eq!(default.compact, Auto);
    }

    #[test]
    fn the_style_round_trips_through_the_context() {
        let ctx = egui::Context::default();
        assert_eq!(style(&ctx), NumberStyle::default());
        let chosen = with(Never, DotComma);
        set_style(&ctx, chosen);
        assert_eq!(style(&ctx), chosen);
    }
}
