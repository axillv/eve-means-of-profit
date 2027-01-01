//! What the Assets page reads once: the character stock, the game data, the held market file,
//! the price rules and the player's hubs. The page draws and sorts only what [`read`] built.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use mop_core::industry::TypeId;
use mop_core::stock::{CharacterAssets, ItemId, LocationId, resolve};
use mop_esi::places::{self, FIRST_STRUCTURE_ID, StructureNames};
use mop_market::book::PriceRule;
use mop_market::fuzzwork::Side;
use mop_sde::{Sde, SdeError};
use mop_store::settings::{RuleTarget, RuleValue};

use crate::Shared;
use crate::build::prices::Held;
use crate::net_worth::data::pricer::TypeGroups;
use crate::session::{Source, game_name};

use super::model::{Facts, Geo, Owner, PlaceFacts, TypeFacts};
use super::worth::Worth;

/// The category of blueprints: their stacks are not valued.
const CATEGORY_BLUEPRINT: u32 = 9;
/// The id ranges of the stations and the solar systems in the game data.
const FIRST_STATION: LocationId = 60_000_000;
const LAST_STATION: LocationId = 63_999_999;
const FIRST_SYSTEM: LocationId = 30_000_000;
const LAST_SYSTEM: LocationId = 32_999_999;

/// The store values that change what [`read`] builds. They are read cheaply to notice a change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct StoreInputs {
    /// The app-wide `Value items at` price.
    pub(super) value_price: PriceRule,
    /// The price rules in force now.
    pub(super) rules: BTreeMap<RuleTarget, RuleValue>,
    /// The player's hubs by their destination station.
    pub(super) hubs: BTreeMap<LocationId, String>,
    /// The names the player typed for structures.
    pub(super) typed_names: BTreeMap<i64, String>,
    /// The saved short names of the stock characters.
    pub(super) short_names: BTreeMap<i64, Option<String>>,
}

/// Reads the store values that the facts depend on: the value price, the price rules, the hubs,
/// the typed structure names and the characters' short names.
pub(super) fn store_inputs(cx: &mut Shared) -> Result<StoreInputs, String> {
    let now = (cx.clock)();
    let value_price = cx
        .store
        .value_price()
        .map_err(|error| format!("Could not read the value price: {error}"))?;
    let rules = cx
        .store
        .price_rules_at(now)
        .map_err(|error| format!("Could not read the price rules: {error}"))?;
    let hubs = cx
        .store
        .hubs()
        .map_err(|error| format!("Could not read the hubs: {error}"))?
        .into_iter()
        .map(|hub| (hub.to_station, hub.name))
        .collect();
    let typed_names = cx
        .store
        .structure_names()
        .map_err(|error| format!("Could not read the structure names: {error}"))?;
    let mut short_names = BTreeMap::new();
    for character in cx.session.stock().iter() {
        let id = character.character_id;
        let value = cx
            .store
            .setting(&format!("character.short.{id}"))
            .map_err(|error| format!("Could not read the short names: {error}"))?;
        short_names.insert(id, value);
    }
    Ok(StoreInputs {
        value_price,
        rules,
        hubs,
        typed_names,
        short_names,
    })
}

/// Everything [`read`] needs besides the game data, copied so the read can run away from the
/// window's thread.
pub(super) struct Inputs {
    now: i64,
    stock: Arc<[CharacterAssets]>,
    held: Arc<Held>,
    store: StoreInputs,
    structures: StructureNames,
    /// The names the player gave containers and ships in EVE.
    names: HashMap<ItemId, String>,
    characters: Vec<Owner>,
}

/// Copies what the facts are built from, as it is now. `store` is what was last read from the
/// store.
pub(super) fn inputs(cx: &Shared, store: StoreInputs) -> Inputs {
    let stock = cx.session.stock();
    let mut names = HashMap::new();
    for character in stock.iter() {
        let Ok(id) = u64::try_from(character.character_id) else {
            continue;
        };
        if cx.session.source(id) != Some(Source::Login) {
            continue;
        }
        let Some(held) = cx
            .session
            .character_data(id)
            .and_then(|data| data.assets.as_ref())
        else {
            continue;
        };
        for (item_id, name) in &held.data.names {
            if name != "None" {
                names.insert(*item_id, name.clone());
            }
        }
    }

    let mut characters = Vec::with_capacity(stock.len());
    for character in stock.iter() {
        let id = u64::try_from(character.character_id).unwrap_or(u64::MAX);
        let name = match cx.session.source(id) {
            Some(Source::Login) => cx
                .session
                .characters()
                .iter()
                .find(|saved| saved.id == id)
                .map(|saved| saved.name.clone()),
            Some(Source::Jeve) => cx.session.jeve().and_then(|jeve| {
                jeve.characters
                    .iter()
                    .find(|held| held.character_id == character.character_id)
                    .map(|held| held.name.clone())
            }),
            None => None,
        }
        .unwrap_or_else(|| character.character_id.to_string());
        let short = match store.short_names.get(&character.character_id) {
            Some(Some(saved)) if !saved.is_empty() => saved.clone(),
            _ => name.clone(),
        };
        characters.push(Owner {
            id,
            name,
            short,
            updated: character.updated,
        });
    }
    Inputs {
        now: (cx.clock)(),
        stock,
        held: cx.market.held(),
        store,
        structures: cx.session.structures().clone(),
        names,
        characters,
    }
}

