//! The Markets table card footers: totals for the drawn rows and the actions on them.

use std::sync::{Arc, Mutex, PoisonError};

use egui::Ui;
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::volume::Volume;

use crate::Shared;
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, Pair, ValueTone};
use crate::kit::numbers;
use crate::kit::{self, ButtonKind};
use crate::orders::rows::grouped;
use crate::session::{EveAccess, lock_eve};
use crate::status::Notice;
use crate::theme::height;

/// The height of a card footer: its one point top line and its row.
pub(crate) const HEIGHT: f32 = height::CARD_FOOTER + 1.0;

/// One row as the footer sees it, in drawn order: its name, the quantities of its units, and
/// whether a live own buy order already sits at the destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub name: String,
    pub type_id: TypeId,
    pub units: u64,
    pub volume: Volume,
    pub cost: Money,
    pub profit: Money,
    pub order_price: Option<Money>,
    pub placed: bool,
}

/// The footer's totals over the shown rows, already written in the player's number style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    pub items: String,
    pub volume: String,
    pub cost: String,
    pub profit: String,
    pub profit_tone: ValueTone,
}

/// Sums exactly the rows given. A sum that overflows is shown as a dash.
pub fn totals(shown: &[Shown], sep: Separators) -> Totals {
    let items = grouped(u64::try_from(shown.len()).unwrap_or(u64::MAX));
    let volume = shown
        .iter()
        .try_fold(Volume::default(), |sum, row| sum.checked_add(row.volume));
    let volume = volume.map_or_else(
        || "—".to_owned(),
        |volume| format!("{} m³", volume.format_m3()),
    );
    let cost = shown
        .iter()
        .try_fold(Money::ZERO, |sum, row| sum.checked_add(row.cost));
    let cost = cost.map_or_else(|| "—".to_owned(), |cost| fmt::short(cost, sep));
    let profit = shown
        .iter()
        .try_fold(Money::ZERO, |sum, row| sum.checked_add(row.profit));
    let (profit, profit_tone) = profit.map_or_else(
        || ("—".to_owned(), ValueTone::Plain),
        |profit| {
            let tone = if profit < Money::ZERO {
                ValueTone::Bad
            } else {
                ValueTone::Good
            };
            (fmt::short(profit, sep), tone)
        },
    );
    Totals {
        items,
        volume,
        cost,
        profit,
        profit_tone,
    }
}

/// The multibuy text: one line per row with units to move, `name<TAB>units`, no trailing newline.
pub fn multibuy_text(shown: &[Shown]) -> String {
    shown
        .iter()
        .filter(|row| row.units > 0)
        .map(|row| format!("{}\t{}", row.name, row.units))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The first row with units to buy that has no live own buy order and a price to copy.
pub fn next_not_placed(shown: &[Shown]) -> Option<&Shown> {
    shown
        .iter()
        .find(|row| row.units > 0 && !row.placed && row.order_price.is_some())
}

/// The price to paste into the buy window, in plain digits.
pub fn copy_price_text(row: &Shown) -> Option<String> {
    row.order_price.map(Money::to_plain)
}

/// Copies the row's price and reports it in the notices.
fn copy_price(ui: &mut Ui, cx: &mut Shared, row: &Shown) {
    if let (Some(text), Some(price)) = (copy_price_text(row), row.order_price) {
        ui.ctx().copy_text(text);
        cx.notices.push(Notice::info(format!(
            "Copied {} for the buy window.",
            price.format_isk()
        )));
    }
}

/// The footer's number pairs: Items, Volume and Cost, and Profit only when `show_profit`.
fn footer_pairs<'a>(totals: &'a Totals, show_profit: bool) -> Vec<Pair<'a>> {
    let mut pairs = vec![
        Pair {
            label: "Items",
            value: &totals.items,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Volume",
            value: &totals.volume,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Cost",
            value: &totals.cost,
            tone: ValueTone::Plain,
        },
    ];
    if show_profit {
        pairs.push(Pair {
            label: "Profit",
            value: &totals.profit,
            tone: totals.profit_tone,
        });
    }
    pairs
}

