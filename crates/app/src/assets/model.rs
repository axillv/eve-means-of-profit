//! The Assets page's pure model: the Places tree, the stack table, its grouping, totals and the
//! value per character. No drawing, store or clock.

use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt as std_fmt;
use std::hash::{Hash, Hasher};

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::stock::{ItemId, LocationId, ResolvedAsset, is_fitted};
use mop_core::volume::Volume;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_market::book::PriceRule;

use crate::build::inputs::rule_name;
use crate::kit::character_filter::Pick;
use crate::kit::fmt::{self, Separators};
use crate::table::model::{Cell, Row, SortKey};

use super::value::stack_value;

/// Where a place is in the game data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Geo {
    pub(super) region_id: u32,
    pub(super) region: String,
    pub(super) system_id: u32,
    pub(super) system: String,
}

/// What the page needs of a type: its name, whether its stacks are valued, its price and the
/// optional Forge prices, and the volumes one unit takes up unpackaged and hauled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TypeFacts {
    pub(super) name: String,
    pub(super) valued: bool,
    pub(super) price: Option<Money>,
    pub(super) price_note: String,
    pub(super) forge_sell: Option<Money>,
    pub(super) forge_buy: Option<Money>,
    pub(super) sell_average: Option<Money>,
    pub(super) volume: Option<Volume>,
    pub(super) haul_volume: Option<Volume>,
}

/// What the page needs of a place: its short and full labels, and its system and region when the
/// game data has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PlaceFacts {
    pub(super) short: String,
    pub(super) full: String,
    pub(super) geo: Option<Geo>,
}

/// One character the page knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Owner {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) short: String,
    pub(super) updated: Option<i64>,
}

/// Everything the page reads, built once.
#[derive(Debug, Clone, Default)]
pub(super) struct Facts {
    pub(super) assets: Vec<ResolvedAsset>,
    pub(super) types: HashMap<TypeId, TypeFacts>,
    pub(super) places: HashMap<LocationId, PlaceFacts>,
    pub(super) names: HashMap<ItemId, String>,
    pub(super) characters: Vec<Owner>,
}

/// What a row of Places picks.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(super) enum Spot {
    #[default]
    All,
    /// `None` is the unknown region.
    Region(Option<u32>),
    /// `None` is the unknown system.
    System(Option<u32>),
    Place(LocationId),
    /// Directly in a place, under one label of its location flag.
    Loose(LocationId, String),
    Container(ItemId),
}

/// One row of Places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PlaceRow {
    pub(super) spot: Spot,
    pub(super) depth: u32,
    pub(super) label: String,
    /// The full name when the label is shortened.
    pub(super) full: Option<String>,
    pub(super) trail: String,
    pub(super) value: Option<Money>,
    /// How many item types under this row have no price.
    pub(super) unpriced: usize,
    pub(super) has_children: bool,
    /// The place's id when it is a structure.
    pub(super) structure: Option<LocationId>,
}

/// The Places rows in the order they show, the root first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Places {
    pub(super) entries: Vec<PlaceRow>,
    /// Some row's value does not fit in money.
    pub(super) too_large: bool,
}

/// Why the Places rows could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TreeError {
    /// Items hold each other in a loop. The resolver leaves such items out, so this is a bug.
    Loop,
}

impl std_fmt::Display for TreeError {
    fn fmt(&self, f: &mut std_fmt::Formatter<'_>) -> std_fmt::Result {
        match self {
            Self::Loop => write!(f, "Could not show the places: items hold each other."),
        }
    }
}

impl std::error::Error for TreeError {}

/// The label of a location flag as the page shows it.
pub(super) fn flag_label(flag: Option<&str>) -> String {
    let Some(flag) = flag.filter(|flag| !flag.is_empty()) else {
        return "Other".to_owned();
    };
    if flag == "Hangar" || flag == "HangarAll" {
        return "Hangar".to_owned();
    }
    if is_fitted(flag) {
        return "Fitted".to_owned();
    }
    split_capitals(flag)
}

/// Splits a camel-case flag at its capitals and lower-cases every word after the first.
fn split_capitals(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 4);
    for (index, &ch) in chars.iter().enumerate() {
        if index > 0 && ch.is_uppercase() {
            let previous = chars.get(index.wrapping_sub(1)).copied();
            let next = chars.get(index + 1).copied();
            let boundary = previous
                .is_some_and(|prev| prev.is_lowercase() || prev.is_ascii_digit())
                || (previous.is_some_and(|prev| prev.is_uppercase())
                    && next.is_some_and(|next| next.is_lowercase()));
            if boundary {
                out.push(' ');
                out.extend(ch.to_lowercase());
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// What adds up under one Places row.
#[derive(Debug, Clone, Default)]
struct Sum {
    value: Option<Money>,
    too_large: bool,
    unpriced: BTreeSet<TypeId>,
}

impl Sum {
    /// Adds one stack: its value when it is priced, and its type when it has no price.
    fn add(&mut self, value: Option<Money>, unpriced: Option<TypeId>, too_large: bool) {
        if let Some(type_id) = unpriced {
            self.unpriced.insert(type_id);
        }
        if too_large {
            self.too_large = true;
            self.value = None;
        }
        if self.too_large {
            return;
        }
        if let Some(value) = value {
            self.value = match self.value {
                Some(sum) => match sum.checked_add(value) {
                    Some(sum) => Some(sum),
                    None => {
                        self.too_large = true;
                        None
                    }
                },
                None => Some(value),
            };
        }
    }
}

/// A Places row before its children are flattened.
struct Pending {
    spot: Spot,
    depth: u32,
    label: String,
    full: Option<String>,
    trail: String,
    structure: Option<LocationId>,
    value: Option<Money>,
    unpriced: usize,
    children: Vec<Pending>,
}

/// The maps that place the containers of the picked assets under their place or holder.
struct Holding {
    children: BTreeMap<ItemId, Vec<usize>>,
    top: BTreeMap<LocationId, Vec<usize>>,
}

/// Walks the containers under each place.
struct PlaceBuilder<'a> {
    facts: &'a Facts,
    picked: &'a [&'a ResolvedAsset],
    sums: &'a BTreeMap<Spot, Sum>,
    holding: &'a Holding,
    loose_labels: &'a BTreeMap<LocationId, BTreeSet<String>>,
}

impl PlaceBuilder<'_> {
    /// The row of a place, then its loose rows and top containers.
    fn place(&self, place: LocationId) -> Pending {
        let facts = place_facts(&self.facts.places, place);
        let trail = place_trail(&facts);
        let own_trail = place_own_trail(&facts);
        let full = (facts.full != facts.short).then(|| facts.full.clone());
        let spot = Spot::Place(place);
        let mut node = pending(
            spot.clone(),
            3,
            facts.short,
            full,
            own_trail,
            structure_of(place),
            self.sums.get(&spot),
        );
        let labels = self.loose_labels.get(&place);
        let has_containers = self
            .holding
            .top
            .get(&place)
            .is_some_and(|containers| !containers.is_empty());
        let show_loose = has_containers || labels.is_some_and(|labels| labels.len() > 1);
        if show_loose && let Some(labels) = labels {
            for label in labels {
                let spot = Spot::Loose(place, label.clone());
                node.children.push(pending(
                    spot.clone(),
                    4,
                    label.clone(),
                    None,
                    trail.clone(),
                    None,
                    self.sums.get(&spot),
                ));
            }
        }
        if let Some(containers) = self.holding.top.get(&place) {
            for &index in containers {
                if let Some(child) = self.container(index, 4, &trail) {
                    node.children.push(child);
                }
            }
        }
        sort_children(&mut node.children);
        node
    }

    /// The row of one container and the containers inside it.
    fn container(&self, index: usize, depth: u32, trail: &str) -> Option<Pending> {
        let asset = self.picked.get(index)?;
        let item_id = asset.asset.item_id;
        let type_name = type_facts(&self.facts.types, asset.asset.type_id).name;
        let label = self.facts.names.get(&item_id).cloned().unwrap_or(type_name);
        let spot = Spot::Container(item_id);
        let mut node = pending(
            spot.clone(),
            depth,
            label,
            None,
            trail.to_owned(),
            None,
            self.sums.get(&spot),
        );
        for &child in self.holding.children.get(&item_id).into_iter().flatten() {
            if let Some(child_node) = self.container(child, depth + 1, trail) {
                node.children.push(child_node);
            }
        }
        sort_children(&mut node.children);
        Some(node)
    }
}

/// What the picked assets add up to under each Places row.
struct PlacedSums {
    root: Sum,
    sums: BTreeMap<Spot, Sum>,
    places: BTreeSet<LocationId>,
    loose_labels: BTreeMap<LocationId, BTreeSet<String>>,
}

fn count_places(
    facts: &Facts,
    picked: &[&ResolvedAsset],
    by_item: &HashMap<ItemId, usize>,
) -> Result<PlacedSums, TreeError> {
    let mut placed = PlacedSums {
        root: Sum::default(),
        sums: BTreeMap::new(),
        places: BTreeSet::new(),
        loose_labels: BTreeMap::new(),
    };
    for asset in picked {
        let details = type_facts(&facts.types, asset.asset.type_id);
        let (value, unpriced, too_large) = value_of(&details, asset.asset.quantity);
        let unpriced_type = unpriced.then_some(asset.asset.type_id);
        placed.root.add(value, unpriced_type, too_large);
        let place_info = place_facts(&facts.places, asset.place);
        let geo = place_info.geo.as_ref();
        add_sum(
            &mut placed.sums,
            &Spot::Region(geo.map(|geo| geo.region_id)),
            value,
            unpriced_type,
            too_large,
        );
        add_sum(
            &mut placed.sums,
            &Spot::System(geo.map(|geo| geo.system_id)),
            value,
            unpriced_type,
            too_large,
        );
        add_sum(
            &mut placed.sums,
            &Spot::Place(asset.place),
            value,
            unpriced_type,
            too_large,
        );
        let mut holder = asset.asset.location_id;
        let mut hops = 0_usize;
        while let Some(&index) = by_item.get(&holder) {
            add_sum(
                &mut placed.sums,
                &Spot::Container(holder),
                value,
                unpriced_type,
                too_large,
            );
            hops += 1;
            if hops > picked.len() {
                return Err(TreeError::Loop);
            }
            holder = picked.get(index).ok_or(TreeError::Loop)?.asset.location_id;
        }
        if !by_item.contains_key(&asset.asset.location_id) {
            let label = flag_label(asset.asset.flag.as_deref());
            add_sum(
                &mut placed.sums,
                &Spot::Loose(asset.place, label.clone()),
                value,
                unpriced_type,
                too_large,
            );
            placed
                .loose_labels
                .entry(asset.place)
                .or_default()
                .insert(label);
        }
        placed.places.insert(asset.place);
    }
    Ok(placed)
}

/// Builds the Places tree of the picked characters' assets.
pub(super) fn places(facts: &Facts, pick: &Pick) -> Result<Places, TreeError> {
    let picked = picked_assets(facts, pick);
    let by_item = by_item(&picked);
    let placed = count_places(facts, &picked, &by_item)?;
    let too_large = placed.root.too_large || placed.sums.values().any(|sum| sum.too_large);
    let holding = holding(&picked, &by_item);
    let builder = PlaceBuilder {
        facts,
        picked: &picked,
        sums: &placed.sums,
        holding: &holding,
        loose_labels: &placed.loose_labels,
    };
    let mut root = pending(
        Spot::All,
        0,
        "All places".to_owned(),
        None,
        String::new(),
        None,
        Some(&placed.root),
    );
    for region in hierarchy(facts, &placed.places) {
        let mut region_node = pending(
            region.spot.clone(),
            1,
            region.label.clone(),
            None,
            String::new(),
            None,
            placed.sums.get(&region.spot),
        );
        for system in region.systems {
            let trail = if matches!(system.spot, Spot::System(Some(_))) {
                region.label.clone()
            } else {
                String::new()
            };
            let mut system_node = pending(
                system.spot.clone(),
                2,
                system.label,
                None,
                trail,
                None,
                placed.sums.get(&system.spot),
            );
            for place in system.places {
                system_node.children.push(builder.place(place));
            }
            sort_children(&mut system_node.children);
            region_node.children.push(system_node);
        }
        sort_children(&mut region_node.children);
        root.children.push(region_node);
    }
    sort_children(&mut root.children);
    let mut entries = Vec::new();
    flatten(root, &mut entries);
    Ok(Places { entries, too_large })
}

