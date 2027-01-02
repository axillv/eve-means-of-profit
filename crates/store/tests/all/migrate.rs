#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use mop_core::freight::{CargoLine, Packing, quote};
    use mop_core::money::Money;
    use mop_core::net_worth::{CharacterKey, Part, Record, Snapshot};
    use mop_core::volume::Volume;
    use mop_store::hubs::Hauling;
    use mop_store::{RouteEnd, RouteRow, Store, StoreError, copy_database};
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

    fn imported(character: CharacterKey, at: i64, parts: BTreeMap<Part, Money>) -> Record {
        Record {
            character,
            at,
            snapshot: Snapshot::Imported(parts),
        }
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
        i64,
        i64,
        i64,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
    );

    fn hubs(path: &Path) -> Vec<HubRow> {
        let conn = raw(path);
        let mut stmt = conn
            .prepare(
                "SELECT id, name, from_station, to_station, buy_style, sell_style,
                        fill_days, buy_structure_fee, sell_structure_fee, stock_days,
                        max_per_item, min_sold_day, rate_mode, price_mode, top_n,
                        cargo_m3, budget, outbid, undercut, hauling, service, own_per_m3,
                        own_per_jump, own_per_contract, own_collateral_ppm, own_minimum,
                        own_max_m3, own_max_collateral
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
                    row.get(17)?,
                    row.get(18)?,
                    row.get(19)?,
                    row.get(20)?,
                    row.get(21)?,
                    row.get(22)?,
                    row.get(23)?,
                    row.get(24)?,
                    row.get(25)?,
                    row.get(26)?,
                    row.get(27)?,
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
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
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
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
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
            .pragma_update(None, "application_id", 1_297_043_466)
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
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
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
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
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
                0,
                0,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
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

    const STEP_ONE_LAYOUT: &str = r#"
CREATE TABLE meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    layout TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE facilities (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL CHECK (length(name) > 0),
    structure INTEGER CHECK (structure >= 0),
    security INTEGER NOT NULL,
    system INTEGER CHECK (system IS NULL OR system > 0),
    tax_ppm INTEGER CHECK (tax_ppm IS NULL OR tax_ppm BETWEEN 0 AND 1000000)
);
CREATE TABLE facility_rigs (
    facility_id INTEGER NOT NULL REFERENCES facilities (id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    PRIMARY KEY (facility_id, position)
);
CREATE TABLE routes (
    id INTEGER PRIMARY KEY,
    from_system INTEGER NOT NULL CHECK (from_system >= 0),
    to_system INTEGER NOT NULL CHECK (to_system >= 0),
    UNIQUE (from_system, to_system)
);
CREATE TABLE services (
    id INTEGER PRIMARY KEY,
    route_id INTEGER NOT NULL REFERENCES routes (id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(name) > 0),
    per_m3 INTEGER CHECK (per_m3 >= 0),
    per_jump INTEGER CHECK (per_jump >= 0),
    per_contract INTEGER CHECK (per_contract >= 0),
    collateral_ppm INTEGER CHECK (collateral_ppm >= 0),
    minimum INTEGER CHECK (minimum >= 0),
    max_m3 INTEGER CHECK (max_m3 >= 0),
    max_collateral INTEGER CHECK (max_collateral >= 0),
    route_kind INTEGER NOT NULL,
    jumps_override INTEGER CHECK (jumps_override >= 0)
);
CREATE TABLE trade_route_setups (
    id INTEGER PRIMARY KEY,
    name TEXT COLLATE NOCASE NOT NULL UNIQUE CHECK (length(name) > 0),
    from_station INTEGER NOT NULL CHECK (from_station >= 0),
    to_station INTEGER NOT NULL CHECK (to_station >= 0),
    cargo_m3 INTEGER NOT NULL CHECK (cargo_m3 >= 0),
    budget INTEGER CHECK (budget >= 0),
    sell_mode INTEGER NOT NULL CHECK (sell_mode IN (0, 1)),
    min_margin_ppm INTEGER NOT NULL CHECK (min_margin_ppm BETWEEN 0 AND 1000000),
    service INTEGER REFERENCES services (id) ON DELETE SET NULL
);
CREATE TABLE plans (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL CHECK (length(name) > 0),
    product INTEGER NOT NULL CHECK (product >= 0),
    quantity INTEGER NOT NULL CHECK (quantity >= 1),
    manufacturing INTEGER REFERENCES facilities (id),
    reactions INTEGER REFERENCES facilities (id),
    price_rule INTEGER NOT NULL,
    route INTEGER REFERENCES routes (id),
    service INTEGER REFERENCES services (id) ON DELETE SET NULL,
    packing INTEGER NOT NULL,
    pasted_stock TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    position INTEGER NOT NULL DEFAULT 0,
    reserve INTEGER NOT NULL DEFAULT 0 CHECK (reserve IN (0, 1)),
    stock_source INTEGER NOT NULL DEFAULT 0 CHECK (stock_source IN (0, 1)),
    sell_mode INTEGER NOT NULL DEFAULT 0 CHECK (sell_mode IN (0, 1)),
    stage INTEGER NOT NULL DEFAULT 0 CHECK (stage BETWEEN 0 AND 4),
    stage_override INTEGER CHECK (stage_override IS NULL OR stage_override BETWEEN 0 AND 4)
);
CREATE TABLE plan_build (
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    PRIMARY KEY (plan_id, type_id)
);
CREATE TABLE plan_products (
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    quantity INTEGER NOT NULL CHECK (quantity >= 1),
    PRIMARY KEY (plan_id, position),
    UNIQUE (plan_id, type_id)
);
CREATE TABLE plan_me (
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    me INTEGER NOT NULL CHECK (me BETWEEN 0 AND 10),
    PRIMARY KEY (plan_id, type_id)
);
CREATE TABLE plan_stock_characters (
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    character_id INTEGER NOT NULL CHECK (character_id > 0),
    PRIMARY KEY (plan_id, character_id)
) WITHOUT ROWID;
CREATE TABLE plan_stock_places (
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    location_id INTEGER NOT NULL,
    PRIMARY KEY (plan_id, location_id)
) WITHOUT ROWID;
CREATE TABLE plan_manual_prices (
    plan INTEGER NOT NULL REFERENCES plans (id),
    type_id INTEGER NOT NULL,
    per_unit INTEGER NOT NULL,
    set_at INTEGER NOT NULL,
    PRIMARY KEY (plan, type_id)
) WITHOUT ROWID;
CREATE TABLE plan_invention (
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL,
    invent INTEGER NOT NULL CHECK (invent IN (0, 1)),
    decryptor INTEGER,
    PRIMARY KEY (plan_id, type_id)
) WITHOUT ROWID;
CREATE TABLE job_assignments (
    job_id INTEGER PRIMARY KEY,
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    assigned_at INTEGER NOT NULL
);
CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE item_sets (
    id INTEGER PRIMARY KEY
);
CREATE TABLE item_set_items (
    set_id INTEGER NOT NULL REFERENCES item_sets (id),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    units INTEGER NOT NULL CHECK (units >= 0),
    PRIMARY KEY (set_id, type_id)
);
CREATE TABLE net_worth_records (
    id INTEGER PRIMARY KEY,
    character_id INTEGER CHECK (character_id >= 0),
    character_name TEXT CHECK (length(character_name) > 0),
    at INTEGER NOT NULL,
    kind INTEGER NOT NULL CHECK (kind BETWEEN 0 AND 2),
    wallet INTEGER CHECK (wallet >= 0),
    sell_orders INTEGER CHECK (sell_orders >= 0),
    buy_escrow INTEGER CHECK (buy_escrow >= 0),
    assets_set INTEGER REFERENCES item_sets (id),
    jobs_set INTEGER REFERENCES item_sets (id),
    CHECK ((character_id IS NULL) <> (character_name IS NULL))
);
CREATE INDEX net_worth_records_by_at ON net_worth_records (at);
CREATE INDEX net_worth_records_by_character ON net_worth_records (character_id, character_name, at);
CREATE TABLE net_worth_imported (
    record_id INTEGER NOT NULL REFERENCES net_worth_records (id),
    part INTEGER NOT NULL CHECK (part BETWEEN 0 AND 7),
    amount INTEGER NOT NULL CHECK (amount >= 0),
    PRIMARY KEY (record_id, part)
) WITHOUT ROWID;
CREATE TABLE item_prices (
    day INTEGER NOT NULL,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    lowest_sell INTEGER CHECK (lowest_sell >= 0),
    highest_buy INTEGER CHECK (highest_buy >= 0),
    average INTEGER CHECK (average >= 0),
    PRIMARY KEY (day, type_id)
) WITHOUT ROWID;
CREATE INDEX item_prices_by_type ON item_prices (type_id, day);
CREATE TABLE net_worth_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    basis INTEGER NOT NULL CHECK (basis BETWEEN 0 AND 3)
);
CREATE TABLE net_worth_shown (
    id INTEGER PRIMARY KEY,
    part INTEGER NOT NULL UNIQUE CHECK (part BETWEEN 0 AND 7)
);
CREATE TABLE structure_names (
    structure_id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    set_at INTEGER NOT NULL
);
CREATE TABLE stockpiles (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL CHECK (length(name) > 0),
    group_name TEXT,
    multiplier INTEGER NOT NULL CHECK (multiplier >= 1),
    position INTEGER NOT NULL CHECK (position >= 0),
    short_mode INTEGER NOT NULL DEFAULT 0 CHECK (short_mode IN (0, 1))
);
CREATE TABLE stockpile_targets (
    stockpile INTEGER NOT NULL REFERENCES stockpiles (id) ON DELETE CASCADE,
    type INTEGER NOT NULL CHECK (type >= 0),
    units INTEGER NOT NULL CHECK (units >= 1),
    ignore_multiplier INTEGER NOT NULL CHECK (ignore_multiplier IN (0, 1)),
    PRIMARY KEY (stockpile, type)
) WITHOUT ROWID;
CREATE TABLE stockpile_includes (
    parent INTEGER NOT NULL REFERENCES stockpiles (id) ON DELETE CASCADE,
    child INTEGER NOT NULL REFERENCES stockpiles (id) ON DELETE RESTRICT,
    count INTEGER NOT NULL CHECK (count >= 1),
    PRIMARY KEY (parent, child),
    CHECK (parent <> child)
) WITHOUT ROWID;
CREATE TABLE stockpile_filters (
    id INTEGER PRIMARY KEY,
    stockpile INTEGER NOT NULL REFERENCES stockpiles (id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    place_kind INTEGER NOT NULL CHECK (place_kind BETWEEN 0 AND 3),
    place_id INTEGER CHECK (place_id >= 0),
    assets INTEGER NOT NULL CHECK (assets IN (0, 1)),
    sell_orders INTEGER NOT NULL CHECK (sell_orders IN (0, 1)),
    buy_orders INTEGER NOT NULL CHECK (buy_orders IN (0, 1)),
    jobs INTEGER NOT NULL CHECK (jobs IN (0, 1)),
    CHECK ((place_kind = 0) = (place_id IS NULL)),
    CHECK (assets + sell_orders + buy_orders + jobs >= 1)
);
CREATE TABLE stockpile_filter_characters (
    filter INTEGER NOT NULL REFERENCES stockpile_filters (id) ON DELETE CASCADE,
    character INTEGER NOT NULL CHECK (character >= 0),
    PRIMARY KEY (filter, character)
) WITHOUT ROWID;
CREATE TABLE fee_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    accounting INTEGER NOT NULL CHECK (accounting BETWEEN 0 AND 5),
    broker_relations INTEGER NOT NULL CHECK (broker_relations BETWEEN 0 AND 5),
    faction_standing INTEGER NOT NULL CHECK (faction_standing BETWEEN -1000 AND 1000),
    corporation_standing INTEGER NOT NULL CHECK (corporation_standing BETWEEN -1000 AND 1000),
    broker_override_ppm INTEGER CHECK (broker_override_ppm IS NULL OR broker_override_ppm BETWEEN 0 AND 1000000)
);
CREATE TABLE history_markets (
    id INTEGER PRIMARY KEY,
    kind INTEGER NOT NULL,
    place INTEGER NOT NULL,
    daily_days INTEGER NOT NULL,
    total_days INTEGER,
    enabled INTEGER NOT NULL,
    UNIQUE (kind, place)
);
INSERT INTO history_markets (kind, place, daily_days, total_days, enabled)
    VALUES (0, 10000002, 90, NULL, 1);
CREATE TABLE price_history (
    market INTEGER NOT NULL REFERENCES history_markets (id),
    type_id INTEGER NOT NULL,
    side INTEGER NOT NULL,
    day INTEGER NOT NULL,
    min INTEGER NOT NULL,
    max INTEGER NOT NULL,
    weighted_average INTEGER NOT NULL,
    median INTEGER NOT NULL,
    five_percent INTEGER NOT NULL,
    volume INTEGER NOT NULL,
    orders INTEGER NOT NULL,
    PRIMARY KEY (market, type_id, side, day)
) WITHOUT ROWID;
CREATE TABLE market_history (
    type_id INTEGER CHECK (type_id >= 0),
    region INTEGER NOT NULL CHECK (region >= 0),
    day INTEGER CHECK (day >= 0),
    average INTEGER CHECK (average >= 0),
    highest INTEGER CHECK (highest >= 0),
    lowest INTEGER CHECK (lowest >= 0),
    volume INTEGER CHECK (volume >= 0),
    orders INTEGER CHECK (orders >= 0),
    PRIMARY KEY (type_id, region, day)
) WITHOUT ROWID;
CREATE TABLE point_prices (
    at INTEGER PRIMARY KEY,
    published_at INTEGER
);
CREATE TABLE point_price_rows (
    at INTEGER NOT NULL REFERENCES point_prices (at),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    side INTEGER NOT NULL CHECK (side IN (0, 1)),
    min INTEGER NOT NULL CHECK (min >= 0),
    max INTEGER NOT NULL CHECK (max >= 0),
    weighted_average INTEGER NOT NULL CHECK (weighted_average >= 0),
    median INTEGER NOT NULL CHECK (median >= 0),
    five_percent INTEGER NOT NULL CHECK (five_percent >= 0),
    volume INTEGER NOT NULL CHECK (volume >= 0),
    orders INTEGER NOT NULL CHECK (orders >= 0),
    PRIMARY KEY (at, type_id, side)
) WITHOUT ROWID;
CREATE TABLE point_price_gone (
    at INTEGER NOT NULL REFERENCES point_prices (at),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    side INTEGER NOT NULL CHECK (side IN (0, 1)),
    PRIMARY KEY (at, type_id, side)
) WITHOUT ROWID;
CREATE TABLE history_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    limit_bytes INTEGER,
    auto_refresh INTEGER NOT NULL
);
INSERT INTO history_settings (id, limit_bytes, auto_refresh) VALUES (1, NULL, 1);
CREATE TABLE order_books (
    region INTEGER NOT NULL CHECK (region >= 0),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (region, type_id)
) WITHOUT ROWID;
CREATE TABLE order_book_orders (
    region INTEGER NOT NULL CHECK (region >= 0),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    order_id INTEGER NOT NULL CHECK (order_id >= 0),
    location_id INTEGER NOT NULL CHECK (location_id >= 0),
    system_id INTEGER NOT NULL CHECK (system_id >= 0),
    is_buy INTEGER NOT NULL CHECK (is_buy IN (0, 1)),
    price INTEGER NOT NULL CHECK (price >= 0),
    volume_remain INTEGER NOT NULL CHECK (volume_remain >= 0),
    range TEXT NOT NULL,
    PRIMARY KEY (region, type_id, order_id),
    FOREIGN KEY (region, type_id) REFERENCES order_books (region, type_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY,
    name TEXT COLLATE NOCASE NOT NULL UNIQUE CHECK (length(name) > 0)
);
CREATE TABLE account_characters (
    character_id INTEGER PRIMARY KEY CHECK (character_id >= 0),
    account_id INTEGER NOT NULL REFERENCES accounts (id)
);
CREATE TABLE plex_counts (
    account_id INTEGER NOT NULL REFERENCES accounts (id),
    at INTEGER NOT NULL,
    count INTEGER NOT NULL CHECK (count >= 0),
    PRIMARY KEY (account_id, at)
) WITHOUT ROWID;
CREATE TABLE price_rule_changes (
    target_kind INTEGER NOT NULL CHECK (target_kind BETWEEN 0 AND 2),
    target_id INTEGER NOT NULL CHECK (target_id >= 0),
    at INTEGER NOT NULL,
    kind INTEGER CHECK (kind IN (0, 1)),
    market_rule INTEGER,
    fixed INTEGER CHECK (fixed >= 0),
    PRIMARY KEY (target_kind, target_id, at)
) WITHOUT ROWID;
CREATE TABLE blueprint_fetches (
    character_id INTEGER PRIMARY KEY,
    fetched_at INTEGER NOT NULL
);
CREATE TABLE blueprints (
    character_id INTEGER NOT NULL,
    item_id INTEGER NOT NULL,
    type_id INTEGER NOT NULL,
    location_id INTEGER NOT NULL,
    flag TEXT,
    stack INTEGER NOT NULL CHECK (stack >= 1),
    runs INTEGER CHECK (runs IS NULL OR (runs >= 1 AND stack = 1)),
    me INTEGER NOT NULL CHECK (me BETWEEN 0 AND 10),
    te INTEGER NOT NULL CHECK (te BETWEEN 0 AND 20),
    PRIMARY KEY (character_id, item_id)
) WITHOUT ROWID;
CREATE TABLE blueprint_overrides (
    blueprint_id INTEGER PRIMARY KEY,
    me INTEGER NOT NULL CHECK (me BETWEEN 0 AND 10),
    te INTEGER NOT NULL CHECK (te BETWEEN 0 AND 20),
    price_paid INTEGER CHECK (price_paid IS NULL OR price_paid >= 0),
    set_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE plan_blueprints (
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    blueprint_id INTEGER NOT NULL,
    me INTEGER NOT NULL CHECK (me BETWEEN 0 AND 10),
    te INTEGER NOT NULL CHECK (te BETWEEN 0 AND 20),
    price_paid INTEGER CHECK (price_paid IS NULL OR price_paid >= 0),
    set_at INTEGER NOT NULL,
    PRIMARY KEY (plan_id, blueprint_id)
) WITHOUT ROWID;
CREATE TABLE wallet_journal_fetches (
    character_id INTEGER PRIMARY KEY,
    fetched_at INTEGER NOT NULL
);
CREATE TABLE wallet_journal (
    character_id INTEGER NOT NULL,
    id INTEGER NOT NULL CHECK (id >= 0),
    at INTEGER NOT NULL,
    ref_type TEXT NOT NULL CHECK (length(ref_type) > 0),
    ref_id INTEGER,
    first_party_id INTEGER,
    second_party_id INTEGER,
    amount INTEGER,
    balance INTEGER,
    reason TEXT,
    tax INTEGER,
    tax_receiver_id INTEGER,
    context_id INTEGER,
    context_id_type TEXT,
    description TEXT NOT NULL,
    PRIMARY KEY (character_id, id)
) WITHOUT ROWID;
CREATE INDEX wallet_journal_by_at ON wallet_journal (character_id, at);
CREATE TABLE wallet_transactions_fetches (
    character_id INTEGER PRIMARY KEY,
    fetched_at INTEGER NOT NULL
);
CREATE TABLE wallet_transactions (
    character_id INTEGER NOT NULL,
    transaction_id INTEGER NOT NULL CHECK (transaction_id >= 0),
    at INTEGER NOT NULL,
    client_id INTEGER NOT NULL,
    is_buy INTEGER NOT NULL CHECK (is_buy IN (0, 1)),
    is_personal INTEGER NOT NULL CHECK (is_personal IN (0, 1)),
    journal_ref_id INTEGER NOT NULL,
    location_id INTEGER NOT NULL,
    quantity INTEGER NOT NULL CHECK (quantity >= 1),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    unit_price INTEGER NOT NULL CHECK (unit_price >= 0),
    PRIMARY KEY (character_id, transaction_id)
) WITHOUT ROWID;
CREATE INDEX wallet_transactions_by_at ON wallet_transactions (character_id, at);
CREATE TABLE asset_state (
    character_id INTEGER NOT NULL CHECK (character_id >= 0),
    item_id INTEGER NOT NULL CHECK (item_id >= 1),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    quantity INTEGER NOT NULL CHECK (quantity >= 0),
    location_id INTEGER NOT NULL CHECK (location_id >= 1),
    flag TEXT,
    singleton INTEGER NOT NULL CHECK (singleton IN (0, 1)),
    PRIMARY KEY (character_id, item_id)
) WITHOUT ROWID;
CREATE TABLE order_state (
    character_id INTEGER NOT NULL CHECK (character_id >= 0),
    order_id INTEGER NOT NULL CHECK (order_id >= 1),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    location_id INTEGER NOT NULL CHECK (location_id >= 1),
    is_buy INTEGER NOT NULL CHECK (is_buy IN (0, 1)),
    price INTEGER NOT NULL CHECK (price >= 0),
    volume_remain INTEGER NOT NULL CHECK (volume_remain >= 0),
    PRIMARY KEY (character_id, order_id)
) WITHOUT ROWID;
CREATE TABLE job_state (
    character_id INTEGER NOT NULL CHECK (character_id >= 0),
    job_id INTEGER NOT NULL CHECK (job_id >= 1),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    runs INTEGER NOT NULL CHECK (runs >= 0),
    facility_id INTEGER NOT NULL CHECK (facility_id >= 1),
    state TEXT NOT NULL,
    cost INTEGER CHECK (cost IS NULL OR cost >= 0),
    PRIMARY KEY (character_id, job_id)
) WITHOUT ROWID;
CREATE TABLE change_list (
    seq INTEGER PRIMARY KEY,
    character_id INTEGER NOT NULL CHECK (character_id >= 0),
    kind INTEGER NOT NULL CHECK (kind BETWEEN 0 AND 2),
    entity_id INTEGER NOT NULL CHECK (entity_id >= 1),
    at INTEGER NOT NULL CHECK (at >= 0),
    event INTEGER NOT NULL CHECK (event BETWEEN 0 AND 2),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    quantity INTEGER NOT NULL CHECK (quantity >= 0),
    place INTEGER NOT NULL CHECK (place >= 0),
    price INTEGER CHECK (price IS NULL OR price >= 0),
    state TEXT
);
CREATE INDEX change_list_by_character_time ON change_list (character_id, at);
CREATE INDEX change_list_by_kind_id_time ON change_list (kind, entity_id, at);
"#;

    fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        PathBuf::from(sidecar)
    }

    fn committed_value(id: i64) -> String {
        format!("c-{id:05}-{}", "x".repeat(96))
    }

    /// Writes 5000 committed rows, starts a save that changes them all, and copies the database
    /// and its hot journal aside while the save is still open.
    fn crashed_pair(source: &Path, live: &Path) {
        let conn = Connection::open(source).expect("source opens");
        conn.pragma_update(None, "application_id", 0x4D4F_5002)
            .expect("application id");
        conn.execute_batch("CREATE TABLE rows (id INTEGER PRIMARY KEY, value TEXT NOT NULL)")
            .expect("table");
        conn.execute_batch("BEGIN").expect("begin insert");
        {
            let mut insert = conn
                .prepare("INSERT INTO rows (id, value) VALUES (?1, ?2)")
                .expect("insert prepares");
            for id in 1..=5000 {
                insert
                    .execute(params![id, committed_value(id)])
                    .expect("row");
            }
        }
        conn.execute_batch("COMMIT").expect("commit");
        conn.pragma_update(None, "cache_size", 5)
            .expect("small cache");
        conn.execute_batch("BEGIN").expect("begin save");
        conn.execute("UPDATE rows SET value = 'u' || substr(value, 2)", [])
            .expect("update");
        let journal = sidecar_path(source, "-journal");
        assert!(
            std::fs::metadata(&journal).is_ok_and(|meta| meta.len() > 0),
            "the hot journal reached the disk"
        );
        std::fs::copy(source, live).expect("database copied");
        std::fs::copy(&journal, sidecar_path(live, "-journal")).expect("journal copied");
        conn.execute_batch("ROLLBACK").expect("rollback");
    }

    #[test]
    fn copy_database_restores_a_crashed_pair_and_keeps_its_application_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source.sqlite");
        let crashed = dir.path().join("crashed.sqlite");
        crashed_pair(&source, &crashed);
        let copy = dir.path().join("copy.sqlite");

        copy_database(&crashed, &copy).expect("copy");

        let conn = Connection::open(&copy).expect("copy opens");
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .expect("integrity check");
        assert_eq!(integrity, "ok");
        let application_id: i32 = conn
            .query_row("PRAGMA application_id", [], |row| row.get(0))
            .expect("application id");
        assert_eq!(application_id, 0x4D4F_5002);
        let mut stmt = conn
            .prepare("SELECT id, value FROM rows ORDER BY id")
            .expect("rows select");
        let rows: Vec<(i64, String)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("rows query")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("rows");
        assert_eq!(rows.len(), 5000);
        for (id, value) in rows {
            assert_eq!(value, committed_value(id));
        }
    }

    #[test]
    fn copy_database_does_not_create_a_missing_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing.sqlite");
        let copy = dir.path().join("copy.sqlite");

        assert!(
            copy_database(&missing, &copy).is_err(),
            "a missing source must fail"
        );

        assert!(!missing.exists());
        assert!(!copy.exists());
        assert!(!sidecar_path(&copy, ".tmp").exists());
    }

    #[test]
    fn a_failing_copy_leaves_an_older_destination_as_it_was() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source.sqlite");
        drop(Store::open(&source, 1_000).expect("open"));
        let copy = dir.path().join("copy.sqlite");
        std::fs::write(&copy, b"older copy").expect("old copy");
        let temporary = sidecar_path(&copy, ".tmp");
        std::fs::create_dir(&temporary).expect("obstacle folder");

        assert!(
            copy_database(&source, &copy).is_err(),
            "a failing copy must fail"
        );

        assert_eq!(std::fs::read(&copy).expect("old copy"), b"older copy");
        assert!(temporary.is_dir(), "the obstacle folder is left alone");
    }

    const STEP_TWO_LAYOUT: &str = r#"
