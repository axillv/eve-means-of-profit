//! The jEve data panel: which characters jEve's file holds and whether the app uses them.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use egui::{Area, Button, Context, Id, Key, Label, Order, Rect, RichText, Ui, pos2, vec2};
use mop_core::format::group_thousands;
use mop_jeve::{ReadOptions, WalletLine, WalletTrade, list_profiles, read_profile, read_wallet};
use mop_store::Store;
use mop_store::wallet::{JournalRow, TransactionRow};

use super::{Inner, JeveWallet, Msg, queue, send};
use crate::Shared;
use crate::build::prices::age_text;
use crate::images::{self, Picture};
use crate::kit;
use crate::kit::cards::table_card;
use crate::kit::controls::{self, ChipState};
use crate::kit::fmt::MISSING;
use crate::kit::notes;
use crate::session::{JEVE_PROFILE, Source, lock_eve};
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row};
use crate::theme::{Style, space, text, width};

/// The setting that keeps the profile the player picked.
const SETTING: &str = "jeve.profile";
/// The setting that keeps the jEve file whose wallet history was imported last.
pub(super) const WALLET_IMPORTED: &str = "jeve.wallet_imported";

/// The size and modified time of a jEve file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    size: u64,
    modified: u128,
}

/// The jEve file whose wallet history was imported last, with its size and modified time then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ImportedFile {
    stamp: FileStamp,
    path: String,
}

impl ImportedFile {
    /// Reads `size modified path`, with the path last since it can hold any character.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.splitn(3, ' ');
        let Ok(size) = parts.next()?.parse::<u64>() else {
            return None;
        };
        let Ok(modified) = parts.next()?.parse::<u128>() else {
            return None;
        };
        let path = parts.next()?;
        Some(Self {
            stamp: FileStamp { size, modified },
            path: path.to_owned(),
        })
    }

    /// The setting text: size, modified time and the path last.
    pub(super) fn to_text(&self) -> String {
        format!("{} {} {}", self.stamp.size, self.stamp.modified, self.path)
    }
}

/// What the worker found in jEve's folder.
#[derive(Debug, Clone)]
pub(super) struct Listing {
    /// The profiles folder, when there is one to look in.
    folder: Option<PathBuf>,
    /// The profile names, the active one first.
    names: Vec<String>,
    /// The profile in use.
    chosen: Option<String>,
    /// Its file.
    file: Option<PathBuf>,
    /// The file's size and modified time, read once when the folder is listed.
    stamp: Option<FileStamp>,
}

#[derive(Debug, Default)]
pub(super) struct State {
    asked: bool,
    listing: Option<Listing>,
    /// Set while the wallet import runs on the worker.
    importing: Arc<AtomicBool>,
    /// The open profile list and the rectangles that close it.
    popover: Option<ProfilePopover>,
    /// The jEve file whose wallet history was imported last, read once from the settings.
    pub(super) wallet_imported: Option<ImportedFile>,
    /// Whether the saved imported file was read.
    wallet_read: bool,
    /// The frame the Wallet page was last drawn, to list the folder again when it reopens.
    wallet_frame: Option<u64>,
    /// How many jEve wallet imports finished this run.
    pub(super) wallet_imports: u64,
}

/// The open Profile list: what it hangs from and what it covered last frame.
#[derive(Debug)]
struct ProfilePopover {
    anchor: Rect,
    popup: Rect,
}

impl State {
    pub(super) fn listed(&mut self, listing: Listing) {
        self.listing = Some(listing);
    }
}

/// The state of jEve's wallet history for the Wallet page; starts the folder listing once by itself
/// and lists the folder again each time the page is opened after another page.
pub(super) fn wallet_state(inner: &mut Inner, cx: &mut Shared, ctx: &Context) -> JeveWallet {
    if !inner.jeve.wallet_read {
        inner.jeve.wallet_read = true;
        match cx.store.setting(WALLET_IMPORTED) {
            Ok(text) => inner.jeve.wallet_imported = text.as_deref().and_then(ImportedFile::parse),
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not read the settings: {error}"
            ))),
        }
    }
    let frame = ctx.cumulative_frame_nr();
    let reopened = inner
        .jeve
        .wallet_frame
        .is_some_and(|last| frame > last.saturating_add(1));
    inner.jeve.wallet_frame = Some(frame);
    if !inner.jeve.asked {
        inner.jeve.asked = true;
        let choice = saved_choice(cx);
        start(inner, cx, ctx, choice, Read::UnlessDefault);
    } else if reopened {
        let choice = inner
            .jeve
            .listing
            .as_ref()
            .and_then(|listing| listing.chosen.clone())
            .or_else(|| saved_choice(cx));
        start(inner, cx, ctx, choice, Read::Never);
    }
    if inner.jeve.importing.load(Ordering::Relaxed) {
        return JeveWallet::Importing;
    }
    let Some(listing) = inner.jeve.listing.as_ref() else {
        return JeveWallet::None;
    };
    let Some(file) = listing.file.as_ref() else {
        return JeveWallet::None;
    };
    let imported = inner.jeve.wallet_imported.as_ref();
    let unchanged = match (imported, listing.stamp.as_ref()) {
        (Some(imported), Some(stamp)) => {
            imported.path == file.display().to_string() && imported.stamp == *stamp
        }
        (Some(_), None) | (None, _) => false,
    };
    if unchanged {
        JeveWallet::None
    } else {
        JeveWallet::Ready
    }
}

