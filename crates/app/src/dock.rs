//! Pages as locked egui_dock layouts. The lock recipe is in the design note (section 5.1): tab bars
//! hidden, tabs not draggable, no close buttons, no tab menus, and the show-tab-bar button kept at
//! size 0. Each panel draws its own header with its name and, when its body has a table, a button
//! that copies the table.

use egui::{
    Align, CornerRadius, Id, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, UiBuilder,
    WidgetText, vec2,
};
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer};
use mop_store::Store;
use mop_store::StoreError;

use crate::Shared;
use crate::assets::AssetsPanel;
use crate::build::BuildPanel;
use crate::characters::CharactersPanel;
use crate::jobs::JobsPanel;
use crate::kit::{self, ButtonKind, SheetHeader, add_small_button};
use crate::net_worth::NetWorthPanel;
use crate::orders::OrdersPanel;
use crate::stockpiles::StockpilesPanel;
use crate::table::{copy_request, has_table, resort_request, rows_moved};
use crate::theme::Style;

/// The Build panels the Panels menu lists. The Item inspector floats outside the dock.
pub const BUILD_PANELS: [BuildPanel; 4] = [
    BuildPanel::Plans,
    BuildPanel::Plan,
    BuildPanel::Steps,
    BuildPanel::BuyList,
];

/// The Assets panels the Panels menu lists. The Item inspector floats outside the dock.
pub const ASSETS_PANELS: [AssetsPanel; 2] = [AssetsPanel::Places, AssetsPanel::Assets];

/// The Net worth panels the Panels menu lists.
pub const NET_WORTH_PANELS: [NetWorthPanel; 3] = [
    NetWorthPanel::NetWorth,
    NetWorthPanel::ByCharacter,
    NetWorthPanel::RightNow,
];

/// The Characters panels the Panels menu lists.
pub const CHARACTERS_PANELS: [CharactersPanel; 2] =
    [CharactersPanel::Characters, CharactersPanel::JeveData];

/// The Stockpiles panels the Panels menu lists. Item is the inspector and is never listed.
pub const STOCKPILES_PANELS: [StockpilesPanel; 2] =
    [StockpilesPanel::Stockpiles, StockpilesPanel::Contents];

/// The Build page: a narrow Plans list on the left; Plan on top, then Steps and Buy list side by
/// side below it.
pub fn build_layout() -> DockState<BuildPanel> {
    let mut dock = DockState::new(vec![BuildPanel::Plans]);
    let surface = dock.main_surface_mut();
    let [_plans, plan] = surface.split_right(NodeIndex::root(), 0.2, vec![BuildPanel::Plan]);
    let [_plan, lower] = surface.split_below(plan, 0.35, vec![BuildPanel::Steps]);
    surface.split_right(lower, 0.5, vec![BuildPanel::BuyList]);
    dock
}

/// The Assets page: Places at 25%, Assets at 75%.
pub fn assets_layout() -> DockState<AssetsPanel> {
    let mut dock = DockState::new(vec![AssetsPanel::Places]);
    let surface = dock.main_surface_mut();
    surface.split_right(NodeIndex::root(), 0.25, vec![AssetsPanel::Assets]);
    dock
}

/// The Net worth page: Net worth on top at 60%, By character and Right now side by side below it.
pub fn net_worth_layout() -> DockState<NetWorthPanel> {
    let mut dock = DockState::new(vec![NetWorthPanel::NetWorth]);
    let surface = dock.main_surface_mut();
    let [_net_worth, lower] =
        surface.split_below(NodeIndex::root(), 0.6, vec![NetWorthPanel::ByCharacter]);
    surface.split_right(lower, 0.5, vec![NetWorthPanel::RightNow]);
    dock
}

/// The Orders page: one panel.
pub fn orders_layout() -> DockState<OrdersPanel> {
    DockState::new(vec![OrdersPanel::Orders])
}

/// The Industry jobs page: one panel.
pub fn jobs_layout() -> DockState<JobsPanel> {
    DockState::new(vec![JobsPanel::IndustryJobs])
}

