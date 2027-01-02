//! What a plan is costed from besides its own record: the saved facilities, freight services and
//! skills, and the prices held. Read once each time the page is worked out.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mop_core::freight::{Packing, RateCard};
use mop_core::industry::{Activity, RecipeBook, TypeId};
use mop_core::invention::AttemptRule;
use mop_core::money::Money;
use mop_sde::map::StarMap;
use mop_sde::{Sde, Security};
use mop_store::{
    FacilityCosts, FacilityRow, PlanRecord, RouteEnd, RouteRow, ServiceRow, StoreError,
};

use super::buy_list::{Bought, contract_line};
use super::data::{FacilityOption, FreightChoice, Game, ServiceOption};
use super::invention::InventorData;
use super::prices::Held;
use super::state::{push_error, type_name};
use crate::Shared;
use crate::markets::freight::{end_name, region_jumps, route_label, unnamed_end};
use crate::status::Notice;

/// A freight service on a route: its rate card, and the jumps it charges for, or the reason it has
/// none.
#[derive(Debug, Clone)]
pub(crate) struct Leg {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) card: RateCard,
    pub(crate) jumps: Result<Option<u32>, String>,
}

/// The saved values and prices every plan is worked out from.
pub(crate) struct Sources {
    pub(crate) recipes: Arc<RecipeBook>,
    pub(crate) facilities: Vec<FacilityRow>,
    /// Each facility's system and tax, or why they cannot be read.
    pub(crate) facility_costs: BTreeMap<i64, Result<FacilityCosts, String>>,
    pub(crate) routes: Vec<RouteRow>,
    pub(crate) legs: BTreeMap<i64, Vec<Leg>>,
    pub(crate) held: Arc<Held>,
    pub(crate) adjusted: BTreeMap<TypeId, Money>,
    pub(crate) rule: AttemptRule,
    pub(crate) inventors: InventorData,
}

/// The value read, or its default with one notice that says what could not be read.
fn read<T: Default>(result: Result<T, StoreError>, what: &str, notices: &mut Vec<Notice>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => {
            push_error(notices, format!("Could not read {what}: {error}"));
            T::default()
        }
    }
}

