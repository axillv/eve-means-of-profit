//! The Fees and skills section: the skills and standings of the character who sells, which set the
//! sales tax and the broker fee paid at Jita 4-4, and a broker fee typed by hand.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use egui::Ui;
use mop_core::fees::{Standing, npc_broker_rate, sales_tax_rate};
use mop_core::industry::TypeId;
use mop_core::money::Rate;
use mop_esi::skills::{CharacterSkills, NpcStanding, StandingFrom};
use mop_store::FeeSettings;

use super::fields::percent;
use super::parts::{after_field, level_choices, mute, number_row, value};
use crate::Shared;
use crate::kit::cards::{FormRows, dialog_form_card};
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::status::Notice;
use crate::theme::{Style, space};

const MIN_BROKER_FEE: &str = "Minimum 100.00 ISK per order.";
/// The hover on the row that says every character uses the read skills and standings.
const USED_FOR_HOVER: &str = "Skills and standings per character come in a later version.";
/// Accounting and Broker Relations, the two skills the sales tax and broker fee use.
const ACCOUNTING: TypeId = 16_622;
const BROKER_RELATIONS: TypeId = 3_446;
/// The Caldari State faction and the Caldari Navy corporation.
const CALDARI_STATE: u32 = 500_001;
const CALDARI_NAVY: u32 = 1_000_035;

/// What the section keeps between frames: the text of each field, and what the store holds.
#[derive(Debug, Default)]
pub(super) struct Panel {
    /// The section has tried to read the store. A failed read is not tried again each frame.
    tried: bool,
    /// The fields hold what the store holds. Nothing is saved until the read has worked.
    loaded: bool,
    /// The separators the fields were written with.
    sep: Separators,
    saved: FeeSettings,
    /// The settings the last save failed for, so that its notice is not repeated each frame.
    failed: Option<FeeSettings>,
    accounting: u8,
    broker_relations: u8,
    faction: String,
    corporation: String,
    override_text: String,
    /// The character the read dropdown shows.
    character: Option<u64>,
    /// The read in flight, if one is.
    reading: Option<super::Reading>,
}

impl Panel {
    /// Reads the store again the next time the section draws. A read of a character goes on.
    pub(super) fn refresh(&mut self) {
        self.tried = false;
    }
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    if !panel.tried {
        panel.sep = numbers::style(ui.ctx()).separators;
        load(panel, cx);
    }
    if let Some(answer) = super::take_read(&mut panel.reading, cx) {
        apply_read(panel, cx, answer);
    }
    draw(panel, ui, cx);
}

/// The fields take a good read's skills and standings, and the settings are saved. A save that
/// fails leaves the typed fields as they were.
fn apply_read(panel: &mut Panel, cx: &mut Shared, answer: super::ReadAnswer) {
    let super::ReadAnswer {
        name,
        skills,
        standings,
    } = answer;
    let settings = fees_from(&skills, &standings, panel.saved);
    put_fields(panel, settings);
    save(panel, cx, settings);
    if panel.failed.is_none() {
        cx.notices.push(Notice::info(format!(
            "Read skills and standings from {name}."
        )));
    }
}

/// Reads the store once. A read that fails shows a notice once, and the fields stay unsaved.
fn load(panel: &mut Panel, cx: &mut Shared) {
    panel.tried = true;
    match cx.store.fee_settings() {
        Ok(settings) => {
            panel.loaded = true;
            panel.saved = settings;
            panel.failed = None;
            put_fields(panel, settings);
        }
        Err(error) => cx
            .notices
            .push(Notice::error(format!("Could not load the fees: {error}"))),
    }
}

/// The fields take a read's settings. The broker override follows them, so it is only touched when
/// the settings it came from did.
fn put_fields(panel: &mut Panel, settings: FeeSettings) {
    panel.accounting = settings.accounting;
    panel.broker_relations = settings.broker_relations;
    let sep = panel.sep;
    panel.faction = fmt::field(&standing_text(settings.faction_standing), sep);
    panel.corporation = fmt::field(&standing_text(settings.corporation_standing), sep);
    panel.override_text = settings
        .broker_override
        .map(|rate| fmt::field(&rate.to_percent_string(), sep))
        .unwrap_or_default();
}

