//! The card page frame: a header with the page's buttons, a Panels menu and Reset page, and two
//! fixed columns of cards that fold to one on a narrow window.
//!
//! The player hides the cards they do not need; the hidden ones are saved per page, and the last
//! shown card can never be hidden.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use egui::{Align, Frame, Id, Layout, ScrollArea, Ui, vec2};

use crate::Shared;
use crate::kit::{self, ButtonKind, Header, SheetHeader};
use crate::status::Notice;
use crate::theme::Style;

/// The width below which the cards fold to one column.
pub const FOLD_BELOW: f32 = 1280.0;

/// The side a card sits on: left cards come first when the grid folds to one column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Left,
    Right,
}

/// A card the page shows, with the column it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Card<'a> {
    /// The card's title, unique on the page and free of commas.
    pub title: &'a str,
    /// The column the card sits in.
    pub column: Column,
}

/// Draws the page header and its cards. `actions` draws the page's own buttons at the right end of
/// the header; `body` draws one card's contents.
pub fn show(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &str,
    header: Header<'_>,
    actions: impl FnOnce(&mut Ui, &mut Shared),
    cards: &[Card<'_>],
    mut body: impl FnMut(&mut Ui, &mut Shared, &Card<'_>),
) {
    let style = cx.style;
    let mut hidden = hidden_cards(ui, cx, page, cards);
    let mut change = None;
    let mut reset = false;
    kit::page_header(ui, &style, header, |ui| {
        actions(ui, cx);
        if cards.len() < 2 {
            return;
        }
        if kit::add_button(ui, &style, "Reset page", ButtonKind::Plain).clicked() {
            reset = true;
        }
        ui.menu_button("Panels", |ui| {
            // `hidden` holds only titles of cards, so it cannot name more than `cards.len()`.
            let shown_count = cards.len().saturating_sub(hidden.len());
            for (index, card) in cards.iter().enumerate() {
                let mut shown = !is_hidden(&hidden, card.title);
                if ui.checkbox(&mut shown, card.title).changed() {
                    // Hiding the last shown card is refused: the tick stays and nothing is saved.
                    if shown || shown_count > 1 {
                        change = Some((index, shown));
                    }
                }
            }
        });
    });
    if reset {
        hidden.clear();
        save_hidden(ui, cx, page, &hidden);
    } else if let Some((index, shown)) = change
        && let Some(card) = cards.get(index)
    {
        set_hidden(&mut hidden, cards, card, shown);
        save_hidden(ui, cx, page, &hidden);
    }
    if cards.is_empty() {
        return;
    }
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            cards_grid(ui, &style, cx, cards, &hidden, &mut body);
        });
}

/// The frame memory key holding the cards this page hid for the session.
fn hidden_key(page: &str) -> Id {
    Id::new(("card page hidden", page))
}

/// The hidden cards of this page: the saved setting on the first frame, then the frame memory.
fn hidden_cards(ui: &Ui, cx: &mut Shared, page: &str, cards: &[Card<'_>]) -> Vec<String> {
    if let Some(hidden) = ui.data(|data| data.get_temp::<Vec<String>>(hidden_key(page))) {
        return hidden;
    }
    let hidden = saved_hidden(cx, page, cards);
    ui.data_mut(|data| data.insert_temp(hidden_key(page), hidden.clone()));
    hidden
}

/// The hidden cards saved for this page, in declared order: empty parts, unknown titles and
/// repeats are dropped, and a text naming every card keeps the first declared card shown.
fn saved_hidden(cx: &mut Shared, page: &str, cards: &[Card<'_>]) -> Vec<String> {
    let text = match cx.store.setting(&format!("cards.{page}")) {
        Ok(Some(text)) => text,
        Ok(None) => return Vec::new(),
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the settings: {error}"
            )));
            return Vec::new();
        }
    };
    let named = crate::table::hidden_from_text(&text);
    let mut hidden: Vec<String> = cards
        .iter()
        .filter(|card| named.iter().any(|name| name.as_str() == card.title))
        .map(|card| card.title.to_owned())
        .collect();
    if !cards.is_empty() && hidden.len() == cards.len() {
        hidden.remove(0);
    }
    hidden
}