struct SystemGroup {
    spot: Spot,
    label: String,
    places: Vec<LocationId>,
}

struct RegionGroup {
    spot: Spot,
    label: String,
    systems: Vec<SystemGroup>,
}

struct AreaBuild {
    label: String,
    places: Vec<LocationId>,
}

/// The regions, their systems and their places, in spot order before sorting.
fn hierarchy(facts: &Facts, present: &BTreeSet<LocationId>) -> Vec<RegionGroup> {
    let mut regions: BTreeMap<Spot, (String, BTreeMap<Spot, AreaBuild>)> = BTreeMap::new();
    for &place in present {
        let info = place_facts(&facts.places, place);
        let (region_spot, region_label, system_spot, system_label) = match &info.geo {
            Some(geo) => (
                Spot::Region(Some(geo.region_id)),
                geo.region.clone(),
                Spot::System(Some(geo.system_id)),
                geo.system.clone(),
            ),
            None => (
                Spot::Region(None),
                "Unknown region".to_owned(),
                Spot::System(None),
                "Unknown system".to_owned(),
            ),
        };
        let (_, systems) = regions
            .entry(region_spot)
            .or_insert_with(|| (region_label, BTreeMap::new()));
        systems
            .entry(system_spot)
            .or_insert_with(|| AreaBuild {
                label: system_label,
                places: Vec::new(),
            })
            .places
            .push(place);
    }
    regions
        .into_iter()
        .map(|(spot, (label, systems))| RegionGroup {
            spot,
            label,
            systems: systems
                .into_iter()
                .map(|(spot, area)| SystemGroup {
                    spot,
                    label: area.label,
                    places: area.places,
                })
                .collect(),
        })
        .collect()
}

fn add_sum(
    sums: &mut BTreeMap<Spot, Sum>,
    spot: &Spot,
    value: Option<Money>,
    unpriced: Option<TypeId>,
    too_large: bool,
) {
    sums.entry(spot.clone())
        .or_default()
        .add(value, unpriced, too_large);
}

fn pending(
    spot: Spot,
    depth: u32,
    label: String,
    full: Option<String>,
    trail: String,
    structure: Option<LocationId>,
    sum: Option<&Sum>,
) -> Pending {
    let (value, unpriced) = sum.map_or((None, 0), |sum| {
        (
            if sum.too_large { None } else { sum.value },
            sum.unpriced.len(),
        )
    });
    Pending {
        spot,
        depth,
        label,
        full,
        trail,
        structure,
        value,
        unpriced,
        children: Vec::new(),
    }
}

fn sort_children(children: &mut [Pending]) {
    children.sort_by(sibling_order);
}

/// Value highest first, no value last, then label ignoring case, then spot. The unknown region is
/// always last.
fn sibling_order(a: &Pending, b: &Pending) -> Ordering {
    let a_unknown = matches!(a.spot, Spot::Region(None));
    let b_unknown = matches!(b.spot, Spot::Region(None));
    if a_unknown != b_unknown {
        return if a_unknown {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }
    let by_value = match (a.value, b.value) {
        (Some(left), Some(right)) => right.cmp(&left),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    by_value
        .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
        .then_with(|| a.spot.cmp(&b.spot))
}

fn flatten(node: Pending, out: &mut Vec<PlaceRow>) {
    let has_children = !node.children.is_empty();
    out.push(PlaceRow {
        spot: node.spot,
        depth: node.depth,
        label: node.label,
        full: node.full,
        trail: node.trail,
        value: node.value,
        unpriced: node.unpriced,
        has_children,
        structure: node.structure,
    });
    for child in node.children {
        flatten(child, out);
    }
}

fn structure_of(place: LocationId) -> Option<LocationId> {
    (place >= FIRST_STRUCTURE_ID).then_some(place)
}

fn place_trail(facts: &PlaceFacts) -> String {
    facts.geo.as_ref().map_or_else(
        || facts.short.clone(),
        |geo| format!("{}, {}", facts.short, geo.system),
    )
}

fn place_own_trail(facts: &PlaceFacts) -> String {
    facts
        .geo
        .as_ref()
        .map_or_else(String::new, |geo| format!("{}, {}", geo.system, geo.region))
}

fn holding(picked: &[&ResolvedAsset], by_item: &HashMap<ItemId, usize>) -> Holding {
    let holders: BTreeSet<ItemId> = picked
        .iter()
        .map(|asset| asset.asset.location_id)
        .filter(|location| by_item.contains_key(location))
        .collect();
    let mut children: BTreeMap<ItemId, Vec<usize>> = BTreeMap::new();
    let mut top: BTreeMap<LocationId, Vec<usize>> = BTreeMap::new();
    for (index, asset) in picked.iter().enumerate() {
        if !holders.contains(&asset.asset.item_id) {
            continue;
        }
        if by_item.contains_key(&asset.asset.location_id) {
            children
                .entry(asset.asset.location_id)
                .or_default()
                .push(index);
        } else {
            top.entry(asset.place).or_default().push(index);
        }
    }
    Holding { children, top }
}

/// The indices of the rows a search keeps: a trimmed, lower-case substring of a lower-cased label
/// or full name, plus the ancestors of each match. Every row is kept when the query is empty.
pub(super) fn search_places(entries: &[PlaceRow], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..entries.len()).collect();
    }
    let mut keep = vec![false; entries.len()];
    for (index, entry) in entries.iter().enumerate() {
        let named = |name: &str| name.to_lowercase().contains(&query);
        if !named(&entry.label) && !entry.full.as_deref().is_some_and(named) {
            continue;
        }
        if let Some(kept) = keep.get_mut(index) {
            *kept = true;
        }
        let mut child = index;
        let mut depth = entry.depth;
        while depth > 0 {
            let parent = entries
                .iter()
                .take(child)
                .enumerate()
                .rev()
                .find(|(_, candidate)| candidate.depth < depth)
                .map(|(position, _)| position);
            let Some(parent) = parent else {
                break;
            };
            let Some(parent_entry) = entries.get(parent) else {
                break;
            };
            if let Some(kept) = keep.get_mut(parent) {
                *kept = true;
            }
            depth = parent_entry.depth;
            child = parent;
        }
    }
    keep.iter()
        .enumerate()
        .filter_map(|(index, &kept)| kept.then_some(index))
        .collect()
}

/// The saved fold state of the Places tree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Folds {
    /// The rows the player opened or closed, `true` when folded.
    entries: BTreeMap<Spot, bool>,
    /// Whether a row with no saved state, other than All places, starts open.
    open_unseen: bool,
}

impl Folds {
    /// Whether `spot` is folded: its saved state, or the default for a row with none. All places
    /// starts open; every other row starts folded unless Expand all left unseen rows open.
    pub(super) fn folded(&self, spot: &Spot) -> bool {
        self.entries
            .get(spot)
            .copied()
            .unwrap_or(!matches!(spot, Spot::All) && !self.open_unseen)
    }

    /// Saves the fold state of one row.
    pub(super) fn set(&mut self, spot: Spot, folded: bool) {
        self.entries.insert(spot, folded);
    }

    /// Flips the fold state of one row.
    pub(super) fn toggle(&mut self, spot: &Spot) {
        let folded = !self.folded(spot);
        self.set(spot.clone(), folded);
    }

    /// Opens every row, including rows that appear later.
    pub(super) fn expand_all(&mut self) {
        self.entries.clear();
        self.open_unseen = true;
    }

    /// Folds every row except All places; rows that appear later follow the default.
    pub(super) fn collapse_all(&mut self) {
        self.entries.clear();
        self.open_unseen = false;
    }

    /// The setting's text: the unseen default and every saved fold, as JSON.
    pub(super) fn to_text(&self) -> String {
        let folds: Vec<serde_json::Value> = self
            .entries
            .iter()
            .map(|(spot, &folded)| {
                serde_json::json!({
                    "spot": spot_to_json(spot),
                    "folded": folded,
                })
            })
            .collect();
        serde_json::json!({
            "open_unseen": self.open_unseen,
            "folds": folds,
        })
        .to_string()
    }

    /// Reads [`Folds::to_text`]; malformed text gives the default folds.
    pub(super) fn from_text(text: &str) -> Self {
        let Some(root) = serde_json::from_str::<serde_json::Value>(text).ok() else {
            return Self::default();
        };
        let Some(open_unseen) = root.get("open_unseen").and_then(serde_json::Value::as_bool) else {
            return Self::default();
        };
        let Some(list) = root.get("folds").and_then(serde_json::Value::as_array) else {
            return Self::default();
        };
        let mut entries = BTreeMap::new();
        for item in list {
            let Some(spot) = item.get("spot").and_then(spot_from_json) else {
                return Self::default();
            };
            let Some(folded) = item.get("folded").and_then(serde_json::Value::as_bool) else {
                return Self::default();
            };
            entries.insert(spot, folded);
        }
        Self {
            entries,
            open_unseen,
        }
    }
}

fn spot_to_json(spot: &Spot) -> serde_json::Value {
    match spot {
        Spot::All => serde_json::json!(["all"]),
        Spot::Region(id) => serde_json::json!(["region", id]),
        Spot::System(id) => serde_json::json!(["system", id]),
        Spot::Place(id) => serde_json::json!(["place", id]),
        Spot::Loose(place, label) => serde_json::json!(["loose", place, label]),
        Spot::Container(id) => serde_json::json!(["container", id]),
    }
}

fn spot_from_json(value: &serde_json::Value) -> Option<Spot> {
    let parts = value.as_array()?;
    let kind = parts.first()?.as_str()?;
    let id_u32 = |part: &serde_json::Value| {
        if part.is_null() {
            Some(None)
        } else {
            Some(Some(u32::try_from(part.as_u64()?).ok()?))
        }
    };
    match kind {
        "all" if parts.len() == 1 => Some(Spot::All),
        "region" if parts.len() == 2 => Some(Spot::Region(id_u32(parts.get(1)?)?)),
        "system" if parts.len() == 2 => Some(Spot::System(id_u32(parts.get(1)?)?)),
        "place" if parts.len() == 2 => Some(Spot::Place(parts.get(1)?.as_i64()?)),
        "loose" if parts.len() == 3 => Some(Spot::Loose(
            parts.get(1)?.as_i64()?,
            parts.get(2)?.as_str()?.to_owned(),
        )),
        "container" if parts.len() == 2 => Some(Spot::Container(parts.get(1)?.as_i64()?)),
        _ => None,
    }
}

/// The rows that show: a folded row hides its children.
pub(super) fn visible(entries: &[PlaceRow], folds: &Folds) -> Vec<usize> {
    let mut shown = Vec::new();
    let mut hiding: Option<u32> = None;
    for (index, entry) in entries.iter().enumerate() {
        if hiding.is_some_and(|depth| entry.depth > depth) {
            continue;
        }
        hiding = None;
        shown.push(index);
        if folds.folded(&entry.spot) {
            hiding = Some(entry.depth);
        }
    }
    shown
}

/// How the table groups its stacks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Group {
    #[default]
    None,
    Place,
    Character,
    Item,
}

impl Group {
    pub(super) const ALL: [Group; 4] = [Group::None, Group::Place, Group::Character, Group::Item];

    /// How the setting stores the choice.
    pub(super) fn setting(self) -> &'static str {
        match self {
            Self::None => "nothing",
            Self::Place => "place",
            Self::Character => "character",
            Self::Item => "item",
        }
    }

    /// The choice a saved setting names; any other text is `None`.
    pub(super) fn from_setting(text: &str) -> Group {
        match text {
            "place" => Self::Place,
            "character" => Self::Character,
            "item" => Self::Item,
            _ => Self::None,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Place => "Place",
            Self::Character => "Character",
            Self::Item => "Item",
        }
    }
}

/// One optional price column.
#[derive(Debug, Clone, Copy)]
pub(super) struct PriceColumn {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
}

