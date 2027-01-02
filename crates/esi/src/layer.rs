//! One ESI layer every caller can share: conditional requests, paging, a disk cache and EVE's pauses.
//! Times are Unix seconds passed in by the caller. The only clock read here spaces out the writes
//! of the state file.
//!
//! The file holds the whole state, so it is not written after every answer. A pause EVE asked for
//! is written at once. Cached answers are written at most every [`SAVE_EVERY`], when the layer is
//! dropped and by [`save_open_layers`], so a crash loses at most some answers, which are asked for
//! again.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::EsiError;
use crate::http::{Http, HttpRequest, HttpResponse, Method};
use crate::secrets::write_atomic;
use crate::token::AccessToken;

pub const BASE_URL: &str = "https://esi.evetech.net";
pub const COMPATIBILITY_DATE: &str = "2025-12-16";

const STATE_VERSION: u32 = 1;
const ERROR_MARGIN: u64 = 10;
const DEFAULT_WAIT_SECONDS: u64 = 60;
const BODY_IN_ERROR: usize = 80;
/// How long a cached answer may wait before the state file is written.
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// How long an expired answer is still kept, so that its `ETag` can be sent.
const KEEP_EXPIRED_SECONDS: i64 = 7 * 86_400;

/// The state of every layer that is open, for [`save_open_layers`].
static OPEN: Mutex<Vec<Weak<Mutex<Disk>>>> = Mutex::new(Vec::new());
/// Held while a state file is written: two writers would share one temporary file.
static WRITING: Mutex<()> = Mutex::new(());

/// The state kept on disk: cached answers and the pauses EVE asked for.
#[derive(Serialize, Deserialize)]
struct State {
    version: u32,
    entries: BTreeMap<String, Cached>,
    stopped_until: Option<i64>,
    group_until: BTreeMap<String, i64>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            entries: BTreeMap::new(),
            stopped_until: None,
            group_until: BTreeMap::new(),
        }
    }
}

/// One stored answer. `pages` is the count seen on the 200 that stored it.
#[derive(Serialize, Deserialize)]
struct Cached {
    body: String,
    etag: Option<String>,
    last_modified: Option<i64>,
    expires: Option<i64>,
    pages: Option<u32>,
}

/// The cache headers an answer carries, with dates as Unix seconds.
#[derive(Debug, Clone)]
pub struct Headers {
    pub etag: Option<String>,
    pub last_modified: Option<i64>,
    pub expires: Option<i64>,
}

/// One answer from ESI, whether it came from the cache or from a request.
#[derive(Debug)]
pub struct Answer {
    pub body: Value,
    pub headers: Headers,
    pub pages: Option<u32>,
    pub from_cache: bool,
}

/// A GET's answer and the entry the caller may store once it has checked the page count.
struct Fetch {
    answer: Answer,
    store: Option<Cached>,
}

/// A layer's state and what of it the file does not have yet.
struct Disk {
    path: PathBuf,
    state: State,
    pause_waiting: bool,
    answers_waiting: bool,
    written_at: Option<Instant>,
    /// The latest time a caller passed in: how old an answer is counted from here.
    now: i64,
}

impl Disk {
    /// Writes if a pause is waiting, or if answers are and the last write is old enough.
    fn write_due(&mut self) -> Result<(), EsiError> {
        let old = self.written_at.is_none_or(|at| at.elapsed() >= SAVE_EVERY);
        if self.pause_waiting || (self.answers_waiting && old) {
            self.write()?;
        }
        Ok(())
    }

    /// Writes whatever the file does not have yet.
    fn write_waiting(&mut self) -> Result<(), EsiError> {
        if self.pause_waiting || self.answers_waiting {
            self.write()?;
        }
        Ok(())
    }

    /// Writes the whole state with an atomic rename, without the answers that are long expired.
    fn write(&mut self) -> Result<(), EsiError> {
        let now = self.now;
        self.state.entries.retain(|_, entry| {
            entry
                .expires
                .and_then(|expires| expires.checked_add(KEEP_EXPIRED_SECONDS))
                .is_none_or(|until| now < until)
        });
        let bytes = serde_json::to_vec(&self.state)
            .map_err(|error| EsiError::bad_file(&self.path, error.to_string()))?;
        let writing = locked(&WRITING);
        write_atomic(&self.path, &bytes, false)?;
        drop(writing);
        self.pause_waiting = false;
        self.answers_waiting = false;
        self.written_at = Some(Instant::now());
        Ok(())
    }
}

/// One layer's hold on its state: what is still waiting is written when it goes. A `Drop` on
/// [`Layer`] itself would keep its network borrowed to the end of the caller's scope.
struct Held(Arc<Mutex<Disk>>);

