//! Tests for contract list retries, bid failure limits and per-character permissions.

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use mop_core::contracts::Contract;
    use mop_esi::auth::{Auth, TOKEN_URL};
    use mop_esi::character_data::{CharacterData, Fetched, Kind, Refreshed, refresh_all};
    use mop_esi::characters::{Character, CharacterList, Login};
    use mop_esi::contracts::read_contracts;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::layer::{BASE_URL, Layer};
    use mop_esi::permissions;
    use mop_esi::secrets::{FileStore, SecretStore, Secrets};
    use mop_esi::token::{AccessToken, RefreshToken};
    use serde_json::{Value, json};
    use tempfile::TempDir;

    const CHARACTER: u64 = 2_112_625_428;
    const OTHER: u64 = 95_465_499;
    const CONTRACTS_CHARACTER: u64 = 90_000_001;
    const NOW: i64 = 1_792_404_100;
    const LIST: &str = "/characters/90000001/contracts?page=1";
    const LIST_PAGE_TWO: &str = "/characters/90000001/contracts?page=2";
    const MODIFIED: &str = "Mon, 19 Oct 2026 10:00:00 GMT";
    const MODIFIED_LATER: &str = "Mon, 19 Oct 2026 10:00:05 GMT";
    const EXPIRES: &str = "Mon, 19 Oct 2026 10:05:00 GMT";

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reply(status: u16, headers: &[(&str, &str)], body: &str) -> HttpResponse {
        HttpResponse {
            status,
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            body: body.as_bytes().to_vec(),
        }
    }

    /// Answers by path, in the order given for that path, and records every path asked.
    #[derive(Default)]
    struct ByPathFake {
        replies: Arc<Mutex<BTreeMap<String, VecDeque<HttpResponse>>>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl ByPathFake {
        fn answer(&self, path: &str, status: u16, body: &Value) {
            self.answer_with(path, status, &[], body);
        }

        fn answer_with(&self, path: &str, status: u16, extra: &[(&str, &str)], body: &Value) {
            let mut headers: Vec<(&str, &str)> = Vec::new();
            if !extra.iter().any(|(name, _)| *name == "last-modified") {
                headers.push(("last-modified", MODIFIED));
            }
            if !extra.iter().any(|(name, _)| *name == "expires") {
                headers.push(("expires", EXPIRES));
            }
            headers.extend_from_slice(extra);
            locked(&self.replies)
                .entry(path.to_owned())
                .or_default()
                .push_back(HttpResponse {
                    status,
                    headers: headers
                        .iter()
                        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                        .collect(),
                    body: body.to_string().into_bytes(),
                });
        }

        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut *locked(&self.calls))
        }
    }

    impl Http for ByPathFake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            let path = request
                .url
                .strip_prefix(BASE_URL)
                .unwrap_or(&request.url)
                .to_owned();
            locked(&self.calls).push(path.clone());
            locked(&self.replies)
                .get_mut(&path)
                .and_then(VecDeque::pop_front)
                .ok_or_else(|| EsiError::Network(format!("no canned answer for {path}")))
        }
    }

    /// Answers from a queue and records every request. Token requests are answered apart from the queue.
    #[derive(Clone, Default)]
    struct FakeHttp {
        replies: Arc<Mutex<VecDeque<HttpResponse>>>,
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl FakeHttp {
        fn with(replies: Vec<HttpResponse>) -> Self {
            Self {
                replies: Arc::new(Mutex::new(replies.into())),
                calls: Arc::default(),
            }
        }

        fn esi_calls(&self) -> Vec<HttpRequest> {
            locked(&self.calls)
                .iter()
                .filter(|request| request.url.starts_with(BASE_URL))
                .cloned()
                .collect()
        }
    }

    impl Http for FakeHttp {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            if request.url.starts_with(TOKEN_URL) {
                let body = json!({
                    "access_token": "TOKEN",
                    "expires_in": 1199,
                    "token_type": "Bearer",
                    "refresh_token": "REFRESH-2",
                });
                return Ok(reply(200, &[], &body.to_string()));
            }
            locked(&self.replies)
                .pop_front()
                .ok_or_else(|| EsiError::Network("no canned answer".to_owned()))
        }
    }

    fn read(
        dir: &TempDir,
        fake: &ByPathFake,
        held: &[Contract],
        now: i64,
    ) -> Result<Fetched<Vec<Contract>>, EsiError> {
        let mut layer = Layer::open(dir.path(), fake)?;
        read_contracts(
            &mut layer,
            &AccessToken::new("TOKEN-SECRET-0001"),
            CONTRACTS_CHARACTER,
            held,
            now,
        )
    }

    fn row(id: i64, kind: &str, status: &str) -> Value {
        json!({
            "acceptor_id": 0,
            "assignee_id": 0,
            "availability": "public",
            "contract_id": id,
            "date_expired": "2026-11-02T09:30:00Z",
            "date_issued": "2026-10-19T09:30:00Z",
            "for_corporation": false,
            "issuer_corporation_id": 98_000_001,
            "issuer_id": CONTRACTS_CHARACTER,
            "status": status,
            "type": kind,
        })
    }

    fn items_path(id: i64) -> String {
        format!("/characters/90000001/contracts/{id}/items")
    }

    fn bids_path(id: i64) -> String {
        format!("/characters/90000001/contracts/{id}/bids")
    }

    fn gila() -> Value {
        json!([{
            "is_included": true, "is_singleton": true, "quantity": 1, "raw_quantity": -1,
            "record_id": 5_001, "type_id": 17_715
        }])
    }

    #[test]
    fn contract_pages_that_changed_are_joined_from_a_second_run() {
        let dir = TempDir::new().expect("dir");
        let fake = ByPathFake::default();
        // First run: page 2 was written after page 1.
        fake.answer_with(
            LIST,
            200,
            &[("x-pages", "2")],
            &json!([row(1, "courier", "finished")]),
        );
        fake.answer_with(
            LIST_PAGE_TWO,
            200,
            &[("last-modified", MODIFIED_LATER)],
            &json!([row(2, "courier", "finished")]),
        );
        // Second run: both pages are from the same moment.
        fake.answer_with(
            LIST,
            200,
            &[("x-pages", "2")],
            &json!([row(1, "courier", "finished")]),
        );
        fake.answer_with(
            LIST_PAGE_TWO,
            200,
            &[],
            &json!([row(2, "courier", "finished")]),
        );

        let got = read(&dir, &fake, &[], NOW).expect("contracts after a retry");
        let ids: Vec<i64> = got
            .data
            .iter()
            .map(|contract| contract.contract_id)
            .collect();
        assert_eq!(ids, vec![1, 2]);
        assert_eq!(
            fake.asked(),
            vec![
                LIST.to_owned(),
                LIST_PAGE_TWO.to_owned(),
                LIST.to_owned(),
                LIST_PAGE_TWO.to_owned(),
            ]
        );
    }

    #[test]
    fn more_than_ten_unusable_bid_answers_end_the_refresh() {
        let dir = TempDir::new().expect("dir");
        let fake = ByPathFake::default();
        let rows: Vec<Value> = (1..=30).map(|id| row(id, "auction", "finished")).collect();
        fake.answer(LIST, 200, &json!(rows));
        for id in 1..=30 {
            fake.answer(&items_path(id), 200, &gila());
            fake.answer(&bids_path(id), 503, &json!({}));
        }

        let got = read(&dir, &fake, &[], NOW).expect("the list still comes back");
        assert_eq!(got.data.len(), 30);
        assert_eq!(
            fake.asked().len(),
            23,
            "the list, then ten skipped bids and the one that stopped"
        );
    }

    fn auth_with_scopes(
        dir: &TempDir,
        fake: FakeHttp,
        character_scopes: &[&str],
        other_scopes: &[&str],
    ) -> Auth {
        for id in [CHARACTER, OTHER] {
            FileStore::new(dir.path())
                .set(id, &RefreshToken::new("REFRESH-1"))
                .expect("store token");
        }
        let mut list = CharacterList::open(dir.path()).expect("open list");
        for (id, scopes) in [(CHARACTER, character_scopes), (OTHER, other_scopes)] {
            list.upsert(Character {
                id,
                name: format!("Pilot {id}"),
                scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
                added_at: NOW,
                login: Login::Ok,
            })
            .expect("add character");
        }
        let secrets = Secrets {
            store: Box::new(FileStore::new(dir.path())),
            fallback: None,
        };
        Auth::open(dir.path(), Box::new(fake), secrets, "client-id").expect("open auth")
    }

    #[test]
    fn refresh_all_checks_the_permissions_of_the_data_owner() {
        let dir = TempDir::new().expect("temp dir");
        let fake = FakeHttp::with(vec![reply(200, &[], "[]"), reply(200, &[], "10.5")]);
        let observer = fake.clone();
        let mut auth =
            auth_with_scopes(&dir, fake, &[permissions::ASSETS, permissions::WALLET], &[]);
        let mut data = CharacterData::new(CHARACTER);
        let mut layer = Layer::open(dir.path(), &observer).expect("open layer");

        let results = refresh_all(&mut data, &mut auth, &mut layer, NOW);
        let kinds: Vec<Kind> = results.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, Kind::ALL);
        let outcomes: Vec<&Result<Refreshed, EsiError>> =
            results.iter().map(|(_, result)| result).collect();
        assert!(matches!(outcomes[0], Ok(Refreshed::Fetched)));
        assert!(matches!(
            outcomes[1],
            Err(EsiError::NoPermission { permission }) if *permission == "Market orders"
        ));
        assert!(matches!(
            outcomes[2],
            Err(EsiError::NoPermission { permission }) if *permission == "Jobs"
        ));
        assert!(matches!(outcomes[3], Ok(Refreshed::Fetched)));
        assert!(matches!(
            outcomes[4],
            Err(EsiError::NoPermission { permission }) if *permission == "Contracts"
        ));
        assert_eq!(observer.esi_calls().len(), 2);
    }
}
