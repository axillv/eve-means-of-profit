//! The Asset exceptions card: price rules for one item, a group or a category. They apply to
//! assets and net worth only, never to a plan's Build prices.

use egui::{Align, Id, Layout, RichText, Ui};
use egui_phosphor::regular::X;
use mop_core::money::Money;
use mop_market::book::PriceRule;
use mop_sde::{Sde, SdeError};
use mop_store::settings::{RuleTarget, RuleValue};

use super::parts::{self, button_card, mute};
use super::price_rule::rule_name;
use crate::Shared;
use crate::build::inputs::PRICE_RULES;
use crate::kit::cards::{dialog_footer, form_rows, table_card};
use crate::kit::controls::{choices, text_input};
use crate::kit::fmt::{self, Separators};
use crate::kit::marks::icon_button;
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_button, add_enabled_button};
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row};
use crate::theme::{Style, space, text};

const NO_EXCEPTIONS: &str = "No exceptions";
const NO_DATA: &str = "Load the game data to add rules.";
const BAD_PRICE: &str = "Type a price in ISK.";
const NEGATIVE: &str = "A fixed price cannot be negative.";
const FIXED: &str = "Fixed";
/// The most rule rows the table shows before it scrolls.
const TABLE_ROWS: usize = 8;
/// Width of the form's dropdowns and fields, in points.
const FIELD: f32 = 220.0;

/// What a new rule is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    Item,
    Group,
    Category,
}

impl Scope {
    const ALL: [Self; 3] = [Self::Item, Self::Group, Self::Category];

    fn label(self) -> &'static str {
        match self {
            Self::Item => "Item",
            Self::Group => "Group",
            Self::Category => "Category",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Group => "group",
            Self::Category => "category",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Item => 0,
            Self::Group => 1,
            Self::Category => 2,
        }
    }

    fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// How a new rule prices its target: a market statistic, or a typed fixed price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Market(PriceRule),
    Fixed,
}

impl Default for Choice {
    fn default() -> Self {
        Self::Market(PriceRule::SellFivePercent)
    }
}

/// One saved rule as the table shows it.
#[derive(Debug, Clone)]
struct RuleEntry {
    target: RuleTarget,
    name: String,
    kind: &'static str,
    value: RuleValue,
}

/// The new-rule form while it is open.
#[derive(Debug)]
struct Form {
    scope: Scope,
    picked: Option<(u32, String)>,
    name: String,
    search: parts::Search,
    choice: Choice,
    fixed: String,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            scope: Scope::Item,
            picked: None,
            name: String::new(),
            search: parts::Search::default(),
            choice: Choice::default(),
            fixed: String::new(),
        }
    }
}

/// What the panel keeps between frames.
#[derive(Debug, Default)]
pub(super) struct Panel {
    tried: bool,
    entries: Vec<RuleEntry>,
    error: Option<String>,
    form: Option<Form>,
}

impl Panel {
    /// Reads the store again the next time the section draws. An open form stays as typed.
    pub(super) fn refresh(&mut self) {
        self.tried = false;
        self.entries.clear();
        self.error = None;
    }
}

