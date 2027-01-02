//! The login: adds characters through EVE's browser login, keeps them logged in, and hands out access tokens.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::characters::{Character, CharacterList, ListProblem, Login};
use crate::error::EsiError;
use crate::http::{Http, HttpRequest, encode};
use crate::jwt::{self, Claims, Jwks};
use crate::pkce::Pkce;
use crate::secrets::Secrets;
use crate::token::{self, AccessToken, RefreshToken};

pub const CALLBACK_PORT: u16 = 9376;
pub const REDIRECT_URI: &str = "http://localhost:9376/eve-means-of-profit";
/// The app's public client id from the EVE developer portal. Public by design: native apps log in with PKCE and no secret.
pub const CLIENT_ID: &str = "df70df78146e4ea4ac366538efaf0c23";
pub const SCOPES: [&str; 32] = [
    "esi-assets.read_assets.v1",
    "esi-universe.read_structures.v1",
    "esi-search.search_structures.v1",
    "esi-markets.read_character_orders.v1",
    "esi-markets.structure_markets.v1",
    "esi-industry.read_character_jobs.v1",
    "esi-industry.read_character_mining.v1",
    "esi-wallet.read_character_wallet.v1",
    "esi-skills.read_skills.v1",
    "esi-characters.read_blueprints.v1",
    "esi-characters.read_standings.v1",
    "esi-characters.read_loyalty.v1",
    "esi-contracts.read_character_contracts.v1",
    "esi-planets.manage_planets.v1",
    "esi-location.read_location.v1",
    "esi-ui.open_window.v1",
    "esi-ui.write_waypoint.v1",
    "esi-clones.read_implants.v1",
    "esi-clones.read_clones.v1",
    "esi-skills.read_skillqueue.v1",
    "esi-fittings.read_fittings.v1",
    "esi-characters.read_agents_research.v1",
    "esi-characters.read_corporation_roles.v1",
    "esi-assets.read_corporation_assets.v1",
    "esi-corporations.read_blueprints.v1",
    "esi-industry.read_corporation_jobs.v1",
    "esi-markets.read_corporation_orders.v1",
    "esi-contracts.read_corporation_contracts.v1",
    "esi-wallet.read_corporation_wallets.v1",
    "esi-corporations.read_divisions.v1",
    "esi-corporations.read_structures.v1",
    "esi-industry.read_corporation_mining.v1",
];
const AUTHORIZE_URL: &str = "https://login.eveonline.com/v2/oauth/authorize";
pub const TOKEN_URL: &str = "https://login.eveonline.com/v2/oauth/token";
pub const REVOKE_URL: &str = "https://login.eveonline.com/v2/oauth/revoke";
const JWKS_URL: &str = "https://login.eveonline.com/oauth/jwks";
/// An access token is renewed when it has less than this many seconds left.
const RENEW_BEFORE: i64 = 60;
/// How long to wait before trying again to save a key the store refused.
const UNSAVED_RETRY_SECONDS: i64 = 300;

/// One login in progress: the page to open, and the PKCE pair the answer is checked against.
pub struct LoginStart {
    pub url: String,
    pub pkce: Pkce,
}

/// The address the browser opens: EVE's authorize page with this app's id, scopes and PKCE challenge.
pub fn authorize_url(client_id: &str, scopes: &[&str], pkce: &Pkce) -> String {
    format!(
        "{AUTHORIZE_URL}?response_type=code&redirect_uri={}&client_id={}&scope={}&code_challenge={}&code_challenge_method=S256&state={}",
        encode(REDIRECT_URI),
        encode(client_id),
        encode(&scopes.join(" ")),
        pkce.challenge(),
        pkce.state(),
    )
}

struct Held {
    token: AccessToken,
    expires: i64,
}

struct Unsaved {
    token: RefreshToken,
    reason: String,
    keychain: bool,
    last_try: i64,
    /// The player has been told.
    told: bool,
}

/// A login that works but is not saved, as the player is told about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedLogin {
    pub name: String,
    pub reason: String,
    /// The keychain refused it; otherwise the plain file could not be written.
    pub keychain: bool,
}

