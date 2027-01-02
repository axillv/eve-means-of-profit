//! The Characters card: the login characters, the account each one belongs to, how old each kind
//! of their data is, and the buttons that fetch, log in again and remove.

use egui::{Align, Color32, Context, Id, Label, Layout, Rect, RichText, Ui, pos2};
use mop_esi::character_data::{CharacterData, Fetched, Kind};
use mop_esi::characters::{Character, Login};
use mop_esi::permissions as scopes;
use mop_store::Density;
use mop_store::net_worth::Account;

use super::short_names;
use super::{Inner, Job, NameTarget, Step};
use crate::Shared;
use crate::build::prices::age_text;
use crate::images::{self, Picture};
use crate::kit;
use crate::kit::cards::table_card;
use crate::kit::fmt::MISSING;
use crate::kit::marks::{self, State};
use crate::session::eve::NO_CLIENT_ID;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row, row_height};
use crate::theme::{Style, space, text};

/// What the disabled buttons say while a login is on its way.
const LOGIN_RUNS: &str = "waiting for the EVE login";

/// One kind's column: the age text, its colour, and the hover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindView {
    pub text: String,
    /// The stale colour once the data is older than a day, the text colour otherwise.
    pub color: Color32,
    pub hover: String,
}

/// The column for data fetched at the time given (`None` when never) with the time EVE lets the
/// player refresh it again, or why that time is not known.
pub fn kind_view(held: Option<(i64, Result<i64, String>)>, now: i64, style: &Style) -> KindView {
    let Some((fetched_at, next_refresh)) = held else {
        return KindView {
            text: MISSING.to_owned(),
            color: style.text,
            hover: "Not read yet".to_owned(),
        };
    };
    // A floor at 0 is meant here: a fetch time after `now` (clock skew) shows as age zero, not a negative age.
    let age = now.saturating_sub(fetched_at);
    let text = age_text(age);
    let color = if age > crate::STALE_DATA_SECS {
        style.stale
    } else {
        style.text
    };
    let hover = match next_refresh {
        Err(error) => format!("Could not work out the next refresh: {error}"),
        Ok(next) if now < next => format!(
            "Next refresh allowed in {}",
            // Cannot saturate: the guard above makes now < next, and both are Unix seconds, so the gap is far below i64::MAX.
            age_text(next.saturating_sub(now))
        ),
        Ok(_) => "Can be refreshed now".to_owned(),
    };
    KindView { text, color, hover }
}

/// When EVE gives no expiry time, a refresh is allowed this long after the fetch. These match the
/// defaults in the esi crate (`Kind::default_age` in `character_data.rs`, private there).
fn default_age(kind: Kind) -> i64 {
    match kind {
        Kind::Assets => 3_600,
        Kind::Orders => 1_200,
        Kind::Jobs | Kind::Contracts => 300,
        Kind::Wallet => 120,
    }
}

/// The scope a kind's data needs.
fn kind_scope(kind: Kind) -> &'static str {
    match kind {
        Kind::Assets => scopes::ASSETS,
        Kind::Orders => scopes::MARKET_ORDERS,
        Kind::Jobs => scopes::JOBS,
        Kind::Wallet => scopes::WALLET,
        Kind::Contracts => scopes::CONTRACTS,
    }
}

/// The permission's label, as the Permissions window words it.
fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Assets => "Assets",
        Kind::Orders => "Market orders",
        Kind::Jobs => "Jobs",
        Kind::Wallet => "Wallet",
        Kind::Contracts => "Contracts",
    }
}

/// The column of a Kind the player's login may read, or the grey `–` that says its permission
/// is missing.
fn view_of<T>(
    held: Option<&Fetched<T>>,
    kind: Kind,
    permitted: bool,
    now: i64,
    style: &Style,
) -> KindView {
    if !permitted {
        return KindView {
            text: MISSING.to_owned(),
            color: style.mute,
            hover: format!(
                "Not permitted. Tick {} under Permissions, then log in again.",
                kind_label(kind)
            ),
        };
    }
    kind_view(
        held.map(|fetched| {
            let next = fetched
                .next_refresh(default_age(kind))
                .map_err(|error| error.to_string());
            (fetched.fetched_at, next)
        }),
        now,
        style,
    )
}

