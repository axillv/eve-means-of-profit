//! Daily market history from EVE Ref's compressed CSV: one day, several regions.
//!
//! The file holds one day for every type and region. Only the regions asked for are read, and an
//! empty list reads every region. A missing day is not an error. Decoded text is capped before it
//! is turned into rows.

#![deny(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::io::Read;

use bzip2::read::BzDecoder;
use mop_core::industry::TypeId;
use mop_core::money::Money;

use crate::error::MarketError;
use crate::fuzzwork::BytesHttp;
use crate::history::{HistoryDay, parse_date};

/// Where each day's compressed CSV lives: `<base>/<YYYY>/market-history-<day>.csv.bz2`.
const BASE_URL: &str = "https://data.everef.net/market-history";
/// The first line of the file. Any other header means the columns changed and nothing is read.
const HEADER: &str =
    "average,date,highest,lowest,order_count,volume,http_last_modified,region_id,type_id";
/// The wait when a rate-limit answer has no `retry-after`.
const DEFAULT_RETRY_SECS: u64 = 60;
/// Largest unzipped file read. A convention, not EVE Ref's; a real day unzips to about 2 MiB.
const MAX_DECODED: u64 = 32 * 1024 * 1024;

/// One type's history on one day in one region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EverefRow {
    pub region: u32,
    pub type_id: TypeId,
    pub day: HistoryDay,
}

/// Downloads one day's file and reads the rows of `regions`. An empty list keeps every region. A
/// day the source does not have is `None`.
pub fn fetch_day(
    http: &impl BytesHttp,
    day: &str,
    regions: &[u32],
) -> Result<Option<Vec<EverefRow>>, MarketError> {
    let year = day.split('-').next().unwrap_or_default();
    let url = format!("{BASE_URL}/{year}/market-history-{day}.csv.bz2");
    let response = http.get_bytes(&url, None)?;
    match response.status {
        200 => parse_day(&response.body, day, regions).map(Some),
        404 => Ok(None),
        420 | 429 => Err(MarketError::RateLimited {
            retry_after_secs: response.retry_after.unwrap_or(DEFAULT_RETRY_SECS),
        }),
        status => Err(MarketError::Http { status }),
    }
}

/// Reads one day's rows of `regions`. An empty list keeps every row; otherwise rows of other
/// regions are skipped without reading their numbers.
fn parse_day(bz: &[u8], day: &str, regions: &[u32]) -> Result<Vec<EverefRow>, MarketError> {
    let text = bunzip2(bz)?;
    let mut lines = text.lines();
    let header = lines.next().unwrap_or_default();
    if header != HEADER {
        return Err(MarketError::BadRow {
            line: 1,
            text: header.to_owned(),
        });
    }
    let wanted = parse_date(day);
    let mut rows = Vec::new();
    for (number, line) in (2_usize..).zip(lines) {
        let bad = || MarketError::BadRow {
            line: number,
            text: line.to_owned(),
        };
        let columns: Vec<&str> = line.split(',').collect();
        let &[
            average,
            date,
            highest,
            lowest,
            order_count,
            volume,
            _modified,
            region,
            type_id,
        ] = columns.as_slice()
        else {
            return Err(bad());
        };
        let region: u32 = region.parse().ok().ok_or_else(bad)?;
        if !regions.is_empty() && !regions.contains(&region) {
            continue;
        }
        let type_id: TypeId = type_id.parse().ok().ok_or_else(bad)?;
        let parsed = parse_date(date).ok_or_else(bad)?;
        if Some(parsed) != wanted {
            return Err(bad());
        }
        rows.push(EverefRow {
            region,
            type_id,
            day: HistoryDay {
                day: parsed,
                average: money(average).ok_or_else(bad)?,
                highest: money(highest).ok_or_else(bad)?,
                lowest: money(lowest).ok_or_else(bad)?,
                volume: volume.parse::<u64>().ok().ok_or_else(bad)?,
                orders: order_count.parse::<u64>().ok().ok_or_else(bad)?,
            },
        });
    }
    Ok(rows)
}

/// The file unzipped to text. More than [`MAX_DECODED`] bytes is [`MarketError::TooLarge`].
fn bunzip2(bz: &[u8]) -> Result<String, MarketError> {
    let mut decoded = Vec::new();
    BzDecoder::new(bz)
        .take(MAX_DECODED + 1)
        .read_to_end(&mut decoded)
        .map_err(|error| MarketError::Bzip2(error.to_string()))?;
    if u64::try_from(decoded.len()).unwrap_or(u64::MAX) > MAX_DECODED {
        return Err(MarketError::TooLarge);
    }
    String::from_utf8(decoded).map_err(|error| MarketError::Bzip2(error.utf8_error().to_string()))
}

/// A price as written in the file, rounded to 0.0001 ISK. Negative prices are not history.
fn money(text: &str) -> Option<Money> {
    let money = Money::parse_decimal_rounded(text).ok()?;
    (money >= Money::ZERO).then_some(money)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use bzip2::Compression;
    use bzip2::write::BzEncoder;

    use super::bunzip2;

    fn bzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = BzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn a_file_of_exactly_the_decoded_cap_is_read() {
        // 32 MiB, written out so a changed cap does not change the test's own size.
        let length = 33_554_432;
        let text = vec![b'a'; length];

        let decoded = bunzip2(&bzip(&text)).expect("a file at the cap");

        assert_eq!(decoded.len(), length);
    }
}
