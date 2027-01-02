//! A saved plan as the Build page works on it, the plan it works out to, and the live reservations of
//! every plan. Nothing here draws or keeps anything between frames.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::sync::{Mutex, PoisonError};

use mop_core::industry::{Activity, Modifier, RecipeBook, TypeId};
use mop_core::invention::{Decryptor, invented_copy};
use mop_core::paste::{Pasted, parse_stock};
use mop_core::plan::{self, Plan, PlanError, PlanInput, PlanProduct, PlanProducts};
use mop_core::reserve::{self, ReservingPlan, RunningJob};
use mop_core::stock::resolve;
use mop_esi::character_data::CharacterData;
use mop_sde::{Facility, Sde, Security};
use mop_store::reservations::PlanStock;
use mop_store::{FacilityRow, InventionChoice, PlanInventor, PlanRecord, Store};

use super::prices::Manual;
use super::sources::Sources;
use super::tree::Uses;
use crate::Shared;
use crate::claims::{linked_jobs, made_by_plan, running_jobs};
use crate::session::Session;
use crate::status::{Level, Notice};

const NO_PRODUCT: &str = "pick a product first";
pub(crate) const NO_REACTIONS: &str = "Pick a reactions facility first";

/// A saved plan with everything saved beside it.
#[derive(Debug, Clone)]
pub(crate) struct Loaded {
    pub(crate) id: i64,
    pub(crate) record: PlanRecord,
    pub(crate) products: Vec<PlanProduct>,
    pub(crate) stock: PlanStock,
    /// The invention choices that differ from the default, by T2 part.
    pub(crate) invention: BTreeMap<TypeId, InventionChoice>,
    /// The per-item inventor rows of the plan; an absent part follows the app default.
    pub(crate) plan_inventors: BTreeMap<TypeId, PlanInventor>,
    /// The ME of the invented copy of each part whose choice names a decryptor.
    pub(crate) copy_mes: BTreeMap<TypeId, u8>,
    /// The prices typed for this plan.
    pub(crate) typed: BTreeMap<TypeId, Manual>,
    /// The units of each product that the plan's linked jobs make or have made.
    pub(crate) made: BTreeMap<TypeId, u64>,
    /// The parts the player switched between building and buying.
    pub(crate) by_you: BTreeSet<TypeId>,
}

/// Reads a saved plan. `None` when it is gone or cannot be read, which is reported.
pub(crate) fn load(id: i64, recipes: &RecipeBook, cx: &mut Shared) -> Option<Loaded> {
    match read_plan(id, cx) {
        Ok(Some(mut loaded)) => {
            loaded.made = cx.claims.made(id);
            // A type the game data no longer has a recipe for cannot be credited.
            loaded
                .made
                .retain(|type_id, _| recipes.get(*type_id).is_some());
            Some(loaded)
        }
        Ok(None) => None,
        Err(error) => {
            report(cx, format!("Could not open the plan: {error}"));
            None
        }
    }
}

fn read_plan(id: i64, cx: &mut Shared) -> mop_store::Result<Option<Loaded>> {
    let Some(record) = cx.store.plan(id)? else {
        return Ok(None);
    };
    let products = cx.store.plan_products(id)?;
    let stock = cx.store.plan_stock(id)?;
    let invention = cx.store.plan_invention(id)?;
    let plan_inventors = cx.store.plan_inventors(id)?;
    let typed = cx
        .store
        .manual_prices(id)?
        .into_iter()
        .map(|price| {
            let typed = Manual {
                per_unit: price.per_unit,
                set_at: price.set_at,
            };
            (price.type_id, typed)
        })
        .collect();
    let copy_mes = cx
        .sde
        .as_ref()
        .map_or_else(BTreeMap::new, |sde| copy_mes(&invention, sde));
    Ok(Some(Loaded {
        id,
        record,
        products,
        stock,
        invention,
        plan_inventors,
        copy_mes,
        typed,
        made: BTreeMap::new(),
        by_you: switched(&cx.store, id)?,
    }))
}

/// The name the parts a player switched are saved under.
fn switched_key(plan: i64) -> String {
    format!("plan.{plan}.switched_parts")
}

