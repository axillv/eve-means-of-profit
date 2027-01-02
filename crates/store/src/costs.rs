//! What job costs and fees need from the user's own setup: each facility's solar system and tax,
//! and the fee skills, standings and broker fee the user typed.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::fees::{Standing, npc_broker_rate, sales_tax_rate};
use mop_core::industry::TypeId;
use mop_core::money::Rate;
use mop_core::stock::CharacterId;
use rusqlite::{OptionalExtension, Transaction, params};

use crate::character_skills::{
    StandingKind, character_key, has_values, read_character_read, read_skill_level, read_standing,
};
use crate::error::{Result, StoreError};
use crate::from_stored;
use crate::migrate::Store;

/// A facility tax or broker fee can be at most 100%.
const MAX_RATE_PPM: u32 = 1_000_000;
/// The highest Accounting and Broker Relations level in the game.
const MAX_SKILL_LEVEL: u8 = 5;
/// Accounting and Broker Relations, the two skills the sales tax and broker fee use.
const ACCOUNTING: TypeId = 16_622;
const BROKER_RELATIONS: TypeId = 3_446;

const FACILITIES: &str = "facilities";
const FEE_SETTINGS: &str = "fee_settings";

/// Where a facility is and what it charges. Either can be unknown: the system until the user
/// picks it, the tax of a structure until the user types it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FacilityCosts {
    pub system: Option<u32>,
    pub tax: Option<Rate>,
}

/// The user's fee skills and standings, and a broker fee typed by hand. With no override, the
/// broker fee is worked out from the standings and skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FeeSettings {
    pub accounting: u8,
    pub broker_relations: u8,
    pub faction_standing: Standing,
    pub corporation_standing: Standing,
    pub broker_override: Option<Rate>,
}

/// Who supplied a resolved fee profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeeSource {
    /// The character's own stored skills and standings.
    Character { id: u64, name: String },
    /// The typed settings of `fee_settings` row 1.
    Typed,
}

/// The fee profile that applies to a sale, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFees {
    pub settings: FeeSettings,
    pub source: FeeSource,
}

fn invalid(reason: &str) -> StoreError {
    StoreError::InvalidCosts(reason.to_owned())
}

fn rate_from_stored(value: i64, table: &str, row: i64, column: &str) -> Result<Rate> {
    let ppm: u32 = from_stored(value, table, row, column)?;
    Ok(Rate::from_ppm(ppm))
}

fn facility_costs_from(id: i64, system: Option<i64>, tax: Option<i64>) -> Result<FacilityCosts> {
    Ok(FacilityCosts {
        system: system
            .map(|value| from_stored(value, FACILITIES, id, "system"))
            .transpose()?,
        tax: tax
            .map(|value| rate_from_stored(value, FACILITIES, id, "tax_ppm"))
            .transpose()?,
    })
}

fn read_facility_costs(tx: &Transaction<'_>, id: i64) -> Result<Option<FacilityCosts>> {
    let raw = tx
        .query_row(
            "SELECT system, tax_ppm FROM facilities WHERE id = ?1",
            params![id],
            |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .optional()?;
    raw.map(|(system, tax)| facility_costs_from(id, system, tax))
        .transpose()
}

fn standing_from_stored(value: i64, column: &str) -> Result<Standing> {
    let hundredths: i16 = from_stored(value, FEE_SETTINGS, 1, column)?;
    Standing::from_hundredths(hundredths).ok().ok_or_else(|| {
        StoreError::BadData(format!(
            "{FEE_SETTINGS} row 1, column {column}: {value} is out of range"
        ))
    })
}

fn read_fee_settings(tx: &Transaction<'_>) -> Result<FeeSettings> {
    let raw = tx
        .query_row(
            "SELECT accounting, broker_relations, faction_standing, corporation_standing, \
                broker_override_ppm FROM fee_settings WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                ))
            },
        )
        .optional()?;
    match raw {
        None => Ok(FeeSettings::default()),
        Some((accounting, broker_relations, faction, corporation, broker_override)) => {
            Ok(FeeSettings {
                accounting: from_stored(accounting, FEE_SETTINGS, 1, "accounting")?,
                broker_relations: from_stored(
                    broker_relations,
                    FEE_SETTINGS,
                    1,
                    "broker_relations",
                )?,
                faction_standing: standing_from_stored(faction, "faction_standing")?,
                corporation_standing: standing_from_stored(corporation, "corporation_standing")?,
                broker_override: broker_override
                    .map(|value| rate_from_stored(value, FEE_SETTINGS, 1, "broker_override_ppm"))
                    .transpose()?,
            })
        }
    }
}

