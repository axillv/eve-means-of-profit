//! The `Buy what is short` window: the rows still short as a buy list, with its prices and freight.

use egui::{Button, ComboBox, Id, Ui};
use mop_core::buylist::{BuyInput, BuyList, LinePrice, buy_list};
use mop_core::freight::{FreightQuote, Packing, quote};
use mop_core::money::Money;
use mop_core::reserve::ShortMode;
use mop_core::stockpile::Status;
use mop_sde::StarMap;
use mop_store::{RouteRow, ServiceRow};

use super::{Snapshot, claimed_lines, count_text, live_price, snapshot};
use crate::Shared;
use crate::build::buy_list::freight;
use crate::build::state::{report, type_name};
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row};
use crate::theme::Style;

/// Shown when the jumps a freight service charges for cannot be worked out.
const UNKNOWN_JUMPS: &str =
    "Freight: the jumps between these two systems are not known. Set them on the service.";

/// The buy window's state: which stockpile it shows, and the freight picked in it.
#[derive(Debug, Default)]
pub(crate) struct State {
    open: Option<Open>,
    route: Option<i64>,
    service: Option<i64>,
}

#[derive(Debug, Clone)]
struct Open {
    id: i64,
    name: String,
}

impl State {
    pub(crate) fn open(&mut self, id: i64, name: String) {
        self.open = Some(Open { id, name });
        self.route = None;
        self.service = None;
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, cx: &mut Shared) {
        let Some(open) = self.open.clone() else {
            return;
        };
        let snapshot = snapshot(cx);
        if !snapshot.all.contains_key(&open.id) {
            self.open = None;
            return;
        }
        let Some(buy) = buy_for(&snapshot, cx, open.id, snapshot.mode(open.id)) else {
            return;
        };
        let routes = match cx.store.routes() {
            Ok(routes) => routes,
            Err(error) => {
                report(cx, format!("Could not read the freight routes: {error}"));
                Vec::new()
            }
        };
        let services = match self.route {
            Some(route) => match cx.store.services(route) {
                Ok(services) => services,
                Err(error) => {
                    report(cx, format!("Could not read the freight services: {error}"));
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        let mut visible = true;
        let mut route = self.route;
        let mut service = self.service;
        egui::Window::new(format!("Buy what is short: {}", open.name))
            .open(&mut visible)
            .collapsible(false)
            .resizable(true)
            .show(ui.ctx(), |ui| {
                freight_choices(ui, &routes, &services, &mut route, &mut service);
                table(ui, cx, &buy);
                let star = if route.is_some() && service.is_some() {
                    let now = ui.input(|input| input.time);
                    freight::star_map(ui.ctx(), now, cx)
                } else {
                    None
                };
                let delivered =
                    delivered(&buy, &routes, &services, service, route, star.as_deref());
                footer(ui, &cx.style, &buy, &delivered);
                copy_button(ui, &buy, cx);
            });
        self.route = route;
        self.service = service;
        if !visible {
            self.open = None;
        }
    }

    pub(crate) fn close(&mut self) {
        self.open = None;
    }
}

/// Builds the window's buy list from the short rows of the stockpile.
fn buy_for(snapshot: &Snapshot, cx: &mut Shared, id: i64, mode: ShortMode) -> Option<BuyList> {
    let sde = cx.sde.as_ref()?;
    let lines = match claimed_lines(snapshot, id, mode, sde, &cx.session) {
        Ok(lines) => lines,
        Err(error) => {
            report(cx, format!("Could not read the stockpile: {error}"));
            return None;
        }
    };
    let held = cx.market.held();
    let rule = snapshot.price_rule;
    let mut short: Vec<(String, &mop_core::reserve::ClaimedLine)> = lines
        .iter()
        .filter(|line| line.short > 0)
        .map(|line| {
            (
                type_name(line.line.type_id, cx.sde.as_ref(), &mut cx.notices),
                line,
            )
        })
        .collect();
    short.sort_by_cached_key(|(name, line)| (status_rank(line.status), name.to_lowercase()));
    let mut inputs = Vec::new();
    for (name, line) in short {
        let unit_volume = cx
            .sde
            .as_ref()
            .and_then(|sde| sde.item(line.line.type_id).ok().flatten())
            .and_then(|item| item.haul_volume());
        let price = match live_price(line.line.type_id, rule, &held) {
            Some(quote) => match crate::build::prices::line_price(Some(&quote), None, line.short) {
                Ok(price) => price,
                Err(_) => LinePrice::Missing,
            },
            None => LinePrice::Missing,
        };
        inputs.push(BuyInput {
            type_id: line.line.type_id,
            name,
            needed: line.short,
            from_stock: 0,
            to_buy: line.short,
            unit_volume,
            price,
        });
    }
    match buy_list(inputs) {
        Ok(buy) => Some(buy),
        Err(_) => {
            report(cx, "Could not add up the buy list.");
            None
        }
    }
}

fn freight_choices(
    ui: &mut Ui,
    routes: &[RouteRow],
    services: &[ServiceRow],
    route: &mut Option<i64>,
    service: &mut Option<i64>,
) {
    ui.horizontal(|ui| {
        ui.label("Route");
        let selected = route
            .and_then(|id| routes.iter().find(|route| route.id == id))
            .map_or_else(|| "No freight".to_owned(), route_name);
        ComboBox::from_id_salt("stockpiles buy route")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                if ui.selectable_label(route.is_none(), "No freight").clicked() {
                    *route = None;
                    *service = None;
                }
                for candidate in routes {
                    if ui
                        .selectable_label(*route == Some(candidate.id), route_name(candidate))
                        .clicked()
                    {
                        *route = Some(candidate.id);
                        *service = None;
                    }
                }
            });
        ui.add_enabled_ui(route.is_some(), |ui| {
            ui.label("Service");
            let selected = service
                .and_then(|id| services.iter().find(|service| service.id == id))
                .map_or_else(|| "No freight".to_owned(), |service| service.name.clone());
            ComboBox::from_id_salt("stockpiles buy service")
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(service.is_none(), "No freight")
                        .clicked()
                    {
                        *service = None;
                    }
                    for candidate in services {
                        if ui
                            .selectable_label(
                                *service == Some(candidate.id),
                                candidate.name.as_str(),
                            )
                            .clicked()
                        {
                            *service = Some(candidate.id);
                        }
                    }
                });
        });
    });
}

