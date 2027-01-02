//! The Markets table card footers: totals for the drawn rows and the actions on them.

use std::sync::{Arc, Mutex, PoisonError};

use egui::{Id, Ui};
use mop_core::freight::{CargoLine, FreightError, RateCard, shared_quote};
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

use super::freight::Freight;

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
    /// The cargo volume of one unit, for the shared freight quote.
    pub unit_volume: Volume,
    /// What one unit costs to buy, without broker fees, for collateral.
    pub unit_value: Money,
    pub cost: Money,
    pub profit: Money,
    /// The row's profit before any freight is charged, or `None` when it is not known.
    pub profit_before_freight: Option<Money>,
    /// Whether the row has units to buy and no sell price to work their profit out from, said
    /// on hovering the footer's Profit.
    pub no_sale_price: bool,
    pub order_price: Option<Money>,
    pub placed: bool,
}

/// The footer's totals over the shown rows, already written in the player's number style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    pub items: String,
    pub volume: String,
    pub cost: String,
    pub freight: String,
    pub freight_tone: ValueTone,
    /// Why the freight is a dash, shown on hover; `None` when freight has a value.
    pub freight_hover: Option<String>,
    pub profit: String,
    pub profit_tone: ValueTone,
    /// How many rows to buy have no sell price, shown on hover over Profit.
    pub profit_hover: Option<String>,
}

/// The footer's Freight pair: the value, its tone and what it takes from the rows' profit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FreightTotal {
    text: String,
    tone: ValueTone,
    hover: Option<String>,
    /// The freight to subtract from the rows' profit before freight; `None` when unknown.
    charge: Option<Money>,
}

/// The egui key the last footer quote is kept under.
fn quote_id() -> Id {
    Id::new("markets footer freight quote")
}

/// Everything a footer's shared quote depends on: the freight and the rows' cargo.
#[derive(Debug, Clone, PartialEq, Eq)]
struct QuoteKey {
    freight: Freight,
    cargo: Vec<CargoLine>,
}

/// The last shared quote, with the key it was worked out from.
#[derive(Clone)]
struct Quoted {
    key: QuoteKey,
    total: Result<Money, FreightError>,
}

/// The index of the Freight pair in the footer: Items, Volume, Cost, Freight.
const FREIGHT_PAIR: usize = 3;
/// The index of the Profit pair, after Freight.
const PROFIT_PAIR: usize = 4;

/// The cargo lines of the shown rows that have units, for a shared freight quote.
fn cargo_lines(shown: &[Shown]) -> Vec<CargoLine> {
    shown
        .iter()
        .filter(|row| row.units > 0)
        .map(|row| CargoLine {
            type_id: row.type_id,
            units: row.units,
            unit_volume: row.unit_volume,
            unit_value: row.unit_value,
        })
        .collect()
}

/// Quotes the shown cargo with `card`, keeping the total until the rows or the freight change.
fn quote_cached(
    ui: &Ui,
    shown: &[Shown],
    freight: &Freight,
    card: &RateCard,
    jumps: u32,
) -> Result<Money, FreightError> {
    let key = QuoteKey {
        freight: freight.clone(),
        cargo: cargo_lines(shown),
    };
    if let Some(cached) = ui.data(|data| data.get_temp::<Quoted>(quote_id()))
        && cached.key == key
    {
        return cached.total;
    }
    let total = shared_quote(card, jumps, &key.cargo).map(|shared| shared.quote.total);
    ui.data_mut(|data| {
        data.insert_temp(
            quote_id(),
            Quoted {
                key,
                total: total.clone(),
            },
        );
    });
    total
}

/// The Freight pair's words and charge for one freight state and its quote.
fn freight_total(
    freight: &Freight,
    quote: Option<Result<Money, FreightError>>,
    sep: Separators,
) -> FreightTotal {
    match freight {
        Freight::NotCounted => FreightTotal {
            text: "Not counted".to_owned(),
            tone: ValueTone::Stale,
            hover: None,
            charge: Some(Money::ZERO),
        },
        Freight::Myself => FreightTotal {
            text: "0".to_owned(),
            tone: ValueTone::Plain,
            hover: None,
            charge: Some(Money::ZERO),
        },
        Freight::Unknown(reason) => FreightTotal {
            text: fmt::MISSING.to_owned(),
            tone: ValueTone::Plain,
            hover: Some(reason.clone()),
            charge: None,
        },
        Freight::Card { .. } => match quote {
            Some(Ok(total)) => FreightTotal {
                text: fmt::short(total, sep),
                tone: ValueTone::Plain,
                hover: None,
                charge: Some(total),
            },
            Some(Err(error)) => FreightTotal {
                text: fmt::MISSING.to_owned(),
                tone: ValueTone::Plain,
                hover: Some(error.to_string()),
                charge: None,
            },
            None => FreightTotal {
                text: fmt::MISSING.to_owned(),
                tone: ValueTone::Plain,
                hover: Some("The freight could not be quoted.".to_owned()),
                charge: None,
            },
        },
    }
}