CREATE TABLE hubs (
    id INTEGER PRIMARY KEY,
    name TEXT COLLATE NOCASE NOT NULL UNIQUE CHECK (length(name) > 0),
    from_station INTEGER NOT NULL DEFAULT 60003760,
    to_station INTEGER NOT NULL DEFAULT 60008494,
    buy_style INTEGER NOT NULL DEFAULT 0 CHECK (buy_style IN (0, 1)),
    sell_style INTEGER NOT NULL DEFAULT 1 CHECK (sell_style IN (0, 1)),
    fill_days INTEGER CHECK (fill_days BETWEEN 1 AND 365),
    buy_structure_fee INTEGER CHECK (buy_structure_fee BETWEEN 0 AND 500000),
    sell_structure_fee INTEGER CHECK (sell_structure_fee BETWEEN 0 AND 500000),
    stock_days INTEGER NOT NULL DEFAULT 7,
    max_per_item INTEGER NOT NULL DEFAULT 2000000000000,
    min_sold_day INTEGER NOT NULL DEFAULT 5,
    rate_mode INTEGER NOT NULL DEFAULT 0 CHECK (rate_mode IN (0, 1)),
    price_mode INTEGER NOT NULL DEFAULT 0 CHECK (price_mode IN (0, 1)),
    top_n INTEGER NOT NULL DEFAULT 50,
    cargo_m3 INTEGER NOT NULL CHECK (cargo_m3 >= 0),
    budget INTEGER CHECK (budget >= 0)
);
CREATE TABLE hub_stock_items (
    hub INTEGER NOT NULL REFERENCES hubs (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    PRIMARY KEY (hub, type_id)
) WITHOUT ROWID;
CREATE TABLE hub_hidden (
    hub INTEGER NOT NULL REFERENCES hubs (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    PRIMARY KEY (hub, type_id)
) WITHOUT ROWID;
CREATE TABLE hub_item_styles (
    hub INTEGER NOT NULL REFERENCES hubs (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    buy_style INTEGER NOT NULL CHECK (buy_style IN (0, 1)),
    PRIMARY KEY (hub, type_id)
) WITHOUT ROWID;
CREATE TABLE hub_characters (
    hub INTEGER NOT NULL REFERENCES hubs (id) ON DELETE CASCADE,
    character_id INTEGER NOT NULL CHECK (character_id > 0),
    PRIMARY KEY (hub, character_id)
) WITHOUT ROWID;
CREATE TABLE hub_reads (
    hub INTEGER NOT NULL REFERENCES hubs (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    at INTEGER NOT NULL,
    listed_units INTEGER NOT NULL CHECK (listed_units >= 0),
    seller_count INTEGER NOT NULL CHECK (seller_count >= 0),
    your_7d_units INTEGER NOT NULL CHECK (your_7d_units >= 0),
    region_7d_units INTEGER NOT NULL CHECK (region_7d_units >= 0),
    PRIMARY KEY (hub, type_id, at)
) WITHOUT ROWID;
CREATE TABLE order_placements (
    character_id INTEGER NOT NULL CHECK (character_id >= 0),
    order_id INTEGER NOT NULL CHECK (order_id >= 1),
    issued INTEGER NOT NULL,
    location_id INTEGER NOT NULL CHECK (location_id >= 1),
    PRIMARY KEY (character_id, order_id, issued)
) WITHOUT ROWID;
"#;

    /// Adds one freight route and a service with this id.
    fn add_service(conn: &Connection, service: i64) {
        conn.execute(
            "INSERT INTO routes (id, from_system, to_system) VALUES (1, 30000142, 30002187)",
            [],
        )
        .expect("route");
        conn.execute(
            "INSERT INTO services (id, route_id, name, route_kind)
             VALUES (?1, 1, 'Freight', 0)",
            [service],
        )
        .expect("service");
    }

    /// Adds a trade-route setup row with these stations and service.
    fn insert_setup(
        conn: &Connection,
        name: &str,
        from_station: i64,
        to_station: i64,
        service: Option<i64>,
    ) {
        conn.execute(
            "INSERT INTO trade_route_setups
                (id, name, from_station, to_station, cargo_m3, budget, sell_mode,
                    min_margin_ppm, service)
             VALUES (100, ?1, ?2, ?3, 625000000, NULL, 1, 0, ?4)",
            params![name, from_station, to_station, service],
        )
        .expect("setup");
    }

    /// A real step 2 file: the step 1 layout, the hub tables, and one hub with stock items,
    /// hidden items, an item style override and characters.
    fn step_two_fixture(path: &Path) {
        let conn = raw(path);
        conn.execute_batch(STEP_ONE_LAYOUT)
            .expect("step one layout");
        conn.execute_batch(STEP_TWO_LAYOUT)
            .expect("step two layout");
        conn.execute(
            "INSERT INTO meta (id, layout, created_at) VALUES (1, ?1, 1000)",
            [STEP_ONE_LAYOUT],
        )
        .expect("meta");
        conn.execute(
            "INSERT INTO hubs (id, name, from_station, to_station, buy_style, sell_style,
                fill_days, buy_structure_fee, sell_structure_fee, stock_days, max_per_item,
                min_sold_day, rate_mode, price_mode, top_n, cargo_m3, budget)
             VALUES (5, 'Jita to Amarr', 60003760, 60008494, 1, 0, 14, 25000, 15000, 10,
                1500000000000, 9, 1, 1, 10, 950000000, 5000000000000)",
            [],
        )
        .expect("hub");
        conn.execute(
            "INSERT INTO hub_stock_items (hub, type_id) VALUES (5, 34), (5, 36)",
            [],
        )
        .expect("stock items");
        conn.execute("INSERT INTO hub_hidden (hub, type_id) VALUES (5, 35)", [])
            .expect("hidden item");
        conn.execute(
            "INSERT INTO hub_item_styles (hub, type_id, buy_style) VALUES (5, 34, 1)",
            [],
        )
        .expect("item style");
        conn.execute(
            "INSERT INTO hub_characters (hub, character_id) VALUES (5, 9001), (5, 9002)",
            [],
        )
        .expect("characters");
        conn.pragma_update(None, "application_id", 1_297_043_458)
            .expect("mark step 2");
    }

    #[test]
    fn a_step_two_file_upgrades_keeping_hubs_stock_and_characters() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_two_fixture(&path);
        let before = std::fs::read(&path).expect("read before");

        let opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        drop(opened);
        assert!(dir.path().join("backups/user-step-2-3000.sqlite").exists());
        assert_eq!(
            std::fs::read(dir.path().join("backups/user-step-2-3000.sqlite")).expect("backup"),
            before
        );
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        assert_eq!(
            hubs(&path),
            vec![HubRow(
                5,
                "Jita to Amarr".to_owned(),
                60_003_760,
                60_008_494,
                1,
                0,
                Some(14),
                Some(25_000),
                Some(15_000),
                10,
                1_500_000_000_000,
                9,
                1,
                1,
                10,
                950_000_000,
                Some(5_000_000_000_000),
                0,
                0,
                0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )]
        );
        assert_eq!(child_ids(&path, "hub_stock_items", "type_id", 5), [34, 36]);
        assert_eq!(child_ids(&path, "hub_hidden", "type_id", 5), [35]);
        assert_eq!(child_ids(&path, "hub_item_styles", "type_id", 5), [34]);
        assert_eq!(
            child_ids(&path, "hub_characters", "character_id", 5),
            [9001, 9002]
        );
    }

    #[test]
    fn a_step_one_setup_with_a_service_gives_its_hub_the_service_and_hauling() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        legacy_fixture(&path, "pinned:34,36;hidden:35");
        {
            let conn = raw(&path);
            add_service(&conn, 7);
            conn.execute(
                "UPDATE trade_route_setups SET service = 7 WHERE name = 'Jita to Amarr'",
                [],
            )
            .expect("setup service");
        }

        drop(Store::open(&path, 2_000).expect("open"));

        let rows = hubs(&path);
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].19, rows[0].20), (1, Some(7)));
        assert_eq!((rows[1].19, rows[1].20), (0, None));
    }

    #[test]
    fn a_step_two_hub_matching_a_setup_takes_its_service_and_hauling() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_two_fixture(&path);
        {
            let conn = raw(&path);
            add_service(&conn, 8);
            insert_setup(&conn, "Jita to Amarr", 60_003_760, 60_008_494, Some(8));
        }

        drop(Store::open(&path, 3_000).expect("open"));

        let rows = hubs(&path);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].19, rows[0].20), (1, Some(8)));
    }

    #[test]
    fn a_hub_stays_unhauled_when_its_setup_has_no_service() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_two_fixture(&path);
        insert_setup(&raw(&path), "Jita to Amarr", 60_003_760, 60_008_494, None);

        drop(Store::open(&path, 3_000).expect("open"));

        let rows = hubs(&path);
        assert_eq!((rows[0].19, rows[0].20), (0, None));
    }

    #[test]
    fn a_hub_stays_unhauled_when_its_setups_stations_differ_from_the_hub() {
        for (from_station, to_station) in [(60_008_494, 60_008_494), (60_003_760, 60_003_760)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("eve.db");
            step_two_fixture(&path);
            {
                let conn = raw(&path);
                add_service(&conn, 8);
                insert_setup(&conn, "Jita to Amarr", from_station, to_station, Some(8));
            }

            drop(Store::open(&path, 3_000).expect("open"));

            let rows = hubs(&path);
            assert_eq!(
                (rows[0].19, rows[0].20),
                (0, None),
                "stations {from_station} to {to_station}"
            );
        }
    }

    #[test]
    fn a_hub_stays_unhauled_when_its_setups_service_was_deleted() {
        for foreign_keys in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("eve.db");
            step_two_fixture(&path);
            {
                let conn = raw(&path);
                conn.pragma_update(None, "foreign_keys", foreign_keys)
                    .expect("foreign keys");
                add_service(&conn, 8);
                insert_setup(&conn, "Jita to Amarr", 60_003_760, 60_008_494, Some(8));
                conn.execute("DELETE FROM services WHERE id = 8", [])
                    .expect("delete service");
            }

            drop(Store::open(&path, 3_000).expect("open"));

            let rows = hubs(&path);
            assert_eq!(
                (rows[0].19, rows[0].20),
                (0, None),
                "foreign keys {foreign_keys}"
            );
        }
    }

    #[test]
    fn a_new_file_stores_the_frozen_step_one_layout_text() {
        assert_eq!(layout_of_a_new_file(), STEP_ONE_LAYOUT);
    }

    #[test]
    fn step_one_and_step_two_files_upgrade_with_no_item_sells() {
        for step in [1, 2] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("eve.db");
            if step == 1 {
                legacy_fixture(&path, "pinned:34;hidden:35");
            } else {
                step_two_fixture(&path);
            }
            assert!(!table_exists(&path, "hub_item_sells"), "step {step} before");

            drop(Store::open(&path, 4_000).expect("open"));

            assert!(table_exists(&path, "hub_item_sells"), "step {step} after");
            assert_eq!(
                scalar::<i64>(&path, "SELECT count(*) FROM hub_item_sells"),
                0,
                "step {step} rows"
            );
            assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        }
    }

    const STEP_THREE_LAYOUT: &str = r#"
