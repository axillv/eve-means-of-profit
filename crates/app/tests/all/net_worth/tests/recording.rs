use super::*;

use mop_core::contracts::{
    Availability, Contract, ContractItem, ContractItems, ContractKind, ContractStatus,
};

#[test]
fn the_first_frame_records_nothing_and_the_next_refresh_records_one() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let plex = FakePlex::offline();
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    assert_eq!(stored_records(&dir), 0);
    // The first frame and the start-up read make no request.
    wait_for_no_request(&mut harness);
    assert!(plex.asked().is_empty());
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_with_wallet(Money::from_ten_thousandths(50_000)));
    harness.run();
    assert_eq!(stored_records(&dir), 1);
    // The record made one request; a further frame, with no new revision, makes no other.
    settle(&mut harness, "the PLEX request", |_| {
        plex.asked().len() == 1
    });
    wait_for_no_request(&mut harness);
    assert_eq!(plex.asked(), vec![PLEX_URL.to_owned()]);
    harness.run();
    assert_eq!(stored_records(&dir), 1);
}

#[test]
fn a_wallet_alone_records_only_the_wallet() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_with_wallet(Money::from_ten_thousandths(50_000)));
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    assert_eq!(records.len(), 1);
    match &records[0].snapshot {
        Snapshot::Seen(holdings) => {
            assert_eq!(holdings.wallet, Some(Money::from_ten_thousandths(50_000)));
            assert_eq!(holdings.assets, None);
            assert_eq!(holdings.sell_orders, None);
            assert_eq!(holdings.buy_escrow, None);
            assert_eq!(holdings.jobs_output, None);
        }
        Snapshot::Imported(_) | Snapshot::Removed => {
            panic!("expected a seen record")
        }
    }
}

#[test]
fn a_character_that_logs_in_after_a_start_without_characters_is_recorded() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_without_characters(&dir);
    harness.run();
    assert_eq!(stored_records(&dir), 0);
    harness
        .state_mut()
        .shared_mut()
        .session
        .put_character(character(MAIN, "Main"));
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_with_wallet(Money::from_ten_thousandths(50_000)));
    harness.run();
    assert_eq!(stored_records(&dir), 1);
}

#[test]
fn a_job_of_another_activity_than_its_recipe_adds_nothing_and_is_an_error() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let mut data = CharacterData::new(MAIN);
    data.jobs = Some(fetched(vec![Job {
        activity_id: 11,
        ..job(1, 10, JobStatus::Active)
    }]));
    harness.state_mut().shared_mut().session.replace(data);
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    assert_eq!(records.len(), 1);
    match &records[0].snapshot {
        Snapshot::Seen(holdings) => assert_eq!(holdings.jobs_output, Some(BTreeMap::new())),
        Snapshot::Imported(_) | Snapshot::Removed => {
            panic!("expected a seen record")
        }
    }
    assert!(errors(&mut harness).iter().any(|text| text.starts_with(
        "Could not record net worth: a job's product has no recipe for its activity"
    )));
}

/// A contract Main has put up: `goods` for no ISK, open.
fn contract(id: i64, issued: i64, goods: &[(u32, u64)]) -> Contract {
    Contract {
        contract_id: id,
        kind: ContractKind::ItemExchange,
        status: ContractStatus::Outstanding,
        availability: Availability::Public,
        issuer_id: i64::try_from(MAIN).expect("an id that fits"),
        issuer_corporation_id: 98_000_001,
        assignee_id: 0,
        acceptor_id: 0,
        for_corporation: false,
        title: None,
        price: None,
        reward: None,
        collateral: None,
        buyout: None,
        volume: None,
        days_to_complete: None,
        start_location_id: None,
        end_location_id: None,
        issued,
        expires: NOW + 90_000,
        accepted: None,
        completed: None,
        last_open: None,
        items: ContractItems::Read(
            (1..)
                .zip(goods)
                .map(|(record_id, (type_id, quantity))| ContractItem {
                    record_id,
                    type_id: *type_id,
                    quantity: *quantity,
                    raw_quantity: None,
                    singleton: false,
                    included: true,
                })
                .collect(),
        ),
        bids: Vec::new(),
        bids_final: false,
    }
}