/// Imports the wallet history of the listed jEve file.
pub(super) fn import_wallet_now(inner: &mut Inner, cx: &mut Shared, ctx: &Context) {
    if inner.jeve.importing.load(Ordering::Relaxed) {
        return;
    }
    if let Some(listing) = inner.jeve.listing.as_ref()
        && let Some(file) = listing.file.clone()
    {
        start_import(inner, cx, ctx, file, listing.stamp.clone());
    }
}

/// When the job reads the profile it picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    /// Always: the player asked.
    Always,
    /// Only when the pick is not the profile the app read at start.
    UnlessDefault,
    /// Never: only list the folder.
    Never,
}

fn saved_choice(cx: &mut Shared) -> Option<String> {
    match cx.store.setting(SETTING) {
        Ok(name) => name,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the settings: {error}"
            )));
            None
        }
    }
}

/// Re-reads the profile file, the profile in use when the panel already knows it.
pub(super) fn read_again(inner: &mut Inner, cx: &mut Shared, ctx: &Context) {
    let choice = inner
        .jeve
        .listing
        .as_ref()
        .and_then(|listing| listing.chosen.clone())
        .or_else(|| saved_choice(cx));
    start(inner, cx, ctx, choice, Read::Always);
}

/// Looks in jEve's folder on the worker, then reads the profile picked when `read` says so.
fn start(inner: &mut Inner, cx: &mut Shared, ctx: &Context, choice: Option<String>, read: Read) {
    let eve = cx.session.eve();
    let tx = inner.tx.clone();
    let ctx = ctx.clone();
    // Once the folder is known the job needs no login, so it never waits behind one.
    let known = inner
        .jeve
        .listing
        .as_ref()
        .map(|listing| listing.folder.clone());
    queue(inner, cx, move || {
        let folder = match known {
            Some(folder) => folder,
            None => lock_eve(&eve).jeve_folder(),
        };
        let (listing, result) = look(folder, choice.as_deref(), read);
        send(&tx, &ctx, Msg::JeveListed(listing));
        if let Some(result) = result {
            send(&tx, &ctx, Msg::JeveRead(result));
        }
    });
}

fn look(
    folder: Option<PathBuf>,
    choice: Option<&str>,
    read: Read,
) -> (Listing, Option<Result<Option<mop_jeve::JeveData>, String>>) {
    let Some(dir) = folder.clone() else {
        let listing = Listing {
            folder,
            names: Vec::new(),
            chosen: None,
            file: None,
            stamp: None,
        };
        return (listing, (read == Read::Always).then_some(Ok(None)));
    };
    let profiles = match list_profiles(&dir) {
        Ok(profiles) => profiles,
        Err(error) => {
            let listing = Listing {
                folder,
                names: Vec::new(),
                chosen: None,
                file: None,
                stamp: None,
            };
            return (listing, Some(Err(error.to_string())));
        }
    };
    // The active profile comes first, so a saved name no longer found falls back to it.
    let picked = choice
        .and_then(|name| profiles.iter().find(|profile| profile.name == name))
        .or_else(|| profiles.first());
    let listing = Listing {
        folder,
        names: profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect(),
        chosen: picked.map(|profile| profile.name.clone()),
        file: picked.map(|profile| profile.path.clone()),
        stamp: picked.and_then(|profile| file_stamp(&profile.path)),
    };
    let wanted = match read {
        Read::Always => true,
        Read::UnlessDefault => picked.is_some_and(|profile| {
            profile.path.file_name().and_then(|name| name.to_str()) != Some(JEVE_PROFILE)
        }),
        Read::Never => false,
    };
    if !wanted {
        return (listing, None);
    }
    let result = match picked {
        Some(profile) => read_file(&profile.path),
        None => Ok(None),
    };
    (listing, Some(result))
}

