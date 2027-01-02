//! The Characters page: the login characters, their accounts and jEve's data. Everything is
//! fetched once after the saved session loads; after that, the header's `Update`, a finished
//! login and one character's `Update` are the only things that fetch.
//!
//! The page keeps its state in one object, held in the egui context under one id. Jobs on the worker send [`Msg`]s over a channel the page owns; [`show`] takes them
//! in at the start of the frame.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

pub mod accounts;
mod jeve;
pub mod list;
mod permissions;
mod refresh;
pub mod short_names;

use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use egui::{Context, Id, Key, Label, RichText, Sense, TextEdit, Ui};
use mop_esi::auth::CLIENT_ID;
use mop_esi::character_data::CharacterData;
use mop_esi::characters::{Character, Login};
use mop_esi::error::EsiError;
use mop_esi::places::StructureNames;
use mop_jeve::JeveData;
use mop_store::net_worth::Account;

use crate::Shared;
use crate::build::prices::age_text;
use crate::session::eve::unsaved_text;
use crate::session::{EveAccess, lock_eve, lock_said, try_lock_eve, while_player_waits};
use crate::status::{Notice, logfile};
use crate::theme::space;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharactersPanel {
    Characters,
    JeveData,
}

impl CharactersPanel {
    pub fn title(self) -> &'static str {
        match self {
            Self::Characters => "Characters",
            Self::JeveData => "jEve data",
        }
    }
}

/// Opens an address in the browser.
pub type Opener = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
struct OpenerSlot(Opener);

#[derive(Clone, Copy)]
struct ClientIdSlot(bool);

/// Test hook: replaces the browser opener for the app that owns `ctx`.
pub fn set_opener(ctx: &Context, opener: Opener) {
    ctx.data_mut(|data| data.insert_temp(Id::new("characters-opener"), OpenerSlot(opener)));
}

/// Test hook: tells the page whether this build has an EVE client id, for the app that owns `ctx`.
pub fn set_client_id_present(ctx: &Context, present: bool) {
    ctx.data_mut(|data| data.insert_temp(Id::new("characters-client-id"), ClientIdSlot(present)));
}

#[derive(Clone)]
struct AccountReadHookSlot(Arc<dyn Fn() + Send + Sync>);

/// Test hook: calls `hook` every time the page reads the accounts from the store.
pub fn set_account_read_hook(ctx: &Context, hook: Arc<dyn Fn() + Send + Sync>) {
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::new("characters-account-read-hook"),
            AccountReadHookSlot(hook),
        );
    });
}

fn account_read_hook(ctx: &Context) -> Option<Arc<dyn Fn() + Send + Sync>> {
    ctx.data(|data| {
        data.get_temp::<AccountReadHookSlot>(Id::new("characters-account-read-hook"))
            .map(|slot| slot.0)
    })
}

fn opener(ctx: &Context) -> Opener {
    ctx.data(|data| data.get_temp::<OpenerSlot>(Id::new("characters-opener")))
        .map_or_else(|| -> Opener { Arc::new(open_in_browser) }, |slot| slot.0)
}

fn login_possible(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<ClientIdSlot>(Id::new("characters-client-id")))
        .map_or(!CLIENT_ID.is_empty(), |slot| slot.0)
}