/// Opens the game data at `sde` on a connection of its own, then builds the facts.
pub(super) fn open_and_read(inputs: Inputs, sde: &Path) -> Result<Facts, String> {
    let sde = Sde::open(sde).map_err(|error| game_data_error(&error))?;
    read(inputs, &sde)
}

/// Builds the page's facts from the stock, the game data, the held market file, the price rules
/// and the player's hubs.
fn read(inputs: Inputs, sde: &Sde) -> Result<Facts, String> {
    let Inputs {
        now,
        stock,
        held,
        store,
        structures,
        names,
        characters,
    } = inputs;
    let assets = resolve(&stock).assets;

    let type_ids: BTreeSet<TypeId> = assets.iter().map(|asset| asset.asset.type_id).collect();
    let mut named = Vec::with_capacity(type_ids.len());
    let mut groups = TypeGroups::new();
    for type_id in type_ids {
        let item = sde.item(type_id).map_err(|error| game_data_error(&error))?;
        let facts = match item {
            Some(item) => {
                groups.insert(type_id, (item.group_id, item.category_id));
                let haul_volume = item.haul_volume();
                TypeFacts {
                    name: item.name,
                    valued: item.category_id != CATEGORY_BLUEPRINT,
                    price: None,
                    price_note: String::new(),
                    forge_sell: None,
                    forge_buy: None,
                    sell_average: None,
                    volume: item.volume,
                    haul_volume,
                }
            }
            None => TypeFacts {
                name: type_id.to_string(),
                valued: true,
                price: None,
                price_note: String::new(),
                forge_sell: None,
                forge_buy: None,
                sell_average: None,
                volume: None,
                haul_volume: None,
            },
        };
        named.push((type_id, facts));
    }
    let valued: BTreeSet<TypeId> = named
        .iter()
        .filter(|(_, facts)| facts.valued)
        .map(|(type_id, _)| *type_id)
        .collect();
    let worth = Worth::new(
        &held,
        &store.rules,
        store.value_price,
        &groups,
        &valued,
        now,
    );
    let types: HashMap<TypeId, TypeFacts> = named
        .into_iter()
        .map(|(type_id, mut facts)| {
            if facts.valued {
                facts.price = worth.price(type_id);
                facts.price_note = worth.price_note(type_id).unwrap_or_default().to_owned();
                facts.forge_sell = held.rows.get(&(type_id, Side::Sell)).map(|row| row.min);
                facts.forge_buy = held.rows.get(&(type_id, Side::Buy)).map(|row| row.max);
                facts.sell_average = held
                    .rows
                    .get(&(type_id, Side::Sell))
                    .map(|row| row.weighted_average);
            }
            (type_id, facts)
        })
        .collect();

    let place_ids: BTreeSet<LocationId> = assets.iter().map(|asset| asset.place).collect();
    let places = place_facts(sde, &store, &structures, &place_ids)?;
    Ok(Facts {
        assets,
        types,
        places,
        names,
        characters,
    })
}

/// The names and the system of each place in `place_ids`.
fn place_facts(
    sde: &Sde,
    store: &StoreInputs,
    structures: &StructureNames,
    place_ids: &BTreeSet<LocationId>,
) -> Result<HashMap<LocationId, PlaceFacts>, String> {
    let mut place_rows = Vec::with_capacity(place_ids.len());
    for &place in place_ids {
        let full = place_full(sde, &store.typed_names, structures, place);
        let geo = geo_of(sde, structures, place).map_err(|error| game_data_error(&error))?;
        let short = if is_station(place) {
            match store.hubs.get(&place) {
                Some(name) => name.clone(),
                None => crate::markets::short_station(&full),
            }
        } else {
            full.clone()
        };
        place_rows.push((place, short, full, geo));
    }
    let mut labels: Vec<(String, String)> = place_rows
        .iter()
        .map(|(_, short, full, _)| (short.clone(), full.clone()))
        .collect();
    disambiguate_shorts(&mut labels);
    Ok(place_rows
        .into_iter()
        .zip(labels)
        .map(|((place, _, full, geo), (short, _))| (place, PlaceFacts { short, full, geo }))
        .collect())
}

