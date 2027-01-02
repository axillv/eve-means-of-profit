//! The freight a Markets hub or unsaved pair counts: its rate card, name and jumps, worked out
//! once when the page data loads.

use mop_core::freight::RateCard;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_sde::{RouteKind, Sde, SdeError};
use mop_store::hubs::Hauling;
use mop_store::{RouteEnd, RoutePlace, RouteRow, ServiceRow, Store, StoreError, matching_routes};

use crate::freight_presets::Preset;
use crate::session::Session;

use super::data::{PageData, PageHub};

/// Why a service that charges per jump cannot be quoted on a route with a region end.
pub const SET_JUMPS: &str = "Set Jumps for this service.";

/// How a hub or unsaved pair counts freight.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Freight {
    /// Hauling is not counted.
    #[default]
    NotCounted,
    /// The player carries the cargo, at no charge.
    Myself,
    /// A rate card is counted: a service's, or the hub's own rates.
    Card {
        /// The service's name, or `Own rates`.
        name: String,
        card: RateCard,
        jumps: u32,
    },
    /// A rate card cannot be quoted, with the reason it is unknown.
    Unknown(String),
}

impl Freight {
    /// The card that charges only what grows with units: the per-m³ rate, collateral and the
    /// contract's limits. `None` when no card is counted.
    pub fn unit_card(&self) -> Option<RateCard> {
        match self {
            Freight::Card { card, .. } => Some(unit_card(card)),
            Freight::NotCounted | Freight::Myself | Freight::Unknown(_) => None,
        }
    }

    /// The jumps the card charges for, or zero when no card is counted.
    pub fn jumps(&self) -> u32 {
        match self {
            Freight::Card { jumps, .. } => *jumps,
            Freight::NotCounted | Freight::Myself | Freight::Unknown(_) => 0,
        }
    }
}

/// The card with its fixed charges dropped: only what grows with units and the limits remain.
pub fn unit_card(card: &RateCard) -> RateCard {
    RateCard {
        per_m3: card.per_m3,
        per_jump: None,
        per_contract: None,
        collateral: card.collateral,
        minimum: None,
        max_m3: card.max_m3,
        max_collateral: card.max_collateral,
    }
}

/// The hauling choice of a saved hub or an unsaved pair.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Choice {
    pub hauling: Hauling,
    pub service: Option<i64>,
    pub own_rates: RateCard,
}

/// The freight of one choice, and whether a Service choice named no service on the route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub freight: Freight,
    /// True when the choice was Service and its service is missing or on another route.
    pub missing_service: bool,
}

/// Works out the page's freight for the active saved hub or unsaved pair. An unsaved pair whose
/// Service choice is not on its route falls back to not counted.
pub fn for_page(
    data: &mut PageData,
    store: &mut Store,
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
) -> Freight {
    let (choice, any) = match data.active {
        PageHub::Any { .. } => (
            Choice {
                hauling: data.any_hauling,
                service: data.any_service,
                own_rates: data.any_own_rates.clone(),
            },
            true,
        ),
        PageHub::Saved(_) => match data.hub.as_ref() {
            Some(hub) => (
                Choice {
                    hauling: hub.hauling,
                    service: hub.service,
                    own_rates: hub.own_rates.clone(),
                },
                false,
            ),
            None => (Choice::default(), false),
        },
    };
    let outcome = resolve(store, sde, session, from_station, to_station, &choice);
    if any && outcome.missing_service {
        data.any_hauling = Hauling::NotCounted;
    }
    outcome.freight
}

/// Works out the freight of one choice between two stations.
pub fn resolve(
    store: &mut Store,
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
    choice: &Choice,
) -> Outcome {
    match choice.hauling {
        Hauling::NotCounted => Outcome {
            freight: Freight::NotCounted,
            missing_service: false,
        },
        Hauling::Myself => Outcome {
            freight: Freight::Myself,
            missing_service: false,
        },
        Hauling::OwnRates => Outcome {
            freight: own_rates(sde, session, from_station, to_station, &choice.own_rates),
            missing_service: false,
        },
        Hauling::Service => resolve_service(
            store,
            sde,
            session,
            from_station,
            to_station,
            choice.service,
        ),
    }
}

/// The solar system a place sits in: a station's from the game data, or a player structure's
/// from the session's structure entries. `None` when the place is not known.
pub fn place_system(id: i64, sde: Option<&Sde>, session: &Session) -> Option<u32> {
    if id >= FIRST_STRUCTURE_ID {
        session
            .structures()
            .get(&id)
            .and_then(|entry| entry.system_id)
    } else {
        sde?.station(id)
            .ok()
            .flatten()
            .map(|station| station.system_id)
    }
}