/// What the new-rule card asks for this frame.
enum FormResult {
    None,
    Cancel,
    Saved,
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    if !panel.tried {
        load(panel, cx);
    }
    ui.add_space(space::M);
    let style = cx.style;
    let density = cx.density;
    let mut remove = None;
    let add = button_card(ui, &style, "Asset exceptions", Some("+ Rule"), |ui| {
        if let Some(error) = &panel.error {
            ui.add_space(space::M);
            ui.horizontal(|ui| {
                ui.add_space(space::L);
                ui.label(
                    RichText::new(error.as_str())
                        .font(text::BODY.font())
                        .color(style.neg),
                );
            });
            ui.add_space(space::M);
            return;
        }
        if panel.entries.is_empty() {
            ui.add_space(space::M);
            ui.horizontal(|ui| {
                ui.add_space(space::L);
                mute(ui, &style, NO_EXCEPTIONS);
            });
            ui.add_space(space::M);
            return;
        }
        let sep = numbers::style(ui.ctx()).separators;
        let rows: Vec<Row> = panel
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| rule_row(index, entry, sep))
            .collect();
        let entries = &panel.entries;
        let mut draw_cell = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            if column != "remove" {
                return false;
            }
            let Some(entry) = usize::try_from(key)
                .ok()
                .and_then(|index| entries.get(index))
            else {
                return false;
            };
            let name = format!("Remove {}", entry.name);
            let clicked = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    icon_button(ui, &style, X, &name)
                })
                .inner
                .clicked();
            if clicked {
                remove = Some(entry.target);
            }
            true
        };
        Table::new(Id::new("Asset exceptions"), &columns())
            .in_card()
            .fit_rows(TABLE_ROWS)
            .show_with(ui, &style, density, &rows, None, &mut draw_cell);
    });
    if add {
        panel.form = Some(Form::default());
    }
    if let Some(target) = remove {
        remove_rule(panel, cx, target);
        ui.ctx().request_repaint();
    }
    let mut closed = false;
    let mut saved = false;
    if let Some(form) = panel.form.as_mut() {
        ui.add_space(space::M);
        match new_rule_card(form, ui, cx) {
            FormResult::None => {}
            FormResult::Cancel => closed = true,
            FormResult::Saved => {
                closed = true;
                saved = true;
            }
        }
    }
    if closed {
        panel.form = None;
    }
    if saved {
        load(panel, cx);
        ui.ctx().request_repaint();
    }
}

/// Reads the rules once, named from the game data. A failure shows in the card.
fn load(panel: &mut Panel, cx: &mut Shared) {
    panel.tried = true;
    let now = (cx.clock)();
    match cx.store.price_rules_at(now) {
        Ok(rules) => {
            panel.error = None;
            panel.entries = rules
                .iter()
                .map(|(target, value)| entry_of(*target, *value, cx.sde.as_ref()))
                .collect();
        }
        Err(error) => {
            panel.error = Some(format!("Could not read the rules: {error}"));
        }
    }
}

/// One saved rule with its game data name and kind word.
fn entry_of(target: RuleTarget, value: RuleValue, sde: Option<&Sde>) -> RuleEntry {
    RuleEntry {
        target,
        name: target_display(target, target_name(sde, target).as_deref()),
        kind: kind_label(target),
        value,
    }
}

/// The name the game data has for a rule's target, if it has one.
fn target_name(sde: Option<&Sde>, target: RuleTarget) -> Option<String> {
    let sde = sde?;
    let name = match target {
        RuleTarget::Item(id) => sde.item(id).ok().flatten().map(|item| item.name),
        RuleTarget::Group(id) => sde.group_name(id).ok().flatten(),
        RuleTarget::Category(id) => sde.category_name(id).ok().flatten(),
    };
    name.filter(|name| !name.is_empty())
}

/// The word the Kind column shows.
fn kind_label(target: RuleTarget) -> &'static str {
    match target {
        RuleTarget::Item(_) => "Item",
        RuleTarget::Group(_) => "Group",
        RuleTarget::Category(_) => "Category",
    }
}

/// What a rule applies to, named from the game data or by its kind and id.
fn target_display(target: RuleTarget, name: Option<&str>) -> String {
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    match target {
        RuleTarget::Item(id) => format!("Item {id}"),
        RuleTarget::Group(id) => format!("Group {id}"),
        RuleTarget::Category(id) => format!("Category {id}"),
    }
}

/// The price a rule sets: a fixed price in ISK, or the rule's name.
fn price_text(value: RuleValue, sep: Separators) -> String {
    match value {
        RuleValue::Market(rule) => rule_name(rule).to_owned(),
        RuleValue::Fixed(price) => format!("{} ISK", fmt::isk(price, sep)),
    }
}