/// The optional price columns, in the order the setting stores them.
pub(super) const PRICE_COLUMNS: [PriceColumn; 3] = [
    PriceColumn {
        id: "forge_sell",
        label: rule_name(PriceRule::LowestSell),
    },
    PriceColumn {
        id: "forge_buy",
        label: rule_name(PriceRule::HighestBuy),
    },
    PriceColumn {
        id: "sell_average",
        label: rule_name(PriceRule::SellWeightedAverage),
    },
];

/// The optional price columns this session shows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct PriceColumns {
    pub(super) forge_sell: bool,
    pub(super) forge_buy: bool,
    pub(super) sell_average: bool,
}

impl PriceColumns {
    /// The ticked columns a saved setting names; ids it does not know are left out.
    pub(super) fn from_text(text: &str) -> Self {
        let mut columns = Self::default();
        for id in text.split(',') {
            columns.set(id, true);
        }
        columns
    }

    /// The setting's text: the ticked ids in [`PRICE_COLUMNS`] order, joined by commas.
    pub(super) fn text(self) -> String {
        PRICE_COLUMNS
            .iter()
            .filter(|column| self.shown(column.id))
            .map(|column| column.id)
            .collect::<Vec<_>>()
            .join(",")
    }

    pub(super) fn shown(self, id: &str) -> bool {
        match id {
            "forge_sell" => self.forge_sell,
            "forge_buy" => self.forge_buy,
            "sell_average" => self.sell_average,
            _ => false,
        }
    }

    pub(super) fn set(&mut self, id: &str, shown: bool) {
        match id {
            "forge_sell" => self.forge_sell = shown,
            "forge_buy" => self.forge_buy = shown,
            "sell_average" => self.sell_average = shown,
            _ => {}
        }
    }

    pub(super) fn any(self) -> bool {
        self.forge_sell || self.forge_buy || self.sell_average
    }
}

/// One stack, ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stack {
    pub(super) item_id: ItemId,
    pub(super) type_id: TypeId,
    pub(super) name: String,
    pub(super) character_id: u64,
    /// The character's short name, shown in the table.
    pub(super) character: String,
    pub(super) character_full: String,
    pub(super) place_id: LocationId,
    pub(super) place_short: String,
    pub(super) place_full: String,
    /// The innermost container's label, or the flag label when it lies directly in the place.
    pub(super) inside: String,
    /// The flag label of a stack inside a container.
    pub(super) inside_note: Option<String>,
    pub(super) quantity: u64,
    pub(super) volume: Option<Volume>,
    pub(super) price: Option<Money>,
    pub(super) value: Option<Money>,
    pub(super) price_note: String,
    pub(super) forge_sell: Option<Money>,
    pub(super) forge_buy: Option<Money>,
    pub(super) sell_average: Option<Money>,
    /// The type is a blueprint: its stacks are not valued and not counted as unpriced.
    pub(super) valued: bool,
    /// The type has no price.
    pub(super) unpriced: bool,
    /// The stack's value does not fit in money.
    pub(super) too_large: bool,
}

/// One unpriced type in the totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unpriced {
    pub(super) name: String,
    pub(super) units: Option<u64>,
}

/// The footer's totals over the shown stacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Totals {
    pub(super) stacks: u64,
    pub(super) volume: Option<Volume>,
    pub(super) value: Option<Money>,
    /// The types with no price, by type.
    pub(super) unpriced: BTreeMap<TypeId, Unpriced>,
    /// A value did not fit in money.
    pub(super) too_large: bool,
}

impl Totals {
    fn new() -> Self {
        Self {
            stacks: 0,
            volume: Some(Volume::default()),
            value: Some(Money::ZERO),
            unpriced: BTreeMap::new(),
            too_large: false,
        }
    }

    /// Adds one stack: its volume, its value when it has one, or its type when it has no price.
    fn add(&mut self, entry: &Stack) {
        // Cannot saturate: a count of stacks is at most the number of assets, far below u64::MAX.
        self.stacks = self.stacks.saturating_add(1);
        if let Some(volume) = entry.volume {
            self.volume = self.volume.and_then(|sum| sum.checked_add(volume));
        }
        if entry.too_large {
            self.too_large = true;
            self.value = None;
        } else if let Some(value) = entry.value {
            self.value = match self.value.and_then(|sum| sum.checked_add(value)) {
                Some(sum) => Some(sum),
                None => {
                    self.too_large = true;
                    None
                }
            };
        }
        if entry.unpriced {
            let unpriced = self
                .unpriced
                .entry(entry.type_id)
                .or_insert_with(|| Unpriced {
                    name: entry.name.clone(),
                    units: Some(0),
                });
            unpriced.units = unpriced
                .units
                .and_then(|units| units.checked_add(entry.quantity));
        }
    }

    /// The names of the types with no price, sorted ignoring case.
    pub(super) fn unpriced_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .unpriced
            .values()
            .map(|unpriced| unpriced.name.clone())
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        names
    }
}

/// What a group row adds up beyond its cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GroupDetail {
    pub(super) label: String,
    pub(super) value: Option<Money>,
    /// The names of the types in the group with no price, by type.
    pub(super) unpriced: BTreeMap<TypeId, String>,
}

impl GroupDetail {
    /// The hover text of the amber ` +`, or `None` when no type in the group is unpriced.
    pub(super) fn marker_hover(&self) -> Option<String> {
        let count = self.unpriced.len();
        if count == 0 {
            return None;
        }
        let noun = if count == 1 { "type" } else { "types" };
        Some(format!("{count} item {noun} not priced"))
    }

    /// What the value cell shows before the amber marker.
    pub(super) fn value_text(&self, sep: Separators) -> String {
        self.value
            .map_or_else(|| fmt::MISSING.to_owned(), |value| fmt::short(value, sep))
    }
}

/// The built table: its stacks, the rows drawn from them, the group rows' details, and their
/// totals.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Items {
    pub(super) entries: Vec<Stack>,
    pub(super) rows: Vec<Row>,
    /// The stack position by row key, for the stack rows only.
    pub(super) index: HashMap<u64, usize>,
    /// The value and unpriced types of each group row, by its key.
    pub(super) groups: HashMap<u64, GroupDetail>,
    pub(super) totals: Totals,
}

/// Builds the stack table for the picked characters, one spot, the search text and the chosen
/// grouping and price columns.
pub(super) fn items(
    facts: &Facts,
    pick: &Pick,
    spot: &Spot,
    query: &str,
    group: Group,
    columns: PriceColumns,
    sep: Separators,
) -> Items {
    let picked = picked_assets(facts, pick);
    let by_item = by_item(&picked);
    let needle = query.trim().to_lowercase();
    let mut entries = Vec::new();
    for asset in &picked {
        let details = type_facts(&facts.types, asset.asset.type_id);
        if !needle.is_empty() && !details.name.to_lowercase().contains(&needle) {
            continue;
        }
        let place = place_facts(&facts.places, asset.place);
        if !in_spot(asset, spot, &place, &picked, &by_item) {
            continue;
        }
        entries.push(stack_of(asset, &details, &place, facts, &picked, &by_item));
    }
    sort_entries(&mut entries);
    let mut totals = Totals::new();
    for entry in &entries {
        totals.add(entry);
    }
    let in_column = matches!(
        spot,
        Spot::Place(_) | Spot::Loose(_, _) | Spot::Container(_)
    );
    let (rows, index, groups) = build_rows(&entries, group, columns, sep, in_column);
    Items {
        entries,
        rows,
        index,
        groups,
        totals,
    }
}

fn picked_assets<'a>(facts: &'a Facts, pick: &Pick) -> Vec<&'a ResolvedAsset> {
    facts
        .assets
        .iter()
        .filter(|asset| pick.holds(character_key(asset.character_id)))
        .collect()
}

fn by_item(assets: &[&ResolvedAsset]) -> HashMap<ItemId, usize> {
    assets
        .iter()
        .enumerate()
        .map(|(index, asset)| (asset.asset.item_id, index))
        .collect()
}

fn character_key(character: i64) -> u64 {
    u64::try_from(character).unwrap_or(u64::MAX)
}

fn item_key(item: ItemId) -> u64 {
    u64::try_from(item).unwrap_or(u64::MAX)
}

fn in_spot(
    asset: &ResolvedAsset,
    spot: &Spot,
    place: &PlaceFacts,
    picked: &[&ResolvedAsset],
    by_item: &HashMap<ItemId, usize>,
) -> bool {
    match spot {
        Spot::All => true,
        Spot::Region(region) => region.map_or(place.geo.is_none(), |region| {
            place
                .geo
                .as_ref()
                .is_some_and(|geo| geo.region_id == region)
        }),
        Spot::System(system) => system.map_or(place.geo.is_none(), |system| {
            place
                .geo
                .as_ref()
                .is_some_and(|geo| geo.system_id == system)
        }),
        Spot::Place(place_id) => asset.place == *place_id,
        Spot::Loose(place_id, label) => {
            asset.place == *place_id
                && !by_item.contains_key(&asset.asset.location_id)
                && flag_label(asset.asset.flag.as_deref()) == label.as_str()
        }
        Spot::Container(item_id) => inside_container(asset, picked, by_item, *item_id),
    }
}

/// Whether the stack sits inside the container with item id `wanted`, at any depth. The container
/// itself does not count as inside itself.
fn inside_container(
    asset: &ResolvedAsset,
    picked: &[&ResolvedAsset],
    by_item: &HashMap<ItemId, usize>,
    wanted: ItemId,
) -> bool {
    let mut holder = asset.asset.location_id;
    let mut hops = 0_usize;
    while let Some(&index) = by_item.get(&holder) {
        if holder == wanted {
            return true;
        }
        hops += 1;
        if hops > picked.len() {
            return false;
        }
        holder = picked
            .get(index)
            .map_or(holder, |asset| asset.asset.location_id);
    }
    false
}

fn stack_of(
    asset: &ResolvedAsset,
    details: &TypeFacts,
    place: &PlaceFacts,
    facts: &Facts,
    picked: &[&ResolvedAsset],
    by_item: &HashMap<ItemId, usize>,
) -> Stack {
    let quantity = asset.asset.quantity;
    let (value, unpriced, too_large) = value_of(details, quantity);
    let volume = volume_of(details, &asset.asset);
    let character_id = character_key(asset.character_id);
    let (character, character_full) = owner_names(facts, character_id);
    let flag = flag_label(asset.asset.flag.as_deref());
    let (inside, inside_note) = match by_item
        .get(&asset.asset.location_id)
        .and_then(|&index| picked.get(index))
    {
        Some(holder) => {
            let type_name = type_facts(&facts.types, holder.asset.type_id).name;
            let label = facts
                .names
                .get(&holder.asset.item_id)
                .cloned()
                .unwrap_or(type_name);
            (label, Some(flag))
        }
        None => (flag, None),
    };
    Stack {
        item_id: asset.asset.item_id,
        type_id: asset.asset.type_id,
        name: details.name.clone(),
        character_id,
        character,
        character_full,
        place_id: asset.place,
        place_short: place.short.clone(),
        place_full: place.full.clone(),
        inside,
        inside_note,
        quantity,
        volume,
        price: details.price,
        value,
        price_note: details.price_note.clone(),
        forge_sell: details.forge_sell,
        forge_buy: details.forge_buy,
        sell_average: details.sell_average,
        valued: details.valued,
        unpriced,
        too_large,
    }
}

fn owner_names(facts: &Facts, character_id: u64) -> (String, String) {
    facts
        .characters
        .iter()
        .find(|owner| owner.id == character_id)
        .map_or_else(
            || {
                let text = character_id.to_string();
                (text.clone(), text)
            },
            |owner| (owner.short.clone(), owner.name.clone()),
        )
}

fn type_facts(types: &HashMap<TypeId, TypeFacts>, type_id: TypeId) -> TypeFacts {
    types.get(&type_id).cloned().unwrap_or_else(|| TypeFacts {
        name: type_id.to_string(),
        valued: true,
        price: None,
        price_note: String::new(),
        forge_sell: None,
        forge_buy: None,
        sell_average: None,
        volume: None,
        haul_volume: None,
    })
}

