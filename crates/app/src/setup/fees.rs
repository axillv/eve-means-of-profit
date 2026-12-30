//! The Fees and skills section: each seller character's skills and standings, the station preview,
//! and a broker fee typed by hand.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use egui::{Align, Label, Layout, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};
use mop_core::fees::{Standing, npc_broker_rate, sales_tax_rate};
use mop_core::money::{Money, Rate};
use mop_esi::skills::{NpcStanding, StandingFrom};
use mop_sde::Sde;
use mop_store::{CharacterRead, CharacterStanding, FeeSettings, FeeSource, StandingKind};

use super::fields::percent;
use super::parts::{self, after_field, level_choices, mute, number_row, value};
use crate::Shared;
use crate::kit::cards::{FormRows, NARROW_LABEL, dialog_form_card};
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::markets::short_station;
use crate::status::Notice;
use crate::theme::{Style, space, text};

const MIN_BROKER_FEE: &str = "Minimum 100.00 ISK per order.";
/// Jita 4-4, the station the preview starts at.
const DEFAULT_STATION: i64 = 60_003_760;
const JITA_STATION_NAME: &str = "Jita 4-4";
/// The words shown for a station with no owner faction.
const FACTION_WORD: &str = "Faction";
/// The most station search results the picker offers.
const STATION_SEARCH_LIMIT: usize = 8;
/// The height of the receipt line under the character row, in points.
const RECEIPT_HEIGHT: f32 = 22.0;
/// The gap between the label column and the receipt line, as a form row has.
const RECEIPT_GAP: f32 = 12.0;
/// One billion ISK, in ten-thousandths of ISK.
const BILLION_ISK_TEN_THOUSANDTHS: i64 = 10_000_000_000_000;
/// A hundredth of a million ISK, in ten-thousandths of ISK.
const HUNDREDTH_MILLION_TEN_THOUSANDTHS: i64 = 100_000_000;
/// Half of [`HUNDREDTH_MILLION_TEN_THOUSANDTHS`], for rounding to two decimals of a million.
const HALF_HUNDREDTH_MILLION: i64 = 50_000_000;
/// The Caldari State faction and the Caldari Navy corporation.
const CALDARI_STATE: u32 = 500_001;
const CALDARI_NAVY: u32 = 1_000_035;

/// The NPC station owner and its faction, with the names the rows and receipt show.
#[derive(Debug, Clone)]
struct Owner {
    station_name: String,
    corporation_id: u32,
    corporation_name: String,
    faction_id: Option<u32>,
    faction_name: String,
}

impl Owner {
    /// Jita 4-4 and its owner, used before the game data is read and when no station is found.
    fn jita() -> Self {
        Self {
            station_name: JITA_STATION_NAME.to_owned(),
            corporation_id: CALDARI_NAVY,
            corporation_name: "Caldari Navy".to_owned(),
            faction_id: Some(CALDARI_STATE),
            faction_name: "Caldari State".to_owned(),
        }
    }

    /// The owner of the station from the game data, or Jita 4-4 when the data has no such station.
    fn for_station(sde: Option<&Sde>, station_id: i64) -> Self {
        if let Some(sde) = sde
            && let Ok(Some(station)) = sde.station(station_id)
        {
            return Self {
                station_name: short_station(&station.name),
                corporation_id: station.owner_id,
                corporation_name: sde
                    .npc_corporation_name(station.owner_id)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| corporation_label(station.owner_id)),
                faction_id: station.faction_id,
                faction_name: station.faction_id.map_or_else(
                    || FACTION_WORD.to_owned(),
                    |id| {
                        sde.faction_name(id)
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| faction_label(id))
                    },
                ),
            };
        }
        if station_id == DEFAULT_STATION {
            Self::jita()
        } else {
            Self {
                station_name: format!("Station {station_id}"),
                corporation_id: 0,
                corporation_name: "Corporation".to_owned(),
                faction_id: None,
                faction_name: FACTION_WORD.to_owned(),
            }
        }
    }
}

impl Default for Owner {
    fn default() -> Self {
        Self::jita()
    }
}

