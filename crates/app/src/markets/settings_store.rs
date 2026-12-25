//! The saved Markets settings: the Cargo and Budget preset lists and the Spike and Dip limits.
//!
//! Each value is its own setting, so a bad stored one falls back to its default with one notice
//! while the others keep their values.

use egui::Context;
use mop_core::money::{Money, Rate};
use mop_store::Store;

use crate::kit::numbers;
use crate::kit::presets::{Choice, Preset, Presets, Unit};
use crate::status::Notice;

/// The Cargo presets key.
const CARGO_KEY: &str = "markets.cargo_presets";
/// The Budget presets key.
const BUDGET_KEY: &str = "markets.budget_presets";
/// The Spike limit key, in parts per million.
const SPIKE_KEY: &str = "markets.spike_limit";
/// The Dip limit key, in parts per million.
const DIP_KEY: &str = "markets.dip_limit";

/// The smallest preset value: one whole m³ or one whole ISK.
const MIN_VALUE: i64 = 1;
/// The largest preset value: 10^14 whole m³ or ISK.
const MAX_VALUE: i64 = 100_000_000_000_000;
/// The largest limit, 100% in parts per million.
const MAX_LIMIT_PPM: u32 = 1_000_000;
/// The default Spike and Dip limit, 20% in parts per million.
const DEFAULT_LIMIT_PPM: u32 = 200_000;
/// Ten-thousandths of ISK in one whole ISK.
const TEN_THOUSANDTHS_PER_ISK: i64 = 10_000;

/// The error returned when a setting is outside the range the app can keep.
const OUT_OF_RANGE: &str = "The Markets settings are out of range.";

/// The Markets settings the player saved: Cargo and Budget presets, and the Spike and Dip limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketSettings {
    pub cargo: Presets,
    pub budget: Presets,
    pub spike: Rate,
    pub dip: Rate,
}

impl Default for MarketSettings {
    fn default() -> Self {
        Self {
            cargo: default_cargo(),
            budget: default_budget(),
            spike: Rate::from_ppm(DEFAULT_LIMIT_PPM),
            dip: Rate::from_ppm(DEFAULT_LIMIT_PPM),
        }
    }
}

/// The default Cargo presets: the four hold sizes, with DST the default and chosen.
fn default_cargo() -> Presets {
    Presets {
        unit: Unit::Volume,
        list: vec![
            Preset {
                name: "BR".to_owned(),
                value: 12_500,
            },
            Preset {
                name: "DST".to_owned(),
                value: 62_500,
            },
            Preset {
                name: "JF".to_owned(),
                value: 360_000,
            },
            Preset {
                name: "Freighter".to_owned(),
                value: 1_127_000,
            },
        ],
        default: 1,
        chosen: Choice::Preset(1),
    }
}

/// The default Budget presets: one 500M preset, with no limit chosen.
fn default_budget() -> Presets {
    Presets {
        unit: Unit::Isk,
        list: vec![Preset {
            name: "500M".to_owned(),
            value: 500_000_000,
        }],
        default: 0,
        chosen: Choice::Other(0),
    }
}

/// Reads the four saved settings, falling back to the default for each bad or unreadable one.
///
/// A missing key uses its default without a notice. Bad text gives that key's default and one
/// error; a store error gives the default and one error naming the failure. Keys are never
/// rewritten or cleared here.
pub fn load(store: &Store) -> (MarketSettings, Vec<Notice>) {
    let mut notices = Vec::new();
    let cargo = load_presets(
        store,
        CARGO_KEY,
        Unit::Volume,
        default_cargo(),
        "Cargo presets",
        &mut notices,
    );
    let budget = load_presets(
        store,
        BUDGET_KEY,
        Unit::Isk,
        default_budget(),
        "Budget presets",
        &mut notices,
    );
    let spike = load_limit(
        store,
        SPIKE_KEY,
        Rate::from_ppm(DEFAULT_LIMIT_PPM),
        "Spike limit",
        &mut notices,
    );
    let dip = load_limit(
        store,
        DIP_KEY,
        Rate::from_ppm(DEFAULT_LIMIT_PPM),
        "Dip limit",
        &mut notices,
    );
    (
        MarketSettings {
            cargo,
            budget,
            spike,
            dip,
        },
        notices,
    )
}