pub struct Auth {
    http: Box<dyn Http>,
    secrets: Secrets,
    characters: CharacterList,
    client_id: String,
    keys: Option<Jwks>,
    held: BTreeMap<u64, Held>,
    unsaved: BTreeMap<u64, Unsaved>,
    /// Set, from any thread, when the app is closing: no key is renewed from then on.
    closing: Arc<AtomicBool>,
    closed: bool,
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Auth")
            .field("characters", &self.characters.all().len())
            .finish_non_exhaustive()
    }
}

impl Auth {
    /// Opens the character list kept in `dir`. The steps that need the time take `now` from the caller.
    pub fn open(
        dir: &Path,
        http: Box<dyn Http>,
        secrets: Secrets,
        client_id: &str,
    ) -> Result<Self, EsiError> {
        Ok(Self {
            http,
            secrets,
            characters: CharacterList::open(dir)?,
            client_id: client_id.to_owned(),
            keys: None,
            held: BTreeMap::new(),
            unsaved: BTreeMap::new(),
            closing: Arc::default(),
            closed: false,
        })
    }

    pub fn begin_login(&self) -> Result<LoginStart, EsiError> {
        self.begin_login_with(&SCOPES)
    }

    /// Starts a login that asks for `scopes`, in the order given: the authorize URL lists exactly
    /// those permissions.
    pub fn begin_login_with(&self, scopes: &[&str]) -> Result<LoginStart, EsiError> {
        // A login that waited for a refresh can get here as the app closes: no browser then.
        if self.closing.load(Ordering::SeqCst) {
            return Err(EsiError::Cancelled);
        }
        if let Some(error) = self.characters.write_refusal() {
            return Err(error);
        }
        if self.client_id.is_empty() {
            return Err(EsiError::NoClientId);
        }
        let pkce = Pkce::new()?;
        let url = authorize_url(&self.client_id, scopes, &pkce);
        Ok(LoginStart { url, pkce })
    }

