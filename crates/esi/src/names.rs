//! Names for the other party of a trade from ESI's public names route. The kept names live in
//! `names.json`; an id EVE does not know is kept without a name and asked again after 30 days.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::EsiError;
use crate::http::Http;
use crate::layer::{Layer, bad_data};
use crate::secrets::write_atomic;

const VERSION: u32 = 1;
const NAMES_PATH: &str = "/universe/names";
const GROUP: &str = "universe/names";
const MAX_BATCH: usize = 1_000;
/// A kept id without a name is asked again after this many seconds.
const UNNAMED_AGE: i64 = 2_592_000;
/// How many HTTP requests one call may make, so a call does not hold the worker for long.
const REQUESTS_PER_CALL: usize = 20;

/// One party's last check: the name EVE gave, or `None` when EVE knows no such id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyName {
    pub name: Option<String>,
    pub checked_at: i64,
}

/// The kept names, by id. `None` when EVE knows no such id.
pub type PartyNames = BTreeMap<i64, PartyName>;

/// What one naming run did: how many ids were asked, whether anything was learned, whether due
/// ids are left for another call, and why asking stopped early.
#[derive(Debug)]
pub struct NameReport {
    pub asked: usize,
    pub learned: bool,
    pub due_left: bool,
    pub failed: Option<EsiError>,
}

/// Asks EVE for the ids that are due, in batches of at most 1,000 and at most 20 requests, and
/// saves `dir/names.json` when an entry changed. A failure stops asking; what was learned so far
/// is still saved and the error is in the report. A save failure is in the report too, and the
/// learned names are kept in `names`.
pub fn name_parties(
    dir: &Path,
    names: &mut PartyNames,
    ids: &BTreeSet<i64>,
    http: &dyn Http,
    now: i64,
) -> NameReport {
    let mut report = NameReport {
        asked: 0,
        learned: false,
        due_left: false,
        failed: None,
    };
    let due: Vec<i64> = ids
        .iter()
        .copied()
        .filter(|&id| (1..=i64::from(i32::MAX)).contains(&id))
        .filter(|&id| is_due(names.get(&id), now))
        .collect();
    if due.is_empty() {
        return report;
    }
    let mut layer = match Layer::open(dir, http) {
        Ok(layer) => layer,
        Err(error) => {
            report.failed = Some(error);
            report.due_left = true;
            return report;
        }
    };
    let mut budget = REQUESTS_PER_CALL;
    for batch in due.chunks(MAX_BATCH) {
        if budget == 0 {
            break;
        }
        // Each due id is counted once, so this stays at most the size of `due`.
        report.asked = report.asked.saturating_add(batch.len());
        match ask(
            &mut layer,
            names,
            batch,
            now,
            &mut report.learned,
            &mut budget,
        ) {
            Ok(AskEnd::Done) => {}
            Ok(AskEnd::Limit) => break,
            Err(error) => {
                report.failed = Some(error);
                break;
            }
        }
    }
    if report.learned
        && let Err(error) = save(dir, names)
        && report.failed.is_none()
    {
        report.failed = Some(error);
    }
    report.due_left = due.iter().any(|&id| is_due(names.get(&id), now));
    report
}

/// Whether a party is asked at `now`. A named party is never asked again; an unnamed one after 30 days.
fn is_due(entry: Option<&PartyName>, now: i64) -> bool {
    let Some(entry) = entry else {
        return true;
    };
    if entry.name.is_some() {
        return false;
    }
    i128::from(now)
        .checked_sub(i128::from(entry.checked_at))
        .is_none_or(|age| age > i128::from(UNNAMED_AGE))
}

/// Whether one batch finished or ran out of requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AskEnd {
    Done,
    Limit,
}