/// Main's assets were listed at 990,000: 160 PAU and a blueprint.
#[test]
fn contracts_are_recorded_and_nothing_is_counted_twice() {
    const OTHER: i64 = 2_112_999_999;
    let main = i64::try_from(MAIN).expect("an id that fits");
    let price = Some(Money::from_ten_thousandths(6_000_000_000));
    let ended = |contract: Contract| Contract {
        status: ContractStatus::Finished,
        completed: Some(995_000),
        price,
        ..contract
    };
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with_characters(
        &dir,
        Box::new(EmptyForge),
        vec![character(MAIN, "Main"), character(ALT, "Alt")],
    );
    let mut data = main_data();
    data.contracts = Some(fetched(vec![
        // For sale since before the asset list: the asking price counts.
        Contract {
            price,
            ..contract(1, 980_000, &[(PAU, 10)])
        },
        // For sale since after it: the list still holds the goods.
        Contract {
            price,
            ..contract(2, 991_000, &[(PAU, 20)])
        },
        // Put up and sold since: the ISK is in the wallet, so the goods leave the assets.
        Contract {
            acceptor_id: OTHER,
            ..ended(contract(3, 992_000, &[(PAU, 30)]))
        },
        // Bought since: the goods join the assets, a blueprint at no value.
        Contract {
            issuer_id: OTHER,
            acceptor_id: main,
            price: Some(Money::from_ten_thousandths(1_000_000_000)),
            ..ended(contract(4, 980_000, &[(TRITANIUM, 7), (BLUEPRINT, 1)]))
        },
        // A gift: its goods count at their own price, the blueprint not at all.
        contract(5, 980_000, &[(TRITANIUM, 5), (BLUEPRINT, 1)]),
        Contract {
            kind: ContractKind::Courier,
            collateral: Some(Money::from_ten_thousandths(2_100_000_000)),
            items: ContractItems::NotGiven,
            ..contract(6, 980_000, &[])
        },
        // Taken back after the asset list was made: the goods are the player's again.
        Contract {
            status: ContractStatus::Cancelled,
            last_open: Some(990_000),
            price,
            ..contract(7, 980_000, &[(PAU, 3)])
        },
        // The alt has accepted this one, which only the alt's newer list shows.
        contract(8, 980_000, &[(PAU, 50)]),
    ]));
    let mut alt = CharacterData::new(ALT);
    alt.contracts = Some(Fetched {
        fetched_at: 996_000,
        ..fetched(vec![Contract {
            acceptor_id: i64::try_from(ALT).expect("an id that fits"),
            ..Contract {
                price: None,
                ..ended(contract(8, 980_000, &[(PAU, 50)]))
            }
        }])
    });
    harness.state_mut().shared_mut().session.replace(alt);
    harness.state_mut().shared_mut().session.replace(data);
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    let record = records
        .iter()
        .find(|record| record.character == CharacterKey::Id(MAIN))
        .expect("Main's record");
    let Snapshot::Seen(holdings) = &record.snapshot else {
        panic!("expected a seen record");
    };
    // 600,000.00 came in for the sale and 100,000.00 went out for the purchase.
    assert_eq!(
        holdings.wallet,
        Some(Money::from_ten_thousandths(17_345_678_900))
    );
    assert_eq!(
        holdings.assets,
        Some(BTreeMap::from([(PAU, 133), (TRITANIUM, 7)]))
    );
    assert_eq!(
        holdings.contracts,
        Some(ContractHoldings {
            isk: Money::from_ten_thousandths(6_000_000_000),
            items: BTreeMap::from([(TRITANIUM, 5)]),
            collateral: Money::from_ten_thousandths(2_100_000_000),
        })
    );
}