/// A character's own fee profile when it has any stored value, with the last known name. Keeps the
/// app-wide broker override from `legacy`.
fn character_fee_settings(
    tx: &Transaction<'_>,
    character_id: u64,
    owner_corporation_id: u32,
    faction_id: Option<u32>,
    legacy: FeeSettings,
) -> Result<Option<(FeeSettings, String)>> {
    let key = character_key(character_id)?;
    if !has_values(tx, key)? {
        return Ok(None);
    }
    let name = read_character_read(tx, key)?
        .map(|read| read.name)
        .unwrap_or_default();
    let accounting = read_skill_level(tx, key, ACCOUNTING)?;
    let broker_relations = read_skill_level(tx, key, BROKER_RELATIONS)?;
    let faction_standing = match faction_id {
        Some(from_id) => read_standing(tx, key, StandingKind::Faction, from_id)?,
        None => Standing::default(),
    };
    let corporation_standing = read_standing(tx, key, StandingKind::NpcCorp, owner_corporation_id)?;
    Ok(Some((
        FeeSettings {
            accounting,
            broker_relations,
            faction_standing,
            corporation_standing,
            broker_override: legacy.broker_override,
        },
        name,
    )))
}

/// The sales tax and broker rates of a fee profile, with the app-wide broker override applied.
fn fee_rates(settings: &FeeSettings) -> Result<(Rate, Rate)> {
    let tax = sales_tax_rate(settings.accounting)
        .map_err(|error| StoreError::BadData(format!("fee settings: {error}")))?;
    let broker = match settings.broker_override {
        Some(rate) => rate,
        None => npc_broker_rate(
            settings.broker_relations,
            settings.faction_standing,
            settings.corporation_standing,
        )
        .map_err(|error| StoreError::BadData(format!("fee settings: {error}")))?,
    };
    Ok((tax, broker))
}

impl Store {
    pub fn facility_costs(&mut self, id: i64) -> Result<FacilityCosts> {
        let tx = self.read_tx()?;
        let costs = read_facility_costs(&tx, id)?.ok_or(StoreError::NotFound)?;
        tx.commit()?;
        Ok(costs)
    }

