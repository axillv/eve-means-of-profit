use std::sync::{Arc, Mutex};

use egui::{
    Color32, Event, Key, Modifiers, MouseWheelUnit, OutputCommand, PointerButton, Pos2, Rect,
    TextStyle, TouchPhase, Ui, Vec2,
    accesskit::{Role, Toggled},
    pos2, vec2,
};
use eve_means_of_profit::App;
use eve_means_of_profit::table::layout::ColumnLayout;
use eve_means_of_profit::table::{Table, column_layout, columns_button, copy_request, shown_order};
use mop_esi::saved;
use mop_store::Density;

use super::saved_sort::{self, character, env, loaded, main_data, setting, start};
use super::*;
use egui_kittest::kittest::NodeT;

const PAD: f32 = 8.0;
const EPS: f32 = 0.15;

type Older = (&'static str, fn(&str) -> ColumnLayout);
type Drawn = Arc<Mutex<Vec<(u64, &'static str, Rect)>>>;

#[expect(
    clippy::struct_excessive_bools,
    reason = "each field is one option of the test table"
)]
struct Options {
    id: Id,
    columns: Vec<Column>,
    rows: Vec<Row>,
    footer: Option<Vec<Cell>>,
    density: Density,
    size: Vec2,
    off: &'static [&'static str],
    fill: bool,
    card: bool,
    arrows: bool,
    level: Option<Level>,
    older: Option<Older>,
    button: bool,
}

impl Options {
    fn new(columns: Vec<Column>, rows: Vec<Row>) -> Self {
        Self {
            id: Id::new("columns test"),
            columns,
            rows,
            footer: None,
            density: Density::Normal,
            size: vec2(800.0, 400.0),
            off: &[],
            fill: false,
            card: false,
            arrows: true,
            level: None,
            older: None,
            button: false,
        }
    }
}

fn table_harness(options: Options) -> Harness<'static> {
    let style = Style::eve_dense();
    Harness::builder()
        .with_size(options.size)
        .with_step_dt(1.0 / 60.0)
        .build_ui(move |ui: &mut Ui| {
            style.apply(ui.ctx());
            if options.button {
                columns_button(ui, &style, options.id, &options.columns, options.off);
            }
            let mut table = Table::new(options.id, &options.columns).off(options.off);
            if options.fill {
                table = table.fill();
            }
            if options.card {
                table = table.in_card();
                if options.arrows {
                    table = table.with_arrows();
                }
            } else if !options.arrows {
                table = table.no_arrows();
            }
            if let Some(level) = options.level {
                table = table.level(level);
            }
            if let Some((key, read)) = options.older {
                table = table.older_columns(key, read);
            }
            table.show(
                ui,
                &style,
                options.density,
                &options.rows,
                options.footer.as_deref(),
            );
        })
}

fn simple_rows() -> Vec<Row> {
    vec![
        Row {
            key: 1,
            depth: 0,
            cells: vec![Cell::text("Alpha"), Cell::text("101"), Cell::text("A1")],
        },
        Row {
            key: 2,
            depth: 0,
            cells: vec![Cell::text("Beta"), Cell::text("202"), Cell::text("B2")],
        },
        Row {
            key: 3,
            depth: 0,
            cells: vec![Cell::text("Gamma"), Cell::text("303"), Cell::text("C3")],
        },
    ]
}

fn header_rect<S>(harness: &Harness<'_, S>, label: &str) -> Rect {
    harness
        .query_all_by(|node| node.role() == Role::Label && node.value().as_deref() == Some(label))
        .next()
        .unwrap_or_else(|| panic!("no header {label:?}"))
        .rect()
}

fn header_shown<S>(harness: &Harness<'_, S>, label: &str) -> bool {
    harness
        .query_all_by(|node| node.role() == Role::Label && node.value().as_deref() == Some(label))
        .count()
        > 0
}

/// The full drawn cell rectangle of an unsorted header whose text is `label`.
fn header_cell<S>(harness: &Harness<'_, S>, label: &str) -> Rect {
    let rect = header_rect(harness, label);
    Rect::from_min_max(
        pos2(rect.min.x - PAD, rect.min.y),
        pos2(rect.max.x + PAD, rect.max.y),
    )
}

fn drawn_width<S>(harness: &Harness<'_, S>, label: &str) -> f32 {
    let rect = header_rect(harness, label);
    rect.width() + 2.0 * PAD
}