#[test]
fn a_sender_is_recorded_again_once_when_only_the_alt_shows_the_contract_accepted() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with_characters(
        &dir,
        Box::new(EmptyForge),
        vec![character(MAIN, "Main"), character(ALT, "Alt")],
    );
    let mut main = main_data();
    main.contracts = Some(fetched(vec![contract(8, 980_000, &[(PAU, 50)])]));
    harness.state_mut().shared_mut().session.replace(main);
    harness.run();
    assert_eq!(stored_records(&dir), 1);
    let accepted = |fetched_at| {
        let mut alt = CharacterData::new(ALT);
        alt.contracts = Some(Fetched {
            fetched_at,
            ..fetched(vec![Contract {
                status: ContractStatus::Finished,
                acceptor_id: i64::try_from(ALT).expect("an id that fits"),
                completed: Some(989_000),
                ..contract(8, 980_000, &[(PAU, 50)])
            }])
        });
        alt
    };
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(accepted(996_000));
    harness.run();
    assert_eq!(stored_records(&dir), 3, "the alt and Main again");
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    let held: Vec<bool> = records
        .iter()
        .filter(|record| record.character == CharacterKey::Id(MAIN))
        .map(|record| match &record.snapshot {
            Snapshot::Seen(holdings) => holdings
                .contracts
                .as_ref()
                .is_some_and(|contracts| !contracts.items.is_empty()),
            Snapshot::Imported(_) | Snapshot::Removed => panic!("expected a seen record"),
        })
        .collect();
    assert_eq!(held, [true, false], "the sender no longer holds the goods");
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(accepted(997_000));
    harness.run();
    assert_eq!(stored_records(&dir), 4, "only the alt: Main is unchanged");
}

#[test]
fn a_job_without_a_recipe_adds_nothing_and_the_rest_of_the_record_is_kept() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let mut data = main_with_wallet(Money::from_ten_thousandths(50_000));
    data.jobs = Some(fetched(vec![
        job(1, 10, JobStatus::Active),
        Job {
            product_type_id: Some(TRITANIUM),
            ..job(3, 1, JobStatus::Active)
        },
    ]));
    harness.state_mut().shared_mut().session.replace(data);
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    assert_eq!(records.len(), 1);
    match &records[0].snapshot {
        Snapshot::Seen(holdings) => {
            assert_eq!(holdings.wallet, Some(Money::from_ten_thousandths(50_000)));
            assert_eq!(holdings.jobs_output, Some(BTreeMap::from([(PAU, 10)])));
        }
        Snapshot::Imported(_) | Snapshot::Removed => {
            panic!("expected a seen record")
        }
    }
    assert!(errors(&mut harness).iter().any(|text| text.starts_with(
        "Could not record net worth: a job's product has no recipe for its activity"
    )));
}

#[test]
fn without_game_data_nothing_is_recorded_and_blueprints_are_not_counted() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    harness.state_mut().shared_mut().sde = None;
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    assert_eq!(stored_records(&dir), 0);
    assert!(copies(&dir).is_empty());
    assert!(errors(&mut harness).is_empty());
}

#[test]
#[rustfmt::skip]
fn a_change_that_arrives_without_game_data_is_recorded_once_the_data_loads() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    harness.state_mut().shared_mut().sde = None;
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    assert_eq!(stored_records(&dir), 0);
    assert!(errors(&mut harness).is_empty());
    harness.state_mut().shared_mut().sde = Some(
        Sde::open(&dir.path().join("data").join("sde.sqlite")).expect("the game data opens"),
    );
    harness.run();
    assert_eq!(stored_records(&dir), 1);
}

