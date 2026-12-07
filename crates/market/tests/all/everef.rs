//! EVE Ref's daily history: one day, only the regions asked for, and the archive's limits.

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::Write;
    use std::rc::Rc;

    use bzip2::Compression;
    use bzip2::write::BzEncoder;
    use mop_core::money::Money;
    use mop_market::error::MarketError;
    use mop_market::everef::{EverefRow, fetch_day};
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};

    const DAY: &str = "2026-11-30";
    const DAY_NUMBER: i64 = 20_787;
    const URL: &str =
        "https://data.everef.net/market-history/2026/market-history-2026-11-30.csv.bz2";
    const HEADER: &str =
        "average,date,highest,lowest,order_count,volume,http_last_modified,region_id,type_id";
    const FORGE: u32 = 10_000_002;
    const DOMAIN: u32 = 10_000_043;
    const SINQ: u32 = 10_000_032;

    /// Answers from a queue, in order, and records the URL of every request.
    #[derive(Clone, Default)]
    struct Script {
        replies: Rc<RefCell<VecDeque<BytesResponse>>>,
        calls: Rc<RefCell<Vec<String>>>,
    }

    impl Script {
        fn with(replies: impl IntoIterator<Item = BytesResponse>) -> Self {
            let script = Self::default();
            script.replies.borrow_mut().extend(replies);
            script
        }

        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl BytesHttp for Script {
        fn get_bytes(
            &self,
            url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            self.calls.borrow_mut().push(url.to_owned());
            let reply = self
                .replies
                .borrow_mut()
                .pop_front()
                .expect("a reply was scripted for every request");
            Ok(reply)
        }
    }

    fn m(count: i64) -> Money {
        Money::from_ten_thousandths(count)
    }

    /// A CRLF CSV with the given header and rows, bzip2-compressed.
    fn archive_with(header: &str, rows: &[&str]) -> Vec<u8> {
        let mut text = header.to_owned();
        for row in rows {
            text.push_str("\r\n");
            text.push_str(row);
        }
        text.push_str("\r\n");
        let mut encoder = BzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap()
    }

    fn archive(rows: &[&str]) -> Vec<u8> {
        archive_with(HEADER, rows)
    }

    fn file(status: u16, body: Vec<u8>) -> BytesResponse {
        BytesResponse {
            status,
            etag: None,
            last_modified: None,
            retry_after: None,
            body,
        }
    }

    /// The row for one type and region, to keep the assertions short.
    fn at(rows: &[EverefRow], region: u32, type_id: u32) -> &EverefRow {
        rows.iter()
            .find(|row| row.region == region && row.type_id == type_id)
            .expect("a row")
    }

    #[test]
    fn a_day_reads_exact_money_for_the_regions_asked_for() {
        let forge = "3.95,2026-11-30,4.10,3.80,1234,4842702234,stamp,10000002,34";
        let domain = "5.00,2026-11-30,6.00,4.50,7,900,stamp,10000043,34";
        // A region not asked for is skipped before its numbers are read.
        let sinq = "oops,2026-11-30,oops,oops,oops,oops,stamp,10000032,34";
        let script = Script::with([file(200, archive(&[forge, sinq, domain]))]);

        let rows = fetch_day(&script, DAY, &[FORGE, DOMAIN])
            .expect("fetch")
            .expect("a day");

        assert_eq!(rows.len(), 2);
        assert_eq!(script.calls(), vec![URL.to_owned()]);
        let jita = at(&rows, FORGE, 34);
        assert_eq!(jita.day.day, DAY_NUMBER);
        assert_eq!(jita.day.average, m(39_500));
        assert_eq!(jita.day.highest, m(41_000));
        assert_eq!(jita.day.lowest, m(38_000));
        assert_eq!(jita.day.orders, 1_234);
        assert_eq!(jita.day.volume, 4_842_702_234);
        let domain_row = at(&rows, DOMAIN, 34);
        assert_eq!(domain_row.day.day, DAY_NUMBER);
        assert_eq!(domain_row.day.average, m(50_000));
        assert_eq!(domain_row.day.highest, m(60_000));
        assert_eq!(domain_row.day.lowest, m(45_000));
    }

    #[test]
    fn an_empty_region_list_keeps_every_region() {
        let forge = "3.95,2026-11-30,4.10,3.80,1234,4842702234,stamp,10000002,34";
        let domain = "5.00,2026-11-30,6.00,4.50,7,900,stamp,10000043,34";
        let sinq = "4.25,2026-11-30,4.50,4.00,9,700,stamp,10000032,34";
        let script = Script::with([file(200, archive(&[forge, domain, sinq]))]);

        let rows = fetch_day(&script, DAY, &[]).expect("fetch").expect("a day");

        assert_eq!(rows.len(), 3);
        assert_eq!(at(&rows, FORGE, 34).day.average, m(39_500));
        assert_eq!(at(&rows, DOMAIN, 34).day.average, m(50_000));
        assert_eq!(at(&rows, SINQ, 34).day.average, m(42_500));
    }

    #[test]
    fn a_bad_row_names_its_line() {
        let good = "3.95,2026-11-30,4.10,3.80,1,10,stamp,10000002,34";
        let broken = "oops,2026-11-30,4.10,3.80,1,10,stamp,10000002,34";
        let script = Script::with([file(200, archive(&[good, broken]))]);
        assert_eq!(
            fetch_day(&script, DAY, &[FORGE]),
            Err(MarketError::BadRow {
                line: 3,
                text: broken.to_owned(),
            })
        );

        let other_day = "3.95,2026-12-01,4.10,3.80,1,10,stamp,10000002,34";
        let script = Script::with([file(200, archive(&[other_day]))]);
        assert_eq!(
            fetch_day(&script, DAY, &[FORGE]),
            Err(MarketError::BadRow {
                line: 2,
                text: other_day.to_owned(),
            })
        );
    }

    #[test]
    fn a_missing_day_is_not_an_error() {
        let script = Script::with([file(404, Vec::new())]);
        assert_eq!(fetch_day(&script, DAY, &[FORGE]), Ok(None));
        assert_eq!(script.calls(), vec![URL.to_owned()]);
    }

    #[test]
    fn a_wrong_header_is_a_bad_row() {
        let renamed = HEADER.replacen("region_id", "region", 1);
        let script = Script::with([file(200, archive_with(&renamed, &[]))]);
        assert_eq!(
            fetch_day(&script, DAY, &[FORGE]),
            Err(MarketError::BadRow {
                line: 1,
                text: renamed,
            })
        );
    }

    #[test]
    fn a_bad_archive_is_an_error() {
        let script = Script::with([file(200, b"not bzip2".to_vec())]);
        assert!(matches!(
            fetch_day(&script, DAY, &[FORGE]),
            Err(MarketError::Bzip2(_))
        ));
    }

    #[test]
    fn an_archive_over_the_cap_is_too_large() {
        let huge = vec![b'a'; 32 * 1024 * 1024 + 1];
        let mut encoder = BzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&huge).unwrap();
        let body = encoder.finish().unwrap();
        let script = Script::with([file(200, body)]);
        assert_eq!(
            fetch_day(&script, DAY, &[FORGE]),
            Err(MarketError::TooLarge)
        );
    }
}