fn place_facts(places: &HashMap<LocationId, PlaceFacts>, place: LocationId) -> PlaceFacts {
    places.get(&place).cloned().unwrap_or_else(|| {
        let label = place.to_string();
        PlaceFacts {
            short: label.clone(),
            full: label,
            geo: None,
        }
    })
}

/// The value of a stack, whether its type has no price, and whether its value does not fit.
fn value_of(details: &TypeFacts, quantity: u64) -> (Option<Money>, bool, bool) {
    if !details.valued {
        return (None, false, false);
    }
    match details.price {
        Some(price) => match stack_value(price, quantity) {
            Some(value) => (Some(value), false, false),
            None => (None, false, true),
        },
        None => (None, true, false),
    }
}

/// The volume of a stack: its units times the volume of a singleton, or the haul volume otherwise.
fn volume_of(details: &TypeFacts, asset: &mop_core::stock::Asset) -> Option<Volume> {
    let per_unit = if asset.singleton {
        details.volume
    } else {
        details.haul_volume
    };
    per_unit.and_then(|volume| volume.checked_mul_qty(asset.quantity))
}

/// Sorts the stacks by value, biggest first and unpriced last, then by name ignoring case and by
/// item id.
fn sort_entries(entries: &mut [Stack]) {
    entries.sort_by(|a, b| {
        b.value
            .cmp(&a.value)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.item_id.cmp(&b.item_id))
    });
}

fn build_rows(
    entries: &[Stack],
    group: Group,
    prices: PriceColumns,
    sep: Separators,
    in_column: bool,
) -> (Vec<Row>, HashMap<u64, usize>, HashMap<u64, GroupDetail>) {
    match group {
        Group::None => {
            let rows = entries
                .iter()
                .map(|entry| row(entry, 0, prices, sep, in_column))
                .collect();
            let index = entries
                .iter()
                .enumerate()
                .map(|(position, entry)| (item_key(entry.item_id), position))
                .collect();
            (rows, index, HashMap::new())
        }
        Group::Place | Group::Character | Group::Item => {
            grouped_rows(entries, group, prices, sep, in_column)
        }
    }
}

/// The rows of a grouped table: the groups by name ignoring case, each stack under its group in
/// the order the entries already have.
fn grouped_rows(
    entries: &[Stack],
    group: Group,
    prices: PriceColumns,
    sep: Separators,
    in_column: bool,
) -> (Vec<Row>, HashMap<u64, usize>, HashMap<u64, GroupDetail>) {
    let mut order: Vec<(u64, String, Vec<usize>)> = Vec::new();
    let mut at: HashMap<u64, usize> = HashMap::new();
    for (position, entry) in entries.iter().enumerate() {
        let (key, label) = group_of(group, entry);
        match at.get(&key) {
            Some(&index) => {
                if let Some(group) = order.get_mut(index) {
                    group.2.push(position);
                }
            }
            None => {
                at.insert(key, order.len());
                order.push((key, label, vec![position]));
            }
        }
    }
    order.sort_by(|a, b| {
        a.1.to_lowercase()
            .cmp(&b.1.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    // Cannot saturate: order holds at most one group per entry, so the sum is at most twice
    // entries.len(), far below usize::MAX.
    let mut rows = Vec::with_capacity(entries.len().saturating_add(order.len()));
    let mut index = HashMap::new();
    let mut groups = HashMap::new();
    for (group_key, label, members) in order {
        let mut sum = GroupSum::new();
        for &position in &members {
            if let Some(entry) = entries.get(position) {
                sum.add(entry);
            }
        }
        rows.push(group_row(group_key, &label, &sum, group, prices, sep));
        groups.insert(
            group_key,
            GroupDetail {
                label,
                value: sum.value,
                unpriced: sum.unpriced,
            },
        );
        for position in members {
            if let Some(entry) = entries.get(position) {
                index.insert(item_key(entry.item_id), position);
                rows.push(row(entry, 1, prices, sep, in_column));
            }
        }
    }
    (rows, index, groups)
}

/// The key and label of the group an entry belongs to.
fn group_of(group: Group, entry: &Stack) -> (u64, String) {
    match group {
        Group::Place => (
            group_key("place", entry.place_id),
            entry.place_short.clone(),
        ),
        Group::Character => (
            group_key("character", entry.character_id),
            entry.character.clone(),
        ),
        Group::Item => (group_key("item", entry.type_id), entry.name.clone()),
        Group::None => (0, String::new()),
    }
}

/// A group's row key: a hash of what the group is by, kept out of the item ids' range.
fn group_key(id: &str, value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    value.hash(&mut hasher);
    hasher.finish() | (1 << 63)
}

/// What a group adds up.
#[derive(Debug, Clone)]
struct GroupSum {
    volume: Option<Volume>,
    /// The price of the priced stacks; `None` until one is priced.
    value: Option<Money>,
    /// The units of the stacks, for the `Item` grouping.
    units: Option<u64>,
    /// A priced value did not fit in money.
    overflowed: bool,
    /// The names of the types with no price, by type.
    unpriced: BTreeMap<TypeId, String>,
}

impl GroupSum {
    fn new() -> Self {
        Self {
            volume: Some(Volume::default()),
            value: None,
            units: Some(0),
            overflowed: false,
            unpriced: BTreeMap::new(),
        }
    }

    fn add(&mut self, entry: &Stack) {
        self.volume = match (self.volume, entry.volume) {
            (Some(sum), Some(volume)) => sum.checked_add(volume),
            _ => None,
        };
        if entry.too_large {
            self.overflowed = true;
            self.value = None;
        } else if !self.overflowed
            && let Some(value) = entry.value
        {
            self.value = match self.value {
                Some(sum) => match sum.checked_add(value) {
                    Some(sum) => Some(sum),
                    None => {
                        self.overflowed = true;
                        None
                    }
                },
                None => Some(value),
            };
        }
        self.units = self
            .units
            .and_then(|units| units.checked_add(entry.quantity));
        if entry.unpriced {
            self.unpriced.insert(entry.type_id, entry.name.clone());
        }
    }
}

fn cell(shown: impl Into<String>, key: SortKey) -> Cell {
    Cell {
        text: shown.into(),
        lead: None,
        note: None,
        plain: String::new(),
        key,
    }
}

fn missing_cell() -> Cell {
    cell(fmt::MISSING, SortKey::Missing)
}

fn text_cell(text: &str) -> Cell {
    cell(text, SortKey::Text(text.to_lowercase()))
}

fn grouped_units(value: u64, sep: Separators) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(sep.group());
        }
        out.push(digit);
    }
    out
}

fn units_cell(quantity: u64, sep: Separators) -> Cell {
    cell(
        grouped_units(quantity, sep),
        SortKey::Int(i128::from(quantity)),
    )
}

fn volume_cell(volume: Volume, sep: Separators) -> Cell {
    cell(
        fmt::volume(volume, sep),
        SortKey::Int(i128::from(volume.ten_thousandths())),
    )
}

fn money_cell(amount: Money, sep: Separators) -> Cell {
    cell(
        fmt::cell(amount, sep),
        SortKey::Int(i128::from(amount.ten_thousandths())),
    )
}

fn value_cell(entry: &Stack, sep: Separators) -> Cell {
    if !entry.valued {
        return missing_cell();
    }
    if entry.unpriced {
        return cell("Unpriced", SortKey::Missing);
    }
    entry.value.map_or_else(missing_cell, |value| {
        cell(
            fmt::short(value, sep),
            SortKey::Int(i128::from(value.ten_thousandths())),
        )
    })
}

fn price_cell(amount: Option<Money>, sep: Separators) -> Cell {
    amount.map_or_else(missing_cell, |amount| money_cell(amount, sep))
}

/// The cells of one stack.
fn row(entry: &Stack, depth: u32, prices: PriceColumns, sep: Separators, in_column: bool) -> Row {
    let mut cells = vec![
        text_cell(&entry.name),
        text_cell(&entry.character),
        text_cell(if in_column {
            &entry.inside
        } else {
            &entry.place_short
        }),
        units_cell(entry.quantity, sep),
        entry
            .volume
            .map_or_else(missing_cell, |volume| volume_cell(volume, sep)),
        value_cell(entry, sep),
    ];
    if prices.forge_sell {
        cells.push(price_cell(entry.forge_sell, sep));
    }
    if prices.forge_buy {
        cells.push(price_cell(entry.forge_buy, sep));
    }
    if prices.sell_average {
        cells.push(price_cell(entry.sell_average, sep));
    }
    Row {
        key: item_key(entry.item_id),
        depth,
        cells,
    }
}

/// The cells of a group row: the name, the summed volume and value, and for `Item` the summed
/// units.
fn group_row(
    key: u64,
    label: &str,
    sum: &GroupSum,
    group: Group,
    prices: PriceColumns,
    sep: Separators,
) -> Row {
    let units = if group == Group::Item {
        sum.units
            .map_or_else(missing_cell, |units| units_cell(units, sep))
    } else {
        missing_cell()
    };
    let mut cells = vec![
        text_cell(label),
        text_cell(""),
        text_cell(""),
        units,
        sum.volume
            .map_or_else(missing_cell, |volume| volume_cell(volume, sep)),
        sum.value.map_or_else(missing_cell, |value| {
            cell(
                fmt::short(value, sep),
                SortKey::Int(i128::from(value.ten_thousandths())),
            )
        }),
    ];
    if prices.any() {
        cells.extend(
            [prices.forge_sell, prices.forge_buy, prices.sell_average]
                .into_iter()
                .filter(|shown| *shown)
                .map(|_| missing_cell()),
        );
    }
    Row {
        key,
        depth: 0,
        cells,
    }
}

/// Each character's total value; `None` when it does not fit, zero for one that owns nothing priced.
pub(super) fn by_character(facts: &Facts) -> BTreeMap<u64, Option<Money>> {
    let mut totals: BTreeMap<u64, Option<Money>> = facts
        .characters
        .iter()
        .map(|owner| (owner.id, Some(Money::ZERO)))
        .collect();
    for asset in &facts.assets {
        let id = character_key(asset.character_id);
        let Some(total) = totals.get_mut(&id) else {
            continue;
        };
        if total.is_none() {
            continue;
        }
        let details = type_facts(&facts.types, asset.asset.type_id);
        if !details.valued {
            continue;
        }
        let Some(price) = details.price else {
            continue;
        };
        let Some(value) = stack_value(price, asset.asset.quantity) else {
            *total = None;
            continue;
        };
        *total = match *total {
            Some(sum) => sum.checked_add(value),
            None => None,
        };
    }
    totals
}

#[cfg(test)]
mod tests {
    use mop_core::stock::Asset;

    use super::*;
    use crate::kit::fmt::Separators::{CommaDot, DotComma, SpaceComma};

    const MAIN: i64 = 2_112_000_001;
    const ALT: i64 = 2_112_000_002;
    const HAULER: i64 = 2_112_000_003;
    const EMPTY: u64 = 2_112_000_004;
    const JITA: LocationId = 60_003_760;
    const HOME_FORT: LocationId = 1_035_466_617_946;
    const REFUSED: LocationId = 1_035_466_617_999;
    const FORGE_ID: u32 = 10_000_002;
    const JITA_SYSTEM_ID: u32 = 30_000_142;
    const RAM: TypeId = 11_481;
    const RIFTER: TypeId = 587;
    const CONTAINER: TypeId = 17_365;
    const BLUEPRINT: TypeId = 691;
    /// 480.00 in ten-thousandths.
    const RAM_PRICE: i64 = 4_800_000;
    /// 450.00 in ten-thousandths.
    const RAM_BUY: i64 = 4_500_000;
    /// 505,000.00 in ten-thousandths.
    const RIFTER_PRICE: i64 = 5_050_000_000;
    /// 1,000.00 in ten-thousandths.
    const CONTAINER_PRICE: i64 = 10_000_000;
    /// The Forge sell row's lowest price: 478.60 in ten-thousandths.
    const RAM_FORGE_SELL: i64 = 4_786_000;
    /// The Forge sell row's volume-weighted average: 479.20 in ten-thousandths.
    const RAM_SELL_AVERAGE: i64 = 4_792_000;
    /// The Rifter's Forge sell row: lowest 500,000.00 and average 503,000.00 in ten-thousandths.
    const RIFTER_FORGE_SELL: i64 = 5_000_000_000;
    const RIFTER_SELL_AVERAGE: i64 = 5_030_000_000;

