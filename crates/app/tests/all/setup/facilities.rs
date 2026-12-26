use super::*;
use crate::ui;
use mop_core::industry::Activity;
use mop_core::money::Rate;
use mop_sde::{Facility, Security};
use mop_store::FacilityCosts;

/// The type ids of a list of rigs, in the order given.
fn type_ids(rigs: &[mop_sde::Rig]) -> Vec<TypeId> {
    rigs.iter().map(|rig| rig.type_id).collect()
}

/// The text in the text field with this caption; empty when it has none.
fn field_text(harness: &Harness<'_, App>, caption: &str) -> String {
    harness
        .query_all_by_label(caption)
        .find(|node| node.accesskit_node().role() == Role::TextInput)
        .unwrap_or_else(|| panic!("no text field captioned {caption}"))
        .accesskit_node()
        .value()
        .as_deref()
        .unwrap_or_default()
        .to_owned()
}

/// The rect of the button whose accessible name is `name`, or starts with `name` and a space.
fn button_rect(harness: &Harness<'_, App>, name: &str) -> egui::Rect {
    harness
        .query_all_by(|node| {
            node.role() == Role::Button
                && node
                    .label()
                    .is_some_and(|label| label == name || label.starts_with(&format!("{name} ")))
        })
        .next()
        .unwrap_or_else(|| panic!("no button named {name}"))
        .rect()
}

/// Clicks the first button whose accessible name is `name`, or starts with `name` and a space.
fn click_button(harness: &mut Harness<'_, App>, name: &str) {
    let at = button_rect(harness, name).center();
    harness.hover_at(at);
    harness.run_steps(1);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(1);
    }
    harness.run_steps(3);
}

/// Opens the System search dropdown, searches for `query` and picks the result named `name`.
fn choose_system(harness: &mut Harness<'_, App>, query: &str, name: &str) {
    click_button(harness, "System");
    type_into(harness, "Search System", query);
    let target = harness
        .query_all_by_label(name)
        .last()
        .unwrap_or_else(|| panic!("no search result named {name}"))
        .rect()
        .center();
    harness.hover_at(target);
    harness.run_steps(1);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(1);
    }
    harness.run_steps(3);
}

fn start_facility(harness: &mut Harness<'_, App>, name: &str) {
    ui::click(harness, "+ Facility");
    type_into(harness, "Name", name);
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

fn athanor(folders: &Folders) -> TypeId {
    folders
        .sde()
        .structures()
        .unwrap()
        .into_iter()
        .find(|structure| structure.name == "Athanor")
        .unwrap()
        .type_id
}

#[test]
fn a_new_null_raitaru_lists_its_rigs_and_saves_the_pick() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    start_facility(&mut harness, "Raitaru null");

    ui::pick(&mut harness, "Structure", "Raitaru");
    ui::click(&mut harness, "Null");
    click_button(&mut harness, "Rig 1");
    let listed = type_ids(
        &folders
            .sde()
            .rigs_for(RAITARU, Activity::Manufacturing)
            .unwrap(),
    );
    assert_eq!(listed, RIGS.to_vec(), "the rigs are listed in this order");
    for rig in RIGS {
        let name = folders.sde().item(rig).unwrap().unwrap().name;
        assert!(ui::shown(&harness, &name), "rig {rig} is listed");
    }
    let rig_name = folders.sde().item(RIGS[3]).unwrap().unwrap().name;
    ui::click(&mut harness, &rig_name);
    ui::click(&mut harness, "Save");

    assert!(ui::shown(&harness, "Raitaru null"));
    assert!(ui::on_row(
        &harness,
        "Raitaru null",
        &["Raitaru", "Null", "1"]
    ));
    let dash_count = harness.query_all_by_label("–").count();
    assert!(dash_count >= 2, "System and Tax are missing values");
    let tip = ui::hover(&mut harness, "1");
    assert!(
        tip.iter().any(|line| line == &rig_name),
        "hovering the rig count lists {rig_name}: {tip:?}"
    );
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
    start_facility(&mut harness, "Raitaru null");
    ui::pick(&mut harness, "Structure", "Raitaru");
    ui::click(&mut harness, "Null");
    let second = folders.sde().item(RIGS[3]).unwrap().unwrap().name;
    ui::pick(
        &mut harness,
        "Rig 1",
        &folders.sde().item(RIGS[2]).unwrap().unwrap().name,
    );
    ui::pick(&mut harness, "Rig 2", &second);

    let error = format!("{second} is a second rig of a group that is already fitted");
    assert!(ui::shown(&harness, &error));
    assert!(disabled(&harness, "Save"));
}

