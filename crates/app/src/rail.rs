//! The rail on the left: one entry per shipped page, grouped by what the player does. The entry on
//! show carries an amber bar.

use egui::{
    Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, TextStyle, Ui, WidgetInfo,
    WidgetType, vec2,
};
use egui_phosphor::regular;

use crate::theme::Style;

/// Empty space above and below a line between groups.
const GROUP_SPACE: f32 = 7.0;

/// The rail's inner margin: 10 above the first entry and 8 at each side.
const RAIL_MARGIN: egui::Margin = egui::Margin {
    left: 8,
    right: 8,
    top: 10,
    bottom: 0,
};

/// The space between an entry's left edge and its icon.
const ENTRY_PAD: f32 = 10.0;

/// The space between an entry's icon and its label.
const ENTRY_GAP: f32 = 10.0;

/// The space between two entries.
pub(crate) const ENTRY_SPACE: f32 = 2.0;

/// The width of the selected entry's bar on its left edge.
const SELECTED_BAR: f32 = 3.0;

/// The rail's page groups, top to bottom, with a divider between each pair of groups.
const GROUPS: [&[Page]; 3] = [
    &[Page::Markets, Page::Orders, Page::Contracts, Page::Wallet],
    &[Page::Stockpiles, Page::Assets, Page::NetWorth],
    &[Page::Build, Page::Jobs],
];

/// The pages anchored to the bottom of the rail, top to bottom.
const BOTTOM: [Page; 2] = [Page::Characters, Page::Setup];

/// The rail's page groups, top to bottom, with a divider between each pair of groups.
pub(crate) fn groups() -> &'static [&'static [Page]] {
    &GROUPS
}

/// The pages anchored to the bottom of the rail, top to bottom.
pub(crate) fn bottom() -> &'static [Page] {
    &BOTTOM
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Today,
    Markets,
    WhatToBuild,
    Build,
    Stockpiles,
    Assets,
    NetWorth,
    Orders,
    Contracts,
    Wallet,
    Jobs,
    Characters,
    Setup,
}

impl Page {
    pub const ALL: [Page; 13] = [
        Page::Today,
        Page::Markets,
        Page::WhatToBuild,
        Page::Build,
        Page::Stockpiles,
        Page::Jobs,
        Page::Orders,
        Page::Contracts,
        Page::Wallet,
        Page::Assets,
        Page::NetWorth,
        Page::Characters,
        Page::Setup,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Markets => "Markets",
            Self::WhatToBuild => "What to build",
            Self::Build => "Build",
            Self::Stockpiles => "Stockpiles",
            Self::Assets => "Assets",
            Self::NetWorth => "Net worth",
            Self::Orders => "Orders",
            Self::Contracts => "Contracts",
            Self::Wallet => "Wallet",
            Self::Jobs => "Jobs",
            Self::Characters => "Characters",
            Self::Setup => "Settings",
        }
    }

    /// The full page title, shown on hover when it differs from the label.
    pub fn title(self) -> &'static str {
        match self {
            Self::WhatToBuild => "What could I build?",
            Self::Today
            | Self::Markets
            | Self::Build
            | Self::Stockpiles
            | Self::Assets
            | Self::NetWorth
            | Self::Orders
            | Self::Contracts
            | Self::Wallet
            | Self::Jobs
            | Self::Characters
            | Self::Setup => self.label(),
        }
    }

    /// The name the page is saved under. It must not change: a saved name outlives an update.
    pub(crate) fn saved_name(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Markets => "markets",
            Self::WhatToBuild => "what-to-build",
            Self::Build => "build",
            Self::Stockpiles => "stockpiles",
            Self::Assets => "assets",
            Self::NetWorth => "net-worth",
            Self::Orders => "orders",
            Self::Contracts => "contracts",
            Self::Wallet => "wallet",
            Self::Jobs => "jobs",
            Self::Characters => "characters",
            Self::Setup => "settings",
        }
    }

    /// The page a start opens on, given the name the last run saved. Markets when none was saved,
    /// or when the name is unknown or its page has no entry on the rail.
    pub(crate) fn at_start(saved: Option<&str>) -> Self {
        groups()
            .iter()
            .copied()
            .flatten()
            .chain(bottom())
            .copied()
            .find(|page| Some(page.saved_name()) == saved)
            .unwrap_or(Self::Markets)
    }

    /// The icon that sits before the label.
    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Today => regular::SUN,
            Self::Markets => regular::SHOPPING_CART,
            Self::WhatToBuild => regular::COMPASS,
            Self::Build => regular::HAMMER,
            Self::Stockpiles => regular::STACK,
            Self::Assets => regular::PACKAGE,
            Self::NetWorth => regular::CHART_LINE_UP,
            Self::Orders => regular::STOREFRONT,
            Self::Contracts => regular::FILE_TEXT,
            Self::Wallet => regular::WALLET,
            Self::Jobs => regular::CLOCK,
            Self::Characters => regular::USERS,
            Self::Setup => regular::GEAR,
        }
    }
}

