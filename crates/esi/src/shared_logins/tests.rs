use std::path::Path;
use std::sync::Arc;

use tempfile::TempDir;

use super::*;
use crate::secrets::{Keychain, KeychainStore, Secrets, open_store};

const FIVE: [u64; 5] = [90_000_001, 90_000_002, 90_000_003, 90_000_004, 90_000_005];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    text: String,
    changed: u64,
    /// The build whose reads macOS lets through.
    owner: &'static str,
}

#[derive(Default)]
struct Inner {
    items: BTreeMap<String, Item>,
    clock: u64,
    /// Every read of a text, and the reads macOS asked the player about.
    reads: Vec<String>,
    windows: Vec<String>,
    /// Entries for which the player presses Deny.
    denied: Vec<String>,
    /// Reads of these fail without a window, as when the keychain is unavailable.
    broken: Vec<String>,
    /// How many more adds and deletes work before the app "crashes".
    writes_left: Option<usize>,
    /// Another app's save, done just before this app's next add.
    before_add: Option<(String, String)>,
}

/// A keychain as macOS was measured to behave: reading an entry of another build asks the player
/// every time, and nothing else does. A question is counted once here. On a real Mac it is one
/// window when they press Always Allow, and two when they press Allow.
#[derive(Clone, Default)]
struct Mac(Arc<Mutex<Inner>>);

impl Mac {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap()
    }

    fn put(&self, owner: &'static str, account: &str, text: &str) {
        let mut inner = self.inner();
        inner.clock += 1;
        let changed = inner.clock;
        let text = text.to_owned();
        inner.items.insert(
            account.to_owned(),
            Item {
                text,
                changed,
                owner,
            },
        );
    }

    /// Five characters as the older version saved them: `R1` to `R5`.
    fn with_five_old() -> Self {
        let mac = Self::default();
        for (n, id) in FIVE.iter().enumerate() {
            mac.put("old", &per_character(*id), &format!("R{}", n + 1));
        }
        mac
    }

    fn app(&self, build: &'static str) -> App {
        App {
            mac: self.clone(),
            build,
        }
    }

    fn start(&self, build: &'static str) -> SharedStore {
        SharedStore::new(Box::new(self.app(build)))
    }

    /// The older version, with its real store.
    fn start_old(&self, build: &'static str) -> KeychainStore {
        KeychainStore::new(Arc::new(self.app(build)))
    }

    fn accounts(&self) -> Vec<String> {
        self.inner().items.keys().cloned().collect()
    }

    fn windows(&self) -> usize {
        let count = self.inner().windows.len();
        self.inner().windows.clear();
        count
    }
}

struct App {
    mac: Mac,
    build: &'static str,
}

fn write(inner: &mut Inner) -> Result<(), EntryError> {
    match &mut inner.writes_left {
        Some(0) => Err(EntryError::Failed("crashed".to_owned())),
        Some(left) => {
            *left -= 1;
            Ok(())
        }
        None => Ok(()),
    }
}

impl Entries for App {
    fn list(&self) -> Result<Vec<Listed>, EntryError> {
        let inner = self.mac.inner();
        let listed = |(account, item): (&String, &Item)| Listed {
            account: account.clone(),
            changed: item.changed.to_string(),
        };
        Ok(inner.items.iter().map(listed).collect())
    }

    fn read(&self, account: &str) -> Result<String, EntryError> {
        let mut inner = self.mac.inner();
        inner.reads.push(account.to_owned());
        let Some(item) = inner.items.get(account).cloned() else {
            return Err(EntryError::NotFound);
        };
        if inner.broken.iter().any(|a| a == account) {
            return Err(EntryError::Failed("not available".to_owned()));
        }
        if item.owner != self.build {
            inner.windows.push(account.to_owned());
            if inner.denied.iter().any(|a| a == account) {
                return Err(EntryError::Refused("the user said no".to_owned()));
            }
        }
        Ok(item.text)
    }

    fn add(&self, account: &str, text: &str) -> Result<(), EntryError> {
        let other = self.mac.inner().before_add.take();
        if let Some((account, text)) = other {
            self.mac.put(self.build, &account, &text);
        }
        if self.mac.inner().items.contains_key(account) {
            return Err(EntryError::Exists);
        }
        write(&mut self.mac.inner())?;
        self.mac.put(self.build, account, text);
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), EntryError> {
        let mut inner = self.mac.inner();
        if !inner.items.contains_key(account) {
            return Err(EntryError::NotFound);
        }
        write(&mut inner)?;
        inner.items.remove(account);
        Ok(())
    }
}