/// Draws the footer for the multibuy views: Items, Volume, Cost and, when `show_profit`, Profit
/// of the shown rows, and the Copy multibuy action when at least one row has units.
pub fn multibuy_footer(ui: &mut Ui, cx: &mut Shared, shown: &[Shown], show_profit: bool) {
    let totals = totals(shown, numbers::style(ui.ctx()).separators);
    let pairs = footer_pairs(&totals, show_profit);
    let text = multibuy_text(shown);
    let action = (!text.is_empty()).then_some("Copy multibuy");
    if frame::footer(ui, &cx.style, &pairs, action) {
        let lines = shown.iter().filter(|row| row.units > 0).count();
        ui.ctx().copy_text(text);
        cx.notices
            .push(Notice::info(format!("Copied {lines} lines for multibuy.")));
    }
}

/// Draws the footer for the buy-order views: the same totals and the gold Open next in game action
/// when a character is chosen and a next row exists.
pub fn buy_orders_footer(
    ui: &mut Ui,
    cx: &mut Shared,
    shown: &[Shown],
    character_id: Option<u64>,
    show_profit: bool,
) {
    let totals = totals(shown, numbers::style(ui.ctx()).separators);
    let pairs = footer_pairs(&totals, show_profit);
    let next = character_id.zip(next_not_placed(shown));
    let action = next.map(|_| "Open next in game");
    if frame::footer(ui, &cx.style, &pairs, action)
        && let Some((character_id, row)) = next
    {
        copy_price(ui, cx, row);
        queue_open_next(cx, character_id, row);
    }
}