impl Sources {
    pub(crate) fn read(cx: &mut Shared, game: &Game) -> Self {
        let facilities = read(cx.store.facilities(), "the facilities", &mut cx.notices);
        let facility_costs = facilities
            .iter()
            .map(|row| {
                let costs = cx.store.facility_costs(row.id);
                (row.id, costs.map_err(|error| error.to_string()))
            })
            .collect();
        let routes = read(cx.store.routes(), "the routes", &mut cx.notices);
        let mut legs = BTreeMap::new();
        for route in &routes {
            let services = read(
                cx.store.services(route.id),
                "the freight services",
                &mut cx.notices,
            );
            legs.insert(route.id, route_legs(route, services, game.star.as_deref()));
        }
        let rule = match cx.store.attempt_rule() {
            Ok(rule) => rule,
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read the settings: {error}"),
                );
                AttemptRule::Expected
            }
        };
        let typed = read(
            cx.store.invention_skills(),
            "the invention skills",
            &mut cx.notices,
        );
        let default = read(
            cx.store.default_inventor(),
            "the default inventor",
            &mut cx.notices,
        );
        let reads = read(
            cx.store.character_reads(),
            "the characters",
            &mut cx.notices,
        );
        let stored_names: BTreeMap<u64, String> = reads
            .into_iter()
            .map(|(id, read)| (id, read.name))
            .collect();
        let logged_in: Vec<(u64, String)> = cx
            .session
            .characters()
            .iter()
            .map(|character| (character.id, character.name.clone()))
            .collect();
        let mut ids: BTreeSet<u64> = logged_in.iter().map(|(id, _)| *id).collect();
        ids.extend(stored_names.keys().copied());
        let mut character_skills = BTreeMap::new();
        for id in ids {
            match cx.store.character_skills(id) {
                Ok(skills) => {
                    character_skills.insert(id, skills);
                }
                Err(error) => push_error(
                    &mut cx.notices,
                    format!("Could not read the characters' invention skills: {error}"),
                ),
            }
        }
        let inventors = InventorData {
            default,
            logged_in,
            stored_names,
            character_skills,
            typed,
        };
        Self {
            recipes: Arc::clone(&game.recipes),
            facilities,
            facility_costs,
            routes,
            legs,
            held: cx.market.held(),
            adjusted: cx.industry.adjusted_prices(),
            rule,
            inventors,
        }
    }

    /// The saved facilities that allow `activity`.
    pub(crate) fn options(&self, cx: &mut Shared, activity: Activity) -> Vec<FacilityOption> {
        let Some(sde) = cx.sde.as_ref() else {
            return Vec::new();
        };
        self.facilities
            .iter()
            .filter(|row| sde.check_facility(&row.facility, activity).is_ok())
            .map(|row| {
                let structure = row.facility.structure.map_or_else(
                    || "NPC station".to_owned(),
                    |id| type_name(id, Some(sde), &mut cx.notices),
                );
                FacilityOption {
                    id: row.id,
                    name: row.name.clone(),
                    detail: format!("{structure}, {}", security_text(row.facility.security)),
                }
            })
            .collect()
    }

    /// What the Freight chip lists for a plan, with the charges of its buy list when there is one.
    pub(crate) fn freight_choice(
        &self,
        record: &PlanRecord,
        bought: Option<&Bought>,
        cx: &mut Shared,
    ) -> FreightChoice {
        let routes = self
            .routes
            .iter()
            .map(|route| {
                let label = route_label(route, " to ", |end| {
                    noted_end_name(end, cx.sde.as_ref(), &mut cx.notices)
                });
                (route.id, label)
            })
            .collect();
        let services = bought.map_or_else(Vec::new, |bought| {
            bought
                .offers
                .iter()
                .map(|offer| ServiceOption {
                    id: offer.id,
                    name: offer.name.clone(),
                    charge: match &offer.outcome {
                        Ok(quote) => Ok(quote.total),
                        Err(reason) => Err(reason.clone()),
                    },
                    contracts: offer.outcome.as_ref().map_or_else(
                        |_| Vec::new(),
                        |quote| {
                            (1..)
                                .zip(&quote.contracts)
                                .map(|(number, contract)| contract_line(number, contract))
                                .collect()
                        },
                    ),
                })
                .collect()
        });
        FreightChoice {
            routes,
            route: record.route,
            services,
            service: record.service,
            charged: bought.and_then(|bought| bought.chosen),
            top_up: record.packing == Packing::TopUp,
        }
    }
}

fn route_legs(route: &RouteRow, services: Vec<ServiceRow>, star: Option<&StarMap>) -> Vec<Leg> {
    services
        .into_iter()
        .map(|service| {
            let jumps = service_jumps(&service, route, star);
            Leg {
                id: service.id,
                name: service.name,
                card: service.card,
                jumps,
            }
        })
        .collect()
}

/// The jumps a service charges for. Between two systems: its own count when set, else the map's
/// jumps, and `Ok(None)` when there is no map or no route. A route with a region end has only the
/// service's own count.
fn service_jumps(
    service: &ServiceRow,
    route: &RouteRow,
    star: Option<&StarMap>,
) -> Result<Option<u32>, String> {
    let (RouteEnd::System(from), RouteEnd::System(to)) = (route.from, route.to) else {
        return region_jumps(service).map(Some);
    };
    match (service.jumps_override, star) {
        (Some(jumps), _) => Ok(Some(jumps)),
        (None, Some(star)) => star
            .jumps(from, to, service.route_kind)
            .map_err(|error| error.to_string()),
        (None, None) => Ok(None),
    }
}

fn security_text(security: Security) -> &'static str {
    match security {
        Security::High => "high sec",
        Security::Low => "low sec",
        Security::Null => "null sec",
    }
}

/// A route end's name in the game data, or `system <id>` or `region <id>` when the data has none.
/// A lookup that fails is reported to `notices` and also reads that way.
fn noted_end_name(end: RouteEnd, sde: Option<&Sde>, notices: &mut Vec<Notice>) -> String {
    let Some(sde) = sde else {
        return unnamed_end(end);
    };
    match end_name(sde, end) {
        Ok(Some(name)) => name,
        Ok(None) => unnamed_end(end),
        Err(error) => {
            let name = unnamed_end(end);
            push_error(notices, format!("Could not read {name}: {error}"));
            name
        }
    }
}