/// The size and modified time of `path`, when the file's metadata can be read.
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let Ok(metadata) = fs::metadata(path) else {
        return None;
    };
    let modified = match metadata.modified() {
        Ok(modified) => match modified.duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_nanos(),
            Err(_) => return None,
        },
        Err(_) => return None,
    };
    Some(FileStamp {
        size: metadata.len(),
        modified,
    })
}

fn read_file(path: &Path) -> Result<Option<mop_jeve::JeveData>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    read_profile(path, &ReadOptions::default())
        .map(Some)
        .map_err(|error| error.to_string())
}

/// What one import added, and how many rows it found already kept.
struct Imported {
    lines: i64,
    trades: i64,
    kept: i64,
    had_rows: bool,
}

/// Imports jEve's wallet history in the background, then says what it did.
fn start_import(
    inner: &mut Inner,
    cx: &mut Shared,
    ctx: &Context,
    file: PathBuf,
    stamp: Option<FileStamp>,
) {
    let user_db = cx.data_dir.join(crate::USER_DB);
    let now = (cx.clock)();
    let running = Arc::clone(&inner.jeve.importing);
    running.store(true, Ordering::Relaxed);
    let tx = inner.tx.clone();
    let ctx = ctx.clone();
    queue(inner, cx, move || {
        let (imported, notice) = match import_wallet(&file, &user_db, now) {
            Ok(imported) => {
                let notice = Notice::info(format!(
                    "Imported jEve's wallet history: {} journal lines and {} transactions added, {} already in the app.",
                    group_thousands(imported.lines),
                    group_thousands(imported.trades),
                    group_thousands(imported.kept),
                ));
                let mark = if imported.had_rows {
                    stamp.map(|stamp| ImportedFile {
                        stamp,
                        path: file.display().to_string(),
                    })
                } else {
                    None
                };
                (mark, notice)
            }
            Err(error) => (
                None,
                Notice::error(format!("Could not import jEve's wallet history: {error}")),
            ),
        };
        running.store(false, Ordering::Relaxed);
        send(&tx, &ctx, Msg::JeveImported { imported, notice });
    });
}

/// Reads the wallet file and adds its rows to the user database. Runs on the worker.
fn import_wallet(file: &Path, user_db: &Path, now: i64) -> Result<Imported, String> {
    let wallet = read_wallet(file, &ReadOptions::default()).map_err(|error| error.to_string())?;
    let mut store = Store::open(user_db, now)
        .map_err(|error| format!("Could not open the store: {error}"))?
        .store;
    let mut read = 0usize;
    let mut added_lines = 0usize;
    let mut added_trades = 0usize;
    // A character that fails stops the import; the rows added before it stay.
    for character in &wallet.characters {
        let lines: Vec<JournalRow> = character.lines.iter().map(journal_row).collect();
        let trades: Vec<TransactionRow> = character.trades.iter().map(transaction_row).collect();
        read = read
            .checked_add(lines.len())
            .and_then(|total| total.checked_add(trades.len()))
            .ok_or_else(|| "too many rows to count".to_owned())?;
        added_lines = added_lines
            .checked_add(
                store
                    .import_journal(character.character_id, &lines)
                    .map_err(|error| error.to_string())?,
            )
            .ok_or_else(|| "too many rows to count".to_owned())?;
        added_trades = added_trades
            .checked_add(
                store
                    .import_transactions(character.character_id, &trades)
                    .map_err(|error| error.to_string())?,
            )
            .ok_or_else(|| "too many rows to count".to_owned())?;
    }
    let added = added_lines
        .checked_add(added_trades)
        .ok_or_else(|| "too many rows to count".to_owned())?;
    let kept = read
        .checked_sub(added)
        .ok_or_else(|| "the store added more rows than were read".to_owned())?;
    let count = |rows: usize| {
        i64::try_from(rows).map_err(|error| format!("too many rows to count: {error}"))
    };
    Ok(Imported {
        lines: count(added_lines)?,
        trades: count(added_trades)?,
        kept: count(kept)?,
        had_rows: read > 0,
    })
}