/// The settings a read gives: Accounting and Broker Relations, and the Caldari State and Caldari
/// Navy standings, with the broker override kept from `before`. A value EVE did not send is 0 or
/// 0.00.
fn fees_from(
    skills: &CharacterSkills,
    standings: &[NpcStanding],
    before: FeeSettings,
) -> FeeSettings {
    FeeSettings {
        accounting: level_of(skills, ACCOUNTING),
        broker_relations: level_of(skills, BROKER_RELATIONS),
        faction_standing: standing_of(standings, CALDARI_STATE, StandingFrom::Faction),
        corporation_standing: standing_of(standings, CALDARI_NAVY, StandingFrom::NpcCorp),
        broker_override: before.broker_override,
    }
}

/// One skill's trained level, or 0 when the character has not trained it.
fn level_of(skills: &CharacterSkills, skill: TypeId) -> u8 {
    skills.levels.get(&skill).copied().unwrap_or(0)
}

/// The standing a given kind of entity gives, or 0.00 when there is none.
fn standing_of(standings: &[NpcStanding], from_id: u32, from: StandingFrom) -> Standing {
    standings
        .iter()
        .find(|standing| standing.from_id == from_id && standing.from == from)
        .and_then(|standing| Standing::from_hundredths(standing.hundredths).ok())
        .unwrap_or_default()
}

fn draw(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let faction = standing("Caldari State", &panel.faction, panel.sep);
    let corporation = standing("Caldari Navy", &panel.corporation, panel.sep);
    let overridden = percent(
        "Own broker fee",
        &fmt::typed(&panel.override_text, panel.sep),
    );
    dialog_form_card(ui, &style, "Seller", |rows| {
        super::read_row(
            rows,
            &mut panel.character,
            &mut panel.reading,
            cx,
            super::Needs::SkillsAndStandings,
        );
        used_for_row(rows, &style);
        skill_row(rows, &style, "Accounting", &mut panel.accounting);
        skill_row(
            rows,
            &style,
            "Broker Relations",
            &mut panel.broker_relations,
        );
        number_row(
            rows,
            &style,
            "Caldari State",
            &mut panel.faction,
            "standing",
            faction.as_ref().err().map(String::as_str),
        );
        number_row(
            rows,
            &style,
            "Caldari Navy",
            &mut panel.corporation,
            "standing",
            corporation.as_ref().err().map(String::as_str),
        );
    });
    ui.add_space(space::M);
    dialog_form_card(ui, &style, "Fees at Jita 4-4", |rows| {
        results(rows, &style, panel, &faction, &corporation, &overridden);
        number_row(
            rows,
            &style,
            "Own broker fee",
            &mut panel.override_text,
            "% instead of skills",
            overridden.as_ref().err().map(String::as_str),
        );
    });

    if let (Ok(faction), Ok(corporation), Ok(broker_override)) = (faction, corporation, overridden)
    {
        let settings = FeeSettings {
            accounting: panel.accounting,
            broker_relations: panel.broker_relations,
            faction_standing: faction,
            corporation_standing: corporation,
            broker_override,
        };
        if panel.loaded && settings != panel.saved && panel.failed.as_ref() != Some(&settings) {
            save(panel, cx, settings);
        }
    }
}

/// Saves the settings the fields hold. A store error shows as a notice once, and the fields stay as
/// typed; the same settings are not saved again until a field changes.
fn save(panel: &mut Panel, cx: &mut Shared, settings: FeeSettings) {
    match cx.store.save_fee_settings(&settings) {
        Ok(()) => {
            panel.saved = settings;
            panel.failed = None;
        }
        Err(error) => {
            panel.failed = Some(settings);
            cx.notices
                .push(Notice::error(format!("Could not save the fees: {error}")));
        }
    }
}

