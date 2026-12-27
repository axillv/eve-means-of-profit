//! The Stockpiles page: the list of stockpiles, what one holds against its targets and the plans'
//! claims, and what is short.

pub(crate) mod build_short;
pub(crate) mod data;
mod edit;
mod hub_needs;
mod import;
mod page;

pub(crate) use data::PageData;
pub(crate) use page::ago;

pub use import::import_file;

use std::collections::BTreeMap;
use std::sync::Arc;

use egui::Ui;
use mop_core::buylist::LinePrice;
use mop_core::industry::{RecipeBook, TypeId};
use mop_core::money::Money;
use mop_core::stock::LocationId;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_market::book::PriceRule;
use mop_sde::{Sde, SdeError};

use crate::Shared;
use crate::build::prices::{Held as PricesHeld, Live, line_price, live};
use crate::build::state::push_error;
use crate::session::Session;

const FIRST_SYSTEM: LocationId = 30_000_000;
const LAST_SYSTEM: LocationId = 32_999_999;
const FIRST_STATION: LocationId = 60_000_000;
const LAST_STATION: LocationId = 63_999_999;

/// The Stockpiles page state: the editor, the jEve import, the plans its button wrote and the
/// page data.
#[derive(Debug, Default)]
pub struct StockpilesPage {
    pub(crate) edit: edit::State,
    pub(crate) import: import::State,
    /// The plan each stockpile's `Build what is short` button wrote this run, by stockpile id.
    /// Never saved.
    pub(crate) built: BTreeMap<i64, i64>,
    /// The plan a click made, for the page to open on Build once this frame is drawn.
    pub(crate) open_plan: Option<i64>,
    /// The game data's recipes, kept from the build they were read for, so the page does not read
    /// the whole book every frame.
    pub(crate) recipes: Arc<RecipeBook>,
    /// The game data build `recipes` was read from, `None` until it is first read.
    pub(crate) recipes_build: Option<u64>,
    /// Everything the page shows, worked out once and kept.
    pub(crate) data: PageData,
}

impl StockpilesPage {
    /// Opens the stockpile editor on `stockpile_id`, keeping it selected.
    pub fn edit(&mut self, stockpile_id: i64, cx: &mut Shared) {
        match cx.store.stockpile(stockpile_id) {
            Ok(Some(_)) => cx.selection.stockpile = Some(stockpile_id),
            Ok(None) => cx.selection.stockpile = None,
            Err(error) => {
                cx.selection.stockpile = None;
                push_error(
                    &mut cx.notices,
                    format!("Could not open the stockpile: {error}"),
                );
            }
        }
        self.edit.open(stockpile_id, cx);
    }

    pub(crate) fn open_import(&mut self) {
        self.import.start();
    }

    /// The game data's recipes, read once per build of the game data and kept. A failed read
    /// leaves the kept book as it was.
    pub(crate) fn recipes(&mut self, sde: &Sde) -> Result<Arc<RecipeBook>, SdeError> {
        let build = sde.build()?.number;
        if self.recipes_build != Some(build) {
            self.recipes = Arc::new(sde.recipe_book()?);
            self.recipes_build = Some(build);
        }
        Ok(Arc::clone(&self.recipes))
    }

    /// Draws the page.
    pub fn show(&mut self, ui: &mut Ui, cx: &mut Shared) {
        page::show(self, ui, cx);
    }

    /// Draws the page's windows once a frame, after the page.
    pub fn show_windows(&mut self, ui: &mut Ui, cx: &mut Shared) {
        self.data.look_up(cx, self.edit.followed());
        self.edit.show(ui, cx, &self.data.needs);
        self.import.show(ui, cx);
    }

    /// How many times the page data was rebuilt.
    pub fn loads(&self) -> u64 {
        self.data.loads
    }
}

/// Where a place is: the system and region of a station or system from the game data, or of a
/// structure from its entry. Anything else has no place.
pub(crate) fn locate(sde: &Sde, session: &Session, place: LocationId) -> Option<(u32, u32)> {
    let system = if (FIRST_SYSTEM..=LAST_SYSTEM).contains(&place) {
        u32::try_from(place).ok()
    } else if (FIRST_STATION..=LAST_STATION).contains(&place) {
        match sde.station(place) {
            Ok(station) => station.map(|station| station.system_id),
            Err(_) => None,
        }
    } else if place >= FIRST_STRUCTURE_ID {
        session
            .structures()
            .get(&place)
            .and_then(|entry| entry.system_id)
    } else {
        None
    };
    let solar = match sde.system(system?) {
        Ok(solar) => solar?,
        Err(_) => return None,
    };
    Some((solar.id, solar.region_id))
}

/// The cost of buying `units` of `type_id` at `rule`: `None` without a full price or for no units.
pub(crate) fn short_value(
    type_id: TypeId,
    units: u64,
    rule: PriceRule,
    held: &PricesHeld,
) -> Option<Money> {
    if units == 0 {
        return None;
    }
    let quote = live(held, type_id, rule);
    match line_price(quote.as_ref(), None, units) {
        Ok(LinePrice::Priced { total, .. }) => Some(total),
        Ok(LinePrice::Thin { .. } | LinePrice::Missing) | Err(_) => None,
    }
}

/// The live price of `type_id` under `rule`, if the file has one.
pub(crate) fn live_price(type_id: TypeId, rule: PriceRule, held: &PricesHeld) -> Option<Live> {
    live(held, type_id, rule)
}

/// A count with thousands grouped, such as `1,250`.
pub(crate) fn count_text(value: u64) -> String {
    i64::try_from(value).map_or_else(|_| value.to_string(), mop_core::format::group_thousands)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_a_station_system_or_a_structure_entry() {
        let dir = tempfile::TempDir::new().expect("a temp folder");
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        mop_sde::import(&source, &db).expect("the fixture imports");
        let sde = Sde::open(&db).expect("the fixture opens");
        let session = Session::new(Box::new(crate::session::NoEve));

        let jita = locate(&sde, &session, 60_003_760).expect("Jita has a system");
        assert_eq!(jita.0, 30_000_142);
        assert_eq!(jita.1, 10_000_002);
        assert_eq!(
            locate(&sde, &session, 30_000_142),
            Some((30_000_142, 10_000_002))
        );
        assert_eq!(locate(&sde, &session, 99), None);
    }
}