/// One journal line as the store keeps it; jEve has no reference id for a line.
fn journal_row(line: &WalletLine) -> JournalRow {
    JournalRow {
        id: line.id,
        at: line.at,
        ref_type: line.ref_type.clone(),
        ref_id: None,
        first_party_id: line.first_party_id,
        second_party_id: line.second_party_id,
        amount: line.amount,
        balance: line.balance,
        reason: line.reason.clone(),
        tax: line.tax,
        tax_receiver_id: line.tax_receiver_id,
        context_id: line.context_id,
        context_id_type: line.context_id_type.clone(),
        description: line.description.clone(),
    }
}

/// One trade as the store keeps it.
fn transaction_row(trade: &WalletTrade) -> TransactionRow {
    TransactionRow {
        transaction_id: trade.transaction_id,
        at: trade.at,
        client_id: trade.client_id,
        is_buy: trade.is_buy,
        is_personal: trade.is_personal,
        journal_ref_id: trade.journal_ref_id,
        location_id: trade.location_id,
        quantity: trade.quantity,
        type_id: trade.type_id,
        unit_price: trade.unit_price,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one card: its header, profile list and table in one frame"
)]
pub(super) fn show(ui: &mut Ui, cx: &mut Shared, inner: &mut Inner, ctx: &Context) {
    if !inner.jeve.asked {
        inner.jeve.asked = true;
        let choice = saved_choice(cx);
        start(inner, cx, ctx, choice, Read::UnlessDefault);
    }
    let listing = inner.jeve.listing.clone();
    let style = cx.style;
    let has_file = cx.session.jeve().is_some();
    // A profile that cannot be read must not hide the way to pick another one.
    let has_profiles = listing
        .as_ref()
        .is_some_and(|listing| !listing.names.is_empty());
    if !has_profiles {
        inner.jeve.popover = None;
    }
    let mut chip_click = None;
    let mut again = false;
    let mut import = false;
    ui.push_id("jeve card", |ui| {
        table_card(
            ui,
            &style,
            |ui| {
                ui.label(
                    RichText::new(super::CharactersPanel::JeveData.title())
                        .font(text::TITLE.font())
                        .color(style.text),
                );
                if has_profiles
                    && let Some(listing) = &listing
                    && let Some(file) = &listing.file
                {
                    let state = if inner.jeve.popover.is_some() {
                        ChipState::Open
                    } else {
                        ChipState::Plain
                    };
                    let name = listing.chosen.as_deref().unwrap_or("");
                    let response = controls::compact_chip(ui, &style, "Profile", name, state)
                        .on_hover_text(file.display().to_string());
                    if response.clicked() {
                        chip_click = Some(response.rect);
                    }
                }
            },
            |ui| {
                if has_file
                    && let Some(listing) = &listing
                    && listing.file.is_some()
                {
                    let importing = inner.jeve.importing.load(Ordering::Relaxed);
                    let label = if importing {
                        "Importing…"
                    } else {
                        "Import wallet history"
                    };
                    let response = ui
                        .scope(|ui| {
                            if importing {
                                ui.disable();
                            }
                            kit::add_small_button(ui, &style, label, kit::ButtonKind::Plain)
                        })
                        .inner;
                    if response.clicked() {
                        import = true;
                    }
                }
                if kit::add_small_button(ui, &style, "Read again", kit::ButtonKind::Plain).clicked()
                {
                    again = true;
                }
            },
            |ui| {
                if has_file {
                    table(ui, cx);
                } else if let Some(listing) = &listing {
                    let response = ui.scope_builder(
                        egui::UiBuilder::new().sense(egui::Sense::hover()),
                        |ui| {
                            notes::empty(ui, &style, "No jEve data file.", None);
                        },
                    );
                    if let Some(folder) = &listing.folder {
                        ui.interact(
                            response.response.rect,
                            ui.id().with("jeve no file hover"),
                            egui::Sense::hover(),
                        )
                        .on_hover_text(folder.display().to_string());
                    }
                }
            },
        );
    });
    if let Some(anchor) = chip_click {
        if inner.jeve.popover.is_some() {
            inner.jeve.popover = None;
        } else {
            inner.jeve.popover = Some(ProfilePopover {
                anchor,
                popup: Rect::NOTHING,
            });
        }
    }
    let picked = if has_profiles {
        listing
            .as_ref()
            .and_then(|listing| profile_popover(ui, &style, &mut inner.jeve, listing))
    } else {
        None
    };
    if let Some(name) = picked {
        if let Err(error) = cx.store.set_setting(SETTING, &name) {
            cx.notices.push(Notice::error(format!(
                "Could not save the settings: {error}"
            )));
        }
        start(inner, cx, ctx, Some(name), Read::Always);
    } else if again {
        read_again(inner, cx, ctx);
    }
    if import
        && let Some(listing) = listing.as_ref()
        && let Some(file) = listing.file.clone()
    {
        start_import(inner, cx, ctx, file, listing.stamp.clone());
    }
}