ALTER TABLE hubs ADD COLUMN outbid INTEGER NOT NULL DEFAULT 0 CHECK (outbid IN (0, 1));
ALTER TABLE hubs ADD COLUMN undercut INTEGER NOT NULL DEFAULT 0 CHECK (undercut IN (0, 1));
ALTER TABLE hubs ADD COLUMN hauling INTEGER NOT NULL DEFAULT 0 CHECK (hauling BETWEEN 0 AND 3);
ALTER TABLE hubs ADD COLUMN service INTEGER REFERENCES services (id) ON DELETE SET NULL;
ALTER TABLE hubs ADD COLUMN own_per_m3 INTEGER CHECK (own_per_m3 >= 0);
ALTER TABLE hubs ADD COLUMN own_per_jump INTEGER CHECK (own_per_jump >= 0);
ALTER TABLE hubs ADD COLUMN own_per_contract INTEGER CHECK (own_per_contract >= 0);
ALTER TABLE hubs ADD COLUMN own_collateral_ppm INTEGER CHECK (own_collateral_ppm >= 0);
ALTER TABLE hubs ADD COLUMN own_minimum INTEGER CHECK (own_minimum >= 0);
ALTER TABLE hubs ADD COLUMN own_max_m3 INTEGER CHECK (own_max_m3 >= 0);
ALTER TABLE hubs ADD COLUMN own_max_collateral INTEGER CHECK (own_max_collateral >= 0);
CREATE TABLE hub_item_sells (
    hub INTEGER NOT NULL REFERENCES hubs (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    sell_style INTEGER NOT NULL CHECK (sell_style IN (0, 1)),
    PRIMARY KEY (hub, type_id)
) WITHOUT ROWID;
"#;

    /// A real step 3 file: the step 1, 2 and 3 layouts, a hub, a plan with a job assignment,
    /// two stockpiles with an include, and a stockpile's target and character filter.
    fn step_three_fixture(path: &Path) {
        let conn = raw(path);
        conn.execute_batch(STEP_ONE_LAYOUT)
            .expect("step one layout");
        conn.execute_batch(STEP_TWO_LAYOUT)
            .expect("step two layout");
        conn.execute_batch(STEP_THREE_LAYOUT)
            .expect("step three layout");
        conn.execute(
            "INSERT INTO meta (id, layout, created_at) VALUES (1, ?1, 1000)",
            [STEP_ONE_LAYOUT],
        )
        .expect("meta");
        conn.execute(
            "INSERT INTO hubs (id, name, cargo_m3) VALUES (5, 'Jita to Amarr', 625000000)",
            [],
        )
        .expect("hub");
        conn.execute(
            "INSERT INTO plans (id, name, product, quantity, price_rule, packing, pasted_stock, \
                created_at, updated_at) \
             VALUES (7, 'Hobgoblin 10', 2456, 10, 0, 0, '', 1000, 1000)",
            [],
        )
        .expect("plan");
        conn.execute(
            "INSERT INTO job_assignments (job_id, plan_id, assigned_at) VALUES (501, 7, 2000)",
            [],
        )
        .expect("job assignment");
        conn.execute(
            "INSERT INTO stockpiles (id, name, group_name, multiplier, position, short_mode) \
             VALUES (3, 'Kit', 'Drones', 10, 0, 1)",
            [],
        )
        .expect("parent stockpile");
        conn.execute(
            "INSERT INTO stockpiles (id, name, group_name, multiplier, position, short_mode) \
             VALUES (4, 'Child', NULL, 1, 1, 0)",
            [],
        )
        .expect("child stockpile");
        conn.execute(
            "INSERT INTO stockpile_targets (stockpile, type, units, ignore_multiplier) \
             VALUES (3, 100, 7, 1), (4, 200, 5, 0)",
            [],
        )
        .expect("targets");
        conn.execute(
            "INSERT INTO stockpile_includes (parent, child, count) VALUES (3, 4, 2)",
            [],
        )
        .expect("include");
        conn.execute(
            "INSERT INTO stockpile_filters (stockpile, position, place_kind, place_id, assets, \
                sell_orders, buy_orders, jobs) \
             VALUES (3, 0, 2, 30000142, 1, 0, 0, 0)",
            [],
        )
        .expect("filter");
        let filter = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO stockpile_filter_characters (filter, character) VALUES (?1, 9001)",
            [filter],
        )
        .expect("filter character");
        conn.pragma_update(None, "application_id", 1_297_043_459)
            .expect("mark step 3");
    }

    /// Every stored row the upgrade must keep: the stockpiles, targets, includes, filters,
    /// filter characters, hubs, plans and job assignments.
    fn step_three_rows(path: &Path) -> Vec<Vec<String>> {
        vec![
            snapshot(
                path,
                "SELECT id, name, group_name, multiplier, position, short_mode \
                 FROM stockpiles ORDER BY id",
            ),
            snapshot(
                path,
                "SELECT stockpile, type, units, ignore_multiplier \
                 FROM stockpile_targets ORDER BY stockpile, type",
            ),
            snapshot(path, "SELECT parent, child, count FROM stockpile_includes"),
            snapshot(
                path,
                "SELECT stockpile, position, place_kind, place_id, assets, sell_orders, \
                        buy_orders, jobs \
                 FROM stockpile_filters ORDER BY id",
            ),
            snapshot(
                path,
                "SELECT filter, character FROM stockpile_filter_characters ORDER BY filter, \
                        character",
            ),
            snapshot(
                path,
                "SELECT id, name, from_station, to_station, buy_style, sell_style, fill_days, \
                        buy_structure_fee, sell_structure_fee, stock_days, max_per_item, \
                        min_sold_day, rate_mode, price_mode, top_n, cargo_m3, budget, outbid, \
                        undercut, hauling, service, own_per_m3, own_per_jump, own_per_contract, \
                        own_collateral_ppm, own_minimum, own_max_m3, own_max_collateral \
                 FROM hubs ORDER BY id",
            ),
            snapshot(path, "SELECT * FROM plans ORDER BY id"),
            snapshot(path, "SELECT * FROM job_assignments ORDER BY job_id"),
        ]
    }

    const STEP_FOUR_LAYOUT: &str = r#"