/// Reads one presets key as `unit`, or its default with one notice.
fn load_presets(
    store: &Store,
    key: &str,
    unit: Unit,
    default: Presets,
    what: &str,
    notices: &mut Vec<Notice>,
) -> Presets {
    match store.setting(key) {
        Ok(None) => default,
        Ok(Some(text)) => match parse_presets(&text, unit) {
            Some(presets) => presets,
            None => {
                notices.push(Notice::error(format!(
                    "Could not read the saved {what}; the default is used."
                )));
                default
            }
        },
        Err(error) => {
            notices.push(Notice::error(format!(
                "Could not read the saved {what}: {error}"
            )));
            default
        }
    }
}

/// Reads one limit key as a rate in parts per million, or its default with one notice.
fn load_limit(
    store: &Store,
    key: &str,
    default: Rate,
    what: &str,
    notices: &mut Vec<Notice>,
) -> Rate {
    match store.setting(key) {
        Ok(None) => default,
        Ok(Some(text)) => match parse_limit(&text) {
            Some(rate) => rate,
            None => {
                notices.push(Notice::error(format!(
                    "Could not read the saved {what}; the default is used."
                )));
                default
            }
        },
        Err(error) => {
            notices.push(Notice::error(format!(
                "Could not read the saved {what}: {error}"
            )));
            default
        }
    }
}

/// Checks every field and writes the four keys in order. A bad value writes nothing; a store
/// error stops at that key, leaving earlier keys with their new text.
pub fn save(store: &mut Store, markets: &MarketSettings) -> Result<(), String> {
    if !valid_presets(&markets.cargo, Unit::Volume)
        || !valid_presets(&markets.budget, Unit::Isk)
        || markets.spike.ppm() > MAX_LIMIT_PPM
        || markets.dip.ppm() > MAX_LIMIT_PPM
    {
        return Err(OUT_OF_RANGE.to_owned());
    }
    let texts = [
        (CARGO_KEY, encode_presets(&markets.cargo)),
        (BUDGET_KEY, encode_presets(&markets.budget)),
        (SPIKE_KEY, markets.spike.ppm().to_string()),
        (DIP_KEY, markets.dip.ppm().to_string()),
    ];
    for (key, text) in texts {
        store
            .set_setting(key, &text)
            .map_err(|error| format!("Could not save the Markets settings: {error}"))?;
    }
    Ok(())
}

/// Checks and writes only the preset lists given, leaving the Spike and Dip limits and any list
/// not changed untouched. A bad value writes nothing and refuses the whole save.
pub fn save_presets(
    store: &mut Store,
    cargo: Option<&Presets>,
    budget: Option<&Presets>,
) -> Result<(), String> {
    if cargo.is_some_and(|presets| !valid_presets(presets, Unit::Volume))
        || budget.is_some_and(|presets| !valid_presets(presets, Unit::Isk))
    {
        return Err(OUT_OF_RANGE.to_owned());
    }
    if let Some(presets) = cargo {
        store
            .set_setting(CARGO_KEY, &encode_presets(presets))
            .map_err(|error| format!("Could not save the Markets settings: {error}"))?;
    }
    if let Some(presets) = budget {
        store
            .set_setting(BUDGET_KEY, &encode_presets(presets))
            .map_err(|error| format!("Could not save the Markets settings: {error}"))?;
    }
    Ok(())
}

/// Whether a presets list is in range for `unit`.
fn valid_presets(presets: &Presets, unit: Unit) -> bool {
    if presets.unit != unit || presets.list.is_empty() {
        return false;
    }
    if presets.default >= presets.list.len() {
        return false;
    }
    if !presets
        .list
        .iter()
        .all(|preset| (MIN_VALUE..=MAX_VALUE).contains(&preset.value))
    {
        return false;
    }
    match presets.chosen {
        Choice::Preset(index) => index < presets.list.len(),
        Choice::Other(value) => other_in_range(value, unit),
    }
}

/// Whether a one-off value is in range for `unit`: Budget also allows zero for no limit.
fn other_in_range(value: i64, unit: Unit) -> bool {
    match unit {
        Unit::Volume => (MIN_VALUE..=MAX_VALUE).contains(&value),
        Unit::Isk => value == 0 || (MIN_VALUE..=MAX_VALUE).contains(&value),
    }
}

