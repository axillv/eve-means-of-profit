//! Opens the database file and brings its layout up to date. The layout is numbered in steps: a
//! file made by an older step is upgraded in place after a backup, and a file made by a newer step
//! is refused untouched. A file whose stored layout is not step 1's (an earlier test build) is set
//! aside and a new file starts.

use std::cell::Cell;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use mop_core::industry::TypeId;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

use crate::error::{Result, StoreError};
use crate::plans::PlanSummary;

/// Step 1 of the user database layout: the whole database as it is today. Steps are added at the
/// end of [`STEPS`] and never edited once released; step 1 may still change until the first
/// release, so a file made with an earlier step 1 is set aside rather than upgraded. Every file
/// stores the text it was made with in `meta.layout`, and [`Store::open`] sets aside any file whose
/// text differs from step 1's.
const LAYOUT: &str = "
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
";

/// Step 2 of the user database layout: trade hubs and their child tables.
const HUB_LAYOUT: &str = "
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
";

/// Step 3 of the user database layout: a hub's pricing reach, hauling choice, own freight rates
/// and per-item selling choices.
const HUB_SETTINGS_LAYOUT: &str = "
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
";

/// Step 4 of the user database layout: a stockpile's warning line, freight, materials place,
/// followed targets and the plans saved against stockpiles.
const STOCKPILE_SETTINGS_LAYOUT: &str = "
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
";

/// The contracts step of the user database layout: each character's contracts with their items,
/// bids and changes, and what they add to a net worth record. A record made before this step has no
/// contract amounts, so they read as unknown.
const CONTRACTS_LAYOUT: &str = "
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
";

/// The hidden points step of the user database layout: the moments of the net worth history the
/// player took off the chart. The records of those moments stay as they are.
const HIDDEN_POINTS_LAYOUT: &str = "
CREATE TABLE net_worth_hidden_points (
    at INTEGER PRIMARY KEY,
    hidden_at INTEGER NOT NULL
);
";

/// The negative contracts step of the user database layout: jEve's Contracts amount is a
/// correction that may be below zero, while every other imported part stays at zero or above.
const NEGATIVE_CONTRACTS_LAYOUT: &str = "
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
";

/// The character skills step of the user database layout: each character's skill levels and NPC
/// standings with the times they were read, a hub's chosen seller and each plan item's chosen
/// inventor. Old fee settings and invention skill settings stay as they are.
const CHARACTER_SKILLS_LAYOUT: &str = "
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

/// One layout step: the SQL that builds it and, optionally, the data it copies after that SQL.
struct Step {
    sql: &'static str,
    after: Option<fn(&Connection) -> Result<()>>,
}

/// The layout steps, oldest first: step n is `STEPS[n - 1]`. A file records the step it is at in
/// `PRAGMA application_id`, as [`MARK`] plus the step number.
const STEPS: &[Step] = &[
    Step {
        sql: LAYOUT,
        after: None,
    },
    Step {
        sql: HUB_LAYOUT,
        after: Some(copy_legacy),
    },
    Step {
        sql: HUB_SETTINGS_LAYOUT,
        after: Some(copy_legacy_hauling),
    },
    Step {
        sql: STOCKPILE_SETTINGS_LAYOUT,
        after: None,
    },
    Step {
        sql: CONTRACTS_LAYOUT,
        after: None,
    },
    Step {
        sql: HIDDEN_POINTS_LAYOUT,
        after: None,
    },
    Step {
        sql: NEGATIVE_CONTRACTS_LAYOUT,
        after: None,
    },
    Step {
        sql: CHARACTER_SKILLS_LAYOUT,
        after: None,
    },
];

/// The high bytes of `PRAGMA application_id` for a file this app made ("MOP" and a zero byte); the
/// low byte holds the step number, from 1 to 255.
const MARK: i32 = 0x4D4F_5000;

/// An open database. Every method on it runs in one transaction.
#[derive(Debug)]
pub struct Store {
    pub(crate) conn: Connection,
    /// Changes [`Store::revision`] leaves out: old history leaving, which no page shows.
    pub(crate) quiet_changes: u64,
    /// Saves another connection made, which [`Store::revision`] reports without a local write.
    pub(crate) outside_saves: u64,
    /// The data version to keep giving while another connection is saving, if held.
    pub(crate) held_data_version: Option<u64>,
    /// What was last read, so that asking again with nothing new runs no statement.
    pub(crate) seen: Seen,
}

/// A file's time of change and length.
type Stamp = (SystemTime, u64);

/// What a [`Store`] keeps of its last reads.
#[derive(Debug)]
pub(crate) struct Seen {
    /// Moves with every save this program makes to the file.
    saves: Arc<AtomicU64>,
    /// The save count, the file's stamp and the data version read at them.
    version: Cell<Option<(u64, Option<Stamp>, u64)>>,
    /// The plan list, under the change count and data version it was read at.
    pub(crate) plans: Option<((u64, u64), Vec<PlanSummary>)>,
}

impl Seen {
    fn of(conn: &Connection) -> Self {
        Self {
            saves: crate::statements::saves_to(conn),
            version: Cell::new(None),
            plans: None,
        }
    }
}

/// The store, and what happened to the file that was there before.
#[derive(Debug)]
pub struct OpenedStore {
    pub store: Store,
    /// Where an earlier file was set aside when the app started fresh; `None` when the file was
    /// opened or created as it is.
    pub started_fresh: Option<PathBuf>,
}

impl Store {
    /// Opens the file at `path`, creating it when it is missing or empty, and upgrades an older
    /// layout in place after keeping a backup. A file made by a newer version is refused and left
    /// as it is; a file made with another layout (an earlier test build) is renamed to
    /// `<path>.old-test`, replacing an older one there, and a new file is created. `now` is the Unix
    /// time a new file is recorded with and an upgrade's backup is named with.
    pub fn open(path: &Path, now: i64) -> Result<OpenedStore> {
        open_with(path, now, STEPS)
    }

