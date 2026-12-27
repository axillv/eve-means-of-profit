//! One keychain entry for every character's login key, for macOS. There the keychain asks the
//! player once for each entry that another build of the app wrote, so one entry means one question.
//!
//! What macOS asks about, measured on macOS 27: only reading the text of an entry that another
//! build wrote. Adding and deleting entries do not ask, nor does reading an entry this build wrote.
//!
//! A save adds the whole set of logins under the next number (`characters-7`) and then deletes the
//! lower numbers. The highest number counts, so a crash at any point leaves a complete set, and the
//! entry always belongs to the running build. Adding a number that exists fails, so two running
//! apps cannot overwrite each other unseen.
//!
//! Older versions keep one entry per character (`character-90000001`). Their text is taken over at
//! the first start and the entries are deleted one start later: until then the older version, if
//! it is put back after a failed update, still finds them.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::error::EsiError;
use crate::secrets::SecretStore;
use crate::token::RefreshToken;

const SHARED: &str = "characters-";
const PER_CHARACTER: &str = "character-";
const PROBE: &str = "probe";
const FORMAT: u32 = 1;
/// How often a step starts again because another running app changed the entries meanwhile.
const TRIES: usize = 5;

/// An entry as the keychain lists it, without its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) account: String,
    /// When the entry was last written, as the keychain words it. Only compared for equality.
    pub(crate) changed: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EntryError {
    NotFound,
    /// An entry with this account exists already.
    Exists,
    /// The player said no, or gave a wrong password.
    Refused(String),
    Failed(String),
}

/// The app's own entries in the keychain. The one seam to macOS, so the store can be tested without it.
pub(crate) trait Entries: Send {
    fn list(&self) -> Result<Vec<Listed>, EntryError>;
    /// The only call that can make macOS ask the player.
    fn read(&self, account: &str) -> Result<String, EntryError>;
    fn add(&self, account: &str, text: &str) -> Result<(), EntryError>;
    fn delete(&self, account: &str) -> Result<(), EntryError>;
}