/// The calls the older version makes, through the library that reads an entry before it saves it.
impl Keychain for App {
    fn set_password(&self, user: &str, password: &str) -> keyring::Result<()> {
        if Entries::read(self, user).is_ok() {
            let owner = self.mac.inner().items[user].owner;
            self.mac.put(owner, user, password);
        } else {
            self.mac.put(self.build, user, password);
        }
        Ok(())
    }

    fn get_password(&self, user: &str) -> keyring::Result<String> {
        Entries::read(self, user).map_err(|error| match error {
            EntryError::NotFound => keyring::Error::NoEntry,
            other @ (EntryError::Exists | EntryError::Refused(_) | EntryError::Failed(_)) => {
                keyring::Error::NoStorageAccess(format!("{other:?}").into())
            }
        })
    }

    fn delete_credential(&self, user: &str) -> keyring::Result<()> {
        match self.mac.inner().items.remove(user) {
            Some(_) => Ok(()),
            None => Err(keyring::Error::NoEntry),
        }
    }
}

fn token(text: &str) -> RefreshToken {
    RefreshToken::new(text)
}

fn five(store: &dyn SecretStore) -> Vec<Option<String>> {
    FIVE.iter()
        .map(|id| store.get(*id).unwrap().map(|t| t.as_str().to_owned()))
        .collect()
}

fn texts(expected: [&str; 5]) -> Vec<Option<String>> {
    expected.iter().map(|t| Some((*t).to_owned())).collect()
}

const R: [&str; 5] = ["R1", "R2", "R3", "R4", "R5"];

fn open(dir: &Path, mac: &Mac, build: &'static str) -> Secrets {
    open_store(dir, Box::new(mac.start(build)))
}

/// One start as the app does it: the probe, then every login read and saved again after its renewal.
fn use_all(store: &dyn SecretStore) {
    store.probe().unwrap();
    for id in FIVE {
        let key = store.get(id).unwrap().unwrap();
        store.set(id, &key).unwrap();
    }
}

#[test]
fn a_new_version_asked_ten_times_with_one_entry_per_character() {
    let mac = Mac::with_five_old();
    use_all(&mac.start_old("new"));
    assert_eq!(mac.windows(), 10);
}

#[test]
fn a_new_version_asks_once_and_the_next_starts_never() {
    let mac = Mac::with_five_old();
    use_all(&mac.start("v1"));
    assert_eq!(mac.windows(), 5, "the first move reads each old entry once");
    use_all(&mac.start("v1"));
    assert_eq!(mac.windows(), 0);

    use_all(&mac.start("v2"));
    assert_eq!(mac.windows(), 1);
    use_all(&mac.start("v2"));
    assert_eq!(mac.windows(), 0);
}

#[test]
fn one_start_reads_the_shared_entry_once() {
    let mac = Mac::with_five_old();
    use_all(&mac.start("v1"));
    use_all(&mac.start("v1"));
    let number = highest(&mac.app("v2").list().unwrap());
    mac.inner().reads.clear();

    use_all(&mac.start("v2"));
    assert_eq!(
        mac.inner().reads,
        vec![PROBE.to_owned(), shared(number)],
        "the probe's own entry, then the logins"
    );
}

#[test]
fn five_characters_have_the_same_logins_before_and_after_the_move() {
    let mac = Mac::with_five_old();
    assert_eq!(five(&mac.start_old("old")), texts(R));

    assert_eq!(five(&mac.start("v1")), texts(R));
    let moved = mac.inner().items["characters-1"].text.clone();
    assert_eq!(
        moved,
        concat!(
            r#"{"version":1,"logins":{"90000001":"R1","90000002":"R2","90000003":"R3","90000004":"R4","90000005":"R5"},"#,
            r#""moved":{"90000001":{"changed":"1","text":"R1"},"90000002":{"changed":"2","text":"R2"},"90000003":{"changed":"3","text":"R3"},"#,
            r#""90000004":{"changed":"4","text":"R4"},"90000005":{"changed":"5","text":"R5"}}}"#
        )
    );
    assert_eq!(
        mac.accounts().len(),
        6,
        "the old entries stay for one start"
    );

    assert_eq!(five(&mac.start("v1")), texts(R));
    assert_eq!(mac.accounts(), vec!["characters-2"]);
}

#[test]
fn a_crash_at_any_write_of_the_first_two_starts_loses_no_login() {
    for writes in 0..12 {
        let mac = Mac::with_five_old();
        mac.inner().writes_left = Some(writes);
        // The app runs on in memory; what counts is what the next start finds.
        assert_eq!(five(&mac.start("v1")), texts(R), "{writes} writes");
        assert_eq!(five(&mac.start("v1")), texts(R), "{writes} writes");
        mac.inner().writes_left = None;
        assert_eq!(five(&mac.start("v1")), texts(R), "{writes} writes");
        assert_eq!(five(&mac.start("v1")), texts(R), "{writes} writes");
        assert_eq!(mac.accounts().len(), 1, "{writes} writes");
    }
}