    /// Rises with every insert, update or delete this connection makes, and not with reads or while
    /// sales history past its period leaves.
    pub fn revision(&self) -> u64 {
        // The quiet changes and the outside saves are part of and far below u64::MAX, so neither
        // sum can saturate.
        self.conn
            .total_changes()
            .saturating_sub(self.quiet_changes)
            .saturating_add(self.outside_saves)
    }

    /// SQLite's data version: changes when another connection commits a write. While held, it is
    /// the value from when the hold began.
    pub fn data_version(&self) -> u64 {
        if let Some(held) = self.held_data_version {
            return held;
        }
        self.latest_data_version()
    }

    /// The data version whatever is held. SQLite is asked only when this program has saved to the
    /// file since the last time, or the file's time of change or length moved, which is how a
    /// write from outside shows.
    pub(crate) fn latest_data_version(&self) -> u64 {
        // Both are read first, so a save that finishes meanwhile is asked about next time.
        let saves = self.seen.saves.load(Ordering::Acquire);
        let stamp = self.conn.path().and_then(file_stamp);
        if let Some((saves_then, stamp_then, version)) = self.seen.version.get()
            && saves_then == saves
            && stamp_then == stamp
        {
            return version;
        }
        // A failed read is not kept.
        let Some(version) = sqlite_data_version(&self.conn) else {
            return 0;
        };
        self.seen.version.set(Some((saves, stamp, version)));
        version
    }

    /// Holds [`Store::data_version`] at its value from now until `hold` is false, or lets it follow
    /// SQLite's again.
    pub fn hold_data_version(&mut self, hold: bool) {
        match (hold, self.held_data_version) {
            (true, None) => {
                self.held_data_version = Some(sqlite_data_version(&self.conn).unwrap_or(0));
            }
            (false, _) => self.held_data_version = None,
            (true, Some(_)) => {}
        }
    }

    /// A transaction for reading: it sees one consistent state and never takes the write lock.
    pub(crate) fn read_tx(&mut self) -> rusqlite::Result<Transaction<'_>> {
        self.conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
    }

    /// Writes a complete copy of this database to `to`, which is removed first when it is there
    /// already: the save dialog has asked the player. The copy is consistent with the open file.
    pub fn save_copy(&self, to: &Path) -> Result<()> {
        match std::fs::remove_file(to) {
            Ok(()) => {}
            Err(source) if source.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(io_error(to, source)),
        }
        let destination = to.to_string_lossy();
        self.conn
            .execute("VACUUM INTO ?1", params![destination.as_ref()])?;
        Ok(())
    }
}

/// Copies the database at `from` to `to`, including a save the old version did not finish: the
/// copy is made through SQLite into a temporary file beside `to`, synced, then renamed over `to`.
/// A failure removes the temporary file and leaves an older `to` as it was. A missing `from` is
/// never created.
pub fn copy_database(from: &Path, to: &Path) -> Result<()> {
    let temporary = temporary_beside(to);
    let result = copy_database_to(from, to, &temporary);
    if result.is_err() {
        discard_temporary(&temporary);
    }
    result
}

fn copy_database_to(from: &Path, to: &Path, temporary: &Path) -> Result<()> {
    match std::fs::remove_file(temporary) {
        Ok(()) => {}
        Err(source) if source.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(io_error(temporary, source)),
    }
    let conn = Connection::open_with_flags(
        from,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let destination = temporary.to_string_lossy();
    conn.execute("VACUUM INTO ?1", params![destination.as_ref()])?;
    drop(conn);
    OpenOptions::new()
        .write(true)
        .open(temporary)
        .map_err(|source| io_error(temporary, source))?
        .sync_all()
        .map_err(|source| io_error(temporary, source))?;
    std::fs::rename(temporary, to).map_err(|source| io_error(to, source))?;
    Ok(())
}

fn temporary_beside(path: &Path) -> PathBuf {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    PathBuf::from(temporary)
}

fn discard_temporary(path: &Path) {
    drop(std::fs::remove_file(path));
}

/// How many kept backups of the user database stay in `backups/`.
pub const KEPT_BACKUPS: usize = 3;

/// Copies the closed database file to `backups/user-step-<step>-<now>.sqlite` beside it, then
/// removes the oldest kept backups so that at most [`KEPT_BACKUPS`] remain, the new one included.
/// `step` is the upgrade step the file was at before the upgrade. Returns the new file's path.
pub fn keep_backup(database: &Path, step: u32, now: i64) -> Result<PathBuf> {
    let folder = match database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let backups = folder.join("backups");
    std::fs::create_dir_all(&backups).map_err(|source| io_error(&backups, source))?;
    let target = backups.join(format!("user-step-{step}-{now}.sqlite"));
    std::fs::copy(database, &target).map_err(|source| io_error(database, source))?;
    prune_backups(&backups)?;
    Ok(target)
}

/// Removes the oldest kept backups in `backups/` until at most [`KEPT_BACKUPS`] are left. A file
/// with any other name is never touched.
fn prune_backups(backups: &Path) -> Result<()> {
    let entries = std::fs::read_dir(backups).map_err(|source| io_error(backups, source))?;
    let mut kept: Vec<(i64, String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| io_error(backups, source))?;
        let path = entry.path();
        let Some(now) = backup_now(&path) else {
            continue;
        };
        kept.push((now, entry.file_name().to_string_lossy().into_owned(), path));
    }
    let Some(excess @ 1..) = kept.len().checked_sub(KEPT_BACKUPS) else {
        return Ok(());
    };
    kept.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    for (_, _, path) in kept.drain(..excess) {
        std::fs::remove_file(&path).map_err(|source| io_error(&path, source))?;
    }
    Ok(())
}