    /// Exchanges the browser answer for tokens, stores the refresh token and then adds the character to the list.
    pub fn finish_login(
        &mut self,
        start: &LoginStart,
        code: &str,
        now: i64,
    ) -> Result<Character, EsiError> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(EsiError::Cancelled);
        }
        if let Some(error) = self.characters.write_refusal() {
            return Err(error);
        }
        let tokens = token::exchange_code(
            &*self.http,
            &self.client_id,
            code,
            start.pkce.verifier(),
            now,
        )?;
        let access = tokens.access.as_str();
        let claims = match self.verify(access, now) {
            // EVE sent this token a moment ago, so it is the PC clock that is wrong.
            Err(error @ EsiError::BadToken("expiry")) => Err(jwt::seconds_ahead(access, now)
                .map_or(error, |seconds| EsiError::ClockAhead { seconds })),
            result => result,
        }?;
        self.ask_again();
        // A refused save must not stop the login: the key is kept to retry and to renew with.
        self.save_key(claims.character_id, tokens.refresh, now);
        self.stop_asking();
        let character = match self.characters.upsert(Character {
            id: claims.character_id,
            name: claims.name,
            scopes: claims.scopes,
            added_at: now,
            login: Login::Ok,
        }) {
            Ok(character) => character,
            Err(error) => {
                self.unsaved.remove(&claims.character_id);
                return Err(error);
            }
        };
        self.held.insert(
            character.id,
            Held {
                token: tokens.access,
                expires: tokens.expires,
            },
        );
        Ok(character)
    }

    /// The character's access token, renewed first when it has less than a minute left.
    pub fn access_token(&mut self, character_id: u64, now: i64) -> Result<AccessToken, EsiError> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(EsiError::Cancelled);
        }
        if self.characters.get(character_id).is_none() {
            return Err(EsiError::UnknownCharacter(character_id));
        }
        let held = self
            .held
            .get(&character_id)
            .filter(|held| {
                held.expires
                    .checked_sub(now)
                    .is_some_and(|left| left > RENEW_BEFORE)
            })
            .map(|held| held.token.clone());
        if let Some(token) = held {
            self.retry_unsaved(character_id, now);
            return Ok(token);
        }
        self.renew(character_id, now)
    }

    /// The player pressed something that needs the logins, so a keychain they refused before may
    /// ask them once more, until [`Auth::stop_asking`].
    pub fn ask_again(&self) {
        self.secrets.store.ask_again();
    }

    /// What the player pressed is done: nothing later brings the question up.
    pub fn stop_asking(&self) {
        self.secrets.store.stop_asking();
    }

    /// Why the character's key is not saved, or `None` when it is saved.
    pub fn unsaved_reason(&self, character_id: u64) -> Option<&str> {
        self.unsaved
            .get(&character_id)
            .map(|unsaved| unsaved.reason.as_str())
    }

    /// The logins whose key could not be saved, each given once until its key is saved.
    pub fn take_unsaved(&mut self) -> Vec<UnsavedLogin> {
        let mut fresh = Vec::new();
        for (character_id, unsaved) in &mut self.unsaved {
            if !unsaved.told
                && let Some(character) = self.characters.get(*character_id)
            {
                unsaved.told = true;
                fresh.push(UnsavedLogin {
                    name: character.name.clone(),
                    reason: unsaved.reason.clone(),
                    keychain: unsaved.keychain,
                });
            }
        }
        fresh
    }

    /// The switch that stops all renewals. It needs no lock on the login, so a closing app can
    /// stop a running refresh first and then save.
    pub fn closing_switch(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.closing)
    }

    /// The app is closing: tries once more to save every unsaved key and gives the logins that
    /// stay unsaved. No key is renewed after this, so none can be lost by the exit.
    pub fn close(&mut self) -> Vec<UnsavedLogin> {
        self.closing.store(true, Ordering::SeqCst);
        self.closed = true;
        // The player is leaving: a refresh they pressed no longer needs an answer.
        self.stop_asking();
        let store = &self.secrets.store;
        self.unsaved
            .retain(|character_id, unsaved| store.set(*character_id, &unsaved.token).is_err());
        for unsaved in self.unsaved.values_mut() {
            unsaved.told = false;
        }
        self.take_unsaved()
    }

    /// Saves the key, or keeps it as unsaved with the reason.
    fn save_key(&mut self, character_id: u64, token: RefreshToken, now: i64) {
        if self.closing.load(Ordering::SeqCst) {
            // The player is leaving: what they pressed no longer needs an answer.
            self.stop_asking();
        }
        match self.secrets.store.set(character_id, &token) {
            Ok(()) => {
                self.unsaved.remove(&character_id);
            }
            Err(error) => {
                let told = self
                    .unsaved
                    .get(&character_id)
                    .is_some_and(|unsaved| unsaved.told);
                self.unsaved.insert(
                    character_id,
                    Unsaved {
                        token,
                        keychain: matches!(error, EsiError::Keychain(_) | EsiError::NoKeychain),
                        reason: error.to_string(),
                        last_try: now,
                        told,
                    },
                );
            }
        }
    }

    /// Ends the login with EVE, then forgets the character. A failed revoke does not stop the removal.
    pub fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
        if let Some(error) = self.characters.write_refusal() {
            return Err(error);
        }
        if self.characters.get(character_id).is_none() {
            return Err(EsiError::UnknownCharacter(character_id));
        }
        // The revoke is best effort: the local copy is removed whatever EVE answers, and a token that cannot be read cannot be revoked.
        let stored = match self.unsaved.remove(&character_id) {
            Some(unsaved) => Some(unsaved.token),
            None => self.secrets.store.get(character_id).unwrap_or_default(),
        };
        if let Some(stored) = stored {
            drop(token::revoke(&*self.http, &self.client_id, &stored));
        }
        self.secrets.store.delete(character_id)?;
        self.held.remove(&character_id);
        self.characters.remove(character_id)
    }

    pub fn characters(&self) -> &[Character] {
        self.characters.all()
    }

    /// Why the character list could not be opened as it is, or `None` when it was opened whole.
    pub fn list_problem(&self) -> Option<&ListProblem> {
        self.characters.problem()
    }

    /// Verifies a token against EVE's keys. The key set is fetched on first use and again once when the token names an unknown key.
    fn verify(&mut self, token: &str, now: i64) -> Result<Claims, EsiError> {
        let mut keys = match self.keys.take() {
            Some(keys) => keys,
            None => self.fetch_keys()?,
        };
        let result = match jwt::verify(token, &keys, &self.client_id, now) {
            Err(EsiError::BadToken("unknown key")) => {
                keys = self.fetch_keys()?;
                jwt::verify(token, &keys, &self.client_id, now)
            }
            other => other,
        };
        self.keys = Some(keys);
        result
    }

    fn fetch_keys(&self) -> Result<Jwks, EsiError> {
        let response = self.http.send(&HttpRequest::get(JWKS_URL))?;
        if response.status != 200 {
            return Err(EsiError::Server(response.status));
        }
        Jwks::parse(&response.body)
    }

    fn renew(&mut self, character_id: u64, now: i64) -> Result<AccessToken, EsiError> {
        let mut refused: Vec<RefreshToken> = Vec::new();
        let mut candidate = self.unsaved.get(&character_id).map(|u| u.token.clone());
        loop {
            let stored = match candidate.take() {
                Some(token) => token,
                None => {
                    let found = if refused.is_empty() {
                        self.secrets.store.get(character_id)
                    } else {
                        self.secrets.store.get_other(character_id, &refused)
                    };
                    match found {
                        Ok(Some(token)) => token,
                        Ok(None) => return self.expire(character_id),
                        Err(EsiError::NoKeychain) => return self.mark_expired(character_id),
                        Err(error) => return Err(self.lookup_error(character_id, error)),
                    }
                }
            };
            match token::refresh(&*self.http, &self.client_id, &stored, now) {
                Ok(tokens) => {
                    self.held.insert(
                        character_id,
                        Held {
                            token: tokens.access.clone(),
                            expires: tokens.expires,
                        },
                    );
                    self.save_key(character_id, tokens.refresh, now);
                    if self
                        .characters
                        .get(character_id)
                        .is_some_and(|character| character.login == Login::Expired)
                    {
                        // The renewal already succeeded; a list write failure leaves the marker for next time.
                        drop(self.characters.set_login(character_id, Login::Ok));
                    }
                    return Ok(tokens.access);
                }
                Err(EsiError::LoginExpired) => {
                    refused.push(stored);
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// A store lookup error is reported as it is, except an already expired login stays reported as expired.
    fn lookup_error(&self, character_id: u64, error: EsiError) -> EsiError {
        if self
            .characters
            .get(character_id)
            .is_some_and(|character| character.login == Login::Expired)
        {
            EsiError::LoginExpired
        } else {
            error
        }
    }

    fn retry_unsaved(&mut self, character_id: u64, now: i64) {
        let Some(unsaved) = self.unsaved.get(&character_id) else {
            return;
        };
        if !now
            .checked_sub(unsaved.last_try)
            .is_some_and(|elapsed| elapsed >= UNSAVED_RETRY_SECONDS)
        {
            return;
        }
        let token = unsaved.token.clone();
        self.save_key(character_id, token, now);
    }

    /// There is no key and no keychain to look in. Nothing is deleted: a keychain service that
    /// only started late may still hold the key, and a good renewal then clears the mark.
    fn mark_expired(&mut self, character_id: u64) -> Result<AccessToken, EsiError> {
        self.held.remove(&character_id);
        self.unsaved.remove(&character_id);
        self.characters.set_login(character_id, Login::Expired)?;
        Err(EsiError::LoginExpired)
    }

    /// EVE refused the refresh token: the character stays listed, marked expired, with no stored login.
    fn expire(&mut self, character_id: u64) -> Result<AccessToken, EsiError> {
        self.held.remove(&character_id);
        self.unsaved.remove(&character_id);
        self.characters.set_login(character_id, Login::Expired)?;
        // EVE has already refused the token, so a copy left behind by a failed delete is refused again on the next renewal; the refusal is what the caller must see.
        drop(self.secrets.store.delete(character_id));
        Err(EsiError::LoginExpired)
    }
}

impl Drop for Auth {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        for (character_id, unsaved) in &self.unsaved {
            drop(self.secrets.store.set(*character_id, &unsaved.token));
        }
    }
}
