use super::*;

use mop_store::Store;
use rusqlite::{Connection, params};

/// The test game data names Jita; name the run's other station in the imported database too.
pub(super) fn env_with_amarr() -> Env {
    let env = env();
    let db = Connection::open(env.data.join("sde.sqlite")).expect("the game data opens");
    db.execute(
        "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
        params![10_000_043_i64, "Domain"],
    )
    .expect("the region is named");
    db.execute(
        "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            30_002_187_i64,
            "Amarr",
            "amarr",
            10_000_043_i64,
            1_000_000_i32
        ],
    )
    .expect("the system is named");
    db.execute(
        "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
        params![
            60008494_i64,
            "Amarr VIII (FromOris) - Emperor Family Academy",
            30_002_187_i64
        ],
    )
    .expect("the station is named");
    drop(db);
    env
}

#[test]
fn clicking_markets_shows_the_any_pair_page() {
    let env = env_with_amarr();
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");

    assert_eq!(
        harness.query_all_by_label("Markets").count(),
        2,
        "the rail label and the page title are shown"
    );
    assert!(shown(&harness, "Any pair"), "the Any pair tab is shown");
    assert!(shown(&harness, "Update"), "the Update button is shown");
}

#[test]
fn a_saved_hub_opens_on_its_tab() {
    let env = env_with_amarr();
    Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store
        .add_hub("Jita to Amarr")
        .expect("the hub is saved");
    let mut harness = rail::markets_harness(&env);
    loaded(&mut harness);
    rail(&mut harness, "Markets");

    assert!(shown(&harness, "Any pair"), "Any pair stays a tab");
    assert!(
        shown(&harness, "Jita to Amarr"),
        "the saved hub's tab is shown"
    );
    assert!(
        shown(&harness, "Hub settings"),
        "the saved hub's card is open"
    );
}