/// Saves the hidden cards of this page under `cards.<page>`: the text is in declared order, and an
/// empty list clears the key. The frame memory takes the list at once.
fn save_hidden(ui: &Ui, cx: &mut Shared, page: &str, hidden: &[String]) {
    ui.data_mut(|data| data.insert_temp(hidden_key(page), hidden.to_vec()));
    let key = format!("cards.{page}");
    let text = crate::table::hidden_to_text(hidden);
    let saved = if text.is_empty() {
        cx.store.clear_setting(&key)
    } else {
        cx.store.set_setting(&key, &text)
    };
    if let Err(error) = saved {
        cx.notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
}

/// Whether the card titled `title` is hidden.
fn is_hidden(hidden: &[String], title: &str) -> bool {
    hidden.iter().any(|hidden| hidden == title)
}

/// Whether the cards draw in two columns: the window is wide enough for both.
fn two_columns(width: f32) -> bool {
    width >= FOLD_BELOW
}

/// Shows or hides `card` in `hidden`, keeping the list in declared order.
fn set_hidden(hidden: &mut Vec<String>, cards: &[Card<'_>], card: &Card<'_>, shown: bool) {
    if shown {
        hidden.retain(|title| title != card.title);
    } else if !hidden.iter().any(|title| title == card.title) {
        hidden.push(card.title.to_owned());
    }
    hidden.sort_by_key(|title| {
        cards
            .iter()
            .position(|card| card.title == title.as_str())
            .unwrap_or(usize::MAX)
    });
}

/// Draws the cards: two columns while the window is wide enough, else one column of the left cards
/// then the right ones. A declared column with no card takes no width.
fn cards_grid(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    cards: &[Card<'_>],
    hidden: &[String],
    body: &mut impl FnMut(&mut Ui, &mut Shared, &Card<'_>),
) {
    if two_columns(ui.ctx().content_rect().width()) {
        let width = (ui.available_width() - style.sizes.column_gap).max(0.0) / 2.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = style.sizes.column_gap;
            for column in [Column::Left, Column::Right] {
                let visible: Vec<&Card<'_>> = cards
                    .iter()
                    .filter(|card| card.column == column && !is_hidden(hidden, card.title))
                    .collect();
                if visible.is_empty() {
                    continue;
                }
                ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
                    stack_cards(ui, style, cx, &visible, body);
                });
            }
        });
    } else {
        let visible: Vec<&Card<'_>> = cards
            .iter()
            .filter(|card| card.column == Column::Left && !is_hidden(hidden, card.title))
            .chain(
                cards
                    .iter()
                    .filter(|card| card.column == Column::Right && !is_hidden(hidden, card.title)),
            )
            .collect();
        stack_cards(ui, style, cx, &visible, body);
    }
}