impl Drop for Held {
    fn drop(&mut self) {
        // There is no caller to tell. Cached answers are asked for again, and a pause whose write
        // failed was already reported by the request that received it.
        drop(locked(&self.0).write_waiting());
    }
}

/// A lock poisoned by a panicked job is still used.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes what the open layers have not written yet, for the app's close: a layer on another
/// thread is not dropped when the process ends.
///
/// # Errors
/// A state file cannot be written. The other layers are still written.
pub fn save_open_layers() -> Result<(), EsiError> {
    let open: Vec<_> = locked(&OPEN).iter().filter_map(Weak::upgrade).collect();
    let mut result = Ok(());
    for disk in open {
        let written = locked(&disk).write_waiting();
        result = result.and(written);
    }
    result
}

/// The shared ESI layer: one agent behind `Http`, one state file, one set of pauses.
pub struct Layer<'a> {
    http: &'a dyn Http,
    disk: Held,
    /// The errors EVE still allows in this window, from the last answer that said so.
    errors_left: Option<u64>,
}

impl<'a> Layer<'a> {
    /// Opens the state file in `dir`. A missing file is empty state; a bad one is left alone.
    pub fn open(dir: &Path, http: &'a dyn Http) -> Result<Layer<'a>, EsiError> {
        let path = dir.join("esi-http.json");
        let state = match fs::read(&path) {
            Ok(bytes) => {
                let state: State = serde_json::from_slice(&bytes)
                    .map_err(|error| EsiError::bad_file(&path, error.to_string()))?;
                if state.version != STATE_VERSION {
                    return Err(EsiError::bad_file(
                        &path,
                        format!("unknown state version {}", state.version),
                    ));
                }
                state
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(EsiError::bad_file(&path, error.to_string())),
        };
        let disk = Arc::new(Mutex::new(Disk {
            path,
            state,
            pause_waiting: false,
            answers_waiting: false,
            written_at: None,
            now: 0,
        }));
        let mut open = locked(&OPEN);
        open.retain(|each| each.strong_count() > 0);
        open.push(Arc::downgrade(&disk));
        drop(open);
        Ok(Layer {
            http,
            disk: Held(disk),
            errors_left: None,
        })
    }

    fn disk(&self) -> MutexGuard<'_, Disk> {
        locked(&self.disk.0)
    }

    fn store(&mut self, path: String, entry: Cached) {
        let mut disk = self.disk();
        disk.state.entries.insert(path, entry);
        disk.answers_waiting = true;
    }

    /// The errors EVE still allows in this window, when its last answer to this layer said so.
    pub(crate) fn errors_left(&self) -> Option<u64> {
        self.errors_left
    }

    /// GET `path`. Pauses are checked before a fresh cache entry; no clock is read.
    pub fn get(
        &mut self,
        now: i64,
        path: &str,
        token: Option<&AccessToken>,
        group: &str,
    ) -> Result<Answer, EsiError> {
        let mut fetched = self.read(now, path, token, group);
        if let Ok(fetch) = &mut fetched
            && let Some(entry) = fetch.store.take()
        {
            self.store(path.to_owned(), entry);
        }
        self.save()?;
        fetched.map(|fetch| fetch.answer)
    }

    /// GET `path` without keeping the answer: the state file is written only for a pause EVE asked
    /// for, so many single reads in a row stay cheap.
    pub fn get_once(
        &mut self,
        now: i64,
        path: &str,
        token: Option<&AccessToken>,
        group: &str,
    ) -> Result<Answer, EsiError> {
        let fetched = self.read(now, path, token, group);
        self.save()?;
        fetched.map(|fetch| fetch.answer)
    }

    /// GET every page of a list in order. `path` has no `page` parameter.
    /// Page 1 is stored only after its count passes `max_pages`.
    pub fn all_pages(
        &mut self,
        now: i64,
        path: &str,
        token: Option<&AccessToken>,
        group: &str,
        max_pages: u32,
    ) -> Result<Vec<Answer>, EsiError> {
        let first_path = page_path(path, 1);
        let mut first = self.read(now, &first_path, token, group);
        let count = match &first {
            Ok(fetch) => {
                let count = fetch.answer.pages.unwrap_or(1);
                if !(1..=max_pages).contains(&count) {
                    Err(bad_data(route_of(path), "x-pages", &count.to_string()))
                } else {
                    Ok(count)
                }
            }
            Err(_) => Ok(1),
        };
        match count {
            Ok(count) => {
                if let Ok(fetch) = &mut first
                    && let Some(entry) = fetch.store.take()
                {
                    self.store(first_path, entry);
                }
                self.save()?;
                let mut answers = vec![first?.answer];
                for page in 2..=count {
                    answers.push(self.get(now, &page_path(path, page), token, group)?);
                }
                Ok(answers)
            }
            Err(error) => {
                self.save()?;
                Err(error)
            }
        }
    }

    /// POST a JSON body with the same headers and pauses. Nothing is cached.
    pub fn post_json(
        &mut self,
        now: i64,
        path: &str,
        token: Option<&AccessToken>,
        group: &str,
        body: &Value,
    ) -> Result<Answer, EsiError> {
        self.check_pauses(now, group)?;
        let request = request(Method::Post, path, token, None, Some(body))?;
        let response = self.send(now, path, group, &request)?;
        let answer = self
            .interpret(&response, path, None)
            .map(|fetch| fetch.answer);
        self.save()?;
        answer
    }

    /// Forgets a stored path and every page stored under it (`path?page=N`, `path&page=N`), so the
    /// next read asks ESI. Writes nothing itself.
    pub fn forget(&mut self, path: &str) {
        let mut disk = self.disk();
        disk.state.entries.retain(|key, _| !paged_under(key, path));
        disk.answers_waiting = true;
    }

    /// Pauses, then a fresh cache entry, then one request. Does not write the state file.
    fn read(
        &mut self,
        now: i64,
        path: &str,
        token: Option<&AccessToken>,
        group: &str,
    ) -> Result<Fetch, EsiError> {
        self.check_pauses(now, group)?;
        if let Some(answer) = self.cached(now, path) {
            return Ok(Fetch {
                answer,
                store: None,
            });
        }
        let etag = self
            .disk()
            .state
            .entries
            .get(path)
            .and_then(|entry| entry.etag.clone());
        let request = request(Method::Get, path, token, etag.as_deref(), None)?;
        let response = self.send(now, path, group, &request)?;
        self.interpret(&response, path, etag.as_deref())
    }

    fn check_pauses(&self, now: i64, group: &str) -> Result<(), EsiError> {
        let mut disk = self.disk();
        disk.now = disk.now.max(now);
        if let Some(until) = disk.state.stopped_until.filter(|until| now < *until) {
            return Err(EsiError::ErrorLimited {
                reset_seconds: wait(until, now),
            });
        }
        if let Some(until) = disk
            .state
            .group_until
            .get(group)
            .copied()
            .filter(|until| now < *until)
        {
            return Err(EsiError::RateLimited {
                retry_after_seconds: wait(until, now),
            });
        }
        Ok(())
    }

    /// An entry is fresh while EVE says it has not expired.
    fn cached(&self, now: i64, path: &str) -> Option<Answer> {
        let disk = self.disk();
        let entry = disk.state.entries.get(path)?;
        if !entry.expires.is_some_and(|expires| now < expires) {
            return None;
        }
        Some(Answer {
            body: serde_json::from_str(&entry.body).ok()?,
            headers: Headers {
                etag: entry.etag.clone(),
                last_modified: entry.last_modified,
                expires: entry.expires,
            },
            pages: entry.pages,
            from_cache: true,
        })
    }

    /// Sends a request and notes the pauses EVE asked for, without writing them yet.
    fn send(
        &mut self,
        now: i64,
        path: &str,
        group: &str,
        request: &HttpRequest,
    ) -> Result<HttpResponse, EsiError> {
        let route = route_of(path);
        let response = self.http.send(request)?;
        let reset = wait_header(&response.headers, "x-esi-error-limit-reset");
        let remain = number_header(&response.headers, "x-esi-error-limit-remain");
        self.errors_left = remain.or(self.errors_left);
        if response.status == 420 || remain.is_some_and(|left| left < ERROR_MARGIN) {
            let until = pause_until(now, reset, route, "x-esi-error-limit-reset")?;
            let mut disk = self.disk();
            disk.state.stopped_until = Some(until);
            disk.pause_waiting = true;
        }
        if response.status == 429 {
            let retry = wait_header(&response.headers, "retry-after");
            let until = pause_until(now, retry, route, "retry-after")?;
            let mut disk = self.disk();
            disk.state.group_until.insert(group.to_owned(), until);
            disk.pause_waiting = true;
        }
        Ok(response)
    }

    /// Maps EVE's status to an answer and an entry to store. A failure leaves stored entries alone.
    fn interpret(
        &self,
        response: &HttpResponse,
        path: &str,
        if_none_match: Option<&str>,
    ) -> Result<Fetch, EsiError> {
        let route = route_of(path);
        let headers = &response.headers;
        match response.status {
            200 => {
                let parsed = Headers::read(headers, route)?;
                let pages = pages_header(headers, route)?;
                let text = std::str::from_utf8(&response.body)
                    .ok()
                    .ok_or_else(|| bad_data(route, "body", &preview(&response.body)))?;
                let body = serde_json::from_str(text)
                    .ok()
                    .ok_or_else(|| bad_data(route, "body", &preview(&response.body)))?;
                let store = Cached {
                    body: text.to_owned(),
                    etag: parsed.etag.clone(),
                    last_modified: parsed.last_modified,
                    expires: parsed.expires,
                    pages,
                };
                Ok(Fetch {
                    answer: Answer {
                        body,
                        headers: parsed,
                        pages,
                        from_cache: false,
                    },
                    store: Some(store),
                })
            }
            304 if if_none_match.is_some() => self.not_modified(response, path),
            420 => Err(EsiError::ErrorLimited {
                reset_seconds: wait_header(headers, "x-esi-error-limit-reset"),
            }),
            429 => Err(EsiError::RateLimited {
                retry_after_seconds: wait_header(headers, "retry-after"),
            }),
            403 => Err(EsiError::Forbidden {
                route: route.to_owned(),
            }),
            404 => Err(EsiError::NotFound {
                route: route.to_owned(),
            }),
            500..=599 => Err(EsiError::Server(response.status)),
            status => Err(EsiError::Unexpected {
                status,
                route: route.to_owned(),
            }),
        }
    }

    /// A 304 keeps the stored body and pages, taking only the dates EVE sent again.
    fn not_modified(&self, response: &HttpResponse, path: &str) -> Result<Fetch, EsiError> {
        let route = route_of(path);
        let disk = self.disk();
        let old = disk
            .state
            .entries
            .get(path)
            .ok_or_else(|| EsiError::Unexpected {
                status: 304,
                route: route.to_owned(),
            })?;
        let headers = Headers {
            etag: old.etag.clone(),
            last_modified: http_date(&response.headers, "last-modified", route)?
                .or(old.last_modified),
            expires: http_date(&response.headers, "expires", route)?.or(old.expires),
        };
        let body = serde_json::from_str(&old.body)
            .ok()
            .ok_or_else(|| bad_data(route, "body", &preview(old.body.as_bytes())))?;
        let store = Cached {
            body: old.body.clone(),
            etag: old.etag.clone(),
            last_modified: headers.last_modified,
            expires: headers.expires,
            pages: old.pages,
        };
        Ok(Fetch {
            answer: Answer {
                body,
                headers,
                pages: old.pages,
                from_cache: false,
            },
            store: Some(store),
        })
    }

    /// Writes the state file when it is due: see [`Disk::write_due`].
    fn save(&mut self) -> Result<(), EsiError> {
        self.disk().write_due()
    }
}

impl Headers {
    fn read(headers: &[(String, String)], route: &str) -> Result<Headers, EsiError> {
        Ok(Headers {
            etag: header_of(headers, "etag").map(str::to_owned),
            last_modified: http_date(headers, "last-modified", route)?,
            expires: http_date(headers, "expires", route)?,
        })
    }
}

/// A value read from a field EVE sent, with the route it came from, for errors.
pub(crate) fn bad_data(route: &str, field: &'static str, text: &str) -> EsiError {
    EsiError::BadData {
        route: route.to_owned(),
        field,
        text: text.to_owned(),
    }
}

fn request(
    method: Method,
    path: &str,
    token: Option<&AccessToken>,
    if_none_match: Option<&str>,
    body: Option<&Value>,
) -> Result<HttpRequest, EsiError> {
    let mut headers = vec![("Accept".to_owned(), "application/json".to_owned())];
    if let Some(token) = token {
        headers.push((
            "Authorization".to_owned(),
            format!("Bearer {}", token.as_str()),
        ));
    }
    headers.push((
        "X-Compatibility-Date".to_owned(),
        COMPATIBILITY_DATE.to_owned(),
    ));
    if let Some(etag) = if_none_match {
        headers.push(("If-None-Match".to_owned(), etag.to_owned()));
    }
    let body =
        match body {
            Some(value) => {
                headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
                Some(serde_json::to_vec(value).map_err(|error| {
                    bad_data(route_of(path), "request body", &error.to_string())
                })?)
            }
            None => None,
        };
    Ok(HttpRequest {
        method,
        url: format!("{BASE_URL}{path}"),
        headers,
        body,
    })
}

/// The path without its query: the name used in errors.
fn route_of(path: &str) -> &str {
    path.split('?').next().unwrap_or(path)
}

/// Adds `page=N` to a path that has no page parameter.
fn page_path(path: &str, page: u32) -> String {
    if path.contains('?') {
        format!("{path}&page={page}")
    } else {
        format!("{path}?page={page}")
    }
}

/// Whether `key` is `path` itself or one of its stored pages.
fn paged_under(key: &str, path: &str) -> bool {
    if key == path {
        return true;
    }
    let Some(rest) = key.strip_prefix(path) else {
        return false;
    };
    rest.strip_prefix("?page=")
        .or_else(|| rest.strip_prefix("&page="))
        .is_some_and(|page| page.parse::<u32>().is_ok())
}

fn header_of<'h>(headers: &'h [(String, String)], name: &str) -> Option<&'h str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// A header read as a whole number; a missing or unreadable one is `None`.
fn number_header(headers: &[(String, String)], name: &str) -> Option<u64> {
    header_of(headers, name).and_then(|text| text.trim().parse().ok())
}