/// A card of the hub's own rates; its jumps are the shortest route's, when it charges per jump.
fn own_rates(
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
    card: &RateCard,
) -> Freight {
    if card.per_jump.is_none() {
        return Freight::Card {
            name: "Own rates".to_owned(),
            card: card.clone(),
            jumps: 0,
        };
    }
    let from_system = place_system(from_station, sde, session);
    let to_system = place_system(to_station, sde, session);
    own_rates_at(sde, from_system, to_system, card)
}

/// A card of own rates between two systems, when they are known. A card that charges nothing
/// per jump needs no systems.
pub fn own_rates_at(
    sde: Option<&Sde>,
    from_system: Option<u32>,
    to_system: Option<u32>,
    card: &RateCard,
) -> Freight {
    let jumps = if card.per_jump.is_some() {
        let (Some(from_system), Some(to_system)) = (from_system, to_system) else {
            return Freight::Unknown("A place is not in a known solar system.".to_owned());
        };
        match jumps_between(sde, from_system, to_system, RouteKind::Shortest) {
            Ok(Some(jumps)) => jumps,
            Ok(None) => {
                return Freight::Unknown(
                    "No gate route is known between these systems.".to_owned(),
                );
            }
            Err(reason) => return Freight::Unknown(reason),
        }
    } else {
        0
    };
    Freight::Card {
        name: "Own rates".to_owned(),
        card: card.clone(),
        jumps,
    }
}

/// A service on a route that carries between the two stations, or `None` when its id is missing or
/// on another route.
fn resolve_service(
    store: &mut Store,
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
    service_id: Option<i64>,
) -> Outcome {
    let Some(service_id) = service_id else {
        return Outcome {
            freight: Freight::NotCounted,
            missing_service: true,
        };
    };
    match service_freight(store, sde, session, from_station, to_station, service_id) {
        Ok(Some(freight)) => Outcome {
            freight,
            missing_service: false,
        },
        Ok(None) => Outcome {
            freight: Freight::NotCounted,
            missing_service: true,
        },
        Err(reason) => Outcome {
            freight: Freight::Unknown(reason),
            missing_service: false,
        },
    }
}

/// Finds the service on the routes that match, then looks up the jumps between the two stations'
/// systems only when it charges per jump.
fn service_freight(
    store: &mut Store,
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
    service_id: i64,
) -> Result<Option<Freight>, String> {
    let (from_system, to_system) = station_systems(sde, session, from_station, to_station)?;
    for route in routes_between(store, sde, from_system, to_system)? {
        let service = services_of(store, route.id)?
            .into_iter()
            .find(|service| service.id == service_id);
        if let Some(service) = service {
            return Ok(Some(service_freight_for(
                sde,
                from_system,
                to_system,
                &service,
            )));
        }
    }
    Ok(None)
}

/// A saved service's freight for a cargo that goes between these two systems, or why it cannot be
/// worked out.
pub fn service_freight_for(
    sde: Option<&Sde>,
    from_system: u32,
    to_system: u32,
    service: &ServiceRow,
) -> Freight {
    let jumps = if service.card.per_jump.is_some() {
        match service.jumps_override {
            Some(jumps) => jumps,
            None => match jumps_between(sde, from_system, to_system, service.route_kind) {
                Ok(Some(jumps)) => jumps,
                Ok(None) => {
                    return Freight::Unknown(
                        "No gate route of the service's kind is known between these systems."
                            .to_owned(),
                    );
                }
                Err(reason) => return Freight::Unknown(reason),
            },
        }
    } else {
        0
    };
    service_card(service, jumps)
}

/// A service's freight for a caller that has its route and no stations. A route with a region end
/// names no pair of systems, so its jumps are only the service's own count.
pub fn route_freight(sde: Option<&Sde>, route: &RouteRow, service: &ServiceRow) -> Freight {
    if let (RouteEnd::System(from), RouteEnd::System(to)) = (route.from, route.to) {
        return service_freight_for(sde, from, to, service);
    }
    match region_jumps(service) {
        Ok(jumps) => service_card(service, jumps),
        Err(reason) => Freight::Unknown(reason),
    }
}

/// The jumps a service on a route with a region end charges for: its own count, or none for a card
/// without a jump price.
pub fn region_jumps(service: &ServiceRow) -> Result<u32, String> {
    match (service.card.per_jump, service.jumps_override) {
        (None, _) => Ok(0),
        (Some(_), Some(jumps)) => Ok(jumps),
        (Some(_), None) => Err(SET_JUMPS.to_owned()),
    }
}

fn service_card(service: &ServiceRow, jumps: u32) -> Freight {
    Freight::Card {
        name: service.name.clone(),
        card: service.card.clone(),
        jumps,
    }
}

/// One service that can carry between two places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteService {
    pub service: ServiceRow,
    pub freight: Freight,
    /// The service's name, followed by its route when another listed service has the same name.
    pub name: String,
}