#[test]
fn a_sell_sum_too_large_is_an_error_and_writes_nothing() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let plex = FakePlex::offline();
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    let huge = Money::from_ten_thousandths(9_000_000_000_000_000_000);
    let mut data = with_orders(vec![order(false, false, huge, 100, None)]);
    data.wallet = None;
    harness.state_mut().shared_mut().session.replace(data);
    harness.run();
    // No record was written, so no copy job ran and no request was made.
    wait_for_no_request(&mut harness);
    assert!(plex.asked().is_empty());
    assert_eq!(stored_records(&dir), 0);
    assert!(copies(&dir).is_empty());
    assert!(
        errors(&mut harness)
            .iter()
            .any(|text| text == "Could not record net worth: the sum is too large")
    );
}

#[test]
fn a_personal_sell_and_buy_are_summed_and_corporation_orders_are_left_out() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let data = with_orders(vec![
        order(
            false,
            false,
            Money::from_ten_thousandths(612_000_000),
            100,
            None,
        ),
        order(
            false,
            true,
            Money::from_ten_thousandths(700_000_000),
            50,
            None,
        ),
        order(
            true,
            false,
            Money::from_ten_thousandths(5_501_000_000),
            1,
            Some(Money::from_ten_thousandths(5_501_000_000)),
        ),
    ]);
    harness.state_mut().shared_mut().session.replace(data);
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    match &records[0].snapshot {
        Snapshot::Seen(holdings) => {
            assert_eq!(
                holdings.sell_orders,
                Some(Money::from_ten_thousandths(61_200_000_000))
            );
            assert_eq!(
                holdings.buy_escrow,
                Some(Money::from_ten_thousandths(5_501_000_000))
            );
        }
        Snapshot::Imported(_) | Snapshot::Removed => {
            panic!("expected a seen record")
        }
    }
}

#[test]
fn assets_count_units_by_type() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let asset = |item_id: i64, quantity: u64| Asset {
        item_id,
        type_id: PAU,
        location_id: 60_003_760,
        flag: Some("Hangar".to_owned()),
        quantity,
        singleton: false,
    };
    let stock = CharacterAssets {
        character_id: i64::try_from(MAIN).expect("an id that fits"),
        updated: Some(990_000),
        assets: vec![asset(1, 40), asset(2, 120)],
    };
    let mut data = CharacterData::new(MAIN);
    data.assets = Some(fetched(OwnedAssets {
        assets: stock,
        names: Default::default(),
    }));
    harness.state_mut().shared_mut().session.replace(data);
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    match &records[0].snapshot {
        Snapshot::Seen(holdings) => {
            assert_eq!(
                holdings.assets.as_ref().and_then(|assets| assets.get(&PAU)),
                Some(&160)
            );
        }
        Snapshot::Imported(_) | Snapshot::Removed => {
            panic!("expected a seen record")
        }
    }
}

#[test]
fn a_refresh_records_the_scenario_and_copies_the_prices_of_pau() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with(&dir, Box::new(FileForge));
    download(&mut harness);
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    assert_eq!(records.len(), 1);
    match &records[0].snapshot {
        Snapshot::Seen(holdings) => {
            assert_eq!(
                holdings.wallet,
                Some(Money::from_ten_thousandths(12_345_678_900))
            );
            assert_eq!(holdings.assets, Some(BTreeMap::from([(PAU, 160)])));
            assert_eq!(
                holdings.sell_orders,
                Some(Money::from_ten_thousandths(61_200_000_000))
            );
            assert_eq!(
                holdings.buy_escrow,
                Some(Money::from_ten_thousandths(5_501_000_000))
            );
            assert_eq!(holdings.jobs_output, Some(BTreeMap::from([(PAU, 10)])));
        }
        Snapshot::Imported(_) | Snapshot::Removed => panic!("expected a seen record"),
    }
    // The copy is written on the worker, a frame after the record.
    settle(&mut harness, "the price copy", |_| copies(&dir).len() == 1);
    let saved = copies(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].at, NOW);
    assert_eq!(saved[0].published_at, Some(PUBLISHED));
    let held = harness.state_mut().shared_mut().market.held();
    let pau: BTreeMap<_, _> = held
        .rows
        .iter()
        .filter(|(key, _)| key.0 == PAU)
        .map(|(key, row)| (*key, row.clone()))
        .collect();
    assert_eq!(pau.len(), 2);
    assert!(pau.contains_key(&(PAU, Side::Sell)));
    assert!(pau.contains_key(&(PAU, Side::Buy)));
    assert_eq!(saved[0].rows, pau);
    harness.run();
    assert_eq!(stored_records(&dir), 1);
    assert_eq!(copies(&dir).len(), 1);
}