/// What the section keeps between frames: the text of each field, the chosen character and
/// station, and what the store holds for them.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is one question of the panel, set on its own"
)]
#[derive(Debug, Default)]
pub(super) struct Panel {
    /// The section has tried to read the store. A failed read is not tried again each frame.
    tried: bool,
    /// The fields hold what the store holds. Nothing is saved until the read has worked.
    loaded: bool,
    /// The separators the fields were written with.
    sep: Separators,
    /// The settings the fields last matched in the store.
    saved: FeeSettings,
    /// The settings the last save failed for, so that its notice is not repeated each frame.
    failed: Option<FeeSettings>,
    accounting: u8,
    broker_relations: u8,
    faction: String,
    corporation: String,
    override_text: String,
    /// The chosen character; `None` edits the Typed fallback of `fee_settings` row 1.
    character: Option<u64>,
    /// The station the preview and the shown standings use.
    station: i64,
    station_search: parts::Search,
    owner: Owner,
    /// The name the shown fields and rates belong to: a character name or Typed.
    source_name: String,
    /// When the chosen character's skills and standings were last read.
    read_age: Option<i64>,
    /// The first load has picked the default character.
    started: bool,
    /// A text field had focus in the last frame, so a background reload must leave it alone.
    editing: bool,
    /// The store revision the fields were last loaded at.
    store_revision: u64,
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
        start(panel, cx);
    }
    if let Some(answer) = super::take_read(&mut panel.reading, cx) {
        apply_read(panel, cx, answer);
    }
    if panel.loaded
        && panel.reading.is_none()
        && !panel.editing
        && panel.store_revision != cx.store.revision()
    {
        reload(panel, cx);
    }
    let before = (panel.character, panel.station);
    draw(panel, ui, cx);
    if (panel.character, panel.station) != before {
        reload(panel, cx);
    } else {
        save_edits(panel, cx);
    }
}

/// Picks the first logged-in character on the first load and reads what the store holds for it.
fn start(panel: &mut Panel, cx: &mut Shared) {
    panel.tried = true;
    if !panel.started {
        panel.started = true;
        panel.character = cx
            .session
            .characters()
            .first()
            .map(|character| character.id);
        panel.station = DEFAULT_STATION;
    }
    if panel.station == 0 {
        panel.station = DEFAULT_STATION;
    }
    reload(panel, cx);
}

/// Reads the chosen station's owner and the profile of the chosen character or Typed fallback.
fn reload(panel: &mut Panel, cx: &mut Shared) {
    panel.owner = Owner::for_station(cx.sde.as_ref(), panel.station);
    if let Err(error) = load_target(panel, cx) {
        panel.loaded = false;
        cx.notices
            .push(Notice::error(format!("Could not load the fees: {error}")));
    }
}

/// Loads the settings the fields show for the chosen character at the chosen station. A character
/// with no stored skill or standing row shows the Typed fallback.
fn load_target(panel: &mut Panel, cx: &mut Shared) -> Result<(), String> {
    let settings = match panel.character {
        Some(id) => {
            let resolved = cx
                .store
                .fees_for_character(id, panel.owner.corporation_id, panel.owner.faction_id)
                .map_err(|error| error.to_string())?;
            panel.source_name = match &resolved.source {
                FeeSource::Character { name, .. } => character_name(cx, id, Some(name.as_str())),
                FeeSource::Typed => "Typed".to_owned(),
            };
            let read = cx
                .store
                .character_read(id)
                .map_err(|error| error.to_string())?;
            panel.read_age = read.and_then(|read| read_time(&read));
            resolved.settings
        }
        None => {
            let settings = cx.store.fee_settings().map_err(|error| error.to_string())?;
            panel.source_name = "Typed".to_owned();
            panel.read_age = None;
            settings
        }
    };
    panel.loaded = true;
    panel.saved = settings;
    panel.failed = None;
    panel.store_revision = cx.store.revision();
    put_fields(panel, settings);
    Ok(())
}

/// A character's display name: the stored read name when it has one, else the session's name.
fn character_name(cx: &Shared, id: u64, stored: Option<&str>) -> String {
    if let Some(name) = stored
        && !name.trim().is_empty()
    {
        return name.to_owned();
    }
    if let Some(character) = cx
        .session
        .characters()
        .iter()
        .find(|character| character.id == id)
    {
        return character.name.clone();
    }
    format!("Character {id}")
}

/// The latest time either the skills or the standings were read.
fn read_time(read: &CharacterRead) -> Option<i64> {
    read.skills_at.max(read.standings_at)
}