ALTER TABLE stockpiles ADD COLUMN warn_under INTEGER NOT NULL DEFAULT 50 CHECK (warn_under BETWEEN 0 AND 100);
ALTER TABLE stockpiles ADD COLUMN freight INTEGER REFERENCES services (id) ON DELETE SET NULL;
ALTER TABLE stockpiles ADD COLUMN materials_kind INTEGER NOT NULL DEFAULT 0 CHECK (materials_kind BETWEEN 0 AND 3);
ALTER TABLE stockpiles ADD COLUMN materials_place INTEGER CHECK (materials_place >= 0);
ALTER TABLE stockpile_targets ADD COLUMN follows INTEGER REFERENCES hubs (id) ON DELETE SET NULL;
ALTER TABLE stockpile_targets ADD COLUMN build INTEGER NOT NULL DEFAULT 0 CHECK (build IN (0, 1));
CREATE TABLE stockpile_plans (
    plan INTEGER PRIMARY KEY REFERENCES plans (id) ON DELETE CASCADE,
    stockpile INTEGER NOT NULL REFERENCES stockpiles (id) ON DELETE CASCADE
);
"#;

    /// A file from before contracts were kept upgrades in place: its net worth records stay as
    /// they were and say that their contracts are not known, and contracts can be recorded.
    #[test]
    fn a_file_without_contracts_upgrades_keeping_its_net_worth_records() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_three_fixture(&path);
        {
            let conn = raw(&path);
            conn.execute_batch(STEP_FOUR_LAYOUT).expect("step four");
            conn.execute_batch(
                "INSERT INTO item_sets (id) VALUES (1);
                 INSERT INTO item_set_items (set_id, type_id, units) VALUES (1, 34, 900);
                 INSERT INTO net_worth_records (id, character_id, at, kind, wallet, sell_orders, \
                    buy_escrow, assets_set, jobs_set) \
                 VALUES (1, 90000001, 1500, 0, 12345678901, 20000, 30000, 1, NULL);",
            )
            .expect("a net worth record");
            conn.pragma_update(None, "application_id", 1_297_043_460)
                .expect("mark step 4");
        }
        let old_columns = "SELECT id, character_id, character_name, at, kind, wallet, \
             sell_orders, buy_escrow, assets_set, jobs_set FROM net_worth_records";
        let mut before = step_three_rows(&path);
        before.push(snapshot(&path, old_columns));

        let mut opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        let records = opened.store.records(0, 3_000).expect("records");
        let Some(Snapshot::Seen(holdings)) = records.first().map(|record| &record.snapshot) else {
            panic!("the record is there");
        };
        assert_eq!(holdings.contracts, None);
        assert_eq!(
            opened
                .store
                .record_contracts(90_000_001, 3_000, &[])
                .expect("none"),
            0
        );
        drop(opened);
        assert!(dir.path().join("backups/user-step-4-3000.sqlite").exists());
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        let mut after = step_three_rows(&path);
        after.push(snapshot(&path, old_columns));
        assert_eq!(after, before);
        for table in [
            "contracts",
            "contract_items",
            "contract_bids",
            "contract_changes",
        ] {
            assert!(table_exists(&path, table), "{table}");
        }
    }

    #[test]
    fn a_step_three_file_upgrades_keeping_its_stockpiles_plans_and_jobs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_three_fixture(&path);
        let before = std::fs::read(&path).expect("read before");
        let rows_before = step_three_rows(&path);

        let opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        drop(opened);
        assert!(dir.path().join("backups/user-step-3-3000.sqlite").exists());
        assert_eq!(
            std::fs::read(dir.path().join("backups/user-step-3-3000.sqlite")).expect("backup"),
            before
        );
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        assert_eq!(step_three_rows(&path), rows_before);
        assert_eq!(
            scalar::<i64>(
                &path,
                "SELECT count(*) FROM stockpiles \
                 WHERE warn_under = 50 AND freight IS NULL AND materials_kind = 0 \
                   AND materials_place IS NULL"
            ),
            2
        );
        assert_eq!(
            scalar::<i64>(
                &path,
                "SELECT count(*) FROM stockpile_targets WHERE follows IS NULL AND build = 0"
            ),
            2
        );
        assert_eq!(
            scalar::<i64>(&path, "SELECT count(*) FROM stockpile_plans"),
            0
        );
    }
    const STEP_FIVE_LAYOUT: &str = r#"