/// The services of every route that carries between two systems, the most specific route's first,
/// with the freight each would charge.
pub fn route_services(
    store: &mut Store,
    sde: Option<&Sde>,
    from_system: Option<u32>,
    to_system: Option<u32>,
) -> Result<Vec<RouteService>, String> {
    let (Some(from_system), Some(to_system)) = (from_system, to_system) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for route in routes_between(store, sde, from_system, to_system)? {
        for service in services_of(store, route.id)? {
            found.push((route.clone(), service));
        }
    }
    Ok(found
        .iter()
        .map(|(route, service)| {
            let key = service.name.to_lowercase();
            let shared = found
                .iter()
                .filter(|(_, other)| other.name.to_lowercase() == key)
                .nth(1)
                .is_some();
            let name = if shared {
                let label = route_label(route, " → ", |end| end_label(sde, end));
                format!("{} ({label})", service.name)
            } else {
                service.name.clone()
            };
            RouteService {
                freight: service_freight_for(sde, from_system, to_system, service),
                service: service.clone(),
                name,
            }
        })
        .collect())
}

/// A route's two ends as `name` calls them, with `join` between. A route inside one region reads
/// as that region alone.
pub fn route_label(
    route: &RouteRow,
    join: &str,
    mut name: impl FnMut(RouteEnd) -> String,
) -> String {
    if matches!(route.from, RouteEnd::Region(_)) && route.from == route.to {
        name(route.from)
    } else {
        format!("{}{join}{}", name(route.from), name(route.to))
    }
}

/// A route end's name in the game data, or `None` when the data has no such place.
pub fn end_name(sde: &Sde, end: RouteEnd) -> Result<Option<String>, SdeError> {
    match end {
        RouteEnd::System(id) => Ok(sde.system(id)?.map(|system| system.name)),
        RouteEnd::Region(id) => sde.region_name(id),
    }
}

/// What a route end reads as when it has no name: `system <id>` or `region <id>`.
pub fn unnamed_end(end: RouteEnd) -> String {
    match end {
        RouteEnd::System(id) => format!("system {id}"),
        RouteEnd::Region(id) => format!("region {id}"),
    }
}

/// A route end's name, or what it reads as without one.
pub fn end_label(sde: Option<&Sde>, end: RouteEnd) -> String {
    sde.and_then(|sde| end_name(sde, end).ok().flatten())
        .unwrap_or_else(|| unnamed_end(end))
}

/// Saves a service for the route between two places, adding the route when it does not exist.
pub fn save_service(
    store: &mut Store,
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
    name: &str,
    card: &RateCard,
) -> Result<i64, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the service a name.".to_owned());
    }
    let (from_system, to_system) = known_systems(sde, session, from_station, to_station)?;
    let failed = |error: StoreError| format!("Could not save the service: {error}");
    let route_id = system_route(store, from_system, to_system).map_err(failed)?;
    store
        .add_service(route_id, name, card, RouteKind::Shortest, None)
        .map_err(failed)
}

/// Adds a preset's service to the route between the systems of two places, adding the route when
/// it does not exist. A route that already has a service of that name is left as it is.
pub fn add_preset(
    store: &mut Store,
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
    preset: &Preset,
) -> Result<i64, String> {
    let (from_system, to_system) = known_systems(sde, session, from_station, to_station)?;
    let failed = |error: StoreError| format!("Could not save the service: {error}");
    let route_id = system_route(store, from_system, to_system).map_err(failed)?;
    store
        .add_service(route_id, preset.name, &preset.card, preset.route_kind, None)
        .map_err(|error| {
            if matches!(error, StoreError::NameTaken(_)) {
                error.to_string()
            } else {
                failed(error)
            }
        })
}

/// The systems a service saved between two places would join.
fn known_systems(
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
) -> Result<(u32, u32), String> {
    let (Some(from_system), Some(to_system)) = (
        place_system(from_station, sde, session),
        place_system(to_station, sde, session),
    ) else {
        return Err("From and To must both be in a known system.".to_owned());
    };
    Ok((from_system, to_system))
}

/// The route from one system to the other, added when it does not exist.
fn system_route(store: &mut Store, from_system: u32, to_system: u32) -> Result<i64, StoreError> {
    let from = RouteEnd::System(from_system);
    let to = RouteEnd::System(to_system);
    let route = store
        .routes()?
        .into_iter()
        .find(|route| route.from == from && route.to == to);
    match route {
        Some(route) => Ok(route.id),
        None => store.add_route(from_system, to_system),
    }
}

/// The routes that carry from one system to the other, most specific first. Without the game data
/// no system's region is known, so only system ends match.
fn routes_between(
    store: &mut Store,
    sde: Option<&Sde>,
    from_system: u32,
    to_system: u32,
) -> Result<Vec<RouteRow>, String> {
    let routes = store
        .routes()
        .map_err(|error| format!("Could not read the freight routes: {error}"))?;
    let from = route_place(sde, from_system)?;
    let to = route_place(sde, to_system)?;
    Ok(matching_routes(&routes, from, to))
}