/// The width of `text` at the Button text size.
fn text_width(ui: &Ui, text: &str) -> f32 {
    let font = TextStyle::Button.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
        .size()
        .x
}

/// The fill and text colour of a rail entry: the dark amber tint on the page on show, the row
/// colour on hover, and grey text on the panel otherwise.
pub(crate) fn entry_colors(style: &Style, selected: bool, hovered: bool) -> (Color32, Color32) {
    if selected {
        (style.sel, style.text)
    } else if hovered {
        (style.row, style.text)
    } else {
        (Color32::TRANSPARENT, style.mute)
    }
}

/// Paints the page on show's mark: a thin amber bar on the left edge of `rect`, with the entry's
/// left corners rounded.
pub(crate) fn selected_bar(ui: &Ui, style: &Style, rect: Rect) {
    let bar = Rect::from_min_size(rect.min, vec2(SELECTED_BAR, rect.height()));
    let corners = CornerRadius {
        nw: style.control_radius,
        sw: style.control_radius,
        ne: 0,
        se: 0,
    };
    ui.painter().rect_filled(bar, corners, style.accent);
}

/// Breaks `label` into at most two rows, only at its spaces, filling each row greedily at the
/// Button text size. A single word wider than `width` stays whole.
pub(crate) fn label_rows(ui: &Ui, label: &str, width: f32) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for word in label.split(' ') {
        if rows.len() < 2
            && let Some(last) = rows.last_mut()
        {
            let joined = format!("{last} {word}");
            if text_width(ui, &joined) <= width {
                *last = joined;
                continue;
            }
        }
        if rows.len() == 2 {
            if let Some(last) = rows.last_mut() {
                last.push(' ');
                last.push_str(word);
            }
        } else {
            rows.push(word.to_owned());
        }
    }
    rows
}

/// The sizes every entry of one rail shares.
#[derive(Clone, Copy)]
struct Metrics {
    content_width: f32,
    label_width: f32,
    icons_only: bool,
}

/// Draws the rail. A click on an entry makes it the page on show.
pub fn show(ui: &mut Ui, style: &Style, page: &mut Page) {
    page_rail(ui, style, page, false);
}

/// Draws the rail, with either each entry's icon and label or, when `icons_only`, the icon alone
/// and the label as hover text.
pub fn show_with(ui: &mut Ui, style: &Style, page: &mut Page, icons_only: bool) {
    page_rail(ui, style, page, icons_only);
}

/// Draws the rail for `page` alone; a click on a page entry changes `page`.
fn page_rail(ui: &mut Ui, style: &Style, page: &mut Page, icons_only: bool) {
    // A page asked for by an empty state takes effect next frame, since the rail draws first.
    if let Some(next) = crate::empty::take(ui.ctx()) {
        *page = next;
    }
    layouts_rail(ui, style, page, icons_only);
}