/// The two rows the app works out: the sales tax from Accounting, and the broker fee from the
/// standings and Broker Relations, or the fee typed by hand.
fn results(
    rows: &mut FormRows<'_>,
    style: &Style,
    panel: &Panel,
    faction: &Result<Standing, String>,
    corporation: &Result<Standing, String>,
    overridden: &Result<Option<Rate>, String>,
) {
    rows.narrow("Sales tax", |ui| match sales_tax_rate(panel.accounting) {
        Ok(rate) => {
            value(ui, style, &fee_text(rate, panel.sep));
        }
        Err(error) => after_field(ui, style, "", Some(&error.to_string())),
    });
    // While a field is invalid the broker fee stays the last saved one; the field shows its error.
    let (broker_relations, faction, corporation, own) = match (faction, corporation, overridden) {
        (Ok(faction), Ok(corporation), Ok(own)) => {
            (panel.broker_relations, *faction, *corporation, *own)
        }
        _ => (
            panel.saved.broker_relations,
            panel.saved.faction_standing,
            panel.saved.corporation_standing,
            panel.saved.broker_override,
        ),
    };
    let (broker, source) = match own {
        Some(rate) => (Ok(rate), "typed"),
        None => (
            npc_broker_rate(broker_relations, faction, corporation),
            "from skills",
        ),
    };
    rows.narrow("Broker fee", |ui| match broker {
        Ok(rate) => {
            value(ui, style, &fee_text(rate, panel.sep)).on_hover_text(MIN_BROKER_FEE);
            ui.add_space(space::M);
            mute(ui, style, source);
        }
        Err(error) => after_field(ui, style, "", Some(&error.to_string())),
    });
}

/// A fee to its last decimal, with the player's own decimal mark: `3.375%` or `3,375%`.
pub(super) fn fee_text(rate: Rate, sep: Separators) -> String {
    let text = percent_text(rate);
    format!("{}%", fmt::field(text.trim_end_matches('%'), sep))
}

/// The row that says the skills and standings read here are used for every character, with a note
/// on hover over the whole row.
fn used_for_row(rows: &mut FormRows<'_>, style: &Style) {
    rows.narrow("Used for", |ui| {
        value(ui, style, "Every character").on_hover_text(USED_FOR_HOVER);
        let row = ui.max_rect();
        let _row = ui
            .interact(row, ui.id().with("used for"), egui::Sense::hover())
            .on_hover_text(USED_FOR_HOVER);
    });
}

/// A row with the levels of a skill, from 0 to 5.
fn skill_row(rows: &mut FormRows<'_>, style: &Style, label: &str, level: &mut u8) {
    rows.narrow(label, |ui| {
        if let Some(picked) = level_choices(ui, style, label, *level) {
            *level = picked;
        }
    });
}

/// The standing a field holds, or what is wrong with it.
fn standing(label: &str, typed: &str, sep: Separators) -> Result<Standing, String> {
    Standing::parse(fmt::typed(typed, sep).trim()).map_err(|error| format!("{label}: {error}"))
}

/// A percentage as the panels show it: at least 2 and at most 4 decimals, trailing zeros past the
/// second dropped, then `%`. `2,500` ppm is `0.25%`, `13,681` is `1.3681%`.
pub(super) fn percent_text(rate: Rate) -> String {
    let ppm = rate.ppm();
    let whole = ppm.div_euclid(10_000);
    let fraction = format!("{:04}", ppm.rem_euclid(10_000));
    let kept = fraction.trim_end_matches('0').len().max(2);
    let digits = fraction.get(..kept).unwrap_or(&fraction);
    format!("{whole}.{digits}%")
}

/// A standing as `Standing` writes it: two decimals, `5.23`, `-1.25`, `0.00`.
pub(super) fn standing_text(standing: Standing) -> String {
    let hundredths = standing.hundredths();
    let sign = if hundredths < 0 { "-" } else { "" };
    let magnitude = hundredths.unsigned_abs();
    format!(
        "{sign}{}.{:02}",
        magnitude.div_euclid(100),
        magnitude.rem_euclid(100)
    )
}

