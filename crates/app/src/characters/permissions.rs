//! The `Add character` dialog: the EVE permissions the login asks for, in four groups. A new
//! dialog ticks what the app uses now and the features that are coming, leaves the corporation and
//! in-game action scopes unticked, and returns the ticked scopes when the player presses CCP's
//! login image.

use egui::{Checkbox, Context, Sense, Ui, Window, vec2};

use crate::images::{self, Picture};

/// One permission: what it is called, the scope EVE is asked for, and the plain line under it.
pub(super) struct Permission {
    pub(super) label: &'static str,
    pub(super) scope: &'static str,
    pub(super) line: &'static str,
}

/// A group of permissions with the title above them and, sometimes, a line about what it needs.
pub(super) struct Group {
    pub(super) title: &'static str,
    pub(super) note: Option<&'static str>,
    pub(super) items: &'static [Permission],
}

/// What a ticked group means for the dialog's first frame.
const DEFAULT_TICKED: [bool; 4] = [true, true, false, false];

/// The one group the app cannot work without, so the player cannot untick it.
const NEEDED_TITLE: &str = "Used now";
const NEEDED: &str = "The app needs this to work.";

pub(super) const GROUPS: [Group; 4] = [
    Group {
        title: NEEDED_TITLE,
        note: None,
        items: &[
            Permission {
                label: "assets",
                scope: "esi-assets.read_assets.v1",
                line: "Items.",
            },
            Permission {
                label: "structure names",
                scope: "esi-universe.read_structures.v1",
                line: "Structure names.",
            },
            Permission {
                label: "character orders",
                scope: "esi-markets.read_character_orders.v1",
                line: "Market orders.",
            },
            Permission {
                label: "character jobs",
                scope: "esi-industry.read_character_jobs.v1",
                line: "Industry jobs.",
            },
            Permission {
                label: "wallet",
                scope: "esi-wallet.read_character_wallet.v1",
                line: "Wallet.",
            },
            Permission {
                label: "skills",
                scope: "esi-skills.read_skills.v1",
                line: "Skills.",
            },
            Permission {
                label: "blueprints",
                scope: "esi-characters.read_blueprints.v1",
                line: "Blueprints.",
            },
            Permission {
                label: "standings",
                scope: "esi-characters.read_standings.v1",
                line: "Standings.",
            },
        ],
    },
    Group {
        title: "Coming features",
        note: None,
        items: &[
            Permission {
                label: "structure markets",
                scope: "esi-markets.structure_markets.v1",
                line: "Structure markets.",
            },
            Permission {
                label: "structure search",
                scope: "esi-search.search_structures.v1",
                line: "Structure search.",
            },
            Permission {
                label: "contracts",
                scope: "esi-contracts.read_character_contracts.v1",
                line: "Contracts.",
            },
            Permission {
                label: "mining ledger",
                scope: "esi-industry.read_character_mining.v1",
                line: "Mining ledger.",
            },
            Permission {
                label: "loyalty",
                scope: "esi-characters.read_loyalty.v1",
                line: "Loyalty points.",
            },
            Permission {
                label: "planets",
                scope: "esi-planets.manage_planets.v1",
                line: "Planetary colonies.",
            },
            Permission {
                label: "location",
                scope: "esi-location.read_location.v1",
                line: "Location.",
            },
            Permission {
                label: "implants",
                scope: "esi-clones.read_implants.v1",
                line: "Implants.",
            },
            Permission {
                label: "clones",
                scope: "esi-clones.read_clones.v1",
                line: "Clones.",
            },
            Permission {
                label: "skill queue",
                scope: "esi-skills.read_skillqueue.v1",
                line: "Skill queue.",
            },
            Permission {
                label: "fittings",
                scope: "esi-fittings.read_fittings.v1",
                line: "Fittings.",
            },
            Permission {
                label: "R&D agents",
                scope: "esi-characters.read_agents_research.v1",
                line: "R&D agents.",
            },
        ],
    },
    Group {
        title: "Corporation",
        note: Some("Needs director-like roles in the corporation."),
        items: &[
            Permission {
                label: "roles",
                scope: "esi-characters.read_corporation_roles.v1",
                line: "Roles.",
            },
            Permission {
                label: "assets",
                scope: "esi-assets.read_corporation_assets.v1",
                line: "Items.",
            },
            Permission {
                label: "blueprints",
                scope: "esi-corporations.read_blueprints.v1",
                line: "Blueprints.",
            },
            Permission {
                label: "jobs",
                scope: "esi-industry.read_corporation_jobs.v1",
                line: "Jobs.",
            },
            Permission {
                label: "orders",
                scope: "esi-markets.read_corporation_orders.v1",
                line: "Orders.",
            },
            Permission {
                label: "contracts",
                scope: "esi-contracts.read_corporation_contracts.v1",
                line: "Contracts.",
            },
            Permission {
                label: "wallets",
                scope: "esi-wallet.read_corporation_wallets.v1",
                line: "Wallets.",
            },
            Permission {
                label: "divisions",
                scope: "esi-corporations.read_divisions.v1",
                line: "Division names.",
            },
            Permission {
                label: "structures",
                scope: "esi-corporations.read_structures.v1",
                line: "Structures.",
            },
            Permission {
                label: "mining",
                scope: "esi-industry.read_corporation_mining.v1",
                line: "Mining.",
            },
        ],
    },
    Group {
        title: "Actions in game client",
        note: None,
        items: &[
            Permission {
                label: "open windows",
                scope: "esi-ui.open_window.v1",
                line: "Opens item windows.",
            },
            Permission {
                label: "set waypoints",
                scope: "esi-ui.write_waypoint.v1",
                line: "Sets waypoints.",
            },
        ],
    },
];

