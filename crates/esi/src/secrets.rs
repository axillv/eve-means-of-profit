//! Where the long-lived login keys are kept: the system keychain, or a plain file when there is no keychain.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
#[cfg(any(not(target_os = "macos"), test))]
use std::sync::Arc;

#[cfg(not(target_os = "macos"))]
use keyring::Entry;
use serde::{Deserialize, Serialize};

use crate::error::EsiError;
use crate::token::RefreshToken;

pub(crate) const SERVICE: &str = "eve-means-of-profit";
#[cfg(any(not(target_os = "macos"), test))]
const PROBE_USER: &str = "probe";
const FILE_NAME: &str = "tokens.json";

pub trait SecretStore: Send {
    fn get(&self, character_id: u64) -> Result<Option<RefreshToken>, EsiError>;
    fn set(&self, character_id: u64, token: &RefreshToken) -> Result<(), EsiError>;
    fn delete(&self, character_id: u64) -> Result<(), EsiError>;

    /// The first saved copy not in `refused`.
    fn get_other(
        &self,
        character_id: u64,
        refused: &[RefreshToken],
    ) -> Result<Option<RefreshToken>, EsiError> {
        match self.get(character_id)? {
            Some(token) if refused.contains(&token) => Ok(None),
            other => Ok(other),
        }
    }

    /// The player asked for something that needs the logins: until [`SecretStore::stop_asking`],
    /// a store the player had refused may ask once more. Without this call it stays quiet, so
    /// nothing automatic repeats the question.
    fn ask_again(&self) {}

    /// What the player asked for is done. If it never needed the store, the store is quiet again.
    fn stop_asking(&self) {}

    /// Whether the store itself, not a copy in memory, can give the character's login right now.
    fn readable(&self, character_id: u64) -> bool {
        matches!(self.get(character_id), Ok(Some(_)))
    }

    /// Checks that the store can write, read back and remove a probe entry.
    fn probe(&self) -> Result<(), String> {
        const PROBE_ID: u64 = u64::MAX;
        let token = RefreshToken::new("probe");
        self.set(PROBE_ID, &token)
            .map_err(|error| error.to_string())?;
        let read = self.get(PROBE_ID).map_err(|error| error.to_string());
        let deleted = self.delete(PROBE_ID).map_err(|error| error.to_string());
        deleted?;
        if read? == Some(token) {
            Ok(())
        } else {
            Err("the keychain returned a different value".to_owned())
        }
    }
}

/// The store the login uses. `fallback` is set when the keychain is missing; the reason is the text the keychain gave.
pub struct Secrets {
    pub store: Box<dyn SecretStore>,
    pub fallback: Option<String>,
}

/// Probes the keychain once. The same store keeps both places: the plain file is used only while the keychain is away.
/// macOS keeps all logins in one entry, because it asks the player about each entry; Windows and Linux keep one per character.
pub fn open_secrets(dir: &Path) -> Secrets {
    #[cfg(target_os = "macos")]
    let keychain =
        crate::shared_logins::SharedStore::new(Box::new(crate::mac_keychain::MacKeychain));
    #[cfg(not(target_os = "macos"))]
    let keychain = KeychainStore::new(Arc::new(Platform));
    open_store(dir, Box::new(keychain))
}

pub(crate) fn open_store(dir: &Path, keychain: Box<dyn SecretStore>) -> Secrets {
    let fallback = keychain.probe().err();
    Secrets {
        store: Box::new(KeychainFirst {
            keychain,
            file: Box::new(FileStore::new(dir)),
            keychain_worked: fallback.is_none(),
        }),
        fallback,
    }
}

/// The one seam to the keychain, so the store can be tested without a platform keychain.
#[cfg(any(not(target_os = "macos"), test))]
pub(crate) trait Keychain: Send + Sync {
    fn set_password(&self, user: &str, password: &str) -> keyring::Result<()>;
    fn get_password(&self, user: &str) -> keyring::Result<String>;
    fn delete_credential(&self, user: &str) -> keyring::Result<()>;
}