/// The four kind columns of one character's data, in column order.
fn kinds(
    character: &Character,
    data: Option<&CharacterData>,
    now: i64,
    style: &Style,
) -> [KindView; 4] {
    [
        view_of(
            data.and_then(|held| held.assets.as_ref()),
            Kind::Assets,
            character.permits(kind_scope(Kind::Assets)),
            now,
            style,
        ),
        view_of(
            data.and_then(|held| held.orders.as_ref()),
            Kind::Orders,
            character.permits(kind_scope(Kind::Orders)),
            now,
            style,
        ),
        view_of(
            data.and_then(|held| held.jobs.as_ref()),
            Kind::Jobs,
            character.permits(kind_scope(Kind::Jobs)),
            now,
            style,
        ),
        view_of(
            data.and_then(|held| held.wallet.as_ref()),
            Kind::Wallet,
            character.permits(kind_scope(Kind::Wallet)),
            now,
            style,
        ),
    ]
}

/// The login column's text.
pub fn login_text(expired: bool) -> &'static str {
    if expired { "Expired" } else { "OK" }
}

/// The login column: its text and colour.
pub fn login_view(expired: bool, style: &Style) -> (&'static str, Color32) {
    if expired {
        (login_text(expired), State::Expired.color(style))
    } else {
        (login_text(expired), style.text)
    }
}

/// What the player pressed.
#[derive(Debug, Clone, Copy)]
pub(super) enum Click {
    Login,
    Permissions,
    RefreshAll,
    Refresh(u64),
    Remove(u64),
    ConfirmRemove,
    Keep,
    Cancel,
}

/// A row of the table, worked out before the table draws it.
struct Line {
    id: u64,
    name: String,
    expired: bool,
    kinds: [KindView; 4],
}

/// The columns of the Characters card.
fn columns(room: f32) -> Vec<Column> {
    let column = |id: &'static str, label: &str, kind: ColumnKind, width: f32| Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    };
    // Below the roomy widths' sum the columns tighten, so the row buttons stay on a zoomed screen.
    let roomy = room >= ROOMY_WIDTH;
    let pick = |wide: f32, tight: f32| if roomy { wide } else { tight };
    vec![
        column(
            "character",
            "Character",
            ColumnKind::Text,
            pick(180.0, 140.0),
        ),
        column("short", "Short name", ColumnKind::Text, pick(120.0, 80.0)),
        column("login", "Login", ColumnKind::Text, pick(100.0, 70.0)),
        column(
            "account",
            "Account",
            ColumnKind::Text,
            pick(ACCOUNT_WIDTH, 80.0),
        ),
        column("assets", "Assets", ColumnKind::Number, pick(80.0, 54.0)),
        column("orders", "Orders", ColumnKind::Number, pick(80.0, 54.0)),
        column("jobs", "Jobs", ColumnKind::Number, pick(80.0, 54.0)),
        column("wallet", "Wallet", ColumnKind::Number, pick(80.0, 54.0)),
        // A right-aligned column: the buttons end at the row's right edge.
        column("actions", "", ColumnKind::Number, pick(170.0, 156.0)),
    ]
}

/// The cells of one row, in the order of `columns`.
fn cells(line: &Line, accounts: Option<&[Account]>, columns: &[Column]) -> Vec<Cell> {
    columns
        .iter()
        .map(|column| match column.id {
            "character" => Cell::text(line.name.as_str()),
            "login" => Cell::text(login_text(line.expired)),
            "account" => Cell::text(super::accounts::account_text(accounts, line.id)),
            "assets" | "orders" | "jobs" | "wallet" => {
                let position = KIND_COLUMNS.iter().position(|id| *id == column.id);
                position
                    .and_then(|at| line.kinds.get(at))
                    .map_or_else(|| Cell::text(""), |kind| Cell::text(kind.text.as_str()))
            }
            // The short name has its own widget and the actions their buttons; both copy nothing.
            _ => Cell::text(""),
        })
        .collect()
}

/// Why the buttons of a page are off, shown on hover: what runs, or that this build has no login.
struct Gates {
    busy: Option<String>,
    login: Option<String>,
}

