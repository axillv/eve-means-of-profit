//! The saved number style: which separators every number is written with, and whether it may be
//! shortened. It is saved as two named settings, and the app holds it in the window's context.

use egui::Context;
use mop_store::{Store, StoreError};

use crate::Shared;
use crate::kit::fmt::Separators;
use crate::kit::locale;
use crate::kit::numbers::{self, Compact, NumberStyle};
use crate::status::Notice;

const KEY_SEPARATORS: &str = "numbers.separators";
const KEY_LENGTH: &str = "numbers.length";

/// Every separator choice, with the word it is saved as.
const SEPARATORS: [(Separators, &str); 3] = [
    (Separators::CommaDot, "comma_dot"),
    (Separators::DotComma, "dot_comma"),
    (Separators::SpaceComma, "space_comma"),
];

/// Every length choice, with the word it is saved as.
const LENGTHS: [(Compact, &str); 3] = [
    (Compact::Auto, "auto"),
    (Compact::Always, "short"),
    (Compact::Never, "full"),
];

/// The saved style. `None` when the player never chose one. A saved word this version does not know
/// counts as not chosen.
pub fn load(store: &Store) -> Result<Option<NumberStyle>, StoreError> {
    let separators = store.setting(KEY_SEPARATORS)?.and_then(|word| {
        SEPARATORS
            .iter()
            .find(|(_, saved)| *saved == word)
            .map(|(choice, _)| *choice)
    });
    let compact = store.setting(KEY_LENGTH)?.and_then(|word| {
        LENGTHS
            .iter()
            .find(|(_, saved)| *saved == word)
            .map(|(choice, _)| *choice)
    });
    Ok(separators.map(|separators| NumberStyle {
        separators,
        compact: compact.unwrap_or_default(),
    }))
}

/// Saves `style` and makes the app use it. A save that fails becomes a notice, and the style stays
/// for this run.
pub fn choose(cx: &mut Shared, ctx: &Context, style: NumberStyle) {
    numbers::set_style(ctx, style);
    let words = [
        (
            KEY_SEPARATORS,
            SEPARATORS
                .iter()
                .find(|(choice, _)| *choice == style.separators)
                .map(|(_, word)| *word),
        ),
        (
            KEY_LENGTH,
            LENGTHS
                .iter()
                .find(|(choice, _)| *choice == style.compact)
                .map(|(_, word)| *word),
        ),
    ];
    for (key, word) in words {
        if let Some(word) = word
            && let Err(error) = cx.store.set_setting(key, word)
        {
            cx.notices.push(Notice::error(format!(
                "Could not save the settings: {error}"
            )));
            return;
        }
    }
}

/// Makes the app use the saved style at start. Without one it keeps the app's own default.
pub fn start(ctx: &Context, store: &Store) -> Result<(), StoreError> {
    if let Some(style) = load(store)? {
        numbers::set_style(ctx, style);
    }
    Ok(())
}

/// Uses the computer's own separators while the player has not chosen a style. The program calls
/// this once at start; tests do not, so their numbers never depend on the machine.
pub fn use_computer_style(cx: &mut Shared, ctx: &Context) {
    match load(&cx.store) {
        Ok(Some(_)) => {}
        Ok(None) => numbers::set_style(ctx, locale::from_computer()),
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the settings: {error}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use mop_store::Store;
    use tempfile::TempDir;

    use super::*;

    fn store(dir: &TempDir) -> Store {
        Store::open(&dir.path().join("user.sqlite"), 1_000)
            .expect("the store opens")
            .store
    }

    #[test]
    fn a_new_store_has_no_style_and_keeps_the_default() {
        let dir = TempDir::new().expect("a temporary directory");
        let ctx = Context::default();
        let store = store(&dir);
        assert_eq!(load(&store).expect("the store reads"), None);
        start(&ctx, &store).expect("the store reads");
        assert_eq!(numbers::style(&ctx), NumberStyle::default());
    }

    #[test]
    fn each_choice_is_used_at_the_next_start() {
        for (separators, separator_word) in SEPARATORS {
            for (compact, length_word) in LENGTHS {
                let dir = TempDir::new().expect("a temporary directory");
                let mut store = store(&dir);
                store
                    .set_setting(KEY_SEPARATORS, separator_word)
                    .expect("saves");
                store.set_setting(KEY_LENGTH, length_word).expect("saves");
                let ctx = Context::default();
                start(&ctx, &store).expect("the store reads");
                assert_eq!(
                    numbers::style(&ctx),
                    NumberStyle {
                        separators,
                        compact
                    }
                );
            }
        }
    }

    #[test]
    fn a_word_from_a_later_version_counts_as_not_chosen() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut store = store(&dir);
        store
            .set_setting(KEY_SEPARATORS, "apostrophe")
            .expect("saves");
        assert_eq!(load(&store).expect("the store reads"), None);
    }
}