/// Two places that would share a short label both use their full one.
fn disambiguate_shorts(labels: &mut [(String, String)]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (short, _) in labels.iter() {
        let count = counts.entry(short.clone()).or_insert(0);
        // Counts the labels of one list in memory, far from the top of usize.
        *count = count.saturating_add(1);
    }
    for (short, full) in labels.iter_mut() {
        if counts.get(short.as_str()).copied().unwrap_or(0) > 1 {
            *short = full.clone();
        }
    }
}

/// The full label of a place: the typed name, EVE's name or the game data's name.
fn place_full(
    sde: &Sde,
    typed: &BTreeMap<i64, String>,
    structures: &StructureNames,
    place: LocationId,
) -> String {
    if place >= FIRST_STRUCTURE_ID {
        places::place_label(
            place,
            typed.get(&place).map(String::as_str),
            None,
            structures,
        )
    } else {
        let game_data = game_name(sde, place);
        places::place_label(place, None, game_data.as_deref(), structures)
    }
}

fn is_station(place: LocationId) -> bool {
    (FIRST_STATION..=LAST_STATION).contains(&place)
}

/// Where a place is: its system and region, from the game data for a station or a system, and from
/// the structure's entry for a structure. `None` when the game data does not know its system.
fn geo_of(
    sde: &Sde,
    structures: &StructureNames,
    place: LocationId,
) -> Result<Option<Geo>, SdeError> {
    let system = if (FIRST_SYSTEM..=LAST_SYSTEM).contains(&place) {
        u32::try_from(place).ok()
    } else if is_station(place) {
        sde.station(place)?.map(|station| station.system_id)
    } else if place >= FIRST_STRUCTURE_ID {
        structures.get(&place).and_then(|entry| entry.system_id)
    } else {
        None
    };
    let Some(system) = system else {
        return Ok(None);
    };
    Ok(sde.system(system)?.map(|solar| Geo {
        region_id: solar.region_id,
        region: solar.region_name,
        system_id: solar.id,
        system: solar.name,
    }))
}