/// The parts of a plan the player switched between building and buying.
pub(crate) fn switched(store: &Store, plan: i64) -> mop_store::Result<BTreeSet<TypeId>> {
    let saved = store.setting(&switched_key(plan))?.unwrap_or_default();
    Ok(saved.split(',').filter_map(|id| id.parse().ok()).collect())
}

/// Saves the parts a player switched; none drops the saved ones.
pub(crate) fn save_switched(
    store: &mut Store,
    plan: i64,
    parts: &BTreeSet<TypeId>,
) -> mop_store::Result<()> {
    if parts.is_empty() {
        return store.clear_setting(&switched_key(plan));
    }
    let text: Vec<String> = parts.iter().map(ToString::to_string).collect();
    store.set_setting(&switched_key(plan), &text.join(","))
}

/// The plan `loaded` works out to. The error text says what the player has to do.
pub(crate) fn plan_loaded(loaded: &Loaded, sources: &Sources, cx: &Shared) -> Result<Plan, String> {
    plan_and_uses(loaded, sources, cx).map(|(plan, _)| plan)
}

/// As [`plan_loaded`], with the units of each material every built part takes.
pub(crate) fn plan_and_uses(
    loaded: &Loaded,
    sources: &Sources,
    cx: &Shared,
) -> Result<(Plan, Uses), String> {
    let record = &loaded.record;
    let sde = cx.sde.as_ref().ok_or("the game data is not loaded yet")?;
    if loaded
        .products
        .first()
        .is_none_or(|product| product.type_id == 0)
    {
        return Err(NO_PRODUCT.to_owned());
    }
    let counted = counted_stock(record, &loaded.stock, cx, sde)?;
    let mut input = plan_input(
        record,
        sde,
        &sources.recipes,
        &sources.facilities,
        &loaded.products,
        counted,
        &loaded.copy_mes,
    )?;
    input.made = loaded.made.clone();
    let worked = plan::plan_products(&input, &sources.recipes)
        .map_err(|error| explain(&error, record, &sources.recipes))?;
    let mut uses = Uses::new();
    for step in &worked.steps {
        let Some((recipe, modifier)) = sources
            .recipes
            .get(step.type_id)
            .zip(input.modifiers.get(&step.type_id))
        else {
            continue;
        };
        let materials = plan::step_materials(step, recipe, *modifier)
            .map_err(|error| explain(&error, record, &sources.recipes))?;
        uses.insert(step.type_id, materials);
    }
    Ok((worked, uses))
}

/// Brings the live claims and running jobs up to date with the login, the stock, the reserving
/// plans and the job assignments. A no-op while the key is unchanged and the claims are not stale.
///
/// Pages that read the shared claims must call this first. Without the game data nothing can be
/// counted yet: the claims are left alone and the next call tries again.
pub(crate) fn refresh_claims(cx: &mut Shared) {
    let key = claims_key(&cx.session);
    if !cx.claims.needs_refresh(&key) {
        return;
    }
    let Some(sde) = cx.sde.as_ref() else {
        return;
    };
    let recipes = match sde.recipe_book() {
        Ok(recipes) => recipes,
        Err(error) => return claims_failed(&mut cx.notices, error),
    };
    let assets = resolve(&cx.session.stock_characters()).assets;
    let characters: Vec<&CharacterData> = cx
        .session
        .characters()
        .iter()
        .filter_map(|character| cx.session.character_data(character.id))
        .collect();
    let (running, messages) = running_jobs(&characters, &assets, &recipes);
    for message in messages {
        push_error(&mut cx.notices, message);
    }
    let assignments = match cx.store.job_assignments() {
        Ok(assignments) => assignments,
        Err(error) => return claims_failed(&mut cx.notices, error),
    };
    let facilities = match cx.store.facilities() {
        Ok(facilities) => facilities,
        Err(error) => return claims_failed(&mut cx.notices, error),
    };
    let ids = match cx.store.reserving_plans() {
        Ok(ids) => ids,
        Err(error) => return claims_failed(&mut cx.notices, error),
    };
    let linked = linked_jobs(&characters, &assignments, &recipes);
    let made = match made_by_plan(&mut cx.store, &linked) {
        Ok(made) => made,
        Err(error) => return claims_failed(&mut cx.notices, error),
    };
    let mut plans = Vec::new();
    let mut products = Vec::new();
    for id in ids {
        match reserving_plan(
            &mut cx.store,
            id,
            sde,
            &recipes,
            &facilities,
            &running,
            &assignments,
        ) {
            Ok((mut plan, held)) => {
                plan.made = made.get(&id).cloned().unwrap_or_default();
                plans.push(plan);
                products.push(held);
            }
            Err(text) => return claims_failed(&mut cx.notices, text),
        }
    }
    let outcome = reserve::claims_many(&plans, &products, &assets, &recipes);
    cx.claims.set_made(made);
    cx.claims
        .set(key, running, assignments, outcome, &mut cx.notices);
}

