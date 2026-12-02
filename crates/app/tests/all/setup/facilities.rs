use super::*;
use mop_core::industry::Activity;
use mop_sde::{Facility, Security};

/// The type ids of a list of rigs, in the order given.
fn type_ids(rigs: &[mop_sde::Rig]) -> Vec<TypeId> {
    rigs.iter().map(|rig| rig.type_id).collect()
}

/// The rect of the combo box that shows `value`.
fn combo_rect(harness: &Harness<'_, App>, value: &str) -> egui::Rect {
    harness
        .query_all_by_value(value)
        .find(|node| node.accesskit_node().role() == Role::ComboBox)
        .unwrap_or_else(|| panic!("no combo box shows {value}"))
        .rect()
}

/// Fills the facility form as a null-security Raitaru, then picks `rigs` in slot order.
fn raitaru_null_with(harness: &mut Harness<'_, App>, folders: &Folders, rigs: &[TypeId]) {
    new_facility(harness, "Raitaru null");
    click_combo(harness, "NPC station", 0);
    click_nth(harness, "Raitaru", 0);
    click_combo(harness, "High", 0);
    click_nth(harness, "Null", 0);
    for rig in rigs {
        click_combo(harness, "(none)", 0);
        let name = folders.sde().item(*rig).unwrap().unwrap().name;
        click_nth(harness, &name, 0);
    }
}

/// Adds a facility straight to the store, for tests that start from one.
fn facility(folders: &Folders, name: &str, facility: &Facility) -> i64 {
    folders.store().add_facility(name, facility).unwrap()
}

fn raitaru_null() -> Facility {
    Facility {
        structure: Some(RAITARU),
        security: Security::Null,
        rigs: vec![RIGS[3]],
    }
}

#[test]
fn a_new_null_raitaru_lists_its_rigs_and_saves_the_pick() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    new_facility(&mut harness, "Raitaru null");

    click_combo(&mut harness, "NPC station", 0);
    click_nth(&mut harness, "Raitaru", 0);
    click_combo(&mut harness, "High", 0);
    click_nth(&mut harness, "Null", 0);
    click_combo(&mut harness, "(none)", 0);
    let listed = type_ids(
        &folders
            .sde()
            .rigs_for(RAITARU, Activity::Manufacturing)
            .unwrap(),
    );
    assert_eq!(listed, RIGS.to_vec(), "the rigs are listed in this order");
    for rig in RIGS {
        let name = folders.sde().item(rig).unwrap().unwrap().name;
        assert!(shown(&harness, &name), "rig {rig} is listed");
    }
    click_nth(
        &mut harness,
        &folders.sde().item(RIGS[3]).unwrap().unwrap().name,
        0,
    );
    click_nth(&mut harness, "Save", 0);

    let rig_name = folders.sde().item(RIGS[3]).unwrap().unwrap().name;
    assert!(shown(&harness, "Raitaru null"));
    // The row's System and Tax are dashes: the facility has no system and no tax yet.
    let row = harness
        .query_all_by_label("Raitaru null")
        .next()
        .unwrap()
        .rect()
        .min
        .y;
    let on_row = |text: &str| {
        harness
            .query_all_by_label(text)
            .filter(|node| (node.rect().min.y - row).abs() < 1.0)
            .count()
    };
    assert_eq!(on_row("Raitaru"), 1);
    assert_eq!(on_row("Null"), 1);
    assert_eq!(on_row("—"), 2);
    assert!(shown(&harness, &rig_name));
    let stored = folders.store().facilities().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "Raitaru null");
    assert_eq!(stored[0].facility, raitaru_null());
}

#[test]
fn a_rig_twice_shows_its_error_and_disables_save() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    new_facility(&mut harness, "Raitaru null");
    click_combo(&mut harness, "NPC station", 0);
    click_nth(&mut harness, "Raitaru", 0);
    click_combo(&mut harness, "High", 0);
    click_nth(&mut harness, "Null", 0);
    click_combo(&mut harness, "(none)", 0);
    click_nth(
        &mut harness,
        &folders.sde().item(RIGS[2]).unwrap().unwrap().name,
        0,
    );
    click_combo(&mut harness, "(none)", 0);
    click_nth(
        &mut harness,
        &folders.sde().item(RIGS[3]).unwrap().unwrap().name,
        0,
    );

    let name = folders.sde().item(RIGS[3]).unwrap().unwrap().name;
    let error = format!("{name} is a second rig of a group that is already fitted");
    assert!(shown(&harness, &error));
    assert!(disabled(&harness, "Save"));
}

#[test]
fn a_second_rig_error_shows_under_the_rig_that_repeats() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    raitaru_null_with(&mut harness, &folders, &[RIGS[2], RIGS[3]]);

    let second = folders.sde().item(RIGS[3]).unwrap().unwrap().name;
    let error = format!("{second} is a second rig of a group that is already fitted");
    let error_rect = harness
        .query_all_by_label(&error)
        .next()
        .unwrap_or_else(|| panic!("the second-rig error shows"))
        .rect();
    let rig_two = combo_rect(&harness, &second);
    let save = harness
        .query_all_by_label("Save")
        .next()
        .expect("the Save button shows")
        .rect();
    assert!(
        error_rect.top() >= rig_two.bottom() - 0.5,
        "the error is below the rig 2 dropdown, not above it"
    );
    assert!(
        error_rect.top() - rig_two.bottom() <= 8.0,
        "the error sits directly under the rig 2 dropdown"
    );
    assert!(error_rect.top() < save.top(), "the error is above Save");
}

