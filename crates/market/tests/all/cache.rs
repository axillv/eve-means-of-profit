//! Order books against a replayed ESI: which requests are made, when, and what the layer keeps.

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, UNIX_EPOCH};

    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse as EsiResponse, Method};
    use mop_esi::layer::{COMPATIBILITY_DATE, Layer};
    use mop_market::book::{FetchedOrders, fetch_orders};
    use serde_json::Value;
    use tempfile::TempDir;

    const FIXTURE: &str = include_str!("../fixtures/orders-10000002-11481.json");
    const ETAG: &str = "\"ad32a46fbc7c5240cbbcf87775dac0d2396d06091883b20aa5f123cb\"";
    const REGION: u32 = 10_000_002;
    const TYPE: u32 = 11_481;
    const T0: i64 = 1_000_000;
    const PAGE_1: &str = "/markets/10000002/orders/?type_id=11481&order_type=all&page=1";

    type Reply = Result<EsiResponse, EsiError>;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers from a queue, in order, and records every request. Clones share both.
    #[derive(Clone, Default)]
    struct Script {
        replies: Arc<Mutex<VecDeque<EsiResponse>>>,
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl Script {
        fn with(replies: impl IntoIterator<Item = Reply>) -> Self {
            let script = Self::default();
            locked(&script.replies).extend(
                replies
                    .into_iter()
                    .map(|reply| reply.expect("scripted reply")),
            );
            script
        }

        fn calls(&self) -> Vec<HttpRequest> {
            locked(&self.calls).clone()
        }
    }

    impl Http for Script {
        fn send(&self, request: &HttpRequest) -> Result<EsiResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            locked(&self.replies)
                .pop_front()
                .ok_or_else(|| EsiError::Network("no reply scripted".to_owned()))
        }
    }

    fn http_date(at: i64) -> String {
        let secs = u64::try_from(at).expect("test times are after 1970");
        httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(secs))
    }

    fn url(page: u32) -> String {
        format!(
            "https://esi.evetech.net/markets/10000002/orders/?type_id=11481&order_type=all&page={page}"
        )
    }

    fn reply(status: u16, headers: &[(&str, &str)], body: &str) -> EsiResponse {
        EsiResponse {
            status,
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            body: body.as_bytes().to_vec(),
        }
    }

    /// A 200 from `at`, expiring five minutes later as ESI's answers do.
    fn ok(at: i64, body: &str) -> EsiResponse {
        reply(
            200,
            &[
                ("etag", ETAG),
                ("last-modified", &http_date(at)),
                ("expires", &http_date(at + 300)),
            ],
            body,
        )
    }

    /// A 200 that names `pages` pages.
    fn paged(at: i64, body: &str, pages: u32) -> EsiResponse {
        let count = pages.to_string();
        reply(
            200,
            &[
                ("etag", ETAG),
                ("last-modified", &http_date(at)),
                ("expires", &http_date(at + 300)),
                ("x-pages", &count),
            ],
            body,
        )
    }

    /// A 304 named with the dates EVE sends again on a revalidation.
    fn not_modified(at: i64) -> EsiResponse {
        reply(
            304,
            &[
                ("last-modified", &http_date(at)),
                ("expires", &http_date(at + 300)),
            ],
            "",
        )
    }

    fn status(code: u16) -> EsiResponse {
        reply(code, &[], "")
    }

    fn one_order(order_id: u64) -> String {
        format!(
            r#"[{{"order_id":{order_id},"type_id":11481,"location_id":60003760,"system_id":30000142,"is_buy_order":false,"price":478.6,"volume_remain":5,"range":"region"}}]"#
        )
    }

    fn paged_replies(pages: u32) -> Vec<Reply> {
        (1..=pages)
            .map(|page| Ok(paged(T0, &one_order(u64::from(page)), pages)))
            .collect()
    }

    /// The layer's state file, parsed so the assertions do not depend on its formatting.
    fn state(dir: &TempDir) -> Option<Value> {
        let bytes = fs::read(dir.path().join("esi-http.json")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Page 1 as the layer holds it, or `None` when nothing was stored for it.
    fn page_one(dir: &TempDir) -> Option<Value> {
        let entry = state(dir)?["entries"][PAGE_1].clone();
        (!entry.is_null()).then_some(entry)
    }

    fn page_one_last_modified(dir: &TempDir) -> Option<i64> {
        page_one(dir)?.get("last_modified")?.as_i64()
    }

    /// Whether the stored page-1 body holds the same orders as `expected`.
    fn body_is(dir: &TempDir, expected: &str) -> bool {
        let Some(entry) = page_one(dir) else {
            return false;
        };
        let Some(body) = entry["body"].as_str() else {
            return false;
        };
        let held: Result<Value, _> = serde_json::from_str(body);
        let wanted: Result<Value, _> = serde_json::from_str(expected);
        match (held, wanted) {
            (Ok(held), Ok(wanted)) => held == wanted,
            _ => false,
        }
    }

    fn has_header(call: &HttpRequest, name: &str, value: &str) -> bool {
        call.headers
            .iter()
            .any(|(key, found)| key == name && found == value)
    }

    /// Every request goes to the expected page with EVE's compatibility date.
    fn assert_head(call: &HttpRequest, page: u32) {
        assert_eq!(call.method, Method::Get);
        assert_eq!(call.url, url(page));
        assert!(has_header(call, "X-Compatibility-Date", COMPATIBILITY_DATE));
    }

    fn fetch(layer: &mut Layer<'_>, at: i64) -> Result<FetchedOrders, EsiError> {
        fetch_orders(layer, at, REGION, TYPE)
    }

    #[test]
    fn nothing_is_cached_before_the_first_book() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with([Ok(ok(T0, FIXTURE))]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");
        assert!(page_one(&dir).is_none());

        let book = fetch(&mut layer, T0).expect("first book");
        assert_eq!(book.orders.len(), 57);
        assert!(!book.from_cache);
        assert_eq!(book.last_modified, T0);
        assert_eq!(script.calls().len(), 1);
        assert_head(&script.calls()[0], 1);
        assert!(body_is(&dir, FIXTURE));
    }

    #[test]
    fn a_fresh_copy_is_served_without_a_request() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with([Ok(ok(T0, FIXTURE))]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");

        let first = fetch(&mut layer, T0).expect("first book");
        assert_eq!(first.orders.len(), 57);
        assert!(!first.from_cache);
        assert_eq!(first.last_modified, T0);
        assert_eq!(script.calls().len(), 1);
        assert_head(&script.calls()[0], 1);
        assert!(body_is(&dir, FIXTURE));

        let again = fetch(&mut layer, T0 + 299).expect("cached book");
        assert!(again.from_cache);
        assert_eq!(again.orders.len(), 57);
        assert_eq!(again.last_modified, T0);
        assert_eq!(script.calls().len(), 1);
        assert!(body_is(&dir, FIXTURE));
    }

    #[test]
    fn an_expired_copy_is_revalidated_and_a_304_keeps_it() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with([Ok(ok(T0, FIXTURE)), Ok(not_modified(T0 + 300))]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");
        let first = fetch(&mut layer, T0).expect("first book");
        assert_eq!(first.orders.len(), 57);

        let revalidated = fetch(&mut layer, T0 + 300).expect("revalidated book");
        assert!(!revalidated.from_cache);
        assert_eq!(revalidated.orders.len(), 57);
        assert_eq!(revalidated.last_modified, T0 + 300);
        assert_eq!(script.calls().len(), 2);
        assert_head(&script.calls()[0], 1);
        assert_head(&script.calls()[1], 1);
        assert!(!has_header(&script.calls()[0], "If-None-Match", ETAG));
        assert!(has_header(&script.calls()[1], "If-None-Match", ETAG));
        assert!(body_is(&dir, FIXTURE));

        let again = fetch(&mut layer, T0 + 599).expect("still fresh");
        assert!(again.from_cache);
        assert_eq!(again.orders.len(), 57);
        assert_eq!(script.calls().len(), 2);

        drop(layer);
        assert_eq!(page_one_last_modified(&dir), Some(T0 + 300));
    }

    #[test]
    fn every_page_is_fetched_and_joined() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with([
            Ok(paged(T0, &one_order(1), 3)),
            Ok(ok(T0, &one_order(2))),
            Ok(ok(T0, &one_order(3))),
        ]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");

        let book = fetch(&mut layer, T0).expect("three pages");
        let ids: Vec<u64> = book.orders.iter().map(|order| order.order_id).collect();
        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(script.calls().len(), 3);
        assert_head(&script.calls()[0], 1);
        assert_head(&script.calls()[1], 2);
        assert_head(&script.calls()[2], 3);
        assert!(body_is(&dir, &one_order(1)));
    }

    #[test]
    fn a_book_of_a_hundred_pages_is_fetched_whole() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with(paged_replies(100));
        let mut layer = Layer::open(dir.path(), &script).expect("open");

        let book = fetch(&mut layer, T0).expect("100 pages");
        assert_eq!(book.orders.len(), 100);
        assert_eq!(script.calls().len(), 100);
        assert_head(&script.calls()[0], 1);
        assert_head(&script.calls()[99], 100);
        assert!(body_is(&dir, &one_order(1)));
    }

    #[test]
    fn a_book_of_more_than_a_hundred_pages_is_refused_before_paging() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with(paged_replies(101));
        let mut layer = Layer::open(dir.path(), &script).expect("open");

        let error = fetch(&mut layer, T0).expect_err("too many pages");
        assert!(matches!(
            &error,
            EsiError::BadData {
                route,
                field: "x-pages",
                text
            } if route == "/markets/10000002/orders/" && text == "101"
        ));
        assert_eq!(script.calls().len(), 1);
        assert_head(&script.calls()[0], 1);
        assert!(page_one(&dir).is_none());
    }

    #[test]
    fn a_rate_limit_stops_every_request_until_the_wait_has_passed() {
        let dir = tempfile::tempdir().expect("dir");
        let limited = reply(420, &[("x-esi-error-limit-reset", "30")], "");
        let script = Script::with([Ok(ok(T0, FIXTURE)), Ok(limited), Ok(ok(T0 + 430, FIXTURE))]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");
        fetch(&mut layer, T0).expect("first book");
        assert_eq!(script.calls().len(), 1);
        assert!(body_is(&dir, FIXTURE));

        let first = fetch(&mut layer, T0 + 400).expect_err("error limited");
        assert!(matches!(
            first,
            EsiError::ErrorLimited { reset_seconds: 30 }
        ));
        assert_eq!(script.calls().len(), 2);
        assert_head(&script.calls()[1], 1);
        assert!(body_is(&dir, FIXTURE));

        let second = fetch(&mut layer, T0 + 401).expect_err("still stopped");
        assert!(matches!(
            second,
            EsiError::ErrorLimited { reset_seconds: 29 }
        ));
        assert_eq!(script.calls().len(), 2);
        assert!(body_is(&dir, FIXTURE));
        let other_group = layer
            .get(T0 + 401, "/another/path", None, "another/group")
            .expect_err("every group stops");
        assert!(matches!(
            other_group,
            EsiError::ErrorLimited { reset_seconds: 29 }
        ));
        assert_eq!(script.calls().len(), 2);

        let third = fetch(&mut layer, T0 + 429).expect_err("one second left");
        assert!(matches!(third, EsiError::ErrorLimited { reset_seconds: 1 }));
        assert_eq!(script.calls().len(), 2);
        assert!(body_is(&dir, FIXTURE));

        let back = fetch(&mut layer, T0 + 430).expect("resumed");
        assert!(!back.from_cache);
        assert_eq!(back.orders.len(), 57);
        assert_eq!(script.calls().len(), 3);
        assert_head(&script.calls()[2], 1);
        assert!(body_is(&dir, FIXTURE));
        drop(layer);
        assert_eq!(page_one_last_modified(&dir), Some(T0 + 430));
    }

    #[test]
    fn a_304_to_an_unconditional_request_is_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with([Ok(not_modified(T0))]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");

        let error = fetch(&mut layer, T0).expect_err("unconditional 304");
        assert!(matches!(
            &error,
            EsiError::Unexpected {
                status: 304,
                route
            } if route == "/markets/10000002/orders/"
        ));
        assert_eq!(script.calls().len(), 1);
        assert_head(&script.calls()[0], 1);
        assert!(page_one(&dir).is_none());
    }

    #[test]
    fn a_rate_limit_without_retry_after_waits_a_minute() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with([Ok(status(429))]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");

        let error = fetch(&mut layer, T0).expect_err("429");
        assert!(matches!(
            error,
            EsiError::RateLimited {
                retry_after_seconds: 60
            }
        ));
        assert_eq!(script.calls().len(), 1);
        assert_head(&script.calls()[0], 1);
        assert!(page_one(&dir).is_none());

        let still = fetch(&mut layer, T0 + 10).expect_err("group paused");
        assert!(matches!(
            still,
            EsiError::RateLimited {
                retry_after_seconds: 50
            }
        ));
        assert_eq!(script.calls().len(), 1);
    }

    #[test]
    fn a_server_error_keeps_the_old_copy_and_the_next_call_asks_again() {
        let dir = tempfile::tempdir().expect("dir");
        let script = Script::with([
            Ok(ok(T0, FIXTURE)),
            Ok(status(503)),
            Ok(ok(T0 + 301, FIXTURE)),
        ]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");
        let first = fetch(&mut layer, T0).expect("first book");
        assert_eq!(first.orders.len(), 57);

        let error = fetch(&mut layer, T0 + 300).expect_err("503");
        assert!(matches!(error, EsiError::Server(503)));
        assert_eq!(script.calls().len(), 2);
        assert_head(&script.calls()[1], 1);
        assert!(body_is(&dir, FIXTURE));
        assert_eq!(page_one_last_modified(&dir), Some(T0));

        let back = fetch(&mut layer, T0 + 301).expect("retried after the error");
        assert_eq!(back.orders.len(), 57);
        assert!(!back.from_cache);
        assert_eq!(script.calls().len(), 3);
        assert_head(&script.calls()[2], 1);
    }

    #[test]
    fn an_unreadable_expires_header_is_an_error_and_keeps_the_old_copy() {
        let dir = tempfile::tempdir().expect("dir");
        let bad = reply(
            200,
            &[
                ("etag", ETAG),
                ("last-modified", &http_date(T0 + 300)),
                ("expires", "soon"),
            ],
            FIXTURE,
        );
        let script = Script::with([Ok(ok(T0, FIXTURE)), Ok(bad)]);
        let mut layer = Layer::open(dir.path(), &script).expect("open");
        fetch(&mut layer, T0).expect("first book");
        assert!(body_is(&dir, FIXTURE));

        let error = fetch(&mut layer, T0 + 300).expect_err("bad expires");
        assert!(matches!(
            error,
            EsiError::BadData {
                field: "expires",
                ..
            }
        ));
        assert_eq!(script.calls().len(), 2);
        assert_head(&script.calls()[1], 1);
        assert!(body_is(&dir, FIXTURE));
        assert_eq!(page_one_last_modified(&dir), Some(T0));
    }
}