/// The platform's opener for an address.
fn open_in_browser(url: &str) -> Result<(), String> {
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(target_os = "windows") {
        let mut command = Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else {
        Command::new("xdg-open")
    };
    let status = command
        .arg(url)
        .status()
        .map_err(|error| error.to_string())?;
    check_exit(status)
}

/// `Ok` when the opener finished well.
fn check_exit(status: ExitStatus) -> Result<(), String> {
    if status.success() {
        Ok(())
    } else {
        Err(format!("the opener stopped with {status}"))
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::{PriceState, check_exit, refresh_answer};

    #[test]
    fn an_opener_that_exits_with_an_error_is_reported() {
        #[cfg(windows)]
        let (failed, fine) = (
            Command::new("cmd")
                .args(["/C", "exit 3"])
                .status()
                .expect("cmd runs"),
            Command::new("cmd")
                .args(["/C", "exit 0"])
                .status()
                .expect("cmd runs"),
        );
        #[cfg(not(windows))]
        let (failed, fine) = (
            Command::new("sh")
                .args(["-c", "exit 3"])
                .status()
                .expect("sh runs"),
            Command::new("sh")
                .args(["-c", "exit 0"])
                .status()
                .expect("sh runs"),
        );
        let error = check_exit(failed).expect_err("a non-zero exit is an error");
        assert!(error.starts_with("the opener stopped with"), "{error}");
        assert_eq!(check_exit(fine), Ok(()));
    }

    #[test]
    fn a_refresh_answer_says_what_the_characters_and_the_prices_will_do() {
        assert_eq!(
            refresh_answer(0, PriceState::Fresh(720), 0),
            "No character is logged in. Prices can be asked for again in 12m."
        );
        assert_eq!(
            refresh_answer(2, PriceState::Asking, 0),
            "Refreshing the characters. Asking for the prices."
        );
        assert_eq!(
            refresh_answer(0, PriceState::Stopped, 0),
            "No character is logged in. Prices cannot refresh until the app restarts."
        );
        assert_eq!(
            refresh_answer(1, PriceState::Running, 0),
            "Refreshing the characters. Prices are already being refreshed."
        );
    }
}

/// What a job on the worker tells the page.
enum Msg {
    Keychain(Option<String>),
    Notice(Notice),
    /// The login ended without a character; the notice says why, when it needs saying.
    LoginEnded(Notice),
    /// The login waits for a load to end at this step, or no longer does.
    LoginHeldUp(Option<Step>),
    LoggedIn(Character),
    Refreshed(Box<refresh::Outcome>),
    RefreshDone(Box<refresh::Done>),
    /// The skills read again for a press made while a refresh ran.
    SkillsRead {
        saved: bool,
        notices: Vec<Notice>,
    },
    Removed {
        id: u64,
        name: String,
        result: Result<(), EsiError>,
    },
    JeveListed(jeve::Listing),
    JeveRead(Result<Option<JeveData>, String>),
    JeveImported {
        imported: Option<jeve::ImportedFile>,
        notice: Notice,
    },
}

/// What runs on the worker, one at a time. A login waits beside it, on a thread of its own.
enum Job {
    Refresh {
        /// Such as `refreshing Main`.
        what: String,
        /// The names not read yet, the one being read first.
        left: VecDeque<String>,
    },
    Remove(String),
}

impl Job {
    fn text(&self) -> String {
        match self {
            Self::Refresh { what, .. } => what.clone(),
            Self::Remove(name) => format!("removing {name}"),
        }
    }
}

/// The part of a login that needs the logins to itself for a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Before the browser opens.
    Browser,
    /// After the browser's answer.
    Finish,
}

/// A login on its way.
struct LoginWait {
    /// Set to stop it.
    cancel: Arc<AtomicBool>,
    /// The step that waits for a load to end.
    held_up: Option<Step>,
}

struct Inner {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    job: Option<Job>,
    /// Whether the player asked for the running refresh, so that it answers in full.
    pressed: bool,
    /// The characters a press during the running refresh asks about: their skills are read again
    /// after it.
    skills_again: Arc<Mutex<Vec<(u64, String)>>>,
    /// Set from the click on the login button until the login ends.
    waiting: Option<LoginWait>,
    /// Set while a login wants the logins: a refresh lets it in before its next character.
    login_wants: Arc<AtomicBool>,
    /// The characters that logged in while a job ran, to refresh after it, in that order.
    refresh_next: VecDeque<u64>,
    /// The character whose Remove… asks for a confirmation.
    confirm: Option<(u64, String)>,
    /// The Add character dialog, while it is open.
    permissions: Option<permissions::Dialog>,
    keychain: Option<String>,
    keychain_asked: bool,
    jeve: jeve::State,
    /// The inline name field being edited, for a short name or an account name.
    name_edit: Option<NameEdit>,
    /// The Accounts card's open menus and popovers.
    accounts_ui: accounts::State,
    /// The store revision the accounts and PLEX counts were read at.
    reads_revision: Option<u64>,
    /// Whether the last read of the accounts failed.
    accounts_failed: bool,
    /// The accounts read from the store.
    accounts: Option<Vec<Account>>,
    /// Each account's PLEX counts, as read with the accounts.
    plex: BTreeMap<i64, Result<Vec<(i64, u64)>, String>>,
}

#[derive(Clone)]
struct Handle(Arc<Mutex<Inner>>);

fn handle(ctx: &Context) -> Handle {
    let id = Id::new("characters-page");
    if let Some(held) = ctx.data(|data| data.get_temp::<Handle>(id)) {
        return held;
    }
    let (tx, rx) = mpsc::channel();
    let made = Handle(Arc::new(Mutex::new(Inner {
        tx,
        rx,
        job: None,
        pressed: false,
        skills_again: Arc::default(),
        waiting: None,
        login_wants: Arc::default(),
        refresh_next: VecDeque::new(),
        confirm: None,
        permissions: None,
        keychain: None,
        keychain_asked: false,
        jeve: jeve::State::default(),
        name_edit: None,
        accounts_ui: accounts::State::default(),
        reads_revision: None,
        accounts_failed: false,
        accounts: None,
        plex: BTreeMap::new(),
    })));
    ctx.data_mut(|data| data.insert_temp(id, made.clone()));
    made
}

impl Inner {
    /// Whether anything runs that keeps Update and Remove off.
    fn running(&self) -> bool {
        self.job.is_some() || self.waiting.is_some()
    }
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends a message to the page and asks for a repaint.
fn send(tx: &Sender<Msg>, ctx: &Context, msg: Msg) {
    // The receiver is gone only when the app is closing, and then nobody needs the message.
    drop(tx.send(msg));
    ctx.request_repaint();
}

/// Takes in what the jobs have sent. Runs every frame, whatever page is shown, so a refresh that
/// ends while another page is open still lands.
pub fn tick(cx: &mut Shared, ctx: &Context) {
    let held = handle(ctx);
    let mut inner = lock(&held.0);
    drain(&mut inner, cx, ctx);
    settle_undrawn_name_edit(ctx, cx, &mut inner.name_edit);
    // Any page can renew a login. A job that is using it now asks for a repaint when it ends.
    let unsaved =
        try_lock_eve(&cx.session.eve()).map_or_else(Vec::new, |mut login| login.take_unsaved());
    for login in &unsaved {
        cx.notices.push(Notice::error(unsaved_text(login)));
    }
}

/// Which name an inline edit changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameTarget {
    Character(u64),
    Account(i64),
}

/// The inline name field being edited, shared by short names and account names.
#[derive(Debug)]
struct NameEdit {
    target: NameTarget,
    /// The name the field opened with: leaving it unchanged saves nothing.
    opened_with: String,
    text: String,
    /// The field asks for the keyboard focus on its next draw.
    focus_pending: bool,
    /// After a refused save the field waits for a new Enter or a new loss of focus.
    waiting: bool,
    /// The frame of the last save attempt, so one attempt gives one notice.
    attempted_frame: Option<u64>,
    /// The frame in which the field was last drawn.
    drawn_frame: Option<u64>,
}

impl NameEdit {
    fn new(target: NameTarget, text: String, frame: u64) -> Self {
        Self {
            target,
            opened_with: text.clone(),
            text,
            focus_pending: true,
            waiting: false,
            attempted_frame: None,
            drawn_frame: Some(frame),
        }
    }
}

/// Draws one inline-editable name cell: its plain label, or the field while that name is being
/// edited. Clicking another name saves the open one first; a refused save keeps the first field
/// open and does not open the second.
fn name_cell(
    ui: &mut Ui,
    cx: &mut Shared,
    edit: &mut Option<NameEdit>,
    target: NameTarget,
    shown: &str,
) {
    if edit.as_ref().is_some_and(|open| open.target == target) {
        let ctx = ui.ctx().clone();
        let frame = ctx.cumulative_frame_nr();
        let mut cancel = false;
        let mut commit = false;
        if let Some(open) = edit.as_mut() {
            open.drawn_frame = Some(frame);
            let response =
                ui.add(TextEdit::singleline(&mut open.text).desired_width(ui.available_width()));
            let requested = open.focus_pending;
            if requested {
                response.request_focus();
                open.focus_pending = false;
            }
            let escape = ui.input(|input| input.key_pressed(Key::Escape));
            let enter = ui.input(|input| input.key_pressed(Key::Enter));
            let lost = response.lost_focus();
            if open.waiting && !requested && response.has_focus() && !lost {
                open.waiting = false;
            }
            if escape {
                response.surrender_focus();
                cancel = true;
            } else if enter || (lost && !open.waiting) {
                commit = true;
            }
        }
        if cancel {
            *edit = None;
        } else if commit {
            try_save_name(&ctx, cx, edit);
        }
        return;
    }
    let response = ui.add(
        Label::new(shown)
            .selectable(false)
            .truncate()
            .sense(Sense::click()),
    );
    if response.clicked() {
        if edit.is_some() {
            let ctx = ui.ctx().clone();
            if !try_save_name(&ctx, cx, edit) {
                return;
            }
        }
        let frame = ui.ctx().cumulative_frame_nr();
        *edit = Some(NameEdit::new(target, shown.to_owned(), frame));
    }
}

/// Saves the open name edit once for the current frame's attempt. Returns whether the edit was
/// saved and closed; a refusal keeps it open, waiting for focus and the next attempt.
fn try_save_name(ctx: &Context, cx: &mut Shared, edit: &mut Option<NameEdit>) -> bool {
    let Some(open) = edit.as_mut() else {
        return true;
    };
    let frame = ctx.cumulative_frame_nr();
    if open.attempted_frame == Some(frame) {
        return false;
    }
    open.attempted_frame = Some(frame);
    if open.text == open.opened_with {
        *edit = None;
        return true;
    }
    let target = open.target;
    let text = open.text.clone();
    let saved = match target {
        NameTarget::Character(id) => short_names::set(ctx, cx, id, &text),
        NameTarget::Account(id) => match cx.store.rename_account(id, &text) {
            Ok(()) => true,
            Err(error) => {
                cx.notices
                    .push(Notice::error(accounts::rename_error(&error)));
                false
            }
        },
    };
    if saved {
        *edit = None;
        true
    } else {
        if let Some(open) = edit.as_mut() {
            open.waiting = true;
            open.focus_pending = true;
        }
        false
    }
}

/// Saves an edit whose row was not drawn in this frame.
fn settle_missing_name_edit(ctx: &Context, cx: &mut Shared, edit: &mut Option<NameEdit>) {
    let frame = ctx.cumulative_frame_nr();
    let missing = edit
        .as_ref()
        .is_some_and(|open| open.drawn_frame != Some(frame) && !open.waiting);
    if missing {
        try_save_name(ctx, cx, edit);
    }
}

/// Saves an edit whose row has not been drawn for a whole frame, as when the page is away.
fn settle_undrawn_name_edit(ctx: &Context, cx: &mut Shared, edit: &mut Option<NameEdit>) {
    let frame = ctx.cumulative_frame_nr();
    let missing = edit.as_ref().is_some_and(|open| {
        open.drawn_frame
            .is_some_and(|drawn| drawn.saturating_add(1) < frame)
            && !open.waiting
    });
    if missing {
        try_save_name(ctx, cx, edit);
    }
}

/// What the prices part of a player's refresh will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PriceState {
    Stopped,
    Running,
    Fresh(i64),
    Asking,
}