/// Takes a good read's skills and standings, and saves them under the character read. A save that
/// fails leaves the fields as they were and shows what went wrong.
fn apply_read(panel: &mut Panel, cx: &mut Shared, answer: super::ReadAnswer) {
    let super::ReadAnswer {
        character,
        name,
        skills,
        standings,
    } = answer;
    let stored = standings_from(standings);
    let result = match stored {
        Ok(standings) => {
            let now = (cx.clock)();
            match cx
                .store
                .save_character_skills(character, &name, &skills.levels, now)
            {
                Err(error) => Err(format!("Could not save the skills of {name}: {error}")),
                Ok(()) => cx
                    .store
                    .save_character_standings(character, &name, &standings, now)
                    .map_err(|error| format!("Could not save the standings of {name}: {error}")),
            }
        }
        Err(error) => Err(format!("Could not save the standings of {name}: {error}")),
    };
    match result {
        Ok(()) => {
            if panel.character == Some(character) {
                reload(panel, cx);
            }
            cx.notices.push(Notice::info(format!(
                "Read skills and standings from {name}."
            )));
        }
        Err(error) => cx.notices.push(Notice::error(error)),
    }
}

/// EVE's standings as the store keeps them.
fn standings_from(standings: Vec<NpcStanding>) -> Result<Vec<CharacterStanding>, String> {
    standings
        .into_iter()
        .map(|entry| {
            let from = match entry.from {
                StandingFrom::Agent => StandingKind::Agent,
                StandingFrom::NpcCorp => StandingKind::NpcCorp,
                StandingFrom::Faction => StandingKind::Faction,
            };
            let standing = Standing::from_hundredths(entry.hundredths)
                .map_err(|error| format!("a standing is out of range: {error}"))?;
            Ok(CharacterStanding {
                from,
                from_id: entry.from_id,
                standing,
            })
        })
        .collect()
}

/// The fields take a profile's settings. The broker override follows them, so it is only touched
/// when the settings it came from did.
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

fn draw(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let sep = panel.sep;
    let faction_label = panel.owner.faction_name.clone();
    let corporation_label = panel.owner.corporation_name.clone();
    let faction = standing(&faction_label, &panel.faction, sep);
    let corporation = standing(&corporation_label, &panel.corporation, sep);
    let overridden = percent("Own broker fee", &fmt::typed(&panel.override_text, sep));
    let receipt = receipt_line(
        &panel.source_name,
        panel.accounting,
        panel.broker_relations,
        &faction_label,
        faction
            .as_ref()
            .copied()
            .unwrap_or(panel.saved.faction_standing),
        &corporation_label,
        corporation
            .as_ref()
            .copied()
            .unwrap_or(panel.saved.corporation_standing),
    );
    let age = panel.read_age.map(|at| read_age_text((cx.clock)(), at));
    let mut editing = false;
    dialog_form_card(ui, &style, "Seller", |rows| {
        super::read_row(
            rows,
            &mut panel.character,
            &mut panel.reading,
            cx,
            super::Needs::SkillsAndStandings,
        );
        receipt_row(rows, &style, &receipt, age.as_deref());
        skill_row(rows, &style, "Accounting", &mut panel.accounting);
        skill_row(
            rows,
            &style,
            "Broker Relations",
            &mut panel.broker_relations,
        );
        let faction_field = number_row(
            rows,
            &style,
            &faction_label,
            &mut panel.faction,
            "standing",
            faction.as_ref().err().map(String::as_str),
        );
        let corporation_field = number_row(
            rows,
            &style,
            &corporation_label,
            &mut panel.corporation,
            "standing",
            corporation.as_ref().err().map(String::as_str),
        );
        editing = editing
            || faction_field.is_some_and(|response| response.has_focus())
            || corporation_field.is_some_and(|response| response.has_focus());
    });
    ui.add_space(space::M);
    let title = format!("Fees at {}", panel.owner.station_name);
    dialog_form_card(ui, &style, &title, |rows| {
        station_row(rows, &style, panel, cx);
        results(rows, &style, panel, &faction, &corporation, &overridden);
        let override_field = number_row(
            rows,
            &style,
            "Own broker fee",
            &mut panel.override_text,
            "% instead of skills",
            overridden.as_ref().err().map(String::as_str),
        );
        editing = editing || override_field.is_some_and(|response| response.has_focus());
    });
    panel.editing = editing;
}

