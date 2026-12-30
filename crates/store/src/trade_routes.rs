//! One Trade routes setup, kept in the user database under a name.

use mop_core::money::{Money, Rate};
use mop_core::trade_route::DEFAULT_CARGO;
use mop_core::volume::Volume;
use rusqlite::{OptionalExtension, Row, params};

use crate::error::Result;
use crate::migrate::Store;
use crate::plans::SellMode;
use crate::{bad_code, clean_name, from_stored, missing_reference};

/// Jita IV-4, where the cargo is bought.
pub const DEFAULT_FROM_STATION: i64 = 60_003_760;
/// Amarr VIII, where the cargo is sold.
pub const DEFAULT_TO_STATION: i64 = 60_008_494;
const TABLE: &str = "trade_route_setups";

/// What one Trade routes run is set to: the two stations, the cargo, the budget, how the cargo is
/// sold, the freight service, and the least margin worth the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradeRouteSetup {
    pub from_station: i64,
    pub to_station: i64,
    pub cargo: Volume,
    pub budget: Option<Money>,
    pub sell_mode: SellMode,
    pub service: Option<i64>,
    pub min_margin: Rate,
}

impl Default for TradeRouteSetup {
    /// Jita IV-4 to Amarr VIII with a freighter's hold, no spending limit, sold into buy orders,
    /// flown by the player, and any profit accepted.
    fn default() -> Self {
        Self {
            from_station: DEFAULT_FROM_STATION,
            to_station: DEFAULT_TO_STATION,
            cargo: DEFAULT_CARGO,
            budget: None,
            sell_mode: SellMode::BuyOrders,
            service: None,
            min_margin: Rate::from_ppm(0),
        }
    }
}

fn sell_mode_code(mode: SellMode) -> i64 {
    match mode {
        SellMode::SellOrder => 0,
        SellMode::BuyOrders => 1,
    }
}

fn sell_mode_from_code(code: i64) -> Option<SellMode> {
    match code {
        0 => Some(SellMode::SellOrder),
        1 => Some(SellMode::BuyOrders),
        _ => None,
    }
}

/// The stored columns of one setup, before they are turned back into Rust types.
struct RawSetup {
    id: i64,
    from_station: i64,
    to_station: i64,
    cargo_m3: i64,
    budget: Option<i64>,
    sell_mode: i64,
    min_margin_ppm: i64,
    service: Option<i64>,
}

fn raw_setup(row: &Row<'_>) -> rusqlite::Result<RawSetup> {
    Ok(RawSetup {
        id: row.get(0)?,
        from_station: row.get(1)?,
        to_station: row.get(2)?,
        cargo_m3: row.get(3)?,
        budget: row.get(4)?,
        sell_mode: row.get(5)?,
        min_margin_ppm: row.get(6)?,
        service: row.get(7)?,
    })
}

impl RawSetup {
    fn into_setup(self) -> Result<TradeRouteSetup> {
        let id = self.id;
        let sell_mode = sell_mode_from_code(self.sell_mode)
            .ok_or_else(|| bad_code(TABLE, id, "sell_mode", self.sell_mode))?;
        let ppm = from_stored::<u32>(self.min_margin_ppm, TABLE, id, "min_margin_ppm")?;
        if ppm > 1_000_000 {
            return Err(bad_code(TABLE, id, "min_margin_ppm", i64::from(ppm)));
        }
        Ok(TradeRouteSetup {
            from_station: self.from_station,
            to_station: self.to_station,
            cargo: Volume::from_ten_thousandths(self.cargo_m3),
            budget: self.budget.map(Money::from_ten_thousandths),
            sell_mode,
            service: self.service,
            min_margin: Rate::from_ppm(ppm),
        })
    }
}

impl Store {
    /// The setup kept under `name`, or the defaults when none was ever saved under it.
    pub fn trade_route_setup(&mut self, name: &str) -> Result<TradeRouteSetup> {
        let name = clean_name(name)?;
        let tx = self.read_tx()?;
        let raw = tx
            .query_row(
                "SELECT id, from_station, to_station, cargo_m3, budget, sell_mode, \
                    min_margin_ppm, service \
                 FROM trade_route_setups WHERE name = ?1",
                params![name],
                raw_setup,
            )
            .optional()?;
        let setup = match raw {
            None => TradeRouteSetup::default(),
            Some(raw) => raw.into_setup()?,
        };
        tx.commit()?;
        Ok(setup)
    }

    /// Saves the setup under `name`, replacing what was there and adding a row when there was none.
    pub fn save_trade_route_setup(&mut self, name: &str, setup: &TradeRouteSetup) -> Result<()> {
        let name = clean_name(name)?;
        let tx = self.conn.transaction()?;
        let values = params![
            name,
            setup.from_station,
            setup.to_station,
            setup.cargo.ten_thousandths(),
            setup.budget.map(Money::ten_thousandths),
            sell_mode_code(setup.sell_mode),
            i64::from(setup.min_margin.ppm()),
            setup.service,
        ];
        let changed = tx
            .execute(
                "UPDATE trade_route_setups SET name = ?1, from_station = ?2, to_station = ?3, \
                    cargo_m3 = ?4, budget = ?5, sell_mode = ?6, min_margin_ppm = ?7, service = ?8 \
                 WHERE name = ?1",
                values,
            )
            .map_err(missing_reference)?;
        if changed == 0 {
            tx.execute(
                "INSERT INTO trade_route_setups \
                    (name, from_station, to_station, cargo_m3, budget, sell_mode, \
                        min_margin_ppm, service) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                values,
            )
            .map_err(missing_reference)?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::error::StoreError;
    use mop_core::freight::RateCard;
    use mop_sde::RouteKind;

    const NOW: i64 = 1_000;

    fn open_temp() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, NOW).expect("open").store;
        (dir, path, store)
    }