/// One sentence saying what a player's refresh does about the characters and the prices.
fn refresh_answer(characters: usize, prices: PriceState, now: i64) -> String {
    let who = if characters == 0 {
        "No character is logged in."
    } else {
        "Refreshing the characters."
    };
    let prices = match prices {
        PriceState::Stopped => "Prices cannot refresh until the app restarts.".to_owned(),
        PriceState::Running => "Prices are already being refreshed.".to_owned(),
        PriceState::Fresh(at) => at.checked_sub(now).map_or_else(
            || "Prices can be asked for again later.".to_owned(),
            |age| format!("Prices can be asked for again in {}.", age_text(age)),
        ),
        PriceState::Asking => "Asking for the prices.".to_owned(),
    };
    format!("{who} {prices}")
}

/// Refreshes every login character and asks for The Forge prices. `explicit` is set when the player
/// pressed `Refresh all`, so a price answer that is too soon is shown only then. A character job
/// already running is left alone; `Prices::refresh` refuses a second price request itself.
pub fn refresh_all(cx: &mut Shared, ctx: &Context, explicit: bool) {
    if explicit {
        // The player started this refresh, so the tables sort at once with the new values.
        crate::table::resort_all(ctx);
    }
    let held = handle(ctx);
    let mut inner = lock(&held.0);
    // A login waiting at the browser holds up no refresh: the two take turns at the logins.
    if inner.job.is_none() {
        let ids: Vec<u64> = cx
            .session
            .characters()
            .iter()
            .map(|character| character.id)
            .collect();
        start_refresh(&mut inner, cx, ctx, &ids, explicit, explicit);
    } else if explicit {
        // A press while an automatic refresh runs is answered by that one, and the skills reads
        // that failed are tried again after it.
        inner.pressed = true;
        let asked = cx
            .session
            .characters()
            .iter()
            .filter(|character| character.login != Login::Expired)
            .map(|character| (character.id, character.name.clone()))
            .collect();
        *inner
            .skills_again
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = asked;
    }
    if explicit {
        jeve::read_again(&mut inner, cx, ctx);
    }
    let now = (cx.clock)();
    if explicit {
        let prices = if cx.market.stopped() {
            PriceState::Stopped
        } else if cx.market.running() {
            PriceState::Running
        } else if let Some(at) = cx.market.held().next_refresh_at
            && at > now
        {
            PriceState::Fresh(at)
        } else {
            PriceState::Asking
        };
        let answer = refresh_answer(cx.session.characters().len(), prices, now);
        cx.notices.push(Notice::info(answer));
    }
    cx.market.refresh(&cx.worker, now, explicit);
}