fn edge_of<S>(harness: &Harness<'_, S>, label: &str) -> Pos2 {
    let cell = header_cell(harness, label);
    pos2(cell.max.x, cell.center().y)
}

fn close(left: f32, right: f32) -> bool {
    (left - right).abs() <= EPS
}

fn press<S>(harness: &mut Harness<'_, S>, at: Pos2) {
    harness.hover_at(at);
    harness.run_steps(1);
    harness.event(Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(1);
}

fn move_pointer<S>(harness: &mut Harness<'_, S>, at: Pos2) {
    harness.event(Event::PointerMoved(at));
    harness.run_steps(1);
}

fn release<S>(harness: &mut Harness<'_, S>, at: Pos2) {
    harness.event(Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(3);
}

fn drag<S>(harness: &mut Harness<'_, S>, from: Pos2, to: Pos2) {
    press(harness, from);
    move_pointer(harness, to);
    release(harness, to);
}

fn click<S>(harness: &mut Harness<'_, S>, at: Pos2) {
    harness.hover_at(at);
    harness.run_steps(1);
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(1);
    }
    harness.run_steps(2);
}

fn right_click<S>(harness: &mut Harness<'_, S>, at: Pos2) {
    harness.hover_at(at);
    harness.run_steps(1);
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(1);
    }
    harness.run_steps(2);
}

fn double_click<S>(harness: &mut Harness<'_, S>, at: Pos2) {
    harness.run_steps(45);
    harness.hover_at(at);
    harness.run_steps(1);
    for _ in 0..2 {
        for pressed in [true, false] {
            harness.event(Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            harness.run_steps(1);
        }
    }
    harness.run_steps(2);
}

fn node_with_label<S>(harness: &Harness<'_, S>, role: Role, label: &str) -> Rect {
    harness
        .query_all_by(|node| node.role() == role && node.label().as_deref() == Some(label))
        .next()
        .unwrap_or_else(|| panic!("no {role:?} labelled {label:?}"))
        .rect()
}

fn click_role<S>(harness: &mut Harness<'_, S>, role: Role, label: &str) {
    let at = node_with_label(harness, role, label).center();
    click(harness, at);
}

fn copy_active<S>(harness: &mut Harness<'_, S>, id: Id) -> String {
    harness
        .ctx
        .data_mut(|data| data.insert_temp(copy_request(id), true));
    harness.step();
    harness
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| {
            if let OutputCommand::CopyText(text) = command {
                Some(text.clone())
            } else {
                None
            }
        })
        .expect("the table copied its text")
}

fn marked_under<S>(harness: &mut Harness<'_, S>, row: &str, header: &str, style: &Style) -> bool {
    let row_rect = harness.get_by_label(row).rect();
    let head = header_rect(harness, header);
    let area = Rect::from_min_max(
        pos2(head.min.x, row_rect.min.y),
        pos2(head.max.x, row_rect.max.y),
    );
    let per_point = harness.ctx.pixels_per_point();
    let image = harness.render().expect("the frame draws");
    image.enumerate_pixels().any(|(x, y, pixel)| {
        let x = (f32::from(u16::try_from(x).unwrap_or(u16::MAX)) + 0.5) / per_point;
        let y = (f32::from(u16::try_from(y).unwrap_or(u16::MAX)) + 0.5) / per_point;
        let [r, g, b, _] = pixel.0;
        area.contains(pos2(x, y)) && Color32::from_rgb(r, g, b) == style.sel
    })
}

#[test]
fn dragging_an_edge_by_60_widens_only_that_column_by_60() {
    let mut harness = table_harness(Options::new(columns(), simple_rows()));
    harness.run();
    let item_before = drawn_width(&harness, "Item");
    let need_before = drawn_width(&harness, "Need");
    let value_before = drawn_width(&harness, "Value");
    let value_x = header_cell(&harness, "Value").min.x;

    let edge = edge_of(&harness, "Need");
    drag(&mut harness, edge, edge + vec2(60.0, 0.0));

    let need_after = drawn_width(&harness, "Need");
    let layout = column_layout(&harness.ctx, Id::new("columns test"));
    assert!(
        close(need_after, need_before + 60.0),
        "Need {need_before} to {need_after}, widths {:?}",
        layout.widths
    );
    assert!(close(drawn_width(&harness, "Item"), item_before));
    assert!(close(drawn_width(&harness, "Value"), value_before));
    assert!(close(header_cell(&harness, "Value").min.x, value_x + 60.0));
    let layout = column_layout(&harness.ctx, Id::new("columns test"));
    assert_eq!(layout.widths.get("need"), Some(&1400));
    assert!(!layout.widths.contains_key("item"));
}