/// Draws the page header, the lines under it, the Characters card and the account fields.
pub(super) fn show(
    ui: &mut Ui,
    cx: &mut Shared,
    inner: &mut Inner,
    ctx: &Context,
) -> Option<Click> {
    let style = cx.style;
    let job = inner.job.as_ref().map(Job::text);
    let waiting = inner.waiting.as_ref().map(|_| LOGIN_RUNS.to_owned());
    let busy = job.or(waiting.clone()).map(|what| format!("Busy: {what}"));
    let login_possible = super::login_possible(ctx);
    // A refresh does not keep the login button off; another login or a removal does.
    let removing = inner
        .job
        .as_ref()
        .filter(|job| matches!(job, Job::Remove(_)))
        .map(Job::text);
    let login = waiting
        .or(removing)
        .map(|what| format!("Busy: {what}"))
        .or_else(|| (!login_possible).then(|| NO_CLIENT_ID.to_owned()));
    let gates = Gates { busy, login };
    let mut click = header(ui, &style, &gates);

    if let Some(chosen) = lines_below(ui, inner, &style, login_possible) {
        click = Some(chosen);
    }

    let accounts = inner.accounts.clone();
    let now = (cx.clock)();
    let mut lines: Vec<Line> = cx
        .session
        .characters()
        .iter()
        .map(|character| Line {
            id: character.id,
            name: character.name.clone(),
            expired: character.login == Login::Expired,
            kinds: kinds(
                character,
                cx.session.character_data(character.id),
                now,
                &style,
            ),
        })
        .collect();
    lines.sort_by_key(|line| (line.name.to_lowercase(), line.name.clone()));

    if let Some(chosen) =
        characters_card(ui, cx, inner, &style, &lines, accounts.as_deref(), &gates)
    {
        click = Some(chosen);
    }
    if let Some(accounts) = accounts.as_deref() {
        super::accounts::show_account_menu(ui, cx, &style, &mut inner.accounts_ui, accounts);
    }
    click
}

/// The title row: the login image, Permissions and Update at the right end.
fn header(ui: &mut Ui, style: &Style, gates: &Gates) -> Option<Click> {
    let mut click = None;
    kit::frame::page_header(
        ui,
        style,
        kit::frame::Header {
            title: "Characters",
            age: None,
            age_stale: false,
            age_hover: None,
            action: None,
        },
        |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = space::L;
                let enabled = gates.busy.is_none();
                let response =
                    kit::add_enabled_button(ui, style, enabled, "Update", kit::ButtonKind::Act);
                let response = match gates.busy.as_deref() {
                    Some(reason) if !enabled => response.on_disabled_hover_text(reason),
                    _ => response,
                };
                if response.clicked() {
                    click = Some(Click::RefreshAll);
                }
                if kit::add_button(ui, style, "Permissions", kit::ButtonKind::Plain).clicked() {
                    click = Some(Click::Permissions);
                }
                let enabled = gates.login.is_none();
                let response = ui
                    .add_enabled_ui(enabled, |ui| kit::login::eve_login(ui, style))
                    .inner;
                let response = match gates.login.as_deref() {
                    Some(reason) if !enabled => response.on_disabled_hover_text(reason),
                    _ => response,
                };
                if response.clicked() {
                    click = Some(Click::Login);
                }
            });
        },
    );
    click
}

/// Where a login stands: at the browser, or waiting for the character being loaded.
fn login_line(held_up: Option<Step>, loading: Option<&str>) -> String {
    let after = loading.map_or_else(
        || "after the current load".to_owned(),
        |name| format!("after {name} has loaded"),
    );
    match held_up {
        None => "Waiting for the EVE login in the browser.".to_owned(),
        Some(Step::Browser) => format!("Your browser opens {after}."),
        Some(Step::Finish) => format!("The login finishes {after}."),
    }
}