/// Opens the Permissions window, reading the saved ticks once. A failed read becomes an error
/// notice and leaves the window closed.
pub fn open_permissions(cx: &mut Shared, ctx: &Context) {
    let held = handle(ctx);
    let mut inner = lock(&held.0);
    match crate::permissions::load(&cx.store) {
        Ok(ticked) => inner.permissions = Some(permissions::Dialog::new(ticked)),
        Err(_) => cx
            .notices
            .push(Notice::error("Permissions failed to load.")),
    }
}

/// What the Wallet page's jEve import button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JeveWallet {
    /// jEve's file is not found yet, or it was imported already.
    None,
    /// jEve's file is found and was not imported yet.
    Ready,
    /// The import is running on the worker.
    Importing,
}

/// Whether a character job is running. A login waiting at the browser is none.
pub fn refreshing(ctx: &Context) -> bool {
    let held = handle(ctx);
    let inner = lock(&held.0);
    inner.job.is_some()
}

/// The state of jEve's wallet history for the Wallet page; starts the folder listing once by itself.
pub fn jeve_wallet(cx: &mut Shared, ctx: &Context) -> JeveWallet {
    let held = handle(ctx);
    let mut inner = lock(&held.0);
    jeve::wallet_state(&mut inner, cx, ctx)
}