/// The dialog's state: one tick per permission, in group order.
#[derive(Debug)]
pub(super) struct Dialog {
    ticked: Vec<Vec<bool>>,
}

impl Dialog {
    /// A dialog with the app's own groups ticked and the optional ones clear.
    pub(super) fn new() -> Self {
        let ticked = GROUPS
            .iter()
            .zip(DEFAULT_TICKED)
            .map(|(group, on)| vec![on; group.items.len()])
            .collect();
        Self { ticked }
    }

    /// The ticked scopes, in group order.
    pub(super) fn scopes(&self) -> Vec<&'static str> {
        let mut scopes = Vec::new();
        for (group, ticked) in GROUPS.iter().zip(&self.ticked) {
            for (item, on) in group.items.iter().zip(ticked) {
                if *on {
                    scopes.push(item.scope);
                }
            }
        }
        scopes
    }
}

/// What the player did with the dialog.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    None,
    Cancel,
    Login(Vec<&'static str>),
}

/// Draws the dialog and says what the player pressed. The login image is the last control, so the
/// groups scroll above it while it stays in reach.
pub(super) fn show(ctx: &Context, dialog: &mut Dialog) -> Outcome {
    let mut open = true;
    let mut outcome = Outcome::None;
    Window::new("Add character")
        .collapsible(false)
        .fixed_size(vec2(340.0, 640.0))
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_min_width(320.0);
            egui::ScrollArea::vertical()
                .max_height(560.0)
                .show(ui, |ui| {
                    for (group, ticked) in GROUPS.iter().zip(dialog.ticked.iter_mut()) {
                        group_header(ui, group, ticked);
                        if let Some(note) = group.note {
                            ui.label(note);
                        }
                        ui.indent(group.title, |ui| {
                            for (item, on) in group.items.iter().zip(ticked.iter_mut()) {
                                row(ui, item, on, group.title == NEEDED_TITLE);
                            }
                        });
                        ui.add_space(4.0);
                    }
                });
            let picture = images::show_at(
                ui,
                Picture::Login {
                    dark: ui.visuals().dark_mode,
                },
                vec2(270.0, 45.0),
                Sense::click(),
            );
            if picture.clicked() {
                outcome = Outcome::Login(dialog.scopes());
            }
        });
    if !open {
        return Outcome::Cancel;
    }
    outcome
}

/// The group's one checkbox and its title: indeterminate when some of its rows are ticked, and a
/// click ticks every row, or clears them all when every row was ticked.
fn group_header(ui: &mut Ui, group: &Group, ticked: &mut [bool]) {
    let needed = group.title == NEEDED_TITLE;
    let count = ticked.iter().filter(|on| **on).count();
    let all = count == ticked.len();
    let mut value = all;
    let response = ui.add_enabled(
        !needed,
        Checkbox::new(&mut value, group.title).indeterminate(count > 0 && !all),
    );
    if needed {
        response.on_disabled_hover_text(NEEDED);
    } else if response.clicked() {
        for on in ticked.iter_mut() {
            *on = !all;
        }
    }
}