#[test]
fn a_fill_table_keeps_the_other_drawn_widths_when_an_edge_is_dragged() {
    let mut options = Options::new(columns(), simple_rows());
    options.size = vec2(500.0, 300.0);
    options.fill = true;
    let mut harness = table_harness(options);
    harness.run();
    let item_before = drawn_width(&harness, "Item");
    let need_before = drawn_width(&harness, "Need");
    let value_before = drawn_width(&harness, "Value");
    assert!(item_before > 220.0, "the fill stretches the first column");

    let edge = edge_of(&harness, "Need");
    drag(&mut harness, edge, edge + vec2(60.0, 0.0));

    assert!(close(drawn_width(&harness, "Need"), need_before + 60.0));
    assert!(close(drawn_width(&harness, "Item"), item_before));
    assert!(close(drawn_width(&harness, "Value"), value_before));
}

#[test]
fn an_edge_drag_holds_the_width_limits() {
    for (delta, tenths, points) in [(1400.0_f32, 12_000_u32, 1200.0_f32), (-100.0, 400, 40.0)] {
        let mut harness = table_harness(Options::new(columns(), simple_rows()));
        harness.run();
        let edge = edge_of(&harness, "Need");
        drag(&mut harness, edge, edge + vec2(delta, 0.0));
        let layout = column_layout(&harness.ctx, Id::new("columns test"));
        assert_eq!(layout.widths.get("need"), Some(&tenths));
        assert!(close(drawn_width(&harness, "Need"), points));
    }
}