/// The claims' key: one row per character id in the stock or the login, ascending. A character's
/// row is its id, how many times its data has been replaced, its asset count and its job count, so
/// any new data changes the key.
fn claims_key(session: &Session) -> Vec<[u64; 4]> {
    let stock = session.stock_characters();
    let mut rows: BTreeMap<i64, [u64; 4]> = BTreeMap::new();
    for owned in &stock {
        let assets = u64::try_from(owned.assets.len()).unwrap_or(u64::MAX);
        rows.insert(owned.character_id, [0, 0, assets, 0]);
    }
    for character in session.characters() {
        if let Ok(id) = i64::try_from(character.id) {
            rows.entry(id).or_insert([0; 4]);
        }
    }
    rows.into_iter()
        .filter_map(|(id, [_, _, assets, _])| {
            let id = u64::try_from(id).ok()?;
            let jobs = session
                .character_data(id)
                .and_then(|data| data.jobs.as_ref())
                .map_or(0, |jobs| u64::try_from(jobs.data.len()).unwrap_or(u64::MAX));
            Some([id, session.revision(id), assets, jobs])
        })
        .collect()
}

/// One reserving plan as the claims need it: its saved record's input, with no stock of its own,
/// its saved scope, and the units of running jobs assigned to it; and its products, which the
/// claims work out instead of the input's single product.
fn reserving_plan(
    store: &mut Store,
    id: i64,
    sde: &Sde,
    recipes: &RecipeBook,
    facilities: &[FacilityRow],
    running: &[RunningJob],
    assignments: &BTreeMap<i64, i64>,
) -> Result<(ReservingPlan, Vec<PlanProduct>), String> {
    let record = store
        .plan(id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("plan {id} is no longer saved"))?;
    let products = store.plan_products(id).map_err(|error| error.to_string())?;
    let scope = match store.plan_stock(id).map_err(|error| error.to_string())? {
        PlanStock::Characters(scope) => scope,
        PlanStock::Pasted => {
            return Err(format!("plan {id} does not take its stock from characters"));
        }
    };
    let built = plan_input(
        &record,
        sde,
        recipes,
        facilities,
        &products,
        BTreeMap::new(),
        &BTreeMap::new(),
    )?;
    let first = products.first().copied().unwrap_or(PlanProduct {
        type_id: record.product,
        quantity: record.quantity,
    });
    let input = PlanInput {
        product: first.type_id,
        quantity: first.quantity,
        build: built.build,
        modifiers: built.modifiers,
        stock: built.stock,
    };
    let assigned =
        reserve::assigned_to(id, running, assignments).map_err(|error| error.to_string())?;
    Ok((
        ReservingPlan {
            plan_id: id,
            input,
            scope,
            assigned,
            made: BTreeMap::new(),
        },
        products,
    ))
}

/// The notice for claims that could not be worked out. Nothing is stored, so the next call tries
/// again; the notice is shown once.
fn claims_failed(notices: &mut Vec<Notice>, text: impl Display) {
    push_error(
        notices,
        format!("Could not work out plan reservations: {text}"),
    );
}

/// Adds an error notice for something the page could not do.
pub fn report(cx: &mut Shared, text: impl Display) {
    push_error(&mut cx.notices, text.to_string());
}

/// Adds an error notice unless one with the same text is already showing, so a failure that comes
/// back every frame is shown once.
pub fn push_error(notices: &mut Vec<Notice>, text: String) {
    if !notices
        .iter()
        .any(|notice| notice.level == Level::Error && notice.text == text)
    {
        notices.push(Notice::error(text));
    }
}