fn keychain_error(error: EntryError) -> EsiError {
    EsiError::Keychain(match error {
        EntryError::NotFound => "an entry is missing".to_owned(),
        EntryError::Exists => {
            "another running copy of the app keeps changing the logins".to_owned()
        }
        EntryError::Refused(reason) | EntryError::Failed(reason) => reason,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Logins {
    version: u32,
    logins: BTreeMap<u64, String>,
    /// The per-character entries that are dealt with.
    moved: BTreeMap<u64, Moved>,
}

/// An older version's entry as it was when it was dealt with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Moved {
    /// With another change time the entry is read again: an older version may have saved since.
    changed: String,
    /// The login it held, or `None` when it was not read. The same login again is no news, whatever
    /// touched the entry, and must not replace a newer one.
    text: Option<String>,
}

#[derive(Deserialize)]
struct Format {
    version: u32,
}

struct Loaded {
    data: Logins,
    /// The number of the entry `data` came from; 0 when there is none.
    number: u64,
    /// Characters whose old entry could not be read, with the reason. Not asked again until the
    /// player acts or the next start.
    unread: BTreeMap<u64, String>,
}

#[derive(Default)]
struct State {
    loaded: Option<Loaded>,
    /// Why the shared entry stays closed until the player acts: asking again would show the same question again.
    closed: Option<String>,
    /// While the player waits for something they pressed: why the entry was closed before, until
    /// the keychain has been asked again.
    reopened: Option<String>,
    /// While the player waits: the old entries they refused are to be read once more.
    read_old_again: bool,
}

/// What came of reading the refused old entries once more.
enum ReadAgain {
    Nothing,
    /// At least one was read, and the shared entry holds it.
    Saved,
    /// The player refused again before any could be read.
    Refused,
}

/// What one save changes.
enum Change<'a> {
    Nothing,
    Set(u64, &'a str),
    Remove(u64),
}

/// Every character's login in one keychain entry. It is read once per run, and again only when
/// another running copy of the app has saved.
pub(crate) struct SharedStore {
    entries: Box<dyn Entries>,
    state: Mutex<State>,
}

fn number_of(entry: &Listed) -> Option<u64> {
    entry.account.strip_prefix(SHARED)?.parse().ok()
}

fn character_of(entry: &Listed) -> Option<u64> {
    entry.account.strip_prefix(PER_CHARACTER)?.parse().ok()
}

fn highest(list: &[Listed]) -> u64 {
    list.iter().filter_map(number_of).max().unwrap_or(0)
}

fn shared(number: u64) -> String {
    format!("{SHARED}{number}")
}

fn per_character(character_id: u64) -> String {
    format!("{PER_CHARACTER}{character_id}")
}

/// Reads the saved text. A damaged text gives no logins, so the player can log in again; one from
/// a newer version is an error, so it is never overwritten.
fn parse(text: &str) -> Result<Logins, EntryError> {
    match serde_json::from_str::<Format>(text) {
        Ok(format) if format.version != FORMAT => Err(EntryError::Refused(format!(
            "the logins were saved by a newer version of the app (format {})",
            format.version
        ))),
        _ => Ok(serde_json::from_str(text).unwrap_or_default()),
    }
}

/// The logins another running app saved, plus those this run took over from old entries the other
/// app has not taken over. Without them such a login would look missing, and be given up.
fn adopt(mut theirs: Logins, ours: &Logins, list: &[Listed]) -> Logins {
    for id in list.iter().filter_map(character_of) {
        if let (Some(changed), Some(text)) = (ours.moved.get(&id), ours.logins.get(&id))
            && !theirs.moved.contains_key(&id)
        {
            theirs.moved.insert(id, changed.clone());
            theirs.logins.insert(id, text.clone());
        }
    }
    theirs
}

impl SharedStore {
    pub(crate) fn new(entries: Box<dyn Entries>) -> Self {
        Self {
            entries,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Memory changes only after a save worked, so it is sound after a panic elsewhere.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The logins, read from the keychain on the first call of this run.
    fn loaded<'a>(&self, state: &'a mut State) -> Result<&'a mut Loaded, EsiError> {
        if let Some(reason) = &state.closed {
            return Err(EsiError::Keychain(reason.clone()));
        }
        if state.loaded.is_none() {
            match self.load(state.reopened.is_some()) {
                Ok(loaded) => {
                    state.loaded = Some(loaded);
                    state.reopened = None;
                }
                Err(error) => {
                    if let EntryError::Refused(reason) = &error {
                        state.closed = Some(reason.clone());
                    }
                    return Err(keychain_error(error));
                }
            }
        }
        let again = std::mem::take(&mut state.read_old_again);
        let loaded = state
            .loaded
            .as_mut()
            .ok_or_else(|| EsiError::Keychain("the logins are not loaded".to_owned()))?;
        if again {
            match self.read_unread(loaded) {
                Ok(ReadAgain::Saved) => state.reopened = None,
                // This press has had its question, so what was closed before is closed again.
                Ok(ReadAgain::Refused) => state.closed = state.reopened.take(),
                Err(EntryError::Refused(reason)) => state.closed = Some(reason),
                Ok(ReadAgain::Nothing) | Err(_) => {}
            }
            if let Some(reason) = &state.closed {
                return Err(EsiError::Keychain(reason.clone()));
            }
        }
        state
            .loaded
            .as_mut()
            .ok_or_else(|| EsiError::Keychain("the logins are not loaded".to_owned()))
    }

    /// Reads the highest shared entry. Gives the list it was found in, its logins and its number.
    fn read_shared(&self) -> Result<(Vec<Listed>, Logins, u64), EntryError> {
        for _ in 0..TRIES {
            let list = self.entries.list()?;
            let number = highest(&list);
            if number == 0 {
                return Ok((list, Logins::default(), 0));
            }
            match self.entries.read(&shared(number)) {
                Ok(text) => return Ok((list, parse(&text)?, number)),
                // Another running app has just replaced it by a higher number.
                Err(EntryError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Err(EntryError::Exists)
    }

    /// `pressed`: the player refused before and has just pressed something, so the old entries are
    /// asked about only up to the first one they refuse.
    fn load(&self, pressed: bool) -> Result<Loaded, EntryError> {
        let (list, mut data, number) = self.read_shared()?;
        let mut unread = BTreeMap::new();
        let mut done = Vec::new();
        let mut refused = None;
        for (entry, id) in list.iter().filter_map(|e| Some((e, character_of(e)?))) {
            if data
                .moved
                .get(&id)
                .is_some_and(|m| m.changed == entry.changed)
            {
                done.push(id);
            } else if let Some(reason) = refused.clone().filter(|_| pressed) {
                unread.insert(id, reason);
            } else if self.take_over(&mut data, &mut unread, id, entry) {
                refused = unread.get(&id).cloned();
            }
        }
        let mut loaded = Loaded {
            data,
            number,
            unread,
        };
        if number != 0 || !loaded.data.logins.is_empty() {
            // Written again at every start, so the entry belongs to this build and the next start
            // does not ask. When it fails, the entries read above are all still there.
            if self.commit(&mut loaded, &Change::Nothing).is_ok() {
                // Taken over in an earlier run: the shared entry held them when this run began.
                for id in done {
                    drop(self.entries.delete(&per_character(id)));
                }
            }
        }
        Ok(loaded)
    }

    /// Reads one entry of an older version into `data`, or notes in `unread` why it could not.
    /// Gives whether the player refused it.
    fn take_over(
        &self,
        data: &mut Logins,
        unread: &mut BTreeMap<u64, String>,
        id: u64,
        entry: &Listed,
    ) -> bool {
        match self.entries.read(&entry.account) {
            Ok(text) => {
                let moved = Moved {
                    changed: entry.changed.clone(),
                    text: Some(text.clone()),
                };
                let before = data.moved.insert(id, moved);
                if before.is_none_or(|before| before.text.as_ref() != Some(&text)) {
                    data.logins.insert(id, text);
                }
                false
            }
            Err(EntryError::NotFound) => false,
            Err(error) => {
                let refused = matches!(error, EntryError::Refused(_));
                unread.insert(id, keychain_error(error).to_string());
                refused
            }
        }
    }

    /// Reads only the old entries that could not be read before, up to the first one the player
    /// refuses again. Nothing is deleted here: the older version must still find them during this run.
    fn read_unread(&self, loaded: &mut Loaded) -> Result<ReadAgain, EntryError> {
        let list = self.entries.list()?;
        let asked = std::mem::take(&mut loaded.unread);
        let mut refused = false;
        for (entry, id) in list.iter().filter_map(|e| Some((e, character_of(e)?))) {
            let Some(reason) = asked.get(&id) else {
                continue;
            };
            // Dealt with since, by a new login in another running app: that login is the newer one.
            let moved = loaded.data.moved.get(&id);
            if moved.is_some_and(|m| m.changed == entry.changed) {
                continue;
            }
            if refused {
                loaded.unread.insert(id, reason.clone());
            } else {
                refused = self.take_over(&mut loaded.data, &mut loaded.unread, id, entry);
            }
        }
        if loaded.unread.len() < asked.len() {
            // When it fails, the old entries are still there for the next start.
            self.commit(loaded, &Change::Nothing)?;
            Ok(ReadAgain::Saved)
        } else if refused {
            Ok(ReadAgain::Refused)
        } else {
            Ok(ReadAgain::Nothing)
        }
    }

    /// Saves the logins with `change` under the next number. `loaded` changes only when it is saved.
    fn commit(&self, loaded: &mut Loaded, change: &Change<'_>) -> Result<(), EntryError> {
        for _ in 0..TRIES {
            let list = self.entries.list()?;
            let top = highest(&list);
            let mut data = if top > loaded.number {
                // Another running app saved since: its logins are the newer ones.
                match self.entries.read(&shared(top)) {
                    Ok(text) => adopt(parse(&text)?, &loaded.data, &list),
                    Err(EntryError::NotFound) => continue,
                    Err(error) => return Err(error),
                }
            } else {
                loaded.data.clone()
            };
            data.version = FORMAT;
            match change {
                Change::Nothing => {}
                Change::Set(id, text) => {
                    data.logins.insert(*id, (*text).to_owned());
                    // The older version's entry, if any, is now the older login.
                    if let Some(entry) = list.iter().find(|e| character_of(e) == Some(*id)) {
                        let text = data.moved.remove(id).and_then(|moved| moved.text);
                        let changed = entry.changed.clone();
                        data.moved.insert(*id, Moved { changed, text });
                    }
                }
                Change::Remove(id) => {
                    data.logins.remove(id);
                    data.moved.remove(id);
                }
            }
            let number = top
                .max(loaded.number)
                .checked_add(1)
                .ok_or_else(|| EntryError::Failed("the entry number is too high".to_owned()))?;
            let text = serde_json::to_string(&data)
                .map_err(|error| EntryError::Failed(error.to_string()))?;
            match self.entries.add(&shared(number), &text) {
                Ok(()) => {}
                // Another running app took the number first.
                Err(EntryError::Exists) => continue,
                Err(error) => return Err(error),
            }
            // Another running app may have saved twice since the list above and deleted this number
            // in between. Its entry then counts and lacks this save, so it is saved again on top.
            if highest(&self.entries.list()?) > number {
                continue;
            }
            loaded.data = data;
            loaded.number = number;
            for old in list.iter().filter_map(number_of).filter(|n| *n < number) {
                // One left behind has a lower number, so it is never read and goes at the next save.
                drop(self.entries.delete(&shared(old)));
            }
            return Ok(());
        }
        Err(EntryError::Exists)
    }

    /// Remembers a refusal, so the same question is not shown again on its own.
    fn close_if_refused(state: &mut State, error: EntryError) -> EsiError {
        if let EntryError::Refused(reason) = &error {
            state.closed = Some(reason.clone());
        }
        keychain_error(error)
    }

    fn save(&self, state: &mut State, change: &Change<'_>) -> Result<(), EsiError> {
        let saved = self.commit(self.loaded(state)?, change);
        saved.map_err(|error| Self::close_if_refused(state, error))?;
        state.reopened = None;
        Ok(())
    }

    /// Takes over what another running app has saved since.
    fn refresh(&self, state: &mut State) -> Result<(), EsiError> {
        let loaded = self.loaded(state)?;
        let mut newer = || {
            if highest(&self.entries.list()?) > loaded.number {
                let (list, theirs, number) = self.read_shared()?;
                loaded.data = adopt(theirs, &loaded.data, &list);
                loaded.number = number;
            }
            Ok(())
        };
        newer().map_err(|error| Self::close_if_refused(state, error))?;
        state.reopened = None;
        Ok(())
    }

    fn find(loaded: &Loaded, character_id: u64) -> Result<Option<RefreshToken>, EsiError> {
        if let Some(reason) = loaded.unread.get(&character_id) {
            return Err(EsiError::Keychain(reason.clone()));
        }
        Ok(loaded
            .data
            .logins
            .get(&character_id)
            .map(|text| RefreshToken::new(text.as_str())))
    }
}

impl SecretStore for SharedStore {
    fn ask_again(&self) {
        let mut state = self.state();
        // A second press during the first keeps the reason the first one found.
        if let Some(reason) = state.closed.take() {
            state.reopened = Some(reason);
        }
        state.read_old_again = state.loaded.as_ref().is_some_and(|l| !l.unread.is_empty());
    }

    fn stop_asking(&self) {
        let mut state = self.state();
        let before = state.reopened.take();
        if state.closed.is_none() {
            state.closed = before;
        }
        state.read_old_again = false;
    }

    fn get(&self, character_id: u64) -> Result<Option<RefreshToken>, EsiError> {
        let mut state = self.state();
        if let Some(token) = Self::find(self.loaded(&mut state)?, character_id)? {
            return Ok(Some(token));
        }
        self.refresh(&mut state)?;
        Self::find(self.loaded(&mut state)?, character_id)
    }

    /// EVE refused the login in memory: another running app may have saved a newer one.
    fn get_other(
        &self,
        character_id: u64,
        refused: &[RefreshToken],
    ) -> Result<Option<RefreshToken>, EsiError> {
        let mut state = self.state();
        self.refresh(&mut state)?;
        let found = Self::find(self.loaded(&mut state)?, character_id)?;
        Ok(found.filter(|token| !refused.contains(token)))
    }

    fn readable(&self, character_id: u64) -> bool {
        let mut state = self.state();
        self.loaded(&mut state).is_ok_and(|loaded| {
            loaded.data.logins.contains_key(&character_id)
                && self.entries.read(&shared(loaded.number)).is_ok()
        })
    }

    fn set(&self, character_id: u64, token: &RefreshToken) -> Result<(), EsiError> {
        let mut state = self.state();
        self.save(&mut state, &Change::Set(character_id, token.as_str()))?;
        self.loaded(&mut state)?.unread.remove(&character_id);
        Ok(())
    }

    fn delete(&self, character_id: u64) -> Result<(), EsiError> {
        let mut state = self.state();
        self.loaded(&mut state)?;
        // The older version's entry goes first: left behind, it would bring the character's login back.
        match self.entries.delete(&per_character(character_id)) {
            Ok(()) | Err(EntryError::NotFound) => {}
            Err(error) => return Err(keychain_error(error)),
        }
        let loaded = self.loaded(&mut state)?;
        loaded.unread.remove(&character_id);
        if loaded.data.logins.contains_key(&character_id) {
            self.save(&mut state, &Change::Remove(character_id))?;
        }
        Ok(())
    }

    /// Adds, reads and removes an entry of this build's own, which never makes macOS ask.
    fn probe(&self) -> Result<(), String> {
        let text = |error: EntryError| keychain_error(error).to_string();
        // One left behind by a crash may belong to another build, so it is not read. Another copy of
        // the app may be checking with the same entry, so one failed delete says nothing yet.
        let mut deleted = self.entries.delete(PROBE);
        let mut added = self.entries.add(PROBE, PROBE);
        if matches!(added, Err(EntryError::Exists)) {
            deleted = self.entries.delete(PROBE);
            added = self.entries.add(PROBE, PROBE);
        }
        match (added, deleted) {
            (Ok(()), _) => {}
            // It is there and cannot be removed: this keychain takes no changes.
            (Err(EntryError::Exists), Err(error)) if !matches!(error, EntryError::NotFound) => {
                return Err(text(error));
            }
            (Err(EntryError::Exists), _) => return Ok(()),
            (Err(error), _) => return Err(text(error)),
        }
        let read = self.entries.read(PROBE);
        drop(self.entries.delete(PROBE));
        if matches!(read, Err(EntryError::NotFound)) {
            return Ok(());
        }
        if read.map_err(text)? == PROBE {
            Ok(())
        } else {
            Err("the keychain returned a different value".to_owned())
        }
    }
}

#[cfg(test)]
mod tests;