/// Imports the wallet history of the listed jEve file.
pub fn import_jeve_wallet(cx: &mut Shared, ctx: &Context) {
    let held = handle(ctx);
    let mut inner = lock(&held.0);
    jeve::import_wallet_now(&mut inner, cx, ctx);
}

/// How many jEve wallet imports finished this run.
pub fn wallet_imports(ctx: &Context) -> u64 {
    let held = handle(ctx);
    let inner = lock(&held.0);
    inner.jeve.wallet_imports
}

/// Draws the Characters page: header, the characters card, the accounts card and jEve's data.
pub fn show(ui: &mut Ui, cx: &mut Shared) {
    if !cx.session.loaded() {
        let style = cx.style;
        crate::kit::frame::page(ui, |ui| {
            ui.label(RichText::new("Loading character data…").color(style.mute));
        });
        return;
    }
    let ctx = ui.ctx().clone();
    let held = handle(&ctx);
    let mut inner = lock(&held.0);
    drain(&mut inner, cx, &ctx);
    ask_keychain(&mut inner, cx, &ctx);
    refresh_reads(&mut inner, cx, &ctx);
    let mut click = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            crate::kit::frame::page(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                click = list::show(ui, cx, &mut inner, &ctx);
                ui.add_space(space::M);
                accounts::show(ui, cx, &mut inner);
                ui.add_space(space::M);
                jeve::show(ui, cx, &mut inner, &ctx);
            });
        });
    settle_missing_name_edit(&ctx, cx, &mut inner.name_edit);
    if let Some(click) = click {
        act(&mut inner, cx, &ctx, click);
    }
    if let Some(dialog) = inner.permissions.as_mut() {
        let outcome = permissions::show(&ctx, &cx.style, dialog);
        match outcome {
            permissions::Outcome::None => {}
            permissions::Outcome::Close => inner.permissions = None,
            permissions::Outcome::Save(ticked) => {
                match crate::permissions::save(&mut cx.store, &ticked) {
                    Ok(()) => {
                        inner.permissions = None;
                        cx.notices.push(Notice::info(
                            "Permissions saved. They count from the next login.",
                        ));
                    }
                    Err(_) => {
                        cx.notices
                            .push(Notice::error("Permissions failed to save."));
                    }
                }
            }
        }
    }
}

/// Reads the accounts and PLEX counts from the store when it changed since the last read.
fn refresh_reads(inner: &mut Inner, cx: &mut Shared, ctx: &Context) {
    let revision = cx.store.revision();
    if inner.reads_revision == Some(revision) {
        return;
    }
    if let Some(hook) = account_read_hook(ctx) {
        hook();
    }
    match cx.store.accounts() {
        Ok(accounts) => {
            let mut plex = BTreeMap::new();
            for account in &accounts {
                let counts = cx
                    .store
                    .plex_counts(account.id)
                    .map_err(|error| error.to_string());
                plex.insert(account.id, counts);
            }
            inner.accounts = Some(accounts);
            inner.accounts_failed = false;
            inner.plex = plex;
        }
        Err(_) => {
            inner.accounts = None;
            inner.accounts_failed = true;
            inner.plex.clear();
        }
    }
    inner.reads_revision = Some(cx.store.revision());
}

/// Asks the worker for the keychain warning, once per session.
fn ask_keychain(inner: &mut Inner, cx: &mut Shared, ctx: &Context) {
    if inner.keychain_asked {
        return;
    }
    inner.keychain_asked = true;
    let eve = cx.session.eve();
    let tx = inner.tx.clone();
    let ctx = ctx.clone();
    queue(inner, cx, move || {
        let warning = lock_eve(&eve).keychain_warning();
        send(&tx, &ctx, Msg::Keychain(warning));
    });
}