/// Whether this is the first failed lookup of `id` in this run. Names are looked up every frame,
/// so a lookup that keeps failing would otherwise come back as soon as it is dismissed.
fn first_failure(id: TypeId) -> bool {
    static FAILED: Mutex<BTreeSet<TypeId>> = Mutex::new(BTreeSet::new());
    FAILED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id)
}

/// The name of a type in the game data, or `type <id>` when the data has no such type. A lookup
/// that fails is reported to `notices` once a run and also reads as `type <id>`.
pub fn type_name(id: TypeId, sde: Option<&Sde>, notices: &mut Vec<Notice>) -> String {
    let Some(sde) = sde else {
        return format!("type {id}");
    };
    match sde.item(id) {
        Ok(Some(item)) => item.name,
        Ok(None) => format!("type {id}"),
        Err(error) => {
            if first_failure(id) {
                push_error(notices, format!("Could not read type {id}: {error}"));
            }
            format!("type {id}")
        }
    }
}

/// Reads pasted text against the game data. Without game data nothing resolves. A failed lookup
/// leaves its line unread, and the first such error is returned with the text.
pub(crate) fn read_paste(text: &str, sde: Option<&Sde>) -> (Pasted, Option<String>) {
    let failure = RefCell::new(None);
    let pasted = parse_stock(text, &|name| {
        let sde = sde?;
        match sde.find_exact(name) {
            Ok(id) => id,
            Err(error) => {
                let mut slot = failure.borrow_mut();
                if slot.is_none() {
                    *slot = Some(error.to_string());
                }
                None
            }
        }
    });
    (pasted, failure.into_inner())
}

/// The plan for `record`, worked out from the game data and the given saved facilities, with the
/// default ME for every invented part. The error text is shown after `Could not work out the plan:`.
///
/// `facilities` is `Store::facilities()`, read by the caller: that read takes `&mut Store`, which
/// a `&Shared` cannot give. The recipe book is read here, so this reads it once per call.
pub(crate) fn plan_for(
    record: &PlanRecord,
    stock: &PlanStock,
    cx: &Shared,
    facilities: &[FacilityRow],
) -> Result<Plan, String> {
    plan_with(record, stock, cx, facilities, &BTreeMap::new())
}

/// The plan for `record`, worked out with the ME of the invented copy of each part in `copy_mes`.
pub(crate) fn plan_with(
    record: &PlanRecord,
    stock: &PlanStock,
    cx: &Shared,
    facilities: &[FacilityRow],
    copy_mes: &BTreeMap<TypeId, u8>,
) -> Result<Plan, String> {
    let products = [PlanProduct {
        type_id: record.product,
        quantity: record.quantity,
    }];
    plan_with_products(record, &products, stock, cx, facilities, copy_mes)
}

/// The plan for `record` holding all of `products`, sharing the stock between them, worked out
/// with the ME of the invented copy of each part in `copy_mes`. The error text is shown after
/// `Could not work out the plan:`.
pub(crate) fn plan_with_products(
    record: &PlanRecord,
    products: &[PlanProduct],
    stock: &PlanStock,
    cx: &Shared,
    facilities: &[FacilityRow],
    copy_mes: &BTreeMap<TypeId, u8>,
) -> Result<Plan, String> {
    if products.first().is_none_or(|product| product.type_id == 0) {
        return Err(NO_PRODUCT.to_owned());
    }
    let sde = cx.sde.as_ref().ok_or("the game data is not loaded yet")?;
    let recipes = sde.recipe_book().map_err(|error| error.to_string())?;
    let counted = counted_stock(record, stock, cx, sde)?;
    let mut input = plan_input(
        record, sde, &recipes, facilities, products, counted, copy_mes,
    )?;
    input.made = cx.claims.made(record.id);
    plan::plan_products(&input, &recipes).map_err(|error| explain(&error, record, &recipes))
}

/// The plan error for a stock that cannot be counted.
const STOCK_TOO_LARGE: &str = "the stock is too large to count";