fn rule_row(index: usize, entry: &RuleEntry, sep: Separators) -> Row {
    Row {
        key: u64::try_from(index).unwrap_or_default(),
        depth: 0,
        cells: vec![
            Cell::text(entry.name.as_str()),
            Cell::text(entry.kind),
            Cell::text(price_text(entry.value, sep)),
            Cell::text(""),
        ],
    }
}

fn columns() -> Vec<Column> {
    vec![
        column("applies", "Applies to", 240.0),
        column("kind", "Kind", 120.0),
        column("price", "Price", 231.0),
        column("remove", "", 37.0),
    ]
}

fn column(id: &'static str, label: &str, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind: ColumnKind::Text,
        width,
    }
}

/// Removes one rule and reads the rest again. A failure becomes a notice and the table stays.
fn remove_rule(panel: &mut Panel, cx: &mut Shared, target: RuleTarget) {
    let now = (cx.clock)();
    match cx.store.set_price_rule(target, None, now) {
        Ok(()) => load(panel, cx),
        Err(error) => cx
            .notices
            .push(Notice::error(format!("Could not save the rule: {error}"))),
    }
}

/// The new-rule card: Kind, Applies to, Price, and a fixed price field when Fixed is chosen.
fn new_rule_card(form: &mut Form, ui: &mut Ui, cx: &mut Shared) -> FormResult {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let mut result = FormResult::None;
    table_card(
        ui,
        &style,
        |ui| {
            ui.label(
                RichText::new("New rule")
                    .font(text::TITLE.font())
                    .color(style.text),
            );
        },
        |_ui| {},
        |ui| {
            form_rows(ui, &style, |rows| {
                form_rows_for(rows, &style, form, cx, sep);
            });
            dialog_footer(
                ui,
                &style,
                |_ui| {},
                |ui| {
                    let ready = form_ready(form, sep);
                    if add_enabled_button(ui, &style, ready, "Save", ButtonKind::Primary).clicked()
                    {
                        result = save_form(form, cx, sep);
                    }
                    if add_button(ui, &style, "Cancel", ButtonKind::Plain).clicked() {
                        result = FormResult::Cancel;
                    }
                },
            );
        },
    );
    result
}

/// The form rows of the new-rule card.
fn form_rows_for(
    rows: &mut crate::kit::cards::FormRows<'_>,
    style: &Style,
    form: &mut Form,
    cx: &Shared,
    sep: Separators,
) {
    let mut scope_pick = None;
    rows.narrow("Kind", |ui| {
        let labels = Scope::ALL.map(Scope::label);
        if let Some(index) = choices(ui, style, &labels, form.scope.index())
            && let Some(scope) = Scope::from_index(index)
            && scope != form.scope
        {
            scope_pick = Some(scope);
        }
    });
    if let Some(scope) = scope_pick {
        form.scope = scope;
        form.picked = None;
        form.name.clear();
        form.search = parts::Search::default();
    }
    rows.narrow("Applies to", |ui| match form.scope {
        Scope::Item => {
            let shown = form.picked.as_ref().map_or("", |(_, name)| name.as_str());
            let picked = item_search(ui, style, shown, &mut form.search, cx);
            if let Some((id, name)) = picked {
                form.picked = Some((id, name));
            }
        }
        Scope::Group | Scope::Category => {
            text_input(ui, style, &mut form.name, "Applies to", FIELD, Align::Min);
        }
    });
    let options: Vec<(Choice, String)> = PRICE_RULES
        .into_iter()
        .map(|rule| (Choice::Market(rule), rule_name(rule).to_owned()))
        .chain(std::iter::once((Choice::Fixed, FIXED.to_owned())))
        .collect();
    rows.narrow("Price", |ui| {
        if let Some(picked) =
            parts::dropdown(ui, style, "Price", FIELD, Some(form.choice), "", &options)
        {
            form.choice = picked;
        }
    });
    if form.choice == Choice::Fixed {
        let error = fixed_error(&form.fixed, sep);
        parts::number_row(rows, style, "ISK", &mut form.fixed, "", error.as_deref());
    }
}