#[cfg(test)]
mod tests {
    use mop_core::fees::Standing;
    use mop_core::industry::TypeId;
    use mop_core::money::Rate;
    use mop_esi::skills::{CharacterSkills, NpcStanding, StandingFrom};
    use mop_store::FeeSettings;

    use super::{Separators, fee_text, fees_from, percent_text, standing_text};

    fn skills(levels: &[(TypeId, u8)]) -> CharacterSkills {
        CharacterSkills {
            levels: levels.iter().copied().collect(),
            total_sp: 21_000_000,
        }
    }

    fn npc(from_id: u32, from: StandingFrom, hundredths: i16) -> NpcStanding {
        NpcStanding {
            from_id,
            from,
            hundredths,
        }
    }

    fn standing(hundredths: i16) -> Standing {
        Standing::from_hundredths(hundredths).unwrap()
    }

    #[test]
    fn percentages_keep_two_to_four_decimals() {
        assert_eq!(percent_text(Rate::from_ppm(2_500)), "0.25%");
        assert_eq!(percent_text(Rate::from_ppm(10_000)), "1.00%");
        assert_eq!(percent_text(Rate::from_ppm(13_681)), "1.3681%");
        assert_eq!(percent_text(Rate::from_ppm(33_750)), "3.375%");
        assert_eq!(percent_text(Rate::from_ppm(0)), "0.00%");
    }

    #[test]
    fn a_fee_is_exact_and_has_the_players_decimal_mark() {
        let tax = Rate::from_ppm(33_750);
        assert_eq!(fee_text(tax, Separators::CommaDot), "3.375%");
        assert_eq!(fee_text(tax, Separators::DotComma), "3,375%");
    }

    #[test]
    fn standings_show_two_decimals() {
        let text = |hundredths| standing_text(Standing::from_hundredths(hundredths).unwrap());
        assert_eq!(text(523), "5.23");
        assert_eq!(text(-125), "-1.25");
        assert_eq!(text(0), "0.00");
    }

    #[test]
    fn a_read_takes_the_two_skills_and_the_two_standings() {
        let read = skills(&[(3_446, 5), (11_453, 4), (16_622, 4), (23_121, 3)]);
        let standings = [
            npc(500_001, StandingFrom::Faction, 523),
            npc(1_000_035, StandingFrom::NpcCorp, -126),
            npc(3_008_416, StandingFrom::Agent, 900),
        ];
        let before = FeeSettings {
            broker_override: Some(Rate::from_ppm(15_000)),
            ..FeeSettings::default()
        };
        assert_eq!(
            fees_from(&read, &standings, before),
            FeeSettings {
                accounting: 4,
                broker_relations: 5,
                faction_standing: standing(523),
                corporation_standing: standing(-126),
                broker_override: Some(Rate::from_ppm(15_000)),
            }
        );
    }

    #[test]
    fn a_standing_keeps_its_whole_part_and_two_decimals() {
        assert_eq!(standing_text(standing(1_000)), "10.00");
        assert_eq!(standing_text(standing(-1_000)), "-10.00");
    }

    #[test]
    fn a_percentage_drops_only_the_trailing_zeros() {
        assert_eq!(percent_text(Rate::from_ppm(1_000_000)), "100.00%");
        assert_eq!(percent_text(Rate::from_ppm(12_340)), "1.234%");
    }

    #[test]
    fn a_read_without_the_fee_data_leaves_zero_and_keeps_the_override() {
        let before = FeeSettings {
            accounting: 2,
            broker_relations: 3,
            faction_standing: standing(100),
            corporation_standing: standing(-200),
            broker_override: Some(Rate::from_ppm(2_500)),
        };
        let standings = [
            // A corporation standing from the faction's id is not the faction standing.
            npc(500_001, StandingFrom::NpcCorp, 500),
            npc(3_008_416, StandingFrom::Agent, 900),
        ];
        assert_eq!(
            fees_from(&skills(&[]), &standings, before),
            FeeSettings {
                accounting: 0,
                broker_relations: 0,
                faction_standing: standing(0),
                corporation_standing: standing(0),
                broker_override: Some(Rate::from_ppm(2_500)),
            }
        );
    }
}