/// Sums exactly the rows given and quotes their shared freight. A sum or quote that fails is
/// shown as a dash.
pub fn totals(shown: &[Shown], sep: Separators, freight: &Freight) -> Totals {
    let quote = match freight {
        Freight::Card { card, jumps, .. } => {
            Some(shared_quote(card, *jumps, &cargo_lines(shown)).map(|shared| shared.quote.total))
        }
        Freight::NotCounted | Freight::Myself | Freight::Unknown(_) => None,
    };
    totals_of(shown, sep, freight, quote)
}

/// The same totals, quoting the shared freight only when the rows or the freight changed.
fn totals_cached(ui: &Ui, shown: &[Shown], sep: Separators, freight: &Freight) -> Totals {
    let quote = match freight {
        Freight::Card { card, jumps, .. } => Some(quote_cached(ui, shown, freight, card, *jumps)),
        Freight::NotCounted | Freight::Myself | Freight::Unknown(_) => None,
    };
    totals_of(shown, sep, freight, quote)
}

/// The totals from the rows, with the freight quote already worked out.
fn totals_of(
    shown: &[Shown],
    sep: Separators,
    freight: &Freight,
    quote: Option<Result<Money, FreightError>>,
) -> Totals {
    let items = grouped(u64::try_from(shown.len()).unwrap_or(u64::MAX));
    let volume = shown
        .iter()
        .try_fold(Volume::default(), |sum, row| sum.checked_add(row.volume));
    let volume = volume.map_or_else(
        || fmt::MISSING.to_owned(),
        |volume| format!("{} m³", fmt::volume(volume, sep)),
    );
    let cost = shown
        .iter()
        .try_fold(Money::ZERO, |sum, row| sum.checked_add(row.cost));
    let cost = cost.map_or_else(|| fmt::MISSING.to_owned(), |cost| fmt::short(cost, sep));
    let line = freight_total(freight, quote, sep);
    let before = shown.iter().try_fold(Money::ZERO, |sum, row| {
        row.profit_before_freight
            .and_then(|profit| sum.checked_add(profit))
    });
    let profit = match (before, line.charge) {
        (Some(before), Some(charge)) => before.checked_sub(charge),
        _ => None,
    };
    let (profit, profit_tone) = profit.map_or_else(
        || (fmt::MISSING.to_owned(), ValueTone::Plain),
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
        freight: line.text,
        freight_tone: line.tone,
        freight_hover: line.hover,
        profit,
        profit_tone,
        profit_hover: unpriced_text(shown),
    }
}

/// How many rows to buy have no sell price, or `None` when every one has.
fn unpriced_text(shown: &[Shown]) -> Option<String> {
    match shown.iter().filter(|row| row.no_sale_price).count() {
        0 => None,
        1 => Some("1 item to buy has no sell price".to_owned()),
        count => Some(format!("{count} items to buy have no sell price")),
    }
}

