//! Freight routes from a system or region to another, and the services (rate cards) that carry
//! along them.

use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::volume::Volume;
use mop_sde::RouteKind;
use rusqlite::{OptionalExtension, Row, params};

use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::plans::plans_using;
use crate::{bad_code, clean_name, ensure_free, from_stored, id_names, missing_reference};

/// One end of a route: a single solar system, or every system of a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteEnd {
    System(u32),
    Region(u32),
}

/// A concrete place a cargo leaves or reaches: its solar system, and that system's region when the
/// game data tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutePlace {
    pub system: u32,
    pub region: Option<u32>,
}

impl RouteEnd {
    /// Whether the place is at this end. A region end never covers a place of unknown region.
    pub fn covers(self, place: RoutePlace) -> bool {
        match self {
            RouteEnd::System(system) => system == place.system,
            RouteEnd::Region(region) => place.region == Some(region),
        }
    }

    /// The kind code and the id the end is stored as.
    fn stored(self) -> (i64, i64) {
        match self {
            RouteEnd::System(id) => (0, i64::from(id)),
            RouteEnd::Region(id) => (1, i64::from(id)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRow {
    pub id: i64,
    pub from: RouteEnd,
    pub to: RouteEnd,
}

impl RouteRow {
    /// Whether the route carries from `from` to `to`. Routes are directed.
    pub fn matches(&self, from: RoutePlace, to: RoutePlace) -> bool {
        self.from.covers(from) && self.to.covers(to)
    }

    /// Orders routes most specific first: two systems, then one region, then two, then by id.
    fn specificity(&self) -> (bool, bool, i64) {
        let from = matches!(self.from, RouteEnd::Region(_));
        let to = matches!(self.to, RouteEnd::Region(_));
        (from && to, from || to, self.id)
    }
}

/// The routes that carry from `from` to `to`, most specific first: system to system, then those
/// with one region end, then region to region, ties by route id.
pub fn matching_routes(routes: &[RouteRow], from: RoutePlace, to: RoutePlace) -> Vec<RouteRow> {
    let mut matching: Vec<RouteRow> = routes
        .iter()
        .filter(|route| route.matches(from, to))
        .cloned()
        .collect();
    matching.sort_by_key(RouteRow::specificity);
    matching
}

/// Reads one stored end of a route.
fn route_end(
    route: i64,
    (kind_column, kind): (&str, i64),
    (id_column, id): (&str, i64),
) -> Result<RouteEnd> {
    const TABLE: &str = "routes";
    let id = from_stored(id, TABLE, route, id_column)?;
    match kind {
        0 => Ok(RouteEnd::System(id)),
        1 => Ok(RouteEnd::Region(id)),
        _ => Err(bad_code(TABLE, route, kind_column, kind)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRow {
    pub id: i64,
    pub route_id: i64,
    pub name: String,
    pub card: RateCard,
    pub route_kind: RouteKind,
    pub jumps_override: Option<u32>,
}

const SERVICE_COLUMNS: &str = "id, route_id, name, per_m3, per_jump, per_contract, collateral_ppm, \
    minimum, max_m3, max_collateral, route_kind, jumps_override";

fn route_kind_code(kind: RouteKind) -> i64 {
    match kind {
        RouteKind::Shortest => 0,
        RouteKind::HighSecOnly => 1,
    }
}

fn route_kind_from_code(code: i64) -> Option<RouteKind> {
    match code {
        0 => Some(RouteKind::Shortest),
        1 => Some(RouteKind::HighSecOnly),
        _ => None,
    }
}

/// The stored values of one service row, before they are turned back into Rust types.
struct RawService {
    id: i64,
    route_id: i64,
    name: String,
    money: [Option<i64>; 4],
    per_contract: Option<i64>,
    collateral_ppm: Option<i64>,
    max_m3: Option<i64>,
    route_kind: i64,
    jumps_override: Option<i64>,
}

fn raw_service(row: &Row<'_>) -> rusqlite::Result<RawService> {
    Ok(RawService {
        id: row.get(0)?,
        route_id: row.get(1)?,
        name: row.get(2)?,
        money: [row.get(3)?, row.get(4)?, row.get(7)?, row.get(9)?],
        per_contract: row.get(5)?,
        collateral_ppm: row.get(6)?,
        max_m3: row.get(8)?,
        route_kind: row.get(10)?,
        jumps_override: row.get(11)?,
    })
}

fn service_from_raw(raw: RawService) -> Result<ServiceRow> {
    const TABLE: &str = "services";
    let id = raw.id;
    let [per_m3, per_jump, minimum, max_collateral] = raw.money;
    let card = RateCard {
        per_m3: per_m3.map(Money::from_ten_thousandths),
        per_jump: per_jump.map(Money::from_ten_thousandths),
        per_contract: raw.per_contract.map(Money::from_ten_thousandths),
        collateral: raw
            .collateral_ppm
            .map(|ppm| from_stored(ppm, TABLE, id, "collateral_ppm").map(Rate::from_ppm))
            .transpose()?,
        minimum: minimum.map(Money::from_ten_thousandths),
        max_m3: raw.max_m3.map(Volume::from_ten_thousandths),
        max_collateral: max_collateral.map(Money::from_ten_thousandths),
    };
    let route_kind = route_kind_from_code(raw.route_kind)
        .ok_or_else(|| bad_code(TABLE, id, "route_kind", raw.route_kind))?;
    let jumps_override = raw
        .jumps_override
        .map(|jumps| from_stored(jumps, TABLE, id, "jumps_override"))
        .transpose()?;
    Ok(ServiceRow {
        id,
        route_id: raw.route_id,
        name: raw.name,
        card,
        route_kind,
        jumps_override,
    })
}

/// Stores a rate card's parts as they are kept in the table: money and volume as ten-thousandths,
/// the collateral share as ppm, and an absent part as NULL.
fn card_values(card: &RateCard) -> [Option<i64>; 7] {
    [
        card.per_m3.map(Money::ten_thousandths),
        card.per_jump.map(Money::ten_thousandths),
        card.per_contract.map(Money::ten_thousandths),
        card.collateral.map(|rate| i64::from(rate.ppm())),
        card.minimum.map(Money::ten_thousandths),
        card.max_m3.map(Volume::ten_thousandths),
        card.max_collateral.map(Money::ten_thousandths),
    ]
}

impl Store {
    /// Adds the route from one system to another.
    pub fn add_route(&mut self, from: u32, to: u32) -> Result<i64> {
        self.add_route_between(RouteEnd::System(from), RouteEnd::System(to))
    }

    /// Adds a route. Refused when one with the same ends is already there.
    pub fn add_route_between(&mut self, from: RouteEnd, to: RouteEnd) -> Result<i64> {
        let (from_kind, from_id) = from.stored();
        let (to_kind, to_id) = to.stored();
        let tx = self.conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM routes WHERE from_system = ?1 AND to_system = ?2 \
                 AND from_kind = ?3 AND to_kind = ?4",
                params![from_id, to_id, from_kind, to_kind],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(StoreError::RouteExists);
        }
        tx.execute(
            "INSERT INTO routes (from_system, to_system, from_kind, to_kind) \
             VALUES (?1, ?2, ?3, ?4)",
            params![from_id, to_id, from_kind, to_kind],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    /// All routes, by id.
    pub fn routes(&mut self) -> Result<Vec<RouteRow>> {
        let tx = self.read_tx()?;
        let raw = {
            let mut stmt = tx.prepare(
                "SELECT id, from_system, to_system, from_kind, to_kind FROM routes ORDER BY id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let routes = raw
            .into_iter()
            .map(|(id, from, to, from_kind, to_kind)| {
                Ok(RouteRow {
                    id,
                    from: route_end(id, ("from_kind", from_kind), ("from_system", from))?,
                    to: route_end(id, ("to_kind", to_kind), ("to_system", to))?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(routes)
    }

    /// Deletes a route and its services. Refused while a plan uses the route or one of its services.
    pub fn delete_route(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        let users = plans_using(
            &tx,
            "route = ?1 OR service IN (SELECT id FROM services WHERE route_id = ?1)",
            id,
        )?;
        if !users.is_empty() {
            return Err(StoreError::InUse { plans: users });
        }
        let changed = tx.execute("DELETE FROM routes WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        tx.commit()?;
        Ok(())
    }

    pub fn add_service(
        &mut self,
        route_id: i64,
        name: &str,
        card: &RateCard,
        kind: RouteKind,
        jumps_override: Option<u32>,
    ) -> Result<i64> {
        let tx = self.conn.transaction()?;
        let name = clean_name(name)?;
        let taken = id_names(
            &tx,
            "SELECT id, name FROM services WHERE route_id = ?1",
            params![route_id],
        )?;
        ensure_free(&taken, &name, None)?;
        let [
            per_m3,
            per_jump,
            per_contract,
            collateral,
            minimum,
            max_m3,
            max_collateral,
        ] = card_values(card);
        tx.execute(
            "INSERT INTO services (route_id, name, per_m3, per_jump, per_contract, collateral_ppm, \
                minimum, max_m3, max_collateral, route_kind, jumps_override) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                route_id,
                name,
                per_m3,
                per_jump,
                per_contract,
                collateral,
                minimum,
                max_m3,
                max_collateral,
                route_kind_code(kind),
                jumps_override.map(i64::from)
            ],
        )
        .map_err(missing_reference)?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    pub fn update_service(
        &mut self,
        id: i64,
        name: &str,
        card: &RateCard,
        kind: RouteKind,
        jumps_override: Option<u32>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        let name = clean_name(name)?;
        let route_id: Option<i64> = tx
            .query_row(
                "SELECT route_id FROM services WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(route_id) = route_id else {
            return Err(StoreError::NotFound);
        };
        let taken = id_names(
            &tx,
            "SELECT id, name FROM services WHERE route_id = ?1",
            params![route_id],
        )?;
        ensure_free(&taken, &name, Some(id))?;
        let [
            per_m3,
            per_jump,
            per_contract,
            collateral,
            minimum,
            max_m3,
            max_collateral,
        ] = card_values(card);
        tx.execute(
            "UPDATE services SET name = ?2, per_m3 = ?3, per_jump = ?4, per_contract = ?5, \
                collateral_ppm = ?6, minimum = ?7, max_m3 = ?8, max_collateral = ?9, \
                route_kind = ?10, jumps_override = ?11 \
             WHERE id = ?1",
            params![
                id,
                name,
                per_m3,
                per_jump,
                per_contract,
                collateral,
                minimum,
                max_m3,
                max_collateral,
                route_kind_code(kind),
                jumps_override.map(i64::from)
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Moves a service to another route and saves its name and rates in the same step, keeping its
    /// id. Refused when the name is taken on the new route, when the service or route is unknown, or
    /// when a plan that picked the service has a route that would no longer match.
    pub fn move_service(
        &mut self,
        id: i64,
        route_id: i64,
        name: &str,
        card: &RateCard,
        kind: RouteKind,
        jumps_override: Option<u32>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        let name = clean_name(name)?;
        let known: Option<i64> = tx
            .query_row(
                "SELECT id FROM services WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        if known.is_none() {
            return Err(StoreError::NotFound);
        }
        let taken = id_names(
            &tx,
            "SELECT id, name FROM services WHERE route_id = ?1",
            params![route_id],
        )?;
        ensure_free(&taken, &name, Some(id))?;
        let mut users = id_names(
            &tx,
            "SELECT id, name FROM plans WHERE service = ?1 AND (route IS NULL OR route <> ?2)",
            params![id, route_id],
        )?;
        if !users.is_empty() {
            users.sort_by_cached_key(|(plan, name)| (name.to_lowercase(), *plan));
            return Err(StoreError::InUse {
                plans: users.into_iter().map(|(_, name)| name).collect(),
            });
        }
        let [
            per_m3,
            per_jump,
            per_contract,
            collateral,
            minimum,
            max_m3,
            max_collateral,
        ] = card_values(card);
        tx.execute(
            "UPDATE services SET route_id = ?2, name = ?3, per_m3 = ?4, per_jump = ?5, \
                per_contract = ?6, collateral_ppm = ?7, minimum = ?8, max_m3 = ?9, \
                max_collateral = ?10, route_kind = ?11, jumps_override = ?12 \
             WHERE id = ?1",
            params![
                id,
                route_id,
                name,
                per_m3,
                per_jump,
                per_contract,
                collateral,
                minimum,
                max_m3,
                max_collateral,
                route_kind_code(kind),
                jumps_override.map(i64::from)
            ],
        )
        .map_err(missing_reference)?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes a service. A plan that picked it goes back to "cheapest".
    pub fn delete_service(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute("DELETE FROM services WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        tx.commit()?;
        Ok(())
    }

    /// The services of one route, ordered by name ignoring case, then id.
    pub fn services(&mut self, route_id: i64) -> Result<Vec<ServiceRow>> {
        let tx = self.read_tx()?;
        let raw = {
            let mut stmt = tx.prepare(&format!(
                "SELECT {SERVICE_COLUMNS} FROM services WHERE route_id = ?1"
            ))?;
            let rows = stmt.query_map(params![route_id], raw_service)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut services = raw
            .into_iter()
            .map(service_from_raw)
            .collect::<Result<Vec<_>>>()?;
        services.sort_by_cached_key(|row| (row.name.to_lowercase(), row.id));
        tx.commit()?;
        Ok(services)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mop_core::freight::Packing;

    use super::*;
    use crate::plans::PlanRecord;

    fn open_temp() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, 1_000).expect("open").store;
        (dir, path, store)
    }

    #[test]
    fn a_contract_charge_is_stored_with_the_service_and_survives_reopen() {
        let (_dir, path, mut store) = open_temp();
        let route = store.add_route(60_003_760, 60_008_494).expect("add route");
        let card = RateCard {
            per_m3: Some(Money::from_ten_thousandths(8_500_000)),
            per_contract: Some(Money::from_ten_thousandths(50_000_000_000)),
            ..RateCard::default()
        };
        let service = store
            .add_service(route, "Alliance", &card, RouteKind::Shortest, None)
            .expect("add service");
        assert_eq!(store.services(route).expect("services")[0].card, card);
        drop(store);

        let mut store = Store::open(&path, 2_000).expect("reopen").store;
        assert_eq!(store.services(route).expect("reopen")[0].card, card);
        store
            .update_service(
                service,
                "Alliance",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("update");
        assert_eq!(
            store.services(route).expect("services")[0]
                .card
                .per_contract,
            None
        );

        let negative = RateCard {
            per_contract: Some(Money::from_ten_thousandths(-1)),
            ..RateCard::default()
        };
        assert!(matches!(
            store.add_service(route, "Negative", &negative, RouteKind::Shortest, None),
            Err(StoreError::Sqlite(_))
        ));
        assert_eq!(store.services(route).expect("services").len(), 1);
    }

    #[test]
    fn a_service_moved_to_another_route_keeps_its_id_and_every_rate() {
        let (_dir, _path, mut store) = open_temp();
        let first = store.add_route(1, 2).expect("first route");
        let second = store.add_route(3, 4).expect("second route");
        let card = RateCard {
            per_m3: Some(Money::from_ten_thousandths(8_500_000)),
            per_jump: Some(Money::from_ten_thousandths(3_000_000)),
            per_contract: Some(Money::from_ten_thousandths(50_000_000_000)),
            collateral: Some(Rate::from_ppm(10_000)),
            minimum: Some(Money::from_ten_thousandths(50_000_000_000)),
            max_m3: Some(Volume::from_ten_thousandths(3_600_000_000)),
            max_collateral: Some(Money::from_ten_thousandths(30_000_000_000_000)),
        };
        let id = store
            .add_service(first, "Alliance", &card, RouteKind::HighSecOnly, Some(9))
            .expect("service");
        let before = store.services(first).expect("services")[0].clone();

        move_to(&mut store, id, second).expect("move");

        assert!(store.services(first).expect("first").is_empty());
        let moved = store.services(second).expect("second");
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].id, id);
        assert_eq!(moved[0].route_id, second);
        assert_eq!(moved[0].name, before.name);
        assert_eq!(moved[0].card, before.card);
        assert_eq!(moved[0].route_kind, RouteKind::HighSecOnly);
        assert_eq!(moved[0].jumps_override, Some(9));
    }

    #[test]
    fn moving_a_service_refuses_a_name_taken_on_the_new_route() {
        let (_dir, _path, mut store) = open_temp();
        let first = store.add_route(1, 2).expect("first route");
        let second = store.add_route(3, 4).expect("second route");
        let card = alliance_card();
        let id = store
            .add_service(first, "Alliance", &card, RouteKind::Shortest, None)
            .expect("service");
        store
            .add_service(second, "alliance", &card, RouteKind::Shortest, None)
            .expect("taken name");

        assert!(matches!(
            move_to(&mut store, id, second),
            Err(StoreError::NameTaken(name)) if name == "Alliance"
        ));
        assert_eq!(store.services(first).expect("first").len(), 1);
        assert_eq!(store.services(second).expect("second").len(), 1);
    }

    #[test]
    fn moving_an_unknown_service_or_to_an_unknown_route_is_not_found() {
        let (_dir, _path, mut store) = open_temp();
        let first = store.add_route(1, 2).expect("first route");
        let id = store
            .add_service(
                first,
                "Alliance",
                &alliance_card(),
                RouteKind::Shortest,
                None,
            )
            .expect("service");

        assert!(matches!(
            move_to(&mut store, 999, first),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            move_to(&mut store, id, 999),
            Err(StoreError::NotFound)
        ));
        let same = &store.services(first).expect("services")[0];
        assert_eq!(same.id, id);
        assert_eq!(same.route_id, first);
        assert_eq!(same.card, alliance_card());
    }

    #[test]
    fn moving_a_service_refuses_a_plan_on_its_old_route() {
        let (_dir, _path, mut store) = open_temp();
        let first = store.add_route(1, 2).expect("first route");
        let second = store.add_route(3, 4).expect("second route");
        let id = store
            .add_service(
                first,
                "Alliance",
                &alliance_card(),
                RouteKind::Shortest,
                None,
            )
            .expect("service");
        let plan = PlanRecord {
            id: 0,
            name: "Hobgoblin 10".to_owned(),
            product: 0,
            quantity: 1,
            build: Default::default(),
            me: Default::default(),
            manufacturing: None,
            reactions: None,
            price_rule: mop_market::book::PriceRule::WalkSell,
            route: Some(first),
            service: Some(id),
            packing: Packing::TopUp,
            pasted_stock: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        store.create_plan(&plan, 1_000).expect("plan");

        assert!(matches!(
            move_to(&mut store, id, second),
            Err(StoreError::InUse { plans }) if plans == vec!["Hobgoblin 10".to_owned()]
        ));
        let unchanged = &store.services(first).expect("services")[0];
        assert_eq!(unchanged.id, id);
        assert_eq!(unchanged.route_id, first);
        assert_eq!(unchanged.card, alliance_card());
        assert_eq!(store.services(second).expect("second").len(), 0);
    }

    /// Moves a service with its name and rates as they are.
    fn move_to(store: &mut Store, id: i64, route: i64) -> Result<()> {
        let routes = store.routes()?;
        let mut held = None;
        for row in &routes {
            held = held.or(store.services(row.id)?.into_iter().find(|row| row.id == id));
        }
        let (name, card, kind, jumps) = held.map_or_else(
            || {
                (
                    "Alliance".to_owned(),
                    alliance_card(),
                    RouteKind::Shortest,
                    None,
                )
            },
            |row| (row.name, row.card, row.route_kind, row.jumps_override),
        );
        store.move_service(id, route, &name, &card, kind, jumps)
    }

    #[test]
    fn a_service_renamed_while_it_moves_may_leave_a_taken_name_behind() {
        let (_dir, _path, mut store) = open_temp();
        let first = store.add_route(1, 2).expect("first route");
        let second = store.add_route(3, 4).expect("second route");
        let card = alliance_card();
        let id = store
            .add_service(first, "PushX", &card, RouteKind::Shortest, None)
            .expect("service");
        store
            .add_service(second, "PushX", &card, RouteKind::Shortest, None)
            .expect("the other service");
        store
            .move_service(
                id,
                second,
                "PushX 2",
                &card,
                RouteKind::HighSecOnly,
                Some(9),
            )
            .expect("the new name is free");
        let names: Vec<String> = store
            .services(second)
            .expect("services")
            .into_iter()
            .map(|row| row.name)
            .collect();
        assert_eq!(names, ["PushX", "PushX 2"]);
    }

    fn alliance_card() -> RateCard {
        RateCard {
            per_m3: Some(Money::from_ten_thousandths(8_500_000)),
            collateral: Some(Rate::from_ppm(5_000)),
            minimum: Some(Money::from_ten_thousandths(50_000_000_000)),
            ..RateCard::default()
        }
    }

    const FORGE: u32 = 10_000_002;
    const DOMAIN: u32 = 10_000_043;
    const JITA: RoutePlace = RoutePlace {
        system: 30_000_142,
        region: Some(FORGE),
    };
    const PERIMETER: RoutePlace = RoutePlace {
        system: 30_000_144,
        region: Some(FORGE),
    };
    const AMARR: RoutePlace = RoutePlace {
        system: 30_002_187,
        region: Some(DOMAIN),
    };

    fn matching_ids(routes: &[RouteRow], from: RoutePlace, to: RoutePlace) -> Vec<i64> {
        matching_routes(routes, from, to)
            .iter()
            .map(|route| route.id)
            .collect()
    }

    #[test]
    fn a_region_end_covers_every_system_of_its_region_in_one_direction() {
        let inside = [RouteRow {
            id: 1,
            from: RouteEnd::Region(FORGE),
            to: RouteEnd::Region(FORGE),
        }];
        assert_eq!(matching_ids(&inside, JITA, PERIMETER), [1]);
        assert_eq!(matching_ids(&inside, PERIMETER, JITA), [1]);
        assert!(matching_ids(&inside, JITA, AMARR).is_empty());

        let across = [RouteRow {
            id: 2,
            from: RouteEnd::Region(FORGE),
            to: RouteEnd::Region(DOMAIN),
        }];
        assert_eq!(matching_ids(&across, JITA, AMARR), [2]);
        assert!(matching_ids(&across, AMARR, JITA).is_empty());

        let unplaced = RoutePlace {
            region: None,
            ..JITA
        };
        assert!(matching_ids(&inside, unplaced, PERIMETER).is_empty());
        assert!(matching_ids(&inside, JITA, unplaced).is_empty());
    }

    #[test]
    fn matching_routes_come_most_specific_first_then_by_id() {
        let (_dir, _path, mut store) = open_temp();
        let regions = store
            .add_route_between(RouteEnd::Region(FORGE), RouteEnd::Region(DOMAIN))
            .expect("region to region");
        let from_region = store
            .add_route_between(RouteEnd::Region(FORGE), RouteEnd::System(AMARR.system))
            .expect("region to system");
        let to_region = store
            .add_route_between(RouteEnd::System(JITA.system), RouteEnd::Region(DOMAIN))
            .expect("system to region");
        let systems = store
            .add_route(JITA.system, AMARR.system)
            .expect("system to system");
        store
            .add_route(PERIMETER.system, AMARR.system)
            .expect("another pair");
        let routes = store.routes().expect("routes");

        assert_eq!(
            matching_ids(&routes, JITA, AMARR),
            [systems, from_region, to_region, regions]
        );
        // Only the system end still matches when the regions are not known.
        let unplaced = |place: RoutePlace| RoutePlace {
            region: None,
            ..place
        };
        assert_eq!(
            matching_ids(&routes, unplaced(JITA), unplaced(AMARR)),
            [systems]
        );
    }

    #[test]
    fn a_route_exists_only_with_the_same_kinds_and_ids() {
        let (_dir, _path, mut store) = open_temp();
        let ends = [
            (RouteEnd::Region(FORGE), RouteEnd::Region(FORGE)),
            (RouteEnd::Region(FORGE), RouteEnd::System(JITA.system)),
            (RouteEnd::System(JITA.system), RouteEnd::Region(FORGE)),
            (
                RouteEnd::System(JITA.system),
                RouteEnd::System(AMARR.system),
            ),
        ];
        for (from, to) in ends {
            store.add_route_between(from, to).expect("a new route");
            assert!(matches!(
                store.add_route_between(from, to),
                Err(StoreError::RouteExists)
            ));
        }
        let read: Vec<(RouteEnd, RouteEnd)> = store
            .routes()
            .expect("routes")
            .into_iter()
            .map(|route| (route.from, route.to))
            .collect();
        assert_eq!(read, ends);
    }
}
