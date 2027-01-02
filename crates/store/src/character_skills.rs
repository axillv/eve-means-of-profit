//! Each character's skill levels and NPC standings, with the times they were last read. One
//! character's save never changes another's.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::fees::Standing;
use mop_core::industry::TypeId;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::{clean_name, from_stored, to_stored_u64};

const SKILLS: &str = "character_skills";
const STANDINGS: &str = "character_standings";
const READS: &str = "character_skill_reads";
const MAX_LEVEL: u8 = 5;
/// A full skills and standings read is due again after one day.
const REFRESH_PERIOD: i64 = 86_400;

/// The three kinds of entity a character can have a standing with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StandingKind {
    Agent,
    NpcCorp,
    Faction,
}

impl StandingKind {
    fn code(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::NpcCorp => "npc_corp",
            Self::Faction => "faction",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        match code {
            "agent" => Some(Self::Agent),
            "npc_corp" => Some(Self::NpcCorp),
            "faction" => Some(Self::Faction),
            _ => None,
        }
    }
}

/// When a character's skills and standings were last read, and the last known name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterRead {
    pub name: String,
    pub skills_at: Option<i64>,
    pub standings_at: Option<i64>,
    pub attempt_at: Option<i64>,
}

/// One standing of a character with an agent, NPC corporation or faction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharacterStanding {
    pub from: StandingKind,
    pub from_id: u32,
    pub standing: Standing,
}

/// A character id as the database stores it; zero is refused.
pub(crate) fn character_key(character_id: u64) -> Result<i64> {
    if character_id == 0 {
        return Err(StoreError::BadData(
            "character id must be greater than zero".to_owned(),
        ));
    }
    to_stored_u64(character_id)
}

