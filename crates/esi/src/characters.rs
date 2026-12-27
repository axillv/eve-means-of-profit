//! The list of added characters and whether each one's login still works. Holds no secrets.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::EsiError;
use crate::secrets::write_atomic;

const FILE_NAME: &str = "characters.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Login {
    Ok,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Character {
    pub id: u64,
    pub name: String,
    pub scopes: BTreeSet<String>,
    pub added_at: i64,
    pub login: Login,
}

impl Character {
    /// Whether this login holds `scope`. An empty `scopes` means the list is not known, so every
    /// scope is permitted: the app never starts a login that asks for nothing.
    pub fn permits(&self, scope: &str) -> bool {
        self.scopes.is_empty() || self.scopes.contains(scope)
    }
}

#[derive(Serialize, Deserialize)]
struct CharacterFile {
    version: u32,
    characters: Vec<Character>,
}

/// Only the version, read before the rows so a newer file is left for a newer app.
#[derive(Deserialize)]
struct VersionHeader {
    version: Option<u32>,
}

/// Why the list could not be opened as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListProblem {
    /// The damaged file was renamed aside and a new list was started.
    SetAside { to: PathBuf },
    /// A newer version wrote the file; it is left as it is and writes are refused.
    Newer { path: PathBuf },
    /// The file could not be read; it is left as it is and writes are refused.
    Unreadable { path: PathBuf, reason: String },
    /// The file is damaged and could not be renamed aside; writes are refused.
    Stuck { path: PathBuf, reason: String },
}

/// `<dir>/characters.json`, in the order the characters were added.
pub struct CharacterList {
    path: PathBuf,
    rows: Vec<Character>,
    problem: Option<ListProblem>,
}

impl CharacterList {
    /// Always gives a list: a damaged file is renamed aside, and an unreadable or newer file is
    /// left where it is and described by [`Self::problem`].
    #[expect(
        clippy::unnecessary_wraps,
        reason = "keeps its existing Result signature for callers"
    )]
    pub fn open(dir: &Path) -> Result<Self, EsiError> {
        let path = dir.join(FILE_NAME);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            // A link to a missing file also reads as "not found", and a write would replace it.
            Err(error)
                if error.kind() == ErrorKind::NotFound && fs::symlink_metadata(&path).is_err() =>
            {
                return Ok(Self {
                    path,
                    rows: Vec::new(),
                    problem: None,
                });
            }
            Err(error) => {
                let reason = error.to_string();
                return Ok(Self {
                    path: path.clone(),
                    rows: Vec::new(),
                    problem: Some(ListProblem::Unreadable { path, reason }),
                });
            }
        };
        let version = match serde_json::from_slice::<VersionHeader>(&bytes) {
            Ok(header) => header.version,
            Err(_) => None,
        };
        match version {
            Some(version) if version > 1 => Ok(Self {
                path: path.clone(),
                rows: Vec::new(),
                problem: Some(ListProblem::Newer { path }),
            }),
            Some(1) => match serde_json::from_slice::<CharacterFile>(&bytes) {
                Ok(file) => Ok(Self {
                    path,
                    rows: file.characters,
                    problem: None,
                }),
                Err(_) => Ok(set_aside(dir, path)),
            },
            _ => Ok(set_aside(dir, path)),
        }
    }

    pub fn problem(&self) -> Option<&ListProblem> {
        self.problem.as_ref()
    }

    pub fn all(&self) -> &[Character] {
        &self.rows
    }

    pub fn get(&self, id: u64) -> Option<&Character> {
        self.rows.iter().find(|row| row.id == id)
    }

    /// The error a write gives when the list on disk must stay as it is.
    pub(crate) fn write_refusal(&self) -> Option<EsiError> {
        match &self.problem {
            None | Some(ListProblem::SetAside { .. }) => None,
            Some(ListProblem::Newer { path }) => Some(EsiError::ListRefused {
                path: path.clone(),
                reason: "your character list was made by a newer version of the app. Update the app first."
                    .to_owned(),
            }),
            Some(ListProblem::Unreadable { path, reason }) => Some(EsiError::ListRefused {
                path: path.clone(),
                reason: format!(
                    "your character list could not be read. Check that you can open it, then restart the app ({reason})."
                ),
            }),
            Some(ListProblem::Stuck { path, reason }) => Some(EsiError::ListRefused {
                path: path.clone(),
                reason: format!(
                    "your character list is damaged and could not be set aside. Check the folder's permissions, then restart the app ({reason})."
                ),
            }),
        }
    }

    /// Adds the character, or replaces the name, scopes and login of the row that has its id (keeping its place and `added_at`).
    pub fn upsert(&mut self, incoming: Character) -> Result<Character, EsiError> {
        let mut rows = self.rows.clone();
        let stored = match rows.iter_mut().find(|row| row.id == incoming.id) {
            Some(row) => {
                row.name = incoming.name;
                row.scopes = incoming.scopes;
                row.login = incoming.login;
                row.clone()
            }
            None => {
                rows.push(incoming.clone());
                incoming
            }
        };
        self.commit(rows)?;
        Ok(stored)
    }

    pub fn set_login(&mut self, id: u64, login: Login) -> Result<(), EsiError> {
        if let Some(error) = self.write_refusal() {
            return Err(error);
        }
        let mut rows = self.rows.clone();
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .ok_or(EsiError::UnknownCharacter(id))?;
        row.login = login;
        self.commit(rows)
    }

    pub fn remove(&mut self, id: u64) -> Result<(), EsiError> {
        if let Some(error) = self.write_refusal() {
            return Err(error);
        }
        let mut rows = self.rows.clone();
        rows.retain(|row| row.id != id);
        self.commit(rows)
    }

    /// The file is written before the list changes, so a failed write leaves the list as it was.
    fn commit(&mut self, rows: Vec<Character>) -> Result<(), EsiError> {
        if let Some(error) = self.write_refusal() {
            return Err(error);
        }
        let bytes = serde_json::to_vec(&CharacterFile {
            version: 1,
            characters: rows.clone(),
        })
        .map_err(|error| EsiError::bad_file(&self.path, error.to_string()))?;
        write_atomic(&self.path, &bytes, false)?;
        self.rows = rows;
        if matches!(self.problem, Some(ListProblem::SetAside { .. })) {
            self.problem = None;
        }
        Ok(())
    }
}

/// Starts an empty list after renaming the damaged file aside, or leaves it and refuses writes
/// when it cannot be moved.
fn set_aside(dir: &Path, path: PathBuf) -> CharacterList {
    match move_aside(&path, dir) {
        Ok(to) => CharacterList {
            path,
            rows: Vec::new(),
            problem: Some(ListProblem::SetAside { to }),
        },
        Err(error) => {
            let reason = error.to_string();
            CharacterList {
                path: path.clone(),
                rows: Vec::new(),
                problem: Some(ListProblem::Stuck { path, reason }),
            }
        }
    }
}

/// Moves the damaged file to `characters.damaged.json`, then `-2`, `-3` and so on, never
/// replacing an existing file.
fn move_aside(path: &Path, dir: &Path) -> io::Result<PathBuf> {
    for index in 1u32.. {
        let name = if index == 1 {
            "characters.damaged.json".to_owned()
        } else {
            format!("characters.damaged-{index}.json")
        };
        let to = dir.join(name);
        // A broken link counts as taken too, so nothing is ever replaced.
        match fs::symlink_metadata(&to) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {
                fs::rename(path, &to)?;
                return Ok(to);
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("no free name for the damaged file"))
}