    #[test]
    fn the_first_read_gives_the_defaults() {
        let (_dir, _path, mut store) = open_temp();
        let setup = store.trade_route_setup("Main run").expect("read");
        assert_eq!(setup, TradeRouteSetup::default());
        assert_eq!(setup.from_station, 60_003_760);
        assert_eq!(setup.to_station, 60_008_494);
        assert_eq!(setup.cargo.ten_thousandths(), 625_000_000);
        assert_eq!(setup.budget, None);
        assert_eq!(setup.sell_mode, SellMode::BuyOrders);
        assert_eq!(setup.service, None);
        assert_eq!(setup.min_margin, Rate::from_ppm(0));
    }

    #[test]
    fn a_saved_setup_reads_back_and_survives_reopen() {
        let (_dir, path, mut store) = open_temp();
        let route = store.add_route(60_003_760, 60_008_494).expect("add route");
        let service = store
            .add_service(
                route,
                "Alliance",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("add service");
        let setup = TradeRouteSetup {
            from_station: 60_008_494,
            to_station: 60_003_760,
            cargo: Volume::from_ten_thousandths(9_500_000_000),
            budget: Some(Money::from_ten_thousandths(5_000_000_000_000)),
            sell_mode: SellMode::SellOrder,
            service: Some(service),
            min_margin: Rate::from_ppm(20_000),
        };
        store
            .save_trade_route_setup("Main run", &setup)
            .expect("save");
        assert_eq!(store.trade_route_setup("Main run").expect("read"), setup);
        drop(store);

        let mut store = Store::open(&path, NOW + 1).expect("reopen").store;
        assert_eq!(store.trade_route_setup("Main run").expect("read"), setup);
        store
            .save_trade_route_setup("Main run", &setup)
            .expect("save again");
        let rows: i64 = store
            .conn
            .query_row("SELECT count(*) FROM trade_route_setups", [], |row| {
                row.get(0)
            })
            .expect("count");
        assert_eq!(rows, 1);
        assert_eq!(
            store.trade_route_setup("Other").expect("other"),
            TradeRouteSetup::default()
        );
    }

    #[test]
    fn a_deleted_service_leaves_the_setup_flying_itself() {
        let (_dir, _path, mut store) = open_temp();
        let route = store.add_route(60_003_760, 60_008_494).expect("add route");
        let service = store
            .add_service(
                route,
                "Alliance",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("add service");
        let setup = TradeRouteSetup {
            service: Some(service),
            ..TradeRouteSetup::default()
        };
        store
            .save_trade_route_setup("Main run", &setup)
            .expect("save");
        store.delete_service(service).expect("delete service");
        assert_eq!(
            store.trade_route_setup("Main run").expect("read"),
            TradeRouteSetup {
                service: None,
                ..setup
            }
        );
    }

    #[test]
    fn margin_limit_accepts_one_hundred_percent_and_refuses_above() {
        let (_dir, _path, mut store) = open_temp();
        let setup = TradeRouteSetup {
            min_margin: Rate::from_ppm(1_000_000),
            ..TradeRouteSetup::default()
        };
        store
            .save_trade_route_setup("Main run", &setup)
            .expect("save at the limit");
        assert_eq!(store.trade_route_setup("Main run").expect("read"), setup);
        let above = RawSetup {
            id: 7,
            from_station: DEFAULT_FROM_STATION,
            to_station: DEFAULT_TO_STATION,
            cargo_m3: 625_000_000,
            budget: None,
            sell_mode: 1,
            min_margin_ppm: 1_000_001,
            service: None,
        };
        assert!(matches!(above.into_setup(), Err(StoreError::BadData(_))));
    }

    #[test]
    fn a_setup_the_store_will_not_keep_is_refused() {
        let (_dir, _path, mut store) = open_temp();
        let saved = TradeRouteSetup {
            cargo: Volume::from_ten_thousandths(9_500_000_000),
            ..TradeRouteSetup::default()
        };
        store
            .save_trade_route_setup("Main run", &saved)
            .expect("save");

        for broken in [
            TradeRouteSetup {
                budget: Some(Money::from_ten_thousandths(-1)),
                ..saved
            },
            TradeRouteSetup {
                cargo: Volume::from_ten_thousandths(-1),
                ..saved
            },
        ] {
            assert!(matches!(
                store.save_trade_route_setup("Main run", &broken),
                Err(StoreError::Sqlite(_))
            ));
        }
        assert!(matches!(
            store.save_trade_route_setup("   ", &saved),
            Err(StoreError::EmptyName)
        ));
        assert_eq!(store.trade_route_setup("Main run").expect("read"), saved);
    }
}