/// The station picker row: a search over the game data's NPC stations.
fn station_row(rows: &mut FormRows<'_>, style: &Style, panel: &mut Panel, cx: &mut Shared) {
    let shown = panel.owner.station_name.clone();
    let mut picked = None;
    rows.narrow("Station", |ui| {
        let width = ui.available_width();
        let sde = cx.sde.as_ref();
        let mut find = |query: &str| -> Result<Vec<(u32, String)>, String> {
            let sde = sde.ok_or_else(|| "No game data".to_owned())?;
            let found = sde
                .search_stations(query, STATION_SEARCH_LIMIT)
                .map_err(|error| error.to_string())?;
            Ok(found
                .into_iter()
                .filter_map(|(id, name)| u32::try_from(id).ok().map(|id| (id, name)))
                .collect())
        };
        picked = parts::search_dropdown_with_hover(
            ui,
            style,
            "Station",
            width,
            &shown,
            &mut panel.station_search,
            &mut find,
            "Where the rates are worked out. Changing it updates only the preview.",
        );
    });
    if let Some((id, full_name)) = picked {
        let id = i64::from(id);
        if id != panel.station {
            panel.station = id;
            panel.owner.station_name = short_station(&full_name);
        }
    }
}

/// A short muted line under the character row: who the fields and rates belong to, and when that
/// character was last read.
fn receipt_row(rows: &mut FormRows<'_>, style: &Style, receipt: &str, age: Option<&str>) {
    let ui = rows.ui();
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), RECEIPT_HEIGHT), Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.top() - 0.5,
        Stroke::new(1.0, style.row),
    );
    let left = rect.left() + space::L + NARROW_LABEL + RECEIPT_GAP;
    let area = Rect::from_min_max(
        pos2(left, rect.top()),
        pos2(rect.right() - space::L, rect.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(area)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::M;
    row.add(Label::new(
        RichText::new(receipt)
            .font(text::SMALL.font())
            .color(style.mute),
    ));
    if let Some(age) = age {
        row.add(Label::new(
            RichText::new(age)
                .font(text::SMALL.font())
                .color(style.mute),
        ));
    }
}

/// Saves the fields when they hold valid values different from what the store last held. Typed
/// edits `fee_settings` row 1; a character's edits save that character's own skills and standings,
/// and the broker override stays app-wide.
fn save_edits(panel: &mut Panel, cx: &mut Shared) {
    if !panel.loaded {
        return;
    }
    let faction_label = panel.owner.faction_name.clone();
    let corporation_label = panel.owner.corporation_name.clone();
    let Ok(faction) = standing(&faction_label, &panel.faction, panel.sep) else {
        return;
    };
    let Ok(corporation) = standing(&corporation_label, &panel.corporation, panel.sep) else {
        return;
    };
    let Ok(broker_override) = percent(
        "Own broker fee",
        &fmt::typed(&panel.override_text, panel.sep),
    ) else {
        return;
    };
    let settings = FeeSettings {
        accounting: panel.accounting,
        broker_relations: panel.broker_relations,
        faction_standing: faction,
        corporation_standing: corporation,
        broker_override,
    };
    if settings == panel.saved || panel.failed.as_ref() == Some(&settings) {
        return;
    }
    let mut error = None;
    if let Some(id) = panel.character {
        let fields_changed = settings.accounting != panel.saved.accounting
            || settings.broker_relations != panel.saved.broker_relations
            || settings.faction_standing != panel.saved.faction_standing
            || settings.corporation_standing != panel.saved.corporation_standing;
        if fields_changed && let Err(message) = save_character_fields(panel, cx, id, &settings) {
            error = Some(message);
        }
        if error.is_none()
            && settings.broker_override != panel.saved.broker_override
            && let Err(message) = save_override(cx, settings.broker_override)
        {
            error = Some(message);
        }
    } else if let Err(failure) = cx.store.save_fee_settings(&settings) {
        error = Some(failure.to_string());
    }
    match error {
        None => {
            panel.saved = settings;
            panel.failed = None;
            panel.store_revision = cx.store.revision();
            if let Some(id) = panel.character {
                panel.source_name = character_name(cx, id, None);
            }
        }
        Some(error) => {
            panel.failed = Some(settings);
            cx.notices
                .push(Notice::error(format!("Could not save the fees: {error}")));
        }
    }
}

/// Saves one character's changed shown fee fields, keeping every other skill and standing it holds.
/// The first edit copies the whole shown profile first, then changes the edited field, and a value
/// the store read more recently is never overwritten.
fn save_character_fields(
    panel: &Panel,
    cx: &mut Shared,
    id: u64,
    settings: &FeeSettings,
) -> Result<(), String> {
    let name = character_name(cx, id, None);
    let has_values = cx
        .store
        .character_has_values(id)
        .map_err(|error| error.to_string())?;
    let (mut skills, mut standings) = if has_values {
        (
            cx.store
                .character_skills(id)
                .map_err(|error| error.to_string())?,
            cx.store
                .character_standings(id)
                .map_err(|error| error.to_string())?,
        )
    } else {
        super::initial_character_profile(cx)?
    };
    if !has_values || settings.accounting != panel.saved.accounting {
        skills.insert(super::ACCOUNTING, settings.accounting);
    }
    if !has_values || settings.broker_relations != panel.saved.broker_relations {
        skills.insert(super::BROKER_RELATIONS, settings.broker_relations);
    }
    if let Some(faction_id) = panel.owner.faction_id
        && (!has_values || settings.faction_standing != panel.saved.faction_standing)
    {
        upsert_standing(
            &mut standings,
            StandingKind::Faction,
            faction_id,
            settings.faction_standing,
        );
    }
    if panel.owner.corporation_id != 0
        && (!has_values || settings.corporation_standing != panel.saved.corporation_standing)
    {
        upsert_standing(
            &mut standings,
            StandingKind::NpcCorp,
            panel.owner.corporation_id,
            settings.corporation_standing,
        );
    }
    cx.store
        .save_character_typed(id, &name, Some(&skills), Some(&standings))
        .map_err(|error| error.to_string())
}

fn upsert_standing(
    standings: &mut Vec<CharacterStanding>,
    from: StandingKind,
    from_id: u32,
    standing: Standing,
) {
    if let Some(entry) = standings
        .iter_mut()
        .find(|entry| entry.from == from && entry.from_id == from_id)
    {
        entry.standing = standing;
    } else {
        standings.push(CharacterStanding {
            from,
            from_id,
            standing,
        });
    }
}

/// Saves the app-wide broker override without touching the Typed fallback's other fields.
fn save_override(cx: &mut Shared, broker_override: Option<Rate>) -> Result<(), String> {
    let mut legacy = cx.store.fee_settings().map_err(|error| error.to_string())?;
    legacy.broker_override = broker_override;
    cx.store
        .save_fee_settings(&legacy)
        .map_err(|error| error.to_string())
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
            ui.add_space(space::M);
            small_mute(ui, style, &fee_amount_text(rate, panel.sep));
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
            small_mute(ui, style, &fee_amount_text(rate, panel.sep));
            ui.add_space(space::M);
            mute(ui, style, source);
        }
        Err(error) => after_field(ui, style, "", Some(&error.to_string())),
    });
}