/// Queues the game's market window for the row on the worker.
fn queue_open_next(cx: &mut Shared, character_id: u64, row: &Shown) {
    let eve = cx.session.eve();
    let notices = Arc::clone(&cx.copy_notices);
    let now = (cx.clock)();
    let type_id = row.type_id;
    let name = row.name.clone();
    let job = move || open_next_on_worker(&eve, character_id, type_id, &name, now, &notices);
    if !cx.worker.run(Box::new(job)) {
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

/// Draws the unstyled Copy price button, enabled when a next row exists. The caller places it.
pub fn copy_price_button(ui: &mut Ui, cx: &mut Shared, shown: &[Shown]) {
    let next = next_not_placed(shown);
    let clicked = kit::add_enabled_button(
        ui,
        &cx.style,
        next.is_some(),
        "Copy price",
        ButtonKind::Plain,
    )
    .clicked();
    if clicked && let Some(row) = next {
        copy_price(ui, cx, row);
    }
}

/// Opens the market details of the item in game and reports a failure in the notices.
fn open_next_on_worker(
    eve: &Arc<Mutex<Box<dyn EveAccess>>>,
    character_id: u64,
    type_id: TypeId,
    name: &str,
    now: i64,
    notices: &Arc<Mutex<Vec<Notice>>>,
) {
    if let Err(error) = lock_eve(eve).open_market(character_id, type_id, now) {
        let mut pending = notices.lock().unwrap_or_else(PoisonError::into_inner);
        pending.push(Notice::error(format!(
            "Could not open {name} in game: {error}"
        )));
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::sync::{Arc, Mutex};

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_core::money::Money;
    use mop_core::volume::Volume;
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::{
        Shown, Totals, copy_price_text, multibuy_footer, multibuy_text, next_not_placed,
        open_next_on_worker, totals,
    };
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::kit::fmt::Separators;
    use crate::kit::frame::ValueTone;
    use crate::selection::Selection;
    use crate::session::{EveAccess, NoEve, Session};
    use crate::status::Level;
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_765_450_923;

    /// A network that never answers; these tests start no reads.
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

    /// A market that never answers; no price is read in these tests.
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
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn money(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn volume(count: i64) -> Volume {
        Volume::from_ten_thousandths(count)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one row's fields in struct order"
    )]
    fn row(
        name: &str,
        type_id: u32,
        units: u64,
        volume: Volume,
        cost: Money,
        profit: Money,
        order_price: Option<Money>,
        placed: bool,
    ) -> Shown {
        Shown {
            name: name.to_owned(),
            type_id,
            units,
            volume,
            cost,
            profit,
            order_price,
            placed,
        }
    }

    fn a() -> Shown {
        row(
            "Tritanium",
            34,
            10_000,
            volume(100_000),
            money("40,000.00"),
            money("12,345.00"),
            Some(money("51,020.00")),
            false,
        )
    }

    fn b() -> Shown {
        row(
            "Pyerite",
            35,
            5_000,
            volume(200_000),
            money("60,000.00"),
            money("-345.00"),
            Some(money("6.00")),
            false,
        )
    }

    fn c() -> Shown {
        row(
            "Mexallon",
            36,
            0,
            volume(999_000_000),
            money("999,999.00"),
            money("999,999.00"),
            Some(money("7.00")),
            true,
        )
    }

    #[test]
    fn totals_sum_only_the_rows_given() {
        let rows = [a(), b(), c()];
        assert_eq!(
            totals(&rows[..2], Separators::CommaDot),
            Totals {
                items: "2".to_owned(),
                volume: "30.00 m³".to_owned(),
                cost: "100,000".to_owned(),
                profit: "12,000".to_owned(),
                profit_tone: ValueTone::Good,
            }
        );
    }

    #[test]
    fn multibuy_text_lists_the_rows_with_units() {
        assert_eq!(
            multibuy_text(&[b(), a(), c()]),
            "Pyerite\t5000\nTritanium\t10000"
        );
        assert_eq!(multibuy_text(&[]), "");
    }

    #[test]
    fn next_not_placed_skips_placed_rows_and_missing_prices() {
        let mut placed = a();
        placed.placed = true;
        let mut missing = b();
        missing.order_price = None;
        let rows = [placed, missing, a()];
        let next = next_not_placed(&rows).expect("a next row");
        assert_eq!(next.type_id, 34);
        assert_eq!(copy_price_text(next).as_deref(), Some("51020"));
    }

    #[test]
    fn opening_on_the_worker_reports_a_failed_character() {
        let eve: Arc<Mutex<Box<dyn EveAccess>>> = Arc::new(Mutex::new(Box::new(NoEve)));
        let notices = Arc::new(Mutex::new(Vec::new()));
        open_next_on_worker(&eve, 9001, 34, "Tritanium", 1_800_000_000, &notices);
        let notices = notices.lock().expect("the notices lock");
        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices[0].text,
            "Could not open Tritanium in game: no character with id 9001 is added"
        );
        assert_eq!(notices[0].level, Level::Error);
    }

    /// The text the clipboard was last given, if any.
    fn copied_text(harness: &Harness<'_, (Shared, Vec<Shown>)>) -> Option<String> {
        harness
            .output()
            .platform_output
            .commands
            .iter()
            .rev()
            .find_map(|command| {
                if let egui::OutputCommand::CopyText(text) = command {
                    Some(text.clone())
                } else {
                    None
                }
            })
    }

    fn footer_harness(shared: Shared, shown: Vec<Shown>) -> Harness<'static, (Shared, Vec<Shown>)> {
        let style = shared.style;
        let ready = std::rc::Rc::new(std::cell::Cell::new(false));
        let ready_out = std::rc::Rc::clone(&ready);
        let mut harness = Harness::builder()
            .with_size(vec2(700.0, 300.0))
            .build_ui_state(
                move |ui, state: &mut (Shared, Vec<Shown>)| {
                    style.apply(ui.ctx());
                    if !ready_out.replace(true) {
                        return;
                    }
                    let (cx, shown) = state;
                    multibuy_footer(ui, cx, shown, true);
                },
                (shared, shown),
            );
        harness.run_steps(2);
        harness
    }

    #[test]
    fn copy_multibuy_copies_the_lines_and_reports_them() {
        let dir = TempDir::new().expect("a temporary directory");
        let empty = footer_harness(shared(&dir), Vec::new());
        assert!(empty.query_by_label("Copy multibuy").is_none());

        let mut harness = footer_harness(shared(&dir), vec![a(), b()]);
        harness.get_by_label("Copy multibuy").click();
        harness.run_steps(1);
        assert_eq!(
            copied_text(&harness).as_deref(),
            Some("Tritanium\t10000\nPyerite\t5000")
        );
        let notices = &harness.state().0.notices;
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].text, "Copied 2 lines for multibuy.");
    }
}