/// The stock the plan counts. From characters: the in-scope units left after the plans served
/// before it claimed theirs; from a paste: the pasted units. Either way the units of the running
/// jobs assigned to the plan are added, since the plan serves those jobs' output itself.
fn counted_stock(
    record: &PlanRecord,
    stock: &PlanStock,
    cx: &Shared,
    sde: &Sde,
) -> Result<BTreeMap<TypeId, u64>, String> {
    let mut counted = match stock {
        PlanStock::Pasted => {
            let (pasted, failure) = read_paste(&record.pasted_stock, Some(sde));
            if let Some(error) = failure {
                return Err(format!("the pasted stock could not be read: {error}"));
            }
            pasted.stock
        }
        PlanStock::Characters(scope) => {
            let assets = resolve(&cx.session.stock_characters()).assets;
            reserve::available(scope, &assets, &cx.claims.claims, Some(record.id))
                .map_err(|_error| STOCK_TOO_LARGE.to_owned())?
        }
    };
    let assigned = reserve::assigned_to(record.id, &cx.claims.running, &cx.claims.assignments)
        .map_err(|_error| STOCK_TOO_LARGE.to_owned())?;
    for (type_id, units) in assigned {
        let total = counted.entry(type_id).or_insert(0);
        *total = total
            .checked_add(units)
            .ok_or_else(|| STOCK_TOO_LARGE.to_owned())?;
    }
    Ok(counted)
}

/// The plan engine's input: the record's product list, quantity and built types, a modifier for
/// each built type, and the stock it counts.
pub(crate) fn plan_input(
    record: &PlanRecord,
    sde: &Sde,
    recipes: &RecipeBook,
    facilities: &[FacilityRow],
    products: &[PlanProduct],
    stock: BTreeMap<TypeId, u64>,
    copy_mes: &BTreeMap<TypeId, u8>,
) -> Result<PlanProducts, String> {
    let manufacturing = saved_facility(record.manufacturing, facilities)?.unwrap_or(NPC_STATION);
    let reactions = saved_facility(record.reactions, facilities)?;
    sde.check_facility(&manufacturing, Activity::Manufacturing)
        .map_err(|error| error.to_string())?;
    if let Some(facility) = &reactions {
        sde.check_facility(facility, Activity::Reaction)
            .map_err(|error| error.to_string())?;
    }
    let modifiers = modifiers(
        record,
        sde,
        recipes,
        &manufacturing,
        reactions.as_ref(),
        products,
        copy_mes,
    )?;
    Ok(PlanProducts {
        products: products.to_vec(),
        build: record.build.clone(),
        modifiers,
        stock,
        made: BTreeMap::new(),
    })
}

/// The NPC station in high sec, used when no Manufacturing facility is picked.
const NPC_STATION: Facility = Facility {
    structure: None,
    security: Security::High,
    rigs: Vec::new(),
};

/// The facility with `id`, `None` when none is picked.
fn saved_facility(id: Option<i64>, facilities: &[FacilityRow]) -> Result<Option<Facility>, String> {
    let Some(id) = id else {
        return Ok(None);
    };
    facilities
        .iter()
        .find(|row| row.id == id)
        .map(|row| Some(row.facility.clone()))
        .ok_or_else(|| "the facility is no longer saved".to_owned())
}

/// The ME a built type is made at: the record's value, else the invented copy's ME, else 2 for an
/// invented blueprint, else 0. `me_of` keeps the default copy: no stored decryptor.
pub fn me_of(record: &PlanRecord, id: TypeId, made_by_invention: bool) -> u8 {
    me_with(record, id, made_by_invention, &BTreeMap::new())
}

/// The ME a built type is made at: the record's value, else the invented copy's ME from
/// `copy_mes`, else 2 for an invented blueprint, else 0.
pub fn me_with(
    record: &PlanRecord,
    id: TypeId,
    made_by_invention: bool,
    copy_mes: &BTreeMap<TypeId, u8>,
) -> u8 {
    if let Some(me) = record.me.get(&id) {
        return *me;
    }
    if let Some(me) = copy_mes.get(&id) {
        return *me;
    }
    if made_by_invention { 2 } else { 0 }
}