fn game_data_error(error: &SdeError) -> String {
    format!("Could not read the game data: {error}")
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::Arc;

    use egui::Context;
    use mop_core::money::Money;
    use mop_core::stock::{Asset, CharacterAssets};
    use mop_esi::character_data::{CharacterData, Fetched, OwnedAssets};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::places::StructureNames;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::Density;
    use mop_store::settings::{RuleTarget, RuleValue};
    use tempfile::TempDir;

    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Saved, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    use super::{disambiguate_shorts, inputs, open_and_read, store_inputs};
    use crate::assets::model::Facts;

    fn read(cx: &mut Shared, _ctx: &Context) -> Result<Facts, String> {
        let store = store_inputs(cx)?;
        open_and_read(inputs(cx, store), &cx.data_dir.join(crate::SDE_DB))
    }

    const NOW: i64 = 1_000_000;
    const MAIN: u64 = 2_112_000_001;
    const JITA: i64 = 60_003_760;
    const RAM: u32 = 11_481;
    const RIFTER: u32 = 587;
    const RIFTER_ITEM: i64 = 9_001;
    const RAM_IN_RIFTER: i64 = 9_002;

    struct NoNetwork;

    impl Fetch for NoNetwork {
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

    struct NoPlex;

    impl Http for NoPlex {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    fn shared(dir: &TempDir) -> Shared {
        let db = dir.path().join("sde.sqlite");
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        import(&source, &db).expect("the fixture imports");
        let sde = Sde::open(&db).expect("the fixture opens");
        let store = mop_store::Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: Some(sde),
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(NoPlex),
            copy_notices: Arc::new(std::sync::Mutex::new(Vec::new())),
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
            industry: mop_esi::industry::IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn asset(
        item_id: i64,
        type_id: u32,
        location_id: i64,
        quantity: u64,
        singleton: bool,
    ) -> Asset {
        Asset {
            item_id,
            type_id,
            location_id,
            flag: Some("Hangar".to_owned()),
            quantity,
            singleton,
        }
    }

    fn character(id: u64, name: &str) -> Character {
        Character {
            id,
            name: name.to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn data(id: u64, assets: Vec<Asset>, names: BTreeMap<i64, String>) -> CharacterData {
        CharacterData {
            character_id: id,
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets: CharacterAssets {
                        character_id: i64::try_from(id).expect("an id"),
                        updated: Some(NOW - 600),
                        assets,
                    },
                    names,
                },
                fetched_at: NOW - 600,
                last_modified: None,
                expires: None,
            }),
            orders: None,
            jobs: None,
            wallet: None,
            contracts: None,
        }
    }

    fn set_main(cx: &mut Shared, assets: Vec<Asset>, names: BTreeMap<i64, String>) {
        cx.session.set_saved(Saved {
            characters: vec![character(MAIN, "Main")],
            data: vec![data(MAIN, assets, names)],
            structures: StructureNames::new(),
        });
        cx.session.mark_loaded();
    }

    #[test]
    fn names_leave_out_none_and_owners_have_plain_names() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_main(
            &mut cx,
            vec![
                asset(1, RAM, JITA, 40, false),
                asset(RIFTER_ITEM, RIFTER, JITA, 1, true),
                asset(RAM_IN_RIFTER, RAM, RIFTER_ITEM, 10, false),
            ],
            BTreeMap::from([
                (RIFTER_ITEM, "My Rifter".to_owned()),
                (RAM_IN_RIFTER, "None".to_owned()),
            ]),
        );
        let facts = read(&mut cx, &Context::default()).expect("the facts read");
        assert_eq!(
            facts.names.get(&RIFTER_ITEM).map(String::as_str),
            Some("My Rifter")
        );
        assert!(!facts.names.contains_key(&RAM_IN_RIFTER));
        assert_eq!(facts.characters.len(), 1);
        assert_eq!(facts.characters[0].name, "Main");
        assert_eq!(facts.characters[0].short, "Main");
        assert_eq!(facts.characters[0].updated, Some(NOW - 600));
    }

    #[test]
    fn a_hub_names_a_station_and_a_plain_station_uses_the_short_label() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_main(
            &mut cx,
            vec![asset(1, RAM, JITA, 40, false)],
            BTreeMap::new(),
        );
        let facts = read(&mut cx, &Context::default()).expect("the facts read");
        let place = facts.places.get(&JITA).expect("Jita");
        assert_eq!(place.short, "Jita 4-4");
        assert_eq!(place.full, "Jita IV - Moon 4 - Caldari Navy Assembly Plant");
        assert!(
            place
                .geo
                .as_ref()
                .is_some_and(|geo| geo.system == "Jita" && geo.region == "The Forge")
        );

        let id = cx.store.add_hub("Home hub").expect("a hub");
        let mut hub = cx.store.hub(id).expect("the hub");
        hub.to_station = JITA;
        cx.store.save_hub(&hub).expect("the hub saves");
        let facts = read(&mut cx, &Context::default()).expect("the facts read");
        let place = facts.places.get(&JITA).expect("Jita");
        assert_eq!(place.short, "Home hub");
        assert_eq!(place.full, "Jita IV - Moon 4 - Caldari Navy Assembly Plant");
    }

    #[test]
    fn two_places_that_would_share_a_short_label_both_use_their_full_name() {
        let mut labels = vec![
            (
                "Jita 4-4".to_owned(),
                "Jita IV - Moon 4 - Caldari Navy Assembly Plant".to_owned(),
            ),
            (
                "Jita 4-4".to_owned(),
                "Jita IV - Moon 4 - Caldari Business Tribunal".to_owned(),
            ),
            ("Rens VI".to_owned(), "Rens VI - Moon 8".to_owned()),
        ];
        disambiguate_shorts(&mut labels);
        assert_eq!(labels[0].0, labels[0].1);
        assert_eq!(labels[1].0, labels[1].1);
        assert_eq!(labels[2].0, "Rens VI");
    }

    #[test]
    fn price_notes_come_from_the_resolved_rule() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        set_main(
            &mut cx,
            vec![asset(1, RAM, JITA, 40, false)],
            BTreeMap::new(),
        );
        let facts = read(&mut cx, &Context::default()).expect("the facts read");
        assert_eq!(facts.types[&RAM].price_note, "Forge sell 5%");
        assert_eq!(facts.types[&RAM].price, None);

        cx.store
            .set_price_rule(
                RuleTarget::Item(RAM),
                Some(RuleValue::Fixed(
                    Money::parse_isk("123.00").expect("a price"),
                )),
                NOW,
            )
            .expect("the rule saves");
        let facts = read(&mut cx, &Context::default()).expect("the facts read");
        assert_eq!(facts.types[&RAM].price_note, "Exception: fixed price");
        assert_eq!(
            facts.types[&RAM].price,
            Some(Money::parse_isk("123.00").expect("a price"))
        );

        cx.store
            .set_price_rule(
                RuleTarget::Item(RAM),
                Some(RuleValue::Market(mop_market::book::PriceRule::LowestSell)),
                NOW,
            )
            .expect("the rule saves");
        let facts = read(&mut cx, &Context::default()).expect("the facts read");
        assert_eq!(facts.types[&RAM].price_note, "Exception: Forge sell min");
    }
}