#[test]
fn a_crash_at_any_write_of_a_save_keeps_the_old_or_the_new_login() {
    for writes in 0..3 {
        let mac = Mac::with_five_old();
        mac.start("v1").get(FIVE[0]).unwrap();
        let store = mac.start("v1");
        store.get(FIVE[0]).unwrap();
        mac.inner().writes_left = Some(writes);
        let saved = store.set(FIVE[0], &token("N1")).is_ok();
        assert_eq!(saved, writes > 0);
        mac.inner().writes_left = None;
        let first = if saved { "N1" } else { "R1" };
        assert_eq!(
            five(&mac.start("v1")),
            texts([first, "R2", "R3", "R4", "R5"])
        );
    }
}

#[test]
fn an_old_entry_left_behind_does_not_replace_a_newer_login() {
    let mac = Mac::with_five_old();
    let store = mac.start("v1");
    store.set(FIVE[0], &token("N1")).unwrap();
    drop(store);
    assert!(mac.accounts().contains(&per_character(FIVE[0])));

    mac.windows();
    assert_eq!(
        five(&mac.start("v1")),
        texts(["N1", "R2", "R3", "R4", "R5"])
    );
    assert_eq!(mac.windows(), 0);
}

#[test]
fn the_older_version_put_back_after_the_first_start_finds_its_logins() {
    let mac = Mac::with_five_old();
    let store = mac.start("v1");
    store.set(FIVE[0], &token("N1")).unwrap();
    drop(store);
    mac.windows();

    let old = mac.start_old("old");
    assert_eq!(five(&old), texts(R));
    assert_eq!(mac.windows(), 0);
    // It renews one login and adds a sixth character; the next update must take both over.
    old.set(FIVE[1], &token("O2")).unwrap();
    old.set(90_000_006, &token("O6")).unwrap();
    drop(old);

    let store = mac.start("v2");
    assert_eq!(five(&store), texts(["N1", "O2", "R3", "R4", "R5"]));
    assert_eq!(store.get(90_000_006).unwrap(), Some(token("O6")));
}

#[test]
fn the_older_version_put_back_after_the_second_start_finds_no_logins() {
    let mac = Mac::with_five_old();
    five(&mac.start("v1"));
    five(&mac.start("v1"));
    assert_eq!(five(&mac.start_old("old")), vec![None; 5]);
    // The shared entry is untouched, so the newer version still has them.
    assert_eq!(five(&mac.start("v2")), texts(R));
}

#[test]
fn a_character_added_by_another_running_app_during_the_move_is_kept() {
    let mac = Mac::with_five_old();
    mac.inner().before_add = Some((
        shared(1),
        r#"{"version":1,"logins":{"90000006":"R6"},"moved":{}}"#.to_owned(),
    ));
    let store = mac.start("v1");
    assert_eq!(five(&store), texts(R));
    assert_eq!(store.get(90_000_006).unwrap(), Some(token("R6")));
    drop(store);

    let store = mac.start("v1");
    assert_eq!(five(&store), texts(R));
    assert_eq!(store.get(90_000_006).unwrap(), Some(token("R6")));
}

#[test]
fn two_running_apps_keep_each_others_saves() {
    let mac = Mac::with_five_old();
    let one = mac.start("v1");
    let two = mac.start("v1");
    five(&one);
    five(&two);
    one.set(90_000_006, &token("R6")).unwrap();
    two.set(FIVE[1], &token("N2")).unwrap();
    // The first app only knows R2, which EVE has refused: it finds the other app's login.
    assert_eq!(
        one.get_other(FIVE[1], &[token("R2")]).unwrap(),
        Some(token("N2"))
    );
    assert_eq!(one.get_other(FIVE[2], &[token("R3")]).unwrap(), None);
    drop((one, two));

    let store = mac.start("v1");
    assert_eq!(five(&store), texts(["R1", "N2", "R3", "R4", "R5"]));
    assert_eq!(store.get(90_000_006).unwrap(), Some(token("R6")));
}