fn route_name(route: &RouteRow) -> String {
    format!("{} → {}", route.from_system, route.to_system)
}

fn table(ui: &mut Ui, cx: &Shared, buy: &BuyList) {
    let columns = [
        column("item", "Item", ColumnKind::Text, 200.0),
        column("buy", "Buy", ColumnKind::Number, 80.0),
        column("volume", "m³", ColumnKind::Number, 90.0),
        column("price", "Price", ColumnKind::Money, 120.0),
        column("value", "Value", ColumnKind::Money, 130.0),
    ];
    let rows: Vec<Row> = buy
        .rows
        .iter()
        .map(|row| Row {
            key: u64::from(row.type_id),
            depth: 0,
            cells: vec![
                Cell::text(row.name.as_str()),
                Cell::int(i128::from(row.to_buy), count_text(row.to_buy)),
                row.volume.map_or_else(Cell::missing, |volume| {
                    Cell::int(i128::from(volume.ten_thousandths()), volume.format_m3())
                }),
                price_cell(&row.price),
                row.value.map_or_else(Cell::missing, Cell::money),
            ],
        })
        .collect();
    Table::new(Id::new("stockpiles buy"), &columns).show(ui, &cx.style, cx.density, &rows, None);
}

fn status_rank(status: Status) -> u8 {
    match status {
        Status::Short => 0,
        Status::Part => 1,
        Status::Ok => 2,
    }
}