/// One permission: its checkbox, then its plain line.
fn row(ui: &mut Ui, item: &Permission, ticked: &mut bool, needed: bool) {
    ui.horizontal(|ui| {
        let response = ui.add_enabled(!needed, Checkbox::new(ticked, item.label));
        if needed {
            response.on_disabled_hover_text(NEEDED);
        }
        ui.label(item.line);
    });
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    /// Every scope the dialog can ask for, in group order.
    fn all_scopes() -> Vec<&'static str> {
        GROUPS
            .iter()
            .flat_map(|group| group.items.iter().map(|item| item.scope))
            .collect()
    }

    /// The 20 scopes a new dialog ticks, in group order.
    fn default_scopes() -> Vec<&'static str> {
        GROUPS
            .iter()
            .zip(DEFAULT_TICKED)
            .filter(|(_, on)| *on)
            .flat_map(|(group, _)| group.items.iter().map(|item| item.scope))
            .collect()
    }

    struct Screen {
        dialog: Dialog,
        outcome: Option<Outcome>,
    }

    fn screen() -> Harness<'static, Screen> {
        Harness::builder()
            .with_size(vec2(360.0, 800.0))
            .build_ui_state(
                |ui, screen: &mut Screen| {
                    let outcome = show(ui.ctx(), &mut screen.dialog);
                    if outcome != Outcome::None {
                        screen.outcome = Some(outcome);
                    }
                },
                Screen {
                    dialog: Dialog::new(),
                    outcome: None,
                },
            )
    }

    #[test]
    fn the_groups_hold_the_32_scopes_in_order_once_each() {
        let lengths: Vec<usize> = GROUPS.iter().map(|group| group.items.len()).collect();
        assert_eq!(lengths, vec![8, 12, 10, 2]);
        let titles: Vec<&str> = GROUPS.iter().map(|group| group.title).collect();
        assert_eq!(
            titles,
            vec![
                "Used now",
                "Coming features",
                "Corporation",
                "Actions in game client"
            ]
        );
        let note = GROUPS.iter().find_map(|group| group.note);
        assert_eq!(note, Some("Needs director-like roles in the corporation."));

        let scopes = all_scopes();
        assert_eq!(
            scopes,
            vec![
                "esi-assets.read_assets.v1",
                "esi-universe.read_structures.v1",
                "esi-markets.read_character_orders.v1",
                "esi-industry.read_character_jobs.v1",
                "esi-wallet.read_character_wallet.v1",
                "esi-skills.read_skills.v1",
                "esi-characters.read_blueprints.v1",
                "esi-characters.read_standings.v1",
                "esi-markets.structure_markets.v1",
                "esi-search.search_structures.v1",
                "esi-contracts.read_character_contracts.v1",
                "esi-industry.read_character_mining.v1",
                "esi-characters.read_loyalty.v1",
                "esi-planets.manage_planets.v1",
                "esi-location.read_location.v1",
                "esi-clones.read_implants.v1",
                "esi-clones.read_clones.v1",
                "esi-skills.read_skillqueue.v1",
                "esi-fittings.read_fittings.v1",
                "esi-characters.read_agents_research.v1",
                "esi-characters.read_corporation_roles.v1",
                "esi-assets.read_corporation_assets.v1",
                "esi-corporations.read_blueprints.v1",
                "esi-industry.read_corporation_jobs.v1",
                "esi-markets.read_corporation_orders.v1",
                "esi-contracts.read_corporation_contracts.v1",
                "esi-wallet.read_corporation_wallets.v1",
                "esi-corporations.read_divisions.v1",
                "esi-corporations.read_structures.v1",
                "esi-industry.read_corporation_mining.v1",
                "esi-ui.open_window.v1",
                "esi-ui.write_waypoint.v1",
            ]
        );
        let unique: std::collections::BTreeSet<&str> = scopes.iter().copied().collect();
        assert_eq!(unique.len(), 32);
    }

    #[test]
    fn a_new_dialog_ticks_the_live_groups_and_the_headers_toggle_their_rows() {
        let dialog = Dialog::new();
        assert_eq!(dialog.scopes(), default_scopes());
        assert_eq!(dialog.scopes().len(), 20);

        let mut harness = screen();
        harness.run_steps(2);
        harness.get_by_label("Corporation").click();
        harness.run_steps(2);
        let expected: Vec<&str> = all_scopes().into_iter().take(30).collect();
        assert_eq!(harness.state().dialog.scopes(), expected);

        // The app's own group cannot be cleared: neither its header nor its rows react.
        harness.get_by_label("Used now").click();
        harness.run_steps(2);
        assert_eq!(harness.state().dialog.scopes().len(), 30);
        harness
            .get_all_by_label("assets")
            .next()
            .expect("the first assets row")
            .click();
        harness.run_steps(2);
        assert_eq!(harness.state().dialog.scopes().len(), 30);
    }

    #[test]
    fn every_permission_says_what_it_is_and_what_it_does() {
        for group in &GROUPS {
            for item in group.items {
                assert!(!item.label.is_empty(), "{} has no label", item.scope);
                assert!(!item.line.is_empty(), "{} has no line", item.scope);
            }
        }
        let assets = GROUPS
            .iter()
            .flat_map(|group| group.items)
            .find(|item| item.label == "assets")
            .expect("the assets row");
        assert_eq!(assets.line, "Items.");
    }

    #[test]
    fn the_login_image_returns_the_default_scopes_in_group_order() {
        let mut harness = screen();
        harness.run_steps(2);
        harness.get_by_label("LOG IN with EVE Online").click();
        harness.run_steps(2);
        assert_eq!(
            harness.state().outcome.as_ref(),
            Some(&Outcome::Login(default_scopes()))
        );
    }
}