/// A small muted text in the body row, such as the fee amount or the read time.
fn small_mute(ui: &mut Ui, style: &Style, words: &str) {
    ui.add(Label::new(
        RichText::new(words)
            .font(text::SMALL.font())
            .color(style.mute),
    ));
}

/// A fee to its last decimal, with the player's own decimal mark: `3.375%` or `3,375%`.
pub(super) fn fee_text(rate: Rate, sep: Separators) -> String {
    let text = percent_text(rate);
    format!("{}%", fmt::field(text.trim_end_matches('%'), sep))
}

/// The fee on a sale of 1B ISK, in millions with two decimals, and what it is a share of.
fn fee_amount_text(rate: Rate, sep: Separators) -> String {
    format!("{} on 1B ISK", amount_on_billion(rate, sep))
}

/// The amount a rate charges on 1B ISK, in millions with two decimals and the player's decimal
/// mark: `33.75M`, `14.40M`, `12.21M`.
fn amount_on_billion(rate: Rate, sep: Separators) -> String {
    let gross = Money::from_ten_thousandths(BILLION_ISK_TEN_THOUSANDTHS);
    let units = gross
        .checked_mul_rate(rate)
        .map_or(0, Money::ten_thousandths)
        .max(0);
    let hundredths = units
        .checked_add(HALF_HUNDREDTH_MILLION)
        .map_or(units, |value| {
            value.div_euclid(HUNDREDTH_MILLION_TEN_THOUSANDTHS)
        });
    let whole = hundredths.div_euclid(100);
    let fraction = hundredths.rem_euclid(100);
    format!("{whole}{}{fraction:02}M", sep.decimal())
}