#[test]
fn a_denied_old_entry_is_reported_kept_and_asked_again_at_the_next_start() {
    let mac = Mac::with_five_old();
    mac.inner().denied = vec![per_character(FIVE[2])];
    let store = mac.start("v1");
    assert!(matches!(store.get(FIVE[2]), Err(EsiError::Keychain(_))));
    assert!(matches!(store.get(FIVE[2]), Err(EsiError::Keychain(_))));
    assert_eq!(store.get(FIVE[3]).unwrap(), Some(token("R4")));
    assert_eq!(mac.windows(), 5, "no second question in one run");
    drop(store);

    mac.inner().denied.clear();
    assert_eq!(five(&mac.start("v1")), texts(R));
    assert_eq!(mac.windows(), 1);
}

#[test]
fn a_new_login_replaces_a_denied_old_entry() {
    let mac = Mac::with_five_old();
    mac.inner().denied = vec![per_character(FIVE[2])];
    let store = mac.start("v1");
    store.set(FIVE[2], &token("N3")).unwrap();
    assert_eq!(store.get(FIVE[2]).unwrap(), Some(token("N3")));
    drop(store);
    mac.inner().denied.clear();
    assert_eq!(
        five(&mac.start("v1")),
        texts(["R1", "R2", "N3", "R4", "R5"])
    );
}

#[test]
fn a_denied_shared_entry_is_asked_once_a_run_and_never_overwritten() {
    let mac = Mac::with_five_old();
    five(&mac.start("v1"));
    five(&mac.start("v1"));
    mac.windows();
    let before = mac.inner().items.clone();
    mac.inner().denied = vec![shared(2)];

    let store = mac.start("v2");
    for id in FIVE {
        assert!(matches!(store.get(id), Err(EsiError::Keychain(_))));
    }
    assert!(store.set(FIVE[0], &token("N1")).is_err());
    assert!(store.delete(FIVE[0]).is_err());
    assert_eq!(mac.windows(), 1);
    assert_eq!(mac.inner().items, before);
    drop(store);

    mac.inner().denied.clear();
    assert_eq!(five(&mac.start("v2")), texts(R));
}

#[test]
fn a_keychain_that_is_away_for_a_moment_is_read_again() {
    let mac = Mac::with_five_old();
    five(&mac.start("v1"));
    mac.inner().broken = vec![shared(1)];
    let store = mac.start("v1");
    assert!(matches!(store.get(FIVE[0]), Err(EsiError::Keychain(_))));
    mac.inner().broken.clear();
    assert_eq!(five(&store), texts(R));
}

#[test]
fn a_removed_character_stays_removed() {
    let mac = Mac::with_five_old();
    let store = mac.start("v1");
    store.delete(FIVE[0]).unwrap();
    assert_eq!(store.get(FIVE[0]).unwrap(), None);
    assert!(!mac.accounts().contains(&per_character(FIVE[0])));
    drop(store);
    for _ in 0..2 {
        let store = mac.start("v1");
        assert_eq!(store.get(FIVE[0]).unwrap(), None);
        assert_eq!(store.get(FIVE[4]).unwrap(), Some(token("R5")));
    }
}

#[test]
fn logins_saved_by_a_newer_version_are_left_alone() {
    let mac = Mac::default();
    mac.put("v3", &shared(4), r#"{"version":2,"other":[]}"#);
    let before = mac.inner().items.clone();
    let store = mac.start("v1");
    let error = store.get(FIVE[0]).unwrap_err().to_string();
    assert_eq!(
        error,
        "the system keychain failed: the logins were saved by a newer version of the app (format 2)"
    );
    assert!(store.set(FIVE[0], &token("N1")).is_err());
    assert_eq!(mac.inner().items, before);
}

#[test]
fn a_damaged_shared_entry_lets_the_player_log_in_again() {
    let mac = Mac::default();
    mac.put("v1", &shared(4), "not json");
    let store = mac.start("v1");
    assert_eq!(store.get(FIVE[0]).unwrap(), None);
    store.set(FIVE[0], &token("N1")).unwrap();
    drop(store);
    assert_eq!(mac.start("v1").get(FIVE[0]).unwrap(), Some(token("N1")));
}

#[test]
fn a_first_start_without_logins_writes_nothing() {
    let mac = Mac::default();
    assert_eq!(mac.start("v1").get(FIVE[0]).unwrap(), None);
    assert_eq!(mac.accounts(), Vec::<String>::new());
}

#[test]
fn a_probe_entry_of_another_version_does_not_open_a_window() {
    let mac = Mac::default();
    mac.put("old", PROBE, "probe");
    assert_eq!(mac.start("v1").probe(), Ok(()));
    assert_eq!(mac.windows(), 0);
    assert_eq!(mac.accounts(), Vec::<String>::new());
}

#[test]
fn without_a_keychain_logins_go_to_the_plain_file_and_come_back_from_it() {
    let dir = TempDir::new().unwrap();
    let mac = Mac::default();
    mac.inner().writes_left = Some(0);
    let secrets = open(dir.path(), &mac, "v1");
    assert_eq!(
        secrets.fallback.as_deref(),
        Some("the system keychain failed: crashed")
    );
    secrets.store.set(FIVE[0], &token("F1")).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tokens.json")).unwrap(),
        r#"{"version":1,"tokens":{"90000001":"F1"}}"#
    );
    assert_eq!(secrets.store.get(FIVE[0]).unwrap(), Some(token("F1")));
    drop(secrets);

    // The keychain is back: the file is still read first and the next save moves the login.
    mac.inner().writes_left = None;
    let secrets = open(dir.path(), &mac, "v1");
    assert_eq!(secrets.fallback, None);
    assert_eq!(secrets.store.get(FIVE[0]).unwrap(), Some(token("F1")));
    secrets.store.set(FIVE[0], &token("F2")).unwrap();
    assert!(!dir.path().join("tokens.json").exists());
    assert_eq!(secrets.store.get(FIVE[0]).unwrap(), Some(token("F2")));
}