#[test]
fn a_carried_alt_keeps_its_tritanium_price_in_the_copy() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with(&dir, Box::new(FileForge));
    download(&mut harness);
    let alt = Record {
        character: CharacterKey::Id(ALT),
        at: NOW - 90_000,
        snapshot: Snapshot::Seen(Holdings {
            wallet: None,
            assets: Some(BTreeMap::from([(TRITANIUM, 1_000)])),
            sell_orders: None,
            buy_escrow: None,
            jobs_output: Some(BTreeMap::new()),
            contracts: Some(ContractHoldings::default()),
        }),
    };
    store_of(&dir.path().join("data"))
        .add_record(&alt)
        .expect("the alt record is written");
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    // The copy is written on the worker, a frame after the record.
    settle(&mut harness, "the price copy", |_| copies(&dir).len() == 1);
    let saved = copies(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].at, NOW);
    assert_eq!(saved[0].published_at, Some(PUBLISHED));
    let held = harness.state_mut().shared_mut().market.held();
    assert_eq!(saved[0].rows.len(), 3);
    assert!(saved[0].rows.contains_key(&(TRITANIUM, Side::Sell)));
    // Every held row the point's types cover: the file's stale PLEX row is not one of them,
    // and the PLEX market fails in this test, so no fetched row takes its place.
    let without_plex: BTreeMap<_, _> = held
        .rows
        .iter()
        .filter(|((type_id, _), _)| *type_id != PLEX)
        .map(|(key, row)| (*key, row.clone()))
        .collect();
    assert_eq!(saved[0].rows, without_plex);
}

#[test]
fn without_a_download_the_record_is_written_and_nothing_is_copied() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let plex = FakePlex::offline();
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    assert!(
        harness
            .state_mut()
            .shared_mut()
            .market
            .held()
            .published_at
            .is_none()
    );
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    assert_eq!(stored_records(&dir), 1);
    // The request is made all the same; its failure leaves no copy.
    settle(&mut harness, "the failed PLEX fetch", |h| {
        errors(h)
            .iter()
            .any(|text| text.starts_with("Could not fetch the PLEX price: "))
    });
    assert_eq!(plex.asked(), vec![PLEX_URL.to_owned()]);
    assert_eq!(stored_records(&dir), 1);
    assert!(copies(&dir).is_empty());
}

#[test]
fn one_frame_records_main_and_alt_and_keeps_pau_and_the_fetched_plex_price() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with_characters(
        &dir,
        Box::new(FileForge),
        vec![character(MAIN, "Main"), character(ALT, "Alt")],
    );
    download(&mut harness);
    let plex = FakePlex::page(200, None, &plex_body(false));
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    {
        let shared = harness.state_mut().shared_mut();
        shared.session.replace(main_data());
        shared.session.replace(alt_holding_plex());
    }
    harness.run();
    settle(&mut harness, "the price copy", |_| copies(&dir).len() == 1);
    assert_eq!(stored_records(&dir), 2);
    assert_eq!(plex.asked(), vec![PLEX_URL.to_owned()]);
    let saved = copies(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].at, NOW);
    assert_eq!(saved[0].published_at, Some(PUBLISHED));
    // PAU's two rows as the file holds them, PLEX's two sides as the orders summarise them,
    // and the file's stale PLEX row gone. Alt holds PLEX, so its stale row would be kept
    // without the fetch replacing it.
    let held = harness.state_mut().shared_mut().market.held();
    let mut wanted: BTreeMap<_, _> = held
        .rows
        .iter()
        .filter(|((type_id, _), _)| *type_id == PAU)
        .map(|(key, row)| (*key, row.clone()))
        .collect();
    assert_eq!(wanted.len(), 2);
    wanted.extend(fetched_plex_rows());
    assert_eq!(saved[0].rows.len(), 4);
    assert_eq!(saved[0].rows, wanted);
    assert!(errors(&mut harness).is_empty());
}