/// The `<now>` part of a `user-step-<step>-<now>.sqlite` name, or `None` for another file.
fn backup_now(path: &Path) -> Option<i64> {
    let name = path.file_name()?.to_str()?;
    let rest = name.strip_prefix("user-step-")?.strip_suffix(".sqlite")?;
    let (step, now) = rest.split_once('-')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(step) || !digits(now) {
        return None;
    }
    now.parse().ok()
}

/// False for a missing file and for an empty one; any other file has content.
fn exists_with_content(path: &Path) -> Result<bool> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(meta.len() > 0),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(io_error(path, source)),
    }
}

/// The stamp of the file at `path`, read without opening it: closing a second handle to a database
/// would drop the locks this program holds on it.
fn file_stamp(path: &str) -> Option<Stamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// SQLite's data version for one connection, the value [`Store::data_version`] reports.
fn sqlite_data_version(conn: &Connection) -> Option<u64> {
    conn.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
        .ok()
        .and_then(|value| u64::try_from(value).ok())
}

fn open_connection(path: &Path) -> Result<Connection> {
    let mut conn = Connection::open(path)?;
    crate::statements::count(&mut conn)?;
    // Ask for the write lock when a transaction starts, so a save that begins after another
    // connection's save waits for it instead of failing once it has already read.
    conn.set_transaction_behavior(TransactionBehavior::Immediate);
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(conn)
}

/// Opens the file at `path` with the given layout steps, in order, oldest first. The file's step is
/// the low byte of `PRAGMA application_id`; a file from a newer step is refused before anything is
/// written. A file that is not marked yet but holds step 1's layout is marked as step 1 first.
fn open_with(path: &Path, now: i64, steps: &[Step]) -> Result<OpenedStore> {
    if steps.is_empty() {
        return Err(StoreError::TooLarge);
    }
    if !exists_with_content(path)? {
        return Ok(OpenedStore {
            store: create_layout(path, now, steps)?,
            started_fresh: None,
        });
    }
    let conn = open_connection(path)?;
    let mut store = Store {
        seen: Seen::of(&conn),
        conn,
        quiet_changes: 0,
        outside_saves: 0,
        held_data_version: None,
    };
    let step = match step_of(&store.conn)? {
        Some(step) => step,
        None => {
            if !is_current(&store.conn, LAYOUT)? {
                drop(store);
                return aside_and_create(path, now, steps);
            }
            let tx = store.conn.transaction()?;
            set_step(&tx, 1)?;
            tx.commit()?;
            1
        }
    };
    // A step too large for this system is newer than any step this app knows.
    let done = usize::try_from(step).map_err(|_outside| StoreError::NewerVersion)?;
    if done > steps.len() {
        return Err(StoreError::NewerVersion);
    }
    if layout_of(&store.conn)?.as_deref() != Some(LAYOUT) {
        drop(store);
        return aside_and_create(path, now, steps);
    }
    if done < steps.len() {
        drop(store);
        return upgrade(path, now, steps, step);
    }
    Ok(OpenedStore {
        store,
        started_fresh: None,
    })
}

/// Copies the closed file to `backups/`, then runs the steps after the file's step in one
/// transaction. The backup is taken from `read_step`, the step [`open_with`] read, before this
/// connection is opened: on macOS and Linux closing any handle to the database file drops every
/// lock this process holds on it, so no file handle on the database may be opened and closed by std
/// while the transaction is open. The step is read again once the write transaction is held, so a
/// second upgrade running at the same time finds the work already done and runs only what is left;
/// that second upgrade may leave one more backup. A file that became newer than this program is
/// refused without writing anything to it. A failing step rolls the transaction back, so the file
/// stays at its earlier step, and the backup stays.
fn upgrade(path: &Path, now: i64, steps: &[Step], read_step: u32) -> Result<OpenedStore> {
    let total = u32::try_from(steps.len()).map_err(|_e| StoreError::TooLarge)?;
    keep_backup(path, read_step, now)?;
    let mut conn = open_connection(path)?;
    let tx = conn.transaction()?;
    let Some(current) = step_of(&tx)? else {
        return Err(StoreError::TooLarge);
    };
    if current > total {
        tx.rollback()?;
        return Err(StoreError::NewerVersion);
    }
    if current == total {
        tx.rollback()?;
        return Ok(OpenedStore {
            store: Store {
                seen: Seen::of(&conn),
                conn,
                quiet_changes: 0,
                outside_saves: 0,
                held_data_version: None,
            },
            started_fresh: None,
        });
    }
    let done = usize::try_from(current).map_err(|_e| StoreError::TooLarge)?;
    let later = steps.get(done..).ok_or(StoreError::TooLarge)?;
    for step in later {
        tx.execute_batch(step.sql)?;
        if let Some(after) = step.after {
            after(&tx)?;
        }
    }
    set_step(&tx, total)?;
    tx.commit()?;
    Ok(OpenedStore {
        store: Store {
            seen: Seen::of(&conn),
            conn,
            quiet_changes: 0,
            outside_saves: 0,
            held_data_version: None,
        },
        started_fresh: None,
    })
}

/// Renames the file at `path` to `<path>.old-test`, replacing an older one there, and creates a new
/// file. The earlier file is put back when the new one cannot be made.
fn aside_and_create(path: &Path, now: i64, steps: &[Step]) -> Result<OpenedStore> {
    let aside = aside_path(path);
    std::fs::rename(path, &aside).map_err(|source| io_error(path, source))?;
    match create_layout(path, now, steps) {
        Ok(store) => Ok(OpenedStore {
            store,
            started_fresh: Some(aside),
        }),
        Err(err) => {
            std::fs::rename(&aside, path).map_err(|source| io_error(path, source))?;
            Err(err)
        }
    }
}

/// The step a marked file is at, or `None` when the file carries no marker. A file at step n has
/// `application_id` equal to [`MARK`] plus n.
fn step_of(conn: &Connection) -> Result<Option<u32>> {
    let id: i32 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if id & !0xFF != MARK {
        return Ok(None);
    }
    match (id & 0xFF).cast_unsigned() {
        0 => Ok(None),
        step => Ok(Some(step)),
    }
}