/// Asks one batch, halving on 404 until the unknown ids stand alone. Returns `Err` when asking must
/// stop, and `Limit` when the request budget ran out before the batch was finished.
fn ask(
    layer: &mut Layer<'_>,
    names: &mut PartyNames,
    ids: &[i64],
    now: i64,
    learned: &mut bool,
    budget: &mut usize,
) -> Result<AskEnd, EsiError> {
    if ids.is_empty() {
        return Ok(AskEnd::Done);
    }
    let Some(left) = budget.checked_sub(1) else {
        return Ok(AskEnd::Limit);
    };
    *budget = left;
    match layer.post_json(now, NAMES_PATH, None, GROUP, &json!(ids)) {
        Ok(answer) => {
            let found = parse(&answer.body)?;
            for &id in ids {
                names.insert(
                    id,
                    PartyName {
                        name: found.get(&id).cloned(),
                        checked_at: now,
                    },
                );
            }
            *learned = true;
            Ok(AskEnd::Done)
        }
        Err(EsiError::NotFound { .. }) => {
            if let [id] = ids {
                names.insert(
                    *id,
                    PartyName {
                        name: None,
                        checked_at: now,
                    },
                );
                *learned = true;
                return Ok(AskEnd::Done);
            }
            let (left, right) = ids.split_at(ids.len().div_euclid(2));
            if ask(layer, names, left, now, learned, budget)? == AskEnd::Limit {
                return Ok(AskEnd::Limit);
            }
            ask(layer, names, right, now, learned, budget)
        }
        Err(error) => Err(error),
    }
}

/// The names in a 200 answer, by id. Any other body, or a row without an integer id and a non-empty name, is `BadData`.
fn parse(body: &Value) -> Result<BTreeMap<i64, String>, EsiError> {
    let rows = body
        .as_array()
        .ok_or_else(|| bad_data(NAMES_PATH, "body", &body.to_string()))?;
    let mut names = BTreeMap::new();
    for row in rows {
        let id = row
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| bad_data(NAMES_PATH, "id", &row.to_string()))?;
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| bad_data(NAMES_PATH, "name", &row.to_string()))?;
        names.insert(id, name.to_owned());
    }
    Ok(names)
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    names: &'a PartyNames,
}

#[derive(Deserialize)]
struct Header {
    version: u32,
}

#[derive(Deserialize)]
struct FileIn {
    names: PartyNames,
}

fn names_path(dir: &Path) -> PathBuf {
    dir.join("names.json")
}

/// Reads the saved names. A missing file is an empty map; a file that cannot be read, or has another version, is `BadFile` and is left as it is.
pub fn load_names(dir: &Path) -> Result<PartyNames, EsiError> {
    let path = names_path(dir);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(PartyNames::new()),
        Err(error) => return Err(EsiError::bad_file(&path, error.to_string())),
    };
    let header: Header = serde_json::from_slice(&bytes)
        .map_err(|error| EsiError::bad_file(&path, error.to_string()))?;
    if header.version != VERSION {
        return Err(EsiError::bad_file(
            &path,
            format!("unknown version {}", header.version),
        ));
    }
    let file: FileIn = serde_json::from_slice(&bytes)
        .map_err(|error| EsiError::bad_file(&path, error.to_string()))?;
    Ok(file.names)
}