/// EVE as the login sees it: it refuses `R1`, and every other request has no connection.
struct RefusesR1;

impl crate::http::Http for RefusesR1 {
    fn send(
        &self,
        request: &crate::http::HttpRequest,
    ) -> Result<crate::http::HttpResponse, EsiError> {
        let body = String::from_utf8_lossy(request.body.as_deref().unwrap_or_default());
        if body.contains("refresh_token=R1") {
            return Ok(crate::http::HttpResponse {
                status: 400,
                headers: Vec::new(),
                body: br#"{"error":"invalid_grant"}"#.to_vec(),
            });
        }
        Err(EsiError::Network("offline".to_owned()))
    }
}

#[test]
fn a_login_renewed_by_another_running_app_is_found_and_not_deleted() {
    let dir = TempDir::new().unwrap();
    let list = r#"{"version":1,"characters":[{"id":90000001,"name":"Main","scopes":[],"added_at":1,"login":"ok"}]}"#;
    std::fs::write(dir.path().join("characters.json"), list).unwrap();
    let mac = Mac::with_five_old();
    let secrets = open(dir.path(), &mac, "v1");
    five(&*secrets.store);
    let mut auth =
        crate::auth::Auth::open(dir.path(), Box::new(RefusesR1), secrets, "client").unwrap();
    mac.start("v1").set(FIVE[0], &token("N1")).unwrap();

    // R1 is refused, N1 is found and tried: the answer is about the connection, not the login.
    let error = auth.access_token(FIVE[0], 1_800_000_000).unwrap_err();
    assert!(matches!(error, EsiError::Network(_)), "{error}");
    drop(auth);
    assert_eq!(
        five(&mac.start("v1")),
        texts(["N1", "R2", "R3", "R4", "R5"])
    );
}

#[test]
fn a_character_logged_in_by_another_running_app_is_found() {
    let mac = Mac::default();
    let store = mac.start("v1");
    assert_eq!(store.get(FIVE[0]).unwrap(), None);
    mac.start("v1").set(FIVE[0], &token("N1")).unwrap();
    assert_eq!(store.get(FIVE[0]).unwrap(), Some(token("N1")));
}

#[test]
fn a_refusal_during_a_save_is_asked_once_a_run() {
    let mac = Mac::with_five_old();
    let one = mac.start("v1");
    five(&one);
    five(&mac.start("v2"));
    mac.windows();
    mac.inner().denied = vec![shared(2)];
    assert!(one.set(FIVE[0], &token("N1")).is_err());
    assert!(one.set(FIVE[0], &token("N1")).is_err());
    assert_eq!(mac.windows(), 1);
}

#[test]
fn an_old_entry_touched_without_a_new_login_does_not_replace_a_newer_login() {
    let mac = Mac::with_five_old();
    let store = mac.start("v1");
    store.set(FIVE[0], &token("N1")).unwrap();
    drop(store);
    // As when the player's "Always Allow" is noted on the entry: a new time, the same login.
    mac.put("old", &per_character(FIVE[0]), "R1");
    assert_eq!(
        five(&mac.start("v1")),
        texts(["N1", "R2", "R3", "R4", "R5"])
    );
}