fn wheel(harness: &mut Harness<'_>, at: Pos2, delta: Vec2) {
    harness.hover_at(at);
    harness.run_steps(1);
    harness.input_mut().events.push(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta,
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(50);
}

fn scroll_fixture(card: bool) -> Options {
    let columns = vec![
        Column {
            id: "item",
            label: "Item".to_owned(),
            kind: ColumnKind::Text,
            width: 220.0,
        },
        Column {
            id: "need",
            label: "Need".to_owned(),
            kind: ColumnKind::Text,
            width: 80.0,
        },
        Column {
            id: "value",
            label: "Value".to_owned(),
            kind: ColumnKind::Text,
            width: 140.0,
        },
    ];
    let rows = (0..30u64)
        .map(|index| Row {
            key: index + 1,
            depth: 0,
            cells: vec![
                Cell::text(format!("row-{index:02}-item")),
                Cell::text(format!("row-{index:02}-need")),
                Cell::text(format!("row-{index:02}-value")),
            ],
        })
        .collect();
    let footer = vec![
        Cell::text("foot-item"),
        Cell::text("foot-need"),
        Cell::text("foot-value"),
    ];
    let mut options = Options::new(columns, rows);
    options.size = vec2(500.0, 300.0);
    options.fill = true;
    options.card = card;
    options.arrows = false;
    options.footer = Some(footer);
    options
}

#[test]
fn dragging_beyond_the_panel_scrolls_sideways_for_fill_and_card_tables() {
    for card in [false, true] {
        let mut harness = table_harness(scroll_fixture(card));
        harness.run();
        let edge = edge_of(&harness, "Need");
        drag(&mut harness, edge, edge + vec2(300.0, 0.0));
        let value = header_cell(&harness, "Value");
        assert!(value.max.x > 500.0, "the last column moved off screen");

        let item_text = harness.get_by_label("row-00-item").rect();
        let head_left = header_cell(&harness, "Item").min.x;
        if card {
            assert!(close(item_text.min.x - head_left, PAD));
        }

        let before_header = header_cell(&harness, "Value").min.x;
        let before_row = harness.get_by_label("row-00-value").rect().min.x;
        let before_footer = harness.get_by_label("foot-value").rect().min.x;
        wheel(&mut harness, pos2(250.0, 150.0), vec2(-2_000.0, 0.0));
        let header = header_cell(&harness, "Value");
        let row = harness.get_by_label("row-00-value").rect();
        let footer = harness.get_by_label("foot-value").rect();
        assert!(header.max.x <= 500.0, "the last column can be scrolled in");
        assert!(close(header.min.x - before_header, row.min.x - before_row));
        assert!(close(
            header.min.x - before_header,
            footer.min.x - before_footer
        ));

        wheel(&mut harness, pos2(150.0, 120.0), vec2(0.0, -100_000.0));
        let last = harness.get_by_label("row-29-item").rect();
        let head = header_cell(&harness, "Item");
        assert!(last.center().y > head.center().y);
        assert!(last.center().y < 300.0, "vertical scroll still works");
    }
}

fn fit_columns() -> Vec<Column> {
    ["item", "need", "value"]
        .into_iter()
        .map(|id| Column {
            id,
            label: match id {
                "item" => "Item".to_owned(),
                "need" => "Need".to_owned(),
                _ => "Value".to_owned(),
            },
            kind: ColumnKind::Text,
            width: 60.0,
        })
        .collect()
}

#[test]
fn double_click_fits_the_column_and_a_sorted_heading_keeps_its_mark_room() {
    let rows = vec![Row {
        key: 1,
        depth: 0,
        cells: vec![
            Cell::text("a"),
            Cell::text("12345678901234567890"),
            Cell::text("v"),
        ],
    }];
    let mut harness = table_harness(Options::new(fit_columns(), rows));
    harness.run();
    let edge = edge_of(&harness, "Need");
    double_click(&mut harness, edge);
    let text_width = {
        let font = TextStyle::Body.resolve(&harness.ctx.global_style());
        harness.ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(
                    "12345678901234567890".to_owned(),
                    font,
                    Color32::PLACEHOLDER,
                )
                .size()
                .x
        })
    };
    let need = drawn_width(&harness, "Need");
    assert!(
        close(need, text_width + 2.0 * PAD),
        "Need fits its longest text: {need} versus {}",
        text_width + 2.0 * PAD
    );

    let value_edge = edge_of(&harness, "Value");
    double_click(&mut harness, value_edge);
    let unsorted = drawn_width(&harness, "Value");
    let value_header = header_cell(&harness, "Value");
    click(&mut harness, value_header.center());
    let sorted_edge = edge_of(&harness, "Value");
    double_click(&mut harness, sorted_edge);
    let sorted = drawn_width(&harness, "Value");
    assert!(
        close(sorted, unsorted + 8.0),
        "the sort mark takes 8 more points: {sorted} versus {unsorted}"
    );

    let huge = vec![Row {
        key: 1,
        depth: 0,
        cells: vec![
            Cell::text("a"),
            Cell::text("1".repeat(500)),
            Cell::text("v"),
        ],
    }];
    let mut wide = table_harness(Options::new(fit_columns(), huge));
    wide.run();
    let edge = edge_of(&wide, "Need");
    double_click(&mut wide, edge);
    assert!(close(drawn_width(&wide, "Need"), 1200.0));
}

#[test]
fn a_click_on_the_edge_does_not_sort_but_a_click_on_the_heading_does() {
    let rows = vec![row(1, 0, "One", 30, None), row(2, 0, "Two", 10, None)];
    let mut harness = table_harness(Options::new(columns(), rows));
    harness.run();
    let id = Id::new("columns test");
    assert_eq!(shown_order(&harness.ctx, id), Some(vec![1, 2]));

    let edge = edge_of(&harness, "Need");
    click(&mut harness, pos2(edge.x - 1.0, edge.y));
    assert_eq!(shown_order(&harness.ctx, id), Some(vec![1, 2]));

    let heading = header_cell(&harness, "Need").center();
    click(&mut harness, heading);
    assert_eq!(shown_order(&harness.ctx, id), Some(vec![1, 2]));
    let heading = header_cell(&harness, "Need").center();
    click(&mut harness, heading);
    assert_eq!(shown_order(&harness.ctx, id), Some(vec![2, 1]));
}

fn move_fixture() -> Options {
    let mut options = Options::new(columns(), simple_rows());
    options.footer = Some(vec![
        Cell::text("Foot Alpha"),
        Cell::text("Foot Need"),
        Cell::text("Foot Value"),
    ]);
    options
}