/// The Applies to search for an item: the item search over the game data, at most ten names.
fn item_search(
    ui: &mut Ui,
    style: &Style,
    shown: &str,
    search: &mut parts::Search,
    cx: &Shared,
) -> Option<(u32, String)> {
    let sde = cx.sde.as_ref();
    let mut find = |query: &str| -> Result<Vec<(u32, String)>, String> {
        let Some(sde) = sde else {
            return Err(NO_DATA.to_owned());
        };
        let ids = sde
            .search(query, 10)
            .map_err(|error| format!("Could not search the game data: {error}"))?;
        let mut found = Vec::new();
        for id in ids {
            let item = sde
                .item(id)
                .map_err(|error| format!("Could not read the game data: {error}"))?;
            if let Some(item) = item {
                found.push((item.type_id, item.name));
            }
        }
        Ok(found)
    };
    parts::search_dropdown(ui, style, "Applies to", FIELD, shown, search, &mut find)
}

/// The fixed price in ISK when it is readable and not negative.
fn fixed_price(text: &str, sep: Separators) -> Result<Money, String> {
    let typed = fmt::typed(text, sep);
    let price = Money::parse_isk(typed.trim()).map_err(|_error| BAD_PRICE.to_owned())?;
    if price < Money::ZERO {
        return Err(NEGATIVE.to_owned());
    }
    Ok(price)
}

/// The error beside a fixed price field: none while the field is empty, else what is wrong.
fn fixed_error(text: &str, sep: Separators) -> Option<String> {
    if fmt::typed(text, sep).trim().is_empty() {
        return None;
    }
    fixed_price(text, sep).err()
}

/// The rule value the form's Price choice asks for.
fn rule_value(choice: Choice, fixed: &str, sep: Separators) -> Result<RuleValue, String> {
    match choice {
        Choice::Market(rule) => Ok(RuleValue::Market(rule)),
        Choice::Fixed => fixed_price(fixed, sep).map(RuleValue::Fixed),
    }
}

/// Builds the rule the form describes. A missing target names what the scope looked for; a
/// fixed price must parse and not be negative.
pub fn build_rule(
    target: Option<RuleTarget>,
    name: &str,
    scope: Scope,
    price: Choice,
    fixed: &str,
    sep: Separators,
) -> Result<(RuleTarget, RuleValue), String> {
    let Some(target) = target else {
        let name = name.trim();
        return Err(match scope {
            Scope::Item => format!("No item called \"{name}\"."),
            Scope::Group => format!("No group called \"{name}\"."),
            Scope::Category => format!("No category called \"{name}\"."),
        });
    };
    let value = rule_value(price, fixed, sep)?;
    Ok((target, value))
}

/// Whether Save can be pressed: a target is chosen or named, and a fixed price reads.
fn form_ready(form: &Form, sep: Separators) -> bool {
    let has_target = match form.scope {
        Scope::Item => form.picked.is_some(),
        Scope::Group | Scope::Category => !form.name.trim().is_empty(),
    };
    let has_price = match form.choice {
        Choice::Market(_) => true,
        Choice::Fixed => fixed_price(&form.fixed, sep).is_ok(),
    };
    has_target && has_price
}