/// Records that the open file is at `step`.
fn set_step(conn: &Connection, step: u32) -> Result<()> {
    let id = MARK
        .checked_add(step.cast_signed())
        .ok_or_else(|| StoreError::BadData(format!("step {step} is outside the file's mark")))?;
    conn.pragma_update(None, "application_id", id)?;
    Ok(())
}

/// True when the file was made with this exact layout text: no version number, and a `meta` row
/// that holds `layout`. A file that is not a database fails the first query and is not touched.
fn is_current(conn: &Connection, layout: &str) -> Result<bool> {
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != 0 {
        return Ok(false);
    }
    Ok(layout_of(conn)?.as_deref() == Some(layout))
}

/// The layout text stored in the `meta` row, or `None` when the table, its columns or the row are
/// not there.
fn layout_of(conn: &Connection) -> Result<Option<String>> {
    let meta_tables: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
        [],
        |row| row.get(0),
    )?;
    if meta_tables == 0 {
        return Ok(None);
    }
    let columns: i64 = conn.query_row(
        "SELECT count(*) FROM pragma_table_info('meta') WHERE name IN ('id', 'layout')",
        [],
        |row| row.get(0),
    )?;
    if columns != 2 {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT CAST(layout AS TEXT) FROM meta WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

/// Creates the file (or fills an empty one) by running every step in order, and records step 1's
/// layout text and `now`.
fn create_layout(path: &Path, now: i64, steps: &[Step]) -> Result<Store> {
    if steps.is_empty() {
        return Err(StoreError::TooLarge);
    }
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|source| io_error(path, source))?;
    let mut conn = open_connection(path)?;
    let tx = conn.transaction()?;
    for step in steps {
        tx.execute_batch(step.sql)?;
        if let Some(after) = step.after {
            after(&tx)?;
        }
    }
    tx.execute(
        "INSERT INTO meta (id, layout, created_at) VALUES (1, ?1, ?2)",
        params![LAYOUT, now],
    )?;
    set_step(
        &tx,
        u32::try_from(steps.len()).map_err(|_e| StoreError::TooLarge)?,
    )?;
    tx.commit()?;
    Ok(Store {
        seen: Seen::of(&conn),
        conn,
        quiet_changes: 0,
        outside_saves: 0,
        held_data_version: None,
    })
}

/// One old trade-route setup, read before copying it to `hubs`.
struct LegacySetup {
    name: String,
    from_station: i64,
    to_station: i64,
    cargo_m3: i64,
    budget: Option<i64>,
    sell_mode: i64,
}

/// The old settings that may carry over to hub 1.
#[derive(Default)]
struct Picks {
    pinned: Vec<TypeId>,
    hidden: Vec<TypeId>,
}

/// Copies the old saved data into the hub tables: setups become hubs in id order, and hub 1 also
/// takes the old route settings and item picks. With no setups, picks that hold at least one item
/// make one default hub named "Jita to Amarr"; empty, missing or invalid picks make no hub. Missing
/// or invalid picks copy no items, and the old tables and settings stay as they are.
fn copy_legacy(conn: &Connection) -> Result<()> {
    let setups = {
        let mut stmt = conn.prepare(
            "SELECT name, from_station, to_station, cargo_m3, budget, sell_mode
             FROM trade_route_setups ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(LegacySetup {
                name: row.get(0)?,
                from_station: row.get(1)?,
                to_station: row.get(2)?,
                cargo_m3: row.get(3)?,
                budget: row.get(4)?,
                sell_mode: row.get(5)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let picks = legacy_setting(conn, "trade_routes.picks")?.and_then(|text| parse(&text));
    let mut id: i64 = 0;
    for setup in setups {
        id = id.checked_add(1).ok_or(StoreError::TooLarge)?;
        conn.execute(
            "INSERT INTO hubs (id, name, from_station, to_station, sell_style, cargo_m3, budget)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                setup.name,
                setup.from_station,
                setup.to_station,
                setup.sell_mode,
                setup.cargo_m3,
                setup.budget
            ],
        )?;
    }
    if id == 0 {
        let has_picks = picks
            .as_ref()
            .is_some_and(|picks| !picks.pinned.is_empty() || !picks.hidden.is_empty());
        if !has_picks {
            return Ok(());
        }
        conn.execute(
            "INSERT INTO hubs (id, name, cargo_m3) VALUES (1, 'Jita to Amarr', 625000000)",
            [],
        )?;
    }
    let buy_style: i64 =
        if legacy_setting(conn, "trade_routes.buy_style")?.as_deref() == Some("buy_order") {
            1
        } else {
            0
        };
    let fill_days = legacy_setting(conn, "trade_routes.fill_days")?
        .and_then(|text| text.parse::<u32>().ok())
        .filter(|days| (1..=365).contains(days))
        .map(i64::from);
    let buy_structure_fee = legacy_setting(conn, "trade_routes.buy_structure_fee")?
        .and_then(|text| text.parse::<u32>().ok())
        .filter(|ppm| *ppm <= 500_000)
        .map(i64::from);
    conn.execute(
        "UPDATE hubs SET buy_style = ?1, fill_days = ?2, buy_structure_fee = ?3,
             sell_structure_fee = NULL WHERE id = 1",
        params![buy_style, fill_days, buy_structure_fee],
    )?;
    if let Some(picks) = picks {
        for type_id in picks.pinned {
            conn.execute(
                "INSERT INTO hub_stock_items (hub, type_id) VALUES (1, ?1)",
                params![i64::from(type_id)],
            )?;
        }
        for type_id in picks.hidden {
            conn.execute(
                "INSERT INTO hub_hidden (hub, type_id) VALUES (1, ?1)",
                params![i64::from(type_id)],
            )?;
        }
    }
    Ok(())
}

/// Gives a hub the old setup's freight service and hauling choice when the setup still has the same
/// name and stations and its service still exists. Other hubs stay with hauling not counted.
fn copy_legacy_hauling(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE hubs AS hub
         SET service = setup.service, hauling = 1
         FROM trade_route_setups AS setup
         WHERE setup.name = hub.name
           AND setup.from_station = hub.from_station
           AND setup.to_station = hub.to_station
           AND setup.service IS NOT NULL
           AND EXISTS (SELECT 1 FROM services WHERE services.id = setup.service)",
        [],
    )?;
    Ok(())
}

/// The value of one old app setting, or `None` when it is missing.
fn legacy_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?)
}