/// The lines under the header that apply: the browser wait, no login in this build, and the
/// keychain warning.
fn lines_below(ui: &mut Ui, inner: &Inner, style: &Style, login_possible: bool) -> Option<Click> {
    let mut click = None;
    let mut any = false;
    if let Some(waiting) = &inner.waiting {
        let loading = match &inner.job {
            Some(Job::Refresh { left, .. }) => left.front().map(String::as_str),
            Some(Job::Remove(_)) | None => None,
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            ui.label(login_line(waiting.held_up, loading));
            if kit::add_small_button(ui, style, "Cancel", kit::ButtonKind::Plain).clicked() {
                click = Some(Click::Cancel);
            }
        });
        any = true;
    }
    if !login_possible {
        if any {
            ui.add_space(space::S);
        }
        ui.label(NO_CLIENT_ID);
        any = true;
    }
    if let Some(text) = inner.keychain.as_deref() {
        if any {
            ui.add_space(space::S);
        }
        ui.label(RichText::new(text).color(style.mute));
        any = true;
    }
    if any {
        ui.add_space(space::M);
    }
    click
}

/// The Characters card: its title, the Remove question and the table or the empty message.
fn characters_card(
    ui: &mut Ui,
    cx: &mut Shared,
    inner: &mut Inner,
    style: &Style,
    lines: &[Line],
    accounts: Option<&[Account]>,
    gates: &Gates,
) -> Option<Click> {
    let mut click = None;
    let confirm_name = inner.confirm.as_ref().map(|(_, name)| name.clone());
    ui.push_id("characters card", |ui| {
        table_card(
            ui,
            style,
            |ui| {
                ui.label(
                    RichText::new("Characters")
                        .font(text::TITLE.font())
                        .color(style.text),
                );
            },
            |_ui| {},
            |ui| {
                if let Some(name) = confirm_name.as_deref()
                    && let Some(chosen) = confirm(ui, style, name, gates.busy.as_deref())
                {
                    click = Some(chosen);
                }
                if lines.is_empty() {
                    kit::notes::empty(ui, style, "No characters yet.", None);
                } else if let Some(chosen) = table(ui, cx, inner, style, lines, accounts, gates) {
                    click = Some(chosen);
                }
            },
        );
    });
    click
}

/// Draws the Characters table in the card body.
fn table(
    ui: &mut Ui,
    cx: &mut Shared,
    inner: &mut Inner,
    style: &Style,
    lines: &[Line],
    accounts: Option<&[Account]>,
    gates: &Gates,
) -> Option<Click> {
    let columns = columns(ui.available_width());
    let rows: Vec<Row> = lines
        .iter()
        .map(|line| Row {
            key: line.id,
            depth: 0,
            cells: cells(line, accounts, &columns),
        })
        .collect();
    let portrait = portrait_size(cx.density);
    let density = cx.density;
    let table_left = ui.cursor().min.x;
    let table_width = ui.available_width();
    let mut click = None;
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let Some(line) = lines.iter().find(|line| line.id == key) else {
            return false;
        };
        match column {
            "character" => {
                images::show(ui, Picture::Character(key), portrait);
                ui.add_space(space::XS);
                ui.add(Label::new(line.name.as_str()).selectable(false).truncate());
                true
            }
            "short" => {
                short_cell(ui, cx, &mut inner.name_edit, key, &line.name);
                true
            }
            "login" => {
                if line.expired {
                    marks::state(ui, style, State::Expired, false)
                        .on_hover_text("Log in again with the button above.");
                } else {
                    ui.add(
                        Label::new(
                            RichText::new(login_text(false))
                                .font(text::BODY.font())
                                .color(style.text),
                        )
                        .selectable(false),
                    );
                }
                true
            }
            "account" => {
                super::accounts::account_cell(ui, style, accounts, &mut inner.accounts_ui, key);
                true
            }
            "assets" | "orders" | "jobs" | "wallet" => {
                let position = KIND_COLUMNS.iter().position(|id| *id == column);
                let Some(kind) = position.and_then(|at| line.kinds.get(at)) else {
                    return false;
                };
                let text = RichText::new(kind.text.as_str()).color(kind.color);
                ui.add(Label::new(text).selectable(false))
                    .on_hover_text(kind.hover.as_str());
                true
            }
            "actions" => {
                actions_cell(ui, style, gates, table_left, table_width, key, &mut click);
                true
            }
            _ => false,
        }
    };
    Table::new(Id::new("Characters"), &columns)
        .in_card()
        .fit_rows(lines.len())
        .show_with(ui, style, density, &rows, None, &mut draw);
    click
}

