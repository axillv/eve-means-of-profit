#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use mop_core::invention::AttemptRule;
    use mop_core::money::Rate;
    use mop_store::{DefaultInventor, InventionChoice, PlanInventor, Store, StoreError};
    use rusqlite::{Connection, params};

    const HOBGOBLIN: i64 = 1;
    const HOBGOBLIN_T2: u32 = 2456;
    const DECRYPTOR: u32 = 34202;

    fn open(path: &Path, now: i64) -> Store {
        Store::open(path, now).expect("open").store
    }

    fn fresh() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("user.sqlite");
        let mut store = open(&path, 1_000);
        store
            .create_plan(&plan_named("Hobgoblin II × 8"), 1_000)
            .expect("plan");
        store
            .create_plan(&plan_named("Rifter 31"), 1_000)
            .expect("plan");
        (dir, path, store)
    }

    fn plan_named(name: &str) -> mop_store::PlanRecord {
        use mop_core::freight::Packing;
        use mop_market::book::PriceRule;
        use std::collections::BTreeSet;
        mop_store::PlanRecord {
            id: 0,
            name: name.to_owned(),
            product: 2456,
            quantity: 1,
            build: BTreeSet::new(),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: PriceRule::WalkSell,
            route: None,
            service: None,
            packing: Packing::TopUp,
            pasted_stock: String::new(),
            created_at: 0,
            updated_at: 0,
        }
    }

    fn count(path: &Path, sql: &str) -> i64 {
        Connection::open(path)
            .expect("open")
            .query_row(sql, [], |row| row.get(0))
            .expect("count")
    }

    fn raw_setting(path: &Path, key: &str) -> String {
        Connection::open(path)
            .expect("open")
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .expect("setting")
    }

    fn invented(decryptor: Option<u32>) -> InventionChoice {
        InventionChoice {
            invent: true,
            decryptor,
        }
    }

    fn one(part: u32, choice: InventionChoice) -> BTreeMap<u32, InventionChoice> {
        BTreeMap::from([(part, choice)])
    }

    #[test]
    fn a_fresh_store_has_the_defaults() {
        let (_dir, _path, mut store) = fresh();
        assert!(store.plan_invention(HOBGOBLIN).expect("read").is_empty());
        assert!(store.invention_skills().expect("skills").is_empty());
        assert_eq!(store.attempt_rule().expect("rule"), AttemptRule::Expected);
    }

    #[test]
    fn a_choice_is_kept_across_reopening_and_the_default_removes_it() {
        let (_dir, path, mut store) = fresh();
        store
            .set_plan_invention(HOBGOBLIN, HOBGOBLIN_T2, invented(Some(DECRYPTOR)))
            .expect("set");
        drop(store);

        let mut reopened = open(&path, 2_000);
        assert_eq!(
            reopened.plan_invention(HOBGOBLIN).expect("read"),
            one(HOBGOBLIN_T2, invented(Some(DECRYPTOR)))
        );

        let not_invented = InventionChoice {
            invent: false,
            decryptor: None,
        };
        reopened
            .set_plan_invention(HOBGOBLIN, HOBGOBLIN_T2, not_invented)
            .expect("set");
        assert_eq!(
            reopened.plan_invention(HOBGOBLIN).expect("read"),
            one(HOBGOBLIN_T2, not_invented)
        );

        reopened
            .set_plan_invention(HOBGOBLIN, HOBGOBLIN_T2, InventionChoice::default())
            .expect("set");
        assert!(reopened.plan_invention(HOBGOBLIN).expect("read").is_empty());
        assert_eq!(count(&path, "SELECT count(*) FROM plan_invention"), 0);
    }

    #[test]
    fn duplicate_copies_the_rows_and_delete_removes_only_the_original() {
        let (_dir, path, mut store) = fresh();
        store
            .set_plan_invention(HOBGOBLIN, HOBGOBLIN_T2, invented(Some(DECRYPTOR)))
            .expect("set");
        let copy = store.duplicate_plan(HOBGOBLIN, 3_000).expect("duplicate");

        assert_eq!(
            store.plan_invention(copy).expect("read"),
            one(HOBGOBLIN_T2, invented(Some(DECRYPTOR)))
        );

        store.delete_plan(HOBGOBLIN).expect("delete");
        assert!(store.plan_invention(HOBGOBLIN).expect("read").is_empty());
        assert_eq!(
            store.plan_invention(copy).expect("read"),
            one(HOBGOBLIN_T2, invented(Some(DECRYPTOR)))
        );
        assert_eq!(count(&path, "SELECT count(*) FROM plan_invention"), 1);
    }

    #[test]
    fn an_unknown_plan_is_not_found_and_nothing_is_written() {
        let (_dir, path, mut store) = fresh();
        let result = store.set_plan_invention(99, HOBGOBLIN_T2, invented(Some(DECRYPTOR)));
        assert!(matches!(result, Err(StoreError::NotFound)));
        assert_eq!(count(&path, "SELECT count(*) FROM plan_invention"), 0);
    }

    #[test]
    fn skills_are_saved_cleared_and_range_checked() {
        let (_dir, path, mut store) = fresh();
        store.set_invention_skill(11453, 4).expect("skill");
        store.set_invention_skill(23121, 0).expect("skill");
        assert_eq!(
            store.invention_skills().expect("skills"),
            BTreeMap::from([(11453, 4), (23121, 0)])
        );
        assert_eq!(raw_setting(&path, "invention.skill.11453"), "4");
        assert_eq!(raw_setting(&path, "invention.skill.23121"), "0");

        store.clear_invention_skill(23121).expect("clear");
        assert_eq!(
            store.invention_skills().expect("skills"),
            BTreeMap::from([(11453, 4)])
        );
        store.clear_invention_skill(23121).expect("clear again");

        let result = store.set_invention_skill(11453, 6);
        assert!(matches!(
            result,
            Err(StoreError::InvalidCosts(ref reason)) if reason == "skill levels are 0 to 5"
        ));
        assert_eq!(
            store.invention_skills().expect("skills"),
            BTreeMap::from([(11453, 4)])
        );
    }

    #[test]
    fn the_top_invention_skill_is_saved() {
        let (_dir, path, mut store) = fresh();
        store.set_invention_skill(11453, 5).expect("skill");
        assert_eq!(
            store.invention_skills().expect("skills"),
            BTreeMap::from([(11453, 5)])
        );
        assert_eq!(raw_setting(&path, "invention.skill.11453"), "5");
    }

    #[test]
    fn stored_skills_outside_the_rules_are_bad_data() {
        let (_dir, _path, mut store) = fresh();
        store
            .set_setting("invention.skill.11453", "7")
            .expect("raw");
        match store.invention_skills() {
            Err(StoreError::BadData(what)) => assert!(what.contains("invention.skill.11453")),
            other => panic!("expected bad data, got {other:?}"),
        }
        store.clear_setting("invention.skill.11453").expect("clear");
        store.set_setting("invention.skill.abc", "1").expect("raw");
        match store.invention_skills() {
            Err(StoreError::BadData(what)) => assert!(what.contains("invention.skill.abc")),
            other => panic!("expected bad data, got {other:?}"),
        }
        store.clear_setting("invention.skill.abc").expect("clear");
        for value in ["+4", "04", ""] {
            store
                .set_setting("invention.skill.11453", value)
                .expect("raw");
            match store.invention_skills() {
                Err(StoreError::BadData(what)) => {
                    assert!(what.contains("invention.skill.11453"), "value {value:?}");
                }
                other => panic!("value {value:?}: expected bad data, got {other:?}"),
            }
        }
        store.clear_setting("invention.skill.11453").expect("clear");
    }

    #[test]
    fn a_sign_in_a_stored_skill_key_is_bad_data() {
        let (_dir, path, store) = fresh();
        let conn = Connection::open(&path).expect("open");
        conn.execute(
            "INSERT INTO app_settings (key, value) VALUES (?1, ?2)",
            params!["invention.skill.+5", "3"],
        )
        .expect("insert");
        drop(conn);
        match store.invention_skills() {
            Err(StoreError::BadData(what)) => assert!(what.contains("invention.skill.+5")),
            other => panic!("expected bad data, got {other:?}"),
        }
    }

    /// The digits check, from the side of `TypeId` parsing: `u32` accepts a leading sign, so only
    /// the all-digits check refuses a signed key.
    mod signed_skill_keys {
        use super::*;

        #[test]
        fn a_sign_in_a_stored_skill_key_is_bad_data() {
            let (_dir, path, store) = fresh();
            let conn = Connection::open(&path).expect("open");
            conn.execute(
                "INSERT INTO app_settings (key, value) VALUES (?1, ?2)",
                params!["invention.skill.+5", "3"],
            )
            .expect("insert");
            drop(conn);
            match store.invention_skills() {
                Err(StoreError::BadData(what)) => assert!(what.contains("invention.skill.+5")),
                other => panic!("expected bad data, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_attempts_rule_is_saved_and_read_back() {
        let (_dir, path, mut store) = fresh();
        let sure95 = AttemptRule::Confidence(Rate::from_ppm(950_000));
        store.set_attempt_rule(sure95).expect("rule");
        assert_eq!(raw_setting(&path, "invention.attempts"), "95");
        assert_eq!(store.attempt_rule().expect("rule"), sure95);

        store.set_attempt_rule(AttemptRule::Expected).expect("rule");
        assert_eq!(raw_setting(&path, "invention.attempts"), "expected");

        store.set_attempt_rule(sure95).expect("rule");
        let odd = AttemptRule::Confidence(Rate::from_ppm(900_001));
        match store.set_attempt_rule(odd) {
            Err(StoreError::InvalidCosts(reason)) => {
                assert_eq!(reason, "attempts are expected, 80%, 90%, 95% or 99% sure");
            }
            other => panic!("expected invalid costs, got {other:?}"),
        }
        assert_eq!(raw_setting(&path, "invention.attempts"), "95");
    }

    #[test]
    fn every_attempts_rule_reads_back() {
        let (_dir, path, mut store) = fresh();
        let cases = [
            (AttemptRule::Expected, "expected"),
            (AttemptRule::Confidence(Rate::from_ppm(800_000)), "80"),
            (AttemptRule::Confidence(Rate::from_ppm(900_000)), "90"),
            (AttemptRule::Confidence(Rate::from_ppm(950_000)), "95"),
            (AttemptRule::Confidence(Rate::from_ppm(990_000)), "99"),
        ];
        for (rule, text) in cases {
            store.set_attempt_rule(rule).expect("rule");
            assert_eq!(raw_setting(&path, "invention.attempts"), text);
            assert_eq!(store.attempt_rule().expect("rule"), rule);
        }

        let sure99 = AttemptRule::Confidence(Rate::from_ppm(990_000));
        store.set_attempt_rule(sure99).expect("rule");
        drop(store);
        let reopened = open(&path, 1_000);
        assert_eq!(reopened.attempt_rule().expect("rule"), sure99);
    }

    #[test]
    fn a_stored_attempts_value_outside_the_rule_is_bad_data() {
        let (_dir, _path, mut store) = fresh();
        store.set_setting("invention.attempts", "85").expect("raw");
        match store.attempt_rule() {
            Err(StoreError::BadData(what)) => assert!(what.contains("invention.attempts")),
            other => panic!("expected bad data, got {other:?}"),
        }
    }

    #[test]
    fn the_default_inventor_is_saved_read_and_validated() {
        let (_dir, path, mut store) = fresh();
        assert_eq!(
            store.default_inventor().expect("default"),
            DefaultInventor::BestSkilled
        );
        store
            .set_default_inventor(DefaultInventor::Character(90_000_001))
            .expect("set character");
        assert_eq!(raw_setting(&path, "invention.default_inventor"), "90000001");
        assert_eq!(
            store.default_inventor().expect("read"),
            DefaultInventor::Character(90_000_001)
        );
        drop(store);
        let mut reopened = open(&path, 2_000);
        assert_eq!(
            reopened.default_inventor().expect("read"),
            DefaultInventor::Character(90_000_001)
        );

        reopened
            .set_default_inventor(DefaultInventor::BestSkilled)
            .expect("set best");
        assert_eq!(raw_setting(&path, "invention.default_inventor"), "best");
        assert_eq!(
            reopened.default_inventor().expect("read"),
            DefaultInventor::BestSkilled
        );

        assert!(matches!(
            reopened.set_default_inventor(DefaultInventor::Character(0)),
            Err(StoreError::InvalidCosts(_))
        ));
        assert_eq!(raw_setting(&path, "invention.default_inventor"), "best");
        for bad in ["", "0", "-5", "abc", "90000001x", "+90000001"] {
            reopened
                .set_setting("invention.default_inventor", bad)
                .expect("raw");
            match reopened.default_inventor() {
                Err(StoreError::BadData(what)) => {
                    assert!(what.contains("invention.default_inventor"), "{what}");
                }
                other => panic!("value {bad:?}: expected bad data, got {other:?}"),
            }
        }
    }

    #[test]
    fn plan_inventors_save_clear_copy_and_are_removed_with_the_plan() {
        let (_dir, path, mut store) = fresh();
        let plan_one = 1;
        let plan_two = 2;
        assert!(store.plan_inventors(plan_one).expect("empty").is_empty());

        store
            .set_plan_inventor(plan_one, 2456, Some(PlanInventor::BestSkilled))
            .expect("best on one");
        store
            .set_plan_inventor(plan_one, 2457, Some(PlanInventor::Character(90_000_001)))
            .expect("named on one");
        store
            .set_plan_inventor(plan_two, 2456, Some(PlanInventor::Character(90_000_002)))
            .expect("named on two");
        assert_eq!(
            store.plan_inventors(plan_one).expect("one"),
            BTreeMap::from([
                (2456, PlanInventor::BestSkilled),
                (2457, PlanInventor::Character(90_000_001)),
            ])
        );
        assert_eq!(
            store.plan_inventors(plan_two).expect("two"),
            BTreeMap::from([(2456, PlanInventor::Character(90_000_002))])
        );

        // Invalid choices and unknown plans write nothing.
        let before = store.plan_inventors(plan_one).expect("before");
        assert!(matches!(
            store.set_plan_inventor(plan_one, 2456, Some(PlanInventor::Character(0))),
            Err(StoreError::InvalidCosts(_))
        ));
        assert!(matches!(
            store.set_plan_inventor(99, 2456, Some(PlanInventor::BestSkilled)),
            Err(StoreError::NotFound)
        ));
        assert_eq!(store.plan_inventors(plan_one).expect("after"), before);

        // Clearing removes one item's row and leaves the other plan alone.
        store
            .set_plan_inventor(plan_one, 2457, None)
            .expect("clear");
        assert_eq!(
            store.plan_inventors(plan_one).expect("cleared"),
            BTreeMap::from([(2456, PlanInventor::BestSkilled)])
        );
        assert_eq!(
            store.plan_inventors(plan_two).expect("two"),
            BTreeMap::from([(2456, PlanInventor::Character(90_000_002))])
        );
        store
            .set_plan_inventor(plan_one, 2456, Some(PlanInventor::Character(90_000_001)))
            .expect("change");
        store
            .set_plan_inventor(plan_one, 2457, Some(PlanInventor::BestSkilled))
            .expect("set second item");

        let copy = store.duplicate_plan(plan_one, 3_000).expect("duplicate");
        assert_eq!(
            store.plan_inventors(copy).expect("copy"),
            store.plan_inventors(plan_one).expect("one")
        );

        store.delete_plan(plan_one).expect("delete");
        assert!(store.plan_inventors(plan_one).expect("deleted").is_empty());
        assert_eq!(
            count(
                &path,
                "SELECT count(*) FROM plan_inventors WHERE plan_id = 1"
            ),
            0
        );
        assert_eq!(
            store.plan_inventors(copy).expect("copy kept"),
            BTreeMap::from([
                (2456, PlanInventor::Character(90_000_001)),
                (2457, PlanInventor::BestSkilled),
            ])
        );
    }
}