fn price_cell(price: &LinePrice) -> Cell {
    match price {
        LinePrice::Priced { per_unit, .. } => Cell::money(*per_unit),
        LinePrice::Thin { .. } | LinePrice::Missing => Cell::missing(),
    }
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

fn delivered(
    buy: &BuyList,
    routes: &[RouteRow],
    services: &[ServiceRow],
    service: Option<i64>,
    route: Option<i64>,
    star: Option<&StarMap>,
) -> Result<Option<mop_core::buylist::Delivered>, String> {
    let quote = match (route, service) {
        (Some(route_id), Some(service)) => services
            .iter()
            .find(|candidate| candidate.id == service)
            .map(|service| {
                let route_row = routes
                    .iter()
                    .find(|candidate| candidate.id == route_id)
                    .ok_or_else(|| UNKNOWN_JUMPS.to_owned())?;
                let jumps = freight::service_jumps(service, route_row, star)
                    .map_err(|error| format!("Freight: {error}"))?
                    .ok_or_else(|| UNKNOWN_JUMPS.to_owned())?;
                let cargo = buy.cargo();
                quote(&service.card, jumps, &cargo, Packing::TopUp)
                    .map_err(|error| format!("Freight: {error}"))
            })
            .transpose()?,
        _ => Some(FreightQuote {
            contracts: Vec::new(),
            total: Money::ZERO,
        }),
    };
    let Some(quote) = quote else {
        return Ok(None);
    };
    let delivered = buy
        .delivered(Some(&quote))
        .map_err(|error| format!("Could not add up the delivered total: {error:?}"))?;
    Ok(Some(delivered))
}

fn footer(
    ui: &mut Ui,
    style: &Style,
    buy: &BuyList,
    delivered: &Result<Option<mop_core::buylist::Delivered>, String>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(format!(
            "m³ {} · value {}",
            buy.volume.format_m3(),
            buy.value.format_isk()
        ));
        match delivered {
            Ok(Some(delivered)) => {
                ui.label(format!(
                    " · freight {} · collateral {} · delivered {}",
                    delivered.freight.format_isk(),
                    delivered.collateral.format_isk(),
                    delivered.total.format_isk()
                ));
                if delivered.incomplete {
                    ui.colored_label(style.stale, " incomplete");
                }
            }
            Ok(None) => {
                ui.label(" · no freight service picked");
            }
            Err(error) => {
                ui.colored_label(style.neg, error.as_str());
            }
        }
    });
}