#[test]
fn a_renewed_login_goes_to_the_file_when_the_keychain_went_away_after_it_was_read() {
    let dir = TempDir::new().unwrap();
    let mac = Mac::with_five_old();
    five(&mac.start("v1"));
    mac.inner().writes_left = Some(0);
    let secrets = open(dir.path(), &mac, "v1");
    assert!(secrets.fallback.is_some());
    assert_eq!(secrets.store.get(FIVE[0]).unwrap(), Some(token("R1")));

    // It can still be read: the login stays in the keychain, out of the plain file.
    assert!(secrets.store.set(FIVE[0], &token("N1")).is_err());
    assert!(!dir.path().join("tokens.json").exists());

    mac.inner().broken = vec![shared(1)];
    secrets.store.set(FIVE[0], &token("N1")).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tokens.json")).unwrap(),
        r#"{"version":1,"tokens":{"90000001":"N1"}}"#
    );
}

#[test]
fn after_a_deny_each_press_asks_once_and_allow_brings_every_login_back() {
    let dir = TempDir::new().unwrap();
    let mac = Mac::with_five_old();
    five(&mac.start("v1"));
    five(&mac.start("v1"));
    mac.windows();
    mac.inner().denied = vec![shared(2)];
    // Through the store the app uses, which must pass the press on.
    let store = open(dir.path(), &mac, "v2").store;
    let all_closed = || {
        FIVE.iter()
            .all(|id| matches!(store.get(*id), Err(EsiError::Keychain(_))))
    };
    assert!(all_closed() && all_closed());
    assert_eq!(mac.windows(), 1);

    store.ask_again();
    assert!(all_closed() && all_closed());
    assert_eq!(mac.windows(), 1, "denied again");

    store.ask_again();
    mac.inner().denied.clear();
    store.set(90_000_006, &token("R6")).unwrap();
    assert_eq!(five(&*store), texts(R));
    assert_eq!(store.get(90_000_006).unwrap(), Some(token("R6")));
    assert_eq!(mac.windows(), 1);
}

#[test]
fn a_press_that_never_needed_the_logins_opens_no_window_later() {
    let mac = Mac::with_five_old();
    five(&mac.start("v1"));
    mac.windows();
    mac.inner().denied = vec![shared(1)];
    let store = mac.start("v2");
    assert!(
        store
            .get(FIVE[0])
            .is_err_and(|e| matches!(e, EsiError::Keychain(_)))
    );
    assert_eq!(mac.windows(), 1);

    store.ask_again();
    store.stop_asking();
    assert!(
        store
            .get(FIVE[0])
            .is_err_and(|e| matches!(e, EsiError::Keychain(_)))
    );
    assert!(
        store
            .set(FIVE[0], &token("N1"))
            .is_err_and(|e| matches!(e, EsiError::Keychain(_)))
    );
    assert_eq!(mac.windows(), 0);

    // Allowed during the press: it stays open afterwards.
    mac.inner().denied.clear();
    store.ask_again();
    assert_eq!(five(&store), texts(R));
    store.stop_asking();
    assert_eq!(five(&store), texts(R));
    store.set(FIVE[0], &token("N1")).unwrap();
    assert_eq!(mac.windows(), 1);
}

#[test]
fn a_press_reads_only_the_denied_old_entry_again_and_deletes_none() {
    let mac = Mac::with_five_old();
    mac.inner().denied = vec![per_character(FIVE[2])];
    let store = mac.start("v1");
    assert!(matches!(store.get(FIVE[2]), Err(EsiError::Keychain(_))));
    store.set(FIVE[0], &token("N1")).unwrap();
    mac.windows();

    store.ask_again();
    store.stop_asking();
    assert!(matches!(store.get(FIVE[2]), Err(EsiError::Keychain(_))));
    assert_eq!(mac.windows(), 0, "the press did not need the logins");

    mac.inner().denied.clear();
    store.ask_again();
    assert_eq!(five(&store), texts(["N1", "R2", "R3", "R4", "R5"]));
    store.stop_asking();
    assert_eq!(mac.windows(), 1);
    assert_eq!(five(&mac.start_old("old")), texts(R), "the older version's");
    drop(store);

    let store = mac.start("v1");
    assert_eq!(five(&store), texts(["N1", "R2", "R3", "R4", "R5"]));
    assert_eq!(mac.accounts().len(), 1);
}

#[test]
fn a_press_does_not_put_a_denied_old_login_over_one_another_app_renewed() {
    let mac = Mac::with_five_old();
    mac.inner().denied = vec![per_character(FIVE[2])];
    let one = mac.start("v1");
    let two = mac.start("v1");
    assert!(matches!(one.get(FIVE[2]), Err(EsiError::Keychain(_))));
    two.set(FIVE[2], &token("N3")).unwrap();
    // The first app takes the other's save over with its own.
    one.set(FIVE[0], &token("N1")).unwrap();
    mac.inner().denied.clear();
    mac.windows();

    one.ask_again();
    let expected = texts(["N1", "R2", "N3", "R4", "R5"]);
    assert_eq!(five(&one), expected);
    assert_eq!(mac.windows(), 0, "the old entry is not needed any more");
    drop((one, two));
    assert_eq!(five(&mac.start("v1")), expected);
}