#[test]
fn a_second_rig_error_shows_under_the_rig_that_repeats() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    start_facility(&mut harness, "Raitaru null");
    ui::pick(&mut harness, "Structure", "Raitaru");
    ui::click(&mut harness, "Null");
    let second = folders.sde().item(RIGS[3]).unwrap().unwrap().name;
    ui::pick(
        &mut harness,
        "Rig 1",
        &folders.sde().item(RIGS[2]).unwrap().unwrap().name,
    );
    ui::pick(&mut harness, "Rig 2", &second);

    let error = format!("{second} is a second rig of a group that is already fitted");
    let error_rect = harness
        .query_all_by_label(&error)
        .next()
        .unwrap_or_else(|| panic!("the second-rig error shows"))
        .rect();
    let rig_two = button_rect(&harness, "Rig 2");
    let save = button_rect(&harness, "Save");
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
    start_facility(&mut harness, "Raitaru null");
    ui::pick(&mut harness, "Structure", "Raitaru");
    ui::click(&mut harness, "Null");
    let second = folders.sde().item(RIGS[3]).unwrap().unwrap().name;
    ui::pick(
        &mut harness,
        "Rig 1",
        &folders.sde().item(RIGS[2]).unwrap().unwrap().name,
    );
    ui::pick(&mut harness, "Rig 2", &second);

    let error = format!("{second} is a second rig of a group that is already fitted");
    let error_nodes: Vec<_> = harness.query_all_by_label(&error).collect();
    assert_eq!(error_nodes.len(), 1, "the error is drawn once only");
    let security = button_rect(&harness, "Null");
    let rig_one = button_rect(&harness, "Rig 1");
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
    start_facility(&mut harness, "Raitaru null");
    ui::pick(&mut harness, "Structure", "Raitaru");
    ui::click(&mut harness, "Null");
    let rig = folders.sde().item(RIGS[2]).unwrap().unwrap().name;
    ui::pick(&mut harness, "Rig 1", &rig);

    assert!(
        !ui::shown(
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
    let stored = Facility {
        structure: Some(athanor(&folders)),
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
    ui::click(&mut harness, "Athanor high");
    let error_nodes: Vec<_> = harness.query_all_by_label(&error).collect();
    assert_eq!(error_nodes.len(), 1, "the error is drawn once only");
    let error_top = error_nodes[0].rect().top();
    let save = button_rect(&harness, "Save");
    assert!(error_top < save.top(), "the error is above Save");
    assert!(disabled(&harness, "Save"));
}

#[test]
fn an_athanor_is_low_or_null_with_its_own_rigs_and_an_npc_station_has_none() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    start_facility(&mut harness, "Athanor low");
    ui::pick(&mut harness, "Structure", "Athanor");
    // With no system picked, Security is the three choices.
    assert!(ui::shown(&harness, "High"));
    assert!(ui::shown(&harness, "Low"));
    assert!(ui::shown(&harness, "Null"));

    // In a high-sec system a refinery is refused.
    choose_system(&mut harness, "jita", "Jita");
    assert!(ui::shown(&harness, "Not in high sec"));
    assert!(disabled(&harness, "Save"));

    // A low-sec system reads Low, and the Athanor offers its own reaction rigs.
    choose_system(&mut harness, "obe", "Obe");
    assert!(ui::shown(&harness, "Low"));
    assert!(!ui::shown(&harness, "Not in high sec"));
    assert!(!disabled(&harness, "Save"));
    click_button(&mut harness, "Rig 1");
    let sde = folders.sde();
    let listed = type_ids(&sde.rigs_for(athanor(&folders), Activity::Reaction).unwrap());
    assert_eq!(
        listed,
        vec![46_486, 46_487],
        "the Athanor rigs are exactly these"
    );
    for rig in listed {
        let name = sde.item(rig).unwrap().unwrap().name;
        assert!(ui::shown(&harness, &name), "Athanor rig {rig} is listed");
    }
}

#[test]
fn an_npc_station_shows_no_rig_dropdowns() {
    let folders = Folders::new();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    start_facility(&mut harness, "Station");
    assert!(
        !ui::shown(&harness, "Rig 1"),
        "an NPC station shows no rig dropdowns"
    );
}

#[test]
fn a_second_facility_with_the_same_name_shows_the_name_taken_text() {
    let folders = Folders::new();
    facility(&folders, "Raitaru null", &raitaru_null());
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    start_facility(&mut harness, " raitaru NULL ");
    ui::click(&mut harness, "Save");
    assert!(ui::shown(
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
    ui::click(&mut harness, "Raitaru null");
    ui::click(&mut harness, "Delete");
    assert!(ui::shown(&harness, "In use by: Hobgoblin 10"));
    assert_eq!(folders.store().facilities().unwrap().len(), 1);
}

#[test]
fn a_saved_security_that_differs_from_its_system_stays_until_a_system_is_picked_again() {
    let folders = Folders::new();
    let id = facility(&folders, "Raitaru null", &raitaru_null());
    folders
        .store()
        .set_facility_costs(
            id,
            &FacilityCosts {
                system: Some(30_000_142),
                tax: None,
            },
        )
        .unwrap();
    let mut harness = start(&folders);
    open_section(&mut harness, "Facilities");
    ui::click(&mut harness, "Raitaru null");
    assert_eq!(field_text(&harness, "Name"), "Raitaru null");
    assert_eq!(
        harness.query_all_by_label("Null").count(),
        2,
        "the saved security Null shows in the row and the editor"
    );
    assert!(!ui::shown(&harness, "High"));

    choose_system(&mut harness, "jita", "Jita");
    assert!(ui::shown(&harness, "High"), "picking Jita reads High");
    assert_eq!(harness.query_all_by_label("Null").count(), 1);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one picture with its three facilities set up in place"
)]
fn the_facilities_picture_for_the_owner_is_taken() {
    let folders = Folders::new();
    let sde = folders.sde();
    let azbel_id = sde
        .structures()
        .unwrap()
        .into_iter()
        .find(|structure| structure.name == "Azbel")
        .unwrap()
        .type_id;
    let all_rigs = sde.rigs_for(RAITARU, Activity::Manufacturing).unwrap();
    let mut first_rigs: Vec<TypeId> = Vec::new();
    for rig in all_rigs {
        let mut trial = first_rigs.clone();
        trial.push(rig.type_id);
        if sde
            .check_facility(
                &Facility {
                    structure: Some(RAITARU),
                    security: Security::Low,
                    rigs: trial.clone(),
                },
                Activity::Manufacturing,
            )
            .is_ok()
        {
            first_rigs = trial;
            if first_rigs.len() == 2 {
                break;
            }
        }
    }
    let first = facility(
        &folders,
        "Obe Raitaru",
        &Facility {
            structure: Some(RAITARU),
            security: Security::Low,
            rigs: first_rigs.clone(),
        },
    );
    let second = facility(
        &folders,
        "Perimeter Azbel",
        &Facility {
            structure: Some(azbel_id),
            security: Security::High,
            rigs: Vec::new(),
        },
    );
    let third = facility(
        &folders,
        "Station",
        &Facility {
            structure: None,
            security: Security::High,
            rigs: Vec::new(),
        },
    );
    let mut store = folders.store();
    store
        .set_facility_costs(
            first,
            &FacilityCosts {
                system: Some(30_000_205),
                tax: Some(Rate::from_ppm(10_000)),
            },
        )
        .unwrap();
    store
        .set_facility_costs(
            second,
            &FacilityCosts {
                system: Some(30_000_144),
                tax: Some(Rate::from_ppm(20_000)),
            },
        )
        .unwrap();
    store
        .set_facility_costs(
            third,
            &FacilityCosts {
                system: Some(30_000_142),
                tax: Some(Rate::from_ppm(2_500)),
            },
        )
        .unwrap();
    drop(store);

    let mut harness = start_at(&folders, vec2(1280.0, 720.0));
    ui::hide_database_size(&harness);
    open_section(&mut harness, "Facilities");
    ui::click(&mut harness, "Obe Raitaru");
    let rig_count = if first_rigs.is_empty() {
        "–".to_owned()
    } else {
        first_rigs.len().to_string()
    };
    assert!(ui::on_row(
        &harness,
        "Obe Raitaru",
        &["Raitaru", "Obe", "Low", "1.00%", rig_count.as_str()]
    ));
    assert!(ui::on_row(
        &harness,
        "Perimeter Azbel",
        &["Azbel", "Perimeter", "High", "2.00%"]
    ));
    assert!(ui::on_row(
        &harness,
        "Station",
        &["NPC station", "Jita", "High", "0.25%"]
    ));
    harness.run_steps(3);
    ui::picture(&mut harness, "settings-facilities");
}