/// The Characters page: Characters above jEve data.
pub fn characters_layout() -> DockState<CharactersPanel> {
    let mut dock = DockState::new(vec![CharactersPanel::Characters]);
    dock.main_surface_mut()
        .split_below(NodeIndex::root(), 0.5, vec![CharactersPanel::JeveData]);
    dock
}

/// The Stockpiles page: Stockpiles at 25%, Contents at 75%.
pub fn stockpiles_layout() -> DockState<StockpilesPanel> {
    let mut dock = DockState::new(vec![StockpilesPanel::Stockpiles]);
    dock.main_surface_mut()
        .split_right(NodeIndex::root(), 0.25, vec![StockpilesPanel::Contents]);
    dock
}

/// The body of a panel whose page is not built yet. The header already names the panel, so the body
/// shows only the loading text until the saved character data has arrived.
pub fn placeholder(ui: &mut Ui, cx: &Shared) {
    if !cx.session.loaded() {
        ui.label(RichText::new("Loading character data…").color(cx.style.mute));
    }
}

/// Draws a locked page with its Panels menu. `all` is the page's tickable panels in menu order;
/// `title` names a panel. Returns the open panels as their titles joined with commas when a tick
/// changed the page, so the caller can save them, and `None` when no tick happened. A page with
/// fewer than two tickable panels draws no menu.
pub fn show_page<T: Copy + PartialEq>(
    ui: &mut Ui,
    theme: &Style,
    page: &str,
    all: &[T],
    state: &mut DockState<T>,
    title: fn(T) -> &'static str,
    body: impl FnMut(&mut Ui, T),
) -> Option<String> {
    let mut changed = false;
    if all.len() >= 2 {
        // The strip sits on the dock's top edge rather than above it: a row of its own would take
        // height from the panels, and the tables are laid out to fit the window.
        // A compact strip: the panels size their tables to the window, so every point the menu
        // takes from the dock would hide a row.
        ui.push_id(page, |ui| {
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 12.0;
                ui.spacing_mut().button_padding = vec2(6.0, 0.0);
                ui.horizontal(|ui| {
                    ui.menu_button(RichText::new("Panels").size(11.0), |ui| {
                        for &panel in all {
                            let mut open = state.find_tab(&panel).is_some();
                            if ui.checkbox(&mut open, title(panel)).changed()
                                && toggle(state, panel)
                            {
                                changed = true;
                            }
                        }
                    });
                });
            });
        });
    }
    show_locked(ui, theme, state, title, body);
    if changed {
        Some(open_text(state, all, title))
    } else {
        None
    }
}

/// Opens or closes `panel`. Returns whether the page changed; closing the last open tab is
/// refused, so a page never ends up with no panel at all.
fn toggle<T: Copy + PartialEq>(state: &mut DockState<T>, panel: T) -> bool {
    match state.find_tab(&panel) {
        Some(path) => {
            if state.iter_all_tabs().count() <= 1 {
                return false;
            }
            state.remove_tab(path).is_some()
        }
        None => {
            state
                .main_surface_mut()
                .split_right(NodeIndex::root(), 0.5, vec![panel]);
            true
        }
    }
}

/// The panels of `all` that are open, in list order, as their titles joined with commas.
fn open_text<T: Copy + PartialEq>(
    state: &DockState<T>,
    all: &[T],
    title: fn(T) -> &'static str,
) -> String {
    all.iter()
        .filter(|panel| state.find_tab(panel).is_some())
        .map(|&panel| title(panel))
        .collect::<Vec<_>>()
        .join(",")
}