/// The footer's one hover: why Freight is a dash, else why Profit is, when Profit is shown.
fn footer_hover(totals: &Totals, show_profit: bool) -> Option<(usize, &str)> {
    let freight = totals
        .freight_hover
        .as_deref()
        .map(|reason| (FREIGHT_PAIR, reason));
    let profit = totals
        .profit_hover
        .as_deref()
        .filter(|_| show_profit)
        .map(|reason| (PROFIT_PAIR, reason));
    freight.or(profit)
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

/// The footer's number pairs: Items, Volume, Cost and Freight, and Profit only when `show_profit`.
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
        Pair {
            label: "Freight",
            value: &totals.freight,
            tone: totals.freight_tone,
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

/// Draws the footer for the multibuy views: Items, Volume, Cost, Freight and, when `show_profit`,
/// Profit of the shown rows after their shared freight, and the Copy multibuy action when at least
/// one row has units.
pub fn multibuy_footer(
    ui: &mut Ui,
    cx: &mut Shared,
    shown: &[Shown],
    show_profit: bool,
    freight: &Freight,
) {
    let sep = numbers::style(ui.ctx()).separators;
    let totals = totals_cached(ui, shown, sep, freight);
    let pairs = footer_pairs(&totals, show_profit);
    let hover = footer_hover(&totals, show_profit);
    let text = multibuy_text(shown);
    let action = (!text.is_empty()).then_some("Copy multibuy");
    if frame::footer_with_hover(ui, &cx.style, &pairs, action, hover) {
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
    freight: &Freight,
) {
    let sep = numbers::style(ui.ctx()).separators;
    let totals = totals_cached(ui, shown, sep, freight);
    let pairs = footer_pairs(&totals, show_profit);
    let hover = footer_hover(&totals, show_profit);
    let next = character_id.zip(next_not_placed(shown));
    let action = next.map(|_| "Open next in game");
    if frame::footer_with_hover(ui, &cx.style, &pairs, action, hover)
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
    use mop_core::money::{Money, Rate};
    use mop_core::volume::Volume;
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::{
        FREIGHT_PAIR, Freight, PROFIT_PAIR, Shown, Totals, copy_price_text, footer_hover,
        multibuy_footer, multibuy_text, next_not_placed, open_next_on_worker, totals,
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
            config_dir: dir.path().to_path_buf(),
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
            unit_volume: Volume::from_ten_thousandths(10_000),
            unit_value: cost,
            cost,
            profit,
            profit_before_freight: Some(profit),
            no_sale_price: false,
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
            totals(&rows[..2], Separators::CommaDot, &Freight::NotCounted),
            Totals {
                items: "2".to_owned(),
                volume: "30 m³".to_owned(),
                cost: "100,000".to_owned(),
                freight: "Not counted".to_owned(),
                freight_tone: ValueTone::Stale,
                freight_hover: None,
                profit: "12,000".to_owned(),
                profit_tone: ValueTone::Good,
                profit_hover: None,
            }
        );
    }

    #[test]
    fn a_row_without_a_sell_price_dashes_profit_and_the_hover_says_how_many() {
        let mut unpriced = a();
        unpriced.profit_before_freight = None;
        unpriced.no_sale_price = true;
        let one = totals(
            &[unpriced.clone(), b()],
            Separators::CommaDot,
            &Freight::NotCounted,
        );
        assert_eq!(one.profit, crate::kit::fmt::MISSING);
        let said = "1 item to buy has no sell price";
        assert_eq!(footer_hover(&one, true), Some((PROFIT_PAIR, said)));
        assert_eq!(footer_hover(&one, false), None);

        let two = totals(
            &[unpriced.clone(), unpriced.clone()],
            Separators::CommaDot,
            &Freight::NotCounted,
        );
        assert_eq!(
            two.profit_hover.as_deref(),
            Some("2 items to buy have no sell price")
        );

        // Freight's own reason is the one shown when freight is a dash too.
        let unknown = Freight::Unknown("no route".to_owned());
        let both = totals(&[unpriced], Separators::CommaDot, &unknown);
        assert_eq!(footer_hover(&both, true), Some((FREIGHT_PAIR, "no route")));

        let priced = totals(&[a(), b()], Separators::CommaDot, &Freight::NotCounted);
        assert_eq!(footer_hover(&priced, true), None);
    }

    #[test]
    fn volume_is_whole_m3_from_a_thousand_and_exact_below() {
        let tenths = Volume::from_ten_thousandths(100_000);
        let mut row = a();
        row.volume = Volume::from_ten_thousandths(278_181_000);
        let whole = totals(&[row], Separators::CommaDot, &Freight::NotCounted);
        assert_eq!(whole.volume, "27,818 m³");
        assert_eq!(whole.cost, "40,000");
        let mut small = a();
        small.volume = tenths;
        let below = totals(&[small], Separators::CommaDot, &Freight::NotCounted);
        assert_eq!(below.volume, "10 m³");
        let mut exact = a();
        exact.volume = Volume::from_ten_thousandths(9_999_999);
        let near = totals(&[exact], Separators::CommaDot, &Freight::NotCounted);
        assert_eq!(near.volume, "999.9999 m³");
    }

    #[test]
    fn the_freight_pair_quotes_the_shared_cargo_once_with_a_minimum() {
        // 10 Hobgoblin II: 5 m³ and 762,300 ISK each = 50 m³ and 7,623,000 ISK.
        // Card: 300 ISK/m³, 1% collateral, 50,000 ISK/jump, 100,000 ISK/contract, 5,000,000 minimum.
        // Volume 300 * 50 = 15,000; collateral 1% of 7,623,000 = 76,230; linear 91,230.
        // One contract, one jump: 91,230 + 50,000 + 100,000 = 241,230, below the minimum,
        // so the shared quote is 5,000,000 ISK.
        // Rows' profit before freight is 1,627,000; after the shared quote it is
        // 1,627,000 - 5,000,000 = -3,373,000, shown in short form as -3.4M.
        let hobgoblin = Shown {
            name: "Hobgoblin II".to_owned(),
            type_id: 587,
            units: 10,
            volume: Volume::parse_decimal("50").expect("a volume"),
            unit_volume: Volume::parse_decimal("5").expect("a volume"),
            unit_value: money("762,300.00"),
            cost: money("7,623,000.00"),
            profit: money("1,535,770.00"),
            profit_before_freight: Some(money("1,627,000.00")),
            no_sale_price: false,
            order_price: None,
            placed: false,
        };
        let card = mop_core::freight::RateCard {
            per_m3: Some(money("300.00")),
            per_jump: Some(money("50,000.00")),
            per_contract: Some(money("100,000.00")),
            collateral: Some(Rate::parse_percent("1").expect("a rate")),
            minimum: Some(money("5,000,000.00")),
            ..mop_core::freight::RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 1,
        };
        let totals = totals(&[hobgoblin], Separators::CommaDot, &freight);
        assert_eq!(totals.freight, "5M");
        assert_eq!(totals.freight_tone, ValueTone::Plain);
        assert_eq!(totals.freight_hover, None);
        assert_eq!(totals.profit, "-3.4M");
        assert_eq!(totals.profit_tone, ValueTone::Bad);
    }

    #[test]
    fn myself_is_zero_and_matches_not_counted_in_profit() {
        let row = a();
        let not_counted = totals(
            std::slice::from_ref(&row),
            Separators::CommaDot,
            &Freight::NotCounted,
        );
        let myself = totals(&[row], Separators::CommaDot, &Freight::Myself);
        assert_eq!(not_counted.freight, "Not counted");
        assert_eq!(not_counted.freight_tone, ValueTone::Stale);
        assert_eq!(myself.freight, "0");
        assert_eq!(myself.freight_tone, ValueTone::Plain);
        assert_eq!(myself.profit, not_counted.profit);
        assert_eq!(myself.profit_tone, not_counted.profit_tone);
        assert_eq!(myself.profit, "12,345");
    }

    #[test]
    fn unknown_freight_is_a_dash_with_its_reason_for_hover() {
        let totals = totals(
            &[a()],
            Separators::CommaDot,
            &Freight::Unknown("No gate route is known between these systems.".to_owned()),
        );
        assert_eq!(totals.freight, "–");
        assert_eq!(totals.freight_tone, ValueTone::Plain);
        assert_eq!(
            totals.freight_hover.as_deref(),
            Some("No gate route is known between these systems.")
        );
        assert_eq!(totals.profit, "–");
        assert_eq!(totals.profit_tone, ValueTone::Plain);
    }

    #[test]
    fn a_quote_that_cannot_carry_an_item_is_a_dash_with_its_reason() {
        // Row a() is Tritanium at 1 m³ a unit, over the card's 0.5 m³ contract limit.
        let card = mop_core::freight::RateCard {
            max_m3: Some(Volume::parse_decimal("0.5").expect("a volume")),
            ..mop_core::freight::RateCard::default()
        };
        let freight = Freight::Card {
            name: "Own rates".to_owned(),
            card,
            jumps: 0,
        };
        let totals = totals(&[a()], Separators::CommaDot, &freight);
        assert_eq!(totals.freight, "–");
        assert!(
            totals
                .freight_hover
                .as_deref()
                .is_some_and(|reason| reason.contains("cannot be carried"))
        );
        assert_eq!(totals.profit, "–");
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
                    multibuy_footer(ui, cx, shown, true, &Freight::NotCounted);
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