#[test]
fn dragging_a_heading_places_the_column_with_its_cells_footer_and_copy() {
    let mut harness = table_harness(move_fixture());
    harness.run();
    let id = Id::new("columns test");
    let need = header_cell(&harness, "Need").center();
    let item_left = header_cell(&harness, "Item").min.x;
    drag(&mut harness, need, pos2(item_left, need.y));

    let layout = column_layout(&harness.ctx, id);
    assert_eq!(layout.order, ["need", "item", "value"]);
    assert!(header_cell(&harness, "Need").min.x < header_cell(&harness, "Item").min.x);
    assert!(harness.get_by_label("101").rect().min.x < harness.get_by_label("Alpha").rect().min.x);
    assert!(
        harness.get_by_label("Foot Need").rect().min.x
            < harness.get_by_label("Foot Alpha").rect().min.x
    );
    let copied = copy_active(&mut harness, id);
    assert_eq!(
        copied,
        "Need\tItem\tValue\n101\tAlpha\tA1\n202\tBeta\tB2\n303\tGamma\tC3\nFoot Need\tFoot Alpha\tFoot Value"
    );
}

#[test]
fn escape_cancels_a_heading_drag_without_moving_the_column() {
    let mut harness = table_harness(move_fixture());
    harness.run();
    let id = Id::new("columns test");
    let need = header_cell(&harness, "Need").center();
    let item_left = header_cell(&harness, "Item").min.x;
    press(&mut harness, need);
    move_pointer(&mut harness, pos2(item_left, need.y));
    harness.event(Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(1);
    release(&mut harness, pos2(item_left, need.y));
    assert!(column_layout(&harness.ctx, id).is_default());
    assert!(header_cell(&harness, "Item").min.x < header_cell(&harness, "Need").min.x);
}

fn tree_rows() -> Vec<Row> {
    vec![
        Row {
            key: 1,
            depth: 0,
            cells: vec![Cell::text("Root"), Cell::text("1"), Cell::text("r")],
        },
        Row {
            key: 2,
            depth: 1,
            cells: vec![Cell::text("Child"), Cell::text("2"), Cell::text("c")],
        },
        Row {
            key: 3,
            depth: 2,
            cells: vec![Cell::text("Grandchild"), Cell::text("3"), Cell::text("g")],
        },
        Row {
            key: 4,
            depth: 1,
            cells: vec![Cell::text("Sibling"), Cell::text("4"), Cell::text("s")],
        },
    ]
}

#[test]
fn the_fold_arrow_and_indent_follow_the_first_column_when_it_moves() {
    let mut harness = table_harness(Options::new(columns(), tree_rows()));
    harness.run();
    let item = header_cell(&harness, "Item").center();
    let right = header_cell(&harness, "Value").max.x;
    drag(&mut harness, item, pos2(right, item.y));
    let layout = column_layout(&harness.ctx, Id::new("columns test"));
    assert_eq!(layout.order, ["need", "value", "item"]);
    assert!(shows(&harness, "Root"));
    assert!(shows(&harness, "Grandchild"));

    let root = harness.get_by_label("Root").rect();
    let child = harness.get_by_label("Child").rect();
    assert!(
        close(child.min.x - root.min.x, 14.0),
        "the indent follows the column"
    );
    let need_cell = header_cell(&harness, "Need");
    let root_need = harness.get_by_label("1").rect();
    assert!(close(need_cell.max.x - root_need.max.x, PAD));

    let arrow = pos2(child.min.x - 11.0, child.center().y);
    click(&mut harness, arrow);
    assert!(
        !shows(&harness, "Grandchild"),
        "the fold arrow folds the row"
    );
    let child = harness.get_by_label("Child").rect();
    click(&mut harness, pos2(child.min.x - 11.0, child.center().y));
    assert!(shows(&harness, "Grandchild"), "the fold arrow unfolds it");
}

fn shows<S>(harness: &Harness<'_, S>, label: &str) -> bool {
    harness.query_all_by_label(label).count() > 0
}

#[test]
fn the_right_click_menu_hides_a_column_and_reset_restores_it() {
    let mut harness = table_harness(Options::new(columns(), simple_rows()));
    harness.run();
    let id = Id::new("columns test");
    let need = header_cell(&harness, "Need").center();
    right_click(&mut harness, need);
    assert!(shows(&harness, "Reset columns"));
    click_role(&mut harness, Role::CheckBox, "Need");
    assert!(column_layout(&harness.ctx, id).hidden.contains("need"));
    let placed = column_layout(&harness.ctx, id).placed(&columns(), &[]);
    assert_eq!(
        placed.iter().map(|placed| placed.index).collect::<Vec<_>>(),
        vec![0, 2]
    );
    assert!(shows(&harness, "Reset columns"));
    assert!(shows(&harness, "Value"), "ticking keeps the menu open");

    click_role(&mut harness, Role::CheckBox, "Item");
    assert!(!column_layout(&harness.ctx, id).hidden.contains("item"));
    assert_eq!(
        column_layout(&harness.ctx, id)
            .placed(&columns(), &[])
            .iter()
            .map(|placed| placed.index)
            .collect::<Vec<_>>(),
        vec![0, 2]
    );

    click_role(&mut harness, Role::Button, "Reset columns");
    assert!(column_layout(&harness.ctx, id).is_default());
    assert_eq!(
        column_layout(&harness.ctx, id)
            .placed(&columns(), &[])
            .iter()
            .map(|placed| placed.index)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
}

#[test]
fn the_columns_button_opens_the_menu_and_columns_off_by_default_start_hidden() {
    let mut options = Options::new(columns(), simple_rows());
    options.button = true;
    options.off = &["value"];
    let mut harness = table_harness(options);
    harness.run();
    let id = Id::new("columns test");
    assert!(
        !header_shown(&harness, "Value"),
        "an off column starts hidden"
    );

    let button = node_with_label(&harness, Role::Button, "Columns").center();
    click(&mut harness, button);
    let checkbox = node_with_label(&harness, Role::CheckBox, "Value").center();
    click(&mut harness, checkbox);
    assert!(
        column_layout(&harness.ctx, id).shown.contains("value"),
        "ticking an off column shows it"
    );
    assert!(header_shown(&harness, "Value"));
    assert!(
        shows(&harness, "Reset columns"),
        "ticking keeps the menu open"
    );
}

#[test]
fn the_first_column_tick_is_on_and_disabled() {
    let mut harness = table_harness(Options::new(columns(), simple_rows()));
    harness.run();
    let need = header_cell(&harness, "Need").center();
    right_click(&mut harness, need);
    let first = harness
        .query_all_by(|node| {
            node.role() == Role::CheckBox && node.label().as_deref() == Some("Item")
        })
        .next()
        .expect("a tick for the first column");
    assert!(first.accesskit_node().is_disabled());
    assert_eq!(first.accesskit_node().toggled(), Some(Toggled::True));
}

#[test]
fn a_sort_on_a_hidden_column_stops_and_comes_back_when_shown_again() {
    let rows = vec![
        row(1, 0, "One", 10, Some(30)),
        row(2, 0, "Two", 20, Some(10)),
        row(3, 0, "Three", 30, Some(20)),
    ];
    let mut harness = table_harness(Options::new(columns(), rows));
    harness.run();
    let id = Id::new("columns test");
    let value_head = header_cell(&harness, "Value").center();
    click(&mut harness, value_head);
    assert_eq!(shown_order(&harness.ctx, id), Some(vec![1, 3, 2]));

    let need_head = header_cell(&harness, "Need").center();
    right_click(&mut harness, need_head);
    click_role(&mut harness, Role::CheckBox, "Value");
    assert_eq!(
        shown_order(&harness.ctx, id),
        Some(vec![1, 2, 3]),
        "a sort on a hidden column is not applied"
    );
    assert!(!header_shown(&harness, "Value"));

    let need_head = header_cell(&harness, "Need").center();
    right_click(&mut harness, need_head);
    click_role(&mut harness, Role::CheckBox, "Value");
    assert_eq!(
        shown_order(&harness.ctx, id),
        Some(vec![1, 3, 2]),
        "showing the column brings its sort back"
    );
}

#[test]
fn a_sort_on_a_hidden_column_stays_saved() {
    let (env_data, mut harness) = orders_harness();
    open_orders(&mut harness);
    let sort_key = format!("table_sort.{:016x}", Id::new("Orders").value());
    let price_head = header_cell(&harness, "Price").center();
    click(&mut harness, price_head);
    let saved = setting(&mut harness, &sort_key).expect("the click saved the sort");
    assert!(saved.starts_with("price:"), "saved sort: {saved}");

    let location_head = header_cell(&harness, "Location").center();
    right_click(&mut harness, location_head);
    click_role(&mut harness, Role::CheckBox, "Price");
    let layout = column_layout(&harness.ctx, Id::new("Orders"));
    assert!(
        layout.hidden.contains("price"),
        "Price is hidden: {layout:?}"
    );
    assert_eq!(
        setting(&mut harness, &sort_key),
        Some(saved),
        "the sort stays saved while its column is hidden"
    );
    drop((env_data, harness));
}

fn draw_harness(drawn: Drawn) -> Harness<'static> {
    let style = Style::eve_dense();
    let columns = columns();
    let rows = simple_rows();
    let id = Id::new("draw columns test");
    Harness::builder()
        .with_size(vec2(800.0, 400.0))
        .build_ui(move |ui: &mut Ui| {
            style.apply(ui.ctx());
            let mut draw = |ui: &mut Ui, key: u64, column: &'static str| {
                drawn.lock().unwrap().push((key, column, ui.max_rect()));
                false
            };
            Table::new(id, &columns).show_with(ui, &style, Density::Normal, &rows, None, &mut draw);
        })
}