CREATE TABLE contracts (
    character_id INTEGER NOT NULL CHECK (character_id >= 0),
    contract_id INTEGER NOT NULL CHECK (contract_id >= 1),
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    availability TEXT NOT NULL,
    issuer_id INTEGER NOT NULL,
    issuer_corporation_id INTEGER NOT NULL,
    assignee_id INTEGER NOT NULL,
    acceptor_id INTEGER NOT NULL,
    for_corporation INTEGER NOT NULL CHECK (for_corporation IN (0, 1)),
    title TEXT,
    price INTEGER CHECK (price >= 0),
    reward INTEGER CHECK (reward >= 0),
    collateral INTEGER CHECK (collateral >= 0),
    buyout INTEGER CHECK (buyout >= 0),
    volume INTEGER CHECK (volume >= 0),
    days_to_complete INTEGER CHECK (days_to_complete >= 0),
    start_location_id INTEGER,
    end_location_id INTEGER,
    issued INTEGER NOT NULL,
    expires INTEGER NOT NULL,
    accepted INTEGER,
    completed INTEGER,
    last_open INTEGER,
    items_state INTEGER NOT NULL CHECK (items_state BETWEEN 0 AND 2),
    bids_final INTEGER NOT NULL CHECK (bids_final IN (0, 1)),
    first_seen INTEGER NOT NULL CHECK (first_seen >= 0),
    gone_at INTEGER CHECK (gone_at >= 0),
    PRIMARY KEY (character_id, contract_id)
) WITHOUT ROWID;
CREATE TABLE contract_items (
    character_id INTEGER NOT NULL,
    contract_id INTEGER NOT NULL,
    record_id INTEGER NOT NULL,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    quantity INTEGER NOT NULL CHECK (quantity >= 0),
    raw_quantity INTEGER,
    singleton INTEGER NOT NULL CHECK (singleton IN (0, 1)),
    included INTEGER NOT NULL CHECK (included IN (0, 1)),
    PRIMARY KEY (character_id, contract_id, record_id),
    FOREIGN KEY (character_id, contract_id) REFERENCES contracts (character_id, contract_id)
) WITHOUT ROWID;
CREATE TABLE contract_bids (
    character_id INTEGER NOT NULL,
    contract_id INTEGER NOT NULL,
    bid_id INTEGER NOT NULL,
    bidder_id INTEGER NOT NULL,
    amount INTEGER NOT NULL CHECK (amount >= 0),
    at INTEGER NOT NULL,
    PRIMARY KEY (character_id, contract_id, bid_id),
    FOREIGN KEY (character_id, contract_id) REFERENCES contracts (character_id, contract_id)
) WITHOUT ROWID;
CREATE TABLE contract_changes (
    seq INTEGER PRIMARY KEY,
    character_id INTEGER NOT NULL,
    contract_id INTEGER NOT NULL,
    at INTEGER NOT NULL CHECK (at >= 0),
    event INTEGER NOT NULL CHECK (event BETWEEN 0 AND 2),
    status TEXT NOT NULL,
    acceptor_id INTEGER NOT NULL,
    asking INTEGER CHECK (asking >= 0),
    FOREIGN KEY (character_id, contract_id) REFERENCES contracts (character_id, contract_id)
);
CREATE INDEX contract_changes_by_character_time ON contract_changes (character_id, at);
ALTER TABLE net_worth_records ADD COLUMN contracts INTEGER;
ALTER TABLE net_worth_records ADD COLUMN contract_collateral INTEGER;
ALTER TABLE net_worth_records ADD COLUMN contract_set INTEGER REFERENCES item_sets (id);
"#;

    /// Every net worth record, item set and imported amount, as stored.
    fn net_worth_rows(path: &Path) -> Vec<Vec<String>> {
        vec![
            snapshot(path, "SELECT * FROM net_worth_records ORDER BY id"),
            snapshot(
                path,
                "SELECT * FROM net_worth_imported ORDER BY record_id, part",
            ),
            snapshot(path, "SELECT * FROM item_sets ORDER BY id"),
            snapshot(
                path,
                "SELECT * FROM item_set_items ORDER BY set_id, type_id",
            ),
        ]
    }

    /// A file from before points could be hidden upgrades in place: no stored row changes, no
    /// point is hidden, and hiding one and showing it again works on the old records.
    #[test]
    fn a_file_without_hidden_points_upgrades_keeping_every_net_worth_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_three_fixture(&path);
        {
            let conn = raw(&path);
            conn.execute_batch(STEP_FOUR_LAYOUT).expect("step four");
            conn.execute_batch(STEP_FIVE_LAYOUT).expect("step five");
            conn.execute_batch(
                "INSERT INTO item_sets (id) VALUES (1);
                 INSERT INTO item_set_items (set_id, type_id, units) VALUES (1, 34, 900);
                 INSERT INTO net_worth_records (id, character_id, at, kind) \
                 VALUES (1, 90000001, 1000, 1);
                 INSERT INTO net_worth_imported (record_id, part, amount) \
                 VALUES (1, 0, 48000000000000);
                 INSERT INTO net_worth_records (id, character_id, at, kind, wallet, sell_orders, \
                    buy_escrow, assets_set, jobs_set, contracts, contract_collateral, \
                    contract_set) \
                 VALUES (2, 90000001, 1500, 0, 12345678901, 20000, 30000, 1, NULL, 7, 8, 1);",
            )
            .expect("two net worth records");
            conn.pragma_update(None, "application_id", 1_297_043_461)
                .expect("mark step 5");
        }
        let mut before = step_three_rows(&path);
        before.extend(net_worth_rows(&path));
        assert!(!table_exists(&path, "net_worth_hidden_points"));

        let opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        let mut store = opened.store;
        assert_eq!(store.hidden_points().expect("hidden"), Vec::<i64>::new());
        let records = store.records(0, 3_000).expect("records");
        assert_eq!(records.len(), 2);
        assert!(store.hide_point(1_500, 3_000).expect("hide"));
        let shown = store.records(0, 3_000).expect("records");
        assert_eq!(shown.as_slice(), records.get(..1).expect("the first"));
        assert!(store.show_point(1_500).expect("show"));
        assert_eq!(store.records(0, 3_000).expect("records"), records);
        drop(store);
        assert!(dir.path().join("backups/user-step-5-3000.sqlite").exists());
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        let mut after = step_three_rows(&path);
        after.extend(net_worth_rows(&path));
        assert_eq!(after, before);
    }

    const STEP_SIX_LAYOUT: &str = r#"
