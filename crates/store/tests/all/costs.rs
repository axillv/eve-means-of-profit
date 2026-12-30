#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    use mop_core::fees::{
        BrokerFee, Standing, broker_charge, npc_broker_rate, sales_tax, sales_tax_rate,
    };
    use mop_core::freight::Packing;
    use mop_core::money::{Money, Rate};
    use mop_market::book::PriceRule;
    use mop_sde::{Facility, Security};
    use mop_store::{
        CharacterStanding, FacilityCosts, FeeSettings, FeeSource, PlanRecord, ResolvedFees,
        SellMode, StandingKind, Store, StoreError,
    };
    use rusqlite::Connection;

    const JITA: u32 = 30_000_142;
    const AZBEL: u32 = 35_826;
    const RAITARU: u32 = 35_825;
    const RIG: u32 = 37_157;

    fn raw(path: &Path) -> Connection {
        Connection::open(path).expect("open")
    }

    fn npc_station() -> Facility {
        Facility {
            structure: None,
            security: Security::High,
            rigs: Vec::new(),
        }
    }

    fn raitaru() -> Facility {
        Facility {
            structure: Some(RAITARU),
            security: Security::Null,
            rigs: vec![RIG],
        }
    }

    /// A new file with the NPC station (id 1) and the Raitaru (id 2).
    fn store_with_two_facilities() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("user.sqlite");
        let mut store = Store::open(&path, 1_000).expect("open").store;
        assert_eq!(
            store
                .add_facility("NPC hisec", &npc_station())
                .expect("npc"),
            1
        );
        assert_eq!(
            store
                .add_facility("Raitaru null", &raitaru())
                .expect("raitaru"),
            2
        );
        (dir, path, store)
    }

    fn hobgoblin(id: i64) -> PlanRecord {
        PlanRecord {
            id,
            name: "Hobgoblin 10".to_owned(),
            product: 2456,
            quantity: 10,
            build: BTreeSet::from([2454]),
            me: BTreeMap::from([(2456, 2)]),
            manufacturing: None,
            reactions: None,
            price_rule: PriceRule::LowestSell,
            route: None,
            service: None,
            packing: Packing::FillOnly,
            pasted_stock: "Tritanium 1,000".to_owned(),
            created_at: 1_000,
            updated_at: 1_000,
        }
    }

    /// The reason of an `InvalidCosts` refusal; any other error fails the test.
    fn refused(err: StoreError) -> String {
        let text = format!("{err:?}");
        let StoreError::InvalidCosts(reason) = err else {
            panic!("expected InvalidCosts, got {text}")
        };
        reason
    }

    /// The text of a `BadData` error; any other error fails the test.
    fn bad_data(err: StoreError) -> String {
        let text = format!("{err:?}");
        let StoreError::BadData(what) = err else {
            panic!("expected BadData, got {text}")
        };
        what
    }

    fn costs(system: Option<u32>, tax: Option<u32>) -> FacilityCosts {
        FacilityCosts {
            system,
            tax: tax.map(Rate::from_ppm),
        }
    }

    #[test]
    fn a_facilitys_system_and_tax_are_saved_and_kept_by_a_rename() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        let set = costs(Some(JITA), Some(10_000));

        store.set_facility_costs(2, &set).expect("set");
        assert_eq!(store.facility_costs(2).expect("read"), set);
        assert_eq!(
            store.all_facility_costs().expect("all"),
            BTreeMap::from([(1, costs(None, Some(2_500))), (2, set)])
        );

        store
            .update_facility(2, "Raitaru Jita", &raitaru())
            .expect("rename");
        assert_eq!(store.facility_costs(2).expect("after rename"), set);

        store.delete_facility(2).expect("delete");
        assert_eq!(
            store.all_facility_costs().expect("after delete"),
            BTreeMap::from([(1, costs(None, Some(2_500)))])
        );
    }

    #[test]
    fn refused_facility_costs_leave_the_saved_ones() {
        let (_dir, _path, mut store) = store_with_two_facilities();

        let tax = store
            .set_facility_costs(1, &costs(None, Some(1_000_001)))
            .expect_err("tax above 100%");
        assert_eq!(refused(tax), "tax must be from 0% to 100%");
        let system = store
            .set_facility_costs(1, &costs(Some(0), None))
            .expect_err("system 0");
        assert_eq!(refused(system), "pick a solar system");
        assert!(matches!(
            store.set_facility_costs(99, &costs(Some(JITA), None)),
            Err(StoreError::NotFound)
        ));
        assert_eq!(
            store.facility_costs(1).expect("kept"),
            costs(None, Some(2_500))
        );
    }

    #[test]
    fn exactly_100_percent_and_the_top_skill_level_are_kept() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        let whole = costs(Some(JITA), Some(1_000_000));
        store.set_facility_costs(2, &whole).expect("100% tax");
        assert_eq!(store.facility_costs(2).expect("read"), whole);

        let top = FeeSettings {
            accounting: 5,
            broker_relations: 5,
            broker_override: Some(Rate::from_ppm(1_000_000)),
            ..FeeSettings::default()
        };
        store.save_fee_settings(&top).expect("top levels");
        assert_eq!(store.fee_settings().expect("read"), top);
    }

    #[test]
    fn an_npc_station_gets_the_npc_tax_and_a_structure_none() {
        let (_dir, _path, mut store) = store_with_two_facilities();

        let amarr = store
            .add_facility(
                "NPC Amarr",
                &Facility {
                    structure: None,
                    security: Security::High,
                    rigs: Vec::new(),
                },
            )
            .expect("npc");
        let azbel = store
            .add_facility(
                "Azbel",
                &Facility {
                    structure: Some(AZBEL),
                    security: Security::Null,
                    rigs: Vec::new(),
                },
            )
            .expect("structure");

        assert_eq!(
            store.facility_costs(amarr).expect("npc"),
            costs(None, Some(2_500))
        );
        assert_eq!(
            store.facility_costs(azbel).expect("structure"),
            costs(None, None)
        );
    }

    #[test]
    fn fee_settings_survive_a_reopen_and_refused_ones_keep_the_last_saved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("user.sqlite");
        let mut store = Store::open(&path, 1_000).expect("open").store;
        let saved = FeeSettings {
            accounting: 4,
            broker_relations: 5,
            faction_standing: Standing::parse("5.23").expect("faction"),
            corporation_standing: Standing::parse("-1.25").expect("corporation"),
            broker_override: None,
        };
        store.save_fee_settings(&saved).expect("save");
        drop(store);
        let mut store = Store::open(&path, 2_000).expect("reopen").store;
        assert_eq!(store.fee_settings().expect("read"), saved);

        let with_override = FeeSettings {
            broker_override: Some(Rate::from_ppm(13_431)),
            ..saved
        };
        store
            .save_fee_settings(&with_override)
            .expect("save override");
        assert_eq!(store.fee_settings().expect("read"), with_override);

        let skill = store
            .save_fee_settings(&FeeSettings {
                accounting: 6,
                ..with_override
            })
            .expect_err("skill 6");
        assert_eq!(refused(skill), "skill levels are 0 to 5");
        let fee = store
            .save_fee_settings(&FeeSettings {
                broker_override: Some(Rate::from_ppm(1_000_001)),
                ..with_override
            })
            .expect_err("fee above 100%");
        assert_eq!(refused(fee), "broker fee must be from 0% to 100%");
        assert_eq!(store.fee_settings().expect("kept"), with_override);
    }

    #[test]
    fn plan_sell_mode_is_kept_by_a_save_and_copied_by_a_duplicate() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        let id = store.create_plan(&hobgoblin(0), 1_000).expect("create");
        assert_eq!(store.plan_sell_mode(id).expect("new"), SellMode::SellOrder);

        store
            .set_plan_sell_mode(id, SellMode::BuyOrders)
            .expect("set");
        store
            .save_plan(
                &PlanRecord {
                    quantity: 12,
                    ..hobgoblin(id)
                },
                2_000,
            )
            .expect("save");
        assert_eq!(
            store.plan_sell_mode(id).expect("saved"),
            SellMode::BuyOrders
        );
        store
            .set_plan_sell_mode(id, SellMode::SellOrder)
            .expect("back to sell order");
        assert_eq!(store.plan_sell_mode(id).expect("back"), SellMode::SellOrder);
        store
            .set_plan_sell_mode(id, SellMode::BuyOrders)
            .expect("buy orders again");

        let copy = store.duplicate_plan(id, 3_000).expect("duplicate");
        assert_eq!(
            store.plan_sell_mode(copy).expect("copy"),
            SellMode::BuyOrders
        );

        let fresh = store
            .create_plan(
                &PlanRecord {
                    name: "New".to_owned(),
                    ..hobgoblin(0)
                },
                4_000,
            )
            .expect("create new");
        assert_eq!(
            store.plan_sell_mode(fresh).expect("fresh"),
            SellMode::SellOrder
        );

        assert!(matches!(
            store.plan_sell_mode(99),
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.set_plan_sell_mode(99, SellMode::BuyOrders),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn the_database_refuses_codes_outside_their_range() {
        let (_dir, path, mut store) = store_with_two_facilities();
        store.create_plan(&hobgoblin(0), 1_000).expect("plan");
        store
            .save_fee_settings(&FeeSettings::default())
            .expect("fees");
        let conn = raw(&path);

        for sql in [
            "UPDATE plans SET sell_mode = 2 WHERE id = 1",
            "UPDATE facilities SET tax_ppm = 1000001 WHERE id = 1",
            "UPDATE fee_settings SET accounting = 6 WHERE id = 1",
            "UPDATE fee_settings SET faction_standing = 1001 WHERE id = 1",
        ] {
            assert!(conn.execute(sql, []).is_err(), "{sql}");
        }
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an amount")
    }

    fn one_billion() -> Money {
        isk("1,000,000,000.00")
    }

    const CALDARI_STATE: u32 = 500_001;
    const CALDARI_NAVY: u32 = 1_000_035;
    const AMARR_EMPIRE: u32 = 500_003;
    const EMPEROR_FAMILY: u32 = 1_000_061;

    fn standing(from: StandingKind, from_id: u32, hundredths: i16) -> CharacterStanding {
        CharacterStanding {
            from,
            from_id,
            standing: Standing::from_hundredths(hundredths).expect("a standing"),
        }
    }

    fn save_character(
        store: &mut Store,
        id: u64,
        name: &str,
        accounting: u8,
        broker_relations: u8,
        standings: &[CharacterStanding],
    ) {
        let skills = BTreeMap::from([(16_622, accounting), (3_446, broker_relations)]);
        store
            .save_character_skills(id, name, &skills, 1_000)
            .expect("skills");
        store
            .save_character_standings(id, name, standings, 1_000)
            .expect("standings");
    }

    fn jita_typed() -> FeeSettings {
        FeeSettings {
            accounting: 1,
            broker_relations: 2,
            faction_standing: Standing::from_hundredths(100).expect("standing"),
            corporation_standing: Standing::from_hundredths(200).expect("standing"),
            broker_override: None,
        }
    }

    fn seller_fees(
        store: &mut Store,
        seller: Option<u64>,
        covered: &BTreeSet<i64>,
        logged_in: &[(u64, String)],
    ) -> ResolvedFees {
        store
            .fees_for_hub_seller(
                seller,
                covered,
                logged_in,
                CALDARI_NAVY,
                Some(CALDARI_STATE),
            )
            .expect("hub seller fees")
    }

    #[test]
    fn character_fees_use_stored_values_at_jita() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        store.save_fee_settings(&jita_typed()).expect("typed");
        save_character(
            &mut store,
            90_000_001,
            "Ana",
            5,
            5,
            &[
                standing(StandingKind::Faction, CALDARI_STATE, 523),
                standing(StandingKind::NpcCorp, CALDARI_NAVY, 610),
            ],
        );
        let resolved = store
            .fees_for_character(90_000_001, CALDARI_NAVY, Some(CALDARI_STATE))
            .expect("character fees");
        assert_eq!(
            resolved,
            ResolvedFees {
                settings: FeeSettings {
                    accounting: 5,
                    broker_relations: 5,
                    faction_standing: Standing::from_hundredths(523).expect("standing"),
                    corporation_standing: Standing::from_hundredths(610).expect("standing"),
                    broker_override: None,
                },
                source: FeeSource::Character {
                    id: 90_000_001,
                    name: "Ana".to_owned(),
                },
            }
        );
        let tax = sales_tax(
            one_billion(),
            sales_tax_rate(resolved.settings.accounting).expect("tax rate"),
        )
        .expect("tax");
        assert_eq!(tax, isk("33,750,000.00"));
        let broker = broker_charge(
            one_billion(),
            BrokerFee::Npc(
                npc_broker_rate(
                    resolved.settings.broker_relations,
                    resolved.settings.faction_standing,
                    resolved.settings.corporation_standing,
                )
                .expect("broker rate"),
            ),
        )
        .expect("broker")
        .broker;
        assert_eq!(broker, isk("12,211,000.00"));
    }

    #[test]
    fn accounting_zero_missing_values_typed_fallback_and_override() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        let typed = jita_typed();
        store.save_fee_settings(&typed).expect("typed");
        save_character(
            &mut store,
            90_000_002,
            "Bob",
            0,
            0,
            &[standing(StandingKind::Faction, CALDARI_STATE, 0)],
        );
        let none = store
            .fees_for_character(90_000_002, CALDARI_NAVY, Some(CALDARI_STATE))
            .expect("zero fees");
        assert_eq!(none.settings.accounting, 0);
        assert_eq!(none.settings.corporation_standing, Standing::default());
        assert_eq!(none.settings.broker_relations, 0);
        let tax = sales_tax(
            one_billion(),
            sales_tax_rate(none.settings.accounting).expect("tax rate"),
        )
        .expect("tax");
        assert_eq!(tax, isk("75,000,000.00"));

        let fallback = store
            .fees_for_character(90_000_099, CALDARI_NAVY, Some(CALDARI_STATE))
            .expect("fallback");
        assert_eq!(
            fallback,
            ResolvedFees {
                settings: typed,
                source: FeeSource::Typed,
            }
        );

        save_character(
            &mut store,
            90_000_001,
            "Ana",
            5,
            5,
            &[standing(StandingKind::Faction, CALDARI_STATE, 523)],
        );
        store
            .save_fee_settings(&FeeSettings {
                broker_override: Some(Rate::from_ppm(15_000)),
                ..typed
            })
            .expect("override");
        let overridden = store
            .fees_for_character(90_000_001, CALDARI_NAVY, Some(CALDARI_STATE))
            .expect("character override");
        assert_eq!(
            overridden.settings.broker_override,
            Some(Rate::from_ppm(15_000))
        );
        assert_eq!(overridden.settings.accounting, 5);
    }

    #[test]
    fn amarr_broker_fee_with_skill_and_standings_is_exact() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        save_character(
            &mut store,
            90_000_001,
            "Amarr Seller",
            5,
            5,
            &[
                standing(StandingKind::Faction, AMARR_EMPIRE, 200),
                standing(StandingKind::NpcCorp, EMPEROR_FAMILY, 0),
            ],
        );
        let resolved = store
            .fees_for_character(90_000_001, EMPEROR_FAMILY, Some(AMARR_EMPIRE))
            .expect("fees");
        assert_eq!(
            resolved.settings.faction_standing,
            Standing::from_hundredths(200).expect("standing")
        );
        let rate = npc_broker_rate(
            resolved.settings.broker_relations,
            resolved.settings.faction_standing,
            resolved.settings.corporation_standing,
        )
        .expect("rate");
        assert_eq!(rate, Rate::from_ppm(14_400));
        let broker = broker_charge(one_billion(), BrokerFee::Npc(rate))
            .expect("broker")
            .broker;
        assert_eq!(broker, isk("14,400,000.00"));
    }

    fn resolved_character(id: u64, name: &str, accounting: u8, broker: u8) -> ResolvedFees {
        ResolvedFees {
            settings: FeeSettings {
                accounting,
                broker_relations: broker,
                ..FeeSettings::default()
            },
            source: FeeSource::Character {
                id,
                name: name.to_owned(),
            },
        }
    }

    #[test]
    fn best_skilled_uses_covered_or_all_logged_in_characters() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        let typed = FeeSettings {
            accounting: 0,
            broker_relations: 0,
            ..FeeSettings::default()
        };
        store.save_fee_settings(&typed).expect("typed");
        save_character(&mut store, 90_000_001, "Zed", 0, 0, &[]);
        save_character(&mut store, 90_000_002, "Amy", 5, 5, &[]);
        let logged_in = vec![
            (90_000_001, "Zed".to_owned()),
            (90_000_002, "Amy".to_owned()),
        ];

        // Covered subset: only Zed is covered, so Amy's better tax is not compared.
        let covered = BTreeSet::from([90_000_001]);
        let subset = seller_fees(&mut store, None, &covered, &logged_in);
        assert_eq!(subset, resolved_character(90_000_001, "Zed", 0, 0));

        // No covered characters: all logged-in characters are compared.
        let all = seller_fees(&mut store, None, &BTreeSet::new(), &logged_in);
        assert_eq!(all, resolved_character(90_000_002, "Amy", 5, 5));

        // Covered characters not logged in fall back to all logged-in characters.
        let none_covered = BTreeSet::from([90_000_099]);
        let fallback = seller_fees(&mut store, None, &none_covered, &logged_in);
        assert_eq!(fallback, resolved_character(90_000_002, "Amy", 5, 5));

        // A named seller overrides the best choice.
        let named = seller_fees(&mut store, Some(90_000_001), &BTreeSet::new(), &logged_in);
        assert_eq!(named, resolved_character(90_000_001, "Zed", 0, 0));
    }

    #[test]
    fn best_skilled_skips_an_unread_character_and_never_lends_it_typed_values() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        let typed = FeeSettings {
            accounting: 5,
            broker_relations: 5,
            faction_standing: standing(StandingKind::Faction, 500_001, 523).standing,
            corporation_standing: standing(StandingKind::NpcCorp, 1_000_035, 610).standing,
            broker_override: None,
        };
        store.save_fee_settings(&typed).expect("typed");
        save_character(
            &mut store,
            90_000_001,
            "Kessa Dorn",
            4,
            5,
            &[
                standing(StandingKind::Faction, AMARR_EMPIRE, 200),
                standing(StandingKind::NpcCorp, EMPEROR_FAMILY, 0),
            ],
        );
        let logged_in = vec![
            (90_000_002, "Tamo Rhul".to_owned()),
            (90_000_001, "Kessa Dorn".to_owned()),
        ];
        let resolved = store
            .fees_for_hub_seller(
                None,
                &BTreeSet::new(),
                &logged_in,
                EMPEROR_FAMILY,
                Some(AMARR_EMPIRE),
            )
            .expect("best skilled");
        assert_eq!(
            resolved.source,
            FeeSource::Character {
                id: 90_000_001,
                name: "Kessa Dorn".to_owned(),
            },
            "an unread Tamo must not win with the Typed profile"
        );
        assert_eq!(resolved.settings.accounting, 4);
        assert_eq!(
            resolved.settings.faction_standing,
            standing(StandingKind::Faction, AMARR_EMPIRE, 200).standing
        );
        assert_eq!(
            resolved.settings.corporation_standing,
            Standing::default(),
            "the Typed Caldari standings do not apply at Amarr"
        );

        let only_unread = store
            .fees_for_hub_seller(
                None,
                &BTreeSet::new(),
                &[(90_000_002, "Tamo Rhul".to_owned())],
                EMPEROR_FAMILY,
                Some(AMARR_EMPIRE),
            )
            .expect("no read character");
        assert_eq!(
            only_unread,
            ResolvedFees {
                settings: typed,
                source: FeeSource::Typed,
            }
        );
    }

    #[test]
    fn best_skilled_uses_typed_when_missing_and_breaks_ties() {
        let (_dir, _path, mut store) = store_with_two_facilities();
        let typed = FeeSettings {
            accounting: 0,
            broker_relations: 0,
            ..FeeSettings::default()
        };
        store.save_fee_settings(&typed).expect("typed");
        let typed_only = ResolvedFees {
            settings: typed,
            source: FeeSource::Typed,
        };
        let missing = store
            .fees_for_named_seller(90_000_099, CALDARI_NAVY, Some(CALDARI_STATE))
            .expect("missing named");
        assert_eq!(missing, typed_only);
        let nobody = seller_fees(&mut store, None, &BTreeSet::new(), &[]);
        assert_eq!(nobody, typed_only);
        let empty_covered = seller_fees(&mut store, None, &BTreeSet::from([90_000_001]), &[]);
        assert_eq!(empty_covered, typed_only);

        save_character(&mut store, 90_000_005, "Beta", 3, 3, &[]);
        save_character(&mut store, 90_000_004, "Alpha", 3, 3, &[]);
        let by_name = seller_fees(
            &mut store,
            None,
            &BTreeSet::new(),
            &[
                (90_000_005, "Beta".to_owned()),
                (90_000_004, "Alpha".to_owned()),
            ],
        );
        assert_eq!(by_name, resolved_character(90_000_004, "Alpha", 3, 3));
        let by_id = seller_fees(
            &mut store,
            None,
            &BTreeSet::new(),
            &[
                (90_000_005, "Same".to_owned()),
                (90_000_004, "Same".to_owned()),
            ],
        );
        assert_eq!(by_id, resolved_character(90_000_004, "Same", 3, 3));
    }

    #[test]
    fn stored_values_rust_cannot_read_are_bad_data_naming_the_place() {
        let (_dir, path, mut store) = store_with_two_facilities();
        store.create_plan(&hobgoblin(0), 1_000).expect("plan");
        store
            .save_fee_settings(&FeeSettings::default())
            .expect("fees");
        drop(store);
        raw(&path)
            .execute_batch(
                "PRAGMA ignore_check_constraints = ON;
                 UPDATE plans SET sell_mode = 7 WHERE id = 1;
                 UPDATE fee_settings SET faction_standing = 5000 WHERE id = 1;
                 UPDATE facilities SET tax_ppm = -1 WHERE id = 1;",
            )
            .expect("write unchecked");
        let mut store = Store::open(&path, 2_000).expect("reopen").store;

        let mode = bad_data(store.plan_sell_mode(1).expect_err("sell mode"));
        assert!(
            mode.contains("plans row 1") && mode.contains("sell_mode"),
            "{mode}"
        );
        let standing = bad_data(store.fee_settings().expect_err("standing"));
        assert!(
            standing.contains("fee_settings row 1") && standing.contains("faction_standing"),
            "{standing}"
        );
        let tax = bad_data(store.facility_costs(1).expect_err("tax"));
        assert!(
            tax.contains("facilities row 1") && tax.contains("tax_ppm"),
            "{tax}"
        );
    }
}