fn save(dir: &Path, names: &PartyNames) -> Result<(), EsiError> {
    let path = names_path(dir);
    let file = FileOut {
        version: VERSION,
        names,
    };
    let bytes =
        serde_json::to_vec(&file).map_err(|error| EsiError::bad_file(&path, error.to_string()))?;
    write_atomic(&path, &bytes, true)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use super::*;
    use crate::http::{HttpRequest, HttpResponse, Method};
    use crate::layer::BASE_URL;

    const NOW: i64 = 1_800_000_000;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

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

        fn bodies(&self) -> Vec<Vec<i64>> {
            locked(&self.calls)
                .iter()
                .map(|call| {
                    let body = call.body.as_deref().expect("body");
                    serde_json::from_slice(body).expect("ids")
                })
                .collect()
        }
    }

    impl Http for Fake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            locked(&self.replies)
                .pop_front()
                .ok_or_else(|| EsiError::Network("no canned answer".to_owned()))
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

    fn names_body(rows: &[(i64, &str)]) -> String {
        let rows: Vec<Value> = rows
            .iter()
            .map(|(id, name)| json!({"category": "character", "id": id, "name": name}))
            .collect();
        Value::Array(rows).to_string()
    }

    fn range_names_body(ids: impl Iterator<Item = i64>) -> String {
        let rows: Vec<Value> = ids
            .map(|id| json!({"category": "character", "id": id, "name": format!("Pilot {id}")}))
            .collect();
        Value::Array(rows).to_string()
    }

    #[test]
    fn two_ids_are_named_saved_and_not_asked_again() {
        let dir = tempfile::tempdir().expect("dir");
        let http = Fake::new(vec![reply(
            200,
            &[],
            &names_body(&[(1_000_001, "Pilot One"), (90_000_001, "Corp Two")]),
        )]);
        let ids = BTreeSet::from([1_000_001, 90_000_001]);
        let mut names = PartyNames::new();
        let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
        assert_eq!(report.asked, 2);
        assert!(report.failed.is_none());
        assert_eq!(http.bodies(), vec![vec![1_000_001, 90_000_001]]);
        let calls = locked(&http.calls);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, Method::Post);
        assert_eq!(calls[0].url, format!("{BASE_URL}{NAMES_PATH}"));
        assert!(
            calls[0]
                .headers
                .iter()
                .all(|(name, _)| name != "Authorization")
        );
        drop(calls);
        assert_eq!(names[&1_000_001].name.as_deref(), Some("Pilot One"));
        assert_eq!(names[&90_000_001].name.as_deref(), Some("Corp Two"));
        assert_eq!(names[&1_000_001].checked_at, NOW);
        let saved = load_names(dir.path()).expect("load");
        assert_eq!(saved, names);

        let mut again = saved;
        let report = name_parties(dir.path(), &mut again, &ids, &http, NOW + 1);
        assert_eq!(report.asked, 0);
        assert!(report.failed.is_none());
        assert_eq!(http.bodies().len(), 1);
        assert_eq!(again, names);
    }

    #[test]
    fn a_thousand_and_one_ids_make_two_requests() {
        let dir = tempfile::tempdir().expect("dir");
        let http = Fake::new(vec![
            reply(200, &[], &range_names_body(1..=1_000)),
            reply(200, &[], &range_names_body(1_001..=1_001)),
        ]);
        let ids: BTreeSet<i64> = (1..=1_001).collect();
        let mut names = PartyNames::new();
        let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
        assert_eq!(report.asked, 1_001);
        assert!(report.failed.is_none());
        let bodies = http.bodies();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0], (1..=1_000).collect::<Vec<i64>>());
        assert_eq!(bodies[1], vec![1_001]);
        assert_eq!(names.len(), 1_001);
        assert_eq!(names[&1].name.as_deref(), Some("Pilot 1"));
        assert_eq!(names[&1_001].name.as_deref(), Some("Pilot 1001"));
    }

    #[test]
    fn one_unknown_id_halves_the_batch_and_names_the_rest() {
        let dir = tempfile::tempdir().expect("dir");
        let http = Fake::new(vec![
            reply(404, &[], ""),
            reply(404, &[], ""),
            reply(200, &[], &names_body(&[(1, "One")])),
            reply(404, &[], ""),
            reply(200, &[], &names_body(&[(3, "Three"), (4, "Four")])),
        ]);
        let ids = BTreeSet::from([1, 2, 3, 4]);
        let mut names = PartyNames::new();
        let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
        assert_eq!(report.asked, 4);
        assert!(report.failed.is_none());
        assert_eq!(
            http.bodies(),
            vec![vec![1, 2, 3, 4], vec![1, 2], vec![1], vec![2], vec![3, 4],]
        );
        assert_eq!(names[&1].name.as_deref(), Some("One"));
        assert_eq!(names[&2].name, None);
        assert_eq!(names[&2].checked_at, NOW);
        assert_eq!(names[&3].name.as_deref(), Some("Three"));
        assert_eq!(names[&4].name.as_deref(), Some("Four"));
        assert_eq!(load_names(dir.path()).expect("load"), names);
    }

    #[test]
    fn an_error_limit_on_the_second_batch_keeps_the_first() {
        let dir = tempfile::tempdir().expect("dir");
        let http = Fake::new(vec![
            reply(200, &[], &range_names_body(1..=1_000)),
            reply(420, &[("x-esi-error-limit-reset", "41")], ""),
        ]);
        let ids: BTreeSet<i64> = (1..=1_001).collect();
        let mut names = PartyNames::new();
        let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
        assert_eq!(report.asked, 1_001);
        assert!(matches!(
            report.failed,
            Some(EsiError::ErrorLimited { reset_seconds: 41 })
        ));
        assert_eq!(names.len(), 1_000);
        assert_eq!(names[&1].name.as_deref(), Some("Pilot 1"));
        assert_eq!(names[&1_000].name.as_deref(), Some("Pilot 1000"));
        assert!(!names.contains_key(&1_001));
        let bodies = http.bodies();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0], (1..=1_000).collect::<Vec<i64>>());
        assert_eq!(bodies[1], vec![1_001]);
        assert_eq!(load_names(dir.path()).expect("load"), names);
    }

    #[test]
    fn ids_outside_the_route_range_are_never_sent() {
        let dir = tempfile::tempdir().expect("dir");
        let max = i64::from(i32::MAX);
        let http = Fake::new(vec![reply(
            200,
            &[],
            &names_body(&[(42, "Answer"), (max, "Largest")]),
        )]);
        let ids = BTreeSet::from([0, -5, 1_000_000_000_000, 42, max]);
        let mut names = PartyNames::new();
        let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
        assert_eq!(report.asked, 2);
        assert!(report.failed.is_none());
        assert_eq!(http.bodies(), vec![vec![42, max]]);
        assert_eq!(names.len(), 2);
        assert_eq!(names[&42].name.as_deref(), Some("Answer"));
        assert_eq!(names[&max].name.as_deref(), Some("Largest"));
        assert!(!names.contains_key(&0));
        assert!(!names.contains_key(&-5));
        assert!(!names.contains_key(&1_000_000_000_000));
    }

    #[test]
    fn an_unnamed_id_is_asked_again_only_after_thirty_days() {
        let dir = tempfile::tempdir().expect("dir");
        let http = Fake::new(vec![
            reply(200, &[], "[]"),
            reply(200, &[], &names_body(&[(7, "Seven")])),
        ]);
        let ids = BTreeSet::from([7]);
        let mut names = PartyNames::new();
        let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
        assert_eq!(report.asked, 1);
        assert_eq!(names[&7].name, None);
        assert_eq!(names[&7].checked_at, NOW);

        let earlier = name_parties(dir.path(), &mut names, &ids, &http, NOW + 2_592_000 - 1);
        assert_eq!(earlier.asked, 0);
        let at_thirty_days = name_parties(dir.path(), &mut names, &ids, &http, NOW + 2_592_000);
        assert_eq!(at_thirty_days.asked, 0);
        assert_eq!(http.bodies().len(), 1);

        let later = NOW + 2_592_000 + 1;
        let report = name_parties(dir.path(), &mut names, &ids, &http, later);
        assert_eq!(report.asked, 1);
        assert!(report.failed.is_none());
        assert_eq!(names[&7].name.as_deref(), Some("Seven"));
        assert_eq!(names[&7].checked_at, later);
        assert_eq!(http.bodies(), vec![vec![7], vec![7]]);
    }

    #[test]
    fn bad_answers_are_failures_with_bad_data() {
        let cases = [
            ("{}", "body"),
            (r#"[{"name":"A"}]"#, "id"),
            (r#"[{"id":1,"name":""}]"#, "name"),
        ];
        for (body, field) in cases {
            let dir = tempfile::tempdir().expect("dir");
            let http = Fake::new(vec![reply(200, &[], body)]);
            let ids = BTreeSet::from([1, 2]);
            let mut names = PartyNames::new();
            let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
            assert_eq!(report.asked, 2);
            assert!(matches!(
                report.failed,
                Some(EsiError::BadData { field: found, .. }) if found == field
            ));
            assert!(names.is_empty());
            assert!(load_names(dir.path()).expect("load").is_empty());
        }
    }

    #[test]
    fn a_missing_file_is_empty_and_a_damaged_one_is_bad_and_left_alone() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(load_names(dir.path()).expect("load").is_empty());
        let path = dir.path().join("names.json");
        fs::write(&path, r#"{"version":2,"names":{}}"#).expect("write");
        let before = fs::read(&path).expect("read");
        assert!(matches!(
            load_names(dir.path()),
            Err(EsiError::BadFile { .. })
        ));
        assert_eq!(fs::read(&path).expect("read"), before);
        fs::write(&path, "not json").expect("write");
        let before = fs::read(&path).expect("read");
        assert!(matches!(
            load_names(dir.path()),
            Err(EsiError::BadFile { .. })
        ));
        assert_eq!(fs::read(&path).expect("read"), before);
    }

    #[test]
    fn a_names_path_that_cannot_be_read_is_bad_and_not_missing() {
        let dir = tempfile::tempdir().expect("dir");
        fs::create_dir(dir.path().join("names.json")).expect("directory in the way");
        assert!(matches!(
            load_names(dir.path()),
            Err(EsiError::BadFile { .. })
        ));
    }

    #[test]
    fn a_file_that_cannot_be_saved_reports_the_error_and_returns_the_names_learned() {
        let dir = tempfile::tempdir().expect("dir");
        fs::create_dir(dir.path().join("names.json.tmp")).expect("obstacle");
        let http = Fake::new(vec![reply(200, &[], &names_body(&[(5, "Five")]))]);
        let ids = BTreeSet::from([5]);
        let mut names = PartyNames::new();
        let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
        assert!(matches!(report.failed, Some(EsiError::Io { .. })));
        assert!(report.learned);
        assert_eq!(names[&5].name.as_deref(), Some("Five"));
    }

    /// Answers names for every id except the ones in `unknown`, where any batch that holds one is
    /// 404 and a single id is 404.
    struct UnknownHttp {
        unknown: BTreeSet<i64>,
        calls: Arc<Mutex<usize>>,
    }

    impl Http for UnknownHttp {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            *locked(&self.calls) += 1;
            let Some(body) = request.body.as_deref() else {
                return Err(EsiError::Network("no body".to_owned()));
            };
            let ids: Vec<i64> = match serde_json::from_slice(body) {
                Ok(ids) => ids,
                Err(error) => return Err(EsiError::Network(error.to_string())),
            };
            if ids.iter().any(|id| self.unknown.contains(id)) {
                return Ok(reply(404, &[], ""));
            }
            let rows: Vec<(i64, String)> =
                ids.iter().map(|id| (*id, format!("Pilot {id}"))).collect();
            let rows: Vec<Value> = rows
                .iter()
                .map(|(id, name)| json!({"category": "character", "id": id, "name": name}))
                .collect();
            Ok(reply(200, &[], &Value::Array(rows).to_string()))
        }
    }

    #[test]
    fn a_hundred_unknown_ids_among_three_thousand_are_named_in_limited_calls() {
        let dir = tempfile::tempdir().expect("dir");
        let ids: BTreeSet<i64> = (1..=3_000).collect();
        let unknown: BTreeSet<i64> = ids.iter().copied().filter(|id| id % 30 == 0).collect();
        assert_eq!(unknown.len(), 100);
        let calls = Arc::new(Mutex::new(0));
        let http = UnknownHttp {
            unknown: unknown.clone(),
            calls: Arc::clone(&calls),
        };
        let mut names = PartyNames::new();
        let report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
        assert_eq!(*locked(&calls), REQUESTS_PER_CALL);
        assert!(report.learned);
        assert!(report.due_left);
        assert!(report.failed.is_none());
        assert!(names.len() < ids.len());
        let mut calls_so_far = REQUESTS_PER_CALL;
        let mut report = report;
        for _ in 0..200 {
            if !report.due_left {
                break;
            }
            assert!(report.learned, "each call makes progress");
            let before = *locked(&calls);
            report = name_parties(dir.path(), &mut names, &ids, &http, NOW);
            let made = *locked(&calls) - before;
            assert!(made <= REQUESTS_PER_CALL, "{made} requests in one call");
            calls_so_far += made;
        }
        assert!(!report.due_left);
        assert!(report.failed.is_none());
        assert_eq!(names.len(), ids.len());
        assert_eq!(calls_so_far, *locked(&calls));
        assert_eq!(load_names(dir.path()).expect("load"), names);
        for id in &ids {
            if unknown.contains(id) {
                assert_eq!(names[id].name, None);
            } else {
                assert_eq!(
                    names[id].name.as_deref(),
                    Some(format!("Pilot {id}").as_str())
                );
            }
        }
    }
}