#[test]
fn only_the_sell_side_of_plex_is_kept_and_no_notice_is_shown() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with(&dir, Box::new(FileForge));
    download(&mut harness);
    let plex = FakePlex::page(200, None, &plex_body(true));
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    settle(&mut harness, "the price copy", |_| copies(&dir).len() == 1);
    assert_eq!(plex.asked(), vec![PLEX_URL.to_owned()]);
    let saved = copies(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0].rows.get(&(PLEX, Side::Sell)),
        Some(&fetched_plex()[&Side::Sell])
    );
    assert!(!saved[0].rows.contains_key(&(PLEX, Side::Buy)));
    assert!(saved[0].rows.contains_key(&(PAU, Side::Sell)));
    assert!(saved[0].rows.contains_key(&(PAU, Side::Buy)));
    assert!(errors(&mut harness).is_empty());
}

#[test]
fn a_failed_plex_fetch_saves_the_held_copy_without_plex_and_says_so() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with(&dir, Box::new(FileForge));
    download(&mut harness);
    let plex = FakePlex::page(503, None, "");
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    // Main holds PLEX, so the file's stale PLEX row would reach the copy without its
    // removal; the failed fetch must still leave the copy with PAU's rows only.
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_holding_plex());
    harness.run();
    settle(&mut harness, "the PLEX error", |h| {
        errors(h)
            .iter()
            .any(|text| text == "Could not fetch the PLEX price: ESI answered with status 503")
    });
    // The error notice is left before the held copy is saved, so wait for the copy too.
    settle(&mut harness, "the held copy", |_| copies(&dir).len() == 1);
    assert_eq!(plex.asked(), vec![PLEX_URL.to_owned()]);
    assert_eq!(stored_records(&dir), 1);
    let saved = copies(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].published_at, Some(PUBLISHED));
    // Main holds PLEX and the fetch failed, so without the removal the file's stale
    // 4,000,000.00 row would be here: PAU's two rows only.
    assert_eq!(saved[0].rows.len(), 2);
    assert!(saved[0].rows.contains_key(&(PAU, Side::Sell)));
    assert!(saved[0].rows.contains_key(&(PAU, Side::Buy)));
    assert!(!saved[0].rows.contains_key(&(PLEX, Side::Sell)));
}

#[test]
fn a_rate_limited_plex_fetch_says_so_and_is_not_retried() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with(&dir, Box::new(FileForge));
    download(&mut harness);
    let plex = FakePlex::page(420, Some(30), "");
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    settle(&mut harness, "the rate limit notice", |h| {
        errors(h).iter().any(|text| {
            text == "Could not fetch the PLEX price: ESI rate limit reached; retry in 30 seconds"
        })
    });
    wait_for_no_request(&mut harness);
    assert_eq!(plex.asked(), vec![PLEX_URL.to_owned()]);
    assert_eq!(stored_records(&dir), 1);
    assert_eq!(copies(&dir).len(), 1);
}