/// Makes the page show the panels named in `text`: closes the listed panels it does not name and
/// opens the named ones that are missing, right of the whole layout at 50%, in list order. Empty
/// parts, names outside `all` and unknown names are ignored; a text with no valid name leaves the
/// page as it is.
fn apply_open<T: Copy + PartialEq>(
    state: &mut DockState<T>,
    text: &str,
    all: &[T],
    title: fn(T) -> &'static str,
) {
    // An empty text closes every listed panel but the last, so the page keeps one panel at
    // least. A text with names that all fail to match is corrupt instead, and leaves the page as
    // it is.
    if text.trim().is_empty() {
        for &panel in all {
            let Some(path) = state.find_tab(&panel) else {
                continue;
            };
            if state.iter_all_tabs().count() > 1 {
                state.remove_tab(path);
            }
        }
        return;
    }
    let named: Vec<T> = text
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .filter_map(|name| all.iter().copied().find(|panel| title(*panel) == name))
        .collect();
    if named.is_empty() {
        return;
    }
    for &panel in all {
        if named.contains(&panel) {
            continue;
        }
        let Some(path) = state.find_tab(&panel) else {
            continue;
        };
        if state.iter_all_tabs().count() > 1 {
            state.remove_tab(path);
        }
    }
    for &panel in all {
        if named.contains(&panel) && state.find_tab(&panel).is_none() {
            state
                .main_surface_mut()
                .split_right(NodeIndex::root(), 0.5, vec![panel]);
        }
    }
}

/// The default layout for `page`, shaped by its saved panel list when there is one. A read error
/// fails the start, and no saved setting means the default layout.
pub fn with_saved<T: Copy + PartialEq>(
    store: &Store,
    page: &str,
    mut state: DockState<T>,
    all: &[T],
    title: fn(T) -> &'static str,
) -> Result<DockState<T>, StoreError> {
    if let Some(text) = store.setting(&format!("panels.{page}"))? {
        apply_open(&mut state, &text, all, title);
    }
    Ok(state)
}

/// Draws a locked page. `title` names a panel; `body` draws the inside of one panel.
pub fn show_locked<T: Copy>(
    ui: &mut Ui,
    theme: &Style,
    state: &mut DockState<T>,
    title: fn(T) -> &'static str,
    body: impl FnMut(&mut Ui, T),
) {
    for (_, node) in state.iter_all_nodes_mut() {
        // A node with one panel hides its tab bar; a node with several keeps it so its tabs can be picked.
        if let Some(leaf) = node.get_leaf_mut() {
            leaf.tab_bar_hidden = leaf.tabs.len() == 1;
        }
    }
    let mut viewer = Locked { theme, title, body };
    DockArea::new(state)
        .style(style(ui, theme))
        .hidable_tab_bars(true)
        .draggable_tabs(false)
        .show_close_buttons(false)
        .show_leaf_close_all_buttons(false)
        .show_leaf_collapse_buttons(false)
        .tab_context_menus(false)
        .show_inside(ui, &mut viewer);
}

/// Draws a panel's card header: the title row and its line, one point in from the tab body's 1 px
/// outline, so the panel starts where a `kit::sheet` body does. `right` draws the header's buttons
/// at the right end; the row lays them out right to left, so the first one added sits rightmost.
fn panel_header(ui: &mut Ui, theme: &Style, title: &str, right: impl FnOnce(&mut Ui)) {
    let spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    // The tab body paints its outline inside its rect, so the header content starts under it and
    // one point in from either side. The row and its line then end 40 points below the panel's
    // top edge, the same as the stroke, row and line of a sheet card.
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.sizes.sheet_header + 2.0),
        Sense::hover(),
    );
    let mut header = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                rect.min + vec2(1.0, 1.0),
                rect.max - vec2(1.0, 0.0),
            ))
            .layout(Layout::top_down(Align::Min)),
    );
    header.spacing_mut().item_spacing.y = 0.0;
    kit::sheet_header(
        &mut header,
        theme,
        SheetHeader { title, count: None },
        right,
    );
    ui.spacing_mut().item_spacing.y = spacing;
}

/// The text of the re-sort button: how many rows moved since the table kept its order.
fn resort_label(moved: usize) -> String {
    if moved == 1 {
        "Re-sort (1 row moved)".to_owned()
    } else {
        format!("Re-sort ({moved} rows moved)")
    }
}