/// The real system keychain. It is the only code that opens a `keyring::Entry`.
#[cfg(not(target_os = "macos"))]
struct Platform;

#[cfg(not(target_os = "macos"))]
impl Keychain for Platform {
    fn set_password(&self, user: &str, password: &str) -> keyring::Result<()> {
        Entry::new(SERVICE, user)?.set_password(password)
    }

    fn get_password(&self, user: &str) -> keyring::Result<String> {
        Entry::new(SERVICE, user)?.get_password()
    }

    fn delete_credential(&self, user: &str) -> keyring::Result<()> {
        Entry::new(SERVICE, user)?.delete_credential()
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn probe(keychain: &dyn Keychain) -> Result<(), String> {
    keychain
        .set_password(PROBE_USER, "probe")
        .map_err(|error| error.to_string())?;
    let read = keychain
        .get_password(PROBE_USER)
        .map_err(|error| error.to_string());
    // The probe entry is removed whether or not it could be read back.
    keychain
        .delete_credential(PROBE_USER)
        .map_err(|error| error.to_string())?;
    if read? == "probe" {
        Ok(())
    } else {
        Err("the keychain returned a different value".to_owned())
    }
}

/// The text the owner sees once per session when the keychain is missing.
pub fn fallback_warning(dir: impl AsRef<Path>, reason: &str) -> String {
    format!(
        "No system keychain found ({reason}). Logins are kept in a plain file: {}. Anyone who can read this file can read these characters' data.",
        dir.as_ref().join(FILE_NAME).display()
    )
}

/// The system keychain, one entry per character: Windows and Linux.
#[cfg(any(not(target_os = "macos"), test))]
pub struct KeychainStore {
    keychain: Arc<dyn Keychain>,
}

#[cfg(any(not(target_os = "macos"), test))]
impl KeychainStore {
    pub(crate) fn new(keychain: Arc<dyn Keychain>) -> Self {
        Self { keychain }
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn user(character_id: u64) -> String {
    format!("character-{character_id}")
}

#[cfg(any(not(target_os = "macos"), test))]
fn keychain_error(error: &keyring::Error) -> EsiError {
    if matches!(error, keyring::Error::NoDefaultStore) {
        EsiError::NoKeychain
    } else {
        EsiError::Keychain(error.to_string())
    }
}

#[cfg(any(not(target_os = "macos"), test))]
impl SecretStore for KeychainStore {
    fn get(&self, character_id: u64) -> Result<Option<RefreshToken>, EsiError> {
        match self.keychain.get_password(&user(character_id)) {
            Ok(text) => Ok(Some(RefreshToken::new(text))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(keychain_error(&error)),
        }
    }

    fn set(&self, character_id: u64, token: &RefreshToken) -> Result<(), EsiError> {
        self.keychain
            .set_password(&user(character_id), token.as_str())
            .map_err(|error| keychain_error(&error))
    }

    fn delete(&self, character_id: u64) -> Result<(), EsiError> {
        match self.keychain.delete_credential(&user(character_id)) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(keychain_error(&error)),
        }
    }

    fn probe(&self) -> Result<(), String> {
        probe(self.keychain.as_ref())
    }
}

/// Reads the newer plain file first, then the keychain. The file is written only while the keychain is away.
pub struct KeychainFirst {
    pub keychain: Box<dyn SecretStore>,
    pub file: Box<dyn SecretStore>,
    pub keychain_worked: bool,
}

impl SecretStore for KeychainFirst {
    fn ask_again(&self) {
        self.keychain.ask_again();
    }

    fn stop_asking(&self) {
        self.keychain.stop_asking();
    }

    fn get(&self, character_id: u64) -> Result<Option<RefreshToken>, EsiError> {
        match self.file.get(character_id) {
            Ok(Some(token)) => Ok(Some(token)),
            Ok(None) => self.keychain.get(character_id),
            Err(file_error) => match self.keychain.get(character_id) {
                Ok(Some(token)) => Ok(Some(token)),
                Ok(None) | Err(_) => Err(file_error),
            },
        }
    }

    fn get_other(
        &self,
        character_id: u64,
        refused: &[RefreshToken],
    ) -> Result<Option<RefreshToken>, EsiError> {
        let mut file_error = None;
        let mut file_refused = false;
        match self.file.get(character_id) {
            Ok(Some(token)) if !refused.contains(&token) => return Ok(Some(token)),
            Ok(Some(_)) => file_refused = true,
            Ok(None) => {}
            Err(error) => file_error = Some(error),
        }
        match self.keychain.get_other(character_id, refused) {
            Ok(Some(token)) => Ok(Some(token)),
            Ok(None) => match file_error {
                Some(error) => Err(error),
                None => Ok(None),
            },
            Err(error) => {
                // While the keychain is away the file holds the newest copy, so its refusal settles
                // it. Otherwise the keychain may still hold a copy EVE has not refused.
                if file_refused && !self.keychain_worked {
                    Ok(None)
                } else {
                    Err(file_error.unwrap_or(error))
                }
            }
        }
    }

    fn set(&self, character_id: u64, token: &RefreshToken) -> Result<(), EsiError> {
        if self.keychain_worked {
            self.keychain.set(character_id, token)?;
            drop(self.file.delete(character_id));
            return Ok(());
        }
        match self.keychain.probe() {
            Ok(()) => {
                self.keychain.set(character_id, token)?;
                drop(self.file.delete(character_id));
                Ok(())
            }
            Err(reason) => {
                let file_has_copy = matches!(self.file.get(character_id), Ok(Some(_)));
                // A readable keychain login is never moved into the plain file.
                if !file_has_copy && self.keychain.readable(character_id) {
                    return Err(EsiError::Keychain(reason));
                }
                self.file.set(character_id, token)
            }
        }
    }

    fn delete(&self, character_id: u64) -> Result<(), EsiError> {
        if self.keychain_worked {
            self.keychain.delete(character_id)?;
            // A damaged plain file must not stop the removal of a character the keychain already forgot.
            drop(self.file.delete(character_id));
            Ok(())
        } else {
            let result = self.file.delete(character_id);
            drop(self.keychain.delete(character_id));
            result
        }
    }
}

#[derive(Serialize, Deserialize)]
struct TokenFile {
    version: u32,
    tokens: BTreeMap<String, String>,
}

/// `<dir>/tokens.json`, the plain-file fallback. The file is removed when it holds no token.
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    pub fn new(dir: &Path) -> Self {
        Self {
            path: dir.join(FILE_NAME),
        }
    }

    fn load(&self) -> Result<BTreeMap<String, String>, EsiError> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => return Err(EsiError::bad_file(&self.path, error.to_string())),
        };
        let file: TokenFile = serde_json::from_slice(&bytes)
            .map_err(|error| EsiError::bad_file(&self.path, error.to_string()))?;
        if file.version != 1 {
            return Err(EsiError::bad_file(
                &self.path,
                format!("unknown version {}", file.version),
            ));
        }
        Ok(file.tokens)
    }

    fn save(&self, tokens: BTreeMap<String, String>) -> Result<(), EsiError> {
        if tokens.is_empty() {
            return match fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(source) => Err(EsiError::Io {
                    path: self.path.clone(),
                    source,
                }),
            };
        }
        let bytes = serde_json::to_vec(&TokenFile { version: 1, tokens })
            .map_err(|error| EsiError::bad_file(&self.path, error.to_string()))?;
        write_atomic(&self.path, &bytes, true)
    }
}