#[test]
fn without_a_download_the_fetched_plex_price_alone_makes_the_copy() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let plex = FakePlex::page(200, None, &plex_body(false));
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    // Let the start-up read and its one automatic refresh finish before the test changes the
    // session, so the change is the only refresh this frame records.
    wait_for_no_request(&mut harness);
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    settle(&mut harness, "the price copy", |_| copies(&dir).len() == 1);
    assert_eq!(plex.asked(), vec![PLEX_URL.to_owned()]);
    assert_eq!(stored_records(&dir), 1);
    let saved = copies(&dir);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].at, NOW);
    assert_eq!(saved[0].published_at, None);
    assert_eq!(saved[0].rows, fetched_plex_rows());
    assert!(errors(&mut harness).is_empty());
}

#[test]
fn without_a_download_a_failed_plex_fetch_saves_no_copy_and_says_so() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let plex = FakePlex::page(503, None, "");
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    // Let the start-up read and its one automatic refresh finish before the test changes the
    // session, so the change is the only refresh this frame records.
    wait_for_no_request(&mut harness);
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_data());
    harness.run();
    settle(&mut harness, "the PLEX error", |h| {
        errors(h)
            .iter()
            .any(|text| text == "Could not fetch the PLEX price: ESI answered with status 503")
    });
    assert_eq!(plex.asked(), vec![PLEX_URL.to_owned()]);
    assert_eq!(stored_records(&dir), 1);
    assert!(copies(&dir).is_empty());
}

#[test]
fn wallet_only_data_shows_assets_and_jobs_as_incomplete_dashes() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_with_wallet(Money::from_ten_thousandths(50_000)));
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    match &records[0].snapshot {
        Snapshot::Seen(holdings) => {
            assert_eq!(holdings.assets, None);
            assert_eq!(holdings.jobs_output, None);
        }
        Snapshot::Imported(_) | Snapshot::Removed => {
            panic!("expected a seen record")
        }
    }
    open_net_worth(&mut harness);
    settle(&mut harness, "the net worth tables", |h| {
        shown(h, "Other parts")
    });
    let missing = "–";
    assert!(on_row(&harness, "Main", &["5", missing]));
    assert!(on_row(&harness, "Assets", &[missing]));
    assert!(on_row(&harness, "Jobs", &[missing]));
    assert_eq!(
        hover(&mut harness, missing),
        vec!["Not fetched yet".to_owned()]
    );
}

#[test]
fn fetched_empty_assets_and_jobs_are_known_zero_with_no_incomplete_hover() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let mut data = main_with_wallet(Money::from_ten_thousandths(50_000));
    data.assets = Some(fetched(OwnedAssets {
        assets: CharacterAssets {
            character_id: i64::try_from(MAIN).expect("an id that fits"),
            updated: Some(990_000),
            assets: Vec::new(),
        },
        names: Default::default(),
    }));
    data.orders = Some(fetched(Vec::new()));
    data.jobs = Some(fetched(Vec::new()));
    data.contracts = Some(fetched(Vec::new()));
    harness.state_mut().shared_mut().session.replace(data);
    harness.run();
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    match &records[0].snapshot {
        Snapshot::Seen(holdings) => {
            assert_eq!(holdings.assets, Some(BTreeMap::new()));
            assert_eq!(holdings.jobs_output, Some(BTreeMap::new()));
        }
        Snapshot::Imported(_) | Snapshot::Removed => {
            panic!("expected a seen record")
        }
    }
    open_net_worth(&mut harness);
    settle(&mut harness, "the net worth tables", |h| {
        shown(h, "Other parts")
    });
    assert!(
        harness
            .query_all_by_label_contains("incomplete")
            .next()
            .is_none()
    );
    assert!(
        hover(&mut harness, "–").is_empty(),
        "a known zero has no hover"
    );
}