/// The old picks text, parsed with the same rules as the app's own parser.
fn parse(text: &str) -> Option<Picks> {
    let mut picks = Picks::default();
    let mut seen_pinned = false;
    let mut seen_hidden = false;
    for part in text.split(';') {
        let (key, ids) = part.split_once(':')?;
        let list = match key {
            "pinned" if !seen_pinned => {
                seen_pinned = true;
                &mut picks.pinned
            }
            "hidden" if !seen_hidden => {
                seen_hidden = true;
                &mut picks.hidden
            }
            _ => return None,
        };
        if ids.is_empty() {
            continue;
        }
        for id in ids.split(',') {
            list.push(id.parse::<TypeId>().ok()?);
        }
    }
    if !seen_pinned && !seen_hidden {
        return None;
    }
    normalise(&mut picks.pinned);
    normalise(&mut picks.hidden);
    Some(picks)
}

fn normalise(list: &mut Vec<TypeId>) {
    list.sort_unstable();
    list.dedup();
}

fn aside_path(path: &Path) -> PathBuf {
    let mut aside = path.as_os_str().to_owned();
    aside.push(".old-test");
    PathBuf::from(aside)
}

fn io_error(path: &Path, source: io::Error) -> StoreError {
    StoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn a_metadata_error_that_is_not_not_found_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let path = dir.path().join("bad<name");
        #[cfg(not(windows))]
        let path = {
            let plain = dir.path().join("plain");
            std::fs::write(&plain, b"hello").unwrap();
            plain.join("eve.db")
        };
        match exists_with_content(&path) {
            Err(StoreError::Io { source, .. }) => {
                assert_ne!(source.kind(), io::ErrorKind::NotFound);
            }
            other => panic!("expected an I/O error, got {other:?}"),
        }
    }

    #[test]
    fn a_read_then_write_waits_for_another_connection_s_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        drop(Store::open(&path, 1).unwrap());

        let (ready, wait) = mpsc::channel();
        let writer_path = path.clone();
        let writer = thread::spawn(move || {
            let conn = open_connection(&writer_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            ready.send(()).unwrap();
            thread::sleep(Duration::from_millis(300));
            conn.execute_batch("COMMIT").unwrap();
        });
        wait.recv().unwrap();
        let started = Instant::now();

        let mut conn = open_connection(&path).unwrap();
        let tx = conn.transaction().unwrap();
        let created_at: i64 = tx
            .query_row("SELECT created_at FROM meta WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(created_at, 1);
        tx.execute("UPDATE meta SET created_at = 1001 WHERE id = 1", [])
            .unwrap();
        tx.commit().unwrap();
        writer.join().unwrap();

        assert!(
            started.elapsed() >= Duration::from_millis(250),
            "the save did not wait for the other connection"
        );
        let created_at: i64 = conn
            .query_row("SELECT created_at FROM meta WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(created_at, 1001);
    }

    #[test]
    fn a_wait_longer_than_five_seconds_still_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        drop(Store::open(&path, 1).unwrap());

        let (ready, wait) = mpsc::channel();
        let (release, go) = mpsc::channel();
        let writer_path = path.clone();
        let writer = thread::spawn(move || {
            let conn = open_connection(&writer_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            ready.send(()).unwrap();
            go.recv().unwrap();
            conn.execute_batch("COMMIT").unwrap();
        });
        wait.recv().unwrap();
        let started = Instant::now();

        let mut conn = open_connection(&path).unwrap();
        let error = match conn.transaction() {
            Ok(tx) => {
                drop(tx);
                None
            }
            Err(err) => Some(err),
        };
        let waited = started.elapsed();
        release.send(()).unwrap();
        writer.join().unwrap();
        let Some(error) = error else {
            panic!("expected the save to fail after the busy timeout");
        };
        assert!(
            error.to_string().contains("database is locked"),
            "unexpected error: {error}"
        );
        assert!(
            waited >= Duration::from_millis(4500),
            "the save gave up after {waited:?}"
        );
        assert!(
            waited < Duration::from_secs(30),
            "the save waited too long before giving up after {waited:?}"
        );

        let tx = conn.transaction().unwrap();
        let created_at: i64 = tx
            .query_row("SELECT created_at FROM meta WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(created_at, 1);
        tx.execute("UPDATE meta SET created_at = 1001 WHERE id = 1", [])
            .unwrap();
        tx.commit().unwrap();
        let created_at: i64 = conn
            .query_row("SELECT created_at FROM meta WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(created_at, 1001);
    }

    #[test]
    fn reads_do_not_wait_for_another_connection_s_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let mut store = Store::open(&path, 1).unwrap().store;

        let (ready, wait) = mpsc::channel();
        let (release, go) = mpsc::channel();
        let writer = thread::spawn(move || {
            let conn = open_connection(&path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            ready.send(()).unwrap();
            go.recv().unwrap();
            conn.execute_batch("COMMIT").unwrap();
        });
        wait.recv().unwrap();
        let started = Instant::now();
        let hubs = store.hubs();
        let settings = store.settings();
        let stockpiles = store.stockpiles();
        let plans = store.plans();
        let elapsed = started.elapsed();
        release.send(()).unwrap();
        writer.join().unwrap();

        hubs.unwrap();
        settings.unwrap();
        stockpiles.unwrap();
        plans.unwrap();
        assert!(
            elapsed < Duration::from_secs(1),
            "the reads took {elapsed:?}"
        );
    }

    #[test]
    fn a_write_still_reports_a_busy_database_while_another_connection_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let mut store = Store::open(&path, 1).unwrap().store;
        store.conn.busy_timeout(Duration::from_millis(50)).unwrap();

        let conn = open_connection(&path).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let started = Instant::now();
        let error = match store.add_hub("Busy") {
            Ok(id) => panic!("expected the write to fail, got hub {id}"),
            Err(err) => err,
        };
        let waited = started.elapsed();
        conn.execute_batch("ROLLBACK").unwrap();

        assert!(
            error.to_string().contains("database is locked"),
            "unexpected error: {error}"
        );
        assert!(
            waited < Duration::from_secs(1),
            "the write waited {waited:?}"
        );
    }

    #[test]
    fn a_read_sees_a_hub_and_its_stock_items_together() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let mut store = Store::open(&path, 1).unwrap().store;

        let read = store.read_tx().unwrap();

        let mut writer = open_connection(&path).unwrap();
        writer.busy_timeout(Duration::from_millis(50)).unwrap();
        let tx = writer.transaction().unwrap();
        tx.execute(
            "INSERT INTO hubs (name, cargo_m3) VALUES (?1, 0)",
            params!["New hub"],
        )
        .unwrap();
        let hub = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO hub_stock_items (hub, type_id) VALUES (?1, ?2)",
            params![hub, 34],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO hub_stock_items (hub, type_id) VALUES (?1, ?2)",
            params![hub, 35],
        )
        .unwrap();

        let hubs: i64 = read
            .query_row("SELECT count(*) FROM hubs", [], |row| row.get(0))
            .unwrap();
        let stock: i64 = read
            .query_row("SELECT count(*) FROM hub_stock_items", [], |row| row.get(0))
            .unwrap();
        assert_eq!((hubs, stock), (0, 0));
        drop(read);
        tx.commit().unwrap();
        drop(writer);

        let hubs = store.hubs().unwrap();
        assert_eq!(hubs.len(), 1);
        let stock = store.hub_stock(hubs[0].id).unwrap();
        assert_eq!(stock, vec![34, 35]);
    }

    #[test]
    fn the_revision_counts_writes_and_not_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let mut store = Store::open(&path, 1).unwrap().store;
        let before = store.revision();

        assert_eq!(store.setting("revision.test").unwrap(), None);
        assert_eq!(store.setting("revision.test").unwrap(), None);
        assert_eq!(store.revision(), before);

        store.set_setting("revision.test", "one").unwrap();
        assert_eq!(store.revision(), before + 1);

        assert_eq!(
            store.setting("revision.test").unwrap(),
            Some("one".to_owned())
        );
        assert_eq!(store.revision(), before + 1);
    }

    #[test]
    fn a_saved_copy_opens_with_the_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let mut store = Store::open(&path, 1).unwrap().store;
        store.set_setting("a", "1").unwrap();
        let copy = dir.path().join("copy.sqlite");

        store.save_copy(&copy).unwrap();
        let copied = Store::open(&copy, 1).unwrap().store;
        assert_eq!(copied.setting("a").unwrap(), Some("1".to_owned()));
        drop(copied);

        store.save_copy(&copy).unwrap();
        let again = Store::open(&copy, 1).unwrap().store;
        assert_eq!(again.setting("a").unwrap(), Some("1".to_owned()));
    }

    #[test]
    fn a_kept_backup_holds_the_same_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        drop(Store::open(&path, 1).unwrap());

        let kept = keep_backup(&path, 1, 1_000).unwrap();

        assert_eq!(kept, dir.path().join("backups/user-step-1-1000.sqlite"));
        assert_eq!(std::fs::read(&kept).unwrap(), std::fs::read(&path).unwrap());
    }

    #[test]
    fn only_the_newest_three_backups_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        drop(Store::open(&path, 1).unwrap());
        let backups = dir.path().join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::write(backups.join("notes.txt"), b"keep me").unwrap();
        std::fs::write(backups.join("user-step-2-900.sqlite"), b"old").unwrap();

        for now in [1_000, 2_000, 3_000, 4_000] {
            keep_backup(&path, 1, now).unwrap();
        }

        let mut names: Vec<String> = std::fs::read_dir(&backups)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "notes.txt",
                "user-step-1-2000.sqlite",
                "user-step-1-3000.sqlite",
                "user-step-1-4000.sqlite",
            ]
            .map(str::to_owned)
        );
    }

    #[test]
    fn a_newer_version_says_to_update_and_a_missing_database_names_its_path() {
        assert_eq!(
            StoreError::NewerVersion.to_string(),
            "Made by a newer version. Update the app."
        );

        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.sqlite");
        match keep_backup(&missing, 1, 1_000) {
            Err(StoreError::Io { path, .. }) => assert_eq!(path, missing),
            other => panic!("expected an I/O error, got {other:?}"),
        }
    }

    /// The `application_id` stored in the file at `path`.
    fn application_id(path: &Path) -> i32 {
        open_connection(path)
            .unwrap()
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .unwrap()
    }

    /// The layout text stored in `meta`.
    fn stored_layout(path: &Path) -> String {
        open_connection(path)
            .unwrap()
            .query_row("SELECT layout FROM meta WHERE id = 1", [], |row| row.get(0))
            .unwrap()
    }

    fn extra_tables(path: &Path) -> i64 {
        open_connection(path)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'extra'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn a_later_step_upgrades_in_place_after_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let first = [Step {
            sql: LAYOUT,
            after: None,
        }];
        let mut store = open_with(&path, 1_000, &first).unwrap().store;
        store
            .set_setting("columns.build_buy_list", "volume,share")
            .unwrap();
        let layout = stored_layout(&path);
        drop(store);

        let steps = [
            Step {
                sql: LAYOUT,
                after: None,
            },
            Step {
                sql: "CREATE TABLE extra (x INTEGER);",
                after: None,
            },
        ];
        let opened = open_with(&path, 2_000, &steps).unwrap();

        assert_eq!(opened.started_fresh, None);
        assert_eq!(
            opened.store.setting("columns.build_buy_list").unwrap(),
            Some("volume,share".to_owned())
        );
        drop(opened.store);
        assert_eq!(application_id(&path), 0x4D4F_5002);
        assert_eq!(stored_layout(&path), layout);
        assert_eq!(extra_tables(&path), 1);
        assert!(dir.path().join("backups/user-step-1-2000.sqlite").exists());
    }

    #[test]
    fn a_step_that_fails_rolls_back_and_keeps_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let first = [Step {
            sql: LAYOUT,
            after: None,
        }];
        drop(open_with(&path, 1_000, &first).unwrap());

        let steps = [
            Step {
                sql: LAYOUT,
                after: None,
            },
            Step {
                sql: "CREATE TABLE extra (x INTEGER); THIS IS NOT SQL;",
                after: None,
            },
        ];
        let Err(err) = open_with(&path, 2_000, &steps) else {
            panic!("expected the upgrade to fail");
        };

        assert!(matches!(err, StoreError::Sqlite(_)), "{err}");
        assert_eq!(application_id(&path), 0x4D4F_5001);
        assert_eq!(extra_tables(&path), 0);
        assert!(dir.path().join("backups/user-step-1-2000.sqlite").exists());
    }

    static UPGRADE_STARTED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static UPGRADE_RELEASE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the step's after hook must return the migration result type"
    )]
    fn hold_upgrade_after(_conn: &Connection) -> Result<()> {
        use std::sync::atomic::Ordering;
        UPGRADE_STARTED.store(true, Ordering::SeqCst);
        while !UPGRADE_RELEASE.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    #[test]
    fn upgrade_rereads_the_step_inside_the_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let steps = [
            Step {
                sql: LAYOUT,
                after: None,
            },
            Step {
                sql: "CREATE TABLE extra (x INTEGER);",
                after: None,
            },
            Step {
                sql: "INSERT INTO extra (x) VALUES (7);",
                after: None,
            },
        ];
        drop(open_with(&path, 1_000, &steps[..2]).unwrap());

        // A second connection that read step 2 runs only step 3, and its backup names step 2.
        drop(open_with(&path, 2_000, &steps).unwrap());
        let count: i64 = open_connection(&path)
            .unwrap()
            .query_row("SELECT count(*) FROM extra", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(application_id(&path), 0x4D4F_5003);
        assert!(dir.path().join("backups/user-step-2-2000.sqlite").exists());

        // A connection that already read the old step and only now holds the transaction finds
        // the file at the last step: nothing runs, and the backup names the step it read.
        drop(upgrade(&path, 3_000, &steps, 2).unwrap());
        let count: i64 = open_connection(&path)
            .unwrap()
            .query_row("SELECT count(*) FROM extra", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert!(dir.path().join("backups/user-step-2-3000.sqlite").exists());
        assert!(!dir.path().join("backups/user-step-3-3000.sqlite").exists());

        // A file that became newer than this program in the meantime is refused, untouched.
        let newer = dir.path().join("newer.db");
        drop(open_with(&newer, 1_000, &steps).unwrap());
        let before = std::fs::read(&newer).unwrap();
        let err = upgrade(&newer, 1_000, &steps[..2], 1).expect_err("must refuse a newer step");
        assert!(matches!(err, StoreError::NewerVersion), "{err}");
        assert_eq!(std::fs::read(&newer).unwrap(), before);
        assert!(!dir.path().join("backups/user-step-3-1000.sqlite").exists());
    }

    #[test]
    fn two_connections_that_both_read_the_old_step_upgrade_once() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let first = [Step {
            sql: LAYOUT,
            after: None,
        }];
        drop(open_with(&path, 1_000, &first).unwrap());
        let steps = [
            Step {
                sql: LAYOUT,
                after: None,
            },
            Step {
                sql: "CREATE TABLE extra (x INTEGER); INSERT INTO extra (x) VALUES (7);",
                after: Some(hold_upgrade_after),
            },
        ];
        UPGRADE_STARTED.store(false, Ordering::SeqCst);
        UPGRADE_RELEASE.store(false, Ordering::SeqCst);
        let first_path = path.clone();
        let first_thread = thread::spawn(move || open_with(&first_path, 2_000, &steps));
        while !UPGRADE_STARTED.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
        let second_path = path.clone();
        let second_thread = thread::spawn(move || {
            let steps = [
                Step {
                    sql: LAYOUT,
                    after: None,
                },
                Step {
                    sql: "CREATE TABLE extra (x INTEGER); INSERT INTO extra (x) VALUES (7);",
                    after: Some(hold_upgrade_after),
                },
            ];
            open_with(&second_path, 3_000, &steps)
        });
        thread::sleep(Duration::from_millis(300));
        UPGRADE_RELEASE.store(true, Ordering::SeqCst);
        let first_opened = first_thread
            .join()
            .unwrap()
            .expect("the first upgrade succeeds");
        let second_opened = second_thread
            .join()
            .unwrap()
            .expect("the second upgrade succeeds");
        drop(first_opened);
        drop(second_opened);

        assert_eq!(extra_tables(&path), 1);
        let count: i64 = open_connection(&path)
            .unwrap()
            .query_row("SELECT count(*) FROM extra", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(application_id(&path), 0x4D4F_5002);
        let mut backups: Vec<PathBuf> = std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        backups.sort();
        let names: Vec<String> = backups
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            ["user-step-1-2000.sqlite", "user-step-1-3000.sqlite"].map(str::to_owned),
            "the second upgrade may keep one more backup"
        );
        for backup in &backups {
            let conn = open_connection(backup).unwrap();
            let integrity: String = conn
                .query_row("PRAGMA integrity_check", [], |row| row.get(0))
                .unwrap();
            assert_eq!(integrity, "ok", "{}", backup.display());
        }
    }

    #[test]
    fn save_copy_refuses_a_destination_it_cannot_remove() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        let store = Store::open(&path, 1).unwrap().store;
        let target = dir.path().join("a-folder");
        std::fs::create_dir(&target).unwrap();

        match store.save_copy(&target) {
            Err(StoreError::Io { path, .. }) => assert_eq!(path, target),
            other => panic!("expected an I/O error, got {other:?}"),
        }
    }

    #[test]
    fn copy_database_reports_a_temporary_it_cannot_remove() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.sqlite");
        drop(Store::open(&source, 1).unwrap());
        let target = dir.path().join("copy.sqlite");
        let temporary = temporary_beside(&target);
        std::fs::create_dir(&temporary).unwrap();

        match copy_database(&source, &target) {
            Err(StoreError::Io { path, .. }) => assert_eq!(path, temporary),
            other => panic!("expected an I/O error, got {other:?}"),
        }
        assert!(temporary.is_dir());
        assert!(!target.exists());
    }

    #[test]
    fn a_failed_copy_removes_its_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.sqlite");
        drop(Store::open(&source, 1).unwrap());
        let target = dir.path().join("existing-folder");
        let temporary = temporary_beside(&target);
        std::fs::create_dir(&target).unwrap();

        assert!(copy_database(&source, &target).is_err());
        assert!(!temporary.exists(), "the temporary copy was left behind");
        assert!(target.is_dir(), "the destination folder is left alone");
    }

    #[test]
    fn backup_now_reads_only_a_named_backup_with_two_numbers() {
        assert_eq!(
            backup_now(Path::new("user-step-2-1000.sqlite")),
            Some(1_000)
        );
        for name in [
            "user-step-abc-1000.sqlite",
            "user-step-2-abcd.sqlite",
            "user-step--1000.sqlite",
            "user-step-2-.sqlite",
            "user-step-2-1000.txt",
            "notes.txt",
        ] {
            assert_eq!(backup_now(Path::new(name)), None, "{name}");
        }
    }

    #[test]
    fn reopening_a_file_at_the_last_step_makes_no_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eve.db");
        drop(Store::open(&path, 1_000).unwrap());

        let opened = Store::open(&path, 2_000).unwrap();

        assert_eq!(opened.started_fresh, None);
        drop(opened);
        assert!(!dir.path().join("backups").exists());
    }

    fn connection_with_hub_tables() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(LAYOUT).unwrap();
        conn.execute_batch(HUB_LAYOUT).unwrap();
        conn
    }

    fn child_type_ids(conn: &Connection, table: &str) -> Vec<u32> {
        let mut stmt = conn
            .prepare(&format!("SELECT type_id FROM {table} ORDER BY type_id"))
            .unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<rusqlite::Result<Vec<u32>>>().unwrap()
    }

    #[test]
    fn picks_with_one_list_still_make_the_default_hub() {
        for (picks, expected_stock, expected_hidden) in [
            ("pinned:34", vec![34_u32], Vec::<u32>::new()),
            ("hidden:35", Vec::new(), vec![35_u32]),
        ] {
            let conn = connection_with_hub_tables();
            conn.execute(
                "INSERT INTO app_settings (key, value) VALUES ('trade_routes.picks', ?1)",
                params![picks],
            )
            .unwrap();

            copy_legacy(&conn).unwrap();

            let hubs: i64 = conn
                .query_row("SELECT count(*) FROM hubs WHERE id = 1", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(hubs, 1, "{picks}");
            assert_eq!(
                child_type_ids(&conn, "hub_stock_items"),
                expected_stock,
                "{picks}"
            );
            assert_eq!(
                child_type_ids(&conn, "hub_hidden"),
                expected_hidden,
                "{picks}"
            );
        }
    }

    #[test]
    fn a_picks_text_with_a_repeated_key_is_refused() {
        assert!(parse("pinned:34;pinned:36").is_none());
        assert!(parse("hidden:35;hidden:36").is_none());
    }

    #[test]
    fn a_picks_text_with_one_kind_of_list_is_accepted() {
        let pinned = parse("pinned:34").unwrap();
        assert_eq!(pinned.pinned, vec![34]);
        assert!(pinned.hidden.is_empty());
        let hidden = parse("hidden:35").unwrap();
        assert!(hidden.pinned.is_empty());
        assert_eq!(hidden.hidden, vec![35]);
    }

    #[test]
    fn picks_are_sorted_and_duplicates_are_removed() {
        let picks = parse("pinned:36,34,36;hidden:35,35").unwrap();
        assert_eq!(picks.pinned, vec![34, 36]);
        assert_eq!(picks.hidden, vec![35]);
    }

    #[test]
    fn a_step_round_trips_through_the_file_marker() {
        let conn = Connection::open_in_memory().unwrap();
        for step in [1_u32, 2, 6, 255] {
            set_step(&conn, step).unwrap();
            let id: i32 = conn
                .pragma_query_value(None, "application_id", |row| row.get(0))
                .unwrap();
            assert_eq!(id, MARK + step.cast_signed());
            assert_eq!(step_of(&conn).unwrap(), Some(step));
        }
    }

    #[test]
    fn a_file_without_a_step_marker_has_no_step() {
        let conn = Connection::open_in_memory().unwrap();
        assert_eq!(step_of(&conn).unwrap(), None);
        conn.pragma_update(None, "application_id", MARK).unwrap();
        assert_eq!(step_of(&conn).unwrap(), None);
        conn.pragma_update(None, "application_id", 123).unwrap();
        assert_eq!(step_of(&conn).unwrap(), None);
    }
}
