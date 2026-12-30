//! Object tabs and view tabs: the hub row of a page header and the row that fills a card header.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::sync::Arc;

use egui::{
    Align, Color32, CornerRadius, CursorIcon, Galley, Layout, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, UiBuilder, WidgetInfo, WidgetType, pos2, vec2,
};

use crate::theme::{Style, height, space, text};

use super::{paint_centered, round_path, text_galley};

/// Width of the one point divider that stands before an object tab, in points.
const DIVIDER_WIDTH: f32 = 1.0;

/// Height of the divider that stands before an object tab, in points.
const DIVIDER_HEIGHT: f32 = 20.0;

/// Height of the underline under the selected view tab, in points.
const UNDERLINE_HEIGHT: f32 = 2.0;

/// One object tab: a hub, a pair or any pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tab<'a> {
    /// The name drawn in the tab, and the name it is read out by.
    pub label: &'a str,
    /// Whether a one point divider stands between the tab before and this one.
    pub divider_before: bool,
}

/// What a click in a row of object tabs asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabClick {
    /// The tab at this index was clicked.
    Tab(usize),
    /// The add tab at the end of the row was clicked.
    Add,
}

/// Draws the object tabs left to right in `ui`, the tab at `selected` filled and the rest plain,
/// then the `add` tab as `+ <name>` if one is given. Returns the click, if any.
pub fn object_tabs(
    ui: &mut Ui,
    style: &Style,
    tabs: &[Tab<'_>],
    selected: usize,
    add: Option<&str>,
) -> Option<TabClick> {
    let font = text::BODY.font();
    // Every tab takes its colour when it is painted, so the galley leaves it to the paint call.
    let galleys: Vec<_> = tabs
        .iter()
        .map(|tab| text_galley(ui, tab.label, Color32::PLACEHOLDER, font.clone(), false))
        .collect();
    let add_label = add.map(|name| format!("+ {name}"));
    let add_galley = add_label
        .as_deref()
        .map(|label| text_galley(ui, label, Color32::PLACEHOLDER, font, false));

    let mut total = 0.0_f32;
    for (index, (tab, galley)) in tabs.iter().zip(&galleys).enumerate() {
        if index > 0 {
            total += gap_before(tab);
        }
        total += tab_width(galley);
    }
    if let Some(galley) = &add_galley {
        if !galleys.is_empty() {
            total += space::XS;
        }
        total += tab_width(galley);
    }

    let (rect, _) = ui.allocate_exact_size(vec2(total, height::CONTROL), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;

    let mut clicked = None;
    let mut x = rect.left();
    for (index, (tab, galley)) in tabs.iter().zip(&galleys).enumerate() {
        if index > 0 {
            if tab.divider_before {
                x += space::S;
                paint_divider(&row, style, x, rect);
                x += DIVIDER_WIDTH + space::S;
            } else {
                x += space::XS;
            }
        }
        let tab_rect =
            Rect::from_min_size(pos2(x, rect.top()), vec2(tab_width(galley), rect.height()));
        x += tab_width(galley);
        if paint_object_tab(
            &mut row,
            style,
            tab_rect,
            galley,
            index,
            index == selected,
            tab.label,
        )
        .clicked()
        {
            clicked.get_or_insert(TabClick::Tab(index));
        }
    }

    if let (Some(galley), Some(label)) = (&add_galley, add_label.as_deref()) {
        if !galleys.is_empty() {
            x += space::XS;
        }
        let tab_rect =
            Rect::from_min_size(pos2(x, rect.top()), vec2(tab_width(galley), rect.height()));
        if paint_add_tab(&mut row, style, tab_rect, galley, label).clicked() {
            clicked = Some(TabClick::Add);
        }
    }

    clicked
}

/// Draws the view tabs left to right in a row `height::CARD_HEADER` tall, `space::L` apart, with
/// the tab at `selected` bright and underlined and the rest muted. Returns the clicked index.
pub fn view_tabs(ui: &mut Ui, style: &Style, labels: &[&str], selected: usize) -> Option<usize> {
    let font = text::TITLE.font();
    // The selected tab is bright and the rest muted, so the colour is chosen when painting.
    let galleys: Vec<_> = labels
        .iter()
        .map(|label| text_galley(ui, label, Color32::PLACEHOLDER, font.clone(), false))
        .collect();

    let mut total = 0.0_f32;
    for (index, galley) in galleys.iter().enumerate() {
        if index > 0 {
            total += space::L;
        }
        total += galley.size().x;
    }

    let (rect, _) = ui.allocate_exact_size(vec2(total, height::CARD_HEADER), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;

    let mut clicked = None;
    let mut x = rect.left();
    for (index, (label, galley)) in labels.iter().zip(&galleys).enumerate() {
        if index > 0 {
            x += space::L;
        }
        let tab_rect =
            Rect::from_min_size(pos2(x, rect.top()), vec2(galley.size().x, rect.height()));
        x += galley.size().x;
        let id = row.auto_id_with(("view_tab", index));
        let response = row
            .interact(tab_rect, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let color = if index == selected || response.hovered() {
            style.text
        } else {
            style.mute
        };
        row.painter().galley(
            pos2(
                tab_rect.center().x - galley.size().x / 2.0,
                tab_rect.center().y - galley.size().y / 2.0,
            ),
            Arc::clone(galley),
            color,
        );
        if index == selected {
            paint_underline(&row, style, tab_rect, rect);
        }
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, row.is_enabled(), *label));
        if response.clicked() {
            clicked.get_or_insert(index);
        }
    }

    clicked
}

/// The space before `tab`: a gap, or a gap on each side of a divider.
fn gap_before(tab: &Tab<'_>) -> f32 {
    if tab.divider_before {
        2.0 * space::S + DIVIDER_WIDTH
    } else {
        space::XS
    }
}

/// The width of a tab around a one-line `galley`.
fn tab_width(galley: &Galley) -> f32 {
    galley.size().x + 2.0 * space::M
}

/// Draws the divider that stands before an object tab, starting at `x`.
fn paint_divider(row: &Ui, style: &Style, x: f32, rect: Rect) {
    let top = rect.center().y - DIVIDER_HEIGHT / 2.0;
    row.painter().line_segment(
        [pos2(x, top), pos2(x, top + DIVIDER_HEIGHT)],
        Stroke::new(1.0, style.line),
    );
}

/// Draws one object tab at `rect`: filled and bright when `selected`, plain otherwise.
fn paint_object_tab(
    row: &mut Ui,
    style: &Style,
    rect: Rect,
    galley: &Arc<Galley>,
    index: usize,
    selected: bool,
    label: &str,
) -> Response {
    let id = row.auto_id_with(("object_tab", index));
    let response = row
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let (fill, outline, color) = if selected {
        (style.row, style.tick, style.text)
    } else {
        (Color32::TRANSPARENT, style.line, style.mute)
    };
    // The tab keeps its own outline at rest and takes egui's accent outline on hover.
    let stroke = if response.hovered() {
        row.visuals().widgets.hovered.bg_stroke
    } else {
        Stroke::new(1.0, outline)
    };
    row.painter().rect(
        rect,
        CornerRadius::same(style.control_radius),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    paint_centered(row, rect, Arc::clone(galley), color);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, row.is_enabled(), label));
    response
}

/// Draws the add tab at `rect`, with a dashed outline and muted text.
fn paint_add_tab(
    row: &mut Ui,
    style: &Style,
    rect: Rect,
    galley: &Arc<Galley>,
    label: &str,
) -> Response {
    let id = row.auto_id_with("add_tab");
    let response = row
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let path = round_path(rect, f32::from(style.control_radius));
    for shape in Shape::dashed_line(&path, Stroke::new(1.0, style.line), 3.0, 2.0) {
        row.painter().add(shape);
    }
    paint_centered(row, rect, Arc::clone(galley), style.mute);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, row.is_enabled(), label));
    response
}