/// Queues a job. When the worker has stopped, the player is told and the job is dropped.
fn queue(inner: &mut Inner, cx: &mut Shared, job: impl FnOnce() + Send + 'static) {
    if !cx.worker.run(Box::new(job)) {
        inner.job = None;
        inner.refresh_next.clear();
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn act(inner: &mut Inner, cx: &mut Shared, ctx: &Context, click: list::Click) {
    match click {
        list::Click::Login => match crate::permissions::load(&cx.store) {
            Ok(ticked) => start_login(inner, cx, ctx, crate::permissions::in_order(&ticked)),
            Err(_) => cx
                .notices
                .push(Notice::error("Permissions failed to load.")),
        },
        list::Click::Permissions => match crate::permissions::load(&cx.store) {
            Ok(ticked) => inner.permissions = Some(permissions::Dialog::new(ticked)),
            Err(_) => cx
                .notices
                .push(Notice::error("Permissions failed to load.")),
        },
        list::Click::RefreshAll => {
            // The player started this refresh, so the tables sort at once with the new values.
            crate::table::resort_all(ctx);
            let ids: Vec<u64> = cx
                .session
                .characters()
                .iter()
                .map(|character| character.id)
                .collect();
            start_refresh(inner, cx, ctx, &ids, true, true);
        }
        list::Click::Refresh(id) => {
            crate::table::resort_all(ctx);
            start_refresh(inner, cx, ctx, &[id], true, true);
        }
        list::Click::Remove(id) => {
            let name = name_of(cx, id);
            inner.confirm = Some((id, name));
        }
        list::Click::Keep => inner.confirm = None,
        list::Click::ConfirmRemove => start_remove(inner, cx, ctx),
        list::Click::Cancel => {
            if let Some(waiting) = &inner.waiting {
                waiting.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

fn name_of(cx: &Shared, id: u64) -> String {
    cx.session
        .characters()
        .iter()
        .find(|character| character.id == id)
        .map_or_else(|| id.to_string(), |character| character.name.clone())
}

fn start_login(inner: &mut Inner, cx: &mut Shared, ctx: &Context, scopes: Vec<&'static str>) {
    let cancel = Arc::new(AtomicBool::new(false));
    inner.waiting = Some(LoginWait {
        cancel: Arc::clone(&cancel),
        held_up: None,
    });
    let wanted = Arc::clone(&inner.login_wants);
    let eve = cx.session.eve();
    let tx = inner.tx.clone();
    let ctx = ctx.clone();
    let open = opener(&ctx);
    // The wait for the browser can take minutes. It has a thread of its own and holds no lock on
    // the login: the lock is taken only for the short calls before and after it.
    let spawned = std::thread::Builder::new()
        .name("eve-login".to_owned())
        .spawn(move || {
            let attempt = catch_unwind(AssertUnwindSafe(|| {
                run_login(&eve, &wanted, &open, &cancel, &scopes, &|msg| {
                    send(&tx, &ctx, msg);
                })
            }));
            let ended = attempt.unwrap_or_else(|_| {
                Msg::LoginEnded(Notice::error(
                    "Could not log in: the login stopped unexpectedly.",
                ))
            });
            send(&tx, &ctx, ended);
        });
    if let Err(error) = spawned {
        inner.waiting = None;
        cx.notices
            .push(Notice::error(format!("Could not start the login: {error}")));
    }
}

/// How often a waiting login looks whether it can go on.
const LOCK_POLL: Duration = Duration::from_millis(5);
/// A wait shorter than this is not said: the page takes the logins for a moment every frame.
const LOCK_QUIET: Duration = Duration::from_millis(50);

/// Makes one short call of a login. A running refresh lets it in after the character it is
/// reading. `None`, with nothing called, when the player has cancelled by the time it can go on.
fn call_for_login<T>(
    eve: &Mutex<Box<dyn EveAccess>>,
    wanted: &AtomicBool,
    cancel: &AtomicBool,
    step: Step,
    send: &dyn Fn(Msg),
    call: impl FnOnce(&mut dyn EveAccess) -> T,
) -> Option<T> {
    wanted.store(true, Ordering::SeqCst);
    let since = Instant::now();
    let mut said = false;
    // Looking again and again, not blocking, so that Cancel works during the wait.
    let mut login = loop {
        if let Some(login) = try_lock_eve(eve) {
            break login;
        }
        if cancel.load(Ordering::Relaxed) {
            wanted.store(false, Ordering::SeqCst);
            return None;
        }
        if !said && since.elapsed() >= LOCK_QUIET {
            said = true;
            send(Msg::LoginHeldUp(Some(step)));
        }
        std::thread::sleep(LOCK_POLL);
    };
    wanted.store(false, Ordering::SeqCst);
    // The cancel may have come in the same moment as the logins came free.
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if said {
        send(Msg::LoginHeldUp(None));
    }
    Some(call(&mut **login))
}

fn cancelled() -> Msg {
    Msg::LoginEnded(Notice::info("Login cancelled."))
}

/// Begins the login, opens the browser, waits for the answer and completes the login. Returns
/// what the page is told at the end; the notice about a browser that would not open is sent on
/// the way. The lock on the login is held only for `begin_login_with` and `finish_login`.
fn run_login(
    eve: &Mutex<Box<dyn EveAccess>>,
    wanted: &AtomicBool,
    open: &Opener,
    cancel: &AtomicBool,
    scopes: &[&'static str],
    send: &dyn Fn(Msg),
) -> Msg {
    let Some(begun) = call_for_login(eve, wanted, cancel, Step::Browser, send, |login| {
        login.begin_login_with(scopes)
    }) else {
        return cancelled();
    };
    let pending = match begun {
        Ok(pending) => pending,
        Err(text) => return Msg::LoginEnded(Notice::error(format!("Could not log in: {text}"))),
    };
    if let Err(reason) = open(&pending.url) {
        send(Msg::Notice(Notice::error(format!(
            "Could not open the browser ({reason}). Open this address yourself: {}",
            pending.url
        ))));
    }
    let code = match pending.wait(cancel) {
        Ok(code) => code,
        Err(EsiError::Cancelled) if cancel.load(Ordering::Relaxed) => {
            return cancelled();
        }
        Err(error) => {
            return Msg::LoginEnded(Notice::error(format!("Could not log in: {error}")));
        }
    };
    let Some(finished) = call_for_login(eve, wanted, cancel, Step::Finish, send, |login| {
        login.finish_login(&code)
    }) else {
        return cancelled();
    };
    match finished {
        Ok(character) => Msg::LoggedIn(character),
        // The text is whole by itself: it says what to do.
        Err(error @ EsiError::ClockAhead { .. }) => {
            Msg::LoginEnded(Notice::error(error.to_string()))
        }
        Err(error) => Msg::LoginEnded(Notice::error(format!("Could not log in: {error}"))),
    }
}

/// `pressed` is set when the player pressed a refresh button: only then may a keychain they
/// refused before ask them once more. `retry_skills` clears a recorded skills read try on a new
/// login or a pressed refresh.
fn start_refresh(
    inner: &mut Inner,
    cx: &mut Shared,
    ctx: &Context,
    ids: &[u64],
    pressed: bool,
    retry_skills: bool,
) {
    let mut targets: Vec<refresh::Target> = cx
        .session
        .characters()
        .iter()
        .filter(|character| ids.contains(&character.id))
        .map(|character| refresh::Target {
            id: character.id,
            name: character.name.clone(),
            data: cx
                .session
                .character_data(character.id)
                .cloned()
                .unwrap_or_else(|| CharacterData::new(character.id)),
        })
        .collect();
    if targets.is_empty() {
        return;
    }
    targets.sort_by_key(|target| (target.name.to_lowercase(), target.name.clone()));
    inner.pressed = pressed;
    if pressed {
        lock_said(&cx.session.said()).plex = false;
    }
    let mut others = cx.session.item_ids();
    for target in &targets {
        let assets = target.data.assets.iter();
        for asset in assets.flat_map(|held| &held.data.assets.assets) {
            others.remove(&asset.item_id);
        }
    }
    inner.job = Some(Job::Refresh {
        what: match targets.as_slice() {
            [only] => format!("refreshing {}", only.name),
            _ => "refreshing the characters".to_owned(),
        },
        left: targets.iter().map(|target| target.name.clone()).collect(),
    });
    let wanted = Arc::clone(&inner.login_wants);
    let eve = cx.session.eve();
    let names: StructureNames = cx.session.structures().clone();
    let data_dir = cx.data_dir.clone();
    let now = (cx.clock)();
    let tx = inner.tx.clone();
    let ctx = ctx.clone();
    inner.skills_again = Arc::default();
    let asked = Arc::clone(&inner.skills_again);
    queue(inner, cx, move || {
        let run = || {
            let logins = refresh::Logins {
                eve: &eve,
                wanted: &wanted,
            };
            let reply = |msg| send(&tx, &ctx, msg);
            let waited = refresh::run(
                logins,
                targets,
                names,
                others,
                &data_dir,
                now,
                retry_skills,
                &reply,
            );
            // After a wait the skills are still untried, and the next refresh reads them.
            if !waited {
                refresh::skills_again(logins, &asked, &data_dir, now, &reply);
            }
        };
        if pressed {
            while_player_waits(&eve, run);
        } else {
            run();
        }
    });
}

/// Refreshes the characters that logged in while a job ran, one job each.
fn refresh_waiting(inner: &mut Inner, cx: &mut Shared, ctx: &Context) {
    while inner.job.is_none() {
        let Some(id) = inner.refresh_next.pop_front() else {
            return;
        };
        // Each of them has just logged in, perhaps with the skills permission new, so its skills
        // are asked for again.
        start_refresh(inner, cx, ctx, &[id], false, true);
    }
}

fn start_remove(inner: &mut Inner, cx: &mut Shared, ctx: &Context) {
    // A removal never overlaps a job or a login.
    if inner.running() {
        return;
    }
    let Some((id, name)) = inner.confirm.take() else {
        return;
    };
    inner.job = Some(Job::Remove(name.clone()));
    let eve = cx.session.eve();
    let tx = inner.tx.clone();
    let ctx = ctx.clone();
    queue(inner, cx, move || {
        let result = lock_eve(&eve).remove(id);
        send(&tx, &ctx, Msg::Removed { id, name, result });
    });
}

/// Takes in what the jobs have sent.
fn drain(inner: &mut Inner, cx: &mut Shared, ctx: &Context) {
    let msgs: Vec<Msg> = inner.rx.try_iter().collect();
    for msg in msgs {
        apply(inner, cx, ctx, msg);
    }
}

fn apply(inner: &mut Inner, cx: &mut Shared, ctx: &Context, msg: Msg) {
    match msg {
        Msg::Keychain(warning) => {
            if let Some(text) = &warning {
                cx.notices.push(Notice::info(text.as_str()));
            }
            inner.keychain = warning;
        }
        Msg::Notice(notice) => cx.notices.push(notice),
        Msg::LoginEnded(notice) => {
            inner.waiting = None;
            cx.notices.push(notice);
        }
        Msg::LoginHeldUp(step) => {
            if let Some(waiting) = &mut inner.waiting {
                waiting.held_up = step;
            }
        }
        Msg::LoggedIn(character) => {
            inner.waiting = None;
            let id = character.id;
            cx.session.put_character(character);
            if !inner.refresh_next.contains(&id) {
                inner.refresh_next.push_back(id);
            }
            refresh_waiting(inner, cx, ctx);
        }
        Msg::Refreshed(outcome) => {
            if let Some(Job::Refresh { left, .. }) = &mut inner.job {
                left.pop_front();
            }
            apply_outcome(cx, *outcome);
        }
        Msg::SkillsRead { saved, notices } => {
            if saved {
                cx.store.note_outside_saves();
            }
            cx.notices.extend(notices);
        }
        Msg::RefreshDone(done) => {
            inner.job = None;
            finish_refresh(cx, *done, inner.pressed);
            refresh_waiting(inner, cx, ctx);
        }
        Msg::Removed { id, name, result } => {
            inner.job = None;
            match result {
                Ok(()) => {
                    cx.session.remove_character(id);
                    let record = mop_core::net_worth::Record {
                        character: mop_core::net_worth::CharacterKey::Id(id),
                        at: (cx.clock)(),
                        snapshot: mop_core::net_worth::Snapshot::Removed,
                    };
                    // jEve's history names the character, and the login no longer does.
                    let key = format!("{}{id}", crate::net_worth::REMOVED_NAME_SETTING);
                    if let Err(error) = cx.store.set_setting(&key, &name) {
                        cx.notices.push(Notice::error(format!(
                            "Could not save the settings: {error}"
                        )));
                    }
                    if let Err(error) = cx.store.add_record(&record) {
                        cx.notices.push(Notice::error(format!(
                            "Could not record net worth: {error}"
                        )));
                    }
                }
                Err(error) => cx
                    .notices
                    .push(Notice::error(format!("Could not remove {name}: {error}"))),
            }
        }
        Msg::JeveListed(listing) => inner.jeve.listed(listing),
        Msg::JeveRead(result) => match result {
            Ok(data) => cx.session.set_jeve(data),
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not read jEve's data file: {error}"
            ))),
        },
        Msg::JeveImported { imported, notice } => {
            cx.notices.push(notice);
            // The count rises by one per finished import, far from the top of u64.
            inner.jeve.wallet_imports = inner.jeve.wallet_imports.saturating_add(1);
            if let Some(imported) = imported {
                let text = imported.to_text();
                inner.jeve.wallet_imported = Some(imported);
                if let Err(error) = cx.store.set_setting(jeve::WALLET_IMPORTED, &text) {
                    cx.notices.push(Notice::error(format!(
                        "Could not save the settings: {error}"
                    )));
                }
            }
        }
    }
}

fn apply_outcome(cx: &mut Shared, outcome: refresh::Outcome) {
    if outcome.skills_changed {
        cx.store.note_outside_saves();
    }
    if let Some(data) = outcome.data {
        cx.session.replace(data);
    }
    if let Some(login) = outcome.login {
        let held = cx
            .session
            .characters()
            .iter()
            .find(|character| character.id == outcome.id)
            .cloned();
        if let Some(mut updated) = held
            && updated.login != login
        {
            updated.login = login;
            cx.session.put_character(updated);
        }
    }
    cx.notices.extend(outcome.notices);
}

/// Takes in the end of a refresh. What the player did not ask for is said once, and again only
/// when it changes.
fn finish_refresh(cx: &mut Shared, done: refresh::Done, pressed: bool) {
    if let Some(names) = done.structures {
        cx.session.set_structures(names);
    }
    let said = cx.session.said();
    let mut said = lock_said(&said);
    match done.wait {
        Some(wait) => {
            if pressed || !said.wait {
                cx.notices.push(wait.notice());
            }
            said.wait = true;
        }
        None if done.fetched && said.wait => {
            logfile::write("notice", "EVE answers again.");
            said.wait = false;
        }
        None => {}
    }
    if let Some(naming) = done.names {
        if let Some(message) = &naming.message
            && (pressed || said.names.as_ref() != Some(message))
        {
            if let Some(reason) = &naming.reason {
                logfile::write("notice", reason);
            }
            cx.notices.push(Notice::info(message.as_str()));
        }
        said.names = naming.message;
    }
    cx.notices.extend(done.nothing);
}

/// Test hook: makes the page forget its state, as if no panel had been shown yet. Jobs already
/// running send to the old state and are ignored.
pub fn forget_state(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Handle>(Id::new("characters-page")));
}
