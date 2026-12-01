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
const ENTRY_SPACE: f32 = 2.0;

/// The width of the selected entry's bar on its left edge.
const SELECTED_BAR: f32 = 3.0;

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
    Jobs,
    Characters,
    Setup,
}

impl Page {
    pub const ALL: [Page; 11] = [
        Page::Today,
        Page::Markets,
        Page::WhatToBuild,
        Page::Build,
        Page::Stockpiles,
        Page::Jobs,
        Page::Orders,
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
            Self::Jobs => "Industry jobs",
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
            | Self::Jobs
            | Self::Characters
            | Self::Setup => self.label(),
        }
    }

    /// The icon that sits before the label.
    fn icon(self) -> &'static str {
        match self {
            Self::Today => regular::SUN,
            Self::Markets => regular::SHOPPING_CART,
            Self::WhatToBuild => regular::COMPASS,
            Self::Build => regular::HAMMER,
            Self::Stockpiles => regular::STACK,
            Self::Assets => regular::PACKAGE,
            Self::NetWorth => regular::CHART_LINE_UP,
            Self::Orders => regular::STOREFRONT,
            Self::Jobs => regular::FACTORY,
            Self::Characters => regular::USERS,
            Self::Setup => regular::GEAR,
        }
    }

    /// Whether an entry starts a group, and so has a line above it.
    fn starts_group(self) -> bool {
        matches!(self, Self::WhatToBuild | Self::Assets | Self::Characters)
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

/// Draws one entry per page in [`Page::ALL`] order, with a group line above the entries that start
/// a group, and returns the page clicked, if any.
fn entries(ui: &mut Ui, style: &Style, page: Page, metrics: Metrics) -> Option<Page> {
    let mut clicked = None;
    for entry in Page::ALL {
        if entry.starts_group() {
            divider(ui, style);
        }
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
        let mut harness = rail(Page::Build, false);
        harness.run_steps(2);
        let rect = harness.get_by_label(Page::Build.label()).rect();
        assert!(near(rect.height(), 34.0), "{} tall", rect.height());
        assert!(near(rect.width(), 156.0), "{} wide", rect.width());
    }

    #[test]
    fn the_page_on_show_has_a_thin_amber_bar_on_the_left_of_its_entry() {
        let style = Style::eve_dense();
        let mut build = rail(Page::Build, false);
        build.run_steps(2);
        let entry = build.get_by_label(Page::Build.label()).rect();
        let bars = filled_rects(&build, style.accent);
        assert_eq!(bars.len(), 1, "one amber bar on the rail");
        let bar = bars[0];
        assert!(near(bar.width(), 3.0), "{} wide", bar.width());
        assert!(near(bar.height(), 34.0), "{} tall", bar.height());
        assert!(near(bar.left(), entry.left()), "on the entry's left edge");
        assert!(near(bar.top(), entry.top()), "on the entry's top edge");

        let mut today = rail(Page::Today, false);
        today.run_steps(2);
        let build_entry = today.get_by_label(Page::Build.label()).rect();
        assert!(
            !filled_rects(&today, style.accent)
                .iter()
                .any(|bar| near(bar.top(), build_entry.top())),
            "Build has no amber bar while Today is on show"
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
    fn the_rail_holds_one_entry_per_page() {
        let mut harness = rail(Page::Build, false);
        harness.run_steps(2);
        for page in Page::ALL {
            assert_eq!(
                harness.query_all_by_label(page.label()).count(),
                1,
                "one entry for {}",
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
}