#[test]
fn a_page_draw_callback_gets_the_right_column_id_and_rect_after_a_move() {
    let drawn = Arc::new(Mutex::new(Vec::new()));
    let mut harness = draw_harness(Arc::clone(&drawn));
    harness.run();
    let need_center = header_cell(&harness, "Need").center();
    let item_left = header_cell(&harness, "Item").min.x;
    drag(&mut harness, need_center, pos2(item_left, need_center.y));

    drawn.lock().unwrap().clear();
    harness.run_steps(1);
    let seen = drawn.lock().unwrap();
    let need_head = header_cell(&harness, "Need");
    let item_head = header_cell(&harness, "Item");
    let row_one: Vec<&(u64, &'static str, Rect)> =
        seen.iter().filter(|(key, _, _)| *key == 1).collect();
    assert_eq!(
        row_one
            .iter()
            .map(|(_, column, _)| *column)
            .collect::<Vec<_>>(),
        vec!["need", "item", "value"]
    );
    let need_rect = row_one[0].2;
    let item_rect = row_one[1].2;
    assert!(need_rect.min.x >= need_head.min.x && need_rect.max.x <= need_head.max.x);
    assert!(item_rect.min.x >= item_head.min.x && item_rect.max.x <= item_head.max.x);
    assert!(need_rect.max.x <= item_head.min.x);
}

#[test]
fn a_changed_cell_mark_stays_on_its_cell_after_a_move() {
    let style = Style::eve_dense();
    let rows = Arc::new(Mutex::new(simple_rows()));
    let shared = Arc::clone(&rows);
    let id = Id::new("mark columns test");
    let mut harness =
        Harness::builder()
            .with_size(vec2(800.0, 400.0))
            .build_ui(move |ui: &mut Ui| {
                style.apply(ui.ctx());
                let columns = columns();
                let rows = shared.lock().unwrap().clone();
                Table::new(id, &columns).show(ui, &style, Density::Normal, &rows, None);
            });
    harness.run_steps(2);
    rows.lock().unwrap()[1] = Row {
        key: 2,
        depth: 0,
        cells: vec![
            Cell::text("Beta"),
            Cell::text("202"),
            Cell::text("B2 changed"),
        ],
    };
    harness.run_steps(3);
    assert!(marked_under(&mut harness, "Beta", "Value", &style));
    assert!(!marked_under(&mut harness, "Beta", "Item", &style));

    let need = header_cell(&harness, "Need").center();
    let item_left = header_cell(&harness, "Item").min.x;
    drag(&mut harness, need, pos2(item_left, need.y));
    assert!(marked_under(&mut harness, "Beta", "Value", &style));
    assert!(!marked_under(&mut harness, "Beta", "Item", &style));
}

fn columns_key_of(table: &str) -> String {
    format!("table_columns.{:016x}", Id::new(table).value())
}

fn orders_harness() -> (saved_sort::Env, Harness<'static, App>) {
    let env = env();
    saved::save_character(&env.data.join("esi"), &main_data(saved_sort::NOW - 120))
        .expect("Main's orders saved");
    let harness = start(&env, vec![character(saved_sort::MAIN, "Main")]);
    (env, harness)
}

fn open_orders(harness: &mut Harness<'_, App>) {
    loaded(harness);
    crate::ui::click(harness, "Orders");
    harness.run();
}

fn orders_state_edge<S>(harness: &Harness<'_, S>) -> Pos2 {
    edge_of(harness, "State")
}

#[test]
fn a_drag_saves_once_and_a_restart_brings_the_column_choice_back() {
    let (env_data, mut harness) = orders_harness();
    open_orders(&mut harness);
    let key = columns_key_of("Orders");
    assert_eq!(setting(&mut harness, &key), None);
    let revision = harness.state_mut().shared_mut().store.revision();
    let edge = orders_state_edge(&harness);
    press(&mut harness, edge);
    move_pointer(&mut harness, edge + vec2(20.0, 0.0));
    move_pointer(&mut harness, edge + vec2(40.0, 0.0));
    assert_eq!(setting(&mut harness, &key), None, "nothing saved mid-drag");
    assert_eq!(
        harness.state_mut().shared_mut().store.revision(),
        revision,
        "no write during the drag"
    );
    release(&mut harness, edge + vec2(60.0, 0.0));
    let saved = setting(&mut harness, &key).expect("the drag saved the choice");
    assert!(saved.contains("width=state:"), "saved text: {saved}");
    let after_save = harness.state_mut().shared_mut().store.revision();
    assert_eq!(after_save, revision + 1, "one save for the drag");
    harness.run_steps(4);
    assert_eq!(
        harness.state_mut().shared_mut().store.revision(),
        after_save,
        "later frames do not save again"
    );
    let width = column_layout(&harness.ctx, Id::new("Orders"))
        .widths
        .get("state")
        .copied()
        .expect("the table kept the width");
    drop(harness);

    let mut restarted = start(&env_data, vec![character(saved_sort::MAIN, "Main")]);
    open_orders(&mut restarted);
    for _ in 0..5 {
        if column_layout(&restarted.ctx, Id::new("Orders"))
            .widths
            .contains_key("state")
        {
            break;
        }
        restarted.run_steps(1);
    }
    assert_eq!(
        column_layout(&restarted.ctx, Id::new("Orders"))
            .widths
            .get("state"),
        Some(&width)
    );
}

#[test]
fn a_damaged_saved_choice_falls_back_without_a_panic() {
    let (env_data, mut harness) = orders_harness();
    harness
        .state_mut()
        .shared_mut()
        .store
        .set_setting(
            &columns_key_of("Orders"),
            "order=item,,bad:id;hidden=;shown=;width=bogus,state:999999999999999999999",
        )
        .expect("the damaged setting saves");
    open_orders(&mut harness);
    assert!(shows(&harness, "Item"));
    let layout = column_layout(&harness.ctx, Id::new("Orders"));
    assert_eq!(
        layout.order,
        vec!["item".to_owned()],
        "the valid order survives"
    );
    assert!(layout.widths.is_empty(), "the damaged widths are skipped");
    let notices = saved_sort::notices(&mut harness);
    assert!(
        notices
            .iter()
            .all(|notice| !notice.contains("Could not read")),
        "the damaged text is not a read error: {notices:?}"
    );
    drop((env_data, harness));
}

#[test]
fn snapshot_during_an_edge_drag() {
    let mut harness = table_harness(Options::new(columns(), test_rows()));
    harness.run();
    let edge = edge_of(&harness, "Need");
    press(&mut harness, edge);
    move_pointer(&mut harness, edge + vec2(30.0, 0.0));
    harness.run_steps(2);
    harness.snapshot("table-columns-edge-drag");
}

#[test]
fn snapshot_during_a_heading_drag() {
    let mut harness = table_harness(Options::new(columns(), test_rows()));
    harness.run();
    let start = header_cell(&harness, "Item").center();
    press(&mut harness, start);
    move_pointer(&mut harness, start + vec2(140.0, 6.0));
    harness.run_steps(2);
    harness.snapshot("table-columns-heading-drag");
}

#[test]
fn snapshot_of_the_open_columns_menu() {
    let mut harness = table_harness(move_fixture());
    harness.run();
    let need = header_cell(&harness, "Need").center();
    right_click(&mut harness, need);
    harness.snapshot("table-columns-menu");
}