/// The egui_dock style with the lock recipe applied on top of the egui look.
fn style(ui: &Ui, theme: &Style) -> egui_dock::Style {
    let mut style = egui_dock::Style::from_egui(ui.style());
    style.buttons.show_tab_bar_size = 0.0;
    style.buttons.show_tab_bar_hover_expand = 0.0;
    // The pages draw their own headers, so the tab body needs no padding of its own; the Panels
    // strip above the dock takes that room without shrinking the tables.
    style.tab.tab_body.inner_margin = Margin::ZERO;
    style.tab.tab_body.corner_radius = CornerRadius::same(theme.radius);
    // Every panel is a card: the panel fill inside a one point outline, on the page's background.
    style.tab.tab_body.bg_fill = theme.panel;
    style.tab.tab_body.stroke = Stroke::new(1.0, theme.line);
    // The gaps between cards show the page, and light up in the line colour while they are used.
    style.separator.width = theme.sizes.sheet_gap;
    style.separator.color_idle = theme.bg;
    style.separator.color_hovered = theme.line;
    style.separator.color_dragged = theme.line;
    style
}

struct Locked<'a, T, B> {
    theme: &'a Style,
    title: fn(T) -> &'static str,
    body: B,
}

impl<T: Copy, B: FnMut(&mut Ui, T)> TabViewer for Locked<'_, T, B> {
    type Tab = T;

    fn id(&mut self, tab: &mut T) -> Id {
        Id::new((self.title)(*tab))
    }

    fn title(&mut self, tab: &mut T) -> WidgetText {
        (self.title)(*tab).into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut T) {
        let id = self.id(tab);
        let title = (self.title)(*tab);
        let theme = self.theme;
        panel_header(ui, theme, title, |ui| table_buttons(ui, theme, id));
        panel_body(ui, id, |ui| (self.body)(ui, *tab));
    }
}

/// Draws the buttons a panel's title row shows for its table: the re-sort button when rows moved,
/// then Copy table. `id` is the panel's id, the one its table was given. The row lays them out right
/// to left, so Copy table sits rightmost. Nothing is drawn for a panel without a table.
pub fn table_buttons(ui: &mut Ui, theme: &Style, id: Id) {
    // The flag was set by the body on the previous frame, so it says whether the panel had a table
    // then.
    let table_shown = ui
        .data(|data| data.get_temp::<bool>(has_table(id)))
        .unwrap_or(false);
    // The table wrote these on the previous frame, so they say what it showed then.
    let moved = ui
        .data(|data| data.get_temp::<usize>(rows_moved(id)))
        .unwrap_or(0);
    if table_shown && moved > 0 {
        let label = resort_label(moved);
        if add_small_button(ui, theme, &label, ButtonKind::Plain).clicked() {
            ui.data_mut(|data| data.insert_temp(resort_request(id), true));
        }
    }
    if table_shown
        && add_small_button(ui, theme, "Copy table", ButtonKind::Plain)
            .on_hover_text("Copies this table for a spreadsheet (tab-separated).")
            .clicked()
    {
        ui.data_mut(|data| data.insert_temp(copy_request(id), true));
    }
}