/// Stacks `cards` top down, a `sheet_gap` apart. The gap is explicit, so the cards' own spacing
/// stays as the kit draws it.
fn stack_cards(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    cards: &[&Card<'_>],
    body: &mut impl FnMut(&mut Ui, &mut Shared, &Card<'_>),
) {
    let spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    for (index, card) in cards.iter().enumerate() {
        if index > 0 {
            ui.add_space(style.sizes.sheet_gap);
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = spacing;
            kit::sheet(
                ui,
                style,
                SheetHeader {
                    title: card.title,
                    count: None,
                },
                |_ui| {},
                |ui| {
                    // The body carries the card's side padding; the title row insets itself.
                    Frame::new()
                        .inner_margin(style.sizes.sheet_pad)
                        .show(ui, |ui| body(ui, cx, card));
                },
            );
        });
    }
    ui.spacing_mut().item_spacing.y = spacing;
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::sync::{Arc, Mutex};

    use egui::accesskit::Role;
    use egui::vec2;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::{Harness, SnapshotResults};
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000;

    /// The page the tests draw: two cards on the left and one on the right.
    const TEST_CARDS: [Card<'static>; 3] = [
        Card {
            title: "Your setup",
            column: Column::Left,
        },
        Card {
            title: "Trade routes",
            column: Column::Right,
        },
        Card {
            title: "Fees",
            column: Column::Left,
        },
    ];

    /// The network, never reached: these tests never start a read.
    struct NoFetch;

    impl Fetch for NoFetch {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    /// A market that never answers: no price is read in these tests.
    struct NoHttp;

    impl BytesHttp for NoHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    /// An empty user store with everything the page reads around it. The clock is fixed at [`NOW`].
    fn shared(dir: &TempDir) -> Shared {
        Shared {
            sde: None,
            store: Store::open(&dir.path().join("user.sqlite"), NOW)
                .expect("the store opens")
                .store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    /// The test page in a harness of `size`, with the hidden cards `saved` before the first frame.
    fn harness(dir: &TempDir, size: egui::Vec2, saved: Option<&str>) -> Harness<'static, Shared> {
        let mut cx = shared(dir);
        if let Some(text) = saved {
            cx.store
                .set_setting("cards.markets", text)
                .expect("the setting is saved");
        }
        Harness::builder().with_size(size).build_ui_state(
            move |ui, cx: &mut Shared| {
                cx.style.apply(ui.ctx());
                show(
                    ui,
                    cx,
                    "markets",
                    Header {
                        title: "Markets",
                        sub: None,
                    },
                    |ui, cx| {
                        kit::add_button(ui, &cx.style, "Refresh", ButtonKind::Act);
                    },
                    &TEST_CARDS,
                    |_, _, _| {},
                );
            },
            cx,
        )
    }

    /// Opens the Panels menu and lets the popup show.
    fn open_panels(harness: &mut Harness<'_, Shared>) {
        harness.get_by_label("Panels").click();
        harness.run_steps(2);
    }

    /// The setting the page saves its hidden cards under.
    fn saved_cards(harness: &Harness<'_, Shared>) -> Option<String> {
        harness
            .state()
            .store
            .setting("cards.markets")
            .expect("the settings are read")
    }

    #[test]
    fn the_grid_folds_below_1280() {
        assert!(!two_columns(1279.0));
        assert!(two_columns(1280.0));
    }

    #[test]
    fn two_columns_at_1400_and_one_at_1200() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut wide = harness(&dir, vec2(1400.0, 800.0), None);
        wide.run_steps(2);
        // The harness leaves 8 points at either side: the page ends 8 points inside the window.
        let page_right = wide.ctx.content_rect().right() - 8.0;
        let your_setup = wide.get_by_label("Your setup").rect();
        let trade_routes = wide.get_by_label("Trade routes").rect();
        assert_eq!(your_setup.top(), trade_routes.top());
        assert_eq!(trade_routes.left() - your_setup.left(), 698.0);
        let refresh = wide.get_by_label("Refresh").rect();
        let reset = wide.get_by_label("Reset page").rect();
        let panels = wide.get_by_label("Panels").rect();
        assert_eq!(refresh.right(), page_right);
        assert!(reset.right() < refresh.left());
        assert!(panels.right() < reset.left());
        drop(wide);

        let mut narrow = harness(&dir, vec2(1200.0, 800.0), None);
        narrow.run_steps(2);
        let your_setup = narrow.get_by_label("Your setup").rect();
        let fees = narrow.get_by_label("Fees").rect();
        let trade_routes = narrow.get_by_label("Trade routes").rect();
        assert_eq!(your_setup.left(), fees.left());
        assert_eq!(fees.left(), trade_routes.left());
        assert!(your_setup.top() < fees.top());
        assert!(fees.top() < trade_routes.top());
    }

    #[test]
    fn unticking_hides_the_card_and_saves_it() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = harness(&dir, vec2(1400.0, 800.0), None);
        harness.run_steps(2);
        assert_eq!(saved_cards(&harness), None);

        open_panels(&mut harness);
        harness
            .get_by_role_and_label(Role::CheckBox, "Fees")
            .click();
        harness.run_steps(2);

        assert!(
            harness
                .query_by_role_and_label(Role::Label, "Fees")
                .is_none()
        );
        assert_eq!(saved_cards(&harness), Some("Fees".to_owned()));
    }

    #[test]
    fn reset_page_shows_every_card_and_clears_the_setting() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = harness(&dir, vec2(1400.0, 800.0), Some("Fees"));
        harness.run_steps(2);
        assert!(
            harness
                .query_by_role_and_label(Role::Label, "Fees")
                .is_none()
        );

        harness.get_by_label("Reset page").click();
        harness.run_steps(2);

        for title in ["Your setup", "Trade routes", "Fees"] {
            assert!(
                harness
                    .query_by_role_and_label(Role::Label, title)
                    .is_some(),
                "{title} shows"
            );
        }
        assert_eq!(saved_cards(&harness), None);
    }

    #[test]
    fn the_last_shown_card_cannot_be_hidden() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = harness(&dir, vec2(1400.0, 800.0), Some("Your setup,Fees"));
        harness.run_steps(2);

        open_panels(&mut harness);
        harness
            .get_by_role_and_label(Role::CheckBox, "Trade routes")
            .click();
        harness.run_steps(2);

        assert!(
            harness
                .query_by_role_and_label(Role::Label, "Trade routes")
                .is_some()
        );
        assert_eq!(saved_cards(&harness), Some("Your setup,Fees".to_owned()));
    }

    #[test]
    fn the_test_page_matches_its_snapshots() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut results = SnapshotResults::new();
        for (name, size) in [
            ("card-page-1400", vec2(1400.0, 800.0)),
            ("card-page-1200", vec2(1200.0, 800.0)),
        ] {
            let mut harness = harness(&dir, size, None);
            harness.run_steps(2);
            harness.snapshot(name);
            results.extend_harness(&mut harness);
        }
        let failures = results.into_inner();
        assert!(failures.is_empty(), "{failures:?}");
    }
}
