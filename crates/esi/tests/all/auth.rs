//! The login against a scripted EVE: PKCE, the browser address, the callback, token checks,
//! refresh, the character list and the secret stores. Tests use fake HTTP and fixed times.

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread::{self, sleep};
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use base64::prelude::BASE64_URL_SAFE_NO_PAD;
    use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
    use mop_esi::auth::{Auth, LoginStart, REVOKE_URL, SCOPES, TOKEN_URL, authorize_url};
    use mop_esi::callback::wait_for_code;
    use mop_esi::characters::{Character, CharacterList, ListProblem, Login};
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse, Method};
    use mop_esi::jwt::{self, Jwks};
    use mop_esi::pkce::Pkce;
    use mop_esi::secrets::{FileStore, KeychainFirst, SecretStore, Secrets, fallback_warning};
    use mop_esi::token::{AccessToken, RefreshToken};
    use serde_json::{Value, json};
    use tempfile::TempDir;

    const CLIENT: &str = "abc123";
    const NOW: i64 = 1_792_404_000;
    const EXPIRES: i64 = 1_792_405_199;
    const CHARACTER: u64 = 2_112_625_428;
    const OTHER: u64 = 95_465_499;
    const STATE: &str = "AAAAAAAAAAAAAAAAAAAAAA";
    const VERIFIER: [u8; 32] = [
        116, 24, 223, 180, 151, 153, 224, 37, 79, 250, 96, 125, 216, 173, 187, 186, 22, 212, 37,
        77, 105, 214, 191, 240, 91, 88, 5, 88, 83, 132, 141, 121,
    ];
    const EXPECTED_SCOPES: [&str; 32] = [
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
    const JWKS: &[u8] = include_bytes!("../fixtures/jwks.json");
    const RS_DER: &[u8] = include_bytes!("../fixtures/rs256.der");
    const RS_OTHER_DER: &[u8] = include_bytes!("../fixtures/rs256-other.der");
    const ES_DER: &[u8] = include_bytes!("../fixtures/es256.der");
    const ES_OTHER_DER: &[u8] = include_bytes!("../fixtures/es256-other.der");
    const JWKS_URL: &str = "https://login.eveonline.com/oauth/jwks";

    type Reply = Result<HttpResponse, EsiError>;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers from a queue, in order, and records every request. Clones share the queue and the log.
    #[derive(Clone, Default)]
    struct Fake {
        replies: Arc<Mutex<VecDeque<Reply>>>,
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl Fake {
        fn with(replies: Vec<HttpResponse>) -> Self {
            let fake = Self::default();
            locked(&fake.replies).extend(replies.into_iter().map(Ok));
            fake
        }

        fn calls_to(&self, url: &str) -> Vec<HttpRequest> {
            locked(&self.calls)
                .iter()
                .filter(|call| call.url == url)
                .cloned()
                .collect()
        }

        fn posts_to(&self, url: &str) -> Vec<HttpRequest> {
            self.calls_to(url)
                .into_iter()
                .filter(|call| call.method == Method::Post)
                .collect()
        }

        fn call_count(&self) -> usize {
            locked(&self.calls).len()
        }
    }

    impl Http for Fake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            locked(&self.replies)
                .pop_front()
                .unwrap_or_else(|| Err(EsiError::Network("no reply scripted".to_owned())))
        }
    }

    /// An in-memory secret store. `refuse_set` makes every write fail.
    #[derive(Clone, Default)]
    struct Memory {
        tokens: Arc<Mutex<BTreeMap<u64, String>>>,
        refuse_get: Arc<AtomicBool>,
        refuse_set: Arc<AtomicBool>,
        asked_again: Arc<AtomicUsize>,
        /// Refuses reads and writes, except between `ask_again` and `stop_asking`.
        closed: Arc<AtomicBool>,
        may_ask: Arc<AtomicBool>,
    }

    impl Memory {
        fn holds(&self, id: u64) -> Option<String> {
            locked(&self.tokens).get(&id).cloned()
        }

        fn seed(&self, id: u64, token: &str) {
            locked(&self.tokens).insert(id, token.to_owned());
        }
    }

    impl SecretStore for Memory {
        fn ask_again(&self) {
            self.asked_again.fetch_add(1, Ordering::SeqCst);
            self.may_ask.store(true, Ordering::SeqCst);
        }

        fn stop_asking(&self) {
            self.may_ask.store(false, Ordering::SeqCst);
        }

        fn get(&self, character_id: u64) -> Result<Option<RefreshToken>, EsiError> {
            if self.refuse_get.load(Ordering::SeqCst) {
                return Err(EsiError::Keychain("unavailable".to_owned()));
            }
            Ok(self
                .holds(character_id)
                .map(|text| RefreshToken::new(text.as_str())))
        }

        fn set(&self, character_id: u64, token: &RefreshToken) -> Result<(), EsiError> {
            let closed = self.closed.load(Ordering::SeqCst) && !self.may_ask.load(Ordering::SeqCst);
            if closed || self.refuse_set.load(Ordering::SeqCst) {
                return Err(EsiError::Keychain("refused".to_owned()));
            }
            locked(&self.tokens).insert(character_id, token.as_str().to_owned());
            Ok(())
        }

        fn delete(&self, character_id: u64) -> Result<(), EsiError> {
            locked(&self.tokens).remove(&character_id);
            Ok(())
        }
    }

    fn keychain_first(
        keychain: Box<dyn SecretStore>,
        file: Box<dyn SecretStore>,
        keychain_worked: bool,
    ) -> KeychainFirst {
        KeychainFirst {
            keychain,
            file,
            keychain_worked,
        }
    }

    fn unsaved_reason(auth: &Auth, character_id: u64) -> Option<&str> {
        auth.unsaved_reason(character_id)
    }

    fn seed_character(dir: &Path, login: &str) {
        let rows = json!({
            "version": 1,
            "characters": [{
                "id": CHARACTER,
                "name": "Test Pilot",
                "scopes": SCOPES,
                "added_at": NOW,
                "login": login,
            }]
        });
        fs::write(dir.join("characters.json"), rows.to_string()).expect("write characters");
    }

    struct Setup {
        dir: TempDir,
        fake: Fake,
        store: Memory,
        auth: Auth,
    }

    fn open_scripted(dir: &Path, replies: Vec<HttpResponse>) -> (Auth, Fake, Memory) {
        let fake = Fake::with(replies);
        let store = Memory::default();
        let secrets = Secrets {
            store: Box::new(store.clone()),
            fallback: None,
        };
        let auth = Auth::open(dir, Box::new(fake.clone()), secrets, CLIENT).expect("open");
        (auth, fake, store)
    }

    fn sample_character() -> Character {
        Character {
            id: CHARACTER,
            name: "Test Pilot".to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn setup(replies: Vec<HttpResponse>) -> Setup {
        let dir = TempDir::new().expect("temp dir");
        let fake = Fake::with(replies);
        let store = Memory::default();
        let secrets = Secrets {
            store: Box::new(store.clone()),
            fallback: None,
        };
        let auth = Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        Setup {
            dir,
            fake,
            store,
            auth,
        }
    }

    fn start() -> LoginStart {
        LoginStart {
            url: String::new(),
            pkce: Pkce::from_bytes(VERIFIER, [0; 16]),
        }
    }

    fn reply(status: u16, body: &str) -> HttpResponse {
        HttpResponse {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn token_reply(access: &str, refresh: &str) -> HttpResponse {
        reply(
            200,
            &json!({
                "access_token": access,
                "expires_in": 1199,
                "token_type": "Bearer",
                "refresh_token": refresh,
            })
            .to_string(),
        )
    }

    fn jwks_reply() -> HttpResponse {
        HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: JWKS.to_vec(),
        }
    }

    #[derive(Clone, Copy)]
    enum Key {
        Rs,
        RsOther,
        Es,
        EsOther,
    }

    fn sign_with_kid(key: Key, kid: &str, claims: &Value) -> String {
        let (algorithm, encoding) = match key {
            Key::Rs => (Algorithm::RS256, EncodingKey::from_rsa_der(RS_DER)),
            Key::RsOther => (Algorithm::RS256, EncodingKey::from_rsa_der(RS_OTHER_DER)),
            Key::Es => (Algorithm::ES256, EncodingKey::from_ec_der(ES_DER)),
            Key::EsOther => (Algorithm::ES256, EncodingKey::from_ec_der(ES_OTHER_DER)),
        };
        let mut header = Header::new(algorithm);
        header.kid = Some(kid.to_owned());
        encode(&header, claims, &encoding).expect("sign")
    }

    fn sign(key: Key, claims: &Value) -> String {
        let kid = match key {
            Key::Rs | Key::RsOther => "test-rs256",
            Key::Es | Key::EsOther => "test-es256",
        };
        sign_with_kid(key, kid, claims)
    }

    fn standard(sub: &str) -> Value {
        json!({
            "sub": sub,
            "name": "Test Pilot",
            "iss": "https://login.eveonline.com",
            "aud": [CLIENT, "EVE Online"],
            "exp": EXPIRES,
            "scp": SCOPES,
        })
    }

    fn token_for(sub: &str) -> String {
        sign(Key::Rs, &standard(sub))
    }

    fn character_token() -> String {
        token_for("CHARACTER:EVE:2112625428")
    }

    fn body_text(request: &HttpRequest) -> String {
        String::from_utf8(request.body.clone().unwrap_or_default()).expect("utf-8 body")
    }

    fn read_rows(dir: &Path) -> Value {
        let bytes = fs::read(dir.join("characters.json")).expect("characters.json");
        serde_json::from_slice(&bytes).expect("characters.json is JSON")
    }

    #[test]
    fn pkce_matches_rfc_7636_appendix_b() {
        let pkce = Pkce::from_bytes(VERIFIER, [0; 16]);
        assert_eq!(
            pkce.verifier(),
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
        );
        assert_eq!(
            pkce.challenge(),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(pkce.state(), "AAAAAAAAAAAAAAAAAAAAAA");
        let random = Pkce::new().expect("random pair");
        assert_eq!(random.verifier().len(), 43);
        assert_eq!(random.state().len(), 22);
    }

    #[test]
    fn authorize_url_is_exact_and_scopes_are_the_seventeen() {
        let pkce = Pkce::from_bytes(VERIFIER, [0; 16]);
        let url = authorize_url(
            "abc123",
            &[
                "esi-assets.read_assets.v1",
                "esi-wallet.read_character_wallet.v1",
            ],
            &pkce,
        );
        assert_eq!(
            url,
            "https://login.eveonline.com/v2/oauth/authorize?response_type=code&redirect_uri=http%3A%2F%2Flocalhost%3A9376%2Feve-means-of-profit&client_id=abc123&scope=esi-assets.read_assets.v1%20esi-wallet.read_character_wallet.v1&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&state=AAAAAAAAAAAAAAAAAAAAAA"
        );
        assert_eq!(SCOPES.len(), 32);
        assert_eq!(SCOPES, EXPECTED_SCOPES);
    }

    #[test]
    fn empty_client_id_cannot_start_a_login() {
        let dir = TempDir::new().expect("temp dir");
        let secrets = Secrets {
            store: Box::new(Memory::default()),
            fallback: None,
        };
        let auth = Auth::open(dir.path(), Box::new(Fake::default()), secrets, "").expect("open");
        assert!(matches!(auth.begin_login(), Err(EsiError::NoClientId)));
    }

    #[test]
    fn begin_login_with_asks_for_exactly_the_given_scopes() {
        let dir = TempDir::new().expect("temp dir");
        let secrets = Secrets {
            store: Box::new(Memory::default()),
            fallback: None,
        };
        let auth =
            Auth::open(dir.path(), Box::new(Fake::default()), secrets, "abc123").expect("open");
        let scopes = [
            "esi-assets.read_assets.v1",
            "esi-wallet.read_character_wallet.v1",
        ];
        let start = auth.begin_login_with(&scopes).expect("login starts");
        assert_eq!(start.url, authorize_url("abc123", &scopes, &start.pkce));
        assert!(
            start.url.contains(
                "&scope=esi-assets.read_assets.v1%20esi-wallet.read_character_wallet.v1&"
            )
        );
    }

    #[test]
    fn exchange_stores_the_token_and_lists_the_character() {
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply("fresh-access", "R2"),
        ]);
        let character = setup
            .auth
            .finish_login(&start(), "ab/c", NOW)
            .expect("login");

        let posts = setup.fake.posts_to(TOKEN_URL);
        assert_eq!(posts.len(), 1);
        assert_eq!(
            body_text(&posts[0]),
            "grant_type=authorization_code&code=ab%2Fc&client_id=abc123&code_verifier=dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
        );
        assert!(
            posts[0]
                .headers
                .iter()
                .all(|(name, _)| !name.eq_ignore_ascii_case("authorization"))
        );
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));

        let rows = read_rows(setup.dir.path());
        assert_eq!(rows["characters"].as_array().map(Vec::len), Some(1));
        assert_eq!(rows["characters"][0]["id"], CHARACTER);
        assert_eq!(rows["characters"][0]["name"], "Test Pilot");
        assert_eq!(rows["characters"][0]["login"], "ok");
        assert_eq!(rows["characters"][0]["added_at"], NOW);
        assert_eq!(
            rows["characters"][0]["scopes"].as_array().map(Vec::len),
            Some(32)
        );
        assert_eq!(character.id, CHARACTER);
        assert_eq!(character.login, Login::Ok);

        // The access token ends at NOW + 1199 = 1,792,405,199: it is held until 60 s before that.
        let calls = setup.fake.call_count();
        let held = setup
            .auth
            .access_token(CHARACTER, 1_792_405_138)
            .expect("held");
        assert_eq!(held.as_str(), character_token());
        assert_eq!(setup.fake.call_count(), calls);
        let renewed = setup
            .auth
            .access_token(CHARACTER, 1_792_405_139)
            .expect("renewed");
        assert_eq!(renewed.as_str(), "fresh-access");
    }

    #[test]
    fn token_check_accepts_and_refuses_the_right_things() {
        let keys = Jwks::parse(JWKS).expect("keys");
        let now_ok = 1_792_405_258;
        let now_late = 1_792_405_260;

        let token = character_token();
        jwt::verify(&token, &keys, CLIENT, now_ok).expect("accepted at 59 s past expiry");
        assert!(matches!(
            jwt::verify(&token, &keys, CLIENT, now_late),
            Err(EsiError::BadToken("expiry"))
        ));
        // Exactly 60 s past expiry is already too late.
        assert!(matches!(
            jwt::verify(&token, &keys, CLIENT, 1_792_405_259),
            Err(EsiError::BadToken("expiry"))
        ));

        let mut claims = standard("CHARACTER:EVE:2112625428");
        claims["iss"] = json!("login.eveonline.com");
        jwt::verify(&sign(Key::Rs, &claims), &keys, CLIENT, NOW)
            .expect("login.eveonline.com issuer");
        claims["iss"] = json!("https://evil.example");
        assert!(matches!(
            jwt::verify(&sign(Key::Rs, &claims), &keys, CLIENT, NOW),
            Err(EsiError::BadToken("issuer"))
        ));

        let mut claims = standard("CHARACTER:EVE:2112625428");
        claims["aud"] = json!(["other-app", "EVE Online"]);
        assert!(matches!(
            jwt::verify(&sign(Key::Rs, &claims), &keys, CLIENT, NOW),
            Err(EsiError::BadToken("audience"))
        ));
        claims["aud"] = json!([CLIENT, "other-audience"]);
        assert!(matches!(
            jwt::verify(&sign(Key::Rs, &claims), &keys, CLIENT, NOW),
            Err(EsiError::BadToken("audience"))
        ));
        claims["aud"] = json!(CLIENT);
        assert!(matches!(
            jwt::verify(&sign(Key::Rs, &claims), &keys, CLIENT, NOW),
            Err(EsiError::BadToken("audience"))
        ));
        claims["aud"] = json!("other-app");
        assert!(matches!(
            jwt::verify(&sign(Key::Rs, &claims), &keys, CLIENT, NOW),
            Err(EsiError::BadToken("audience"))
        ));

        for key in [Key::RsOther, Key::EsOther] {
            let forged = sign(key, &standard("CHARACTER:EVE:2112625428"));
            assert!(matches!(
                jwt::verify(&forged, &keys, CLIENT, NOW),
                Err(EsiError::BadToken("signature"))
            ));
        }

        let header = BASE64_URL_SAFE_NO_PAD.encode(br#"{"alg":"none","kid":"test-rs256"}"#);
        let body = BASE64_URL_SAFE_NO_PAD.encode(standard("CHARACTER:EVE:2112625428").to_string());
        assert!(matches!(
            jwt::verify(&format!("{header}.{body}."), &keys, CLIENT, NOW),
            Err(EsiError::BadToken("algorithm"))
        ));

        assert!(matches!(
            jwt::verify(&token_for("CORPORATION:EVE:98000001"), &keys, CLIENT, NOW),
            Err(EsiError::BadToken("subject"))
        ));

        let mut claims = standard("CHARACTER:EVE:2112625428");
        claims["scp"] = json!("esi-assets.read_assets.v1");
        let single = jwt::verify(&sign(Key::Rs, &claims), &keys, CLIENT, NOW).expect("accepted");
        assert_eq!(single.scopes.len(), 1);
        assert_eq!(single.character_id, CHARACTER);
        assert_eq!(single.name, "Test Pilot");
    }

    /// EVE's time when it issued the tokens of the clock tests.
    const ISSUED: i64 = EXPIRES - 1_199;

    fn issued_claims(id: u64) -> Value {
        let mut claims = standard(&format!("CHARACTER:EVE:{id}"));
        claims["iat"] = json!(ISSUED);
        claims
    }

    fn login_at(token: &str, now: i64) -> (Setup, Result<Character, EsiError>) {
        let mut setup = setup(vec![token_reply(token, "R2"), jwks_reply()]);
        seed_character(setup.dir.path(), "ok");
        setup.store.seed(CHARACTER, "R1");
        let result = setup.auth.finish_login(&start(), "code", now);
        (setup, result)
    }

    #[test]
    fn a_login_with_the_pc_clock_ahead_says_how_far() {
        let token = sign(Key::Rs, &issued_claims(CHARACTER));
        let cases = [
            (3_420, "57 minutes"),
            (3_600, "1 hour"),
            (3_629, "1 hour"),
            (3_630, "61 minutes"),
            (5_369, "89 minutes"),
            (5_370, "2 hours"),
            (5_400, "2 hours"),
            (170_999, "47 hours"),
            (171_000, "2 days"),
            (259_200, "3 days"),
        ];
        for (ahead, amount) in cases {
            let (setup, result) = login_at(&token, ISSUED + ahead);
            let error = result.expect_err("the token looks expired");
            assert_eq!(
                error.to_string(),
                format!("Your PC clock is {amount} ahead. Set it right, then log in again."),
                "{ahead} s"
            );
            // The saved login is left as it was.
            assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));
            let rows = read_rows(setup.dir.path());
            assert_eq!(rows["characters"].as_array().map(Vec::len), Some(1));
            assert_eq!(rows["characters"][0]["login"], "ok");
        }
    }

    #[test]
    fn a_login_with_a_right_pc_clock_works() {
        let token = sign(Key::Rs, &issued_claims(CHARACTER));
        let (setup, result) = login_at(&token, ISSUED + 2);
        assert_eq!(result.expect("login").login, Login::Ok);
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R2"));
    }

    #[test]
    fn an_expired_token_without_an_issue_time_fails_the_expiry_check() {
        let (_setup, result) = login_at(&character_token(), ISSUED + 3_600);
        assert!(matches!(result, Err(EsiError::BadToken("expiry"))));
    }

    #[test]
    fn a_forged_token_fails_its_check_before_any_clock_text() {
        let forged = sign(Key::RsOther, &issued_claims(CHARACTER));
        let (_setup, result) = login_at(&forged, ISSUED + 3_600);
        assert!(matches!(result, Err(EsiError::BadToken("signature"))));

        let mut claims = issued_claims(CHARACTER);
        claims["aud"] = json!(["other-app", "EVE Online"]);
        let (_setup, result) = login_at(&sign(Key::Rs, &claims), ISSUED + 3_600);
        assert!(matches!(result, Err(EsiError::BadToken("audience"))));
    }

    #[test]
    fn renewals_work_with_the_pc_clock_ahead_and_keep_every_login() {
        let mut setup = setup(vec![
            token_reply(&sign(Key::Rs, &issued_claims(CHARACTER)), "A1"),
            jwks_reply(),
            token_reply(&sign(Key::Rs, &issued_claims(OTHER)), "B1"),
            token_reply(&sign(Key::Rs, &issued_claims(CHARACTER)), "A2"),
            token_reply(&sign(Key::Rs, &issued_claims(OTHER)), "B2"),
        ]);
        for code in ["a", "b"] {
            setup
                .auth
                .finish_login(&start(), code, ISSUED)
                .expect("login with a right clock");
        }

        // The clock then runs an hour ahead. A renewal does not compare EVE's token with it.
        for id in [CHARACTER, OTHER] {
            setup
                .auth
                .access_token(id, ISSUED + 3_600)
                .expect("renewed");
        }
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("A2"));
        assert_eq!(setup.store.holds(OTHER).as_deref(), Some("B2"));
        let logins: Vec<Login> = setup.auth.characters().iter().map(|c| c.login).collect();
        assert_eq!(logins, [Login::Ok, Login::Ok]);
    }

    #[test]
    fn a_closing_app_starts_no_login() {
        let setup = setup(vec![]);
        setup.auth.closing_switch().store(true, Ordering::SeqCst);
        assert!(matches!(setup.auth.begin_login(), Err(EsiError::Cancelled)));
    }

    #[test]
    fn es256_tokens_are_accepted() {
        let keys = Jwks::parse(JWKS).expect("keys");
        let token = sign(Key::Es, &standard("CHARACTER:EVE:2112625428"));
        jwt::verify(&token, &keys, CLIENT, NOW).expect("ES256 accepted");
    }

    #[test]
    fn unknown_key_asks_for_the_key_set_once_more() {
        let unknown = sign_with_kid(Key::Rs, "not-ours", &standard("CHARACTER:EVE:2112625428"));
        let mut setup = setup(vec![
            token_reply(&unknown, "R1"),
            jwks_reply(),
            jwks_reply(),
        ]);
        assert!(matches!(
            setup.auth.finish_login(&start(), "code", NOW),
            Err(EsiError::BadToken("unknown key"))
        ));
        assert_eq!(setup.fake.calls_to(JWKS_URL).len(), 2);
        assert!(setup.auth.characters().is_empty());
    }

    #[test]
    fn renewal_happens_only_inside_the_last_minute_and_rotates_the_token() {
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply("fresh-access", "R2"),
        ]);
        setup
            .auth
            .finish_login(&start(), "code", NOW)
            .expect("login");
        let calls = setup.fake.call_count();

        let held = setup
            .auth
            .access_token(CHARACTER, 1_792_405_100)
            .expect("held");
        assert_eq!(held.as_str(), character_token());
        assert_eq!(setup.fake.call_count(), calls);

        let renewed = setup
            .auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect("renewed");
        assert_eq!(renewed.as_str(), "fresh-access");
        let refresh = setup.fake.posts_to(TOKEN_URL);
        assert_eq!(
            body_text(&refresh[1]),
            "grant_type=refresh_token&refresh_token=R1&client_id=abc123"
        );
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R2"));
    }

    #[test]
    fn a_failed_store_write_keeps_the_new_token_unsaved_and_returns_the_access() {
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply("fresh-access", "R2"),
        ]);
        setup
            .auth
            .finish_login(&start(), "code", NOW)
            .expect("login");
        setup.store.refuse_set.store(true, Ordering::SeqCst);

        let access = setup
            .auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect("access even when the save fails");
        assert_eq!(access.as_str(), "fresh-access");
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));
        let reason = unsaved_reason(&setup.auth, CHARACTER).expect("unsaved reason");
        let text = format!("{:?} {reason:?} {reason}", setup.auth);
        assert!(!text.contains("R1") && !text.contains("R2") && !text.contains("fresh-access"));
    }

    #[test]
    fn refused_and_denied_errors_carry_no_token() {
        let mut setup = setup(vec![reply(403, r#"{"error":"access_denied"}"#)]);
        let error = setup
            .auth
            .finish_login(&start(), "R1", NOW)
            .expect_err("refused");
        assert!(matches!(error, EsiError::Sso { status: 403, .. }));
        let denied = EsiError::Denied("User cancelled".to_owned());
        let text = format!("{error:?} {error} {denied:?} {denied}");
        assert!(!text.contains("R1") && !text.contains("R2"));
    }

    #[test]
    fn subjects_must_be_plain_numbers() {
        let keys = Jwks::parse(JWKS).expect("keys");
        for sub in [
            "CHARACTER:EVE:+2112625428",
            "CHARACTER:EVE:02112625428",
            "CHARACTER:EVE:",
        ] {
            assert!(matches!(
                jwt::verify(&token_for(sub), &keys, CLIENT, NOW),
                Err(EsiError::BadToken("subject"))
            ));
        }
    }

    #[test]
    fn a_refused_refresh_expires_the_login_and_leaks_nothing() {
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            reply(
                400,
                r#"{"error":"invalid_grant","error_description":"expired"}"#,
            ),
        ]);
        setup
            .auth
            .finish_login(&start(), "code", NOW)
            .expect("login");

        let error = setup
            .auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect_err("expired");
        assert!(matches!(error, EsiError::LoginExpired));
        assert_eq!(
            read_rows(setup.dir.path())["characters"][0]["login"],
            "expired"
        );
        assert_eq!(setup.store.holds(CHARACTER), None);

        let token = character_token();
        let debug = format!("{:?} {error:?} {error}", setup.auth);
        assert!(!debug.contains("R1") && !debug.contains("R2") && !debug.contains(&token));
        assert_eq!(
            format!("{:?}", AccessToken::new(token.as_str())),
            "AccessToken(…)"
        );
        assert_eq!(format!("{:?}", RefreshToken::new("R1")), "RefreshToken(…)");
        assert!(format!("{:?}", setup.auth).starts_with("Auth {"));
        assert!(error.to_string().contains("expired"));
    }

    #[test]
    fn two_characters_then_re_add_then_remove() {
        let second = token_for("CHARACTER:EVE:95465499");
        let mut readd = standard("CHARACTER:EVE:2112625428");
        readd["scp"] = json!(["esi-assets.read_assets.v1", "esi-skills.read_skills.v1"]);
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply(&second, "R9"),
            token_reply(&sign(Key::Rs, &readd), "R1"),
            reply(200, ""),
            reply(500, ""),
        ]);
        setup.auth.finish_login(&start(), "a", NOW).expect("first");
        setup.auth.finish_login(&start(), "b", NOW).expect("second");
        assert_eq!(setup.fake.calls_to(JWKS_URL).len(), 1);
        assert_eq!(setup.auth.characters().len(), 2);

        let replaced = setup.auth.finish_login(&start(), "c", NOW).expect("re-add");
        assert_eq!(replaced.scopes.len(), 2);
        assert_eq!(setup.auth.characters().len(), 2);
        assert_eq!(setup.auth.characters()[0].id, CHARACTER);
        assert_eq!(setup.auth.characters()[0].scopes.len(), 2);

        setup.auth.remove(OTHER).expect("remove other");
        let revokes = setup.fake.posts_to(REVOKE_URL);
        assert_eq!(revokes.len(), 1);
        assert_eq!(
            body_text(&revokes[0]),
            "token_type_hint=refresh_token&token=R9&client_id=abc123"
        );
        assert_eq!(setup.auth.characters().len(), 1);
        assert_eq!(setup.store.holds(OTHER), None);

        setup
            .auth
            .remove(CHARACTER)
            .expect("remove with failing revoke");
        assert!(setup.auth.characters().is_empty());
        assert_eq!(setup.store.holds(CHARACTER), None);
    }

    #[test]
    fn file_store_writes_a_private_file_and_refuses_unknown_versions() {
        let dir = TempDir::new().expect("temp dir");
        let file = dir.path().join("tokens.json");
        FileStore::new(dir.path())
            .set(CHARACTER, &RefreshToken::new("R1"))
            .expect("set");
        assert_eq!(
            fs::read_to_string(&file).expect("file"),
            r#"{"version":1,"tokens":{"2112625428":"R1"}}"#
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        fs::write(&file, r#"{"version":2,"tokens":{}}"#).expect("write");
        let store = FileStore::new(dir.path());
        assert!(matches!(
            store.get(CHARACTER),
            Err(EsiError::BadFile { .. })
        ));
        assert!(matches!(
            store.set(CHARACTER, &RefreshToken::new("R2")),
            Err(EsiError::BadFile { .. })
        ));
        assert_eq!(
            fs::read_to_string(&file).expect("file"),
            r#"{"version":2,"tokens":{}}"#
        );
    }

    #[test]
    fn keychain_first_reads_the_file_and_a_keychain_write_clears_it() {
        let keychain = Memory::default();
        let file = Memory::default();
        file.set(CHARACTER, &RefreshToken::new("R1")).expect("seed");
        let store = keychain_first(Box::new(keychain.clone()), Box::new(file.clone()), true);
        assert_eq!(
            store
                .get(CHARACTER)
                .expect("get")
                .map(|token| token.as_str().to_owned()),
            Some("R1".to_owned())
        );
        store.set(CHARACTER, &RefreshToken::new("R2")).expect("set");
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R2"));
        assert_eq!(file.holds(CHARACTER), None);
    }

    #[test]
    fn reading_prefers_the_file_copy_and_leaves_both_copies() {
        let keychain = Memory::default();
        let file = Memory::default();
        keychain
            .set(CHARACTER, &RefreshToken::new("R2"))
            .expect("seed keychain");
        file.set(CHARACTER, &RefreshToken::new("R1"))
            .expect("seed file");
        let store = keychain_first(Box::new(keychain.clone()), Box::new(file.clone()), true);
        let read = store.get(CHARACTER).expect("get").expect("a token");
        assert_eq!(read.as_str(), "R1");
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R2"));
        assert_eq!(file.holds(CHARACTER).as_deref(), Some("R1"));
    }

    #[test]
    fn a_keychain_write_deletes_the_emptied_file() {
        let dir = TempDir::new().expect("temp dir");
        FileStore::new(dir.path())
            .set(CHARACTER, &RefreshToken::new("R1"))
            .expect("seed");
        let store = keychain_first(
            Box::new(Memory::default()),
            Box::new(FileStore::new(dir.path())),
            true,
        );
        store.set(CHARACTER, &RefreshToken::new("R2")).expect("set");
        assert!(!dir.path().join("tokens.json").exists());
    }

    #[test]
    fn fallback_warning_has_the_exact_wording() {
        let dir = Path::new("/home/a/.local/share/eve-means-of-profit/esi");
        assert_eq!(
            fallback_warning(dir, "no secret service"),
            format!(
                "No system keychain found (no secret service). Logins are kept in a plain file: {}. Anyone who can read this file can read these characters' data.",
                dir.join("tokens.json").display()
            )
        );
    }

    #[test]
    fn the_login_file_keeps_each_character_apart() {
        let dir = TempDir::new().expect("temp dir");
        let file = FileStore::new(dir.path());
        file.set(CHARACTER, &RefreshToken::new("R1")).expect("set");
        file.set(OTHER, &RefreshToken::new("R2")).expect("set");

        let reopened = FileStore::new(dir.path());
        assert_eq!(
            reopened
                .get(CHARACTER)
                .expect("get")
                .map(|token| token.as_str().to_owned()),
            Some("R1".to_owned())
        );
        assert_eq!(
            reopened
                .get(OTHER)
                .expect("get")
                .map(|token| token.as_str().to_owned()),
            Some("R2".to_owned())
        );

        reopened.delete(CHARACTER).expect("delete");
        assert!(reopened.get(CHARACTER).expect("get").is_none());
        assert_eq!(
            reopened
                .get(OTHER)
                .expect("get")
                .map(|token| token.as_str().to_owned()),
            Some("R2".to_owned())
        );
        assert!(dir.path().join("tokens.json").exists());

        reopened.delete(OTHER).expect("delete");
        assert!(!dir.path().join("tokens.json").exists());
    }

    #[test]
    fn renewal_starts_at_exactly_sixty_seconds_left() {
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply("fresh-access", "R2"),
        ]);
        setup
            .auth
            .finish_login(&start(), "code", NOW)
            .expect("login");
        let renewed = setup
            .auth
            .access_token(CHARACTER, 1_792_405_139)
            .expect("renewed");
        assert_eq!(renewed.as_str(), "fresh-access");
    }

    #[test]
    fn unreadable_saved_files_are_bad_files_and_stay_untouched() {
        let dir = TempDir::new().expect("temp dir");
        // A folder where the file should be cannot be read as a file.
        fs::create_dir(dir.path().join("tokens.json")).expect("folder");
        fs::create_dir(dir.path().join("characters.json")).expect("folder");
        assert!(matches!(
            FileStore::new(dir.path()).get(CHARACTER),
            Err(EsiError::BadFile { .. })
        ));
        let secrets = Secrets {
            store: Box::new(Memory::default()),
            fallback: None,
        };
        let opened = Auth::open(dir.path(), Box::new(Fake::default()), secrets, CLIENT)
            .expect("opens without the list");
        assert!(opened.characters().is_empty());
        assert!(matches!(
            opened.list_problem(),
            Some(ListProblem::Unreadable { path, .. }) if path == &dir.path().join("characters.json")
        ));
        assert!(dir.path().join("characters.json").is_dir());

        let versioned = TempDir::new().expect("temp dir");
        let file = versioned.path().join("characters.json");
        fs::write(&file, r#"{"version":2,"characters":[]}"#).expect("write");
        let secrets = Secrets {
            store: Box::new(Memory::default()),
            fallback: None,
        };
        let opened = Auth::open(versioned.path(), Box::new(Fake::default()), secrets, CLIENT)
            .expect("opens without the list");
        assert!(opened.characters().is_empty());
        assert!(matches!(
            opened.list_problem(),
            Some(ListProblem::Newer { path }) if path == &file
        ));
        assert_eq!(
            fs::read_to_string(&file).expect("file"),
            r#"{"version":2,"characters":[]}"#
        );
    }

    #[test]
    fn a_missing_or_good_list_has_no_problem() {
        let dir = TempDir::new().expect("temp dir");
        let mut list = CharacterList::open(dir.path()).expect("open");
        assert!(list.all().is_empty());
        assert!(list.problem().is_none());
        list.upsert(sample_character()).expect("write");
        let reopened = CharacterList::open(dir.path()).expect("reopen");
        assert_eq!(reopened.all().len(), 1);
        assert_eq!(reopened.all()[0], sample_character());
        assert!(reopened.problem().is_none());
        assert_eq!(read_rows(dir.path())["version"], 1);

        let (auth, _fake, _store) = open_scripted(dir.path(), Vec::new());
        assert!(auth.list_problem().is_none());
    }

    #[test]
    fn damaged_character_files_are_set_aside_byte_for_byte() {
        let cases: &[(&str, &[u8])] = &[
            ("not json", b"{not json"),
            (
                "version 1 with unreadable rows",
                br#"{"version":1,"characters":[{"id":"not a number"}]}"#,
            ),
            ("version zero", br#"{"version":0,"characters":[]}"#),
            ("no version", br#"{"characters":[]}"#),
        ];
        for (label, bytes) in cases.iter().copied() {
            let dir = TempDir::new().expect("temp dir");
            let file = dir.path().join("characters.json");
            fs::write(&file, bytes).expect("write damaged");
            let list = CharacterList::open(dir.path()).expect("open always gives a list");
            assert!(list.all().is_empty(), "{label}");
            let expected = dir.path().join("characters.damaged.json");
            match list.problem() {
                Some(ListProblem::SetAside { to }) => assert_eq!(to, &expected, "{label}"),
                other => panic!("{label}: unexpected problem {other:?}"),
            }
            assert!(!file.exists(), "{label}: original moved");
            assert_eq!(
                fs::read(&expected).expect("kept damaged file"),
                bytes,
                "{label}: exact bytes"
            );
        }
    }

    #[test]
    fn two_damaged_files_in_a_row_keep_both_and_never_replace_an_existing_file() {
        let dir = TempDir::new().expect("temp dir");
        let file = dir.path().join("characters.json");
        let first = b"first damaged bytes";
        fs::write(&file, first).expect("first damaged");
        let opened = CharacterList::open(dir.path()).expect("open");
        assert!(matches!(
            opened.problem(),
            Some(ListProblem::SetAside { to }) if to == &dir.path().join("characters.damaged.json")
        ));
        assert_eq!(
            fs::read(dir.path().join("characters.damaged.json")).expect("first kept"),
            first
        );

        let second = b"second damaged bytes";
        fs::write(&file, second).expect("second damaged");
        let opened = CharacterList::open(dir.path()).expect("open");
        assert!(matches!(
            opened.problem(),
            Some(ListProblem::SetAside { to }) if to == &dir.path().join("characters.damaged-2.json")
        ));
        assert_eq!(
            fs::read(dir.path().join("characters.damaged.json")).expect("first still kept"),
            first
        );
        assert_eq!(
            fs::read(dir.path().join("characters.damaged-2.json")).expect("second kept"),
            second
        );

        let taken = b"already there, never replaced";
        fs::write(dir.path().join("characters.damaged-3.json"), taken).expect("taken name");
        let third = b"third damaged bytes";
        fs::write(&file, third).expect("third damaged");
        let opened = CharacterList::open(dir.path()).expect("open");
        assert!(matches!(
            opened.problem(),
            Some(ListProblem::SetAside { to }) if to == &dir.path().join("characters.damaged-4.json")
        ));
        assert_eq!(
            fs::read(dir.path().join("characters.damaged-3.json")).expect("existing kept"),
            taken
        );
        assert_eq!(
            fs::read(dir.path().join("characters.damaged-4.json")).expect("third kept"),
            third
        );
    }

    #[test]
    fn a_damaged_list_is_set_aside_and_logins_write_a_good_file() {
        let dir = TempDir::new().expect("temp dir");
        let file = dir.path().join("characters.json");
        let damaged = b"not a character list";
        fs::write(&file, damaged).expect("damaged file");
        let (mut auth, fake, store) = open_scripted(
            dir.path(),
            vec![
                token_reply(&character_token(), "R1"),
                jwks_reply(),
                token_reply(&character_token(), "R2"),
            ],
        );
        assert!(matches!(
            auth.list_problem(),
            Some(ListProblem::SetAside { to }) if to == &dir.path().join("characters.damaged.json")
        ));

        let start = auth
            .begin_login_with(&["esi-assets.read_assets.v1"])
            .expect("login starts");
        let first = auth.finish_login(&start, "code", NOW).expect("login");
        assert_eq!(first.id, CHARACTER);
        assert_eq!(store.holds(CHARACTER).as_deref(), Some("R1"));
        let rows = read_rows(dir.path());
        assert_eq!(rows["version"], 1);
        assert_eq!(rows["characters"].as_array().map(Vec::len), Some(1));
        assert_eq!(rows["characters"][0]["id"], CHARACTER);
        assert_eq!(
            fs::read(dir.path().join("characters.damaged.json")).expect("kept"),
            damaged
        );

        let second = auth.finish_login(&start, "code", NOW + 1).expect("re-add");
        assert_eq!(second.id, CHARACTER);
        assert_eq!(store.holds(CHARACTER).as_deref(), Some("R2"));
        assert_eq!(auth.characters().len(), 1);
        let rows = read_rows(dir.path());
        assert_eq!(rows["characters"].as_array().map(Vec::len), Some(1));
        assert_eq!(fake.calls_to(TOKEN_URL).len(), 2);
    }

    #[test]
    fn a_newer_list_is_left_untouched_and_refuses_logins_and_writes() {
        let dir = TempDir::new().expect("temp dir");
        let file = dir.path().join("characters.json");
        let bytes: &[u8] = br#"{"version":2,"characters":[]}"#;
        fs::write(&file, bytes).expect("newer file");
        let (mut auth, fake, store) = open_scripted(
            dir.path(),
            vec![token_reply(&character_token(), "R1"), jwks_reply()],
        );
        store.seed(CHARACTER, "R0");
        assert!(auth.characters().is_empty());
        assert!(matches!(
            auth.list_problem(),
            Some(ListProblem::Newer { path }) if path == &file
        ));

        let Err(error) = auth.begin_login_with(&["esi-assets.read_assets.v1"]) else {
            panic!("begin_login should be refused");
        };
        assert!(
            matches!(&error, EsiError::ListRefused { path, reason } if path == &file && reason.contains("newer")),
            "{error:?}"
        );
        let error = auth
            .finish_login(&start(), "code", NOW)
            .expect_err("refused");
        assert!(
            matches!(&error, EsiError::ListRefused { path, reason } if path == &file && reason.contains("newer")),
            "{error:?}"
        );
        // The bottom line cuts long messages, so the reason must come before the path.
        assert_eq!(
            error.to_string(),
            format!(
                "your character list was made by a newer version of the app. Update the app first. File: {}",
                file.display()
            )
        );
        assert_eq!(fake.call_count(), 0);
        assert_eq!(store.holds(CHARACTER).as_deref(), Some("R0"));
        assert_eq!(fs::read(&file).expect("file"), bytes);

        let mut list = CharacterList::open(dir.path()).expect("open");
        let error = list.upsert(sample_character()).expect_err("refused");
        assert!(matches!(error, EsiError::ListRefused { .. }));
        let error = list.set_login(CHARACTER, Login::Ok).expect_err("refused");
        assert!(matches!(error, EsiError::ListRefused { .. }));
        let error = list.remove(CHARACTER).expect_err("refused");
        assert!(matches!(error, EsiError::ListRefused { .. }));
        assert_eq!(fs::read(&file).expect("file"), bytes);
    }

    #[test]
    fn an_unreadable_list_starts_empty_refuses_writes_and_leaves_the_store_alone() {
        let dir = TempDir::new().expect("temp dir");
        let file = dir.path().join("characters.json");
        fs::create_dir(&file).expect("folder in place of the list");
        let (mut auth, fake, store) = open_scripted(
            dir.path(),
            vec![token_reply(&character_token(), "R1"), jwks_reply()],
        );
        store.seed(CHARACTER, "R0");
        assert!(auth.characters().is_empty());
        match auth.list_problem() {
            Some(ListProblem::Unreadable { path, reason }) => {
                assert_eq!(path, &file);
                assert!(!reason.is_empty());
            }
            other => panic!("unexpected problem {other:?}"),
        }

        let Err(error) = auth.begin_login_with(&["esi-assets.read_assets.v1"]) else {
            panic!("begin_login should be refused");
        };
        assert!(
            matches!(&error, EsiError::ListRefused { path, reason } if path == &file && reason.starts_with("your character list could not be read. ")),
            "{error:?}"
        );
        let error = auth
            .finish_login(&start(), "code", NOW)
            .expect_err("refused");
        assert!(matches!(&error, EsiError::ListRefused { path, .. } if path == &file));
        assert_eq!(fake.call_count(), 0);
        assert_eq!(store.holds(CHARACTER).as_deref(), Some("R0"));
        assert!(file.is_dir());

        let mut list = CharacterList::open(dir.path()).expect("open");
        let error = list.upsert(sample_character()).expect_err("refused");
        assert!(matches!(error, EsiError::ListRefused { .. }));
        let error = list.set_login(CHARACTER, Login::Ok).expect_err("refused");
        assert!(matches!(error, EsiError::ListRefused { .. }));
        let error = list.remove(CHARACTER).expect_err("refused");
        assert!(matches!(error, EsiError::ListRefused { .. }));
        assert!(file.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_list_that_cannot_be_set_aside_is_left_and_refuses_writes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().expect("temp dir");
        let file = dir.path().join("characters.json");
        let bytes: &[u8] = b"damaged and cannot move";
        fs::write(&file, bytes).expect("damaged file");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555))
            .expect("lock the folder");
        let mut list = CharacterList::open(dir.path()).expect("open");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755))
            .expect("unlock the folder");
        match list.problem() {
            Some(ListProblem::Stuck { path, reason }) => {
                assert_eq!(path, &file);
                assert!(!reason.is_empty());
            }
            other => panic!("unexpected problem {other:?}"),
        }
        assert_eq!(fs::read(&file).expect("file"), bytes);
        assert!(!dir.path().join("characters.damaged.json").exists());
        let error = list.upsert(sample_character()).expect_err("refused");
        assert!(
            matches!(&error, EsiError::ListRefused { reason, .. } if reason.starts_with("your character list is damaged and could not be set aside. ")),
            "{error:?}"
        );
        assert_eq!(fs::read(&file).expect("file"), bytes);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_missing_list_is_never_replaced() {
        let dir = TempDir::new().expect("temp dir");
        let file = dir.path().join("characters.json");
        let target = dir.path().join("another-disk/characters.json");
        std::os::unix::fs::symlink(&target, &file).expect("link");
        let (auth, fake, _store) = open_scripted(dir.path(), Vec::new());
        assert!(matches!(
            auth.list_problem(),
            Some(ListProblem::Unreadable { path, .. }) if path == &file
        ));
        assert!(
            auth.begin_login_with(&["esi-assets.read_assets.v1"])
                .is_err()
        );
        assert_eq!(fake.call_count(), 0);
        assert_eq!(fs::read_link(&file).expect("still a link"), target);
    }

    #[test]
    fn an_unsaved_login_is_told_once_until_it_is_saved() {
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply("access-2", "R2"),
            token_reply("access-3", "R3"),
            token_reply("access-4", "R4"),
        ]);
        setup.store.refuse_set.store(true, Ordering::SeqCst);
        let character = setup
            .auth
            .finish_login(&start(), "code", NOW)
            .expect("login");
        let told = setup.auth.take_unsaved();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].name, character.name);
        assert!(told[0].keychain);
        assert_eq!(told[0].reason, "the system keychain failed: refused");
        assert!(setup.auth.take_unsaved().is_empty());

        // Still refused at the next renewal: not told again.
        setup.auth.access_token(CHARACTER, NOW + 1_200).expect("R2");
        assert!(setup.auth.take_unsaved().is_empty());

        // Saved, then refused again: that is news.
        setup.store.refuse_set.store(false, Ordering::SeqCst);
        setup.auth.access_token(CHARACTER, NOW + 2_400).expect("R3");
        assert!(setup.auth.take_unsaved().is_empty());
        setup.store.refuse_set.store(true, Ordering::SeqCst);
        setup.auth.access_token(CHARACTER, NOW + 3_600).expect("R4");
        assert_eq!(setup.auth.take_unsaved().len(), 1);
    }

    #[test]
    fn a_login_the_plain_file_cannot_take_names_the_file() {
        let dir = TempDir::new().expect("temp dir");
        fs::write(dir.path().join("tokens.json"), b"not json").expect("damaged file");
        let keychain = Memory::default();
        keychain.refuse_get.store(true, Ordering::SeqCst);
        keychain.refuse_set.store(true, Ordering::SeqCst);
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain),
                Box::new(FileStore::new(dir.path())),
                false,
            )),
            fallback: Some("no keychain".to_owned()),
        };
        let fake = Fake::with(vec![token_reply(&character_token(), "R1"), jwks_reply()]);
        let mut auth = Auth::open(dir.path(), Box::new(fake), secrets, CLIENT).expect("open");
        auth.finish_login(&start(), "code", NOW).expect("login");
        let told = auth.take_unsaved();
        assert_eq!(told.len(), 1);
        assert!(!told[0].keychain);
        assert!(told[0].reason.contains("tokens.json"), "{}", told[0].reason);
        assert_eq!(
            fs::read(dir.path().join("tokens.json")).expect("file"),
            b"not json"
        );
    }

    /// The app starts closing while EVE is answering a renewal.
    struct ClosesDuringRenewal {
        answers: Fake,
        switch: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    }

    impl Http for ClosesDuringRenewal {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            if let Some(switch) = locked(&self.switch).as_ref() {
                switch.store(true, Ordering::SeqCst);
            }
            self.answers.send(request)
        }
    }

    #[test]
    fn a_key_renewed_while_the_app_closes_is_saved() {
        // The keychain takes the key at once, or only at the last try on exit.
        for refused_at_first in [false, true] {
            let dir = TempDir::new().expect("temp dir");
            seed_character(dir.path(), "ok");
            let store = Memory::default();
            store.seed(CHARACTER, "R1");
            store.refuse_set.store(refused_at_first, Ordering::SeqCst);
            let fake = Fake::with(vec![token_reply("access-2", "R2")]);
            let switch = Arc::new(Mutex::new(None));
            let http = ClosesDuringRenewal {
                answers: fake.clone(),
                switch: Arc::clone(&switch),
            };
            let secrets = Secrets {
                store: Box::new(store.clone()),
                fallback: None,
            };
            let mut auth = Auth::open(dir.path(), Box::new(http), secrets, CLIENT).expect("open");
            *locked(&switch) = Some(auth.closing_switch());

            auth.access_token(CHARACTER, NOW).expect("the renewal ends");
            assert!(matches!(
                auth.access_token(CHARACTER, NOW),
                Err(EsiError::Cancelled)
            ));
            store.refuse_set.store(false, Ordering::SeqCst);
            assert!(auth.close().is_empty());
            assert_eq!(store.holds(CHARACTER).as_deref(), Some("R2"));
            assert_eq!(fake.call_count(), 1);
        }
    }

    #[test]
    fn a_pressed_refresh_opens_no_keychain_question_once_the_app_closes() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "ok");
        let store = Memory::default();
        store.seed(CHARACTER, "R1");
        store.closed.store(true, Ordering::SeqCst);
        let switch = Arc::new(Mutex::new(None));
        let http = ClosesDuringRenewal {
            answers: Fake::with(vec![token_reply("access-2", "R2")]),
            switch: Arc::clone(&switch),
        };
        let secrets = Secrets {
            store: Box::new(store.clone()),
            fallback: None,
        };
        let mut auth = Auth::open(dir.path(), Box::new(http), secrets, CLIENT).expect("open");
        *locked(&switch) = Some(auth.closing_switch());

        auth.ask_again();
        auth.access_token(CHARACTER, NOW).expect("the renewal ends");
        assert!(!store.may_ask.load(Ordering::SeqCst));
        assert_eq!(store.holds(CHARACTER).as_deref(), Some("R1"));

        // The same for the last save, when the press has not ended yet.
        auth.ask_again();
        assert_eq!(auth.close().len(), 1);
        assert_eq!(store.holds(CHARACTER).as_deref(), Some("R1"));
    }

    #[test]
    fn closing_saves_the_key_and_renews_nothing_afterwards() {
        let mut setup = setup(vec![token_reply(&character_token(), "R1"), jwks_reply()]);
        setup.store.refuse_set.store(true, Ordering::SeqCst);
        setup
            .auth
            .finish_login(&start(), "code", NOW)
            .expect("login");
        assert_eq!(setup.auth.take_unsaved().len(), 1);
        assert_eq!(setup.auth.close().len(), 1);
        assert_eq!(setup.store.holds(CHARACTER), None);

        setup.store.refuse_set.store(false, Ordering::SeqCst);
        assert!(setup.auth.close().is_empty());
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));

        let calls = setup.fake.call_count();
        for now in [NOW, NOW + 1_200] {
            assert!(matches!(
                setup.auth.access_token(CHARACTER, now),
                Err(EsiError::Cancelled)
            ));
        }
        assert!(matches!(
            setup.auth.finish_login(&start(), "code", NOW),
            Err(EsiError::Cancelled)
        ));
        assert_eq!(setup.fake.call_count(), calls);
    }

    #[test]
    fn keychain_first_delete_clears_both_stores() {
        let keychain = Memory::default();
        let file = Memory::default();
        keychain
            .set(CHARACTER, &RefreshToken::new("R1"))
            .expect("seed");
        file.set(CHARACTER, &RefreshToken::new("R0")).expect("seed");
        let store = keychain_first(Box::new(keychain.clone()), Box::new(file.clone()), true);
        store.delete(CHARACTER).expect("delete");
        assert_eq!(keychain.holds(CHARACTER), None);
        assert_eq!(file.holds(CHARACTER), None);
    }

    #[test]
    fn a_keychain_that_stays_unreadable_leaves_the_login_ok_and_untouched() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "ok");
        let keychain = Memory::default();
        keychain.seed(CHARACTER, "R1");
        keychain.refuse_get.store(true, Ordering::SeqCst);
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(FileStore::new(dir.path())),
                false,
            )),
            fallback: Some("no keychain".to_owned()),
        };
        let fake = Fake::with(Vec::new());
        let mut auth =
            Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        let error = auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect_err("keychain unreadable");
        assert!(matches!(error, EsiError::Keychain(_)));
        assert_eq!(read_rows(dir.path())["characters"][0]["login"], "ok");
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R1"));
        assert_eq!(fake.call_count(), 0);
    }

    #[test]
    fn a_keychain_that_works_again_saves_the_renewed_key_without_a_file() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "ok");
        let keychain = Memory::default();
        keychain.seed(CHARACTER, "R1");
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(FileStore::new(dir.path())),
                false,
            )),
            fallback: Some("no keychain".to_owned()),
        };
        let fake = Fake::with(vec![token_reply("fresh-access", "R2")]);
        let mut auth =
            Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        let access = auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect("renewed");
        assert_eq!(access.as_str(), "fresh-access");
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R2"));
        assert!(!dir.path().join("tokens.json").exists());
        let refresh = fake.posts_to(TOKEN_URL);
        assert_eq!(refresh.len(), 1);
        assert!(body_text(&refresh[0]).contains("refresh_token=R1"));
    }

    #[test]
    fn an_expired_character_whose_renewal_succeeds_is_ok_again() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "expired");
        let store = Memory::default();
        store.seed(CHARACTER, "R1");
        let secrets = Secrets {
            store: Box::new(store.clone()),
            fallback: None,
        };
        let fake = Fake::with(vec![token_reply("fresh-access", "R2")]);
        let mut auth = Auth::open(dir.path(), Box::new(fake), secrets, CLIENT).expect("open");
        let access = auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect("renewed");
        assert_eq!(access.as_str(), "fresh-access");
        assert_eq!(read_rows(dir.path())["characters"][0]["login"], "ok");
        assert_eq!(store.holds(CHARACTER).as_deref(), Some("R2"));
    }

    #[test]
    fn a_file_token_added_while_away_is_renewed_before_an_old_keychain_token() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "ok");
        let keychain = Memory::default();
        keychain.seed(CHARACTER, "R1");
        FileStore::new(dir.path())
            .set(CHARACTER, &RefreshToken::new("R2"))
            .expect("seed file");
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(FileStore::new(dir.path())),
                true,
            )),
            fallback: None,
        };
        let fake = Fake::with(vec![token_reply("fresh-access", "R3")]);
        let mut auth =
            Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        let access = auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect("renewed");
        assert_eq!(access.as_str(), "fresh-access");
        let refresh = fake.posts_to(TOKEN_URL);
        assert_eq!(refresh.len(), 1);
        assert!(body_text(&refresh[0]).contains("refresh_token=R2"));
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R3"));
        assert!(!dir.path().join("tokens.json").exists());
    }

    #[test]
    fn a_refused_file_copy_falls_back_to_the_keychain_copy() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "ok");
        let keychain = Memory::default();
        keychain.seed(CHARACTER, "R_key");
        let file = Memory::default();
        file.seed(CHARACTER, "R_file");
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(file.clone()),
                true,
            )),
            fallback: None,
        };
        let fake = Fake::with(vec![
            reply(
                400,
                r#"{"error":"invalid_grant","error_description":"expired"}"#,
            ),
            token_reply("fresh-access", "R_new"),
        ]);
        let mut auth =
            Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        let access = auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect("renewed from keychain");
        assert_eq!(access.as_str(), "fresh-access");
        assert_eq!(read_rows(dir.path())["characters"][0]["login"], "ok");
        let refresh = fake.posts_to(TOKEN_URL);
        assert_eq!(refresh.len(), 2);
        assert!(body_text(&refresh[0]).contains("refresh_token=R_file"));
        assert!(body_text(&refresh[1]).contains("refresh_token=R_key"));
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R_new"));
        assert_eq!(file.holds(CHARACTER), None);
    }

    #[test]
    fn both_refused_copies_expire_and_are_deleted() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "ok");
        let keychain = Memory::default();
        keychain.seed(CHARACTER, "R_key");
        let file = Memory::default();
        file.seed(CHARACTER, "R_file");
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(file.clone()),
                true,
            )),
            fallback: None,
        };
        let refused = || {
            reply(
                400,
                r#"{"error":"invalid_grant","error_description":"expired"}"#,
            )
        };
        let fake = Fake::with(vec![refused(), refused()]);
        let mut auth =
            Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        let error = auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect_err("expired");
        assert!(matches!(error, EsiError::LoginExpired));
        assert_eq!(read_rows(dir.path())["characters"][0]["login"], "expired");
        assert_eq!(keychain.holds(CHARACTER), None);
        assert_eq!(file.holds(CHARACTER), None);
        let refresh = fake.posts_to(TOKEN_URL);
        assert_eq!(refresh.len(), 2);
        assert!(body_text(&refresh[0]).contains("refresh_token=R_file"));
        assert!(body_text(&refresh[1]).contains("refresh_token=R_key"));
    }

    #[test]
    fn a_new_login_lets_the_keychain_ask_again_and_a_renewal_does_not() {
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply("fresh-access", "R2"),
        ]);
        let asked = Arc::clone(&setup.store.asked_again);
        setup.store.closed.store(true, Ordering::SeqCst);
        setup
            .auth
            .finish_login(&start(), "code", NOW)
            .expect("login");
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));
        setup
            .auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect("renewal");
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));
        assert!(unsaved_reason(&setup.auth, CHARACTER).is_some());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_refused_keychain_save_keeps_the_new_key_for_the_next_renewal_and_retries_at_300_seconds() {
        let mut setup = setup(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply("fresh-access", "R2"),
            token_reply("fresh-access-2", "R3"),
        ]);
        setup
            .auth
            .finish_login(&start(), "code", NOW)
            .expect("login");
        setup.store.refuse_set.store(true, Ordering::SeqCst);
        let t1 = 1_792_405_140;
        let first = setup
            .auth
            .access_token(CHARACTER, t1)
            .expect("renewal returns access");
        assert_eq!(first.as_str(), "fresh-access");
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));
        assert!(unsaved_reason(&setup.auth, CHARACTER).is_some());

        let t2 = t1 + 1200;
        let second = setup
            .auth
            .access_token(CHARACTER, t2)
            .expect("next renewal");
        assert_eq!(second.as_str(), "fresh-access-2");
        assert!(unsaved_reason(&setup.auth, CHARACTER).is_some());
        let refresh = setup.fake.posts_to(TOKEN_URL);
        assert_eq!(refresh.len(), 3);
        assert!(body_text(&refresh[1]).contains("refresh_token=R1"));
        assert!(body_text(&refresh[2]).contains("refresh_token=R2"));
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));

        setup.store.refuse_set.store(false, Ordering::SeqCst);
        let held_299 = setup.auth.access_token(CHARACTER, t2 + 299).expect("held");
        assert_eq!(held_299.as_str(), "fresh-access-2");
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R1"));
        assert!(unsaved_reason(&setup.auth, CHARACTER).is_some());

        let held_300 = setup.auth.access_token(CHARACTER, t2 + 300).expect("held");
        assert_eq!(held_300.as_str(), "fresh-access-2");
        assert_eq!(setup.store.holds(CHARACTER).as_deref(), Some("R3"));
        assert!(unsaved_reason(&setup.auth, CHARACTER).is_none());
    }

    #[test]
    fn a_failed_new_login_save_keeps_the_key_unsaved_and_never_writes_tokens_json() {
        let dir = TempDir::new().expect("temp dir");
        let keychain = Memory::default();
        keychain.refuse_set.store(true, Ordering::SeqCst);
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(FileStore::new(dir.path())),
                true,
            )),
            fallback: None,
        };
        let fake = Fake::with(vec![token_reply(&character_token(), "R1"), jwks_reply()]);
        let mut auth = Auth::open(dir.path(), Box::new(fake), secrets, CLIENT).expect("open");
        let character = auth
            .finish_login(&start(), "code", NOW)
            .expect("login goes on");
        assert_eq!(character.login, Login::Ok);
        assert!(unsaved_reason(&auth, CHARACTER).is_some());
        assert_eq!(read_rows(dir.path())["characters"][0]["login"], "ok");
        assert!(!dir.path().join("tokens.json").exists());
        let held = auth.access_token(CHARACTER, NOW).expect("held access");
        assert_eq!(held.as_str(), character_token());

        keychain.refuse_set.store(false, Ordering::SeqCst);
        let held_300 = auth.access_token(CHARACTER, NOW + 300).expect("held");
        assert_eq!(held_300.as_str(), character_token());
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R1"));
        assert!(unsaved_reason(&auth, CHARACTER).is_none());
        assert!(!dir.path().join("tokens.json").exists());
    }

    #[test]
    fn dropping_auth_saves_an_unsaved_key_once_the_store_works() {
        let dir = TempDir::new().expect("temp dir");
        let keychain = Memory::default();
        keychain.refuse_set.store(true, Ordering::SeqCst);
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(FileStore::new(dir.path())),
                true,
            )),
            fallback: None,
        };
        let fake = Fake::with(vec![token_reply(&character_token(), "R1"), jwks_reply()]);
        let mut auth = Auth::open(dir.path(), Box::new(fake), secrets, CLIENT).expect("open");
        auth.finish_login(&start(), "code", NOW)
            .expect("login goes on");
        assert!(unsaved_reason(&auth, CHARACTER).is_some());
        assert_eq!(keychain.holds(CHARACTER), None);
        keychain.refuse_set.store(false, Ordering::SeqCst);
        drop(auth);
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R1"));
    }

    #[test]
    fn with_no_keychain_add_renew_and_remove_use_tokens_json_and_a_refused_key_expires() {
        let dir = TempDir::new().expect("temp dir");
        let keychain = Memory::default();
        keychain.refuse_get.store(true, Ordering::SeqCst);
        keychain.refuse_set.store(true, Ordering::SeqCst);
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain),
                Box::new(FileStore::new(dir.path())),
                false,
            )),
            fallback: Some("no keychain".to_owned()),
        };
        let fake = Fake::with(vec![
            token_reply(&character_token(), "R1"),
            jwks_reply(),
            token_reply("fresh-access", "R2"),
            reply(200, ""),
            token_reply(&character_token(), "R3"),
            reply(
                400,
                r#"{"error":"invalid_grant","error_description":"expired"}"#,
            ),
        ]);
        let mut auth =
            Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        let file_path = dir.path().join("tokens.json");

        auth.finish_login(&start(), "code", NOW).expect("add");
        assert_eq!(
            fs::read_to_string(&file_path).expect("tokens.json"),
            r#"{"version":1,"tokens":{"2112625428":"R1"}}"#
        );

        let renewed = auth.access_token(CHARACTER, 1_792_405_140).expect("renew");
        assert_eq!(renewed.as_str(), "fresh-access");
        assert_eq!(
            fs::read_to_string(&file_path).expect("tokens.json"),
            r#"{"version":1,"tokens":{"2112625428":"R2"}}"#
        );

        auth.remove(CHARACTER).expect("remove");
        let revokes = fake.posts_to(REVOKE_URL);
        assert_eq!(revokes.len(), 1);
        assert!(body_text(&revokes[0]).contains("token=R2"));
        assert!(!file_path.exists());
        assert!(auth.characters().is_empty());

        auth.finish_login(&start(), "code", NOW).expect("add again");
        assert_eq!(
            fs::read_to_string(&file_path).expect("tokens.json"),
            r#"{"version":1,"tokens":{"2112625428":"R3"}}"#
        );
        let error = auth
            .access_token(CHARACTER, 1_792_406_340)
            .expect_err("refused");
        assert!(matches!(error, EsiError::LoginExpired));
        assert_eq!(read_rows(dir.path())["characters"][0]["login"], "expired");
        assert!(!file_path.exists());
    }

    #[test]
    fn a_readable_but_unwritable_keychain_keeps_the_renewed_key_out_of_tokens_json() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "ok");
        let keychain = Memory::default();
        keychain.seed(CHARACTER, "R1");
        keychain.refuse_set.store(true, Ordering::SeqCst);
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(FileStore::new(dir.path())),
                false,
            )),
            fallback: Some("read only".to_owned()),
        };
        let fake = Fake::with(vec![token_reply("fresh-access", "R2")]);
        let mut auth =
            Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        let access = auth
            .access_token(CHARACTER, 1_792_405_140)
            .expect("renewed");
        assert_eq!(access.as_str(), "fresh-access");
        assert!(unsaved_reason(&auth, CHARACTER).is_some());
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R1"));
        assert!(!dir.path().join("tokens.json").exists());
        let refresh = fake.posts_to(TOKEN_URL);
        assert_eq!(refresh.len(), 1);
        assert!(body_text(&refresh[0]).contains("refresh_token=R1"));
    }

    #[test]
    fn a_refused_unsaved_key_does_not_expire_a_login_the_keychain_may_still_hold() {
        let dir = TempDir::new().expect("temp dir");
        seed_character(dir.path(), "ok");
        let keychain = Memory::default();
        keychain.seed(CHARACTER, "R1");
        keychain.refuse_set.store(true, Ordering::SeqCst);
        let secrets = Secrets {
            store: Box::new(keychain_first(
                Box::new(keychain.clone()),
                Box::new(FileStore::new(dir.path())),
                false,
            )),
            fallback: Some("read only".to_owned()),
        };
        let refused = || reply(400, r#"{"error":"invalid_grant"}"#);
        let fake = Fake::with(vec![
            token_reply("access-2", "R2"),
            refused(),
            refused(),
            token_reply("access-3", "R3"),
        ]);
        let mut auth =
            Auth::open(dir.path(), Box::new(fake.clone()), secrets, CLIENT).expect("open");
        auth.access_token(CHARACTER, NOW).expect("renewed, unsaved");

        keychain.refuse_get.store(true, Ordering::SeqCst);
        let error = auth
            .access_token(CHARACTER, NOW + 1_200)
            .expect_err("the keychain copy cannot be read");
        assert!(matches!(error, EsiError::Keychain(_)));
        assert_eq!(read_rows(dir.path())["characters"][0]["login"], "ok");
        assert_eq!(keychain.holds(CHARACTER).as_deref(), Some("R1"));

        keychain.refuse_get.store(false, Ordering::SeqCst);
        let access = auth
            .access_token(CHARACTER, NOW + 1_201)
            .expect("the keychain copy still works");
        assert_eq!(access.as_str(), "access-3");
        let sent: Vec<String> = fake.posts_to(TOKEN_URL).iter().map(body_text).collect();
        assert_eq!(sent.len(), 4);
        for (body, key) in sent.iter().zip(["R1", "R2", "R2", "R1"]) {
            assert!(body.contains(&format!("refresh_token={key}&")), "{body}");
        }
    }

    #[test]
    fn a_missing_token_file_is_empty_and_deleting_from_it_writes_nothing() {
        let dir = TempDir::new().expect("temp dir");
        let store = FileStore::new(dir.path());
        assert!(store.get(CHARACTER).expect("get").is_none());
        store.delete(CHARACTER).expect("delete");
        assert!(!dir.path().join("tokens.json").exists());
        store.set(CHARACTER, &RefreshToken::new("R1")).expect("set");
        store.delete(CHARACTER).expect("delete");
        assert!(!dir.path().join("tokens.json").exists());
    }

    #[test]
    fn token_server_failures_are_told_apart() {
        let long_body = "x".repeat(500);
        let cases = [
            (reply(400, r#"{"error":"invalid_client"}"#), "sso"),
            (reply(401, r#"{"error":"invalid_grant"}"#), "expired"),
            (reply(403, &long_body), "sso"),
            (reply(500, "oops"), "server"),
            (reply(503, "oops"), "server"),
        ];
        for (answer, expected) in cases {
            let mut setup = setup(vec![answer]);
            let error = setup
                .auth
                .finish_login(&start(), "code", NOW)
                .expect_err("refused");
            match (expected, &error) {
                ("sso", EsiError::Sso { body, .. }) => assert!(body.len() <= 300),
                ("expired", EsiError::LoginExpired) => {}
                ("server", EsiError::Server(status)) => assert!(*status >= 500),
                _ => panic!("unexpected error {error:?}"),
            }
        }
    }

    #[test]
    fn percent_decoding_accepts_both_hex_cases_and_refuses_bad_escapes() {
        use mop_esi::http::{decode, encode};
        assert_eq!(decode("a%2fb%2Fc").as_deref(), Some("a/b/c"));
        assert_eq!(decode("%41%5a%7a").as_deref(), Some("AZz"));
        assert_eq!(decode("%g1"), None);
        assert_eq!(decode("%4"), None);
        assert_eq!(encode("a b/c~"), "a%20b%2Fc~");
    }

    #[test]
    fn error_texts_name_the_problem() {
        assert!(EsiError::PortInUse(9376).to_string().contains("9376"));
        assert!(
            EsiError::Denied("nope".to_owned())
                .to_string()
                .contains("nope")
        );
        assert!(EsiError::UnknownCharacter(7).to_string().contains('7'));
        assert!(
            EsiError::BadToken("subject")
                .to_string()
                .contains("subject")
        );
        assert!(EsiError::Server(502).to_string().contains("502"));
    }

    /// The callback tests share port 9376, so they run one at a time.
    static PORT_LOCK: Mutex<()> = Mutex::new(());

    fn port_lock() -> MutexGuard<'static, ()> {
        PORT_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn far_deadline() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    fn assert_port_free() {
        let probe = TcpListener::bind(("127.0.0.1", 9376));
        probe.expect("port 9376 must be free after the wait");
    }

    fn connect() -> TcpStream {
        for _ in 0..200 {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", 9376)) {
                return stream;
            }
            sleep(Duration::from_millis(10));
        }
        panic!("the callback listener did not start");
    }

    /// One raw HTTP request to the listener; returns the whole answer.
    fn request(path: &str) -> String {
        let mut stream = connect();
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .expect("write request");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).expect("read answer");
        answer
    }

    fn wait_in_thread(
        state: &'static str,
        deadline: Instant,
    ) -> thread::JoinHandle<Result<String, EsiError>> {
        thread::spawn(move || wait_for_code(state, deadline, &AtomicBool::new(false)))
    }

    #[test]
    fn callback_ignores_other_paths_and_returns_the_code() {
        let _guard = port_lock();
        let handle = wait_in_thread(STATE, far_deadline());
        assert!(request("/favicon.ico").starts_with("HTTP/1.1 404"));
        let answer = request(&format!("/eve-means-of-profit?code=ab%2Fc&state={STATE}"));
        assert!(answer.starts_with("HTTP/1.1 200"));
        assert!(answer.contains("Login complete."));
        assert_eq!(handle.join().expect("thread").expect("code"), "ab/c");
        assert_port_free();
    }

    #[test]
    fn callback_refuses_another_state() {
        let _guard = port_lock();
        let handle = wait_in_thread(STATE, far_deadline());
        let answer = request("/eve-means-of-profit?code=x&state=BBBBBBBBBBBBBBBBBBBBBB");
        assert!(answer.starts_with("HTTP/1.1 400"));
        assert!(matches!(
            handle.join().expect("thread"),
            Err(EsiError::StateMismatch)
        ));
        assert_port_free();
    }

    #[test]
    fn callback_reports_the_player_cancelling() {
        let _guard = port_lock();
        let handle = wait_in_thread(STATE, far_deadline());
        let answer =
            request("/eve-means-of-profit?error=access_denied&error_description=User%20cancelled");
        assert!(answer.starts_with("HTTP/1.1 400"));
        assert!(matches!(
            handle.join().expect("thread"),
            Err(EsiError::Denied(text)) if text == "User cancelled"
        ));
        assert_port_free();
    }

    #[test]
    fn callback_stops_soon_after_cancel() {
        let _guard = port_lock();
        let cancel = Arc::new(AtomicBool::new(false));
        let handle = thread::spawn({
            let cancel = Arc::clone(&cancel);
            move || {
                (
                    wait_for_code(STATE, far_deadline(), &cancel),
                    Instant::now(),
                )
            }
        });
        sleep(Duration::from_millis(100));
        let cancelled_at = Instant::now();
        cancel.store(true, Ordering::SeqCst);
        let (result, returned_at) = handle.join().expect("thread");
        assert!(matches!(result, Err(EsiError::Cancelled)));
        assert!(returned_at.duration_since(cancelled_at) < Duration::from_millis(200));
        assert_port_free();
    }

    #[test]
    fn callback_times_out_without_an_answer() {
        let _guard = port_lock();
        let deadline = Instant::now() + Duration::from_millis(200);
        let result = wait_for_code(STATE, deadline, &AtomicBool::new(false));
        assert!(matches!(result, Err(EsiError::TimedOut)));
        assert_port_free();
    }

    #[test]
    fn callback_reports_a_port_that_is_taken() {
        let _guard = port_lock();
        let taken = TcpListener::bind(("127.0.0.1", 9376)).expect("hold the port");
        let result = wait_for_code(STATE, far_deadline(), &AtomicBool::new(false));
        assert!(matches!(result, Err(EsiError::PortInUse(9376))));
        drop(taken);
        assert_port_free();
    }
}