fn route_place(sde: Option<&Sde>, system: u32) -> Result<RoutePlace, String> {
    let region = match sde {
        None => None,
        Some(sde) => sde
            .system(system)
            .map_err(|error| format!("Could not read system {system}: {error}"))?
            .map(|solar| solar.region_id),
    };
    Ok(RoutePlace { system, region })
}

fn services_of(store: &mut Store, route_id: i64) -> Result<Vec<ServiceRow>, String> {
    store
        .services(route_id)
        .map_err(|error| format!("Could not read the freight services: {error}"))
}

/// The jumps of a route of `kind` between two systems.
fn jumps_between(
    sde: Option<&Sde>,
    from_system: u32,
    to_system: u32,
    kind: RouteKind,
) -> Result<Option<u32>, String> {
    let Some(sde) = sde else {
        return Err("The game data is not loaded, so the route's jumps are not known.".to_owned());
    };
    let map = sde
        .star_map()
        .map_err(|error| format!("Could not read the map: {error}"))?;
    map.jumps(from_system, to_system, kind)
        .map_err(|error| error.to_string())
}

/// The solar systems of two places, from the game data or the session's structures.
fn station_systems(
    sde: Option<&Sde>,
    session: &Session,
    from_station: i64,
    to_station: i64,
) -> Result<(u32, u32), String> {
    let from = place_system(from_station, sde, session).ok_or_else(|| {
        if sde.is_none() && from_station < FIRST_STRUCTURE_ID {
            "The game data is not loaded, so the route is not known.".to_owned()
        } else {
            format!("Place {from_station} is not in a known solar system.")
        }
    })?;
    let to = place_system(to_station, sde, session).ok_or_else(|| {
        if sde.is_none() && to_station < FIRST_STRUCTURE_ID {
            "The game data is not loaded, so the route is not known.".to_owned()
        } else {
            format!("Place {to_station} is not in a known solar system.")
        }
    })?;
    Ok((from, to))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mop_sde::{RouteKind, Sde, import};
    use rusqlite::{Connection, params};
    use tempfile::TempDir;

    use super::*;
    use crate::freight_presets::PRESETS;
    use mop_core::freight::{CargoLine, Packing, RateCard, quote};
    use mop_core::money::{Money, Rate};
    use mop_core::volume::Volume;
    use mop_esi::places::{StructureEntry, StructureNames};
    use mop_store::hubs::{Hauling, Hub};

    use crate::session::NoEve;

    fn no_session() -> Session {
        Session::new(Box::new(NoEve))
    }

    fn session_with(structures: &[(i64, u32)]) -> Session {
        let mut session = no_session();
        let mut names = StructureNames::new();
        for &(id, system_id) in structures {
            names.insert(
                id,
                StructureEntry {
                    name: Some("Keepstar".to_owned()),
                    system_id: Some(system_id),
                    refused: false,
                    checked_at: 0,
                },
            );
        }
        session.set_structures(names);
        session
    }

    const NOW: i64 = 1_800_000_000;
    const JITA_SYSTEM: u32 = 30_000_142;
    const KIAINTI_SYSTEM: u32 = 30_000_189;
    const PERIMETER_SYSTEM: u32 = 30_000_144;
    const OBE_SYSTEM: u32 = 30_000_205;
    const JITA: i64 = 90_000_001;
    const KIAINTI: i64 = 90_000_002;
    const PERIMETER: i64 = 90_000_003;
    const OBE: i64 = 90_000_004;
    const MISSING: i64 = 90_099_999;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn rate(text: &str) -> Rate {
        Rate::parse_percent(text).expect("a rate")
    }

    fn stations() -> (TempDir, Sde) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("sde.sqlite");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        import(&fixture, &db).expect("import");
        let conn = Connection::open(&db).expect("open sde");
        for (id, name, system) in [
            (JITA, "Jita 4-4", JITA_SYSTEM),
            (KIAINTI, "Kiainti", KIAINTI_SYSTEM),
            (PERIMETER, "Perimeter", PERIMETER_SYSTEM),
            (OBE, "Obe", OBE_SYSTEM),
        ] {
            conn.execute(
                "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
                params![id, name, i64::from(system)],
            )
            .expect("station");
        }
        drop(conn);
        let sde = Sde::open(&db).expect("open sde");
        (dir, sde)
    }

    fn store(dir: &TempDir) -> Store {
        Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("open store")
            .store
    }

    fn service_choice(id: i64) -> Choice {
        Choice {
            hauling: Hauling::Service,
            service: Some(id),
            own_rates: RateCard::default(),
        }
    }

    #[test]
    fn own_rates_without_a_jump_price_need_no_map() {
        let dir = TempDir::new().expect("tempdir");
        let mut store = store(&dir);
        let card = RateCard {
            per_m3: Some(isk("300.00")),
            collateral: Some(rate("1")),
            ..RateCard::default()
        };
        let choice = Choice {
            hauling: Hauling::OwnRates,
            service: None,
            own_rates: card.clone(),
        };
        let outcome = resolve(&mut store, None, &no_session(), MISSING, MISSING, &choice);
        assert_eq!(
            outcome.freight,
            Freight::Card {
                name: "Own rates".to_owned(),
                card,
                jumps: 0,
            }
        );
        assert!(!outcome.missing_service);
        let unit = outcome.freight.unit_card().expect("a unit card");
        assert_eq!(unit.per_jump, None);
        assert_eq!(unit.per_contract, None);
        assert_eq!(unit.minimum, None);
        assert_eq!(unit.per_m3, Some(isk("300.00")));
        assert_eq!(unit.collateral, Some(rate("1")));
        assert_eq!(outcome.freight.jumps(), 0);
    }

    #[test]
    fn own_rates_jumps_use_the_shortest_route() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let card = RateCard {
            per_jump: Some(isk("50,000.00")),
            ..RateCard::default()
        };
        let choice = Choice {
            hauling: Hauling::OwnRates,
            service: None,
            own_rates: card.clone(),
        };
        // Jita to Kiainti on the fixture's map is 11 jumps on the shortest route.
        let outcome = resolve(
            &mut store,
            Some(&sde),
            &no_session(),
            JITA,
            KIAINTI,
            &choice,
        );
        assert_eq!(
            outcome.freight,
            Freight::Card {
                name: "Own rates".to_owned(),
                card,
                jumps: 11,
            }
        );
        let missing = resolve(
            &mut store,
            Some(&sde),
            &no_session(),
            JITA,
            MISSING,
            &choice,
        );
        assert!(matches!(missing.freight, Freight::Unknown(_)));
        let no_sde = resolve(&mut store, None, &no_session(), JITA, KIAINTI, &choice);
        assert!(matches!(no_sde.freight, Freight::Unknown(_)));
    }

    #[test]
    fn a_service_uses_its_override_or_route_kind_jumps() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let route = store.add_route(JITA_SYSTEM, KIAINTI_SYSTEM).expect("route");
        let card = RateCard {
            per_jump: Some(isk("100,000.00")),
            ..RateCard::default()
        };
        let shortest = store
            .add_service(route, "Shortest", &card, RouteKind::Shortest, None)
            .expect("service");
        let high = store
            .add_service(route, "High sec", &card, RouteKind::HighSecOnly, None)
            .expect("service");
        let fixed = store
            .add_service(route, "Fixed", &card, RouteKind::HighSecOnly, Some(3))
            .expect("service");
        // Jita to Kiainti: 11 jumps shortest and 12 high sec only.
        assert_eq!(
            resolve(
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                KIAINTI,
                &service_choice(shortest)
            )
            .freight,
            Freight::Card {
                name: "Shortest".to_owned(),
                card: card.clone(),
                jumps: 11,
            }
        );
        assert_eq!(
            resolve(
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                KIAINTI,
                &service_choice(high)
            )
            .freight,
            Freight::Card {
                name: "High sec".to_owned(),
                card: card.clone(),
                jumps: 12,
            }
        );
        assert_eq!(
            resolve(
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                KIAINTI,
                &service_choice(fixed)
            )
            .freight,
            Freight::Card {
                name: "Fixed".to_owned(),
                card,
                jumps: 3,
            }
        );
    }

    #[test]
    fn a_per_jump_card_without_a_gate_route_is_unknown_and_without_a_jump_price_is_cheap() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let route = store.add_route(JITA_SYSTEM, OBE_SYSTEM).expect("route");
        // Jita is high sec and Obe is low sec, so there is no high sec only route.
        let no_jump = RateCard {
            per_m3: Some(isk("100.00")),
            ..RateCard::default()
        };
        let plain = store
            .add_service(route, "No jump", &no_jump, RouteKind::HighSecOnly, None)
            .expect("service");
        // The card has no jump price, so the missing gate route is never looked up.
        assert_eq!(
            resolve(
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                OBE,
                &service_choice(plain)
            )
            .freight,
            Freight::Card {
                name: "No jump".to_owned(),
                card: no_jump,
                jumps: 0,
            }
        );
        let jump_card = RateCard {
            per_jump: Some(isk("100,000.00")),
            ..RateCard::default()
        };
        let jump = store
            .add_service(route, "Jump", &jump_card, RouteKind::HighSecOnly, None)
            .expect("service");
        let outcome = resolve(
            &mut store,
            Some(&sde),
            &no_session(),
            JITA,
            OBE,
            &service_choice(jump),
        );
        assert!(
            matches!(outcome.freight, Freight::Unknown(ref reason) if !reason.is_empty()),
            "{:?}",
            outcome.freight
        );
        let no_sde = resolve(
            &mut store,
            None,
            &no_session(),
            JITA,
            OBE,
            &service_choice(jump),
        );
        assert!(matches!(no_sde.freight, Freight::Unknown(_)));
    }

    #[test]
    fn a_service_of_another_route_is_not_counted() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let route_a = store.add_route(JITA_SYSTEM, KIAINTI_SYSTEM).expect("route");
        let service_a = store
            .add_service(
                route_a,
                "A",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("service");
        let route_b = store
            .add_route(JITA_SYSTEM, PERIMETER_SYSTEM)
            .expect("route");
        store
            .add_service(
                route_b,
                "B",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("service");
        // Service A is on the Jita to Kiainti route, not the Jita to Perimeter one.
        let outcome = resolve(
            &mut store,
            Some(&sde),
            &no_session(),
            JITA,
            PERIMETER,
            &service_choice(service_a),
        );
        assert_eq!(outcome.freight, Freight::NotCounted);
        assert!(outcome.missing_service);

        let blank = Choice {
            hauling: Hauling::Service,
            service: None,
            own_rates: RateCard::default(),
        };
        let outcome = resolve(&mut store, Some(&sde), &no_session(), JITA, KIAINTI, &blank);
        assert_eq!(outcome.freight, Freight::NotCounted);
        assert!(outcome.missing_service);

        // No route row matches Kiainti to Perimeter, so no service belongs to it.
        let outcome = resolve(
            &mut store,
            Some(&sde),
            &no_session(),
            KIAINTI,
            PERIMETER,
            &service_choice(service_a),
        );
        assert_eq!(outcome.freight, Freight::NotCounted);
        assert!(outcome.missing_service);

        let unreadable = resolve(
            &mut store,
            None,
            &no_session(),
            JITA,
            KIAINTI,
            &service_choice(service_a),
        );
        assert!(matches!(unreadable.freight, Freight::Unknown(_)));
    }

    #[test]
    fn an_unsaved_pair_keeps_its_choice_and_drops_a_service_off_the_new_route() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let service_card = RateCard {
            per_m3: Some(isk("300.00")),
            ..RateCard::default()
        };
        let route = store.add_route(JITA_SYSTEM, KIAINTI_SYSTEM).expect("route");
        let service = store
            .add_service(route, "Alliance", &service_card, RouteKind::Shortest, None)
            .expect("service");
        let mut data = PageData::default();
        assert_eq!(data.any_hauling, Hauling::NotCounted);
        data.select_pair(JITA, KIAINTI);
        assert_eq!(
            for_page(
                &mut data,
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                KIAINTI
            ),
            Freight::NotCounted
        );

        data.any_hauling = Hauling::Service;
        data.any_service = Some(service);
        assert_eq!(
            for_page(
                &mut data,
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                KIAINTI
            ),
            Freight::Card {
                name: "Alliance".to_owned(),
                card: service_card.clone(),
                jumps: 0,
            }
        );
        assert_eq!(data.any_hauling, Hauling::Service);

        // A newly picked pair on another route drops the service choice to not counted.
        data.select_pair(JITA, PERIMETER);
        assert_eq!(
            for_page(
                &mut data,
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                PERIMETER
            ),
            Freight::NotCounted
        );
        assert_eq!(data.any_hauling, Hauling::NotCounted);

        // Own rates last for the run on the pair too.
        let own = RateCard {
            per_m3: Some(isk("300.00")),
            ..RateCard::default()
        };
        data.any_hauling = Hauling::OwnRates;
        data.any_own_rates = own.clone();
        data.select_pair(JITA, KIAINTI);
        assert_eq!(
            for_page(
                &mut data,
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                KIAINTI
            ),
            Freight::Card {
                name: "Own rates".to_owned(),
                card: own,
                jumps: 0,
            }
        );
        assert_eq!(data.any_hauling, Hauling::OwnRates);
    }

    #[test]
    fn a_saved_hubs_service_of_another_route_is_not_counted() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let route = store.add_route(JITA_SYSTEM, KIAINTI_SYSTEM).expect("route");
        let service = store
            .add_service(
                route,
                "Alliance",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("service");
        let mut data = PageData::default();
        data.select_saved(1);
        data.hub = Some(Hub {
            id: 1,
            hauling: Hauling::Service,
            service: Some(service),
            ..Hub::default()
        });
        // The hub's own systems, from its stations, are Jita and Perimeter.
        assert_eq!(
            for_page(
                &mut data,
                &mut store,
                Some(&sde),
                &no_session(),
                JITA,
                PERIMETER
            ),
            Freight::NotCounted
        );
        assert_eq!(
            data.hub.as_ref().map(|hub| hub.hauling),
            Some(Hauling::Service)
        );
    }

    const KEEPSTAR: i64 = 1_028_858_195_912;

    fn structure_hub(hauling: Hauling, service: Option<i64>, own_rates: RateCard) -> PageData {
        let mut data = PageData::default();
        data.select_saved(1);
        data.hub = Some(Hub {
            id: 1,
            from_station: JITA,
            to_station: KEEPSTAR,
            hauling,
            service,
            own_rates,
            ..Hub::default()
        });
        data
    }

    #[test]
    fn a_keepstar_hub_counts_a_service_on_its_route() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let route = store.add_route(JITA_SYSTEM, KIAINTI_SYSTEM).expect("route");
        let card = RateCard {
            per_m3: Some(isk("300.00")),
            ..RateCard::default()
        };
        let service = store
            .add_service(route, "Alliance courier", &card, RouteKind::Shortest, None)
            .expect("service");
        let mut data = structure_hub(Hauling::Service, Some(service), RateCard::default());
        let session = session_with(&[(KEEPSTAR, KIAINTI_SYSTEM)]);
        assert_eq!(
            for_page(&mut data, &mut store, Some(&sde), &session, JITA, KEEPSTAR),
            Freight::Card {
                name: "Alliance courier".to_owned(),
                card,
                jumps: 0,
            }
        );
    }

    #[test]
    fn a_keepstar_hub_counts_its_own_rates_and_their_jumps() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let card = RateCard {
            per_m3: Some(isk("300.00")),
            per_jump: Some(isk("50,000.00")),
            ..RateCard::default()
        };
        let mut data = structure_hub(Hauling::OwnRates, None, card.clone());
        let session = session_with(&[(KEEPSTAR, KIAINTI_SYSTEM)]);
        // Jita to the Keepstar in Kiainti is 11 jumps on the shortest route.
        assert_eq!(
            for_page(&mut data, &mut store, Some(&sde), &session, JITA, KEEPSTAR),
            Freight::Card {
                name: "Own rates".to_owned(),
                card,
                jumps: 11,
            }
        );
    }

    #[test]
    fn an_unknown_structure_still_counts_own_rates_without_a_jump_price_but_not_a_service() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let card = RateCard {
            per_m3: Some(isk("300.00")),
            ..RateCard::default()
        };
        let session = session_with(&[]);
        let mut own = structure_hub(Hauling::OwnRates, None, card.clone());
        assert_eq!(
            for_page(&mut own, &mut store, Some(&sde), &session, JITA, KEEPSTAR),
            Freight::Card {
                name: "Own rates".to_owned(),
                card: card.clone(),
                jumps: 0,
            }
        );
        let mut jump = structure_hub(
            Hauling::OwnRates,
            None,
            RateCard {
                per_jump: Some(isk("50,000.00")),
                ..card.clone()
            },
        );
        assert!(matches!(
            for_page(&mut jump, &mut store, Some(&sde), &session, JITA, KEEPSTAR),
            Freight::Unknown(_)
        ));
        let route = store.add_route(JITA_SYSTEM, KIAINTI_SYSTEM).expect("route");
        let service = store
            .add_service(route, "Alliance courier", &card, RouteKind::Shortest, None)
            .expect("service");
        let mut served = structure_hub(Hauling::Service, Some(service), RateCard::default());
        assert!(matches!(
            for_page(
                &mut served,
                &mut store,
                Some(&sde),
                &session,
                JITA,
                KEEPSTAR
            ),
            Freight::Unknown(_)
        ));
    }

    const FORGE: u32 = 10_000_002;

    fn forge_route(store: &mut Store) -> i64 {
        store
            .add_route_between(RouteEnd::Region(FORGE), RouteEnd::Region(FORGE))
            .expect("route")
    }

    fn add(store: &mut Store, route: i64, name: &str, card: &RateCard) -> i64 {
        store
            .add_service(route, name, card, RouteKind::HighSecOnly, None)
            .expect("service")
    }

    #[test]
    fn a_flat_service_on_a_region_quotes_between_any_two_of_its_systems() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let route = forge_route(&mut store);
        let card = RateCard {
            per_contract: Some(isk("5,000,000.00")),
            ..RateCard::default()
        };
        let service = add(&mut store, route, "Region haul", &card);
        let outcome = resolve(
            &mut store,
            Some(&sde),
            &no_session(),
            JITA,
            PERIMETER,
            &service_choice(service),
        );
        let Freight::Card { card, jumps, .. } = outcome.freight else {
            panic!("expected a card, got {:?}", outcome.freight);
        };
        let cargo = [CargoLine {
            type_id: 34,
            units: 1,
            unit_volume: Volume::parse_decimal("100").expect("a volume"),
            unit_value: isk("1,000.00"),
        }];
        let total = quote(&card, jumps, &cargo, Packing::TopUp)
            .expect("a quote")
            .total;
        assert_eq!(total, isk("5,000,000.00"));
    }

    #[test]
    fn a_region_service_counts_the_jumps_between_the_actual_systems() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let route = forge_route(&mut store);
        let card = RateCard {
            per_jump: Some(isk("100,000.00")),
            ..RateCard::default()
        };
        let service = add(&mut store, route, "Region haul", &card);
        // Jita to Kiainti is 12 jumps high sec only.
        let outcome = resolve(
            &mut store,
            Some(&sde),
            &no_session(),
            JITA,
            KIAINTI,
            &service_choice(service),
        );
        assert_eq!(outcome.freight.jumps(), 12);
    }

    #[test]
    fn services_of_every_matching_route_are_listed_the_narrowest_first() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let region = forge_route(&mut store);
        let pair = store.add_route(JITA_SYSTEM, KIAINTI_SYSTEM).expect("route");
        let card = RateCard {
            per_m3: Some(isk("100.00")),
            ..RateCard::default()
        };
        let wide_shared = add(&mut store, region, "Courier", &card);
        let wide_own = add(&mut store, region, "Alliance", &card);
        let narrow_shared = add(&mut store, pair, "courier", &card);
        let listed: Vec<(i64, String)> = route_services(
            &mut store,
            Some(&sde),
            Some(JITA_SYSTEM),
            Some(KIAINTI_SYSTEM),
        )
        .expect("services")
        .into_iter()
        .map(|found| (found.service.id, found.name))
        .collect();
        assert_eq!(
            listed,
            [
                (narrow_shared, "courier (Jita → Kiainti)".to_owned()),
                (wide_own, "Alliance".to_owned()),
                (wide_shared, "Courier (The Forge)".to_owned()),
            ]
        );
        // Without the game data no region is known, so only the system route matches.
        let unplaced = route_services(&mut store, None, Some(JITA_SYSTEM), Some(KIAINTI_SYSTEM))
            .expect("services");
        assert_eq!(unplaced.len(), 1);
        assert_eq!(unplaced[0].name, "courier");
    }

    #[test]
    fn route_labels_name_systems_and_regions() {
        let (_dir, sde) = stations();
        let label = |from, to, join| {
            let route = RouteRow { id: 1, from, to };
            route_label(&route, join, |end| end_label(Some(&sde), end))
        };
        let jita = RouteEnd::System(JITA_SYSTEM);
        let kiainti = RouteEnd::System(KIAINTI_SYSTEM);
        let forge = RouteEnd::Region(FORGE);
        assert_eq!(label(jita, kiainti, " → "), "Jita → Kiainti");
        assert_eq!(label(jita, kiainti, " to "), "Jita to Kiainti");
        assert_eq!(label(forge, forge, " to "), "The Forge");
        assert_eq!(label(jita, forge, " → "), "Jita → The Forge");
        assert_eq!(
            label(RouteEnd::System(1), RouteEnd::Region(2), " → "),
            "system 1 → region 2"
        );
    }

    #[test]
    fn a_route_alone_quotes_a_region_service_only_with_its_own_jumps() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        let route = forge_route(&mut store);
        let flat = RateCard {
            per_contract: Some(isk("5,000,000.00")),
            ..RateCard::default()
        };
        let per_jump = RateCard {
            per_jump: Some(isk("100,000.00")),
            ..RateCard::default()
        };
        add(&mut store, route, "Flat", &flat);
        add(&mut store, route, "No count", &per_jump);
        store
            .add_service(route, "Set", &per_jump, RouteKind::HighSecOnly, Some(7))
            .expect("service");
        let row = store.routes().expect("routes")[0].clone();
        let quoted: Vec<Freight> = store
            .services(route)
            .expect("services")
            .iter()
            .map(|service| route_freight(Some(&sde), &row, service))
            .collect();
        assert_eq!(
            quoted,
            [
                Freight::Card {
                    name: "Flat".to_owned(),
                    card: flat,
                    jumps: 0,
                },
                Freight::Unknown("Set Jumps for this service.".to_owned()),
                Freight::Card {
                    name: "Set".to_owned(),
                    card: per_jump,
                    jumps: 7,
                },
            ]
        );
    }

    #[test]
    fn a_preset_is_added_once_to_the_route_between_the_two_systems() {
        let (dir, sde) = stations();
        let mut store = store(&dir);
        forge_route(&mut store);
        let [courier, _] = &PRESETS;
        let session = no_session();
        let id = add_preset(&mut store, Some(&sde), &session, JITA, KIAINTI, courier)
            .expect("the preset is added");
        let error = add_preset(&mut store, Some(&sde), &session, JITA, KIAINTI, courier)
            .expect_err("the name is taken");
        assert_eq!(error, StoreError::NameTaken("PushX".to_owned()).to_string());
        let pair = store
            .routes()
            .expect("routes")
            .into_iter()
            .find(|route| {
                route.from == RouteEnd::System(JITA_SYSTEM)
                    && route.to == RouteEnd::System(KIAINTI_SYSTEM)
            })
            .expect("the route between the systems");
        let services = store.services(pair.id).expect("services");
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].id, id);
        assert_eq!(services[0].card, courier.card);
        assert_eq!(services[0].route_kind, RouteKind::HighSecOnly);
        assert_eq!(services[0].jumps_override, None);
    }
}
