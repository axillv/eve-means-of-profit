//! Order books of player structures, read with a character's docking token.

#![deny(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::fmt;

use mop_esi::error::EsiError;
use mop_esi::layer::Layer;
use mop_esi::token::AccessToken;

use crate::book::{MAX_PAGES, Order, parse_orders};
use crate::error::MarketError;

/// Why a structure's order book could not be read.
#[derive(Debug)]
pub enum StructureError {
    /// ESI answered 403: this character has no docking access to the structure.
    NoAccess { structure_id: u64 },
    /// A page's body was valid JSON but not a valid order list. `page` counts from 1.
    BadPage {
        structure_id: u64,
        page: u32,
        error: MarketError,
    },
    /// Any other ESI failure (network, rate limit, bad x-pages, 404, 5xx, ...).
    Esi(EsiError),
}

impl fmt::Display for StructureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAccess { structure_id } => {
                write!(f, "no docking access to structure {structure_id}")
            }
            Self::BadPage {
                structure_id,
                page,
                error,
            } => write!(
                f,
                "structure {structure_id} order page {page} is unreadable: {error}"
            ),
            Self::Esi(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for StructureError {}

/// Reads every page of a structure's order book through the shared layer with `token`.
///
/// EVE leaves the solar system out of a structure's orders, so the caller passes in the
/// structure's `system`, which is put on every order before the page is parsed.
pub fn fetch_structure_orders(
    layer: &mut Layer<'_>,
    now: i64,
    structure_id: u64,
    system: u32,
    token: &AccessToken,
) -> Result<Vec<Order>, StructureError> {
    let route = format!("/markets/structures/{structure_id}/");
    let answers = layer
        .all_pages(now, &route, Some(token), "market/structures", MAX_PAGES)
        .map_err(|error| {
            if matches!(error, EsiError::Forbidden { .. }) {
                StructureError::NoAccess { structure_id }
            } else {
                StructureError::Esi(error)
            }
        })?;
    let mut orders = Vec::new();
    for (page, mut answer) in (1u32..).zip(answers) {
        if let Some(items) = answer.body.as_array_mut() {
            for item in items {
                if let Some(object) = item.as_object_mut() {
                    object.insert("system_id".to_owned(), serde_json::Value::from(system));
                }
            }
        }
        // `Value`'s `Display` always writes JSON, so reserialising cannot fail.
        let parsed =
            parse_orders(&answer.body.to_string()).map_err(|error| StructureError::BadPage {
                structure_id,
                page,
                error,
            })?;
        orders.extend(parsed);
    }
    Ok(orders)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use mop_core::money::Money;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::layer::Layer;
    use mop_esi::token::AccessToken;

    use super::*;
    use crate::book::{Order, Range};
    use crate::error::MarketError;

    const NOW: i64 = 1_800_000_000;
    const STRUCTURE: u64 = 1_000_000_000_001;
    const SYSTEM: u32 = 30_002_053;
    const PAGE_1: &str = r#"[{"duration":90,"is_buy_order":false,"issued":"2026-12-19T10:00:00Z","location_id":1000000000001,"min_volume":1,"order_id":11,"price":5.50,"range":"station","type_id":34,"volume_remain":100,"volume_total":500}]"#;
    const PAGE_2: &str = r#"[{"duration":90,"is_buy_order":true,"issued":"2026-12-19T10:00:00Z","location_id":1000000000001,"min_volume":1,"order_id":12,"price":4.25,"range":"region","type_id":35,"volume_remain":250,"volume_total":400}]"#;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A fake ESI: answers from a queue and records every request the layer sends.
    #[derive(Clone, Default)]
    struct Fake {
        replies: Arc<Mutex<VecDeque<HttpResponse>>>,
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl Fake {
        fn new(replies: Vec<HttpResponse>) -> Self {
            Self {
                replies: Arc::new(Mutex::new(replies.into())),
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> Vec<HttpRequest> {
            locked(&self.calls).clone()
        }
    }

    impl Http for Fake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            locked(&self.replies)
                .pop_front()
                .ok_or_else(|| EsiError::Network("no answer in the test".to_owned()))
        }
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

    fn fetch(
        replies: Vec<HttpResponse>,
    ) -> (Result<Vec<Order>, StructureError>, Fake, tempfile::TempDir) {
        let fake = Fake::new(replies);
        let dir = tempfile::tempdir().expect("dir");
        let mut layer = Layer::open(dir.path(), &fake).expect("open");
        let token = AccessToken::new("secret");
        let result = fetch_structure_orders(&mut layer, NOW, STRUCTURE, SYSTEM, &token);
        (result, fake, dir)
    }

    fn fixture() -> Vec<HttpResponse> {
        vec![
            reply(200, &[("x-pages", "2")], PAGE_1),
            reply(200, &[], PAGE_2),
        ]
    }

    fn has_header(call: &HttpRequest, name: &str, value: &str) -> bool {
        call.headers
            .iter()
            .any(|(key, found)| key == name && found == value)
    }

    #[test]
    fn every_page_is_fetched_with_the_token_and_orders_keep_page_order() {
        let (result, fake, _dir) = fetch(fixture());
        let orders = result.expect("two pages");
        let ids: Vec<u64> = orders.iter().map(|order| order.order_id).collect();
        assert_eq!(ids, [11, 12]);

        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0].url,
            "https://esi.evetech.net/markets/structures/1000000000001/?page=1"
        );
        assert_eq!(
            calls[1].url,
            "https://esi.evetech.net/markets/structures/1000000000001/?page=2"
        );
        assert!(has_header(&calls[0], "Authorization", "Bearer secret"));
        assert!(has_header(&calls[1], "Authorization", "Bearer secret"));
    }

    #[test]
    fn parsed_orders_match_the_fixture() {
        let (result, _fake, _dir) = fetch(fixture());
        let orders = result.expect("two pages");
        assert_eq!(
            orders,
            vec![
                Order {
                    order_id: 11,
                    type_id: 34,
                    location_id: STRUCTURE,
                    system_id: 30_002_053,
                    is_buy: false,
                    price: Money::parse_isk("5.50").expect("price"),
                    volume_remain: 100,
                    range: Range::Station,
                },
                Order {
                    order_id: 12,
                    type_id: 35,
                    location_id: STRUCTURE,
                    system_id: 30_002_053,
                    is_buy: true,
                    price: Money::parse_isk("4.25").expect("price"),
                    volume_remain: 250,
                    range: Range::Region,
                },
            ]
        );
    }

    #[test]
    fn no_docking_access_is_reported_separately() {
        let (result, _fake, _dir) = fetch(vec![reply(403, &[], "")]);
        let error = result.expect_err("forbidden");
        assert!(matches!(
            error,
            StructureError::NoAccess { structure_id } if structure_id == STRUCTURE
        ));
        assert_eq!(
            error.to_string(),
            "no docking access to structure 1000000000001"
        );
    }

    #[test]
    fn a_bad_order_on_page_two_names_the_page() {
        let bad_page = r#"[{"duration":90,"is_buy_order":false,"issued":"2026-12-19T10:00:00Z","location_id":1000000000001,"min_volume":1,"order_id":42,"price":478.60001,"range":"region","type_id":34,"volume_remain":5,"volume_total":500}]"#;
        let (result, _fake, _dir) = fetch(vec![
            reply(200, &[("x-pages", "2")], PAGE_1),
            reply(200, &[], bad_page),
        ]);
        let error = result.expect_err("bad price");
        match &error {
            StructureError::BadPage {
                structure_id,
                page,
                error,
            } => {
                assert_eq!(*structure_id, STRUCTURE);
                assert_eq!(*page, 2);
                assert_eq!(
                    *error,
                    MarketError::BadPrice {
                        order_id: 42,
                        text: "478.60001".to_owned(),
                    }
                );
            }
            other @ (StructureError::NoAccess { .. } | StructureError::Esi(_)) => {
                panic!("expected a bad page, got {other:?}")
            }
        }
        assert_eq!(
            error.to_string(),
            "structure 1000000000001 order page 2 is unreadable: order 42 has an unreadable price \"478.60001\""
        );
    }

    #[test]
    fn a_non_array_body_on_page_one_is_a_bad_page() {
        let (result, _fake, _dir) = fetch(vec![reply(200, &[], r#"{"error":"x"}"#)]);
        let error = result.expect_err("not an order list");
        match &error {
            StructureError::BadPage {
                structure_id,
                page,
                error,
            } => {
                assert_eq!(*structure_id, STRUCTURE);
                assert_eq!(*page, 1);
                assert!(matches!(error, MarketError::Json(_)));
            }
            other @ (StructureError::NoAccess { .. } | StructureError::Esi(_)) => {
                panic!("expected a bad page, got {other:?}")
            }
        }
    }

    #[test]
    fn other_esi_failures_pass_through() {
        let (result, _fake, _dir) = fetch(vec![reply(503, &[], "")]);
        let error = result.expect_err("server error");
        assert!(matches!(error, StructureError::Esi(EsiError::Server(503))));
        assert_eq!(
            error.to_string(),
            "EVE's login server failed with status 503"
        );
    }

    #[test]
    fn an_empty_book_is_an_empty_list() {
        let (result, _fake, _dir) = fetch(vec![reply(200, &[], "[]")]);
        assert_eq!(result.expect("empty").len(), 0);
    }
}