#[test]
fn a_second_rig_error_disables_save_and_leaves_the_fields_above_it_clear() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    raitaru_null_with(&mut harness, &folders, &[RIGS[2], RIGS[3]]);

    let first = folders.sde().item(RIGS[2]).unwrap().unwrap().name;
    let second = folders.sde().item(RIGS[3]).unwrap().unwrap().name;
    let error = format!("{second} is a second rig of a group that is already fitted");
    let error_nodes: Vec<_> = harness.query_all_by_label(&error).collect();
    assert_eq!(error_nodes.len(), 1, "the error is drawn once only");
    let security = combo_rect(&harness, "Null");
    let rig_one = combo_rect(&harness, &first);
    for node in error_nodes {
        let rect = node.rect();
        assert!(
            !(rect.bottom() > security.bottom() && rect.top() < rig_one.top()),
            "no error is drawn between the Security field and the rig 1 dropdown"
        );
    }
    assert!(disabled(&harness, "Save"));
}

#[test]
fn one_rig_alone_shows_no_error_and_save_is_enabled() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    raitaru_null_with(&mut harness, &folders, &[RIGS[2]]);

    let rig = folders.sde().item(RIGS[2]).unwrap().unwrap().name;
    assert!(
        !shown(
            &harness,
            &format!("{rig} is a second rig of a group that is already fitted")
        ),
        "one rig of a group is not a second rig"
    );
    assert!(!disabled(&harness, "Save"));
}

#[test]
fn a_rig_less_error_with_an_empty_rig_slot_is_drawn_once_above_save() {
    let folders = Folders::new();
    let athanor = {
        let sde = folders.sde();
        sde.structures()
            .unwrap()
            .into_iter()
            .find(|structure| structure.name == "Athanor")
            .unwrap()
            .type_id
    };
    // A refinery is never in high sec, and the form takes the stored security as it is, so
    // this stored set-up opens with an error that names no rig, above the empty rig slots.
    let stored = Facility {
        structure: Some(athanor),
        security: Security::High,
        rigs: Vec::new(),
    };
    facility(&folders, "Athanor high", &stored);
    let error = folders
        .sde()
        .check_facility(&stored, Activity::Reaction)
        .unwrap_err()
        .to_string();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    click(&mut harness, "Athanor high");
    click_nth(&mut harness, "Edit", 0);
    let error_nodes: Vec<_> = harness.query_all_by_label(&error).collect();
    assert_eq!(error_nodes.len(), 1, "the error is drawn once only");
    let error_top = error_nodes[0].rect().top();
    let save = harness
        .query_all_by_label("Save")
        .next()
        .expect("the Save button shows")
        .rect();
    assert!(error_top < save.top(), "the error is above Save");
    assert!(disabled(&harness, "Save"));
}

#[test]
fn an_athanor_is_low_or_null_with_its_own_rigs_and_an_npc_station_has_none() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    new_facility(&mut harness, "Athanor low");
    click_combo(&mut harness, "NPC station", 0);
    click_nth(&mut harness, "Athanor", 0);
    // The refinery takes Low from High, and the security list offers no High.
    click_combo(&mut harness, "Low", 0);
    assert!(!shown(&harness, "High"), "a refinery is never in high sec");
    assert!(shown(&harness, "Null"));
    click_nth(&mut harness, "Low", 0);
    click_combo(&mut harness, "(none)", 0);
    let sde = folders.sde();
    let athanor = sde
        .structures()
        .unwrap()
        .into_iter()
        .find(|structure| structure.name == "Athanor")
        .unwrap()
        .type_id;
    let listed = type_ids(&sde.rigs_for(athanor, Activity::Reaction).unwrap());
    assert_eq!(
        listed,
        vec![46_486, 46_487],
        "the Athanor rigs are exactly these"
    );
    for rig in listed {
        let name = sde.item(rig).unwrap().unwrap().name;
        assert!(shown(&harness, &name), "Athanor rig {rig} is listed");
    }
}

#[test]
fn an_npc_station_shows_no_rig_dropdowns() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    new_facility(&mut harness, "Station");
    assert!(
        !shown(&harness, "Rig 1"),
        "an NPC station shows no rig dropdowns"
    );
}

#[test]
fn a_second_facility_with_the_same_name_shows_the_name_taken_text() {
    let folders = Folders::new();
    facility(&folders, "Raitaru null", &raitaru_null());
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    new_facility(&mut harness, " raitaru NULL ");
    click_nth(&mut harness, "Save", 0);
    assert!(shown(
        &harness,
        "A facility named raitaru NULL already exists."
    ));
}

#[test]
fn deleting_a_facility_a_plan_uses_shows_the_plan_name_and_keeps_it() {
    let folders = Folders::new();
    let id = facility(&folders, "Raitaru null", &raitaru_null());
    let product = folders.sde().find_exact("Hobgoblin II").unwrap().unwrap();
    folders
        .store()
        .create_plan(
            &PlanRecord {
                id: 0,
                name: "Hobgoblin 10".to_owned(),
                product,
                quantity: 10,
                build: BTreeSet::new(),
                me: BTreeMap::new(),
                manufacturing: Some(id),
                reactions: None,
                price_rule: PriceRule::WalkSell,
                route: None,
                service: None,
                packing: Packing::TopUp,
                pasted_stock: String::new(),
                created_at: NOW,
                updated_at: NOW,
            },
            NOW,
        )
        .unwrap();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    click(&mut harness, "Raitaru null");
    click_nth(&mut harness, "Delete", 0);
    assert!(shown(&harness, "In use by: Hobgoblin 10"));
    assert_eq!(folders.store().facilities().unwrap().len(), 1);
}