    /// Every facility's costs, by facility id.
    pub fn all_facility_costs(&mut self) -> Result<BTreeMap<i64, FacilityCosts>> {
        let tx = self.read_tx()?;
        let raw = {
            let mut stmt = tx.prepare("SELECT id, system, tax_ppm FROM facilities")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut out = BTreeMap::new();
        for (id, system, tax) in raw {
            out.insert(id, facility_costs_from(id, system, tax)?);
        }
        tx.commit()?;
        Ok(out)
    }

    /// Saves a facility's solar system and tax. Nothing is written when a value is refused.
    pub fn set_facility_costs(&mut self, id: i64, costs: &FacilityCosts) -> Result<()> {
        if costs.system == Some(0) {
            return Err(invalid("pick a solar system"));
        }
        let tax = costs.tax.map(Rate::ppm);
        if tax.is_some_and(|ppm| ppm > MAX_RATE_PPM) {
            return Err(invalid("tax must be from 0% to 100%"));
        }
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE facilities SET system = ?2, tax_ppm = ?3 WHERE id = ?1",
            params![id, costs.system.map(i64::from), tax.map(i64::from)],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        tx.commit()?;
        Ok(())
    }

    pub fn fee_settings(&mut self) -> Result<FeeSettings> {
        let tx = self.read_tx()?;
        let settings = read_fee_settings(&tx)?;
        tx.commit()?;
        Ok(settings)
    }

    /// The fees a character pays at a station whose owner corporation and faction are given. A
    /// character with no stored skill or standing uses the typed settings of `fee_settings` row 1.
    pub fn fees_for_character(
        &mut self,
        character_id: u64,
        owner_corporation_id: u32,
        faction_id: Option<u32>,
    ) -> Result<ResolvedFees> {
        let tx = self.read_tx()?;
        let legacy = read_fee_settings(&tx)?;
        let resolved = match character_fee_settings(
            &tx,
            character_id,
            owner_corporation_id,
            faction_id,
            legacy,
        )? {
            Some((settings, name)) => ResolvedFees {
                settings,
                source: FeeSource::Character {
                    id: character_id,
                    name,
                },
            },
            None => ResolvedFees {
                settings: legacy,
                source: FeeSource::Typed,
            },
        };
        tx.commit()?;
        Ok(resolved)
    }

    /// The fees a named seller pays at a station; same rules as [`Store::fees_for_character`].
    pub fn fees_for_named_seller(
        &mut self,
        character_id: u64,
        owner_corporation_id: u32,
        faction_id: Option<u32>,
    ) -> Result<ResolvedFees> {
        self.fees_for_character(character_id, owner_corporation_id, faction_id)
    }

    /// The fees for a hub's seller choice. A named seller uses that character's own values or the
    /// typed fallback. Best skilled picks the candidate with the lowest sales tax plus NPC broker
    /// fee, with ties by character name then id. `covered` empty means every logged-in character.
    pub fn fees_for_hub_seller(
        &mut self,
        seller: Option<u64>,
        covered: &BTreeSet<CharacterId>,
        logged_in: &[(u64, String)],
        owner_corporation_id: u32,
        faction_id: Option<u32>,
    ) -> Result<ResolvedFees> {
        if let Some(character_id) = seller {
            return self.fees_for_character(character_id, owner_corporation_id, faction_id);
        }
        let tx = self.read_tx()?;
        let legacy = read_fee_settings(&tx)?;
        let candidates: Vec<&(u64, String)> = if logged_in.is_empty() {
            Vec::new()
        } else if covered.is_empty() {
            logged_in.iter().collect()
        } else {
            let filtered: Vec<&(u64, String)> = logged_in
                .iter()
                .filter(|entry| i64::try_from(entry.0).is_ok_and(|id| covered.contains(&id)))
                .collect();
            if filtered.is_empty() {
                logged_in.iter().collect()
            } else {
                filtered
            }
        };
        if candidates.is_empty() {
            tx.commit()?;
            return Ok(ResolvedFees {
                settings: legacy,
                source: FeeSource::Typed,
            });
        }
        let mut best: Option<(u32, String, u64, String, FeeSettings)> = None;
        for (id, name) in candidates {
            let Some((settings, _)) =
                character_fee_settings(&tx, *id, owner_corporation_id, faction_id, legacy)?
            else {
                continue;
            };
            let (tax, broker) = fee_rates(&settings)?;
            let total = tax
                .ppm()
                .checked_add(broker.ppm())
                .ok_or(StoreError::TooLarge)?;
            let key_name = name.to_lowercase();
            let better = match &best {
                None => true,
                Some((best_total, best_name, best_id, _, _)) => {
                    (total, key_name.as_str(), *id) < (*best_total, best_name.as_str(), *best_id)
                }
            };
            if better {
                best = Some((total, key_name, *id, name.clone(), settings));
            }
        }
        let Some((_, _, id, name, settings)) = best else {
            tx.commit()?;
            return Ok(ResolvedFees {
                settings: legacy,
                source: FeeSource::Typed,
            });
        };
        tx.commit()?;
        Ok(ResolvedFees {
            settings,
            source: FeeSource::Character { id, name },
        })
    }

    /// Saves the fee settings. Nothing is written when a value is refused.
    pub fn save_fee_settings(&mut self, settings: &FeeSettings) -> Result<()> {
        if settings.accounting > MAX_SKILL_LEVEL || settings.broker_relations > MAX_SKILL_LEVEL {
            return Err(invalid("skill levels are 0 to 5"));
        }
        if settings
            .broker_override
            .is_some_and(|rate| rate.ppm() > MAX_RATE_PPM)
        {
            return Err(invalid("broker fee must be from 0% to 100%"));
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO fee_settings (id, accounting, broker_relations, faction_standing, \
                corporation_standing, broker_override_ppm) VALUES (1, ?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (id) DO UPDATE SET accounting = excluded.accounting, \
                broker_relations = excluded.broker_relations, \
                faction_standing = excluded.faction_standing, \
                corporation_standing = excluded.corporation_standing, \
                broker_override_ppm = excluded.broker_override_ppm",
            params![
                i64::from(settings.accounting),
                i64::from(settings.broker_relations),
                i64::from(settings.faction_standing.hundredths()),
                i64::from(settings.corporation_standing.hundredths()),
                settings.broker_override.map(|rate| i64::from(rate.ppm()))
            ],
        )?;
        tx.commit()?;
        Ok(())
    }
}