impl SecretStore for FileStore {
    fn get(&self, character_id: u64) -> Result<Option<RefreshToken>, EsiError> {
        Ok(self
            .load()?
            .get(&character_id.to_string())
            .map(|text| RefreshToken::new(text.as_str())))
    }

    fn set(&self, character_id: u64, token: &RefreshToken) -> Result<(), EsiError> {
        let mut tokens = self.load()?;
        tokens.insert(character_id.to_string(), token.as_str().to_owned());
        self.save(tokens)
    }

    fn delete(&self, character_id: u64) -> Result<(), EsiError> {
        let mut tokens = self.load()?;
        if tokens.remove(&character_id.to_string()).is_some() {
            self.save(tokens)?;
        }
        Ok(())
    }
}

/// Writes to a temporary file and renames it over `path`, so a crash never leaves half a file. `private` makes the file readable only by its owner on Unix.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], private: bool) -> Result<(), EsiError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| EsiError::Io {
            path: parent.to_owned(),
            source,
        })?;
    }
    let temp = path.with_extension("json.tmp");
    let io_error = |source| EsiError::Io {
        path: temp.clone(),
        source,
    };
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp).map_err(io_error)?;
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(io_error)?;
    }
    // Only Unix has an owner-only file mode, so `private` has nothing to set elsewhere.
    #[cfg(not(unix))]
    let _: bool = private;
    file.write_all(bytes).map_err(io_error)?;
    file.sync_all().map_err(io_error)?;
    drop(file);
    fs::rename(&temp, path).map_err(|source| EsiError::Io {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tempfile::TempDir;

    use super::*;

    const CHARACTER: u64 = 90_000_001;
    const OTHER_CHARACTER: u64 = 90_000_002;
    const NO_DEFAULT_STORE: &str =
        "No default store has been set, so cannot search or create entries";

    /// An in-memory keychain whose next call can be made to fail, or whose next read returns another text.
    #[derive(Default)]
    struct FakeKeychain {
        entries: Mutex<BTreeMap<String, String>>,
        set_failure: Mutex<Option<keyring::Error>>,
        get_failure: Mutex<Option<keyring::Error>>,
        delete_failure: Mutex<Option<keyring::Error>>,
        get_text: Mutex<Option<String>>,
    }

    impl FakeKeychain {
        fn fail_next_set(&self) {
            *self.set_failure.lock().unwrap() = Some(keyring::Error::NoDefaultStore);
        }

        fn fail_next_get(&self) {
            *self.get_failure.lock().unwrap() = Some(keyring::Error::NoDefaultStore);
        }

        fn fail_next_delete(&self) {
            *self.delete_failure.lock().unwrap() = Some(keyring::Error::NoDefaultStore);
        }

        fn answer_next_get(&self, text: &str) {
            *self.get_text.lock().unwrap() = Some(text.to_owned());
        }

        fn holds(&self, user: &str) -> bool {
            self.entries.lock().unwrap().contains_key(user)
        }

        fn text(&self, user: &str) -> Option<String> {
            self.entries.lock().unwrap().get(user).cloned()
        }

        fn is_empty(&self) -> bool {
            self.entries.lock().unwrap().is_empty()
        }
    }

    fn guard<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap()
    }

    impl Keychain for FakeKeychain {
        fn set_password(&self, user: &str, password: &str) -> keyring::Result<()> {
            if let Some(error) = guard(&self.set_failure).take() {
                return Err(error);
            }
            guard(&self.entries).insert(user.to_owned(), password.to_owned());
            Ok(())
        }

        fn get_password(&self, user: &str) -> keyring::Result<String> {
            if let Some(error) = guard(&self.get_failure).take() {
                return Err(error);
            }
            if let Some(text) = guard(&self.get_text).take() {
                return Ok(text);
            }
            guard(&self.entries)
                .get(user)
                .cloned()
                .ok_or(keyring::Error::NoEntry)
        }

        fn delete_credential(&self, user: &str) -> keyring::Result<()> {
            if let Some(error) = guard(&self.delete_failure).take() {
                return Err(error);
            }
            let mut entries = guard(&self.entries);
            match entries.remove(user) {
                Some(_) => Ok(()),
                None => Err(keyring::Error::NoEntry),
            }
        }
    }

    /// Lets the store own a handle while the test keeps one to inspect the fake.
    impl Keychain for Arc<FakeKeychain> {
        fn set_password(&self, user: &str, password: &str) -> keyring::Result<()> {
            self.as_ref().set_password(user, password)
        }

        fn get_password(&self, user: &str) -> keyring::Result<String> {
            self.as_ref().get_password(user)
        }

        fn delete_credential(&self, user: &str) -> keyring::Result<()> {
            self.as_ref().delete_credential(user)
        }
    }

    fn open_secrets_with(dir: &Path, keychain: Arc<FakeKeychain>) -> Secrets {
        open_store(dir, Box::new(KeychainStore::new(keychain)))
    }

    fn store(fake: &Arc<FakeKeychain>) -> KeychainStore {
        let owned: Arc<FakeKeychain> = Arc::clone(fake);
        let keychain: Arc<dyn Keychain> = owned;
        KeychainStore::new(keychain)
    }

    // Catches `KeychainStore::set` replaced with `Ok(())`: the token never reaches the fake.
    #[test]
    fn saves_reads_and_deletes_a_login_through_the_fake_keychain() {
        let fake = Arc::new(FakeKeychain::default());
        let store = store(&fake);
        let token = RefreshToken::new("abc");

        store.set(CHARACTER, &token).unwrap();
        assert_eq!(fake.text("character-90000001").as_deref(), Some("abc"));
        assert_eq!(store.get(CHARACTER).unwrap(), Some(token));
        assert_eq!(store.get(OTHER_CHARACTER).unwrap(), None);

        store.delete(CHARACTER).unwrap();
        assert_eq!(store.get(CHARACTER).unwrap(), None);
        store.delete(OTHER_CHARACTER).unwrap();
        assert!(fake.is_empty());
    }

    #[test]
    fn a_keychain_that_cannot_write_reports_it_and_saves_nothing() {
        let fake = Arc::new(FakeKeychain::default());
        fake.fail_next_set();
        let store = store(&fake);

        assert!(matches!(
            store.set(CHARACTER, &RefreshToken::new("abc")),
            Err(EsiError::NoKeychain)
        ));
        assert!(fake.is_empty());
    }

    #[test]
    fn a_keychain_that_cannot_read_reports_it_instead_of_no_login() {
        let fake = Arc::new(FakeKeychain::default());
        fake.fail_next_get();
        let store = store(&fake);

        assert!(matches!(store.get(CHARACTER), Err(EsiError::NoKeychain)));
    }

    #[test]
    fn a_keychain_that_cannot_delete_reports_it() {
        let fake = Arc::new(FakeKeychain::default());
        fake.fail_next_delete();
        let store = store(&fake);

        assert!(matches!(store.delete(CHARACTER), Err(EsiError::NoKeychain)));
    }

    // Catches `probe` replaced with `Ok(())`: a working keychain is accepted, so a wrong value must be rejected.
    #[test]
    fn probe_rejects_a_keychain_that_returns_another_value() {
        let fake = Arc::new(FakeKeychain::default());
        fake.answer_next_get("other");

        assert_eq!(
            probe(fake.as_ref()),
            Err("the keychain returned a different value".to_owned())
        );
        assert!(!fake.holds(PROBE_USER));
    }

    #[test]
    fn probe_accepts_a_working_keychain_and_removes_its_entry() {
        let fake = Arc::new(FakeKeychain::default());

        assert_eq!(probe(fake.as_ref()), Ok(()));
        assert!(!fake.holds(PROBE_USER));
    }

    #[test]
    fn probe_reports_a_keychain_that_cannot_write() {
        let fake = Arc::new(FakeKeychain::default());
        fake.fail_next_set();

        assert_eq!(probe(fake.as_ref()), Err(NO_DEFAULT_STORE.to_owned()));
        assert!(fake.is_empty());
    }

    #[test]
    fn probe_reports_a_keychain_that_cannot_read_and_removes_its_entry() {
        let fake = Arc::new(FakeKeychain::default());
        fake.fail_next_get();

        assert_eq!(probe(fake.as_ref()), Err(NO_DEFAULT_STORE.to_owned()));
        assert!(!fake.holds(PROBE_USER));
    }

    #[test]
    fn keychain_first_get_other_returns_a_file_login_eve_did_not_refuse() {
        let dir = TempDir::new().expect("temp dir");
        FileStore::new(dir.path())
            .set(CHARACTER, &RefreshToken::new("F1"))
            .expect("seed");
        let fake = Arc::new(FakeKeychain::default());
        let first = KeychainFirst {
            keychain: Box::new(store(&fake)),
            file: Box::new(FileStore::new(dir.path())),
            keychain_worked: true,
        };
        let refused = [RefreshToken::new("R0")];
        assert_eq!(
            first.get_other(CHARACTER, &refused).expect("get_other"),
            Some(RefreshToken::new("F1"))
        );
    }

    #[test]
    fn opening_with_a_working_keychain_keeps_the_token_out_of_the_file() {
        let dir = TempDir::new().expect("temp dir");
        let fake = Arc::new(FakeKeychain::default());
        let secrets = open_secrets_with(dir.path(), Arc::clone(&fake));
        assert_eq!(secrets.fallback, None);
        let token = RefreshToken::new("probe-check");

        secrets.store.set(CHARACTER, &token).expect("set");
        let read = secrets.store.get(CHARACTER).expect("get").expect("a token");
        assert_eq!(read, token);
        assert!(!dir.path().join(FILE_NAME).exists());

        secrets.store.delete(CHARACTER).expect("delete");
        assert_eq!(secrets.store.get(CHARACTER).expect("get"), None);
        assert!(!fake.holds("character-90000001"));
    }

    #[test]
    fn opening_with_a_failing_keychain_falls_back_to_the_file() {
        let dir = TempDir::new().expect("temp dir");
        let fake = Arc::new(FakeKeychain::default());
        fake.fail_next_set();
        let secrets = open_secrets_with(dir.path(), Arc::clone(&fake));
        assert_eq!(secrets.fallback.as_deref(), Some(NO_DEFAULT_STORE));
        let token = RefreshToken::new("probe-check");
        // Still away when the token is saved, so the file is used.
        fake.fail_next_set();

        secrets.store.set(CHARACTER, &token).expect("set");
        assert!(dir.path().join(FILE_NAME).exists());
        let read = secrets.store.get(CHARACTER).expect("get").expect("a token");
        assert_eq!(read, token);

        secrets.store.delete(CHARACTER).expect("delete");
        assert!(!dir.path().join(FILE_NAME).exists());
    }

    /// Fails every request, so a test sees whether the app would have asked EVE.
    struct Offline;

    impl crate::http::Http for Offline {
        fn send(
            &self,
            _request: &crate::http::HttpRequest,
        ) -> Result<crate::http::HttpResponse, EsiError> {
            Err(EsiError::Network("offline".to_owned()))
        }
    }

    // The keychain is locked at start and still locked at the renewal, but it holds the login.
    #[test]
    fn a_keychain_locked_at_start_does_not_mark_its_login_expired() {
        let dir = TempDir::new().expect("temp dir");
        let list = r#"{"version":1,"characters":[{"id":90000001,"name":"Main","scopes":[],"added_at":1,"login":"ok"}]}"#;
        let list_path = dir.path().join("characters.json");
        fs::write(&list_path, list).expect("list");
        let fake = Arc::new(FakeKeychain::default());
        guard(&fake.entries).insert("character-90000001".to_owned(), "R1".to_owned());
        fake.fail_next_set();
        let secrets = open_secrets_with(dir.path(), Arc::clone(&fake));
        assert!(secrets.fallback.is_some());
        *guard(&fake.get_failure) = Some(keyring::Error::NoStorageAccess("locked".into()));
        let mut auth = crate::auth::Auth::open(dir.path(), Box::new(Offline), secrets, "client")
            .expect("open");

        let error = auth
            .access_token(CHARACTER, 1_800_000_000)
            .expect_err("no key could be read");
        assert!(matches!(error, EsiError::Keychain(_)), "{error}");
        assert_eq!(fs::read_to_string(&list_path).expect("list"), list);
        assert_eq!(fake.text("character-90000001").as_deref(), Some("R1"));
    }

    // A computer without a keychain whose plain file lost the login: the player is told to log in.
    #[test]
    fn a_login_missing_everywhere_without_a_keychain_is_expired() {
        let dir = TempDir::new().expect("temp dir");
        let list = r#"{"version":1,"characters":[{"id":90000001,"name":"Main","scopes":[],"added_at":1,"login":"ok"}]}"#;
        let list_path = dir.path().join("characters.json");
        fs::write(&list_path, list).expect("list");
        let fake = Arc::new(FakeKeychain::default());
        fake.fail_next_set();
        let secrets = open_secrets_with(dir.path(), Arc::clone(&fake));
        fake.fail_next_get();
        let mut auth = crate::auth::Auth::open(dir.path(), Box::new(Offline), secrets, "client")
            .expect("open");

        let error = auth
            .access_token(CHARACTER, 1_800_000_000)
            .expect_err("there is no key");
        assert!(matches!(error, EsiError::LoginExpired), "{error}");
        assert_eq!(
            fs::read_to_string(&list_path).expect("list"),
            list.replace(r#""login":"ok""#, r#""login":"expired""#)
        );
    }

    // The keychain service came up late: the mark is set, but the key is kept and still works.
    #[test]
    fn a_late_keychain_still_holds_the_login_it_was_marked_expired_for() {
        let dir = TempDir::new().expect("temp dir");
        fs::write(
            dir.path().join("characters.json"),
            r#"{"version":1,"characters":[{"id":90000001,"name":"Main","scopes":[],"added_at":1,"login":"ok"}]}"#,
        )
        .expect("list");
        let fake = Arc::new(FakeKeychain::default());
        guard(&fake.entries).insert("character-90000001".to_owned(), "R1".to_owned());
        fake.fail_next_set();
        let secrets = open_secrets_with(dir.path(), Arc::clone(&fake));
        fake.fail_next_get();
        let mut auth = crate::auth::Auth::open(dir.path(), Box::new(Offline), secrets, "client")
            .expect("open");
        let error = auth
            .access_token(CHARACTER, 1_800_000_000)
            .expect_err("no keychain yet");
        assert!(matches!(error, EsiError::LoginExpired), "{error}");
        assert_eq!(fake.text("character-90000001").as_deref(), Some("R1"));

        // The keychain answers now: the key is found and EVE is asked again.
        let error = auth
            .access_token(CHARACTER, 1_800_000_001)
            .expect_err("offline");
        assert!(matches!(error, EsiError::Network(_)), "{error}");
    }

    #[test]
    fn a_damaged_token_file_does_not_hide_a_login_in_the_keychain() {
        let dir = TempDir::new().expect("temp dir");
        fs::write(dir.path().join(FILE_NAME), b"not json").expect("damaged file");
        let fake = Arc::new(FakeKeychain::default());
        guard(&fake.entries).insert("character-90000001".to_owned(), "R1".to_owned());
        let secrets = open_secrets_with(dir.path(), Arc::clone(&fake));

        let found = secrets.store.get(CHARACTER).expect("get");
        assert_eq!(found, Some(RefreshToken::new("R1")));
        assert!(matches!(
            secrets.store.get(OTHER_CHARACTER),
            Err(EsiError::BadFile { .. })
        ));
        secrets
            .store
            .set(CHARACTER, &RefreshToken::new("R2"))
            .expect("set");
        assert_eq!(fake.text("character-90000001").as_deref(), Some("R2"));
        assert_eq!(
            fs::read(dir.path().join(FILE_NAME)).expect("file"),
            b"not json"
        );
    }
}