/// The Short name cell: plain text that turns into a field on a click, like an account name.
fn short_cell(
    ui: &mut Ui,
    cx: &mut Shared,
    edit: &mut Option<super::NameEdit>,
    key: u64,
    full: &str,
) {
    let shown = short_names::current(ui.ctx(), cx, key, full);
    super::name_cell(ui, cx, edit, NameTarget::Character(key), &shown);
}

/// Draws the row's action buttons, only while the pointer is on the row.
fn actions_cell(
    ui: &mut Ui,
    style: &Style,
    gates: &Gates,
    table_left: f32,
    table_width: f32,
    key: u64,
    click: &mut Option<Click>,
) {
    let cell = ui.max_rect();
    let row = Rect::from_min_max(
        pos2(table_left, cell.top()),
        pos2(table_left + table_width, cell.bottom()),
    );
    if !ui.rect_contains_pointer(row) {
        return;
    }
    ui.spacing_mut().item_spacing.x = space::S;
    if gated_small(ui, style, "Remove", gates.busy.as_deref()) {
        *click = Some(Click::Remove(key));
    }
    if gated_small(ui, style, "Update", gates.busy.as_deref()) {
        *click = Some(Click::Refresh(key));
    }
}

/// A small plain button that can be off, with its reason on hover.
fn gated_small(ui: &mut Ui, style: &Style, label: &str, reason: Option<&str>) -> bool {
    let enabled = reason.is_none();
    let response = ui
        .scope(|ui| {
            if !enabled {
                ui.disable();
            }
            kit::add_small_button(ui, style, label, kit::ButtonKind::Plain)
        })
        .inner;
    let response = match reason {
        Some(text) if !enabled => response.on_disabled_hover_text(text),
        _ => response,
    };
    response.clicked()
}

/// The line that asks before a character is removed, at the top of the card's body.
fn confirm(ui: &mut Ui, style: &Style, name: &str, busy: Option<&str>) -> Option<Click> {
    let mut click = None;
    ui.add_space(space::S);
    ui.horizontal(|ui| {
        ui.add_space(space::L);
        ui.spacing_mut().item_spacing.x = space::S;
        ui.label(format!(
            "Remove {name}? Its saved data is deleted. Net worth history is kept."
        ));
        let remove =
            kit::add_enabled_button(ui, style, busy.is_none(), "Remove", kit::ButtonKind::Plain);
        let remove = match busy {
            Some(reason) => remove.on_disabled_hover_text(reason),
            None => remove,
        };
        if remove.clicked() {
            click = Some(Click::ConfirmRemove);
        }
        if kit::add_button(ui, style, "Keep", kit::ButtonKind::Plain).clicked() {
            click = Some(Click::Keep);
        }
    });
    ui.add_space(space::S);
    click
}

/// The side of a character portrait, in points: the row height less the gap around it, never so
/// small that the blank square is hard to see.
pub fn portrait_size(density: Density) -> f32 {
    (row_height(density) - 4.0).max(8.0)
}

const KIND_COLUMNS: [&str; 4] = ["assets", "orders", "jobs", "wallet"];

/// The room the columns need at their full widths.
const ROOMY_WIDTH: f32 = 1020.0;

/// The width of the Account column of the Characters table.
const ACCOUNT_WIDTH: f32 = 130.0;

#[cfg(test)]
mod tests {
    use mop_store::StoreError;

    use super::super::accounts::{add_error, pick_error};

    #[test]
    fn the_text_of_an_account_error_says_what_happened() {
        assert_eq!(
            pick_error(&StoreError::TooLarge),
            "This account already has 3 characters."
        );
        assert_eq!(
            pick_error(&StoreError::NotFound),
            "Could not save the account: not found"
        );
        assert_eq!(
            add_error(&StoreError::EmptyName),
            "Type a name for the account."
        );
        assert_eq!(
            add_error(&StoreError::NameTaken("Main acct".to_owned())),
            "An account called \"Main acct\" already exists."
        );
    }
}