/// Writes a presets list as `<default>;<chosen>;<entries>`.
fn encode_presets(presets: &Presets) -> String {
    let chosen = match presets.chosen {
        Choice::Preset(index) => format!("p{index}"),
        Choice::Other(value) => format!("o{value}"),
    };
    let entries = presets
        .list
        .iter()
        .map(|preset| format!("{}={}", encode_name(&preset.name), preset.value))
        .collect::<Vec<_>>()
        .join(",");
    format!("{};{};{entries}", presets.default, chosen)
}

/// Encodes a preset name so the four punctuation marks cannot break the field layout.
fn encode_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '%' => out.push_str("%25"),
            ';' => out.push_str("%3B"),
            ',' => out.push_str("%2C"),
            '=' => out.push_str("%3D"),
            _ => out.push(ch),
        }
    }
    out
}

/// Decodes a preset name, returning `None` for a `%` that starts no known escape.
fn decode_name(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let high = chars.next()?;
            let low = chars.next()?;
            let decoded = match (high, low) {
                ('2', '5') => '%',
                ('3', 'B') => ';',
                ('2', 'C') => ',',
                ('3', 'D') => '=',
                _ => return None,
            };
            out.push(decoded);
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

/// Reads `<default>;<chosen>;<entries>` as a presets list for `unit`, or `None` when malformed.
fn parse_presets(text: &str, unit: Unit) -> Option<Presets> {
    let mut fields = text.split(';');
    let default_text = fields.next()?;
    let chosen_text = fields.next()?;
    let entries_text = fields.next()?;
    if fields.next().is_some() || entries_text.is_empty() {
        return None;
    }
    let default = parse_index(default_text)?;
    let mut list = Vec::new();
    for entry in entries_text.split(',') {
        let (name_text, value_text) = entry.split_once('=')?;
        let name = decode_name(name_text)?;
        let value = parse_whole(value_text)?;
        if !(MIN_VALUE..=MAX_VALUE).contains(&value) {
            return None;
        }
        list.push(Preset { name, value });
    }
    if list.is_empty() || default >= list.len() {
        return None;
    }
    let chosen = parse_chosen(chosen_text, unit, list.len())?;
    Some(Presets {
        unit,
        list,
        default,
        chosen,
    })
}

/// Reads `p<index>` inside a list of `len` presets, or `o<value>` in range for `unit`.
fn parse_chosen(text: &str, unit: Unit, len: usize) -> Option<Choice> {
    if let Some(index_text) = text.strip_prefix('p') {
        let index = parse_index(index_text)?;
        return (index < len).then_some(Choice::Preset(index));
    }
    if let Some(value_text) = text.strip_prefix('o') {
        let value = parse_whole(value_text)?;
        return other_in_range(value, unit).then_some(Choice::Other(value));
    }
    None
}

/// Reads a limit in parts per million, from 0 to 100%.
fn parse_limit(text: &str) -> Option<Rate> {
    let ppm = u32::try_from(parse_digits(text)?).ok()?;
    (ppm <= MAX_LIMIT_PPM).then_some(Rate::from_ppm(ppm))
}

/// Reads a non-empty string of ASCII digits as an unsigned number.
fn parse_digits(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Reads a non-empty string of ASCII digits as a whole number.
fn parse_whole(text: &str) -> Option<i64> {
    i64::try_from(parse_digits(text)?).ok()
}

/// Reads a non-empty string of ASCII digits as a list index.
fn parse_index(text: &str) -> Option<usize> {
    usize::try_from(parse_digits(text)?).ok()
}

/// The first preset with `value`, or `Other(value)` when none has it.
pub fn choice(presets: &Presets, value: i64) -> Choice {
    match presets.list.iter().position(|preset| preset.value == value) {
        Some(index) => Choice::Preset(index),
        None => Choice::Other(value),
    }
}

/// The Budget choice for an optional budget amount, in whole ISK truncated.
///
/// `None` is `Other(0)`; a `Some` amount is divided by 10,000, which cannot divide by zero.
pub fn budget_choice(presets: &Presets, budget: Option<Money>) -> Choice {
    match budget {
        None => Choice::Other(0),
        Some(amount) => choice(
            presets,
            amount
                .ten_thousandths()
                .checked_div(TEN_THOUSANDTHS_PER_ISK)
                .unwrap_or(0),
        ),
    }
}

/// The budget amount for a choice: `None` for no limit or a missing preset, and `None` on
/// overflow when whole ISK becomes ten-thousandths.
pub fn budget(presets: &Presets, choice: Choice) -> Option<Money> {
    let whole = match choice {
        Choice::Preset(index) => presets.list.get(index)?.value,
        Choice::Other(0) => return None,
        Choice::Other(value) => value,
    };
    whole
        .checked_mul(TEN_THOUSANDTHS_PER_ISK)
        .map(Money::from_ten_thousandths)
}

/// `value` written as `presets`' unit writes it, with the app's separators.
pub fn value_text(ctx: &Context, presets: &Presets, value: i64) -> String {
    presets.text(value, numbers::style(ctx).separators)
}

#[cfg(test)]
mod tests {
    use egui::Context;
    use mop_core::money::{Money, Rate};
    use mop_store::Store;
    use tempfile::TempDir;

    use super::*;
    use crate::kit::fmt::Separators;
    use crate::kit::numbers::{Compact, NumberStyle, set_style};
    use crate::kit::presets::{Choice, Preset, Presets, Unit};

    /// A fresh store on a temporary file and the path to reopen it with.
    fn open_temp() -> (TempDir, std::path::PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, 1_000).expect("open").store;
        (dir, path, store)
    }

    fn whole_isk(amount: i64) -> Money {
        Money::from_ten_thousandths(amount.checked_mul(10_000).expect("isk"))
    }

    fn message(notices: &[Notice]) -> Vec<&str> {
        notices.iter().map(|notice| notice.text.as_str()).collect()
    }

    #[test]
    fn an_empty_store_loads_the_defaults_without_notices() {
        let (_dir, _path, store) = open_temp();
        let (markets, notices) = load(&store);
        assert_eq!(markets, MarketSettings::default());
        assert!(notices.is_empty());
        assert_eq!(
            markets.cargo.list,
            [
                Preset {
                    name: "BR".to_owned(),
                    value: 12_500,
                },
                Preset {
                    name: "DST".to_owned(),
                    value: 62_500,
                },
                Preset {
                    name: "JF".to_owned(),
                    value: 360_000,
                },
                Preset {
                    name: "Freighter".to_owned(),
                    value: 1_127_000,
                },
            ]
        );
        assert_eq!(markets.cargo.default, 1);
        assert_eq!(markets.cargo.chosen, Choice::Preset(1));
        assert_eq!(markets.cargo.unit, Unit::Volume);
        assert_eq!(
            markets.budget.list,
            [Preset {
                name: "500M".to_owned(),
                value: 500_000_000,
            }]
        );
        assert_eq!(markets.budget.default, 0);
        assert_eq!(markets.budget.chosen, Choice::Other(0));
        assert_eq!(markets.budget.unit, Unit::Isk);
        assert_eq!(markets.spike, Rate::from_ppm(200_000));
        assert_eq!(markets.dip, Rate::from_ppm(200_000));
    }

    #[test]
    fn a_bad_cargo_value_falls_back_while_a_good_budget_keeps_its_value() {
        let (_dir, _path, mut store) = open_temp();
        store.set_setting(CARGO_KEY, "junk").expect("write cargo");
        store
            .set_setting(BUDGET_KEY, "0;p0;250M=250000000")
            .expect("write budget");
        let (markets, notices) = load(&store);
        assert_eq!(markets.cargo, default_cargo());
        assert_eq!(
            markets.budget,
            Presets {
                unit: Unit::Isk,
                list: vec![Preset {
                    name: "250M".to_owned(),
                    value: 250_000_000,
                }],
                default: 0,
                chosen: Choice::Preset(0),
            }
        );
        assert_eq!(
            message(&notices),
            ["Could not read the saved Cargo presets; the default is used."]
        );
        assert_eq!(
            store.setting(CARGO_KEY).expect("read cargo"),
            Some("junk".to_owned())
        );
    }

    #[test]
    fn the_default_text_layout_round_trips() {
        let (_dir, _path, mut store) = open_temp();
        save(&mut store, &MarketSettings::default()).expect("save defaults");
        assert_eq!(
            store.setting(CARGO_KEY).expect("cargo"),
            Some("1;p1;BR=12500,DST=62500,JF=360000,Freighter=1127000".to_owned())
        );
        assert_eq!(
            store.setting(BUDGET_KEY).expect("budget"),
            Some("0;o0;500M=500000000".to_owned())
        );
        assert_eq!(
            store.setting(SPIKE_KEY).expect("spike"),
            Some("200000".to_owned())
        );
        assert_eq!(
            store.setting(DIP_KEY).expect("dip"),
            Some("200000".to_owned())
        );
        let (loaded, notices) = load(&store);
        assert_eq!(loaded, MarketSettings::default());
        assert!(notices.is_empty());
    }

    #[test]
    fn custom_settings_save_survive_reopen_and_bad_saves_change_nothing() {
        let (_dir, path, mut store) = open_temp();
        let mut markets = MarketSettings {
            cargo: Presets {
                unit: Unit::Volume,
                list: vec![Preset {
                    name: "62,500 m³".to_owned(),
                    value: 13_000,
                }],
                default: 0,
                chosen: Choice::Other(80_000),
            },
            budget: Presets {
                unit: Unit::Isk,
                list: vec![Preset {
                    name: "500M".to_owned(),
                    value: 500_000_000,
                }],
                default: 0,
                chosen: Choice::Preset(0),
            },
            spike: Rate::from_ppm(150_000),
            dip: Rate::from_ppm(300_000),
        };
        save(&mut store, &markets).expect("save custom");
        drop(store);
        let mut reopened = Store::open(&path, 2_000).expect("reopen").store;
        let (loaded, notices) = load(&reopened);
        assert_eq!(loaded, markets);
        assert!(notices.is_empty());
        assert_eq!(
            reopened.setting(CARGO_KEY).expect("cargo key"),
            Some("0;o80000;62%2C500 m³=13000".to_owned())
        );

        let mut too_high = loaded.clone();
        too_high.spike = Rate::from_ppm(1_000_001);
        assert_eq!(
            save(&mut reopened, &too_high),
            Err("The Markets settings are out of range.".to_owned())
        );
        let (after, notices) = load(&reopened);
        assert_eq!(after, markets);
        assert!(notices.is_empty());

        markets.cargo.chosen = Choice::Other(100_000_000_000_001);
        assert_eq!(
            save(&mut reopened, &markets),
            Err("The Markets settings are out of range.".to_owned())
        );
        let (after, notices) = load(&reopened);
        assert_eq!(after, loaded);
        assert!(notices.is_empty());
    }

    #[test]
    fn a_bad_save_writes_none_of_the_four_keys() {
        let (_dir, _path, mut store) = open_temp();
        save(&mut store, &MarketSettings::default()).expect("save defaults");
        let markets = MarketSettings {
            cargo: Presets {
                unit: Unit::Volume,
                list: vec![Preset {
                    name: "New".to_owned(),
                    value: 10_000,
                }],
                default: 0,
                chosen: Choice::Preset(0),
            },
            dip: Rate::from_ppm(1_000_001),
            ..MarketSettings::default()
        };
        assert_eq!(save(&mut store, &markets), Err(OUT_OF_RANGE.to_owned()));
        assert_eq!(
            store.setting(CARGO_KEY).expect("cargo"),
            Some("1;p1;BR=12500,DST=62500,JF=360000,Freighter=1127000".to_owned())
        );
    }

    #[test]
    fn names_with_the_field_punctuation_and_empty_names_round_trip() {
        let (_dir, _path, mut store) = open_temp();
        let markets = MarketSettings {
            cargo: Presets {
                unit: Unit::Volume,
                list: vec![
                    Preset {
                        name: "a%;,=z".to_owned(),
                        value: 1,
                    },
                    Preset {
                        name: String::new(),
                        value: MAX_VALUE,
                    },
                ],
                default: 0,
                chosen: Choice::Other(MAX_VALUE),
            },
            ..MarketSettings::default()
        };
        save(&mut store, &markets).expect("save");
        assert_eq!(
            store.setting(CARGO_KEY).expect("cargo"),
            Some("0;o100000000000000;a%25%3B%2C%3Dz=1,=100000000000000".to_owned())
        );
        let (loaded, notices) = load(&store);
        assert_eq!(loaded, markets);
        assert!(notices.is_empty());
    }

    #[test]
    fn bad_presets_text_is_refused() {
        assert!(parse_presets("0;p0;BR=1", Unit::Volume).is_some());
        let cases = [
            "",
            "0;p0",
            "0;p0;BR=1;extra",
            "0;p0;",
            "0;p0;BR1",
            "0;p0;BR=0",
            "0;p0;BR=100000000000001",
            "0;p0;BR=-1",
            "0;p0;BR= 1",
            "0;p0;BR=+1",
            "1;p0;BR=1",
            "0;p1;BR=1",
            "0;p-1;BR=1",
            "0;x1;BR=1",
            "0;o0;BR=1",
            "0;o100000000000001;BR=1",
            "0;p0;BR=%2=1",
            "0;p0;BR=%ZZ=1",
            "0;p0;BR=%3b=1",
            "0;p0;BR=1,",
            "0;p0;BR=1,,JF=2",
        ];
        for text in cases {
            assert!(parse_presets(text, Unit::Volume).is_none(), "{text}");
        }
        assert!(parse_presets("0;o0;BR=1", Unit::Isk).is_some());
        assert!(parse_presets("0;o0;=5", Unit::Isk).is_some());
        assert!(parse_presets("0;p0;", Unit::Isk).is_none());
    }

    #[test]
    fn a_bad_limit_gives_its_default_and_one_notice() {
        let (_dir, _path, mut store) = open_temp();
        store.set_setting(SPIKE_KEY, "1000001").expect("spike");
        store.set_setting(DIP_KEY, "30%").expect("dip");
        let (markets, notices) = load(&store);
        assert_eq!(markets.spike, Rate::from_ppm(200_000));
        assert_eq!(markets.dip, Rate::from_ppm(200_000));
        assert_eq!(
            message(&notices),
            [
                "Could not read the saved Spike limit; the default is used.",
                "Could not read the saved Dip limit; the default is used.",
            ]
        );
    }

    #[test]
    fn budget_choices_map_between_whole_isk_and_ten_thousandths() {
        let presets = default_budget();
        assert_eq!(budget_choice(&presets, None), Choice::Other(0));
        assert_eq!(budget(&presets, Choice::Other(0)), None);
        assert_eq!(budget(&presets, Choice::Preset(9)), None);
        assert_eq!(
            budget_choice(&presets, Some(whole_isk(500_000_000))),
            Choice::Preset(0)
        );
        assert_eq!(
            budget(&presets, Choice::Preset(0)),
            Some(Money::from_ten_thousandths(5_000_000_000_000))
        );
        assert_eq!(
            budget_choice(&presets, Some(whole_isk(750_000_000))),
            Choice::Other(750_000_000)
        );
        assert_eq!(
            budget(&presets, Choice::Other(750_000_000)),
            Some(Money::from_ten_thousandths(7_500_000_000_000))
        );
        assert_eq!(
            budget_choice(
                &presets,
                Some(Money::from_ten_thousandths(
                    500_000_000_i64 * 10_000 + 9_999
                ))
            ),
            Choice::Preset(0)
        );
        assert_eq!(budget(&presets, Choice::Other(i64::MAX)), None);
    }

    #[test]
    fn choice_finds_the_first_matching_preset() {
        let presets = Presets {
            unit: Unit::Volume,
            list: vec![
                Preset {
                    name: "A".to_owned(),
                    value: 10,
                },
                Preset {
                    name: "B".to_owned(),
                    value: 10,
                },
            ],
            default: 0,
            chosen: Choice::Preset(0),
        };
        assert_eq!(choice(&presets, 10), Choice::Preset(0));
        assert_eq!(choice(&presets, 20), Choice::Other(20));
    }

    #[test]
    fn value_text_uses_the_number_style_separators() {
        let ctx = Context::default();
        let cargo = default_cargo();
        set_style(
            &ctx,
            NumberStyle {
                separators: Separators::DotComma,
                compact: Compact::Auto,
            },
        );
        assert_eq!(value_text(&ctx, &cargo, 62_500), "62.500 m³");
        set_style(
            &ctx,
            NumberStyle {
                separators: Separators::CommaDot,
                compact: Compact::Auto,
            },
        );
        assert_eq!(value_text(&ctx, &cargo, 62_500), "62,500 m³");
    }

    #[test]
    fn budget_preset_is_none_when_the_product_overflows() {
        let presets = Presets {
            unit: Unit::Isk,
            list: vec![Preset {
                name: "Huge".to_owned(),
                value: 1_000_000_000_000_000_000,
            }],
            default: 0,
            chosen: Choice::Preset(0),
        };
        assert_eq!(budget(&presets, Choice::Preset(0)), None);
    }
}