/// The ME of the invented copy of a part under `choice`: `None` unless the part is invented with a
/// decryptor and the copy works out.
pub fn copy_me(
    choice: InventionChoice,
    decryptor: Option<&Decryptor>,
    base_runs: u32,
) -> Option<u8> {
    if !choice.invent {
        return None;
    }
    let decryptor = decryptor?;
    invented_copy(base_runs, Some(decryptor))
        .ok()
        .map(|copy| copy.me)
}

/// The ME of the invented copy of each chosen part that names a decryptor, from the game data. A
/// lookup that fails or finds nothing gives no entry, so the default ME applies.
pub fn copy_mes(choices: &BTreeMap<TypeId, InventionChoice>, sde: &Sde) -> BTreeMap<TypeId, u8> {
    let mut copy_mes = BTreeMap::new();
    for (&part, &choice) in choices {
        if !choice.invent {
            continue;
        }
        let Some(decryptor_id) = choice.decryptor else {
            continue;
        };
        let Ok(Some(decryptor)) = sde.decryptor(decryptor_id) else {
            continue;
        };
        let Ok(Some((_activity, product))) = sde.invention_for(part) else {
            continue;
        };
        if let Some(me) = copy_me(choice, Some(&decryptor), product.quantity) {
            copy_mes.insert(part, me);
        }
    }
    copy_mes
}

/// The modifier of every built type that has a recipe: each built type and each product. A
/// reaction gets none while no reactions facility is picked; the plan then reports that.
fn modifiers(
    record: &PlanRecord,
    sde: &Sde,
    recipes: &RecipeBook,
    manufacturing: &Facility,
    reactions: Option<&Facility>,
    products: &[PlanProduct],
    copy_mes: &BTreeMap<TypeId, u8>,
) -> Result<BTreeMap<TypeId, Modifier>, String> {
    let mut modifiers = BTreeMap::new();
    let built = record
        .build
        .iter()
        .copied()
        .chain(products.iter().map(|product| product.type_id));
    for built in built {
        let Some(recipe) = recipes.get(built) else {
            continue;
        };
        let (facility, me) = match recipe.activity {
            Activity::Manufacturing => (
                manufacturing,
                me_with(record, built, recipe.made_by_invention, copy_mes),
            ),
            Activity::Reaction => match reactions {
                Some(facility) => (facility, 0),
                None => continue,
            },
        };
        let modifier = sde
            .modifier(facility, recipe.activity, built, me)
            .map_err(|error| error.to_string())?;
        modifiers.insert(built, modifier);
    }
    Ok(modifiers)
}

/// The plan engine's error as the page shows it. A reaction with no reactions facility gets the
/// plain instruction instead of the engine's wording.
fn explain(error: &PlanError, record: &PlanRecord, recipes: &RecipeBook) -> String {
    if let PlanError::NoModifier(built) = error
        && record.reactions.is_none()
        && recipes
            .get(*built)
            .is_some_and(|recipe| recipe.activity == Activity::Reaction)
    {
        return NO_REACTIONS.to_owned();
    }
    error.to_string()
}

