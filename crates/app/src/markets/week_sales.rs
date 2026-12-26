//! What a region sold in the 7 days ending yesterday, for picking which items an update reads.
//!
//! Prices alone put items nobody buys first: a ship skin listed at billions with no sale all week
//! has the best profit per m³ on paper. The sales history already saved answers this at once;
//! without enough of it for the region, the update reads EVE Ref's files for the same days.

use std::collections::BTreeMap;
use std::sync::Arc;

use mop_core::industry::TypeId;
use mop_market::everef::fetch_day;
use mop_market::fuzzwork::BytesHttp;

use super::history_import::{Client, day_text, held_days};
use crate::Shared;

/// The seconds in a whole UTC day.
const DAY_SECS: i64 = 86_400;
/// The days a week's sales cover.
const WEEK_DAYS: i64 = 7;
/// The fewest days that still say how an item sells. The newest day or two may not be out yet.
const ENOUGH_DAYS: u64 = 5;

/// One region's units sold by item, over the days known.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WeekSales {
    pub days: u64,
    pub units: BTreeMap<TypeId, u64>,
}

impl WeekSales {
    /// Whether the item sold at all and at least `min_per_day` units a day over the days known.
    pub fn sells(&self, type_id: TypeId, min_per_day: u32) -> bool {
        let sold = self.units.get(&type_id).copied().unwrap_or(0);
        sold > 0
            && u64::from(min_per_day)
                .checked_mul(self.days)
                .is_some_and(|least| sold >= least)
    }
}

/// The first and last day of the week ending yesterday.
fn week(now: i64) -> Option<(i64, i64)> {
    let today = now.div_euclid(DAY_SECS);
    Some((today.checked_sub(WEEK_DAYS)?, today.checked_sub(1)?))
}

/// The week's sales from the saved history. `None` when it does not hold enough of the week for
/// the region.
pub fn held(cx: &Shared, region: u32, now: i64) -> Option<WeekSales> {
    let (first, last) = week(now)?;
    let (held_from, held_to) = held_days(cx, region)?;
    let (first, last) = (first.max(held_from), last.min(held_to));
    let days = u64::try_from(last.checked_sub(first)?.checked_add(1)?).ok()?;
    if days < ENOUGH_DAYS {
        return None;
    }
    let units = cx.store.units_sold(region, first, last).ok()?;
    Some(WeekSales { days, units })
}

/// The week's sales from EVE Ref's files. `None` when too few of the days could be read.
pub fn download(
    bytes: &Arc<dyn BytesHttp + Send + Sync>,
    region: u32,
    now: i64,
) -> Option<WeekSales> {
    let client = Client(Arc::clone(bytes));
    let (first, last) = week(now)?;
    let mut sales = WeekSales::default();
    for day in first..=last {
        match fetch_day(&client, &day_text(day)?, &[region]) {
            Ok(Some(rows)) => {
                sales.days = sales.days.checked_add(1)?;
                for row in rows {
                    let sold = sales.units.entry(row.type_id).or_default();
                    *sold = sold.checked_add(row.day.volume)?;
                }
            }
            Ok(None) => {}
            // A source that fails once is not asked for the other days.
            Err(_) => return None,
        }
    }
    (sales.days >= ENOUGH_DAYS).then_some(sales)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Mutex;

    use bzip2::Compression;
    use bzip2::write::BzEncoder;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::BytesResponse;

    use super::*;

    const DOMAIN: u32 = 10_000_043;
    /// 2026-12-26 12:00 UTC.
    const NOW: i64 = 1_798_286_400;

    /// Sells 30 units of item 34 in Domain and 900 in The Forge each day; the days named are not
    /// out, and `broken` fails every request.
    struct Days {
        missing: Vec<&'static str>,
        broken: bool,
        asked: Mutex<Vec<String>>,
    }

    fn day_of(url: &str) -> String {
        url.rsplit("market-history-")
            .next()
            .and_then(|name| name.strip_suffix(".csv.bz2"))
            .expect("a day file")
            .to_owned()
    }

    fn day_file(day: &str) -> Vec<u8> {
        let mut encoder = BzEncoder::new(Vec::new(), Compression::default());
        write!(
            encoder,
            "average,date,highest,lowest,order_count,volume,http_last_modified,region_id,type_id\n\
             5.0,{day},5.0,5.0,3,30,2026-12-26T11:05:00Z,10000043,34\n\
             5.0,{day},5.0,5.0,3,900,2026-12-26T11:05:00Z,10000002,34\n"
        )
        .expect("the day is written");
        encoder.finish().expect("the day is packed")
    }

    fn lock(list: &Mutex<Vec<String>>) -> std::sync::MutexGuard<'_, Vec<String>> {
        list.lock().expect("the list")
    }

    impl BytesHttp for Days {
        fn get_bytes(&self, url: &str, _: Option<&str>) -> Result<BytesResponse, MarketError> {
            let day = day_of(url);
            lock(&self.asked).push(day.clone());
            if self.broken {
                return Err(MarketError::Network("offline".to_owned()));
            }
            let missing = self.missing.contains(&day.as_str());
            Ok(BytesResponse {
                status: if missing { 404 } else { 200 },
                etag: None,
                last_modified: None,
                retry_after: None,
                body: day_file(&day),
            })
        }
    }

    fn days(missing: &[&'static str], broken: bool) -> Arc<Days> {
        Arc::new(Days {
            missing: missing.to_vec(),
            broken,
            asked: Mutex::new(Vec::new()),
        })
    }

    #[test]
    fn an_item_must_sell_and_reach_the_minimum_over_the_days_known() {
        let sales = WeekSales {
            days: 6,
            units: BTreeMap::from([(34, 30), (35, 29), (36, 0)]),
        };
        assert!(sales.sells(34, 5), "30 over 6 days is 5 a day");
        assert!(!sales.sells(35, 5));
        assert!(sales.sells(35, 0));
        assert!(!sales.sells(36, 0), "no sale at all");
        assert!(!sales.sells(37, 0), "never sold");
    }

    #[test]
    fn the_download_adds_up_the_week_ending_yesterday_in_one_region() {
        let source = days(&["2026-12-25"], false);
        let bytes: Arc<dyn BytesHttp + Send + Sync> = Arc::<Days>::clone(&source);
        let sales = download(&bytes, DOMAIN, NOW).expect("the week");
        assert_eq!(sales.days, 6, "yesterday is not out yet");
        assert_eq!(sales.units, BTreeMap::from([(34, 180)]));
        let asked = lock(&source.asked).clone();
        assert_eq!(asked.len(), 7);
        assert_eq!(asked.first().map(String::as_str), Some("2026-12-19"));
        assert_eq!(asked.last().map(String::as_str), Some("2026-12-25"));
    }

    #[test]
    fn a_failing_source_is_asked_once_and_too_few_days_say_nothing() {
        let source = days(&[], true);
        let bytes: Arc<dyn BytesHttp + Send + Sync> = Arc::<Days>::clone(&source);
        assert_eq!(download(&bytes, DOMAIN, NOW), None);
        assert_eq!(lock(&source.asked).len(), 1);
        let few: Arc<dyn BytesHttp + Send + Sync> =
            days(&["2026-12-19", "2026-12-20", "2026-12-21"], false);
        assert_eq!(download(&few, DOMAIN, NOW), None);
    }
}