/// The receipt line: who the fields and rates belong to, their two skill levels in Roman numerals
/// and the station's faction and corporation standings.
fn receipt_line(
    source: &str,
    accounting: u8,
    broker_relations: u8,
    faction_label: &str,
    faction: Standing,
    corporation_label: &str,
    corporation: Standing,
) -> String {
    format!(
        "{source}: Accounting {}, Broker Relations {}, {faction_label} {}, {corporation_label} {}",
        roman_level(accounting),
        roman_level(broker_relations),
        standing_text(faction),
        standing_text(corporation),
    )
}

/// A skill level as the receipt writes it: `0`, `IV`, `V`.
fn roman_level(level: u8) -> &'static str {
    match level {
        1 => "I",
        2 => "II",
        3 => "III",
        4 => "IV",
        5 => "V",
        _ => "0",
    }
}

fn read_age_text(now: i64, at: i64) -> String {
    format!("Read {}", crate::stockpiles::ago(now, at))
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

/// The fallback label for a faction the game data did not name.
fn faction_label(id: u32) -> String {
    format!("Faction {id}")
}

/// The fallback label for a corporation the game data did not name.
fn corporation_label(id: u32) -> String {
    format!("Corporation {id}")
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
    use mop_core::money::Rate;

    use super::{
        DEFAULT_STATION, Owner, Separators, amount_on_billion, fee_text, percent_text,
        receipt_line, roman_level, standing_text,
    };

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
    fn a_fee_on_a_billion_isk_is_shown_in_millions_with_two_decimals() {
        assert_eq!(
            amount_on_billion(Rate::from_ppm(33_750), Separators::CommaDot),
            "33.75M"
        );
        assert_eq!(
            amount_on_billion(Rate::from_ppm(12_211), Separators::CommaDot),
            "12.21M"
        );
        assert_eq!(
            amount_on_billion(Rate::from_ppm(14_400), Separators::CommaDot),
            "14.40M"
        );
        assert_eq!(
            amount_on_billion(Rate::from_ppm(75_000), Separators::CommaDot),
            "75.00M"
        );
        assert_eq!(
            amount_on_billion(Rate::from_ppm(30_000), Separators::CommaDot),
            "30.00M"
        );
        assert_eq!(
            amount_on_billion(Rate::from_ppm(33_750), Separators::DotComma),
            "33,75M"
        );
        assert_eq!(
            amount_on_billion(Rate::from_ppm(0), Separators::CommaDot),
            "0.00M"
        );
    }

    #[test]
    fn skill_levels_show_as_roman_numerals_or_zero() {
        assert_eq!(roman_level(0), "0");
        assert_eq!(roman_level(1), "I");
        assert_eq!(roman_level(4), "IV");
        assert_eq!(roman_level(5), "V");
    }

    #[test]
    fn without_game_data_the_default_station_shows_its_owner_and_faction_names() {
        let owner = Owner::for_station(None, DEFAULT_STATION);
        assert_eq!(owner.station_name, "Jita 4-4");
        assert_eq!(owner.faction_name, "Caldari State");
        assert_eq!(owner.corporation_name, "Caldari Navy");
        assert_eq!(owner.faction_id, Some(500_001));
        assert_eq!(owner.corporation_id, 1_000_035);
    }

    #[test]
    fn the_receipt_names_the_source_skills_and_station_standings() {
        assert_eq!(
            receipt_line(
                "Kessa Dorn",
                5,
                5,
                "Caldari State",
                standing(523),
                "Caldari Navy",
                standing(610),
            ),
            "Kessa Dorn: Accounting V, Broker Relations V, Caldari State 5.23, Caldari Navy 6.10"
        );
        assert_eq!(
            receipt_line(
                "Typed",
                4,
                4,
                "Caldari State",
                standing(523),
                "Caldari Navy",
                standing(610),
            ),
            "Typed: Accounting IV, Broker Relations IV, Caldari State 5.23, Caldari Navy 6.10"
        );
        assert_eq!(
            receipt_line(
                "Kessa Dorn",
                5,
                5,
                "Amarr Empire",
                standing(200),
                "Emperor Family",
                standing(0),
            ),
            "Kessa Dorn: Accounting V, Broker Relations V, Amarr Empire 2.00, Emperor Family 0.00"
        );
    }
}