/// A whole number of 1 or more, or `None`.
pub(crate) fn parse_quantity(text: &str) -> Option<u64> {
    text.trim()
        .parse::<u64>()
        .ok()
        .filter(|quantity| *quantity >= 1)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use mop_core::freight::Packing;
    use mop_core::stock::{Asset, CharacterAssets, Places, StockScope};
    use mop_esi::character_data::{CharacterData, Fetched, OwnedAssets};
    use mop_esi::characters::{Character, Login};
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::Density;
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::NoEve;
    use crate::theme::Style;
    use crate::worker::Worker;

    /// Hobgoblin II, the T2 part the acceptance numbers are for.
    const HOBGOBLIN_II: TypeId = 2456;
    const RIFTER: TypeId = 587;
    const TRITANIUM: TypeId = 34;
    /// R.A.M.- Robotics, the second product of the shared-Tritanium plans.
    const ROBOTICS: TypeId = 11_481;
    const NOW: i64 = 1_000_000;
    const MAIN: i64 = 2_112_000_001;
    const JITA_4_4: i64 = 60_003_760;

    const ATTAINMENT: Decryptor = Decryptor {
        type_id: 34202,
        chance_hundredths: 180,
        me: -1,
        te: 4,
        runs: 4,
    };

    fn invented(decryptor: Option<TypeId>) -> InventionChoice {
        InventionChoice {
            invent: true,
            decryptor,
        }
    }

    fn not_invented(decryptor: Option<TypeId>) -> InventionChoice {
        InventionChoice {
            invent: false,
            decryptor,
        }
    }

    /// A plan whose product is Hobgoblin II, with only the typed ME values given.
    fn record(me: BTreeMap<TypeId, u8>) -> PlanRecord {
        PlanRecord {
            id: 1,
            name: "Test plan".to_owned(),
            product: HOBGOBLIN_II,
            quantity: 1,
            build: BTreeSet::new(),
            me,
            manufacturing: None,
            reactions: None,
            price_rule: Default::default(),
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: 0,
            updated_at: 0,
        }
    }

    /// The build 3607705 fixture imported into `dir`, so the decryptors and invention activities
    /// are the game's.
    fn fixture_sde(dir: &TempDir) -> Sde {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        import(&source, &db).expect("the fixture imports");
        Sde::open(&db).expect("the fixture opens")
    }

    #[test]
    fn copy_me_needs_an_invented_part_and_a_decryptor() {
        assert_eq!(
            copy_me(invented(Some(34202)), Some(&ATTAINMENT), 10),
            Some(1)
        );
        assert_eq!(copy_me(invented(None), None, 10), None);
        assert_eq!(
            copy_me(not_invented(Some(34202)), Some(&ATTAINMENT), 10),
            None
        );
        // A copy that does not work out has no ME either.
        assert_eq!(copy_me(invented(Some(34202)), Some(&ATTAINMENT), 0), None);
    }

    #[test]
    fn the_typed_me_comes_first_then_the_copy_then_the_default() {
        let typed = record(BTreeMap::from([(HOBGOBLIN_II, 5)]));
        let copy = BTreeMap::from([(HOBGOBLIN_II, 1)]);
        assert_eq!(me_with(&typed, HOBGOBLIN_II, true, &copy), 5);

        let untyped = record(BTreeMap::new());
        assert_eq!(me_with(&untyped, HOBGOBLIN_II, true, &copy), 1);
        assert_eq!(me_with(&untyped, HOBGOBLIN_II, true, &BTreeMap::new()), 2);
        // A part not made by invention has no invented copy.
        assert_eq!(me_with(&untyped, 2454, false, &BTreeMap::new()), 0);
    }

    #[test]
    fn me_of_is_me_with_no_copy_me() {
        let typed = record(BTreeMap::from([(HOBGOBLIN_II, 5)]));
        assert_eq!(
            me_of(&typed, HOBGOBLIN_II, true),
            me_with(&typed, HOBGOBLIN_II, true, &BTreeMap::new())
        );
        assert_eq!(me_of(&typed, HOBGOBLIN_II, true), 5);

        let untyped = record(BTreeMap::new());
        assert_eq!(me_of(&untyped, HOBGOBLIN_II, true), 2);
        assert_eq!(me_of(&untyped, 2454, false), 0);
    }

    #[test]
    fn copy_mes_reads_the_decryptor_and_the_parts_copy() {
        let dir = TempDir::new().expect("a temp folder");
        let sde = fixture_sde(&dir);

        let chosen = BTreeMap::from([
            (HOBGOBLIN_II, invented(Some(34202))),
            // A part whose blueprint no invention makes has no copy ME.
            (2454, invented(Some(34202))),
        ]);
        assert_eq!(copy_mes(&chosen, &sde), BTreeMap::from([(HOBGOBLIN_II, 1)]));

        let no_decryptor = BTreeMap::from([(HOBGOBLIN_II, invented(None))]);
        assert_eq!(copy_mes(&no_decryptor, &sde), BTreeMap::new());

        let not_invented = BTreeMap::from([(HOBGOBLIN_II, not_invented(Some(34202)))]);
        assert_eq!(copy_mes(&not_invented, &sde), BTreeMap::new());

        // A decryptor type the game data does not have gives no entry.
        let unknown_decryptor = BTreeMap::from([(HOBGOBLIN_II, invented(Some(999_999)))]);
        assert_eq!(copy_mes(&unknown_decryptor, &sde), BTreeMap::new());

        assert_eq!(copy_mes(&BTreeMap::new(), &sde), BTreeMap::new());
    }

    /// The network, never reached: these tests install the game data themselves.
    struct NoFetch;

    impl Fetch for NoFetch {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    /// A market that never answers: no price is read in these tests.
    struct NoHttp;

    impl BytesHttp for NoHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    /// The fixture game data and an empty user store in `dir`, with everything `Shared` holds
    /// around them. The clock is fixed at [`NOW`].
    pub(crate) fn shared(dir: &TempDir) -> Shared {
        let store = Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: Some(fixture_sde(dir)),
            store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            // The net worth copy job that would ask for PLEX never runs in these tests, so the
            // client is never used.
            plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    /// Main, with one hangar entry of `units` of `type_id` at Jita: the only stock any plan
    /// counts.
    pub(crate) fn give_stock(cx: &mut Shared, type_id: TypeId, units: u64) {
        let character = Character {
            id: u64::try_from(MAIN).expect("an id that fits"),
            name: "Main".to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        };
        let assets = CharacterAssets {
            character_id: MAIN,
            updated: Some(NOW),
            assets: vec![Asset {
                item_id: 1,
                type_id,
                location_id: JITA_4_4,
                flag: Some("Hangar".to_owned()),
                quantity: units,
                singleton: false,
            }],
        };
        let data = CharacterData {
            character_id: u64::try_from(MAIN).expect("an id that fits"),
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets,
                    names: BTreeMap::new(),
                },
                fetched_at: NOW,
                last_modified: None,
                expires: None,
            }),
            orders: None,
            jobs: None,
            wallet: None,
            contracts: None,
        };
        cx.session.put_character(character);
        cx.session.replace(data);
    }

    /// A saved plan of `quantity` of `product` at the NPC station, taking Main's stock everywhere
    /// and reserving. Its id.
    fn reserving(cx: &mut Shared, name: &str, product: TypeId, quantity: u64) -> i64 {
        let record = PlanRecord {
            id: 0,
            name: name.to_owned(),
            product,
            quantity,
            build: BTreeSet::new(),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: Default::default(),
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: NOW,
            updated_at: NOW,
        };
        let id = cx
            .store
            .create_plan(&record, NOW)
            .expect("the plan is saved");
        let scope = StockScope {
            characters: [MAIN].into(),
            places: Places::All,
        };
        cx.store
            .set_plan_stock(id, &PlanStock::Characters(scope))
            .expect("the stock is saved");
        cx.store
            .set_reserve(id, true)
            .expect("the reserve is saved");
        id
    }

    #[test]
    fn the_claims_read_each_reserving_plans_products() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        give_stock(&mut cx, TRITANIUM, 500_000);
        let robotics = reserving(&mut cx, "Robotics", ROBOTICS, 10);
        let rifter = reserving(&mut cx, "Rifter plan", RIFTER, 20);
        assert_eq!(
            cx.store.reserving_plans().expect("the reserving plans"),
            vec![robotics, rifter]
        );

        refresh_claims(&mut cx);
        assert!(cx.notices.is_empty(), "{:?}", cx.notices);
        // R.A.M.- Robotics × 10 needs one run: 556 Tritanium, taken first.
        let first = cx
            .claims
            .claims
            .by_plan
            .get(&robotics)
            .expect("the first claim");
        assert_eq!(first.from_assets.get(&TRITANIUM), Some(&556));
        // The Rifter × 20 needs 640,000 Tritanium: what is left of the 500,000 is taken and the
        // rest is bought.
        let second = cx
            .claims
            .claims
            .by_plan
            .get(&rifter)
            .expect("the second claim");
        let line = second
            .plan
            .buy
            .iter()
            .find(|line| line.type_id == TRITANIUM)
            .expect("the Tritanium line");
        assert_eq!(
            (line.needed, line.from_stock, line.to_buy),
            (640_000, 499_444, 140_556)
        );
        assert_eq!(second.from_assets.get(&TRITANIUM), Some(&499_444));
    }
}