/// The wait EVE asked for, or the default when the header is missing or unreadable.
fn wait_header(headers: &[(String, String)], name: &str) -> u64 {
    number_header(headers, name).unwrap_or(DEFAULT_WAIT_SECONDS)
}

/// An HTTP date header as Unix seconds; absent is `None`, unreadable is `BadData`.
fn http_date(
    headers: &[(String, String)],
    name: &'static str,
    route: &str,
) -> Result<Option<i64>, EsiError> {
    let Some(text) = header_of(headers, name) else {
        return Ok(None);
    };
    httpdate::parse_http_date(text)
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|span| i64::try_from(span.as_secs()).ok())
        .map(Some)
        .ok_or_else(|| bad_data(route, name, text))
}

/// The `x-pages` header as a whole number.
fn pages_header(headers: &[(String, String)], route: &str) -> Result<Option<u32>, EsiError> {
    match header_of(headers, "x-pages") {
        None => Ok(None),
        Some(text) => text
            .trim()
            .parse::<u32>()
            .ok()
            .map(Some)
            .ok_or_else(|| bad_data(route, "x-pages", text)),
    }
}

/// The Unix time `seconds` after `now`, or `BadData` when that does not fit a time.
fn pause_until(now: i64, seconds: u64, route: &str, field: &'static str) -> Result<i64, EsiError> {
    i64::try_from(seconds)
        .ok()
        .and_then(|seconds| now.checked_add(seconds))
        .ok_or_else(|| bad_data(route, field, &seconds.to_string()))
}