fn check_level(level: u8) -> Result<()> {
    if level > MAX_LEVEL {
        Err(StoreError::InvalidCosts(
            "skill levels are 0 to 5".to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn check_from_id(from_id: u32) -> Result<i64> {
    if from_id == 0 {
        return Err(StoreError::BadData(
            "a standing needs a positive from id".to_owned(),
        ));
    }
    Ok(i64::from(from_id))
}

fn check_standings(standings: &[CharacterStanding]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for entry in standings {
        check_from_id(entry.from_id)?;
        Standing::from_hundredths(entry.standing.hundredths()).map_err(|error| {
            StoreError::InvalidCosts(format!(
                "standings must be between -10.00 and 10.00: {error}"
            ))
        })?;
        if !seen.insert((entry.from, entry.from_id)) {
            return Err(StoreError::BadData(format!(
                "standing with {} {} appears twice",
                entry.from.code(),
                entry.from_id
            )));
        }
    }
    Ok(())
}

pub(crate) fn read_character_read(
    conn: &Connection,
    character_id: i64,
) -> Result<Option<CharacterRead>> {
    Ok(conn
        .query_row(
            "SELECT name, skills_at, standings_at, attempt_at FROM character_skill_reads \
             WHERE character_id = ?1",
            params![character_id],
            |row| {
                Ok(CharacterRead {
                    name: row.get(0)?,
                    skills_at: row.get(1)?,
                    standings_at: row.get(2)?,
                    attempt_at: row.get(3)?,
                })
            },
        )
        .optional()?)
}

/// A character's stored skill levels; a skill that is not stored is missing from the map.
pub(crate) fn read_character_skills(
    conn: &Connection,
    character_id: i64,
) -> Result<BTreeMap<TypeId, u8>> {
    let mut stmt = conn.prepare(
        "SELECT type_id, level FROM character_skills WHERE character_id = ?1 ORDER BY type_id",
    )?;
    let raw = stmt
        .query_map(params![character_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut skills = BTreeMap::new();
    for (type_id, level) in raw {
        let type_id: TypeId = from_stored(type_id, SKILLS, character_id, "type_id")?;
        let level: u8 = from_stored(level, SKILLS, character_id, "level")?;
        if level > MAX_LEVEL {
            return Err(StoreError::BadData(format!(
                "{SKILLS} row {character_id}/{type_id}, column level: {level} is out of range"
            )));
        }
        skills.insert(type_id, level);
    }
    Ok(skills)
}

/// One skill's stored level; a missing skill is 0.
pub(crate) fn read_skill_level(
    conn: &Connection,
    character_id: i64,
    type_id: TypeId,
) -> Result<u8> {
    let raw: Option<i64> = conn
        .query_row(
            "SELECT level FROM character_skills WHERE character_id = ?1 AND type_id = ?2",
            params![character_id, i64::from(type_id)],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(0);
    };
    let level: u8 = from_stored(raw, SKILLS, character_id, "level")?;
    if level > MAX_LEVEL {
        return Err(StoreError::BadData(format!(
            "{SKILLS} row {character_id}/{type_id}, column level: {level} is out of range"
        )));
    }
    Ok(level)
}

fn standing_from_row(
    character_id: i64,
    from: StandingKind,
    from_id: i64,
    hundredths: i64,
) -> Result<CharacterStanding> {
    let from_id: u32 = from_stored(from_id, STANDINGS, character_id, "from_id")?;
    let hundredths: i16 = from_stored(hundredths, STANDINGS, character_id, "hundredths")?;
    let standing = Standing::from_hundredths(hundredths).map_err(|error| {
        StoreError::BadData(format!(
            "{STANDINGS} row {character_id}/{from_id}, column hundredths: {hundredths} is out of range ({error})"
        ))
    })?;
    Ok(CharacterStanding {
        from,
        from_id,
        standing,
    })
}

/// A character's stored standings, ordered by kind then from id.
pub(crate) fn read_character_standings(
    conn: &Connection,
    character_id: i64,
) -> Result<Vec<CharacterStanding>> {
    let mut stmt = conn.prepare(
        "SELECT kind, from_id, hundredths FROM character_standings WHERE character_id = ?1 \
         ORDER BY CASE kind WHEN 'agent' THEN 0 WHEN 'npc_corp' THEN 1 ELSE 2 END, from_id",
    )?;
    let raw = stmt
        .query_map(params![character_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut standings = Vec::with_capacity(raw.len());
    for (kind, from_id, hundredths) in raw {
        let from = StandingKind::from_code(&kind).ok_or_else(|| {
            StoreError::BadData(format!(
                "{STANDINGS} row {character_id}: column kind has unknown code {kind:?}"
            ))
        })?;
        standings.push(standing_from_row(character_id, from, from_id, hundredths)?);
    }
    Ok(standings)
}

/// One stored standing; a missing one is 0.00.
pub(crate) fn read_standing(
    conn: &Connection,
    character_id: i64,
    kind: StandingKind,
    from_id: u32,
) -> Result<Standing> {
    let raw: Option<i64> = conn
        .query_row(
            "SELECT hundredths FROM character_standings \
             WHERE character_id = ?1 AND kind = ?2 AND from_id = ?3",
            params![character_id, kind.code(), i64::from(from_id)],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(Standing::default());
    };
    let hundredths: i16 = from_stored(raw, STANDINGS, character_id, "hundredths")?;
    Standing::from_hundredths(hundredths).map_err(|error| {
        StoreError::BadData(format!(
            "{STANDINGS} row {character_id}/{from_id}, column hundredths: {hundredths} is out of range ({error})"
        ))
    })
}

/// True once the character has any stored skill or standing row.
pub(crate) fn has_values(conn: &Connection, character_id: i64) -> Result<bool> {
    let found: i64 = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM character_skills WHERE character_id = ?1) \
             OR EXISTS (SELECT 1 FROM character_standings WHERE character_id = ?1)",
        params![character_id],
        |row| row.get(0),
    )?;
    Ok(found != 0)
}

/// Deletes one character's skill rows and inserts `skills`.
fn write_skills(
    tx: &Transaction<'_>,
    character_id: i64,
    skills: &BTreeMap<TypeId, u8>,
) -> Result<()> {
    tx.execute(
        "DELETE FROM character_skills WHERE character_id = ?1",
        params![character_id],
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO character_skills (character_id, type_id, level) VALUES (?1, ?2, ?3)",
    )?;
    for (&type_id, &level) in skills {
        insert.execute(params![character_id, i64::from(type_id), i64::from(level)])?;
    }
    Ok(())
}

/// Deletes one character's standing rows and inserts `standings`.
fn write_standings(
    tx: &Transaction<'_>,
    character_id: i64,
    standings: &[CharacterStanding],
) -> Result<()> {
    tx.execute(
        "DELETE FROM character_standings WHERE character_id = ?1",
        params![character_id],
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO character_standings (character_id, kind, from_id, hundredths) \
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for entry in standings {
        insert.execute(params![
            character_id,
            entry.from.code(),
            i64::from(entry.from_id),
            i64::from(entry.standing.hundredths())
        ])?;
    }
    Ok(())
}

fn due_at(at: Option<i64>, now: i64) -> bool {
    match at {
        None => true,
        Some(at) => now.checked_sub(at).is_some_and(|age| age >= REFRESH_PERIOD),
    }
}

impl Store {
    /// Replaces one character's stored skills with a full read and records the read time. The
    /// character's standings and their read time stay as they are.
    pub fn save_character_skills(
        &mut self,
        character_id: u64,
        name: &str,
        skills: &BTreeMap<TypeId, u8>,
        now: i64,
    ) -> Result<()> {
        let key = character_key(character_id)?;
        let name = clean_name(name)?;
        for &level in skills.values() {
            check_level(level)?;
        }
        let tx = self.conn.transaction()?;
        write_skills(&tx, key, skills)?;
        tx.execute(
            "INSERT INTO character_skill_reads (character_id, name, skills_at, standings_at) \
             VALUES (?1, ?2, ?3, NULL) \
             ON CONFLICT (character_id) DO UPDATE SET name = excluded.name, \
                skills_at = excluded.skills_at",
            params![key, name, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Replaces one character's stored standings with a full read and records the read time. The
    /// character's skills and their read time stay as they are.
    pub fn save_character_standings(
        &mut self,
        character_id: u64,
        name: &str,
        standings: &[CharacterStanding],
        now: i64,
    ) -> Result<()> {
        let key = character_key(character_id)?;
        let name = clean_name(name)?;
        check_standings(standings)?;
        let tx = self.conn.transaction()?;
        write_standings(&tx, key, standings)?;
        tx.execute(
            "INSERT INTO character_skill_reads (character_id, name, skills_at, standings_at) \
             VALUES (?1, ?2, NULL, ?3) \
             ON CONFLICT (character_id) DO UPDATE SET name = excluded.name, \
                standings_at = excluded.standings_at",
            params![key, name, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Replaces the shown set of a character's skills and/or standings from a typed edit. The read
    /// timestamps and an existing saved name stay as they are.
    pub fn save_character_typed(
        &mut self,
        character_id: u64,
        name: &str,
        skills: Option<&BTreeMap<TypeId, u8>>,
        standings: Option<&[CharacterStanding]>,
    ) -> Result<()> {
        let key = character_key(character_id)?;
        let name = clean_name(name)?;
        if let Some(skills) = skills {
            for &level in skills.values() {
                check_level(level)?;
            }
        }
        if let Some(standings) = standings {
            check_standings(standings)?;
        }
        let tx = self.conn.transaction()?;
        if let Some(skills) = skills {
            write_skills(&tx, key, skills)?;
        }
        if let Some(standings) = standings {
            write_standings(&tx, key, standings)?;
        }
        let known = read_character_read(&tx, key)?.is_some();
        if !known {
            tx.execute(
                "INSERT INTO character_skill_reads (character_id, name, skills_at, standings_at) \
                 VALUES (?1, ?2, NULL, NULL)",
                params![key, name],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A character's stored skill levels; a skill that is not stored is missing from the map.
    pub fn character_skills(&mut self, character_id: u64) -> Result<BTreeMap<TypeId, u8>> {
        let key = character_key(character_id)?;
        let tx = self.read_tx()?;
        let skills = read_character_skills(&tx, key)?;
        tx.commit()?;
        Ok(skills)
    }

    /// One skill's stored level; a missing skill is 0.
    pub fn character_skill_level(&mut self, character_id: u64, type_id: TypeId) -> Result<u8> {
        let key = character_key(character_id)?;
        let tx = self.read_tx()?;
        let level = read_skill_level(&tx, key, type_id)?;
        tx.commit()?;
        Ok(level)
    }

    /// A character's stored standings, ordered by kind then from id.
    pub fn character_standings(&mut self, character_id: u64) -> Result<Vec<CharacterStanding>> {
        let key = character_key(character_id)?;
        let tx = self.read_tx()?;
        let standings = read_character_standings(&tx, key)?;
        tx.commit()?;
        Ok(standings)
    }

    /// One stored standing; a missing standing is 0.00.
    pub fn character_standing(
        &mut self,
        character_id: u64,
        kind: StandingKind,
        from_id: u32,
    ) -> Result<Standing> {
        let key = character_key(character_id)?;
        let tx = self.read_tx()?;
        let standing = read_standing(&tx, key, kind, from_id)?;
        tx.commit()?;
        Ok(standing)
    }

    /// The last known name and read times of a character, or `None` when not stored.
    pub fn character_read(&mut self, character_id: u64) -> Result<Option<CharacterRead>> {
        let key = character_key(character_id)?;
        let tx = self.read_tx()?;
        let read = read_character_read(&tx, key)?;
        tx.commit()?;
        Ok(read)
    }

    /// Every character's read record, by character id.
    pub fn character_reads(&mut self) -> Result<BTreeMap<u64, CharacterRead>> {
        let tx = self.read_tx()?;
        let mut stmt = tx.prepare(
            "SELECT character_id, name, skills_at, standings_at, attempt_at \
             FROM character_skill_reads ORDER BY character_id",
        )?;
        let raw = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut reads = BTreeMap::new();
        for (character_id, name, skills_at, standings_at, attempt_at) in raw {
            let character_id: u64 = from_stored(character_id, READS, character_id, "character_id")?;
            reads.insert(
                character_id,
                CharacterRead {
                    name,
                    skills_at,
                    standings_at,
                    attempt_at,
                },
            );
        }
        tx.commit()?;
        Ok(reads)
    }

    /// True once the character has any stored skill or standing row.
    pub fn character_has_values(&mut self, character_id: u64) -> Result<bool> {
        let key = character_key(character_id)?;
        let tx = self.read_tx()?;
        let found = has_values(&tx, key)?;
        tx.commit()?;
        Ok(found)
    }

    /// Records an automatic skills and standings read attempt without changing the last good
    /// values, so a failed or refused read is tried again at most once a day.
    pub fn note_character_skills_attempt(
        &mut self,
        character_id: u64,
        name: &str,
        now: i64,
    ) -> Result<()> {
        let key = character_key(character_id)?;
        let name = clean_name(name)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO character_skill_reads \
             (character_id, name, skills_at, standings_at, attempt_at) \
             VALUES (?1, ?2, NULL, NULL, ?3) \
             ON CONFLICT (character_id) DO UPDATE SET attempt_at = excluded.attempt_at",
            params![key, name, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Clears a recorded read try so a new login or a pressed refresh reads skills again.
    pub fn clear_character_skills_attempt(&mut self, character_id: u64) -> Result<()> {
        let key = character_key(character_id)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE character_skill_reads SET attempt_at = NULL WHERE character_id = ?1",
            params![key],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// True when the character has no skills or standings read yet, or either last read is a day
    /// old or more at `now`, and no attempt was made in the last day.
    pub fn skills_standings_due(&mut self, character_id: u64, now: i64) -> Result<bool> {
        let key = character_key(character_id)?;
        let tx = self.read_tx()?;
        let read = read_character_read(&tx, key)?;
        let due = match read {
            None => true,
            Some(read) => {
                (due_at(read.skills_at, now) || due_at(read.standings_at, now))
                    && due_at(read.attempt_at, now)
            }
        };
        tx.commit()?;
        Ok(due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::StoreError;
    use rusqlite::{Connection, params};

    const FIRST: u64 = 90_000_001;
    const SECOND: u64 = 90_000_002;

    fn open() -> (tempfile::TempDir, std::path::PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, 1_000).expect("open").store;
        (dir, path, store)
    }

    fn standing(hundredths: i16) -> Standing {
        Standing::from_hundredths(hundredths).expect("standing")
    }

    fn entry(from: StandingKind, from_id: u32, hundredths: i16) -> CharacterStanding {
        CharacterStanding {
            from,
            from_id,
            standing: standing(hundredths),
        }
    }

    fn skills(entries: &[(TypeId, u8)]) -> BTreeMap<TypeId, u8> {
        entries.iter().copied().collect()
    }

    #[test]
    fn full_reads_round_trip_for_two_characters_independently() {
        let (_dir, _path, mut store) = open();
        let first_skills = skills(&[(3_446, 5), (16_622, 4)]);
        let first_standings = vec![
            entry(StandingKind::NpcCorp, 1_000_035, -126),
            entry(StandingKind::Faction, 500_001, 523),
        ];
        store
            .save_character_skills(FIRST, "Main", &first_skills, 1_000)
            .expect("first skills");
        store
            .save_character_standings(FIRST, "Main", &first_standings, 2_000)
            .expect("first standings");

        assert_eq!(store.character_skills(FIRST).expect("skills"), first_skills);
        assert_eq!(
            store.character_standings(FIRST).expect("standings"),
            first_standings
        );
        assert_eq!(
            store.character_skill_level(FIRST, 16_622).expect("level"),
            4
        );
        assert_eq!(store.character_skill_level(FIRST, 1).expect("missing"), 0);
        assert_eq!(
            store
                .character_standing(FIRST, StandingKind::Faction, 500_001)
                .expect("standing"),
            standing(523)
        );
        assert_eq!(
            store
                .character_standing(FIRST, StandingKind::Agent, 1)
                .expect("missing"),
            Standing::default()
        );
        assert_eq!(
            store.character_read(FIRST).expect("read"),
            Some(CharacterRead {
                name: "Main".to_owned(),
                skills_at: Some(1_000),
                standings_at: Some(2_000),
                attempt_at: None,
            })
        );
        assert!(store.character_has_values(FIRST).expect("has values"));
        assert!(!store.character_has_values(SECOND).expect("no values"));
        assert_eq!(store.character_reads().expect("reads").len(), 1);

        let second_skills = skills(&[(16_622, 2)]);
        let second_standings = vec![entry(StandingKind::Agent, 1, -100)];
        store
            .save_character_skills(SECOND, "Alt", &second_skills, 3_000)
            .expect("second skills");
        store
            .save_character_standings(SECOND, "Alt", &second_standings, 4_000)
            .expect("second standings");

        assert_eq!(store.character_skills(FIRST).expect("first"), first_skills);
        assert_eq!(
            store.character_standings(FIRST).expect("first"),
            first_standings
        );
        assert_eq!(
            store.character_skills(SECOND).expect("second"),
            second_skills
        );
        assert_eq!(
            store.character_standings(SECOND).expect("second"),
            second_standings
        );
        let reads = store.character_reads().expect("reads");
        assert_eq!(reads.len(), 2);
        assert_eq!(
            reads.get(&FIRST),
            Some(&CharacterRead {
                name: "Main".to_owned(),
                skills_at: Some(1_000),
                standings_at: Some(2_000),
                attempt_at: None,
            })
        );
        assert_eq!(
            reads.get(&SECOND),
            Some(&CharacterRead {
                name: "Alt".to_owned(),
                skills_at: Some(3_000),
                standings_at: Some(4_000),
                attempt_at: None,
            })
        );
    }

    #[test]
    fn typed_saves_replace_the_shown_set_and_keep_names_and_times() {
        let (_dir, _path, mut store) = open();
        let old_skills = skills(&[(16_622, 1), (3_446, 2)]);
        let old_standings = vec![
            entry(StandingKind::Faction, 500_001, 100),
            entry(StandingKind::NpcCorp, 1_000_035, 200),
        ];
        store
            .save_character_skills(FIRST, "Main", &old_skills, 1_000)
            .expect("old skills");
        store
            .save_character_standings(FIRST, "Main", &old_standings, 1_500)
            .expect("old standings");

        let new_skills = skills(&[(16_622, 5)]);
        let new_standings = vec![entry(StandingKind::Faction, 500_001, 523)];
        store
            .save_character_typed(FIRST, "Renamed", Some(&new_skills), Some(&new_standings))
            .expect("typed");
        assert_eq!(store.character_skills(FIRST).expect("skills"), new_skills);
        assert_eq!(
            store.character_standings(FIRST).expect("standings"),
            new_standings
        );
        assert_eq!(
            store.character_read(FIRST).expect("read"),
            Some(CharacterRead {
                name: "Main".to_owned(),
                skills_at: Some(1_000),
                standings_at: Some(1_500),
                attempt_at: None,
            })
        );

        // Typed saves on a new character keep the given name and leave read times unset.
        let fresh = vec![entry(StandingKind::NpcCorp, 1_000_035, 0)];
        store
            .save_character_typed(SECOND, "Alt", None, Some(&fresh))
            .expect("typed standings only");
        assert!(store.character_skills(SECOND).expect("skills").is_empty());
        assert_eq!(store.character_standings(SECOND).expect("standings"), fresh);
        assert_eq!(
            store.character_read(SECOND).expect("read"),
            Some(CharacterRead {
                name: "Alt".to_owned(),
                skills_at: None,
                standings_at: None,
                attempt_at: None,
            })
        );
        assert!(store.character_has_values(SECOND).expect("has values"));
    }

    #[test]
    fn out_of_range_values_are_refused_and_nothing_is_written() {
        let (_dir, path, mut store) = open();
        let good = skills(&[(16_622, 4)]);
        let good_standings = vec![entry(StandingKind::Faction, 500_001, 523)];
        store
            .save_character_skills(FIRST, "Main", &good, 1_000)
            .expect("skills");
        store
            .save_character_standings(FIRST, "Main", &good_standings, 1_000)
            .expect("standings");

        let bad_skills = skills(&[(16_622, 6)]);
        assert!(matches!(
            store.save_character_skills(FIRST, "Main", &bad_skills, 9_000),
            Err(StoreError::InvalidCosts(_))
        ));
        assert!(matches!(
            store.save_character_typed(FIRST, "Main", Some(&bad_skills), None),
            Err(StoreError::InvalidCosts(_))
        ));
        let zero_from = vec![entry(StandingKind::Agent, 0, 1)];
        assert!(matches!(
            store.save_character_standings(FIRST, "Main", &zero_from, 9_000),
            Err(StoreError::BadData(_))
        ));
        assert!(matches!(
            store.save_character_standings(SECOND, "Alt", &zero_from, 9_000),
            Err(StoreError::BadData(_))
        ));
        assert!(matches!(
            store.save_character_typed(FIRST, "Main", None, Some(&zero_from)),
            Err(StoreError::BadData(_))
        ));
        assert!(matches!(
            store.save_character_skills(0, "Main", &good, 9_000),
            Err(StoreError::BadData(_))
        ));
        assert!(matches!(
            store.save_character_skills(FIRST, "  ", &good, 9_000),
            Err(StoreError::EmptyName)
        ));

        assert_eq!(store.character_skills(FIRST).expect("skills"), good);
        assert_eq!(
            store.character_standings(FIRST).expect("standings"),
            good_standings
        );
        assert_eq!(
            store.character_read(FIRST).expect("read"),
            Some(CharacterRead {
                name: "Main".to_owned(),
                skills_at: Some(1_000),
                standings_at: Some(1_000),
                attempt_at: None,
            })
        );
        assert!(!store.character_has_values(SECOND).expect("no values"));
        assert_eq!(store.character_read(SECOND).expect("read"), None);

        drop(store);
        let conn = Connection::open(&path).expect("open raw");
        for table in ["character_skills", "character_standings"] {
            let second_rows: i64 = conn
                .query_row(
                    &format!("SELECT count(*) FROM {table} WHERE character_id = ?1"),
                    params![i64::try_from(SECOND).expect("id")],
                    |row| row.get(0),
                )
                .expect("count");
            assert_eq!(second_rows, 0, "{table}");
        }
    }

    #[test]
    fn the_due_check_is_a_day_and_uses_both_read_times() {
        let (_dir, path, mut store) = open();
        assert!(store.skills_standings_due(FIRST, 1_000).expect("due"));

        store
            .save_character_skills(FIRST, "Main", &skills(&[(16_622, 1)]), 1_000)
            .expect("skills");
        assert!(
            store
                .skills_standings_due(FIRST, 1_000 + 86_399)
                .expect("due without standings")
        );
        store
            .save_character_standings(
                FIRST,
                "Main",
                &[entry(StandingKind::Faction, 500_001, 1)],
                1_000,
            )
            .expect("standings");
        assert!(
            !store
                .skills_standings_due(FIRST, 1_000 + 86_399)
                .expect("not due yet")
        );
        assert!(
            store
                .skills_standings_due(FIRST, 1_000 + 86_400)
                .expect("due at a day")
        );

        store
            .save_character_skills(FIRST, "Main", &skills(&[(16_622, 1)]), 2_000)
            .expect("new skills read");
        assert_eq!(
            store.character_read(FIRST).expect("read"),
            Some(CharacterRead {
                name: "Main".to_owned(),
                skills_at: Some(2_000),
                standings_at: Some(1_000),
                attempt_at: None,
            })
        );
        assert!(
            store
                .skills_standings_due(FIRST, 1_000 + 86_400)
                .expect("standings due")
        );

        drop(store);
        let mut reopened = Store::open(&path, 9_000).expect("reopen").store;
        assert_eq!(
            reopened.character_skills(FIRST).expect("skills"),
            skills(&[(16_622, 1)])
        );
        assert_eq!(
            reopened.character_read(FIRST).expect("read"),
            Some(CharacterRead {
                name: "Main".to_owned(),
                skills_at: Some(2_000),
                standings_at: Some(1_000),
                attempt_at: None,
            })
        );
    }
}