/// Saves the new rule, replacing any rule the same target already has.
fn save_form(form: &mut Form, cx: &mut Shared, sep: Separators) -> FormResult {
    let target = match form.scope {
        Scope::Item => form.picked.as_ref().map(|(id, _)| RuleTarget::Item(*id)),
        Scope::Group | Scope::Category => {
            let name = form.name.trim().to_owned();
            lookup_target(cx, form.scope, &name)
        }
    };
    let Some(target) = target else {
        if form.scope == Scope::Item {
            cx.notices.push(Notice::error("Pick an item.".to_owned()));
        }
        return FormResult::None;
    };
    let (target, value) =
        match build_rule(Some(target), "", form.scope, form.choice, &form.fixed, sep) {
            Ok(built) => built,
            Err(error) => {
                cx.notices.push(Notice::error(error));
                return FormResult::None;
            }
        };
    let now = (cx.clock)();
    match cx.store.set_price_rule(target, Some(value), now) {
        Ok(()) => FormResult::Saved,
        Err(error) => {
            cx.notices
                .push(Notice::error(format!("Could not save the rule: {error}")));
            FormResult::None
        }
    }
}

/// Looks a named group or category up in the game data, reporting what failed when it is absent.
fn lookup_target(cx: &mut Shared, scope: Scope, name: &str) -> Option<RuleTarget> {
    let found: Result<Option<RuleTarget>, SdeError> = match cx.sde.as_ref() {
        Some(sde) => match scope {
            Scope::Item => sde
                .find_exact(name)
                .map(|found| found.map(RuleTarget::Item)),
            Scope::Group => sde
                .find_group(name)
                .map(|found| found.map(RuleTarget::Group)),
            Scope::Category => sde
                .find_category(name)
                .map(|found| found.map(RuleTarget::Category)),
        },
        None => {
            cx.notices.push(Notice::error(
                "Could not read the game data: the game data is not loaded.".to_owned(),
            ));
            return None;
        }
    };
    match found {
        Ok(Some(target)) => Some(target),
        Ok(None) => {
            cx.notices.push(Notice::error(format!(
                "No {} called \"{name}\".",
                scope.noun()
            )));
            None
        }
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the game data: {error}"
            )));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use mop_core::money::Money;
    use mop_market::book::PriceRule;
    use mop_store::settings::{RuleTarget, RuleValue};

    use super::{
        BAD_PRICE, Choice, NEGATIVE, Scope, Separators, build_rule, fixed_price, kind_label,
        price_text, rule_value, target_display,
    };

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a price")
    }

    #[test]
    fn a_rule_value_prices_as_the_rule_name_or_fixed_isk() {
        assert_eq!(
            price_text(
                RuleValue::Market(PriceRule::BuyFivePercent),
                Separators::CommaDot
            ),
            "Forge buy 5%"
        );
        assert_eq!(
            price_text(RuleValue::Fixed(isk("4.00")), Separators::CommaDot),
            "4.00 ISK"
        );
        assert_eq!(
            price_text(RuleValue::Fixed(isk("0.00")), Separators::CommaDot),
            "0.00 ISK"
        );
        assert_eq!(
            price_text(RuleValue::Fixed(isk("1234.50")), Separators::DotComma),
            "1.234,50 ISK"
        );
    }

    #[test]
    fn a_rule_target_reads_with_its_game_data_name_or_its_kind_and_id() {
        let named = |target, name| target_display(target, Some(name));
        assert_eq!(
            named(RuleTarget::Item(11_551), "Capital Armor Plate"),
            "Capital Armor Plate"
        );
        assert_eq!(named(RuleTarget::Group(18), "Mineral"), "Mineral");
        assert_eq!(named(RuleTarget::Category(4), "Material"), "Material");
        assert_eq!(target_display(RuleTarget::Item(11_551), None), "Item 11551");
        assert_eq!(target_display(RuleTarget::Group(18), None), "Group 18");
        assert_eq!(target_display(RuleTarget::Category(4), None), "Category 4");
        assert_eq!(target_display(RuleTarget::Group(18), Some("")), "Group 18");
        assert_eq!(kind_label(RuleTarget::Item(34)), "Item");
        assert_eq!(kind_label(RuleTarget::Group(18)), "Group");
        assert_eq!(kind_label(RuleTarget::Category(4)), "Category");
    }

    #[test]
    fn a_built_rule_keeps_its_target_and_price() {
        let sep = Separators::CommaDot;
        assert_eq!(
            build_rule(
                Some(RuleTarget::Item(11_551)),
                "Capital Armor Plate",
                Scope::Item,
                Choice::Fixed,
                "29,000,000",
                sep,
            ),
            Ok((
                RuleTarget::Item(11_551),
                RuleValue::Fixed(isk("29,000,000"))
            ))
        );
        assert_eq!(
            rule_value(Choice::Market(PriceRule::BuyFivePercent), "", sep),
            Ok(RuleValue::Market(PriceRule::BuyFivePercent))
        );
        assert_eq!(
            build_rule(
                Some(RuleTarget::Group(18)),
                "Mineral",
                Scope::Group,
                Choice::Market(PriceRule::BuyFivePercent),
                "",
                sep,
            ),
            Ok((
                RuleTarget::Group(18),
                RuleValue::Market(PriceRule::BuyFivePercent)
            ))
        );
        assert_eq!(
            build_rule(
                Some(RuleTarget::Category(4)),
                "Material",
                Scope::Category,
                Choice::Market(PriceRule::SellMedian),
                "",
                sep,
            ),
            Ok((
                RuleTarget::Category(4),
                RuleValue::Market(PriceRule::SellMedian)
            ))
        );
    }

    #[test]
    fn a_missing_target_names_what_the_scope_looked_for() {
        let sep = Separators::CommaDot;
        assert_eq!(
            build_rule(
                None,
                "Capital Armr Plate",
                Scope::Item,
                Choice::Fixed,
                "abc",
                sep
            ),
            Err("No item called \"Capital Armr Plate\".".to_owned())
        );
        assert_eq!(
            build_rule(None, "Minrel", Scope::Group, Choice::Fixed, "abc", sep),
            Err("No group called \"Minrel\".".to_owned())
        );
        assert_eq!(
            build_rule(None, "Matrial", Scope::Category, Choice::Fixed, "abc", sep),
            Err("No category called \"Matrial\".".to_owned())
        );
    }

    #[test]
    fn a_fixed_price_must_be_a_number_and_not_negative() {
        let sep = Separators::CommaDot;
        assert_eq!(fixed_price("abc", sep), Err(BAD_PRICE.to_owned()));
        assert_eq!(fixed_price("", sep), Err(BAD_PRICE.to_owned()));
        assert_eq!(fixed_price("-5", sep), Err(NEGATIVE.to_owned()));
        assert_eq!(fixed_price("4.00", sep), Ok(isk("4.00")));
        assert_eq!(fixed_price("0", sep), Ok(Money::ZERO));
        let target = Some(RuleTarget::Item(11_551));
        assert_eq!(
            build_rule(
                target,
                "Capital Armor Plate",
                Scope::Item,
                Choice::Fixed,
                "abc",
                sep
            ),
            Err(BAD_PRICE.to_owned())
        );
        assert_eq!(
            build_rule(
                target,
                "Capital Armor Plate",
                Scope::Item,
                Choice::Fixed,
                "-5",
                sep
            ),
            Err(NEGATIVE.to_owned())
        );
    }

    #[test]
    fn the_choice_lists_fixed_after_the_eight_market_rules() {
        let names: Vec<&str> = super::PRICE_RULES
            .into_iter()
            .map(super::rule_name)
            .collect();
        assert_eq!(names.len(), 8);
        assert_eq!(names.first().copied(), Some("Forge sell 5%"));
        assert_eq!(names.last().copied(), Some("Forge buy median"));
        assert_eq!(super::FIXED, "Fixed");
        assert_eq!(
            Choice::default(),
            Choice::Market(PriceRule::SellFivePercent)
        );
        assert_eq!(Scope::from_index(0), Some(Scope::Item));
        assert_eq!(Scope::from_index(1), Some(Scope::Group));
        assert_eq!(Scope::from_index(2), Some(Scope::Category));
        assert_eq!(Scope::from_index(3), None);
    }
}
