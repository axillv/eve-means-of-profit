//! The Net worth page: what the owned items and the wallets are worth, and how that changes.

pub mod data;
pub mod hidden;
pub mod model;
pub mod page;
pub mod plot;
pub mod record;
pub mod summary;
pub mod today;

pub use page::NetWorthPage;

use std::collections::{BTreeMap, BTreeSet};

use mop_core::net_worth::CharacterKey;
use mop_store::{Store, StoreError};

use crate::kit::character_filter::Pick;
use crate::session::Session;

/// Followed by a character id: the name of a character removed from the app.
pub(crate) const REMOVED_NAME_SETTING: &str = "net_worth_name.";

/// The id each known character's name belongs to: the login characters, jEve's and those removed
/// from the app. A name that two ids carry belongs to neither.
pub fn known_names(store: &Store, session: &Session) -> Result<BTreeMap<String, u64>, StoreError> {
    let mut ids: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    let mut add = |name: &str, id: u64| {
        ids.entry(name.to_owned()).or_default().insert(id);
    };
    for character in session.characters() {
        add(&character.name, character.id);
    }
    for held in session.jeve().iter().flat_map(|jeve| &jeve.characters) {
        if let Ok(id) = u64::try_from(held.character_id) {
            add(&held.name, id);
        }
    }
    for (key, name) in store.settings_starting(REMOVED_NAME_SETTING)? {
        let id = key.strip_prefix(REMOVED_NAME_SETTING);
        if let Some(id) = id.and_then(|id| id.parse().ok()) {
            add(&name, id);
        }
    }
    Ok(ids
        .into_iter()
        .filter_map(|(name, ids)| match (ids.first(), ids.len()) {
            (Some(&id), 1) => Some((name, id)),
            _ => None,
        })
        .collect())
}

/// The setting holding the chart's range code.
const RANGE_SETTING: &str = "net_worth.range";
/// The setting holding whether the PLEX vault counts: `1` or `0`.
const PLEX_SETTING: &str = "net_worth.plex";
/// The setting holding the ticked characters of the Net worth page.
const CHARACTERS_SETTING: &str = "net_worth.characters";

const SECONDS_PER_DAY: i64 = 86_400;

/// How far back the chart reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Range {
    Days7,
    #[default]
    Days30,
    Days90,
    Year,
    All,
}

impl Range {
    /// Every range, in the order the dropdown lists them.
    pub const ALL: [Range; 5] = [
        Self::Days7,
        Self::Days30,
        Self::Days90,
        Self::Year,
        Self::All,
    ];