#[test]
fn a_shared_entry_denied_while_an_old_one_is_read_again_is_asked_once() {
    let mac = Mac::with_five_old();
    mac.inner().denied = vec![per_character(FIVE[2])];
    let store = mac.start("v1");
    assert!(matches!(store.get(FIVE[2]), Err(EsiError::Keychain(_))));
    // Another build saves meanwhile, so its entry is the newest and not this build's.
    mac.start("v2").set(FIVE[0], &token("N1")).unwrap();
    let newest = shared(highest(&mac.app("v1").list().unwrap()));
    mac.inner().denied = vec![newest];
    mac.windows();

    store.ask_again();
    for id in FIVE {
        assert!(matches!(store.get(id), Err(EsiError::Keychain(_))));
    }
    assert!(matches!(
        store.set(FIVE[0], &token("X")),
        Err(EsiError::Keychain(_))
    ));
    store.stop_asking();
    assert_eq!(mac.windows(), 2, "the old entry, then the shared one");
}

#[test]
fn a_save_whose_number_another_app_has_already_passed_is_saved_again() {
    let mac = Mac::with_five_old();
    let one = mac.start("v1");
    five(&one);
    // Between the first app's list and its add, another app saved 2 and 3 and deleted 1 and 2.
    let ours = mac.inner().items["characters-1"].text.clone();
    let theirs = ours.replace(r#""90000002":"R2""#, r#""90000002":"N2""#);
    assert_ne!(ours, theirs);
    mac.inner().before_add = Some((shared(3), theirs));
    one.set(FIVE[0], &token("N1")).unwrap();

    assert_eq!(one.get(FIVE[0]).unwrap(), Some(token("N1")));
    assert_eq!(one.get(FIVE[1]).unwrap(), Some(token("N2")));
    let numbers: Vec<_> = (mac.accounts().into_iter())
        .filter(|account| account.starts_with(SHARED))
        .collect();
    assert_eq!(numbers, vec![shared(4)]);
    drop(one);
    let next = mac.start("v1");
    assert_eq!(next.get(FIVE[0]).unwrap(), Some(token("N1")));
    assert_eq!(next.get(FIVE[1]).unwrap(), Some(token("N2")));
}

#[test]
fn a_press_with_three_denied_old_entries_stops_at_the_first_deny() {
    let mac = Mac::with_five_old();
    mac.inner().denied = FIVE[..3].iter().map(|id| per_character(*id)).collect();
    let store = mac.start("v1");
    assert_eq!(store.get(FIVE[4]).unwrap(), Some(token("R5")));
    assert_eq!(mac.windows(), 5);

    store.ask_again();
    assert_eq!(store.get(FIVE[4]).unwrap(), Some(token("R5")));
    for id in &FIVE[..3] {
        assert!(matches!(store.get(*id), Err(EsiError::Keychain(_))));
    }
    store.stop_asking();
    assert_eq!(mac.windows(), 1);

    mac.inner().denied.clear();
    store.ask_again();
    assert_eq!(five(&store), texts(R));
    store.stop_asking();
    assert_eq!(mac.windows(), 3, "allowed: each once");
}

/// A store with an old entry and then another build's newer shared entry refused.
fn both_refused(mac: &Mac) -> SharedStore {
    mac.inner().denied = vec![per_character(FIVE[2])];
    let store = mac.start("v1");
    assert!(matches!(store.get(FIVE[2]), Err(EsiError::Keychain(_))));
    mac.start("v2").set(FIVE[0], &token("N1")).unwrap();
    let newest = shared(highest(&mac.app("v1").list().unwrap()));
    mac.inner().denied.push(newest);
    assert!(matches!(
        store.set(FIVE[1], &token("X")),
        Err(EsiError::Keychain(_))
    ));
    assert!(matches!(store.get(FIVE[1]), Err(EsiError::Keychain(_))));
    mac.windows();
    store
}

#[test]
fn allow_during_a_press_keeps_the_logins_open_after_it() {
    let mac = Mac::with_five_old();
    let store = both_refused(&mac);
    mac.inner().denied.clear();
    store.ask_again();
    assert_eq!(store.get(FIVE[1]).unwrap(), Some(token("R2")));
    store.stop_asking();
    assert_eq!(five(&store), texts(["N1", "R2", "R3", "R4", "R5"]));
}

#[test]
fn a_deny_of_the_old_entry_ends_the_question_for_that_press() {
    let mac = Mac::with_five_old();
    let store = both_refused(&mac);
    store.ask_again();
    assert!(matches!(store.get(FIVE[1]), Err(EsiError::Keychain(_))));
    assert!(matches!(
        store.set(FIVE[1], &token("X")),
        Err(EsiError::Keychain(_))
    ));
    assert_eq!(mac.windows(), 1);
    store.stop_asking();
    assert!(matches!(store.get(FIVE[1]), Err(EsiError::Keychain(_))));
    assert_eq!(mac.windows(), 0);
}

#[test]
fn a_second_press_during_the_first_does_not_leave_the_question_open() {
    let dir = TempDir::new().unwrap();
    let mac = Mac::with_five_old();
    five(&mac.start("v1"));
    mac.inner().denied = vec![shared(1)];
    // Through the store the app uses, which must pass the end of the press on.
    let store = open(dir.path(), &mac, "v2").store;
    assert!(matches!(store.get(FIVE[0]), Err(EsiError::Keychain(_))));
    mac.windows();

    store.ask_again();
    store.ask_again();
    store.stop_asking();
    assert!(matches!(store.get(FIVE[0]), Err(EsiError::Keychain(_))));
    assert_eq!(mac.windows(), 0);
}

#[test]
fn reading_a_missing_character_does_not_read_the_shared_entry_again() {
    let mac = Mac::with_five_old();
    five(&mac.start("v1"));
    five(&mac.start("v1"));
    mac.windows();
    let store = mac.start("v2");
    assert_eq!(store.get(FIVE[0]).unwrap(), Some(token("R1")));
    assert_eq!(mac.windows(), 1, "the shared entry is read once");
    mac.inner().reads.clear();
    assert_eq!(store.get(90_000_006).unwrap(), None);
    assert!(
        mac.inner().reads.is_empty(),
        "a refresh without a newer entry reads nothing: {:?}",
        mac.inner().reads
    );
}

struct ProbeRacer;

impl Entries for ProbeRacer {
    fn list(&self) -> Result<Vec<Listed>, EntryError> {
        Ok(Vec::new())
    }

    fn read(&self, _account: &str) -> Result<String, EntryError> {
        Ok(PROBE.to_owned())
    }

    fn add(&self, _account: &str, _text: &str) -> Result<(), EntryError> {
        Err(EntryError::Exists)
    }

    fn delete(&self, _account: &str) -> Result<(), EntryError> {
        Err(EntryError::NotFound)
    }
}

#[test]
fn a_probe_entry_that_is_already_gone_is_not_a_missing_keychain() {
    let store = SharedStore::new(Box::new(ProbeRacer));
    assert_eq!(store.probe(), Ok(()));
}

#[test]
fn a_check_entry_that_cannot_be_deleted_is_no_missing_keychain() {
    let mac = Mac::default();
    // The add works, the delete does not: another copy has just put its own there.
    mac.inner().writes_left = Some(1);
    assert_eq!(mac.start("v1").probe(), Ok(()));
    mac.inner().writes_left = None;
    assert_eq!(mac.start("v1").probe(), Ok(()));
}

#[test]
fn a_keychain_that_takes_no_changes_is_reported_also_with_a_check_entry_left_behind() {
    let mac = Mac::default();
    mac.put("v1", PROBE, PROBE);
    mac.inner().writes_left = Some(0);
    let reason = "the system keychain failed: crashed".to_owned();
    assert_eq!(mac.start("v1").probe(), Err(reason));
    assert_eq!(mac.windows(), 0);
}

#[test]
fn a_press_after_a_denied_start_stops_at_the_first_denied_old_entry() {
    let mac = Mac::with_five_old();
    mac.inner().denied = FIVE[..3].iter().map(|id| per_character(*id)).collect();
    assert_eq!(mac.start("v1").get(FIVE[4]).unwrap(), Some(token("R5")));
    mac.inner().denied.push(shared(1));
    let store = mac.start("v2");
    assert!(matches!(store.get(FIVE[4]), Err(EsiError::Keychain(_))));
    mac.windows();

    mac.inner().denied.pop();
    store.ask_again();
    assert_eq!(store.get(FIVE[4]).unwrap(), Some(token("R5")));
    for id in &FIVE[..3] {
        assert!(matches!(store.get(*id), Err(EsiError::Keychain(_))));
    }
    store.stop_asking();
    assert_eq!(
        mac.windows(),
        2,
        "the shared entry allowed, one old one denied"
    );
}