/// Draws the underline under the selected view tab, along the bottom of `row_rect`.
fn paint_underline(row: &Ui, style: &Style, tab_rect: Rect, row_rect: Rect) {
    let underline = Rect::from_min_max(
        pos2(tab_rect.left(), row_rect.bottom() - UNDERLINE_HEIGHT),
        pos2(tab_rect.right(), row_rect.bottom()),
    );
    row.painter()
        .rect_filled(underline, CornerRadius::ZERO, style.accent);
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    const HUBS: [Tab<'static>; 3] = [
        Tab {
            label: "Amamake",
            divider_before: false,
        },
        Tab {
            label: "Rens",
            divider_before: false,
        },
        Tab {
            label: "Any pair",
            divider_before: true,
        },
    ];

    fn object_harness(clicked: Rc<Cell<Option<TabClick>>>) -> Harness<'static> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(800.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if let Some(click) = object_tabs(ui, &style, &HUBS, 0, Some("Hub")) {
                    clicked.set(Some(click));
                }
            })
    }

    fn add_click_harness(clicked: Rc<Cell<Option<TabClick>>>) -> Harness<'static> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(800.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                let tabs = [Tab {
                    label: "Amamake",
                    divider_before: false,
                }];
                if let Some(click) = object_tabs(ui, &style, &tabs, 0, Some("Hub")) {
                    clicked.set(Some(click));
                }
            })
    }

    fn view_harness(clicked: Rc<Cell<Option<usize>>>) -> Harness<'static> {
        let style = Style::eve_dense();
        // The harness draws one pass at once, before the theme's fonts are in place; the semibold
        // face the view tabs use only exists from the pass after the one that installs it.
        let warmed = Rc::new(Cell::new(false));
        Harness::builder()
            .with_size(vec2(800.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if !warmed.replace(true) {
                    return;
                }
                if let Some(index) = view_tabs(ui, &style, &["Restock", "Explore"], 0) {
                    clicked.set(Some(index));
                }
            })
    }

    #[test]
    fn the_hub_row_draws_every_tab_twenty_eight_tall() {
        let mut harness = object_harness(Rc::new(Cell::new(None)));
        harness.run_steps(2);
        for label in ["Amamake", "Rens", "Any pair", "+ Hub"] {
            let height = harness.get_by_label(label).rect().height();
            assert!(
                (height - height::CONTROL).abs() < 0.01,
                "{label} is a full control tall, not {height}"
            );
        }
    }

    #[test]
    fn the_divider_widens_the_gap_before_its_tab() {
        let mut harness = object_harness(Rc::new(Cell::new(None)));
        harness.run_steps(2);
        let amamake = harness.get_by_label("Amamake").rect();
        let rens = harness.get_by_label("Rens").rect();
        let any_pair = harness.get_by_label("Any pair").rect();
        assert!((rens.left() - amamake.right() - space::XS).abs() < 0.01);
        assert!((any_pair.left() - rens.right() - (2.0 * space::S + DIVIDER_WIDTH)).abs() < 0.01);
    }

    #[test]
    fn a_click_names_the_tab_or_the_add_tab() {
        let clicks = Rc::new(Cell::new(None));
        let mut harness = object_harness(Rc::clone(&clicks));
        harness.run_steps(2);
        harness.get_by_label("Rens").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), Some(TabClick::Tab(1)));

        let clicks = Rc::new(Cell::new(None));
        let mut harness = add_click_harness(Rc::clone(&clicks));
        harness.run_steps(2);
        harness.get_by_label("+ Hub").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), Some(TabClick::Add));
    }

    #[test]
    fn the_view_row_is_tall_and_its_tabs_click() {
        let clicks = Rc::new(Cell::new(None));
        let mut harness = view_harness(Rc::clone(&clicks));
        harness.run_steps(2);
        assert!(harness.query_by_label("Restock").is_some());
        let height = harness.get_by_label("Restock").rect().height();
        assert!((height - height::CARD_HEADER).abs() < 0.01);
        harness.get_by_label("Explore").click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), Some(1));
    }
}