/// Draws the open profile list under the chip. Returns the profile clicked.
fn profile_popover(
    ui: &mut Ui,
    style: &Style,
    state: &mut State,
    listing: &Listing,
) -> Option<String> {
    let popover = state.popover.as_ref()?;
    let anchor = popover.anchor;
    let popup = popover.popup;
    let escape = ui.input(|input| input.key_pressed(Key::Escape));
    let outside = ui.input(|input| {
        input.pointer.primary_clicked()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|at| !anchor.contains(at) && !popup.contains(at))
    });
    if escape || outside {
        state.popover = None;
        return None;
    }
    let mut picked = None;
    let chosen = listing.chosen.as_deref().unwrap_or("");
    let shown = Area::new(Id::new("characters jeve profiles"))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.left(), anchor.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(width::POPOVER);
                ui.spacing_mut().item_spacing.y = space::XS;
                for name in &listing.names {
                    if ui
                        .add(Button::selectable(chosen == name.as_str(), name.as_str()))
                        .clicked()
                    {
                        picked = Some(name.clone());
                    }
                }
            });
        });
    if let Some(popover) = state.popover.as_mut() {
        popover.popup = shown.response.rect;
    }
    if picked.is_some() {
        state.popover = None;
    }
    picked
}

fn table(ui: &mut Ui, cx: &Shared) {
    let Some(jeve) = cx.session.jeve() else {
        return;
    };
    let style = cx.style;
    let density = cx.density;
    let now = (cx.clock)();
    let columns = [
        column("character", "Character", 200.0, ColumnKind::Text),
        column("assets", "Assets", 120.0, ColumnKind::Number),
        column("used", "Used", 340.0, ColumnKind::Text),
    ];
    let lines: Vec<JeveLine> = jeve
        .characters
        .iter()
        .map(|held| {
            let muted = u64::try_from(held.character_id)
                .is_ok_and(|id| cx.session.source(id) == Some(Source::Login));
            let used = if muted {
                "Logged in"
            } else if held.login_expired {
                "Yes, login expired in jEve"
            } else {
                "Yes"
            };
            JeveLine {
                character_id: u64::try_from(held.character_id).unwrap_or(0),
                name: held.name.clone(),
                used,
                muted,
            }
        })
        .collect();
    let rows: Vec<Row> = jeve
        .characters
        .iter()
        .zip(&lines)
        .enumerate()
        .map(|(position, (held, line))| {
            // A floor at 0 is meant here: an assets fetch time after `now` (clock set back) shows as age zero.
            let updated = held
                .assets_updated
                .map_or_else(|| MISSING.to_owned(), |at| age_text(now.saturating_sub(at)));
            Row {
                key: u64::try_from(position).unwrap_or(u64::MAX),
                depth: 0,
                cells: vec![
                    Cell::text(line.name.as_str()),
                    Cell::text(updated),
                    Cell::text(line.used),
                ],
            }
        })
        .collect();
    let left_out = jeve.skipped_corporations;
    let portrait = super::list::portrait_size(density);
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let line = match usize::try_from(key) {
            Ok(index) => lines.get(index),
            Err(_) => None,
        };
        let Some(line) = line else {
            return false;
        };
        match column {
            "character" => {
                if line.character_id != 0 {
                    images::show(ui, Picture::Character(line.character_id), portrait);
                    ui.add_space(space::XS);
                }
                ui.add(Label::new(line.name.as_str()).selectable(false));
                true
            }
            "used" => {
                let color = if line.muted { style.mute } else { style.text };
                ui.add(Label::new(RichText::new(line.used).color(color)).selectable(false));
                true
            }
            _ => false,
        }
    };
    Table::new(Id::new(super::CharactersPanel::JeveData.title()), &columns)
        .no_arrows()
        .fill()
        .fit_rows(20)
        .snug()
        .show_with(ui, &style, density, &rows, None, &mut draw);
    if left_out > 0 {
        let word = if left_out == 1 {
            "corporation"
        } else {
            "corporations"
        };
        ui.add_space(space::S);
        ui.horizontal(|ui| {
            ui.add_space(space::L);
            ui.label(RichText::new(format!("{left_out} {word} left out")).color(style.mute));
        });
    }
}

struct JeveLine {
    character_id: u64,
    name: String,
    used: &'static str,
    muted: bool,
}

fn column(id: &'static str, label: &str, width: f32, kind: ColumnKind) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}