/// Seconds from `now` until `until`; only called when `now` is before `until`, so it fits `u64`.
fn wait(until: i64, now: i64) -> u64 {
    until
        .checked_sub(now)
        .and_then(|seconds| u64::try_from(seconds).ok())
        .unwrap_or(0)
}

/// The start of a body for an error message, so a long answer is not copied whole.
fn preview(body: &[u8]) -> String {
    String::from_utf8_lossy(body)
        .chars()
        .take(BODY_IN_ERROR)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    const NOW: i64 = 1_800_000_000;

    /// Answers from a queue and records every request. No network and no clock.
    #[derive(Clone, Default)]
    struct Fake {
        replies: Arc<Mutex<VecDeque<HttpResponse>>>,
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl Http for Fake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            locked(&self.replies)
                .pop_front()
                .ok_or_else(|| EsiError::Network("no canned answer".to_owned()))
        }
    }

    fn fake(replies: Vec<HttpResponse>) -> Fake {
        Fake {
            replies: Arc::new(Mutex::new(replies.into())),
            calls: Arc::default(),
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

    fn http_date(at: i64) -> String {
        httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(at.unsigned_abs()))
    }

    fn has_header(request: &HttpRequest, name: &str, value: &str) -> bool {
        request
            .headers
            .iter()
            .any(|(key, found)| key == name && found == value)
    }

    #[test]
    fn a_second_fetch_sends_if_none_match_and_reuses_the_body() {
        let dir = tempfile::tempdir().expect("dir");
        let modified = http_date(NOW);
        let expires = http_date(NOW + 300);
        let later = http_date(NOW + 600);
        let http = fake(vec![
            reply(
                200,
                &[
                    ("etag", "\"v1\""),
                    ("last-modified", &modified),
                    ("expires", &expires),
                ],
                r#"[{"order_id":1}]"#,
            ),
            reply(304, &[("expires", &later)], ""),
        ]);
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        let token = AccessToken::new("secret");
        let route = "/market/10000002/orders/?type_id=34";

        let first = layer
            .get(NOW, route, Some(&token), "market")
            .expect("first");
        assert!(!first.from_cache);
        assert_eq!(first.body, serde_json::json!([{"order_id":1}]));
        let second = layer
            .get(NOW + 300, route, Some(&token), "market")
            .expect("second");
        assert!(!second.from_cache);
        assert_eq!(second.body, first.body);
        assert_eq!(second.headers.expires, Some(NOW + 600));

        let calls = locked(&http.calls);
        assert_eq!(calls.len(), 2);
        assert!(has_header(
            &calls[0],
            "X-Compatibility-Date",
            COMPATIBILITY_DATE
        ));
        assert!(has_header(&calls[0], "Authorization", "Bearer secret"));
        assert!(has_header(
            &calls[1],
            "X-Compatibility-Date",
            COMPATIBILITY_DATE
        ));
        assert!(has_header(&calls[1], "If-None-Match", "\"v1\""));
        drop(calls);

        let third = layer
            .get(NOW + 301, route, Some(&token), "market")
            .expect("third");
        assert!(third.from_cache);
        assert_eq!(locked(&http.calls).len(), 2);
    }

    #[test]
    fn a_paged_list_is_read_in_one_call() {
        let dir = tempfile::tempdir().expect("dir");
        let expires = http_date(NOW + 600);
        let page = |body: &str, count: u32| {
            reply(
                200,
                &[("x-pages", &count.to_string()), ("expires", &expires)],
                body,
            )
        };
        let http = fake(vec![
            page(r#"[{"id":1}]"#, 3),
            page(r#"[{"id":2}]"#, 3),
            page(r#"[{"id":3}]"#, 3),
        ]);
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        let route = "/characters/90000001/orders/";

        let answers = layer
            .all_pages(NOW, route, None, "orders", 100)
            .expect("three pages");
        assert_eq!(answers.len(), 3);
        assert_eq!(answers[0].body, serde_json::json!([{"id":1}]));
        assert_eq!(answers[1].body, serde_json::json!([{"id":2}]));
        assert_eq!(answers[2].body, serde_json::json!([{"id":3}]));
        let calls = locked(&http.calls);
        assert_eq!(calls.len(), 3);
        assert!(calls[1].url.ends_with("?page=2"));
        assert!(calls[2].url.ends_with("?page=3"));
        drop(calls);

        let other_dir = tempfile::tempdir().expect("other dir");
        let other = fake(vec![page(r#"[{"id":1}]"#, 4)]);
        let mut layer = Layer::open(other_dir.path(), &other).expect("open");
        let error = layer
            .all_pages(NOW, route, None, "orders", 3)
            .expect_err("too many pages");
        assert!(matches!(
            error,
            EsiError::BadData {
                field: "x-pages",
                ..
            }
        ));
        assert_eq!(locked(&other.calls).len(), 1);
        let state_file = other_dir.path().join("esi-http.json");
        if let Ok(bytes) = fs::read(&state_file) {
            let state: Value = serde_json::from_slice(&bytes).expect("json");
            assert!(state["entries"].as_object().expect("entries").is_empty());
        }
    }

    #[test]
    fn an_error_limit_stops_every_group_and_survives_a_restart() {
        let dir = tempfile::tempdir().expect("dir");
        let http = fake(vec![
            reply(420, &[("x-esi-error-limit-reset", "41")], ""),
            reply(200, &[], r#"{"ok":true}"#),
        ]);
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        let error = layer
            .get(NOW, "/one", None, "alpha")
            .expect_err("error limited");
        assert!(matches!(
            error,
            EsiError::ErrorLimited { reset_seconds: 41 }
        ));

        let mut layer = Layer::open(dir.path(), &http).expect("reopen");
        let error = layer
            .get(NOW + 10, "/one", None, "alpha")
            .expect_err("still stopped");
        assert!(matches!(
            error,
            EsiError::ErrorLimited { reset_seconds: 31 }
        ));
        assert_eq!(locked(&http.calls).len(), 1);
        let answer = layer.get(NOW + 41, "/one", None, "alpha").expect("resumed");
        assert_eq!(answer.body, serde_json::json!({"ok":true}));
        assert_eq!(locked(&http.calls).len(), 2);

        let other_dir = tempfile::tempdir().expect("other dir");
        let other = fake(vec![
            reply(429, &[("retry-after", "30")], ""),
            reply(200, &[], "{}"),
            reply(200, &[], "{}"),
        ]);
        let mut layer = Layer::open(other_dir.path(), &other).expect("open");
        let error = layer
            .get(NOW, "/two", None, "alpha")
            .expect_err("group limited");
        assert!(matches!(
            error,
            EsiError::RateLimited {
                retry_after_seconds: 30
            }
        ));
        let mut layer = Layer::open(other_dir.path(), &other).expect("reopen");
        let error = layer
            .get(NOW + 10, "/two", None, "alpha")
            .expect_err("group still limited");
        assert!(matches!(
            error,
            EsiError::RateLimited {
                retry_after_seconds: 20
            }
        ));
        layer
            .get(NOW + 10, "/two", None, "beta")
            .expect("another group");
        assert_eq!(locked(&other.calls).len(), 2);
        layer
            .get(NOW + 30, "/two", None, "alpha")
            .expect("group resumed");
        assert_eq!(locked(&other.calls).len(), 3);

        let low_dir = tempfile::tempdir().expect("low dir");
        let low = fake(vec![
            reply(
                200,
                &[
                    ("x-esi-error-limit-remain", "9"),
                    ("x-esi-error-limit-reset", "12"),
                ],
                r#"{"ok":1}"#,
            ),
            reply(200, &[], "{}"),
        ]);
        let mut layer = Layer::open(low_dir.path(), &low).expect("open");
        let answer = layer.get(NOW, "/low", None, "gamma").expect("body");
        assert_eq!(answer.body, serde_json::json!({"ok":1}));
        let error = layer
            .get(NOW + 1, "/low", None, "gamma")
            .expect_err("later calls paused");
        assert!(matches!(
            error,
            EsiError::ErrorLimited { reset_seconds: 11 }
        ));
        assert_eq!(locked(&low.calls).len(), 1);
    }

    #[test]
    fn a_write_leaves_no_temp_and_a_bad_date_keeps_the_body() {
        let dir = tempfile::tempdir().expect("dir");
        let expires = http_date(NOW + 600);
        let http = fake(vec![
            reply(200, &[("expires", &expires)], r#"{"n":1}"#),
            reply(200, &[("expires", "not a date")], r#"{"n":2}"#),
        ]);
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        layer.get(NOW, "/stored", None, "group").expect("first");

        let file = dir.path().join("esi-http.json");
        let bytes = fs::read(&file).expect("state");
        let state: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(state["version"], 1);
        assert!(!dir.path().join("esi-http.json.tmp").exists());

        let error = layer
            .get(NOW + 601, "/stored", None, "group")
            .expect_err("bad date");
        assert!(matches!(
            error,
            EsiError::BadData {
                field: "expires",
                ..
            }
        ));
        let bytes = fs::read(&file).expect("state");
        let state: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(state["entries"]["/stored"]["body"], r#"{"n":1}"#);
        assert!(!dir.path().join("esi-http.json.tmp").exists());
    }

    #[test]
    fn forgetting_one_path_keeps_the_entries_of_other_paths() {
        let dir = tempfile::tempdir().expect("dir");
        let expires = http_date(NOW + 300);
        let http = fake(vec![
            reply(200, &[("expires", &expires)], r#"{"body":"A"}"#),
            reply(200, &[("expires", &expires)], r#"{"body":"B"}"#),
        ]);
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        layer
            .get(NOW, "/characters/90000001/assets", None, "assets")
            .expect("assets");
        layer
            .get(NOW, "/characters/90000001/orders", None, "orders")
            .expect("orders");
        assert_eq!(locked(&http.calls).len(), 2);

        layer.forget("/characters/90000001/assets");
        let kept = layer
            .get(NOW + 1, "/characters/90000001/orders", None, "orders")
            .expect("orders still cached");
        assert!(kept.from_cache);
        assert_eq!(kept.body, serde_json::json!({"body": "B"}));
        assert_eq!(locked(&http.calls).len(), 2);
    }

    /// One test, because [`save_open_layers`] writes the layers of every test running beside it.
    #[test]
    fn answers_wait_and_a_pause_does_not() {
        let dir = tempfile::tempdir().expect("dir");
        let expires = http_date(NOW + 600);
        let http = fake(vec![
            reply(200, &[("expires", &expires)], r#"{"n":1}"#),
            reply(200, &[("expires", &expires)], r#"{"n":2}"#),
            reply(429, &[("retry-after", "30")], ""),
        ]);
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        layer.get(NOW, "/one", None, "alpha").expect("one");
        layer.get(NOW, "/two", None, "alpha").expect("two");
        assert!(on_disk(dir.path())["entries"]["/one"].is_object());
        assert!(on_disk(dir.path())["entries"]["/two"].is_null());

        layer
            .get(NOW, "/three", None, "alpha")
            .expect_err("group limited");
        assert_eq!(on_disk(dir.path())["group_until"]["alpha"], NOW + 30);
        assert!(on_disk(dir.path())["entries"]["/two"].is_object());
        drop(layer);

        let dir = tempfile::tempdir().expect("dir");
        let expires = http_date(NOW + 600);
        let http = fake(
            (1..=4)
                .map(|n| reply(200, &[("expires", &expires)], &format!(r#"{{"n":{n}}}"#)))
                .collect(),
        );
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        let stored = |path: &str| on_disk(dir.path())["entries"][path].is_object();
        layer.get(NOW, "/one", None, "alpha").expect("one");
        layer.get(NOW, "/two", None, "alpha").expect("two");
        assert!(!stored("/two"));

        save_open_layers().expect("saved for the close");
        assert!(stored("/two"));

        layer.get(NOW, "/three", None, "alpha").expect("three");
        assert!(!stored("/three"));
        layer.disk().written_at = Instant::now().checked_sub(SAVE_EVERY);
        layer.get(NOW, "/three", None, "alpha").expect("cached");
        assert!(stored("/three"));

        layer.get(NOW, "/four", None, "alpha").expect("four");
        assert!(!stored("/four"));
        drop(layer);
        assert!(stored("/four"));
    }

    #[test]
    fn a_long_expired_answer_is_dropped_and_a_recent_one_keeps_its_etag() {
        let dir = tempfile::tempdir().expect("dir");
        let soon = http_date(NOW + 60);
        let later = http_date(NOW + 2 * KEEP_EXPIRED_SECONDS);
        let http = fake(vec![
            reply(200, &[("etag", "\"old\""), ("expires", &soon)], "{}"),
            reply(200, &[("expires", &later)], "{}"),
        ]);
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        layer.get(NOW, "/old", None, "alpha").expect("old");
        drop(layer);

        let mut layer = Layer::open(dir.path(), &http).expect("reopen");
        layer
            .get(NOW + 60 + KEEP_EXPIRED_SECONDS - 1, "/new", None, "alpha")
            .expect("new");
        drop(layer);
        assert_eq!(on_disk(dir.path())["entries"]["/old"]["etag"], "\"old\"");

        let mut layer = Layer::open(dir.path(), &http).expect("reopen");
        layer.forget("/none");
        layer
            .get(NOW + 60 + KEEP_EXPIRED_SECONDS, "/new", None, "alpha")
            .expect("cached");
        drop(layer);
        assert!(on_disk(dir.path())["entries"]["/old"].is_null());
        assert!(on_disk(dir.path())["entries"]["/new"].is_object());
    }

    fn on_disk(dir: &Path) -> Value {
        let bytes = fs::read(dir.join("esi-http.json")).expect("state");
        serde_json::from_slice(&bytes).expect("json")
    }

    #[test]
    fn a_state_path_that_cannot_be_read_is_a_bad_file() {
        let dir = tempfile::tempdir().expect("dir");
        fs::create_dir(dir.path().join("esi-http.json")).expect("directory in the way");
        let http = fake(vec![]);
        let opened = Layer::open(dir.path(), &http);
        assert!(matches!(opened, Err(EsiError::BadFile { .. })));
    }

    #[test]
    fn a_forgotten_path_asks_again() {
        let dir = tempfile::tempdir().expect("dir");
        let expires = http_date(NOW + 300);
        let later = http_date(NOW + 600);
        let http = fake(vec![
            reply(
                200,
                &[("etag", "\"v1\""), ("expires", &expires)],
                r#"{"body":"A"}"#,
            ),
            reply(
                200,
                &[("etag", "\"p2\""), ("expires", &expires)],
                r#"{"body":"P2"}"#,
            ),
            reply(
                200,
                &[("etag", "\"v2\""), ("expires", &later)],
                r#"{"body":"B"}"#,
            ),
            reply(200, &[], r#"{"body":"Q2"}"#),
        ]);
        let mut layer = Layer::open(dir.path(), &http).expect("open");
        let route = "/characters/90000001/assets";
        let page_two = "/characters/90000001/assets?page=2";

        layer.get(NOW, route, None, "assets").expect("first");
        layer.get(NOW, page_two, None, "assets").expect("page two");
        assert_eq!(locked(&http.calls).len(), 2);

        let cached = layer
            .get(NOW + 1, page_two, None, "assets")
            .expect("cached page");
        assert!(cached.from_cache);
        assert_eq!(locked(&http.calls).len(), 2);

        layer.forget(route);
        let third = layer.get(NOW + 1, route, None, "assets").expect("third");
        let calls = locked(&http.calls);
        assert_eq!(calls.len(), 3);
        assert!(
            !calls[2]
                .headers
                .iter()
                .any(|(name, _)| name == "If-None-Match")
        );
        assert_eq!(third.body, serde_json::json!({"body":"B"}));
        drop(calls);

        let fourth = layer
            .get(NOW + 1, page_two, None, "assets")
            .expect("fourth");
        assert_eq!(fourth.body, serde_json::json!({"body":"Q2"}));
        assert_eq!(locked(&http.calls).len(), 4);
    }
}
