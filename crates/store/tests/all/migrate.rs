#[cfg(test)]
mod tests {
    use mop_store::{Store, StoreError};
    use rusqlite::types::{FromSql, Value};
    use rusqlite::{Connection, params};
    use std::path::{Path, PathBuf};

    fn raw(path: &Path) -> Connection {
        Connection::open(path).expect("open")
    }

    fn scalar<T: FromSql>(path: &Path, sql: &str) -> T {
        raw(path)
            .query_row(sql, [], |row| row.get(0))
            .expect("scalar")
    }

    fn table_exists(path: &Path, name: &str) -> bool {
        let found: i64 = scalar(
            path,
            &format!("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = '{name}'"),
        );
        found == 1
    }

    fn aside_of(path: &Path) -> PathBuf {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".old-test");
        PathBuf::from(aside)
    }

    /// The layout text a new file holds, read from a file made in a folder of its own.
    fn layout_of_a_new_file() -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("reference.sqlite");
        drop(Store::open(&path, 1_000).expect("open").store);
        scalar(&path, "SELECT layout FROM meta WHERE id = 1")
    }

    /// A file as an earlier test build wrote it: a migrations table, version 8 and one plan.
    fn earlier_test_build_file(path: &Path) {
        raw(path)
            .execute_batch(
                "CREATE TABLE migrations (
                    version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL
                );
                INSERT INTO migrations (version, name, applied_at) VALUES (1, 'initial', 1000);
                CREATE TABLE plans (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
                INSERT INTO plans (id, name) VALUES (1, 'Hobgoblin 10');
                PRAGMA user_version = 8;",
            )
            .expect("earlier file");
    }

    fn settings_fixture(path: &Path, picks: &str) -> Connection {
        let layout = layout_of_a_new_file();
        unmarked_current_file(path, &layout);
        let conn = raw(path);
        for (key, value) in [
            ("trade_routes.picks", picks),
            ("trade_routes.buy_style", "buy_order"),
            ("trade_routes.fill_days", "14"),
            ("trade_routes.buy_structure_fee", "25000"),
        ] {
            conn.execute(
                "INSERT INTO app_settings (key, value) VALUES (?1, ?2)",
                params![key, value],
            )
            .expect("setting");
        }
        conn
    }

    /// A file at step 1 with the usual settings and trade-route setups, marked as step 1.
    fn legacy_fixture(path: &Path, picks: &str) {
        let conn = settings_fixture(path, picks);
        conn.execute(
            "INSERT INTO trade_route_setups
                (id, name, from_station, to_station, cargo_m3, budget, sell_mode, min_margin_ppm)
             VALUES (10, 'Jita to Amarr', 60003760, 60008494, 9500000000, 5000000000000, 1, 0)",
            [],
        )
        .expect("first setup");
        conn.execute(
            "INSERT INTO trade_route_setups
                (id, name, from_station, to_station, cargo_m3, budget, sell_mode, min_margin_ppm)
             VALUES (20, 'Amarr to Jita', 60008494, 60003760, 625000000, NULL, 0, 0)",
            [],
        )
        .expect("second setup");
        conn.pragma_update(None, "application_id", 1_297_043_457)
            .expect("mark step 1");
    }

    /// A file at step 1 with the usual settings and no trade-route setups, marked as step 1.
    fn picks_only_fixture(path: &Path, picks: &str) {
        let conn = settings_fixture(path, picks);
        conn.pragma_update(None, "application_id", 1_297_043_457)
            .expect("mark step 1");
    }

    fn snapshot(path: &Path, sql: &str) -> Vec<String> {
        let conn = raw(path);
        let mut stmt = conn.prepare(sql).expect("prepare");
        let columns = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                let mut parts = Vec::with_capacity(columns);
                for index in 0..columns {
                    let value: Value = row.get(index)?;
                    parts.push(format!("{value:?}"));
                }
                Ok(parts.join("|"))
            })
            .expect("query");
        rows.collect::<rusqlite::Result<Vec<_>>>().expect("rows")
    }

    #[derive(Debug, PartialEq, Eq)]
    struct HubRow(
        i64,
        String,
        i64,
        i64,
        i64,
        i64,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        Option<i64>,
    );

    fn hubs(path: &Path) -> Vec<HubRow> {
        let conn = raw(path);
        let mut stmt = conn
            .prepare(
                "SELECT id, name, from_station, to_station, buy_style, sell_style,
                        fill_days, buy_structure_fee, sell_structure_fee, stock_days,
                        max_per_item, min_sold_day, rate_mode, price_mode, top_n,
                        cargo_m3, budget
                 FROM hubs ORDER BY id",
            )
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| {
                Ok(HubRow(
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                    row.get(12)?,
                    row.get(13)?,
                    row.get(14)?,
                    row.get(15)?,
                    row.get(16)?,
                ))
            })
            .expect("query");
        rows.collect::<rusqlite::Result<Vec<_>>>().expect("rows")
    }

    fn child_ids(path: &Path, table: &str, column: &str, hub: i64) -> Vec<i64> {
        let conn = raw(path);
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {column} FROM {table} WHERE hub = ?1 ORDER BY {column}"
            ))
            .expect("prepare");
        let rows = stmt.query_map([hub], |row| row.get(0)).expect("query");
        rows.collect::<rusqlite::Result<Vec<_>>>().expect("rows")
    }

    /// A file as today's code makes it but without the marker: step 1's layout text, the `meta` row,
    /// `user_version` 0 and one plan.
    fn unmarked_current_file(path: &Path, layout: &str) {
        raw(path).execute_batch(layout).expect("layout");
        let conn = raw(path);
        conn.execute(
            "INSERT INTO meta (id, layout, created_at) VALUES (1, ?1, 1000)",
            [layout],
        )
        .expect("meta");
        conn.execute(
            "INSERT INTO plans (id, name, product, quantity, price_rule, packing, pasted_stock,
                created_at, updated_at)
             VALUES (1, 'Hobgoblin 10', 1, 10, 0, 0, '', 1000, 1000)",
            [],
        )
        .expect("plan");
    }

    #[test]
    fn a_new_file_gets_the_layout_and_nothing_is_set_aside() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");

        let opened = Store::open(&path, 1_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        drop(opened);
        assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM meta"), 1);
        assert_eq!(
            scalar::<String>(&path, "SELECT layout FROM meta"),
            layout_of_a_new_file()
        );
        assert_eq!(scalar::<i64>(&path, "SELECT created_at FROM meta"), 1_000);
        assert_eq!(scalar::<u32>(&path, "PRAGMA user_version"), 0);
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_458);
        assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM hubs"), 0);
        assert!(!table_exists(&path, "migrations"));
        assert!(!aside_of(&path).exists());
        assert!(!dir.path().join("backups").exists());
        assert_eq!(std::fs::read_dir(dir.path()).expect("list").count(), 1);
    }

    #[test]
    fn a_reopened_file_is_opened_as_it_is_and_keeps_what_was_saved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let mut store = Store::open(&path, 1_000).expect("open").store;
        store
            .set_setting("columns.build_buy_list", "volume,share")
            .expect("set");
        drop(store);

        let reopened = Store::open(&path, 2_000).expect("reopen");

        assert_eq!(reopened.started_fresh, None);
        assert_eq!(
            reopened
                .store
                .setting("columns.build_buy_list")
                .expect("setting"),
            Some("volume,share".to_owned())
        );
        assert_eq!(scalar::<i64>(&path, "SELECT created_at FROM meta"), 1_000);
        assert!(!aside_of(&path).exists());
    }

    #[test]
    fn a_file_from_today_without_the_marker_gets_it_and_keeps_its_data() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let layout = layout_of_a_new_file();
        unmarked_current_file(&path, &layout);

        let opened = Store::open(&path, 2_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        drop(opened);
        assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM plans"), 1);
        assert_eq!(scalar::<i64>(&path, "SELECT created_at FROM meta"), 1_000);
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_458);
        assert_eq!(scalar::<u32>(&path, "PRAGMA user_version"), 0);
        assert!(dir.path().join("backups/user-step-1-2000.sqlite").exists());
        assert!(!aside_of(&path).exists());
    }

    #[test]
    fn a_file_from_a_newer_step_is_refused_and_left_as_it_is() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        drop(Store::open(&path, 1_000).expect("open"));
        raw(&path)
            .pragma_update(None, "application_id", 1_297_043_459)
            .expect("mark newer");
        let before = std::fs::read(&path).expect("read");

        let err = Store::open(&path, 2_000).expect_err("must refuse");

        assert!(matches!(err, StoreError::NewerVersion), "{err}");
        assert_eq!(std::fs::read(&path).expect("read"), before);
        assert!(!aside_of(&path).exists());
        assert!(!dir.path().join("backups").exists());
    }

    #[test]
    fn an_empty_file_is_treated_as_a_new_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        std::fs::write(&path, b"").expect("write");

        let opened = Store::open(&path, 1_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        drop(opened);
        assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM meta"), 1);
        assert!(!aside_of(&path).exists());
    }

    #[test]
    fn an_earlier_test_build_file_is_set_aside_unchanged_and_a_new_one_starts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        earlier_test_build_file(&path);
        let before = std::fs::read(&path).expect("read");

        let opened = Store::open(&path, 2_000).expect("open");

        assert_eq!(opened.started_fresh, Some(aside_of(&path)));
        drop(opened);
        assert_eq!(std::fs::read(aside_of(&path)).expect("old file"), before);
        assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM plans"), 0);
        assert_eq!(
            scalar::<String>(&path, "SELECT layout FROM meta"),
            layout_of_a_new_file()
        );
        assert!(!table_exists(&path, "migrations"));
    }

    #[test]
    fn a_second_earlier_file_replaces_the_one_set_aside_before() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        earlier_test_build_file(&path);
        drop(Store::open(&path, 2_000).expect("first"));
        std::fs::remove_file(&path).expect("remove");
        earlier_test_build_file(&path);
        raw(&path)
            .execute("INSERT INTO plans (id, name) VALUES (2, 'Avatar 1')", [])
            .expect("second plan");
        let second = std::fs::read(&path).expect("read");

        let opened = Store::open(&path, 3_000).expect("second");

        assert_eq!(opened.started_fresh, Some(aside_of(&path)));
        drop(opened);
        assert_eq!(std::fs::read(aside_of(&path)).expect("old file"), second);
    }

    #[test]
    fn a_layout_that_differs_by_one_character_is_set_aside() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        drop(Store::open(&path, 1_000).expect("open"));
        raw(&path)
            .execute("UPDATE meta SET layout = layout || ' '", [])
            .expect("change layout");
        let before = std::fs::read(&path).expect("read");

        let opened = Store::open(&path, 2_000).expect("open");

        assert_eq!(opened.started_fresh, Some(aside_of(&path)));
        drop(opened);
        assert_eq!(std::fs::read(aside_of(&path)).expect("old file"), before);
    }

    #[test]
    fn a_meta_table_of_another_shape_is_set_aside() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        raw(&path)
            .execute_batch("CREATE TABLE meta (note TEXT); INSERT INTO meta VALUES ('x');")
            .expect("old file");

        let opened = Store::open(&path, 2_000).expect("open");

        assert_eq!(opened.started_fresh, Some(aside_of(&path)));
    }

    #[test]
    fn a_file_that_is_not_a_database_is_refused_and_left_as_it_is() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        std::fs::write(&path, b"hello").expect("write");

        let err = Store::open(&path, 1_000).expect_err("must refuse");

        assert!(matches!(err, StoreError::Sqlite(_)), "{err}");
        assert_eq!(std::fs::read(&path).expect("read"), b"hello");
        assert!(!aside_of(&path).exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_gives_an_io_error() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path().join("locked");
        std::fs::create_dir(&folder).expect("folder");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).expect("lock");

        let err = Store::open(&folder.join("eve.db"), 1_000).expect_err("must refuse");

        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).expect("unlock");
        assert!(matches!(err, StoreError::Io { .. }), "{err}");
    }

    #[test]
    fn a_path_below_a_plain_file_gives_an_io_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("plain");
        std::fs::write(&file, b"hello").expect("file");

        let err = Store::open(&file.join("eve.db"), 1_000).expect_err("must refuse");

        assert!(matches!(err, StoreError::Io { .. }), "{err}");
        assert_eq!(std::fs::read(&file).expect("read"), b"hello");
    }

    #[test]
    fn a_step_one_file_upgrades_and_copies_hubs_settings_and_picks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        legacy_fixture(&path, "pinned:34,36;hidden:35");
        let plans_before = snapshot(&path, "SELECT * FROM plans ORDER BY id");
        let settings_before = snapshot(&path, "SELECT * FROM app_settings ORDER BY key");
        let setups_before = snapshot(&path, "SELECT * FROM trade_route_setups ORDER BY id");

        let opened = Store::open(&path, 2_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        drop(opened);
        assert!(dir.path().join("backups/user-step-1-2000.sqlite").exists());
        assert_eq!(
            snapshot(&path, "SELECT * FROM plans ORDER BY id"),
            plans_before
        );
        assert_eq!(
            snapshot(&path, "SELECT * FROM app_settings ORDER BY key"),
            settings_before
        );
        assert_eq!(
            snapshot(&path, "SELECT * FROM trade_route_setups ORDER BY id"),
            setups_before
        );
        assert_eq!(
            hubs(&path),
            vec![
                HubRow(
                    1,
                    "Jita to Amarr".to_owned(),
                    60_003_760,
                    60_008_494,
                    1,
                    1,
                    Some(14),
                    Some(25_000),
                    None,
                    7,
                    2_000_000_000_000,
                    5,
                    0,
                    0,
                    50,
                    9_500_000_000,
                    Some(5_000_000_000_000),
                ),
                HubRow(
                    2,
                    "Amarr to Jita".to_owned(),
                    60_008_494,
                    60_003_760,
                    0,
                    0,
                    None,
                    None,
                    None,
                    7,
                    2_000_000_000_000,
                    5,
                    0,
                    0,
                    50,
                    625_000_000,
                    None,
                ),
            ]
        );
        assert_eq!(child_ids(&path, "hub_stock_items", "type_id", 1), [34, 36]);
        assert_eq!(child_ids(&path, "hub_hidden", "type_id", 1), [35]);
        assert!(child_ids(&path, "hub_stock_items", "type_id", 2).is_empty());
        assert!(child_ids(&path, "hub_hidden", "type_id", 2).is_empty());
    }

    #[test]
    fn picks_with_an_empty_hidden_list_copy_only_the_pinned_items() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        legacy_fixture(&path, "pinned:34;hidden:");

        drop(Store::open(&path, 2_000).expect("open"));

        assert_eq!(child_ids(&path, "hub_stock_items", "type_id", 1), [34]);
        assert!(child_ids(&path, "hub_hidden", "type_id", 1).is_empty());
    }

    #[test]
    fn invalid_picks_copy_no_items_and_leave_the_setting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        legacy_fixture(&path, "pinned:1,2,");

        drop(Store::open(&path, 2_000).expect("open"));

        assert!(child_ids(&path, "hub_stock_items", "type_id", 1).is_empty());
        assert!(child_ids(&path, "hub_hidden", "type_id", 1).is_empty());
        assert_eq!(
            scalar::<String>(
                &path,
                "SELECT value FROM app_settings WHERE key = 'trade_routes.picks'"
            ),
            "pinned:1,2,"
        );
    }

    #[test]
    fn picks_without_setups_still_make_one_default_hub() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        picks_only_fixture(&path, "pinned:34;hidden:35");

        drop(Store::open(&path, 2_000).expect("open"));

        assert_eq!(
            hubs(&path),
            vec![HubRow(
                1,
                "Jita to Amarr".to_owned(),
                60_003_760,
                60_008_494,
                1,
                1,
                Some(14),
                Some(25_000),
                None,
                7,
                2_000_000_000_000,
                5,
                0,
                0,
                50,
                625_000_000,
                None,
            )]
        );
        assert_eq!(child_ids(&path, "hub_stock_items", "type_id", 1), [34]);
        assert_eq!(child_ids(&path, "hub_hidden", "type_id", 1), [35]);
    }

    #[test]
    fn picks_without_items_or_invalid_do_not_make_a_hub() {
        for picks in ["pinned:;hidden:", "pinned:1,2,"] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("eve.db");
            picks_only_fixture(&path, picks);

            drop(Store::open(&path, 2_000).expect("open"));

            assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM hubs"), 0);
        }
    }

    #[test]
    fn hub_reads_keep_history_and_go_with_the_hub() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        drop(Store::open(&path, 1_000).expect("open"));
        let conn = raw(&path);
        conn.pragma_update(None, "foreign_keys", true)
            .expect("foreign keys");
        conn.execute(
            "INSERT INTO hubs (id, name, cargo_m3) VALUES (1, 'Jita to Amarr', 1000)",
            [],
        )
        .expect("hub");
        let insert = "INSERT INTO hub_reads
            (hub, type_id, at, listed_units, seller_count, your_7d_units, region_7d_units)
            VALUES (1, 34, ?1, 0, 0, 0, 0)";
        conn.execute(insert, [1_000_i64]).expect("first read");
        conn.execute(insert, [2_000_i64]).expect("second read");
        match conn.execute(insert, [1_000_i64]) {
            Err(rusqlite::Error::SqliteFailure(..)) => {}
            other => panic!("expected the duplicate read to be refused, got {other:?}"),
        }
        let reads: i64 = conn
            .query_row(
                "SELECT count(*) FROM hub_reads WHERE hub = 1 AND type_id = 34",
                [],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(reads, 2);
        conn.execute("DELETE FROM hubs WHERE id = 1", [])
            .expect("delete hub");
        let reads: i64 = conn
            .query_row("SELECT count(*) FROM hub_reads", [], |row| row.get(0))
            .expect("count");
        assert_eq!(reads, 0);
    }
}