fn copy_button(ui: &mut Ui, buy: &BuyList, cx: &mut Shared) {
    let lines = buy.rows.iter().filter(|row| row.to_buy > 0).count();
    let text = buy.multibuy_text();
    if ui
        .add_enabled(lines > 0, Button::new("Copy multibuy"))
        .on_hover_text("One line per item: name, tab, quantity. Paste into EVE's multibuy window.")
        .clicked()
    {
        ui.ctx().copy_text(text);
        cx.notices
            .push(Notice::info(format!("Copied {lines} lines for multibuy.")));
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use egui::{Color32, Shape, vec2};
    use egui_kittest::Harness;
    use mop_core::freight::RateCard;
    use mop_core::volume::Volume;
    use mop_sde::RouteKind;
    use tempfile::TempDir;

    use super::*;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a price")
    }

    fn fixture_star() -> StarMap {
        let dir = TempDir::new().expect("a temp folder");
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        mop_sde::import(&source, &db).expect("the fixture imports");
        mop_sde::Sde::open(&db)
            .expect("the fixture opens")
            .star_map()
            .expect("the map reads")
    }

    fn cargo_list() -> BuyList {
        buy_list(vec![BuyInput {
            type_id: 34,
            name: "Tritanium".to_owned(),
            needed: 10,
            from_stock: 0,
            to_buy: 10,
            unit_volume: Some(Volume::parse_decimal("1.00").expect("a volume")),
            price: LinePrice::Priced {
                total: isk("1,000.00"),
                per_unit: isk("100.00"),
                priced_at: 0,
            },
        }])
        .expect("the list adds up")
    }

    fn route(from_system: u32, to_system: u32) -> RouteRow {
        RouteRow {
            id: 1,
            from_system,
            to_system,
        }
    }

    fn service(route_id: i64, route_kind: RouteKind, jumps_override: Option<u32>) -> ServiceRow {
        ServiceRow {
            id: 7,
            route_id,
            name: "Freight".to_owned(),
            card: RateCard {
                per_jump: Some(isk("1,000,000.00")),
                ..RateCard::default()
            },
            route_kind,
            jumps_override,
        }
    }

    fn drawn_text(harness: &Harness<'static>) -> Vec<(String, Color32)> {
        fn collect(shape: &Shape, out: &mut Vec<(String, Color32)>) {
            match shape {
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                Shape::Text(text) => {
                    let color = text
                        .galley
                        .job
                        .sections
                        .first()
                        .map_or(text.fallback_color, |section| section.format.color);
                    out.push((text.galley.text().to_owned(), color));
                }
                Shape::Noop
                | Shape::Circle(_)
                | Shape::Ellipse(_)
                | Shape::LineSegment { .. }
                | Shape::Path(_)
                | Shape::Rect(_)
                | Shape::Mesh(_)
                | Shape::QuadraticBezier(_)
                | Shape::CubicBezier(_)
                | Shape::Callback(_) => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn a_missing_price_is_a_dash() {
        assert_eq!(price_cell(&LinePrice::Missing), Cell::missing());
        assert_eq!(
            price_cell(&LinePrice::Priced {
                total: Money::from_ten_thousandths(100),
                per_unit: Money::from_ten_thousandths(10),
                priced_at: 0,
            }),
            Cell::money(Money::from_ten_thousandths(10))
        );
    }

    #[test]
    fn a_route_is_named_by_its_systems() {
        let route = RouteRow {
            id: 1,
            from_system: 30_000_142,
            to_system: 30_000_144,
        };
        assert_eq!(route_name(&route), "30000142 → 30000144");
    }

    #[test]
    fn freight_charges_for_the_route_jumps_when_there_is_no_override() {
        let star = fixture_star();
        let route = route(30_000_119, 30_000_130);
        let service = service(route.id, RouteKind::Shortest, None);
        let buy = cargo_list();
        let delivered = delivered(
            &buy,
            std::slice::from_ref(&route),
            std::slice::from_ref(&service),
            Some(service.id),
            Some(route.id),
            Some(&star),
        )
        .expect("the freight is priced")
        .expect("a freight service is picked");
        let cargo = buy.cargo();
        let five = quote(&service.card, 5, &cargo, Packing::TopUp).expect("a quote");
        let zero = quote(&service.card, 0, &cargo, Packing::TopUp).expect("a quote");
        assert_eq!(delivered.freight, five.total);
        assert_eq!(delivered.freight, isk("5,000,000.00"));
        assert_eq!(zero.total, isk("0.00"));
        assert_ne!(delivered.freight, zero.total);
    }

    #[test]
    fn a_jump_override_is_used_and_zero_stays_zero() {
        let star = fixture_star();
        let route = route(30_000_119, 30_000_130);
        let buy = cargo_list();
        let three = service(route.id, RouteKind::Shortest, Some(3));
        let priced = delivered(
            &buy,
            std::slice::from_ref(&route),
            std::slice::from_ref(&three),
            Some(three.id),
            Some(route.id),
            Some(&star),
        )
        .expect("the freight is priced")
        .expect("a freight service is picked");
        assert_eq!(priced.freight, isk("3,000,000.00"));

        let zero = service(route.id, RouteKind::Shortest, Some(0));
        let priced = delivered(
            &buy,
            std::slice::from_ref(&route),
            std::slice::from_ref(&zero),
            Some(zero.id),
            Some(route.id),
            Some(&star),
        )
        .expect("the freight is priced")
        .expect("a freight service is picked");
        assert_eq!(priced.freight, isk("0.00"));
    }

    #[test]
    fn unknown_jumps_show_the_message_and_no_delivered_total() {
        let star = fixture_star();
        let route = route(30_000_119, 30_000_162);
        let service = service(route.id, RouteKind::HighSecOnly, None);
        let buy = cargo_list();
        let error = delivered(
            &buy,
            std::slice::from_ref(&route),
            std::slice::from_ref(&service),
            Some(service.id),
            Some(route.id),
            Some(&star),
        )
        .expect_err("the jumps are not known");
        assert_eq!(
            error,
            "Freight: the jumps between these two systems are not known. Set them on the service."
        );
        assert_eq!(
            delivered(
                &buy,
                std::slice::from_ref(&route),
                std::slice::from_ref(&service),
                Some(service.id),
                Some(route.id),
                None,
            ),
            Err(error.clone())
        );

        let style = Style::eve_dense();
        let shown = error.clone();
        let mut harness = Harness::builder()
            .with_size(vec2(800.0, 120.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                footer(ui, &style, &buy, &Err(shown.clone()));
            });
        harness.run_steps(2);
        let texts = drawn_text(&harness);
        assert!(
            texts
                .iter()
                .any(|(text, color)| text.as_str() == error && *color == style.neg),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|(text, _)| text.contains("delivered")));
    }

    #[test]
    fn a_map_error_shows_the_map_message() {
        let star = fixture_star();
        let route = route(30_000_119, 30_009_999);
        let service = service(route.id, RouteKind::Shortest, None);
        let buy = cargo_list();
        let error = delivered(
            &buy,
            std::slice::from_ref(&route),
            std::slice::from_ref(&service),
            Some(service.id),
            Some(route.id),
            Some(&star),
        )
        .expect_err("the system is not in the map");
        assert_eq!(error, "Freight: system 30009999 is not in the map");
    }
}