/// Draws the rail with one entry per page, either labelled or, when `icons_only`, as icons with
/// hover text.
fn layouts_rail(ui: &mut Ui, style: &Style, page: &mut Page, icons_only: bool) {
    let width = if icons_only {
        style.rail_narrow
    } else {
        style.rail_width
    };
    let content_width = width - RAIL_MARGIN.sum().x;
    let metrics = Metrics {
        content_width,
        label_width: (content_width - ENTRY_PAD - style.sizes.rail_icon - ENTRY_GAP).max(0.0),
        icons_only,
    };
    let mut clicked = None;
    egui::Panel::left("rail")
        .exact_size(width)
        .resizable(false)
        .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(RAIL_MARGIN))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = ENTRY_SPACE;
            if icons_only {
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    clicked = entries(ui, style, *page, metrics);
                });
            } else {
                clicked = entries(ui, style, *page, metrics);
            }
        });
    if let Some(next) = clicked {
        *page = next;
    }
}

/// Draws the line between groups, with space above and below.
fn divider(ui: &mut Ui, style: &Style) {
    ui.add_space(GROUP_SPACE);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        line.x_range(),
        line.center().y,
        Stroke::new(1.0, style.line),
    );
    ui.add_space(GROUP_SPACE);
}

/// Draws one rail entry, with the page on show's bar when it is selected, and returns its
/// response.
fn entry_button(
    ui: &mut Ui,
    style: &Style,
    metrics: Metrics,
    icon: &str,
    label: &str,
    hover: &str,
    selected: bool,
) -> egui::Response {
    let size = vec2(metrics.content_width, style.sizes.rail_row);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let (fill, text) = entry_colors(style, selected, response.hovered());
    let painter = ui.painter();
    painter.rect_filled(rect, style.control_radius, fill);
    let icon_font = FontId::proportional(style.sizes.rail_icon);
    if metrics.icons_only {
        painter.text(rect.center(), Align2::CENTER_CENTER, icon, icon_font, text);
    } else {
        painter.text(
            egui::pos2(rect.left() + ENTRY_PAD, rect.center().y),
            Align2::LEFT_CENTER,
            icon,
            icon_font,
            text,
        );
        let label_x = rect.left() + ENTRY_PAD + style.sizes.rail_icon + ENTRY_GAP;
        let rows = label_rows(ui, label, metrics.label_width).join("\n");
        let galley = painter.layout(
            rows,
            TextStyle::Body.resolve(ui.style()),
            text,
            metrics.label_width,
        );
        let label_y = rect.center().y - galley.size().y / 2.0;
        painter.galley(egui::pos2(label_x, label_y), galley, text);
    }
    if selected {
        selected_bar(ui, style, rect);
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    if metrics.icons_only || hover != label {
        response.on_hover_text(hover)
    } else {
        response
    }
}

/// The height the top groups take with the space between them, including the space after the
/// last entry.
fn top_height(style: &Style) -> f32 {
    let mut height = 0.0;
    for group in groups() {
        for _ in *group {
            height += style.sizes.rail_row + ENTRY_SPACE;
        }
    }
    for _ in 1..groups().len() {
        height += 2.0 * GROUP_SPACE + 1.0 + ENTRY_SPACE;
    }
    height
}

/// The height the bottom pages take with the space between them.
fn bottom_height(style: &Style) -> f32 {
    let mut height = 0.0;
    for index in 0..bottom().len() {
        if index > 0 {
            height += ENTRY_SPACE;
        }
        height += style.sizes.rail_row;
    }
    height
}

/// Draws one entry per rail page in [`groups`] order with a line between groups, then the pages
/// in [`bottom`]. When everything fits the layout is the rail's own; otherwise the entries sit in
/// a vertical scroll area that keeps the rail within its room. Returns the page clicked, if any.
fn entries(ui: &mut Ui, style: &Style, page: Page, metrics: Metrics) -> Option<Page> {
    if top_height(style) + bottom_height(style) <= ui.available_height() {
        fitted_entries(ui, style, page, metrics)
    } else {
        scroll_entries(ui, style, page, metrics)
    }
}

/// Draws the entries with the bottom pages anchored to the panel's bottom.
fn fitted_entries(ui: &mut Ui, style: &Style, page: Page, metrics: Metrics) -> Option<Page> {
    let mut clicked = None;
    for (index, group) in groups().iter().enumerate() {
        if index > 0 {
            divider(ui, style);
        }
        for &entry in *group {
            let response = entry_button(
                ui,
                style,
                metrics,
                entry.icon(),
                entry.label(),
                entry.title(),
                page == entry,
            );
            if response.clicked() {
                clicked = Some(entry);
            }
        }
    }
    let align = if metrics.icons_only {
        egui::Align::Center
    } else {
        egui::Align::LEFT
    };
    ui.with_layout(egui::Layout::bottom_up(align), |ui| {
        ui.spacing_mut().item_spacing.y = ENTRY_SPACE;
        for &entry in bottom().iter().rev() {
            let response = entry_button(
                ui,
                style,
                metrics,
                entry.icon(),
                entry.label(),
                entry.title(),
                page == entry,
            );
            if response.clicked() {
                clicked = Some(entry);
            }
        }
    });
    clicked
}

/// Draws the entries in a vertical scroll area, with every page reachable by wheel or scroll bar.
fn scroll_entries(ui: &mut Ui, style: &Style, page: Page, metrics: Metrics) -> Option<Page> {
    let mut clicked = None;
    let bottom_block = bottom_height(style);
    // A thin bar shows when the entries are taller than the room and takes no width.
    let mut scroll = ui.spacing().scroll;
    scroll.floating_allocated_width = 0.0;
    scroll.dormant_handle_opacity = 1.0;
    scroll.active_handle_opacity = 1.0;
    scroll.dormant_background_opacity = 0.0;
    ui.spacing_mut().scroll = scroll;
    egui::ScrollArea::vertical()
        .id_salt("rail scroll")
        .auto_shrink([true, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = ENTRY_SPACE;
            ui.set_min_width(metrics.content_width);
            ui.set_max_width(metrics.content_width);
            for (index, group) in groups().iter().enumerate() {
                if index > 0 {
                    divider(ui, style);
                }
                for &entry in *group {
                    let response = entry_button(
                        ui,
                        style,
                        metrics,
                        entry.icon(),
                        entry.label(),
                        entry.title(),
                        page == entry,
                    );
                    if response.clicked() {
                        clicked = Some(entry);
                    }
                }
            }
            let bottom_top = ui.max_rect().bottom() - bottom_block;
            let room = bottom_top - ui.cursor().top();
            if room > 0.0 {
                ui.add_space(room);
            }
            for &entry in bottom() {
                let response = entry_button(
                    ui,
                    style,
                    metrics,
                    entry.icon(),
                    entry.label(),
                    entry.title(),
                    page == entry,
                );
                if response.clicked() {
                    clicked = Some(entry);
                }
            }
        });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    /// A harness of the rail with `page` on show.
    fn rail(page: Page, icons_only: bool) -> Harness<'static, Page> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(400.0, 900.0))
            .build_ui_state(
                move |ui, page: &mut Page| {
                    style.apply(ui.ctx());
                    show_with(ui, &style, page, icons_only);
                },
                page,
            )
    }

    /// The pages the rail lists, top to bottom.
    fn rail_pages() -> Vec<Page> {
        groups()
            .iter()
            .flat_map(|group| group.iter().copied())
            .chain(bottom().iter().copied())
            .collect()
    }

    #[test]
    fn a_start_opens_only_on_a_page_the_rail_shows() {
        for page in Page::ALL {
            let opened = if HIDDEN.contains(&page) {
                Page::Markets
            } else {
                page
            };
            assert_eq!(Page::at_start(Some(page.saved_name())), opened);
        }
        assert_eq!(Page::at_start(None), Page::Markets);
        assert_eq!(Page::at_start(Some("no such page")), Page::Markets);
    }

    /// The pages the rail hides.
    const HIDDEN: [Page; 2] = [Page::Today, Page::WhatToBuild];

    /// The horizontal divider lines' y positions, top to bottom.
    fn divider_ys(harness: &Harness<'_, Page>) -> Vec<f32> {
        fn collect(shape: &egui::Shape, ys: &mut Vec<f32>) {
            if let egui::Shape::Vec(shapes) = shape {
                for shape in shapes {
                    collect(shape, ys);
                }
            }
            if let egui::Shape::LineSegment { points, .. } = shape
                && near(points[0].y, points[1].y)
            {
                ys.push(points[0].y);
            }
        }
        let mut ys = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, &mut ys);
        }
        ys.sort_by(|a, b| a.total_cmp(b));
        ys
    }

    /// Whether two lengths are the same to within a fraction of a pixel.
    fn near(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 0.01
    }

    /// The rects painted with `fill`, the rail's selected bar among them.
    fn filled_rects(harness: &Harness<'_, Page>, fill: Color32) -> Vec<Rect> {
        fn collect(shape: &egui::Shape, fill: Color32, rects: &mut Vec<Rect>) {
            if let egui::Shape::Vec(shapes) = shape {
                for shape in shapes {
                    collect(shape, fill, rects);
                }
            }
            if let egui::Shape::Rect(rect) = shape
                && rect.fill == fill
            {
                rects.push(rect.rect);
            }
        }
        let mut rects = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, fill, &mut rects);
        }
        rects
    }

    #[test]
    fn entry_colors_mark_the_page_on_show_and_the_entry_under_the_pointer() {
        let style = Style::eve_dense();
        assert_eq!(entry_colors(&style, true, false), (style.sel, style.text));
        assert_eq!(entry_colors(&style, true, true), (style.sel, style.text));
        assert_eq!(entry_colors(&style, false, true), (style.row, style.text));
        assert_eq!(
            entry_colors(&style, false, false),
            (Color32::TRANSPARENT, style.mute)
        );
    }

    #[test]
    fn a_rail_entry_is_34_tall_and_156_wide() {
        let mut harness = rail(Page::Orders, false);
        harness.run_steps(2);
        let rect = harness.get_by_label(Page::Orders.label()).rect();
        assert!(near(rect.height(), 34.0), "{} tall", rect.height());
        assert!(near(rect.width(), 156.0), "{} wide", rect.width());
    }

    #[test]
    fn the_page_on_show_has_a_thin_amber_bar_on_the_left_of_its_entry() {
        let style = Style::eve_dense();
        let mut shown = rail(Page::Orders, false);
        shown.run_steps(2);
        let entry = shown.get_by_label(Page::Orders.label()).rect();
        let bars = filled_rects(&shown, style.accent);
        assert_eq!(bars.len(), 1, "one amber bar on the rail");
        let bar = bars[0];
        assert!(near(bar.width(), 3.0), "{} wide", bar.width());
        assert!(near(bar.height(), 34.0), "{} tall", bar.height());
        assert!(near(bar.left(), entry.left()), "on the entry's left edge");
        assert!(near(bar.top(), entry.top()), "on the entry's top edge");

        let mut other = rail(Page::Markets, false);
        other.run_steps(2);
        let orders_entry = other.get_by_label(Page::Orders.label()).rect();
        assert!(
            !filled_rects(&other, style.accent)
                .iter()
                .any(|bar| near(bar.top(), orders_entry.top())),
            "Orders has no amber bar while Markets is on show"
        );
    }

    #[test]
    fn a_full_label_fits_the_entry_on_one_row() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            assert_eq!(label_rows(ui, "What to build", 118.0), ["What to build"]);
            assert_eq!(label_rows(ui, "Industry jobs", 118.0), ["Industry jobs"]);
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn a_label_wraps_only_between_words_and_at_most_twice() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            let industry = text_width(ui, "Industry");
            assert_eq!(
                label_rows(ui, "Industry jobs", industry + 2.0),
                ["Industry", "jobs"]
            );
            assert_eq!(label_rows(ui, "Industry jobs", 500.0), ["Industry jobs"]);
            assert_eq!(label_rows(ui, "Characters", 10.0), ["Characters"]);
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn the_rail_holds_one_entry_per_rail_page() {
        let mut harness = rail(Page::Markets, false);
        harness.run_steps(2);
        for page in rail_pages() {
            assert_eq!(
                harness.query_all_by_label(page.label()).count(),
                1,
                "one entry for {}",
                page.label()
            );
        }
        for page in HIDDEN {
            assert_eq!(
                harness.query_all_by_label(page.label()).count(),
                0,
                "no entry for {}",
                page.label()
            );
        }
        for label in [
            "Layout",
            "Rename…",
            "Copy layout",
            "Save to file…",
            "Delete…",
        ] {
            assert!(
                harness.query_by_label(label).is_none(),
                "no menu item {label}"
            );
        }
    }

    #[test]
    fn the_rail_orders_pages_in_groups_with_bottom_items_anchored_in_both_modes() {
        let style = Style::eve_dense();
        for icons_only in [false, true] {
            let mut harness = rail(Page::Markets, icons_only);
            harness.run_steps(2);
            let pages = rail_pages();
            let rects: Vec<Rect> = pages
                .iter()
                .map(|page| harness.get_by_label(page.label()).rect())
                .collect();
            for pair in rects.windows(2) {
                assert!(
                    pair[1].top() > pair[0].bottom(),
                    "each rail entry is below the one before it"
                );
            }
            for page in HIDDEN {
                assert!(
                    harness.query_by_label(page.label()).is_none(),
                    "{} has no rail entry",
                    page.label()
                );
            }
            let lines = divider_ys(&harness);
            assert_eq!(lines.len(), 2, "two group dividers");
            let order = harness.get_by_label(Page::Orders.label()).rect();
            let stockpiles = harness.get_by_label(Page::Stockpiles.label()).rect();
            let net_worth = harness.get_by_label(Page::NetWorth.label()).rect();
            let jobs = harness.get_by_label(Page::Jobs.label()).rect();
            assert!(lines[0] > order.bottom() && lines[0] < stockpiles.top());
            assert!(lines[1] > net_worth.bottom() && lines[1] < jobs.top());

            let ordinary = pages
                .windows(2)
                .map(|pair| {
                    let above = harness.get_by_label(pair[0].label()).rect();
                    let below = harness.get_by_label(pair[1].label()).rect();
                    below.top() - above.bottom()
                })
                .fold(f32::MAX, f32::min);
            let settings = harness.get_by_label(Page::Setup.label()).rect();
            let characters = harness.get_by_label(Page::Characters.label()).rect();
            assert!(
                settings.bottom() > harness.ctx.content_rect().bottom() - style.sizes.rail_row,
                "Settings sits at the bottom of the rail"
            );
            let group_gap = stockpiles.top() - order.bottom();
            assert!(
                characters.top() - jobs.bottom() > group_gap + style.sizes.rail_row,
                "the bottom items are pushed down away from Jobs"
            );
            assert!(
                near(settings.top() - characters.bottom(), ordinary),
                "the bottom entries keep the ordinary gap"
            );
        }
    }

    #[test]
    fn clicking_each_rail_page_changes_to_it_and_hidden_pages_have_no_entry() {
        for icons_only in [false, true] {
            let mut harness = rail(Page::Today, icons_only);
            harness.run_steps(2);
            for page in HIDDEN {
                assert!(
                    harness.query_by_label(page.label()).is_none(),
                    "{} has no rail entry",
                    page.label()
                );
            }
            for page in rail_pages() {
                harness.get_by_label(page.label()).click();
                harness.run();
                assert_eq!(*harness.state(), page, "{} is shown", page.label());
            }
        }
    }

    #[test]
    fn the_icons_only_rail_draws_the_same_groups_and_bottom_as_labelled() {
        let mut labelled = rail(Page::Orders, false);
        labelled.run_steps(2);
        let mut icons = rail(Page::Orders, true);
        icons.run_steps(2);
        let labelled_lines = divider_ys(&labelled);
        let icon_lines = divider_ys(&icons);
        assert_eq!(labelled_lines.len(), icon_lines.len(), "same dividers");
        for (left, right) in labelled_lines.iter().zip(&icon_lines) {
            assert!(near(*left, *right), "divider at the same height");
        }
        for page in rail_pages() {
            let wide = labelled.get_by_label(page.label()).rect();
            let narrow = icons.get_by_label(page.label()).rect();
            assert!(
                near(wide.top(), narrow.top()),
                "{} has the same top",
                page.label()
            );
            assert!(
                near(wide.bottom(), narrow.bottom()),
                "{} has the same bottom",
                page.label()
            );
        }
    }
}