    /// The range's name in the dropdown.
    pub fn label(self) -> &'static str {
        match self {
            Self::Days7 => "7 days",
            Self::Days30 => "30 days",
            Self::Days90 => "90 days",
            Self::Year => "1 year",
            Self::All => "All",
        }
    }

    /// The range as the chart's axis reads it.
    pub fn over_text(self) -> &'static str {
        match self {
            Self::Days7 => "7 days",
            Self::Days30 => "30 days",
            Self::Days90 => "90 days",
            Self::Year => "1 year",
            Self::All => "all time",
        }
    }

    /// The range's saved code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Days7 => "7d",
            Self::Days30 => "30d",
            Self::Days90 => "90d",
            Self::Year => "1y",
            Self::All => "all",
        }
    }

    /// The range a saved code names; an unknown code names none.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|range| range.code() == code)
    }

    /// The first moment the range reaches before `now` (Unix seconds); `All` and an overflow give 0.
    pub fn from(self, now: i64) -> i64 {
        let days = match self {
            Self::Days7 => 7,
            Self::Days30 => 30,
            Self::Days90 => 90,
            Self::Year => 365,
            Self::All => return 0,
        };
        now.checked_sub(days * SECONDS_PER_DAY).unwrap_or(0)
    }

    /// The range's day count when the chart compares within it; `None` for `All`.
    pub fn days(self) -> Option<i64> {
        match self {
            Self::Days7 => Some(7),
            Self::Days30 => Some(30),
            Self::Days90 => Some(90),
            Self::Year => Some(365),
            Self::All => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000_000;

    #[test]
    fn every_range_has_a_label_over_text_and_code() {
        let labels = ["7 days", "30 days", "90 days", "1 year", "All"];
        let over = ["7 days", "30 days", "90 days", "1 year", "all time"];
        let codes = ["7d", "30d", "90d", "1y", "all"];
        assert_eq!(Range::ALL.len(), labels.len());
        for (index, range) in Range::ALL.into_iter().enumerate() {
            assert_eq!(range.label(), labels[index]);
            assert_eq!(range.over_text(), over[index]);
            assert_eq!(range.code(), codes[index]);
            assert_eq!(Range::from_code(codes[index]), Some(range));
        }
        assert_eq!(Range::from_code("2d"), None);
        assert_eq!(Range::from_code(""), None);
    }

    #[test]
    fn a_range_starts_the_asked_days_before_now_and_an_overflow_is_zero() {
        assert_eq!(Range::Days7.from(NOW), NOW - 604_800);
        assert_eq!(Range::Days30.from(NOW), NOW - 2_592_000);
        assert_eq!(Range::Days90.from(NOW), NOW - 7_776_000);
        assert_eq!(Range::Year.from(NOW), NOW - 31_536_000);
        assert_eq!(Range::All.from(NOW), 0);
        assert_eq!(Range::Days7.from(i64::MIN), 0);
    }

    #[test]
    fn the_saved_setting_names_stay_stable() {
        assert_eq!(RANGE_SETTING, "net_worth.range");
        assert_eq!(PLEX_SETTING, "net_worth.plex");
        assert_eq!(CHARACTERS_SETTING, "net_worth.characters");
        assert_eq!(Range::Days30.days(), Some(30));
        assert_eq!(Range::All.days(), None);
    }
}

/// A pick saved before a name was joined to its character holds the name's own filter id: that
/// id stands for the character from now on.
fn join_pick(pick: &mut Pick, known: &BTreeMap<String, u64>) {
    if let Pick::Only(ids) = pick {
        for (name, &id) in known {
            if ids.remove(&model::filter_id(&CharacterKey::Name(name.clone()))) {
                ids.insert(id);
            }
        }
    }
}

#[cfg(test)]
mod known_names_tests {
    use mop_core::stock::CharacterAssets;
    use mop_esi::characters::{Character, Login};
    use mop_jeve::{JeveCharacter, JeveData};

    use super::*;
    use crate::session::NoEve;

    #[test]
    fn login_jeve_and_removed_characters_are_known_and_a_shared_name_is_not() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut store = Store::open(&dir.path().join("user.sqlite"), 1_000)
            .expect("the store opens")
            .store;
        store
            .set_setting(&format!("{REMOVED_NAME_SETTING}3"), "Gone")
            .expect("the name is saved");
        // Two ids under one name: neither may take the history.
        store
            .set_setting(&format!("{REMOVED_NAME_SETTING}4"), "Twin")
            .expect("the name is saved");
        let mut session = Session::new(Box::new(NoEve));
        for (id, name) in [(1, "Main"), (5, "Twin")] {
            session.put_character(Character {
                id,
                name: name.to_owned(),
                scopes: BTreeSet::new(),
                added_at: 0,
                login: Login::Ok,
            });
        }
        let jeve = |id: i64, name: &str| JeveCharacter {
            character_id: id,
            name: name.to_owned(),
            shown: true,
            login_expired: false,
            assets_updated: None,
            assets: CharacterAssets {
                character_id: id,
                updated: None,
                assets: Vec::new(),
            },
            blueprints: Vec::new(),
        };
        session.set_jeve(Some(JeveData {
            characters: vec![jeve(1, "Main"), jeve(2, "Hauler")],
            skipped_corporations: 0,
            orphan_rows: 0,
            unnamed_rows: 0,
        }));

        assert_eq!(
            known_names(&store, &session).expect("the names read"),
            BTreeMap::from([
                ("Gone".to_owned(), 3),
                ("Hauler".to_owned(), 2),
                ("Main".to_owned(), 1),
            ])
        );
    }

    #[test]
    fn a_ticked_name_stays_ticked_once_it_is_its_character() {
        let hauler = model::filter_id(&CharacterKey::Name("Hauler".to_owned()));
        let other = model::filter_id(&CharacterKey::Name("Old Alt".to_owned()));
        let mut pick = Pick::Only(BTreeSet::from([1, hauler, other]));
        let known = BTreeMap::from([("Hauler".to_owned(), 2), ("Main".to_owned(), 1)]);
        join_pick(&mut pick, &known);
        assert_eq!(pick, Pick::Only(BTreeSet::from([1, 2, other])));
    }
}
