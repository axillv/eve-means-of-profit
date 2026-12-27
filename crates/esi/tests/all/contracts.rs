//! Contracts against a scripted EVE: canned answers by path, a fixed clock.

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use mop_core::contracts::{
        Availability, Bid, Contract, ContractItem, ContractItems, ContractKind, ContractStatus,
    };
    use mop_core::money::Money;
    use mop_core::volume::Volume;
    use mop_esi::character_data::{CharacterData, Fetched};
    use mop_esi::contracts::read_contracts;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::layer::{BASE_URL, Layer};
    use mop_esi::saved::{load_character, save_character};
    use mop_esi::token::AccessToken;
    use serde_json::{Value, json};
    use tempfile::TempDir;

    const CHARACTER: u64 = 90_000_001;
    const NOW: i64 = 1_792_404_100;
    const LIST: &str = "/characters/90000001/contracts?page=1";
    const MODIFIED: &str = "Mon, 19 Oct 2026 10:00:00 GMT";
    const EXPIRES: &str = "Mon, 19 Oct 2026 10:05:00 GMT";
    const AFTER: i64 = NOW + 600;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers by path, in the order given for that path, and records every path asked.
    #[derive(Default)]
    struct Fake {
        replies: Arc<Mutex<BTreeMap<String, VecDeque<HttpResponse>>>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl Fake {
        fn answer(&self, path: &str, status: u16, body: &Value) {
            self.answer_with(path, status, &[], body);
        }

        fn answer_with(&self, path: &str, status: u16, extra: &[(&str, &str)], body: &Value) {
            let mut headers = vec![("last-modified", MODIFIED), ("expires", EXPIRES)];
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

        /// The paths asked since the last call.
        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut *locked(&self.calls))
        }
    }

    impl Http for Fake {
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

    fn read(
        dir: &TempDir,
        fake: &Fake,
        held: &[Contract],
        now: i64,
    ) -> Result<Fetched<Vec<Contract>>, EsiError> {
        let mut layer = Layer::open(dir.path(), fake)?;
        read_contracts(
            &mut layer,
            &AccessToken::new("TOKEN-SECRET-0001"),
            CHARACTER,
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
            "issuer_id": CHARACTER,
            "status": status,
            "type": kind,
        })
    }

    fn with(mut row: Value, fields: &Value) -> Value {
        for (key, value) in fields.as_object().expect("fields") {
            row[key] = value.clone();
        }
        row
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

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("test amount")
    }

    #[test]
    fn every_field_of_a_courier_and_a_sale_is_read() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        // The sum as EVE sends it, with the noise of adding floats.
        let float_noise: Value = serde_json::from_str("10100.600000000001").expect("a number");
        let courier = with(
            row(201, "courier", "in_progress"),
            &json!({
                "acceptor_id": 90_000_002, "assignee_id": 98_000_009, "availability": "corporation",
                "collateral": 210_000_000.0, "date_accepted": "2026-10-19T09:40:00Z",
                "days_to_complete": 3, "end_location_id": 60_008_494, "reward": 5_000_000.55,
                "start_location_id": 60_003_760, "title": "Gila", "volume": float_noise
            }),
        );
        let sale = with(
            row(202, "item_exchange", "outstanding"),
            &json!({"price": 240_000_000.0, "title": "", "buyout": null}),
        );
        fake.answer(LIST, 200, &json!([courier, sale]));
        fake.answer(&items_path(202), 200, &gila());
        let read = read(&dir, &fake, &[], NOW).expect("contracts");
        let blank = Contract {
            contract_id: 0,
            kind: ContractKind::Courier,
            status: ContractStatus::InProgress,
            availability: Availability::Public,
            issuer_id: 90_000_001,
            issuer_corporation_id: 98_000_001,
            assignee_id: 0,
            acceptor_id: 0,
            for_corporation: false,
            title: None,
            price: None,
            reward: None,
            collateral: None,
            buyout: None,
            volume: None,
            days_to_complete: None,
            start_location_id: None,
            end_location_id: None,
            issued: 1_792_402_200,
            expires: 1_793_611_800,
            accepted: None,
            completed: None,
            last_open: Some(1_792_404_000),
            items: ContractItems::NotGiven,
            bids: Vec::new(),
            bids_final: false,
        };
        assert_eq!(
            read.data,
            vec![
                Contract {
                    contract_id: 201,
                    availability: Availability::Corporation,
                    assignee_id: 98_000_009,
                    acceptor_id: 90_000_002,
                    title: Some("Gila".to_owned()),
                    reward: Some(isk("5,000,000.55")),
                    collateral: Some(isk("210,000,000.00")),
                    volume: Some(Volume::from_ten_thousandths(101_006_000)),
                    days_to_complete: Some(3),
                    start_location_id: Some(60_003_760),
                    end_location_id: Some(60_008_494),
                    accepted: Some(1_792_402_800),
                    ..blank.clone()
                },
                Contract {
                    contract_id: 202,
                    kind: ContractKind::ItemExchange,
                    status: ContractStatus::Outstanding,
                    price: Some(isk("240,000,000.00")),
                    items: ContractItems::Read(vec![ContractItem {
                        record_id: 5_001,
                        type_id: 17_715,
                        quantity: 1,
                        raw_quantity: Some(-1),
                        singleton: true,
                        included: true,
                    }]),
                    ..blank
                },
            ]
        );
        assert_eq!(read.last_modified, Some(1_792_404_000));
        assert_eq!(read.expires, Some(1_792_404_300));
        assert_eq!(fake.asked(), [LIST.to_owned(), items_path(202)]);
    }

    #[test]
    fn items_are_asked_for_once_and_a_new_state_keeps_them() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        fake.answer(
            LIST,
            200,
            &json!([row(202, "item_exchange", "outstanding")]),
        );
        fake.answer(&items_path(202), 200, &gila());
        let first = read(&dir, &fake, &[], NOW).expect("first");
        fake.asked();
        let sold = with(
            row(202, "item_exchange", "finished"),
            &json!({"acceptor_id": 90_000_002, "date_completed": "2026-10-19T10:06:00Z"}),
        );
        fake.answer(LIST, 200, &json!([sold]));
        let second = read(&dir, &fake, &first.data, AFTER).expect("second");
        assert_eq!(fake.asked(), [LIST]);
        let contract = second.data.first().expect("the contract");
        assert_eq!(contract.status, ContractStatus::Finished);
        assert_eq!(contract.acceptor_id, 90_000_002);
        assert_eq!(contract.items.list().len(), 1);
        assert_eq!(
            contract.last_open,
            Some(1_792_404_000),
            "the time it was last listed as open stays"
        );
    }

    #[test]
    fn bids_are_read_until_the_auction_has_ended() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        let bid = |id: i64, amount: f64| {
            json!({"amount": amount, "bid_id": id, "bidder_id": 90_000_002,
                "date_bid": "2026-10-19T09:35:00Z"})
        };
        fake.answer(LIST, 200, &json!([row(203, "auction", "outstanding")]));
        fake.answer(&items_path(203), 200, &gila());
        fake.answer(&bids_path(203), 200, &json!([bid(1, 150_000_000.0)]));
        let open = read(&dir, &fake, &[], NOW).expect("open");
        let first = open.data.first().expect("auction");
        assert_eq!(
            first.bids,
            vec![Bid {
                bid_id: 1,
                bidder_id: 90_000_002,
                amount: isk("150,000,000.00"),
                at: 1_792_402_500,
            }]
        );
        assert!(!first.bids_final);
        fake.answer(LIST, 200, &json!([row(203, "auction", "finished")]));
        fake.answer(
            &bids_path(203),
            200,
            &json!([bid(1, 150_000_000.0), bid(2, 171_000_000.0)]),
        );
        let ended = read(&dir, &fake, &open.data, AFTER).expect("ended");
        let last = ended.data.first().expect("auction");
        assert_eq!(last.asking(), Some(isk("171,000,000.00")));
        assert!(last.bids_final);
        fake.asked();
        fake.answer(LIST, 200, &json!([row(203, "auction", "finished")]));
        read(&dir, &fake, &ended.data, AFTER + 600).expect("again");
        assert_eq!(fake.asked(), [LIST], "final bids are not asked for again");
    }

    #[test]
    fn a_rate_limit_part_way_keeps_the_list_and_the_next_refresh_goes_on() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        let list = json!([
            row(1, "item_exchange", "finished"),
            row(2, "item_exchange", "outstanding"),
        ]);
        fake.answer(LIST, 200, &list);
        fake.answer(&items_path(2), 200, &gila());
        fake.answer_with(&items_path(1), 429, &[("retry-after", "60")], &json!({}));
        let first = read(&dir, &fake, &[], NOW).expect("the list still comes back");
        assert_eq!(
            fake.asked(),
            [LIST.to_owned(), items_path(2), items_path(1)],
            "open contracts go first"
        );
        assert_eq!(first.data[0].items, ContractItems::Unread);
        assert_eq!(first.data[1].items.list().len(), 1);
        fake.answer(LIST, 200, &list);
        fake.answer(&items_path(1), 200, &gila());
        let second = read(&dir, &fake, &first.data, AFTER).expect("second");
        assert_eq!(fake.asked(), [LIST.to_owned(), items_path(1)]);
        assert_eq!(second.data[0].items.list().len(), 1);
    }

    #[test]
    fn a_contract_eve_cannot_open_does_not_hold_up_the_others() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        fake.answer(
            LIST,
            200,
            &json!([
                row(1, "item_exchange", "outstanding"),
                row(2, "item_exchange", "finished"),
            ]),
        );
        fake.answer(&items_path(1), 500, &json!({}));
        fake.answer(&items_path(2), 200, &gila());
        let read = read(&dir, &fake, &[], NOW).expect("contracts");
        assert_eq!(read.data[0].items, ContractItems::Unread);
        assert_eq!(read.data[1].items.list().len(), 1);
    }

    #[test]
    fn eve_failing_on_everything_ends_the_refresh_early() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        let rows: Vec<Value> = (1..=30)
            .map(|id| row(id, "item_exchange", "finished"))
            .collect();
        fake.answer(LIST, 200, &json!(rows));
        for id in 1..=30 {
            fake.answer(&items_path(id), 503, &json!({}));
        }
        let read = read(&dir, &fake, &[], NOW).expect("the list still comes back");
        assert_eq!(read.data.len(), 30);
        assert_eq!(fake.asked().len(), 12, "the list and eleven tries");
    }

    #[test]
    fn items_stay_out_of_the_shared_cache_file() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        fake.answer(LIST, 200, &json!([row(1, "item_exchange", "finished")]));
        fake.answer(&items_path(1), 200, &gila());
        read(&dir, &fake, &[], NOW).expect("contracts");
        let cache = std::fs::read_to_string(dir.path().join("esi-http.json")).expect("the cache");
        assert!(cache.contains("/contracts?page=1") && !cache.contains("/items"));
    }

    #[test]
    fn refused_items_are_asked_again_only_while_the_contract_is_open() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        let list = json!([
            row(1, "item_exchange", "outstanding"),
            row(2, "item_exchange", "deleted"),
        ]);
        fake.answer(LIST, 200, &list);
        fake.answer(&items_path(1), 404, &json!({}));
        fake.answer(&items_path(2), 404, &json!({}));
        let read = read(&dir, &fake, &[], NOW).expect("contracts");
        assert_eq!(read.data[0].items, ContractItems::Unread);
        assert_eq!(read.data[1].items, ContractItems::NotGiven);
    }

    #[test]
    fn one_refresh_asks_for_at_most_200_contracts() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        let rows: Vec<Value> = (1..=203)
            .map(|id| row(id, "item_exchange", "finished"))
            .collect();
        fake.answer(LIST, 200, &json!(rows));
        for id in 1..=203 {
            fake.answer(&items_path(id), 200, &gila());
        }
        let read = read(&dir, &fake, &[], NOW).expect("contracts");
        let unread = read
            .data
            .iter()
            .filter(|contract| contract.items == ContractItems::Unread)
            .count();
        assert_eq!((read.data.len(), unread), (203, 3));
        assert_eq!(fake.asked().len(), 201);
    }

    #[test]
    fn pages_are_joined_and_a_repeated_contract_is_kept_once() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        fake.answer_with(
            LIST,
            200,
            &[("x-pages", "2")],
            &json!([row(1, "courier", "finished"), row(2, "courier", "finished")]),
        );
        fake.answer(
            "/characters/90000001/contracts?page=2",
            200,
            &json!([row(2, "courier", "finished"), row(3, "courier", "finished")]),
        );
        let read = read(&dir, &fake, &[], NOW).expect("contracts");
        let ids: Vec<i64> = read.data.iter().map(|found| found.contract_id).collect();
        assert_eq!(ids, [1, 2, 3]);
    }

    #[test]
    fn a_state_eve_never_uses_and_a_negative_price_are_refused() {
        for bad in [
            row(1, "courier", "lost"),
            with(row(1, "courier", "finished"), &json!({"price": -1.0})),
        ] {
            let dir = TempDir::new().expect("dir");
            let fake = Fake::default();
            fake.answer(LIST, 200, &json!([bad]));
            assert!(matches!(
                read(&dir, &fake, &[], NOW),
                Err(EsiError::BadData { .. })
            ));
        }
    }

    #[test]
    fn saved_contracts_load_back_equal_and_an_older_file_has_none() {
        let dir = TempDir::new().expect("dir");
        let fake = Fake::default();
        let auction = with(
            row(203, "auction", "outstanding"),
            &json!({"price": 150_000_000.0, "buyout": 260_000_000.0, "volume": 101_000.0}),
        );
        fake.answer(LIST, 200, &json!([auction, row(201, "courier", "failed")]));
        fake.answer(&items_path(203), 200, &gila());
        fake.answer(
            &bids_path(203),
            200,
            &json!([{"amount": 151_000_000.0, "bid_id": 1, "bidder_id": 90_000_002,
                "date_bid": "2026-10-19T09:35:00Z"}]),
        );
        let mut data = CharacterData::new(CHARACTER);
        data.contracts = Some(read(&dir, &fake, &[], NOW).expect("contracts"));
        save_character(dir.path(), &data).expect("save");
        assert_eq!(
            load_character(dir.path(), CHARACTER).expect("load"),
            Some(data)
        );
        std::fs::write(
            dir.path().join("data-90000001.json"),
            r#"{"version":1,"character_id":90000001,"assets":null,"orders":null,"jobs":null,"wallet":null}"#,
        )
        .expect("older file");
        assert_eq!(
            load_character(dir.path(), CHARACTER).expect("load older"),
            Some(CharacterData::new(CHARACTER))
        );
    }
}