#[test]
fn a_plex_price_that_keeps_failing_is_said_once() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let plex = FakePlex::page(503, None, "");
    harness.state_mut().shared_mut().plex_http = Arc::new(plex.clone());
    wait_for_no_request(&mut harness);
    for data in [main_data(), main_holding_plex()] {
        harness.state_mut().shared_mut().session.replace(data);
        harness.run();
        wait_for_no_request(&mut harness);
    }
    assert_eq!(plex.asked().len(), 2);
    let said = harness
        .state_mut()
        .shared_mut()
        .notices
        .iter()
        .filter(|notice| notice.text.starts_with("Could not fetch the PLEX price: "))
        .map(|notice| notice.times())
        .sum::<u32>();
    assert_eq!(said, 1);
}

/// Keeps the worker busy, as a long refresh does, until the sender given back is dropped.
fn hold_worker(harness: &mut Harness<'static, App>) -> mpsc::Sender<()> {
    let (release, held) = mpsc::channel::<()>();
    let queued = harness
        .state_mut()
        .shared_mut()
        .worker
        .run(Box::new(move || {
            // Nothing is ever sent: this ends when the test drops the sender.
            let _ended = held.recv();
        }));
    assert!(queued, "the worker runs");
    release
}

fn replace_wallet(harness: &mut Harness<'static, App>, wallet: i64) {
    harness
        .state_mut()
        .shared_mut()
        .session
        .replace(main_with_wallet(Money::from_ten_thousandths(wallet)));
}

/// The wallets of the stored records, in the order they were written.
fn stored_wallets(dir: &TempDir) -> Vec<i64> {
    store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read")
        .iter()
        .map(|record| match &record.snapshot {
            Snapshot::Seen(holdings) => holdings.wallet.expect("a wallet").ten_thousandths(),
            Snapshot::Imported(_) | Snapshot::Removed => panic!("expected a seen record"),
        })
        .collect()
}

#[test]
fn the_window_writes_no_record_itself_and_the_worker_writes_it_once() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let release = hold_worker(&mut harness);
    replace_wallet(&mut harness, 50_000);
    harness.run_steps(5);
    assert_eq!(stored_records(&dir), 0, "no frame writes the record");
    drop(release);
    wait_for_app(&mut harness);
    assert_eq!(stored_wallets(&dir), [50_000]);
}

#[test]
fn refreshes_that_follow_each_other_while_the_worker_is_busy_are_each_recorded_once() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let release = hold_worker(&mut harness);
    replace_wallet(&mut harness, 50_000);
    harness.run_steps(1);
    replace_wallet(&mut harness, 70_000);
    harness.run_steps(1);
    assert_eq!(stored_records(&dir), 0);
    drop(release);
    // This one arrives while the first two are being written.
    replace_wallet(&mut harness, 90_000);
    harness.run_steps(1);
    wait_for_app(&mut harness);
    assert_eq!(stored_wallets(&dir), [50_000, 70_000, 90_000]);
}

#[test]
fn a_record_still_waiting_when_the_app_closes_is_written_once() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let release = hold_worker(&mut harness);
    replace_wallet(&mut harness, 50_000);
    harness.run_steps(1);
    eframe::App::on_exit(harness.state_mut());
    assert_eq!(stored_wallets(&dir), [50_000]);
    drop(release);
    wait_for_app(&mut harness);
    assert_eq!(
        stored_wallets(&dir),
        [50_000],
        "the worker writes no second one"
    );
}

#[test]
fn a_character_removed_while_its_record_waits_does_not_come_back() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    let release = hold_worker(&mut harness);
    replace_wallet(&mut harness, 50_000);
    harness.run_steps(1);
    let shared = harness.state_mut().shared_mut();
    shared.session.remove_character(MAIN);
    shared
        .store
        .add_record(&Record {
            character: CharacterKey::Id(MAIN),
            at: NOW,
            snapshot: Snapshot::Removed,
        })
        .expect("the removal is written");
    drop(release);
    wait_for_app(&mut harness);
    let records = store_of(&dir.path().join("data"))
        .records(0, NOW)
        .expect("records read");
    let last = records.last().expect("a record");
    assert!(matches!(last.snapshot, Snapshot::Removed));
}