CREATE TABLE net_worth_hidden_points (
    at INTEGER PRIMARY KEY,
    hidden_at INTEGER NOT NULL
);
"#;

    const STEP_SEVEN_LAYOUT: &str = r#"
CREATE TABLE net_worth_imported_new (
    record_id INTEGER NOT NULL REFERENCES net_worth_records (id),
    part INTEGER NOT NULL CHECK (part BETWEEN 0 AND 7),
    amount INTEGER NOT NULL CHECK (amount >= 0 OR part = 6),
    PRIMARY KEY (record_id, part)
) WITHOUT ROWID;
INSERT INTO net_worth_imported_new (record_id, part, amount)
    SELECT record_id, part, amount FROM net_worth_imported;
DROP TABLE net_worth_imported;
ALTER TABLE net_worth_imported_new RENAME TO net_worth_imported;
"#;

    /// A file from before imported contracts could be negative upgrades in place: its imported
    /// rows stay unchanged, then a negative Contracts amount is kept and a negative Wallet amount
    /// is still refused.
    #[test]
    fn a_file_before_negative_contracts_upgrades_keeping_its_imported_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_three_fixture(&path);
        let contracts = Money::from_ten_thousandths(1_200_000_000_000);
        let implants = Money::from_ten_thousandths(700_000_000_000);
        {
            let conn = raw(&path);
            conn.execute_batch(STEP_FOUR_LAYOUT).expect("step four");
            conn.execute_batch(STEP_FIVE_LAYOUT).expect("step five");
            conn.execute_batch(STEP_SIX_LAYOUT).expect("step six");
            conn.execute_batch(
                "INSERT INTO net_worth_records (id, character_id, at, kind) \
                 VALUES (1, 90000001, 1000, 1), (2, 90000001, 2000, 1);
                 INSERT INTO net_worth_imported (record_id, part, amount) \
                 VALUES (1, 6, 1200000000000), (2, 7, 700000000000);",
            )
            .expect("two imported records");
            conn.pragma_update(None, "application_id", 1_297_043_462)
                .expect("mark step 6");
        }
        let before = net_worth_rows(&path);

        let opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        let mut store = opened.store;
        assert_eq!(net_worth_rows(&path), before);
        let old = store.records(0, 2_000).expect("records");
        assert_eq!(old.len(), 2);
        assert_eq!(
            old[0].snapshot,
            Snapshot::Imported(BTreeMap::from([(Part::Contracts, contracts)]))
        );
        assert_eq!(
            old[1].snapshot,
            Snapshot::Imported(BTreeMap::from([(Part::Implants, implants)]))
        );

        let negative_contracts = imported(
            CharacterKey::Id(90000002),
            3_000,
            BTreeMap::from([(
                Part::Contracts,
                Money::from_ten_thousandths(-1_500_000_000_000),
            )]),
        );
        let report = store
            .import_records(std::slice::from_ref(&negative_contracts))
            .expect("negative contracts are kept");
        assert_eq!(report.added, 1);

        let negative_wallet = imported(
            CharacterKey::Id(90000002),
            4_000,
            BTreeMap::from([(Part::Wallet, Money::from_ten_thousandths(-10_000))]),
        );
        let rows_before_refusal = net_worth_rows(&path);
        let err = store
            .import_records(&[negative_wallet])
            .expect_err("must refuse");
        assert!(
            matches!(&err, StoreError::BadData(what) if what.contains("Wallet")),
            "{err}"
        );
        assert_eq!(net_worth_rows(&path), rows_before_refusal);
        drop(store);
        assert!(dir.path().join("backups/user-step-6-3000.sqlite").exists());
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
    }

    #[test]
    fn a_step_six_file_upgrades_with_character_skills_seller_and_plan_inventors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_three_fixture(&path);
        {
            let conn = raw(&path);
            conn.execute_batch(STEP_FOUR_LAYOUT).expect("step four");
            conn.execute_batch(STEP_FIVE_LAYOUT).expect("step five");
            conn.execute_batch(
                "CREATE TABLE net_worth_hidden_points (
                    at INTEGER PRIMARY KEY,
                    hidden_at INTEGER NOT NULL
                );
                INSERT INTO hubs (id, name, cargo_m3, budget)
                    VALUES (77, 'Migrated hub', 625000000, NULL);
                INSERT INTO fee_settings
                    (id, accounting, broker_relations, faction_standing,
                     corporation_standing, broker_override_ppm)
                    VALUES (1, 4, 5, 523, -126, 15000);
                INSERT INTO app_settings (key, value)
                    VALUES ('invention.skill.11453', '4'),
                           ('invention.skill.23121', '0');",
            )
            .expect("step six data");
            conn.pragma_update(None, "application_id", 1_297_043_462)
                .expect("mark step 6");
        }
        assert!(!table_exists(&path, "character_skills"));
        assert!(!table_exists(&path, "character_standings"));
        assert!(!table_exists(&path, "character_skill_reads"));
        assert!(!table_exists(&path, "plan_inventors"));
        let before_fee = snapshot(&path, "SELECT * FROM fee_settings ORDER BY id");
        let before_settings = snapshot(&path, "SELECT * FROM app_settings ORDER BY key");

        let opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        let mut store = opened.store;
        assert!(dir.path().join("backups/user-step-6-3000.sqlite").exists());
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        for table in [
            "character_skills",
            "character_standings",
            "character_skill_reads",
            "plan_inventors",
        ] {
            assert!(table_exists(&path, table), "{table}");
            assert_eq!(
                scalar::<i64>(&path, &format!("SELECT count(*) FROM {table}")),
                0,
                "{table} starts empty"
            );
        }
        assert_eq!(
            store.fee_settings().expect("fees"),
            mop_store::FeeSettings {
                accounting: 4,
                broker_relations: 5,
                faction_standing: mop_core::fees::Standing::from_hundredths(523).expect("standing"),
                corporation_standing: mop_core::fees::Standing::from_hundredths(-126)
                    .expect("standing"),
                broker_override: Some(mop_core::money::Rate::from_ppm(15_000)),
            }
        );
        assert_eq!(
            store.invention_skills().expect("invention skills"),
            BTreeMap::from([(11_453, 4), (23_121, 0)])
        );
        assert_eq!(
            snapshot(&path, "SELECT * FROM fee_settings ORDER BY id"),
            before_fee
        );
        assert_eq!(
            snapshot(&path, "SELECT * FROM app_settings ORDER BY key"),
            before_settings
        );
        let hub = store.hub(77).expect("hub");
        assert_eq!(hub.seller, None);
        assert!(store.character_reads().expect("reads").is_empty());
        assert!(!store.character_has_values(90_000_001).expect("values"));
    }

    #[test]
    fn a_step_seven_file_upgrades_with_character_skills_and_keeps_negative_contracts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_three_fixture(&path);
        let negative = Money::from_ten_thousandths(-1_500_000_000_000);
        {
            let conn = raw(&path);
            conn.execute_batch(STEP_FOUR_LAYOUT).expect("step four");
            conn.execute_batch(STEP_FIVE_LAYOUT).expect("step five");
            conn.execute_batch(STEP_SIX_LAYOUT).expect("step six");
            conn.execute_batch(STEP_SEVEN_LAYOUT).expect("step seven");
            conn.execute_batch(
                "INSERT INTO net_worth_records (id, character_id, at, kind) \
                 VALUES (1, 90000001, 1000, 1);
                 INSERT INTO net_worth_imported (record_id, part, amount) \
                 VALUES (1, 6, -1500000000000);",
            )
            .expect("negative contracts row");
            conn.pragma_update(None, "application_id", 1_297_043_463)
                .expect("mark step 7");
        }
        let before = net_worth_rows(&path);

        let opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        let mut store = opened.store;
        assert!(dir.path().join("backups/user-step-7-3000.sqlite").exists());
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        assert_eq!(net_worth_rows(&path), before);
        let old = store.records(0, 2_000).expect("records");
        assert_eq!(
            old[0].snapshot,
            Snapshot::Imported(BTreeMap::from([(Part::Contracts, negative)]))
        );
        for table in [
            "character_skills",
            "character_standings",
            "character_skill_reads",
            "plan_inventors",
        ] {
            assert!(table_exists(&path, table), "{table}");
        }
    }

    /// The stored rows that hang together on a freight route.
    fn freight_rows(path: &Path) -> Vec<Vec<String>> {
        vec![
            snapshot(
                path,
                "SELECT id, from_system, to_system FROM routes ORDER BY id",
            ),
            snapshot(path, "SELECT * FROM services ORDER BY id"),
            snapshot(
                path,
                "SELECT id, name, from_station, to_station, buy_style, sell_style,
                        fill_days, buy_structure_fee, sell_structure_fee, stock_days,
                        max_per_item, min_sold_day, rate_mode, price_mode, top_n,
                        cargo_m3, budget, outbid, undercut, hauling, service, own_per_m3,
                        own_per_jump, own_per_contract, own_collateral_ppm, own_minimum,
                        own_max_m3, own_max_collateral
                 FROM hubs ORDER BY id",
            ),
            snapshot(path, "SELECT * FROM plans ORDER BY id"),
            snapshot(path, "SELECT * FROM stockpiles ORDER BY id"),
            snapshot(
                path,
                "SELECT stockpile, type, units, ignore_multiplier, follows, build \
                 FROM stockpile_targets ORDER BY stockpile, type",
            ),
            snapshot(path, "SELECT parent, child, count FROM stockpile_includes"),
            snapshot(
                path,
                "SELECT stockpile, position, place_kind, place_id, assets, sell_orders, \
                        buy_orders, jobs \
                 FROM stockpile_filters ORDER BY id",
            ),
            snapshot(
                path,
                "SELECT filter, character FROM stockpile_filter_characters ORDER BY filter, \
                        character",
            ),
            snapshot(path, "SELECT * FROM stockpile_plans ORDER BY plan"),
        ]
    }

    /// A file from the previous layout, whose routes joined two systems only, upgrades in place:
    /// its routes, services, hubs, plans and stockpiles stay as they were, a route reads as system
    /// to system, and its services still quote the same amounts.
    #[test]
    fn a_file_from_the_previous_layout_reads_its_routes_as_system_to_system() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_three_fixture(&path);
        {
            let conn = raw(&path);
            for layout in [
                STEP_FOUR_LAYOUT,
                STEP_FIVE_LAYOUT,
                STEP_SIX_LAYOUT,
                STEP_SEVEN_LAYOUT,
            ] {
                conn.execute_batch(layout).expect("a later layout");
            }
            add_service(&conn, 8);
            conn.execute_batch(
                "INSERT INTO services (id, route_id, name, per_jump, route_kind, jumps_override) \
                 VALUES (9, 1, 'Second', 15000000000, 1, 42);
                 UPDATE hubs SET hauling = 1, service = 8 WHERE id = 5;
                 UPDATE plans SET route = 1, service = 9 WHERE id = 7;
                 UPDATE stockpiles SET freight = 9 WHERE id = 3;
                 INSERT INTO stockpile_plans (plan, stockpile) VALUES (7, 3);",
            )
            .expect("a hub, a plan and a stockpile on the route");
            conn.pragma_update(None, "application_id", 1_297_043_463)
                .expect("mark the previous layout");
        }
        let before = freight_rows(&path);

        let opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        let mut store = opened.store;
        assert_eq!(freight_rows(&path), before);
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        assert_eq!(
            store.routes().expect("routes"),
            vec![RouteRow {
                id: 1,
                from: RouteEnd::System(30_000_142),
                to: RouteEnd::System(30_002_187),
            }]
        );
        assert_eq!(store.services(1).expect("services").len(), 2);
        let hub = store.hub(5).expect("hub");
        assert_eq!((hub.hauling, hub.service), (Hauling::Service, Some(8)));
        let plan = store.plan(7).expect("plan").expect("the plan is there");
        assert_eq!((plan.route, plan.service), (Some(1), Some(9)));
        let stockpile = store
            .stockpile(3)
            .expect("stockpile")
            .expect("the stockpile is there");
        assert_eq!(stockpile.freight, Some(9));
        assert_eq!(
            store.stockpile_plans().expect("stockpile plans"),
            BTreeMap::from([(7, 3)])
        );
        let service = store
            .services(1)
            .expect("services")
            .into_iter()
            .find(|service| service.id == 9)
            .expect("the second service");
        let cargo = [CargoLine {
            type_id: 34,
            units: 1,
            unit_volume: Volume::parse_decimal("100").expect("a volume"),
            unit_value: Money::parse_isk("1,000,000.00").expect("a value"),
        }];
        let charged = quote(
            &service.card,
            service.jumps_override.expect("the jumps count"),
            &cargo,
            Packing::TopUp,
        )
        .expect("a quote");
        assert_eq!(
            charged.total,
            Money::parse_isk("63,000,000.00").expect("an amount")
        );
        assert!(matches!(
            store.add_route(30_000_142, 30_002_187),
            Err(StoreError::RouteExists)
        ));
        store
            .add_route_between(RouteEnd::Region(10_000_002), RouteEnd::Region(10_000_043))
            .expect("a route between regions");
    }

    #[test]
    fn an_unknown_route_end_kind_is_bad_data() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let mut store = Store::open(&path, 1_000).expect("open").store;
        store.add_route(30_000_142, 30_002_187).expect("route");
        raw(&path)
            .execute_batch("PRAGMA ignore_check_constraints = ON; UPDATE routes SET to_kind = 7;")
            .expect("a code the layout refuses");

        let err = store.routes().expect_err("an unknown code");

        assert!(
            matches!(&err, StoreError::BadData(what) if what.contains("to_kind") && what.contains('7')),
            "{err}"
        );
    }

    const STEP_EIGHT_LAYOUT: &str = "