    fn money(ten_thousandths: i64) -> Money {
        Money::from_ten_thousandths(ten_thousandths)
    }

    fn volume(ten_thousandths: i64) -> Volume {
        Volume::from_ten_thousandths(ten_thousandths)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the fixture spells each field of a resolved asset out"
    )]
    fn asset(
        character: i64,
        item: ItemId,
        type_id: TypeId,
        location: LocationId,
        place: LocationId,
        quantity: u64,
        singleton: bool,
        flag: &str,
    ) -> ResolvedAsset {
        ResolvedAsset {
            character_id: character,
            asset: Asset {
                item_id: item,
                type_id,
                location_id: location,
                flag: Some(flag.to_owned()),
                quantity,
                singleton,
            },
            place,
            counts_as_stock: !singleton,
        }
    }

    fn ram(price: Option<Money>) -> TypeFacts {
        TypeFacts {
            name: "R.A.M.- Robotics".to_owned(),
            valued: true,
            price,
            price_note: "Forge buy median".to_owned(),
            forge_sell: Some(money(RAM_FORGE_SELL)),
            forge_buy: Some(money(RAM_BUY)),
            sell_average: Some(money(RAM_SELL_AVERAGE)),
            volume: Some(volume(400)),
            haul_volume: Some(volume(400)),
        }
    }

    fn rifter(price: Option<Money>) -> TypeFacts {
        TypeFacts {
            name: "Rifter".to_owned(),
            valued: true,
            price,
            price_note: "Forge buy median".to_owned(),
            forge_sell: Some(money(RIFTER_FORGE_SELL)),
            forge_buy: None,
            sell_average: Some(money(RIFTER_SELL_AVERAGE)),
            volume: Some(volume(272_890_000)),
            haul_volume: Some(volume(25_000_000)),
        }
    }

    fn container(price: Option<Money>) -> TypeFacts {
        TypeFacts {
            name: "Station Container".to_owned(),
            valued: true,
            price,
            price_note: "Forge buy median".to_owned(),
            forge_sell: Some(money(11_000_000)),
            forge_buy: Some(money(9_000_000)),
            sell_average: Some(money(10_000_000)),
            volume: Some(volume(5_000_000)),
            haul_volume: Some(volume(5_000_000)),
        }
    }

    fn blueprint() -> TypeFacts {
        TypeFacts {
            name: "Rifter Blueprint".to_owned(),
            valued: false,
            price: None,
            price_note: String::new(),
            forge_sell: None,
            forge_buy: None,
            sell_average: None,
            volume: Some(volume(100)),
            haul_volume: Some(volume(100)),
        }
    }

    fn type_map(
        ram_price: Option<Money>,
        rifter_price: Option<Money>,
    ) -> HashMap<TypeId, TypeFacts> {
        HashMap::from([
            (RAM, ram(ram_price)),
            (RIFTER, rifter(rifter_price)),
            (CONTAINER, container(Some(money(CONTAINER_PRICE)))),
            (BLUEPRINT, blueprint()),
        ])
    }

    fn all_prices() -> HashMap<TypeId, TypeFacts> {
        type_map(Some(money(RAM_PRICE)), Some(money(RIFTER_PRICE)))
    }

    fn place_map() -> HashMap<LocationId, PlaceFacts> {
        let forge = Geo {
            region_id: FORGE_ID,
            region: "The Forge".to_owned(),
            system_id: JITA_SYSTEM_ID,
            system: "Jita".to_owned(),
        };
        HashMap::from([
            (
                JITA,
                PlaceFacts {
                    short: "Jita 4-4".to_owned(),
                    full: "Jita IV - Moon 4 - Caldari Navy Assembly Plant".to_owned(),
                    geo: Some(forge.clone()),
                },
            ),
            (
                HOME_FORT,
                PlaceFacts {
                    short: "Home Fort".to_owned(),
                    full: "Home Fort".to_owned(),
                    geo: Some(forge),
                },
            ),
            (
                REFUSED,
                PlaceFacts {
                    short: "Refused".to_owned(),
                    full: "Structure 1035466617999 (no access)".to_owned(),
                    geo: None,
                },
            ),
        ])
    }

    fn owners() -> Vec<Owner> {
        vec![
            Owner {
                id: u64::try_from(MAIN).unwrap(),
                name: "Main Pilot".to_owned(),
                short: "Main".to_owned(),
                updated: Some(1_000),
            },
            Owner {
                id: u64::try_from(ALT).unwrap(),
                name: "Alt Pilot".to_owned(),
                short: "Alt (jEve)".to_owned(),
                updated: Some(900),
            },
            Owner {
                id: u64::try_from(HAULER).unwrap(),
                name: "Hauler Pilot".to_owned(),
                short: "Hauler (jEve)".to_owned(),
                updated: Some(800),
            },
            Owner {
                id: EMPTY,
                name: "Empty Pilot".to_owned(),
                short: "Empty".to_owned(),
                updated: None,
            },
        ]
    }

    /// Twelve stacks across three characters, with containers, loose flags and a blueprint.
    fn twelve_stacks() -> Vec<ResolvedAsset> {
        vec![
            asset(MAIN, 1, RAM, JITA, JITA, 40, false, "Hangar"),
            asset(MAIN, 2, RAM, HOME_FORT, HOME_FORT, 120, false, "Hangar"),
            asset(MAIN, 3, RAM, REFUSED, REFUSED, 3, false, "Hangar"),
            asset(MAIN, 9_001, RIFTER, JITA, JITA, 1, true, "Hangar"),
            asset(MAIN, 9_002, RAM, 9_001, JITA, 10, false, "Cargo"),
            asset(MAIN, 9_003, CONTAINER, JITA, JITA, 1, true, "HangarAll"),
            asset(MAIN, 9_004, RAM, 9_003, JITA, 7, false, "DroneBay"),
            asset(MAIN, 9_005, RAM, 9_003, JITA, 2, false, "Hangar"),
            asset(ALT, 5_001, RAM, JITA, JITA, 60, false, "Hangar"),
            asset(ALT, 5_002, BLUEPRINT, JITA, JITA, 1, true, "Hangar"),
            asset(HAULER, 6_001, RAM, JITA, JITA, 5, false, "Hangar"),
            asset(HAULER, 6_002, RAM, HOME_FORT, HOME_FORT, 4, false, "Cargo"),
        ]
    }

    fn names() -> HashMap<ItemId, String> {
        HashMap::from([(9_003, "Main Box".to_owned())])
    }

    fn facts() -> Facts {
        Facts {
            assets: twelve_stacks(),
            types: all_prices(),
            places: place_map(),
            names: names(),
            characters: owners(),
        }
    }

    fn facts_with(assets: Vec<ResolvedAsset>, types: HashMap<TypeId, TypeFacts>) -> Facts {
        Facts {
            assets,
            types,
            places: place_map(),
            names: names(),
            characters: owners(),
        }
    }

    fn text(row: &Row) -> Vec<&str> {
        row.cells.iter().map(|cell| cell.text.as_str()).collect()
    }

    fn find(data: &Items, item_id: ItemId) -> &Stack {
        data.entries
            .iter()
            .find(|entry| entry.item_id == item_id)
            .unwrap_or_else(|| panic!("no entry {item_id}"))
    }

    fn row_for(data: &Items, item_id: ItemId) -> &Row {
        let key = item_key(item_id);
        data.rows
            .iter()
            .find(|row| row.key == key)
            .unwrap_or_else(|| panic!("no row {item_id}"))
    }

    fn places_of(facts: &Facts) -> Places {
        places(facts, &Pick::All).expect("the places build")
    }

    fn labels(rows: &Places, indices: &[usize]) -> Vec<String> {
        indices
            .iter()
            .filter_map(|&index| rows.entries.get(index))
            .map(|entry| entry.label.clone())
            .collect()
    }

    type Shaped = (u32, String, Option<i64>, usize);

    fn shape(places: &Places) -> Vec<Shaped> {
        places
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.depth,
                    entry.label.clone(),
                    entry.value.map(|value| value.ten_thousandths()),
                    entry.unpriced,
                )
            })
            .collect()
    }

    fn shaped(depth: u32, label: &str, value: Option<i64>, unpriced: usize) -> Shaped {
        (depth, label.to_owned(), value, unpriced)
    }

    #[test]
    fn places_rows_sum_their_values_in_order_and_carry_trails_and_fulls() {
        let built = places_of(&facts());
        assert!(!built.too_large);
        assert_eq!(
            shape(&built),
            vec![
                shaped(0, "All places", Some(6_264_800_000), 0),
                shaped(1, "The Forge", Some(6_250_400_000), 0),
                shaped(2, "Jita", Some(6_250_400_000), 0),
                shaped(3, "Jita 4-4", Some(5_655_200_000), 0),
                shaped(4, "Hangar", Some(5_564_000_000), 0),
                shaped(4, "Rifter", Some(48_000_000), 0),
                shaped(4, "Main Box", Some(43_200_000), 0),
                shaped(3, "Home Fort", Some(595_200_000), 0),
                shaped(4, "Hangar", Some(576_000_000), 0),
                shaped(4, "Cargo", Some(19_200_000), 0),
                shaped(1, "Unknown region", Some(14_400_000), 0),
                shaped(2, "Unknown system", Some(14_400_000), 0),
                shaped(3, "Refused", Some(14_400_000), 0),
            ]
        );
        let root = built.entries.first().unwrap();
        assert_eq!(root.spot, Spot::All);
        assert_eq!(root.trail, "");
        assert_eq!(root.full, None);
        assert!(root.has_children);
        assert_eq!(root.structure, None);

        let jita = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Place(JITA))
            .unwrap();
        assert_eq!(
            jita.full.as_deref(),
            Some("Jita IV - Moon 4 - Caldari Navy Assembly Plant")
        );
        assert_eq!(jita.trail, "Jita, The Forge");
        assert_eq!(jita.structure, None);
        assert!(jita.has_children);

        let home = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Place(HOME_FORT))
            .unwrap();
        assert_eq!(home.full, None);
        assert_eq!(home.structure, Some(HOME_FORT));

        let refused = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Place(REFUSED))
            .unwrap();
        assert_eq!(refused.trail, "");
        assert_eq!(refused.structure, Some(REFUSED));
        assert!(!refused.has_children);
        assert_eq!(
            refused.full.as_deref(),
            Some("Structure 1035466617999 (no access)")
        );

        let loose = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Loose(JITA, "Hangar".to_owned()))
            .unwrap();
        assert_eq!(loose.trail, "Jita 4-4, Jita");
        assert_eq!(loose.full, None);
        assert_eq!(loose.structure, None);

        let container = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Container(9_003))
            .unwrap();
        assert_eq!(container.label, "Main Box");
        assert_eq!(container.trail, "Jita 4-4, Jita");

        let system = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::System(Some(JITA_SYSTEM_ID)))
            .unwrap();
        assert_eq!(system.trail, "The Forge");
        let unknown_region = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Region(None))
            .unwrap();
        assert_eq!(unknown_region.trail, "");
        let unknown_system = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::System(None))
            .unwrap();
        assert_eq!(unknown_system.trail, "");
    }

    #[test]
    fn loose_and_top_container_rows_add_up_to_the_place() {
        let built = places_of(&facts());
        for place in [JITA, HOME_FORT] {
            let place_row = built
                .entries
                .iter()
                .find(|entry| entry.spot == Spot::Place(place))
                .unwrap();
            let start = built
                .entries
                .iter()
                .position(|entry| entry.spot == Spot::Place(place))
                .unwrap();
            let mut child_value: Option<Money> = None;
            let mut children = 0_usize;
            for entry in built.entries.iter().skip(start + 1) {
                if entry.depth <= place_row.depth {
                    break;
                }
                if entry.depth != place_row.depth + 1 {
                    continue;
                }
                children += 1;
                if let Some(value) = entry.value {
                    child_value = Some(match child_value {
                        Some(sum) => sum.checked_add(value).unwrap(),
                        None => value,
                    });
                }
            }
            assert!(children > 0, "place {place} has row children");
            assert_eq!(child_value, place_row.value, "place {place}");
        }
        let refused = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Place(REFUSED))
            .unwrap();
        assert!(!refused.has_children);
        assert_eq!(refused.value, Some(money(14_400_000)));
    }

    #[test]
    fn a_place_without_containers_and_one_flag_hides_its_loose_row() {
        let built = places_of(&facts());
        assert!(
            built
                .entries
                .iter()
                .all(|entry| entry.spot != Spot::Loose(REFUSED, "Hangar".to_owned()))
        );
        assert!(
            built
                .entries
                .iter()
                .any(|entry| entry.spot == Spot::Loose(HOME_FORT, "Hangar".to_owned()))
        );
        assert!(
            built
                .entries
                .iter()
                .any(|entry| entry.spot == Spot::Loose(JITA, "Hangar".to_owned()))
        );
    }

    #[test]
    fn flag_labels_name_the_storage_kind() {
        assert_eq!(flag_label(Some("Hangar")), "Hangar");
        assert_eq!(flag_label(Some("HangarAll")), "Hangar");
        assert_eq!(flag_label(Some("HiSlot7")), "Fitted");
        assert_eq!(flag_label(Some("Implant")), "Fitted");
        assert_eq!(flag_label(None), "Other");
        assert_eq!(flag_label(Some("")), "Other");
        assert_eq!(flag_label(Some("AssetSafety")), "Asset safety");
        assert_eq!(flag_label(Some("Deliveries")), "Deliveries");
        assert_eq!(flag_label(Some("DroneBay")), "Drone bay");
        assert_eq!(flag_label(Some("Cargo")), "Cargo");
        assert_eq!(flag_label(Some("FleetHangar")), "Fleet hangar");
        assert_eq!(flag_label(Some("Unlocked")), "Unlocked");
    }

    #[test]
    fn container_names_replace_the_type_name_in_places_and_items() {
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let built = places_of(&facts());
        assert!(
            built
                .entries
                .iter()
                .any(|entry| entry.spot == Spot::Container(9_003) && entry.label == "Main Box")
        );
        assert!(
            built
                .entries
                .iter()
                .any(|entry| entry.spot == Spot::Container(9_001) && entry.label == "Rifter")
        );
        let inside = find(&data, 9_004);
        assert_eq!(inside.inside, "Main Box");
        assert_eq!(inside.inside_note.as_deref(), Some("Drone bay"));
        let rifter_inside = find(&data, 9_002);
        assert_eq!(rifter_inside.inside, "Rifter");
        assert_eq!(rifter_inside.inside_note.as_deref(), Some("Cargo"));
        let top = find(&data, 9_003);
        assert_eq!(top.inside, "Hangar");
        assert_eq!(top.inside_note, None);
    }

    #[test]
    fn an_unpriced_type_leaves_its_value_short_and_is_counted() {
        let facts = facts_with(twelve_stacks(), type_map(Some(money(RAM_PRICE)), None));
        let built = places_of(&facts);
        let jita = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Place(JITA))
            .unwrap();
        assert_eq!(
            jita.value.map(|value| value.ten_thousandths()),
            Some(605_200_000)
        );
        assert_eq!(jita.unpriced, 1);
        let root = built.entries.first().unwrap();
        assert_eq!(root.unpriced, 1);
        assert_eq!(
            root.value.map(|value| value.ten_thousandths()),
            Some(1_214_800_000)
        );
        let loose = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Loose(JITA, "Hangar".to_owned()))
            .unwrap();
        assert_eq!(loose.unpriced, 1);
        assert_eq!(
            loose.value.map(|value| value.ten_thousandths()),
            Some(514_000_000)
        );
        let container = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Container(9_001))
            .unwrap();
        assert_eq!(container.unpriced, 0);
    }

    #[test]
    fn a_blueprint_is_not_valued_and_not_counted_as_unpriced() {
        let built = places_of(&facts());
        let jita = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Place(JITA))
            .unwrap();
        assert_eq!(jita.unpriced, 0);
        assert_eq!(
            jita.value.map(|value| value.ten_thousandths()),
            Some(5_655_200_000)
        );
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let blueprint = find(&data, 5_002);
        assert!(!blueprint.valued);
        assert!(!blueprint.unpriced);
        assert_eq!(blueprint.value, None);
        let cell = &row_for(&data, 5_002).cells[5];
        assert_eq!(cell.text, fmt::MISSING);
        assert_eq!(cell.key, SortKey::Missing);
        assert_eq!(cell.plain, "");
    }

    #[test]
    fn with_no_prices_every_place_value_is_missing() {
        let mut types = type_map(None, None);
        types.get_mut(&CONTAINER).unwrap().price = None;
        let facts = facts_with(twelve_stacks(), types);
        let built = places_of(&facts);
        assert!(built.entries.iter().all(|entry| entry.value.is_none()));
        assert_eq!(built.entries.first().unwrap().unpriced, 3);
    }

    #[test]
    fn a_value_too_large_for_money_shows_dashes_and_keeps_the_tree() {
        let huge = type_map(Some(money(i64::MAX / 2)), Some(money(RIFTER_PRICE)));
        let built = places_of(&facts_with(twelve_stacks(), huge));
        assert!(built.too_large);
        assert!(built.entries.iter().all(|entry| entry.value.is_none()));
    }

    #[test]
    fn a_sum_too_large_for_money_flags_the_tree() {
        let price = money(i64::MAX / 4);
        let huge = type_map(Some(price), Some(money(RIFTER_PRICE)));
        let assets = vec![
            asset(MAIN, 1, RAM, JITA, JITA, 2, false, "Hangar"),
            asset(MAIN, 2, RAM, JITA, JITA, 2, false, "Hangar"),
            asset(MAIN, 3, RIFTER, REFUSED, REFUSED, 1, true, "Hangar"),
        ];
        let built = places_of(&facts_with(assets, huge));
        assert!(built.too_large);
        let root = built.entries.first().unwrap();
        assert_eq!(root.value, None);
        let refused = built
            .entries
            .iter()
            .find(|entry| entry.spot == Spot::Place(REFUSED))
            .unwrap();
        assert_eq!(
            refused.value.map(|value| value.ten_thousandths()),
            Some(RIFTER_PRICE)
        );
    }

    #[test]
    fn a_search_keeps_a_match_and_its_ancestors_in_tree_order() {
        let built = places_of(&facts());
        assert_eq!(
            labels(&built, &search_places(&built.entries, "rifter")),
            vec!["All places", "The Forge", "Jita", "Jita 4-4", "Rifter"]
        );
        assert!(
            !labels(&built, &search_places(&built.entries, "rifter"))
                .contains(&"Home Fort".to_owned())
        );
        assert_eq!(search_places(&built.entries, "").len(), 13);
        assert_eq!(search_places(&built.entries, "   ").len(), 13);
        assert!(search_places(&built.entries, "zzz").is_empty());
        assert_eq!(
            labels(&built, &search_places(&built.entries, "  RIFTER  ")),
            labels(&built, &search_places(&built.entries, "rifter"))
        );
        assert_eq!(
            labels(&built, &search_places(&built.entries, "main box")),
            vec!["All places", "The Forge", "Jita", "Jita 4-4", "Main Box"]
        );
    }

    #[test]
    fn search_places_keeps_the_totals_of_the_matched_rows() {
        let built = places_of(&facts());
        let indices = search_places(&built.entries, "rifter");
        let values: Vec<Option<i64>> = indices
            .iter()
            .map(|&index| {
                built
                    .entries
                    .get(index)
                    .and_then(|entry| entry.value)
                    .map(|value| value.ten_thousandths())
            })
            .collect();
        assert_eq!(
            values,
            vec![
                Some(6_264_800_000),
                Some(6_250_400_000),
                Some(6_250_400_000),
                Some(5_655_200_000),
                Some(48_000_000),
            ]
        );
        let unpriced: Vec<usize> = indices
            .iter()
            .filter_map(|&index| built.entries.get(index))
            .map(|entry| entry.unpriced)
            .collect();
        assert_eq!(unpriced, vec![0, 0, 0, 0, 0]);
    }

    #[test]
    fn default_rows_show_all_places_and_the_regions_only() {
        let built = places_of(&facts());
        let folds = Folds::default();
        let shown = visible(&built.entries, &folds);
        assert_eq!(
            labels(&built, &shown),
            vec!["All places", "The Forge", "Unknown region"]
        );
    }

    #[test]
    fn expand_all_opens_every_row_and_collapse_all_leaves_the_regions_showing() {
        let built = places_of(&facts());
        let mut folds = Folds::default();

        folds.expand_all();
        let shown = visible(&built.entries, &folds);
        assert_eq!(shown, (0..built.entries.len()).collect::<Vec<_>>());
        assert!(
            !folds.folded(&Spot::Region(Some(99_999_999))),
            "a later place is open"
        );

        folds.collapse_all();
        let shown = visible(&built.entries, &folds);
        assert_eq!(
            labels(&built, &shown),
            vec!["All places", "The Forge", "Unknown region"]
        );
        assert!(
            folds.folded(&Spot::Region(Some(99_999_999))),
            "a later place is folded"
        );
        assert!(!folds.folded(&Spot::All), "All places stays open");

        folds.set(Spot::Region(Some(FORGE_ID)), false);
        let shown = visible(&built.entries, &folds);
        assert_eq!(
            labels(&built, &shown),
            vec!["All places", "The Forge", "Jita", "Unknown region"]
        );

        folds.set(Spot::System(Some(JITA_SYSTEM_ID)), true);
        let shown = visible(&built.entries, &folds);
        assert_eq!(
            labels(&built, &shown),
            vec!["All places", "The Forge", "Jita", "Unknown region"]
        );
    }

    #[test]
    fn folds_save_and_load_every_kind_of_row() {
        let spots = [
            (Spot::All, true),
            (Spot::Region(None), true),
            (Spot::Region(Some(FORGE_ID)), false),
            (Spot::System(None), false),
            (Spot::System(Some(JITA_SYSTEM_ID)), true),
            (Spot::Place(JITA), false),
            (Spot::Loose(HOME_FORT, "Hangar".to_owned()), true),
            (Spot::Container(9_003), false),
        ];
        for open_unseen in [false, true] {
            let mut folds = Folds {
                entries: BTreeMap::new(),
                open_unseen,
            };
            for (spot, folded) in &spots {
                folds.set(spot.clone(), *folded);
            }
            assert_eq!(Folds::from_text(&folds.to_text()), folds);
        }
        for rubbish in [
            "",
            "no",
            "{\"open_unseen\":true}",
            "{\"open_unseen\":true,\"folds\":[{}]}",
        ] {
            assert_eq!(Folds::from_text(rubbish), Folds::default(), "{rubbish:?}");
        }
    }

    #[test]
    fn items_that_hold_each_other_are_an_error() {
        let assets = vec![
            asset(MAIN, 1, RAM, 2, JITA, 1, false, "Hangar"),
            asset(MAIN, 2, RAM, 1, JITA, 1, false, "Hangar"),
        ];
        let facts = facts_with(assets, all_prices());
        assert_eq!(places(&facts, &Pick::All), Err(TreeError::Loop));
        assert_eq!(
            TreeError::Loop.to_string(),
            "Could not show the places: items hold each other."
        );
    }

    #[test]
    fn the_pick_filters_the_places_tree() {
        let facts = facts();
        let only_hauler = Pick::Only(BTreeSet::from([u64::try_from(HAULER).unwrap()]));
        let built = places(&facts, &only_hauler).expect("the places build");
        assert_eq!(
            built.entries.first().and_then(|entry| entry.value),
            Some(money(43_200_000))
        );
        assert!(
            built
                .entries
                .iter()
                .all(|entry| !matches!(entry.spot, Spot::Place(REFUSED)))
        );
        let nobody = places(&facts, &Pick::Only(BTreeSet::new())).expect("the places build");
        assert_eq!(nobody.entries.len(), 1);
        let root = nobody.entries.first().unwrap();
        assert_eq!(root.value, None);
        assert!(!root.has_children);
    }

    #[test]
    fn the_unknown_region_always_comes_last_even_with_the_highest_value() {
        let assets = vec![
            asset(MAIN, 1, RIFTER, REFUSED, REFUSED, 1, true, "Hangar"),
            asset(MAIN, 2, RAM, JITA, JITA, 1, false, "Hangar"),
        ];
        let built = places_of(&facts_with(assets, all_prices()));
        let regions: Vec<Spot> = built
            .entries
            .iter()
            .filter(|entry| entry.depth == 1)
            .map(|entry| entry.spot.clone())
            .collect();
        assert_eq!(
            regions,
            vec![Spot::Region(Some(FORGE_ID)), Spot::Region(None)]
        );
    }

    #[test]
    fn all_places_lists_each_stack_with_its_units_volume_and_value() {
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        assert_eq!(
            text(&data.rows[0]),
            vec!["Rifter", "Main", "Jita 4-4", "1", "27,289", "505,000",]
        );
        assert_eq!(
            text(&data.rows[1]),
            vec![
                "R.A.M.- Robotics",
                "Main",
                "Home Fort",
                "120",
                "4.8",
                "57,600",
            ]
        );
        assert_eq!(
            text(&data.rows[2]),
            vec![
                "R.A.M.- Robotics",
                "Alt (jEve)",
                "Jita 4-4",
                "60",
                "2.4",
                "28,800",
            ]
        );
        assert_eq!(
            text(&data.rows[3]),
            vec![
                "R.A.M.- Robotics",
                "Main",
                "Jita 4-4",
                "40",
                "1.6",
                "19,200",
            ]
        );
        let ram_inside = find(&data, 9_002);
        assert_eq!(ram_inside.value, Some(money(48_000_000)));
        let row = row_for(&data, 9_002);
        assert_eq!(
            text(row),
            vec!["R.A.M.- Robotics", "Main", "Jita 4-4", "10", "0.4", "4,800",]
        );
        assert_eq!(
            data.totals,
            Totals {
                stacks: 12,
                volume: Some(volume(277_990_500)),
                value: Some(money(6_264_800_000)),
                unpriced: BTreeMap::new(),
                too_large: false,
            }
        );
    }

    #[test]
    fn rows_have_empty_plain_text_and_exact_sort_keys() {
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let row = row_for(&data, 2);
        assert!(row.cells.iter().all(|cell| cell.plain.is_empty()));
        assert_eq!(
            row.cells[0].key,
            SortKey::Text("r.a.m.- robotics".to_owned())
        );
        assert_eq!(row.cells[1].key, SortKey::Text("main".to_owned()));
        assert_eq!(row.cells[2].key, SortKey::Text("home fort".to_owned()));
        assert_eq!(row.cells[3].key, SortKey::Int(120));
        assert_eq!(row.cells[4].key, SortKey::Int(48_000));
        assert_eq!(row.cells[5].key, SortKey::Int(576_000_000));
    }

    #[test]
    fn every_spot_kind_filters_the_stacks() {
        let facts = facts();
        let ids = |spot: &Spot| -> BTreeSet<ItemId> {
            items(
                &facts,
                &Pick::All,
                spot,
                "",
                Group::None,
                PriceColumns::default(),
                CommaDot,
            )
            .entries
            .iter()
            .map(|entry| entry.item_id)
            .collect()
        };
        assert_eq!(ids(&Spot::All).len(), 12);
        let forge = ids(&Spot::Region(Some(FORGE_ID)));
        assert_eq!(forge.len(), 11);
        assert!(!forge.contains(&3));
        assert_eq!(
            ids(&Spot::Region(None)),
            BTreeSet::from([3]),
            "the unknown region keeps only places without geography"
        );
        let jita_system = ids(&Spot::System(Some(JITA_SYSTEM_ID)));
        assert_eq!(jita_system.len(), 11);
        assert!(!jita_system.contains(&3));
        assert_eq!(ids(&Spot::System(None)), BTreeSet::from([3]));
        assert_eq!(
            ids(&Spot::Place(JITA)),
            BTreeSet::from([1, 9_001, 9_002, 9_003, 9_004, 9_005, 5_001, 5_002, 6_001])
        );
        assert_eq!(
            ids(&Spot::Loose(JITA, "Hangar".to_owned())),
            BTreeSet::from([1, 9_001, 9_003, 5_001, 5_002, 6_001])
        );
        assert_eq!(
            ids(&Spot::Loose(HOME_FORT, "Cargo".to_owned())),
            BTreeSet::from([6_002])
        );
        assert_eq!(ids(&Spot::Container(9_003)), BTreeSet::from([9_004, 9_005]));
        assert_eq!(ids(&Spot::Container(9_001)), BTreeSet::from([9_002]));
        assert!(ids(&Spot::Region(Some(999))).is_empty());
        assert!(ids(&Spot::System(Some(999))).is_empty());
    }

    #[test]
    fn the_in_column_replaces_place_for_place_loose_and_container_spots() {
        let facts = facts();
        let in_column = |spot: &Spot| -> Vec<String> {
            items(
                &facts,
                &Pick::All,
                spot,
                "",
                Group::None,
                PriceColumns::default(),
                CommaDot,
            )
            .rows
            .iter()
            .filter_map(|row| row.cells.get(2).map(|cell| cell.text.clone()))
            .collect()
        };
        let all = in_column(&Spot::All);
        assert!(all.contains(&"Jita 4-4".to_owned()));
        let place = in_column(&Spot::Place(JITA));
        assert!(place.contains(&"Hangar".to_owned()));
        assert!(place.contains(&"Main Box".to_owned()));
        assert!(place.contains(&"Rifter".to_owned()));
        assert!(!place.contains(&"Jita 4-4".to_owned()));
        let loose = in_column(&Spot::Loose(JITA, "Hangar".to_owned()));
        assert!(loose.iter().all(|text| text == "Hangar"));
        let container = in_column(&Spot::Container(9_003));
        assert!(container.iter().all(|text| text == "Main Box"));
    }

    #[test]
    fn a_container_filter_includes_what_is_nested_at_any_depth_but_not_the_container() {
        let assets = vec![
            asset(MAIN, 9_001, RIFTER, JITA, JITA, 1, true, "Hangar"),
            asset(MAIN, 9_002, RIFTER, 9_001, JITA, 1, true, "Cargo"),
            asset(MAIN, 9_003, RAM, 9_002, JITA, 1, false, "Cargo"),
        ];
        let facts = facts_with(assets, all_prices());
        let data = items(
            &facts,
            &Pick::All,
            &Spot::Container(9_001),
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let ids: BTreeSet<ItemId> = data.entries.iter().map(|entry| entry.item_id).collect();
        assert_eq!(ids, BTreeSet::from([9_002, 9_003]));
        assert_eq!(data.entries.len(), 2);
        let nested = find(&data, 9_003);
        assert_eq!(nested.inside, "Rifter");
        assert_eq!(nested.inside_note.as_deref(), Some("Cargo"));
    }

    #[test]
    fn the_query_keeps_only_matching_item_names() {
        let facts = facts();
        let data = items(
            &facts,
            &Pick::All,
            &Spot::All,
            "  r.a.m.  ",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        assert_eq!(data.entries.len(), 9);
        assert!(
            data.entries
                .iter()
                .all(|entry| entry.name == "R.A.M.- Robotics")
        );
        assert_eq!(data.totals.stacks, 9);
        assert_eq!(data.totals.value, Some(money(1_204_800_000)));
        let none = items(
            &facts,
            &Pick::All,
            &Spot::All,
            "zzz",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        assert!(none.entries.is_empty());
        assert_eq!(none.totals.stacks, 0);
        assert_eq!(none.totals.volume, Some(Volume::default()));
        assert_eq!(none.totals.value, Some(Money::ZERO));
        assert!(!none.totals.too_large);
        assert!(none.rows.is_empty());
    }

    #[test]
    fn an_unpriced_type_is_last_shows_unpriced_and_counts_its_units() {
        let facts = facts_with(twelve_stacks(), type_map(Some(money(RAM_PRICE)), None));
        let data = items(
            &facts,
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let rifter_row = row_for(&data, 9_001);
        assert_eq!(rifter_row.cells[0].text, "Rifter");
        let value_cell = &rifter_row.cells[5];
        assert_eq!(value_cell.text, "Unpriced");
        assert_eq!(value_cell.key, SortKey::Missing);
        assert_eq!(value_cell.plain, "");
        let last = data.rows.last().unwrap();
        assert_eq!(last.cells[0].text, "Rifter Blueprint");
        assert_eq!(
            data.totals.value,
            Some(money(1_214_800_000)),
            "the priced stacks still add up"
        );
        let unpriced = &data.totals.unpriced[&RIFTER];
        assert_eq!(unpriced.name, "Rifter");
        assert_eq!(unpriced.units, Some(1));
        assert_eq!(data.totals.unpriced_names(), vec!["Rifter".to_owned()]);
    }

    #[test]
    fn unpriced_units_add_up_per_type_and_become_missing_on_overflow() {
        let assets = vec![
            asset(MAIN, 1, RIFTER, JITA, JITA, 2, false, "Hangar"),
            asset(ALT, 2, RIFTER, JITA, JITA, 3, false, "Hangar"),
            asset(ALT, 3, RAM, JITA, JITA, 5, false, "Hangar"),
        ];
        let facts = facts_with(assets, type_map(Some(money(RAM_PRICE)), None));
        let data = items(
            &facts,
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let rifter = &data.totals.unpriced[&RIFTER];
        assert_eq!(rifter.units, Some(5));
        assert_eq!(data.totals.unpriced.len(), 1);
        assert_eq!(data.totals.unpriced_names(), vec!["Rifter".to_owned()]);

        let overflow = vec![
            asset(MAIN, 1, RIFTER, JITA, JITA, u64::MAX, false, "Hangar"),
            asset(ALT, 2, RIFTER, JITA, JITA, 1, false, "Hangar"),
        ];
        let facts = facts_with(overflow, type_map(Some(money(RAM_PRICE)), None));
        let data = items(
            &facts,
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        assert_eq!(data.totals.unpriced[&RIFTER].units, None);
    }

    #[test]
    fn a_blueprint_shows_a_dash_and_is_not_counted_as_unpriced() {
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let entry = find(&data, 5_002);
        assert!(!entry.valued);
        assert_eq!(entry.value, None);
        assert!(data.totals.unpriced.is_empty());
        let row = row_for(&data, 5_002);
        assert_eq!(row.cells[5].text, fmt::MISSING);
        assert_eq!(row.cells[5].key, SortKey::Missing);
        assert_eq!(data.totals.value, Some(money(6_264_800_000)));
    }

    #[test]
    fn the_highest_buy_price_prices_ram_and_leaves_the_rifter_unpriced() {
        let facts = facts_with(twelve_stacks(), type_map(Some(money(RAM_BUY)), None));
        let data = items(
            &facts,
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let home = find(&data, 2);
        assert_eq!(home.value, Some(money(540_000_000)));
        let home_row = row_for(&data, 2);
        assert_eq!(home_row.cells[5].text, "54,000");
        let alt_row = row_for(&data, 5_001);
        assert_eq!(alt_row.cells[5].text, "27,000");
        let rifter_row = row_for(&data, 9_001);
        assert_eq!(rifter_row.cells[0].text, "Rifter");
        assert_eq!(rifter_row.cells[5].text, "Unpriced");
        assert_eq!(data.entries.len(), 12);
    }

    #[test]
    fn a_singleton_uses_its_volume_and_a_stack_its_haul_volume() {
        let singleton = vec![asset(MAIN, 9_001, RIFTER, JITA, JITA, 1, true, "Hangar")];
        let data = items(
            &facts_with(singleton, all_prices()),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        assert_eq!(row_for(&data, 9_001).cells[4].text, "27,289");
        let stack = vec![asset(MAIN, 9_001, RIFTER, JITA, JITA, 1, false, "Hangar")];
        let data = items(
            &facts_with(stack, all_prices()),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        assert_eq!(row_for(&data, 9_001).cells[4].text, "2,500");
    }

    #[test]
    fn a_stack_with_no_volume_shows_a_dash() {
        let mut types = all_prices();
        types.get_mut(&RAM).unwrap().haul_volume = None;
        let assets = vec![asset(MAIN, 1, RAM, JITA, JITA, 40, false, "Hangar")];
        let data = items(
            &facts_with(assets, types),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        let cell = &row_for(&data, 1).cells[4];
        assert_eq!(cell.text, fmt::MISSING);
        assert_eq!(cell.key, SortKey::Missing);
    }

    #[test]
    fn a_value_too_large_for_money_shows_a_dash_in_the_footer() {
        let huge = type_map(Some(money(i64::MAX / 2)), Some(money(RIFTER_PRICE)));
        let facts = facts_with(twelve_stacks(), huge);
        let data = items(
            &facts,
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            PriceColumns::default(),
            CommaDot,
        );
        assert!(data.totals.too_large);
        assert_eq!(data.totals.value, None);
        assert_eq!(data.totals.stacks, 12);
        let ram = find(&data, 2);
        assert!(ram.too_large);
        assert_eq!(ram.value, None);
        assert_eq!(row_for(&data, 9_001).cells[5].text, "505,000");
    }

    #[test]
    fn grouping_by_character_puts_the_groups_in_name_order_and_keeps_the_stacks() {
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::Character,
            PriceColumns::default(),
            CommaDot,
        );
        let groups: Vec<&Row> = data.rows.iter().filter(|row| row.depth == 0).collect();
        assert_eq!(
            groups
                .iter()
                .map(|row| row.cells[0].text.as_str())
                .collect::<Vec<_>>(),
            vec!["Alt (jEve)", "Hauler (jEve)", "Main"]
        );
        assert_eq!(
            groups
                .iter()
                .map(|row| row.cells[5].text.as_str())
                .collect::<Vec<_>>(),
            vec!["28,800", "4,320", "593,360"]
        );
        assert_eq!(
            groups[0].cells[3].text,
            fmt::MISSING,
            "only Item groups sum units"
        );
        assert_eq!(groups[0].cells[4].text, "2.41");
        let main_index = data
            .rows
            .iter()
            .position(|row| row.depth == 0 && row.cells[0].text == "Main")
            .unwrap();
        let main: Vec<&Row> = data
            .rows
            .iter()
            .skip(main_index + 1)
            .take_while(|row| row.depth == 1)
            .collect();
        assert_eq!(main.len(), 8);
        assert_eq!(
            main.iter()
                .map(|row| row.cells[0].text.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Rifter",
                "R.A.M.- Robotics",
                "R.A.M.- Robotics",
                "R.A.M.- Robotics",
                "R.A.M.- Robotics",
                "R.A.M.- Robotics",
                "Station Container",
                "R.A.M.- Robotics",
            ]
        );
        assert_eq!(main[0].cells[5].text, "505,000");
    }

    #[test]
    fn grouping_by_item_sums_units_and_value_and_a_missing_price_shows_a_dash() {
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::Item,
            PriceColumns::default(),
            CommaDot,
        );
        let groups: Vec<&Row> = data.rows.iter().filter(|row| row.depth == 0).collect();
        assert_eq!(
            groups
                .iter()
                .map(|row| row.cells[0].text.as_str())
                .collect::<Vec<_>>(),
            vec![
                "R.A.M.- Robotics",
                "Rifter",
                "Rifter Blueprint",
                "Station Container"
            ]
        );
        assert_eq!(
            text(groups[0]),
            vec!["R.A.M.- Robotics", "", "", "251", "10.04", "120,480"]
        );
        assert_eq!(
            text(groups[1]),
            vec!["Rifter", "", "", "1", "27,289", "505,000"]
        );
        assert_eq!(
            text(groups[2]),
            vec!["Rifter Blueprint", "", "", "1", "0.01", fmt::MISSING]
        );
        assert_eq!(
            text(groups[3]),
            vec!["Station Container", "", "", "1", "500", "1,000"]
        );

        let facts = facts_with(twelve_stacks(), type_map(Some(money(RAM_PRICE)), None));
        let data = items(
            &facts,
            &Pick::All,
            &Spot::All,
            "",
            Group::Item,
            PriceColumns::default(),
            CommaDot,
        );
        let groups: Vec<&Row> = data.rows.iter().filter(|row| row.depth == 0).collect();
        let rifter_group = groups
            .iter()
            .find(|row| row.cells[0].text == "Rifter")
            .unwrap();
        assert_eq!(rifter_group.cells[5].text, fmt::MISSING);
        let detail = &data.groups[&rifter_group.key];
        assert_eq!(detail.value, None);
        assert_eq!(
            detail.marker_hover().as_deref(),
            Some("1 item type not priced")
        );
        assert_eq!(detail.value_text(CommaDot), fmt::MISSING);
    }

    #[test]
    fn grouping_by_place_uses_the_short_place_name() {
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::Place,
            PriceColumns::default(),
            CommaDot,
        );
        let groups: Vec<&Row> = data.rows.iter().filter(|row| row.depth == 0).collect();
        assert_eq!(
            groups
                .iter()
                .map(|row| row.cells[0].text.as_str())
                .collect::<Vec<_>>(),
            vec!["Home Fort", "Jita 4-4", "Refused"]
        );
        assert_eq!(groups[0].cells[5].text, "59,520");
        assert_eq!(groups[1].cells[5].text, "565,520");
        assert_eq!(groups[2].cells[5].text, "1,440");
    }

    #[test]
    fn optional_price_columns_show_the_forge_rows_per_unit() {
        let prices = PriceColumns {
            forge_sell: true,
            forge_buy: true,
            sell_average: true,
        };
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            prices,
            CommaDot,
        );
        let ram = row_for(&data, 2);
        assert_eq!(
            text(ram),
            vec![
                "R.A.M.- Robotics",
                "Main",
                "Home Fort",
                "120",
                "4.8",
                "57,600",
                "478.60",
                "450.00",
                "479.20",
            ]
        );
        let rifter = row_for(&data, 9_001);
        assert_eq!(
            text(rifter),
            vec![
                "Rifter",
                "Main",
                "Jita 4-4",
                "1",
                "27,289",
                "505,000",
                "500,000",
                fmt::MISSING,
                "503,000",
            ]
        );
    }

    #[test]
    fn a_blueprint_has_no_optional_price() {
        let prices = PriceColumns {
            forge_sell: true,
            forge_buy: true,
            sell_average: true,
        };
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::None,
            prices,
            CommaDot,
        );
        let row = row_for(&data, 5_002);
        assert_eq!(
            &row.cells[6..],
            &[missing_cell(), missing_cell(), missing_cell()]
        );
    }

    #[test]
    fn the_saved_choices_parse_and_a_bad_group_is_none() {
        assert_eq!(Group::from_setting("nothing"), Group::None);
        assert_eq!(Group::None.setting(), "nothing");
        assert_eq!(Group::None.label(), "None");
        assert_eq!(Group::from_setting("place"), Group::Place);
        assert_eq!(Group::from_setting("character"), Group::Character);
        assert_eq!(Group::from_setting("item"), Group::Item);
        assert_eq!(Group::from_setting("bad"), Group::None);
        assert_eq!(
            Group::ALL.map(Group::label),
            ["None", "Place", "Character", "Item"]
        );

        let all = PriceColumns::from_text("forge_sell,forge_buy,sell_average");
        assert_eq!(all.text(), "forge_sell,forge_buy,sell_average");
        assert_eq!(
            PriceColumns::from_text("bogus,forge_buy").text(),
            "forge_buy"
        );
        assert_eq!(PriceColumns::default().text(), "");
        let mut prices = PriceColumns::default();
        prices.set("forge_sell", true);
        assert!(prices.shown("forge_sell"));
        assert!(prices.any());
        assert!(!prices.shown("nope"));
    }

    #[test]
    fn by_character_totals_each_owner_and_zero_for_one_owning_nothing_priced() {
        let totals = by_character(&facts());
        assert_eq!(
            totals,
            BTreeMap::from([
                (u64::try_from(MAIN).unwrap(), Some(money(5_933_600_000))),
                (u64::try_from(ALT).unwrap(), Some(money(288_000_000))),
                (u64::try_from(HAULER).unwrap(), Some(money(43_200_000))),
                (EMPTY, Some(Money::ZERO)),
            ])
        );
        let mut types = all_prices();
        types.get_mut(&RIFTER).unwrap().price = Some(money(i64::MAX));
        let assets = vec![
            asset(MAIN, 1, RIFTER, JITA, JITA, 2, false, "Hangar"),
            asset(HAULER, 2, RAM, JITA, JITA, 1, false, "Hangar"),
        ];
        let huge = facts_with(assets, types);
        let totals = by_character(&huge);
        assert_eq!(totals.get(&u64::try_from(MAIN).unwrap()), Some(&None));
        assert_eq!(
            totals.get(&u64::try_from(HAULER).unwrap()),
            Some(&Some(money(RAM_PRICE)))
        );
    }

    #[test]
    fn the_three_separators_apply_to_units_volumes_values_and_prices() {
        let assets = vec![
            asset(MAIN, 1, RAM, JITA, JITA, 1_200, false, "Hangar"),
            asset(MAIN, 2, RAM, HOME_FORT, HOME_FORT, 2, false, "Hangar"),
        ];
        let facts = facts_with(assets, all_prices());
        let prices = PriceColumns {
            forge_sell: true,
            forge_buy: true,
            sell_average: true,
        };
        let check = |sep: Separators, units: &str, volume_m3: &str, value: &str| {
            let data = items(&facts, &Pick::All, &Spot::All, "", Group::None, prices, sep);
            let grouped = row_for(&data, 1);
            assert_eq!(grouped.cells[3].text, units);
            assert_eq!(grouped.cells[4].text, "48");
            assert_eq!(grouped.cells[5].text, value);
            assert_eq!(
                grouped.cells[6].text,
                match sep {
                    CommaDot => "478.60",
                    DotComma | SpaceComma => "478,60",
                }
            );
            assert_eq!(
                grouped.cells[7].text,
                match sep {
                    CommaDot => "450.00",
                    DotComma | SpaceComma => "450,00",
                }
            );
            assert_eq!(
                grouped.cells[8].text,
                match sep {
                    CommaDot => "479.20",
                    DotComma | SpaceComma => "479,20",
                }
            );
            let small = row_for(&data, 2);
            assert_eq!(small.cells[3].text, "2");
            assert_eq!(small.cells[4].text, volume_m3);
            assert_eq!(small.cells[5].text, "960");
        };
        check(CommaDot, "1,200", "0.08", "576,000");
        check(DotComma, "1.200", "0,08", "576.000");
        check(SpaceComma, "1\u{202F}200", "0,08", "576\u{202F}000");
    }

    #[test]
    fn a_place_group_row_shows_a_third_empty_cell_and_missing_price_columns() {
        let prices = PriceColumns {
            forge_sell: true,
            forge_buy: false,
            sell_average: false,
        };
        let data = items(
            &facts(),
            &Pick::All,
            &Spot::All,
            "",
            Group::Character,
            prices,
            CommaDot,
        );
        let group = data.rows.first().unwrap();
        assert_eq!(group.depth, 0);
        assert_eq!(text(group)[0], "Alt (jEve)");
        assert_eq!(group.cells[1].text, "");
        assert_eq!(group.cells[2].text, "");
        assert_eq!(group.cells[6].text, fmt::MISSING);
        assert_eq!(group.cells[6].key, SortKey::Missing);
    }

    #[test]
    fn a_grouped_stack_keeps_its_place_over_all_places_and_its_hangar_in_one_place() {
        let facts = facts();
        let third = |spot: &Spot| -> Vec<String> {
            let data = items(
                &facts,
                &Pick::All,
                spot,
                "",
                Group::Character,
                PriceColumns::default(),
                CommaDot,
            );
            data.rows
                .iter()
                .filter(|row| row.depth == 1)
                .map(|row| {
                    let stack = &data.entries[data.index[&row.key]];
                    let wanted = if *spot == Spot::All {
                        &stack.place_short
                    } else {
                        &stack.inside
                    };
                    assert_eq!(&row.cells[2].text, wanted);
                    row.cells[2].text.clone()
                })
                .collect()
        };
        assert_eq!(third(&Spot::All).len(), 12);
        assert!(!third(&Spot::Place(JITA)).is_empty());
    }
}