/// Draws a panel's body after its title row's [`table_buttons`]: clears last frame's table flags so
/// a panel whose table stops showing loses its buttons, draws the body, then drops any request no
/// table took.
pub fn panel_body(ui: &mut Ui, id: Id, body: impl FnOnce(&mut Ui)) {
    ui.data_mut(|data| data.remove_temp::<bool>(has_table(id)));
    ui.data_mut(|data| data.remove_temp::<usize>(rows_moved(id)));
    body(ui);
    // A copy asked for on a panel with no table is dropped, not kept for a table shown later.
    ui.data_mut(|data| data.remove_temp::<bool>(copy_request(id)));
    // The table clears this itself in the same frame; a body with no table leaves it dropped.
    ui.data_mut(|data| data.remove_temp::<bool>(resort_request(id)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;
    use egui_dock::Node;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use std::cell::RefCell;
    use std::rc::Rc;
    use tempfile::TempDir;

    fn store(dir: &TempDir) -> Store {
        Store::open(&dir.path().join("user.sqlite"), 0)
            .expect("the store opens")
            .store
    }

    fn tabs<T: Copy>(state: &DockState<T>) -> Vec<T> {
        state.iter_all_tabs().map(|(_, tab)| *tab).collect()
    }

    #[test]
    fn a_saved_build_list_closes_the_panels_it_does_not_name() {
        let mut dock = build_layout();
        apply_open(
            &mut dock,
            "Plans,Buy list",
            &BUILD_PANELS,
            BuildPanel::title,
        );
        assert_eq!(
            tabs(&dock),
            [BuildPanel::Plans, BuildPanel::BuyList],
            "only the named panels stay open"
        );
        apply_open(
            &mut dock,
            "Plans,Buy list,Item,Foo",
            &BUILD_PANELS,
            BuildPanel::title,
        );
        assert_eq!(
            tabs(&dock),
            [BuildPanel::Plans, BuildPanel::BuyList],
            "Item is not a dock panel and Foo is unknown, so neither changes the page"
        );
    }

    #[test]
    fn toggling_a_panel_off_removes_it_and_a_page_never_empties() {
        let mut dock = build_layout();
        assert!(toggle(&mut dock, BuildPanel::BuyList), "Buy list closes");
        let open = tabs(&dock);
        assert_eq!(open.len(), 3, "three tabs are left");
        assert!(!open.contains(&BuildPanel::BuyList), "Buy list is gone");

        let mut orders = DockState::new(vec![OrdersPanel::Orders]);
        assert!(
            !toggle(&mut orders, OrdersPanel::Orders),
            "the last tab stays"
        );
        assert_eq!(tabs(&orders), [OrdersPanel::Orders]);
    }

    #[test]
    fn characters_tick_off_and_on_again_right_of_the_layout_at_half() {
        let mut dock = characters_layout();
        assert!(
            toggle(&mut dock, CharactersPanel::JeveData),
            "jEve data closes"
        );
        assert_eq!(
            tabs(&dock),
            [CharactersPanel::Characters],
            "one tab is left"
        );

        assert!(
            toggle(&mut dock, CharactersPanel::JeveData),
            "jEve data opens"
        );
        assert_eq!(
            tabs(&dock),
            [CharactersPanel::Characters, CharactersPanel::JeveData],
            "both tabs are back"
        );
        assert_eq!(
            open_text(&dock, &CHARACTERS_PANELS, CharactersPanel::title),
            "Characters,jEve data"
        );
        match dock.main_surface().root_node() {
            Some(Node::Horizontal(split)) => assert_eq!(split.fraction, 0.5),
            _ => panic!("the opened panel splits the whole layout at half"),
        }
    }

    #[test]
    fn with_saved_reads_the_page_panel_list_and_keeps_the_default_without_one() {
        let dir = TempDir::new().expect("a temp folder");
        let mut store = store(&dir);
        store
            .set_setting("panels.characters", "Characters")
            .expect("the panel list saves");

        let saved = with_saved(
            &store,
            "characters",
            characters_layout(),
            &CHARACTERS_PANELS,
            CharactersPanel::title,
        )
        .expect("the panel list reads");
        assert_eq!(tabs(&saved), [CharactersPanel::Characters]);

        let default = with_saved(
            &store,
            "build",
            build_layout(),
            &BUILD_PANELS,
            BuildPanel::title,
        )
        .expect("no setting is not an error");
        assert_eq!(
            tabs(&default),
            [
                BuildPanel::Plans,
                BuildPanel::Plan,
                BuildPanel::Steps,
                BuildPanel::BuyList,
            ],
            "without a setting the page keeps its default layout"
        );

        store
            .set_setting("panels.build", "Plans,Pasted stock,Plan,Steps,Buy list")
            .expect("an old panel list saves");
        let old = with_saved(
            &store,
            "build",
            build_layout(),
            &BUILD_PANELS,
            BuildPanel::title,
        )
        .expect("the old panel list reads");
        assert_eq!(
            tabs(&old),
            [
                BuildPanel::Plans,
                BuildPanel::Plan,
                BuildPanel::Steps,
                BuildPanel::BuyList,
            ],
            "a saved Pasted stock closes nothing"
        );
    }

    #[test]
    fn the_build_layout_holds_four_tabs_in_order_with_its_fractions() {
        let dock = build_layout();
        assert_eq!(
            tabs(&dock),
            [
                BuildPanel::Plans,
                BuildPanel::Plan,
                BuildPanel::Steps,
                BuildPanel::BuyList,
            ]
        );
        let tree = dock.main_surface();
        let Node::Horizontal(root) = &tree[NodeIndex::root()] else {
            panic!("the Plans list splits the root horizontally");
        };
        assert_eq!(root.fraction, 0.2);
        let plan = NodeIndex::root().right();
        let Node::Vertical(split) = &tree[plan] else {
            panic!("Plan sits above Steps and Buy list");
        };
        assert_eq!(split.fraction, 0.35);
        let Node::Horizontal(lower) = &tree[plan.right()] else {
            panic!("Steps and Buy list split below Plan");
        };
        assert_eq!(lower.fraction, 0.5);
    }

    #[test]
    fn closing_the_last_panel_is_refused_and_an_empty_list_keeps_one() {
        let mut dock = build_layout();
        for panel in [BuildPanel::Plans, BuildPanel::Plan, BuildPanel::BuyList] {
            assert!(toggle(&mut dock, panel), "{} closes", panel.title());
        }
        assert_eq!(
            tabs(&dock),
            [BuildPanel::Steps],
            "the last panel stays open"
        );
        assert!(
            !toggle(&mut dock, BuildPanel::Steps),
            "the last tab cannot close"
        );
        assert_eq!(
            open_text(&dock, &BUILD_PANELS, BuildPanel::title),
            "Steps",
            "the remaining panel is the saved list"
        );

        let dir = TempDir::new().expect("a temp folder");
        let mut store = store(&dir);
        store
            .set_setting("panels.build", "")
            .expect("the empty panel list saves");
        let saved = with_saved(
            &store,
            "build",
            build_layout(),
            &BUILD_PANELS,
            BuildPanel::title,
        )
        .expect("the empty panel list reads");
        assert_eq!(
            tabs(&saved),
            [BuildPanel::BuyList],
            "an empty list closes panels until one is left"
        );
    }

    #[test]
    fn a_saved_text_holds_only_the_pages_own_titles() {
        let mut dock = characters_layout();
        apply_open(
            &mut dock,
            "Characters,Item,Foo,Buy list,, jEve data ",
            &CHARACTERS_PANELS,
            CharactersPanel::title,
        );
        assert_eq!(
            open_text(&dock, &CHARACTERS_PANELS, CharactersPanel::title),
            "Characters,jEve data",
            "names outside the page and empty parts are ignored"
        );
    }

    #[test]
    fn a_name_with_no_match_leaves_the_page_alone() {
        let mut dock = characters_layout();
        apply_open(
            &mut dock,
            " , Foo,",
            &CHARACTERS_PANELS,
            CharactersPanel::title,
        );
        assert_eq!(
            tabs(&dock),
            [CharactersPanel::Characters, CharactersPanel::JeveData],
            "a corrupt list does not empty the page"
        );
    }

    /// Every panel a page's menu lists is in its layout once, in menu order.
    fn each_page_lists_each_panel_once<T: Copy + PartialEq + std::fmt::Debug>(
        laid_out: &DockState<T>,
        listed: &[T],
        title: fn(T) -> &'static str,
    ) {
        assert!(!listed.is_empty(), "a docked page lists its panels");
        let panels = tabs(laid_out);
        assert_eq!(
            panels,
            listed.to_vec(),
            "the layout opens the menu's panels"
        );
        assert_eq!(panels.len(), listed.len(), "each listed panel opens once");
        for panel in listed {
            let count = panels.iter().filter(|open| **open == *panel).count();
            assert_eq!(count, 1, "{} appears {count} times", title(*panel));
        }
        let mut titles: Vec<&str> = listed.iter().map(|panel| title(*panel)).collect();
        let open_titles: Vec<&str> = panels.iter().map(|panel| title(*panel)).collect();
        assert_eq!(open_titles, titles, "the layout's titles follow the menu's");
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), listed.len(), "the menu's titles differ");
    }

    #[test]
    fn the_build_page_lists_each_panel_once() {
        let layout = build_layout();
        assert_eq!(tabs(&layout).len(), BUILD_PANELS.len());
        each_page_lists_each_panel_once(&layout, &BUILD_PANELS, BuildPanel::title);
    }

    #[test]
    fn the_assets_page_lists_each_panel_once() {
        let layout = assets_layout();
        assert_eq!(tabs(&layout).len(), ASSETS_PANELS.len());
        each_page_lists_each_panel_once(&layout, &ASSETS_PANELS, AssetsPanel::title);
    }

    #[test]
    fn the_net_worth_page_lists_each_panel_once() {
        let layout = net_worth_layout();
        assert_eq!(tabs(&layout).len(), NET_WORTH_PANELS.len());
        each_page_lists_each_panel_once(&layout, &NET_WORTH_PANELS, NetWorthPanel::title);
    }

    #[test]
    fn the_characters_page_lists_each_panel_once() {
        let layout = characters_layout();
        assert_eq!(tabs(&layout).len(), CHARACTERS_PANELS.len());
        each_page_lists_each_panel_once(&layout, &CHARACTERS_PANELS, CharactersPanel::title);
    }

    #[test]
    fn the_stockpiles_page_lists_each_panel_once() {
        let layout = stockpiles_layout();
        assert_eq!(tabs(&layout).len(), STOCKPILES_PANELS.len());
        each_page_lists_each_panel_once(&layout, &STOCKPILES_PANELS, StockpilesPanel::title);
    }

    /// A locked page whose only panel has a table, so its header shows the table buttons. The body
    /// says the panel has a table and draws the table's first row.
    fn table_harness() -> Harness<'static, DockState<BuildPanel>> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(800.0, 600.0))
            .build_ui_state(
                move |ui, dock: &mut DockState<BuildPanel>| {
                    style.apply(ui.ctx());
                    show_locked(ui, &style, dock, BuildPanel::title, |ui, panel| {
                        let id = Id::new(BuildPanel::title(panel));
                        ui.data_mut(|data| data.insert_temp(has_table(id), true));
                        ui.label("first row");
                    });
                },
                DockState::new(vec![BuildPanel::BuyList]),
            )
    }

    #[test]
    fn a_panel_is_a_card_on_the_page_background() {
        let theme = Style::eve_dense();
        let drawn = Rc::new(RefCell::new(None));
        let out = Rc::clone(&drawn);
        let mut harness = Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                *out.borrow_mut() = Some(style(ui, &theme));
            });
        harness.run_steps(1);
        let drawn = drawn.borrow();
        let drawn = drawn.as_ref().expect("the dock style is drawn");
        assert_eq!(drawn.tab.tab_body.bg_fill, theme.panel);
        assert_eq!(
            drawn.tab.tab_body.stroke,
            Stroke::new(1.0, theme.line),
            "the card has a one point outline"
        );
        assert_eq!(
            drawn.tab.tab_body.corner_radius,
            CornerRadius::same(theme.radius)
        );
        assert_eq!(drawn.tab.tab_body.inner_margin, Margin::ZERO);
        assert_eq!(drawn.separator.width, 10.0);
        assert_eq!(
            drawn.separator.color_idle, theme.bg,
            "the gaps show the page"
        );
        assert_eq!(drawn.separator.color_hovered, theme.line);
        assert_eq!(drawn.separator.color_dragged, theme.line);
    }

    #[test]
    fn a_locked_panel_header_has_its_title_and_small_buttons_in_a_card_row() {
        let mut harness = table_harness();
        harness.run_steps(3);

        let title = harness.get_by_label("Buy list").rect();
        let copy = harness.get_by_label("Copy table").rect();
        assert_eq!(copy.height(), 24.0, "Copy table is a small button");
        assert!(
            copy.left() > title.right(),
            "Copy table sits at the right end of the title row"
        );

        let top = harness
            .state()
            .iter_leaves()
            .next()
            .map(|(_, leaf)| leaf.rect.top())
            .expect("the page has one panel");
        assert_eq!(
            harness.get_by_label("first row").rect().top(),
            top + 40.0,
            "the table starts under the card's stroke, title row and line"
        );
    }
}