CREATE TABLE character_skills (
    character_id INTEGER NOT NULL CHECK (character_id > 0),
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    level INTEGER NOT NULL CHECK (level BETWEEN 0 AND 5),
    PRIMARY KEY (character_id, type_id)
) WITHOUT ROWID;
CREATE TABLE character_standings (
    character_id INTEGER NOT NULL CHECK (character_id > 0),
    kind TEXT NOT NULL CHECK (kind IN ('agent', 'npc_corp', 'faction')),
    from_id INTEGER NOT NULL CHECK (from_id > 0),
    hundredths INTEGER NOT NULL CHECK (hundredths BETWEEN -1000 AND 1000),
    PRIMARY KEY (character_id, kind, from_id)
) WITHOUT ROWID;
CREATE TABLE character_skill_reads (
    character_id INTEGER PRIMARY KEY CHECK (character_id > 0),
    name TEXT NOT NULL CHECK (length(name) > 0),
    skills_at INTEGER,
    standings_at INTEGER,
    attempt_at INTEGER
);
ALTER TABLE hubs ADD COLUMN seller INTEGER CHECK (seller IS NULL OR seller > 0);
CREATE TABLE plan_inventors (
    plan_id INTEGER NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    type_id INTEGER NOT NULL CHECK (type_id >= 0),
    character_id INTEGER NOT NULL CHECK (character_id >= 0),
    PRIMARY KEY (plan_id, type_id)
) WITHOUT ROWID;
";

    /// The rows that hang together on the character skills.
    fn skill_rows(path: &Path) -> Vec<Vec<String>> {
        [
            "SELECT * FROM character_skills ORDER BY character_id, type_id",
            "SELECT * FROM character_standings ORDER BY character_id, kind, from_id",
            "SELECT * FROM character_skill_reads ORDER BY character_id",
            "SELECT id, seller FROM hubs ORDER BY id",
            "SELECT * FROM plan_inventors ORDER BY plan_id, type_id",
        ]
        .into_iter()
        .map(|sql| snapshot(path, sql))
        .collect()
    }

    /// A file from the character skills layout, with skills data in it, keeps every row of it
    /// while its routes gain their end kinds.
    #[test]
    fn a_file_with_skills_data_gains_route_ends_and_keeps_the_skills() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        step_three_fixture(&path);
        {
            let conn = raw(&path);
            for layout in [
                STEP_FOUR_LAYOUT,
                STEP_FIVE_LAYOUT,
                STEP_SIX_LAYOUT,
                STEP_SEVEN_LAYOUT,
                STEP_EIGHT_LAYOUT,
            ] {
                conn.execute_batch(layout).expect("a later layout");
            }
            add_service(&conn, 8);
            conn.execute_batch(
                "INSERT INTO character_skills (character_id, type_id, level) VALUES (90, 3443, 5);
                 INSERT INTO character_standings (character_id, kind, from_id, hundredths) \
                 VALUES (90, 'npc_corp', 1000035, 512), (90, 'faction', 500001, -125);
                 INSERT INTO character_skill_reads \
                 (character_id, name, skills_at, standings_at, attempt_at) \
                 VALUES (90, 'Trader', 100, 200, 300);
                 UPDATE hubs SET seller = 90, hauling = 1, service = 8 WHERE id = 5;
                 INSERT INTO plan_inventors (plan_id, type_id, character_id) VALUES (7, 34, 90);",
            )
            .expect("skills data and a route");
            conn.pragma_update(None, "application_id", 1_297_043_464)
                .expect("mark the character skills layout");
        }
        let before = skill_rows(&path);
        assert!(before.iter().all(|rows| !rows.is_empty()));

        let mut opened = Store::open(&path, 3_000).expect("open");

        assert_eq!(opened.started_fresh, None);
        assert_eq!(skill_rows(&path), before);
        assert_eq!(scalar::<i64>(&path, "PRAGMA application_id"), 1_297_043_465);
        assert!(dir.path().join("backups/user-step-8-3000.sqlite").exists());
        assert_eq!(
            opened.store.routes().expect("routes"),
            vec![RouteRow {
                id: 1,
                from: RouteEnd::System(30_000_142),
                to: RouteEnd::System(30_002_187),
            }]
        );
    }
}
