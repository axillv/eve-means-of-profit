//! The Freight chip and its popover: the plan's route, service and contract top-up.

use egui::Ui;
use mop_core::money::Money;

use crate::build::actions::{Action, Change};
use crate::build::data::{FreightChoice, Shown};
use crate::build::page::Look;
use crate::build::popover::{self, Chip, Open, Which};
use crate::kit::character_filter;
use crate::kit::fmt::{self, Separators};
use crate::setup::SetupPanel;
use crate::theme::width;

/// One choice of the Freight popover.
enum Picked {
    Change(Change),
    Services,
}

/// The chip's value and whether it warns.
fn value(freight: &FreightChoice) -> (String, bool) {
    if freight.route.is_none() {
        return ("Not counted".to_owned(), false);
    }
    match freight
        .charged
        .and_then(|index| freight.services.get(index))
    {
        Some(service) if service.charge.is_ok() => (service.name.clone(), false),
        _ => ("No service".to_owned(), true),
    }
}

/// A service's charge, or why it cannot carry the cargo.
fn service_detail(charge: &Result<Money, String>, sep: Separators) -> String {
    match charge {
        Ok(amount) => fmt::short(*amount, sep),
        Err(reason) => reason.clone(),
    }
}

/// The Freight chip and, while open, its route and service pickers.
pub(super) fn chip(
    ui: &mut Ui,
    look: &Look,
    shown: &Shown,
    open: &mut Open,
    asked: &mut Vec<Action>,
) {
    let freight = &shown.freight;
    let (value, warn) = value(freight);
    let look_of = Chip {
        label: "Freight",
        value: &value,
        warn,
        small: false,
    };
    let (_, picked) = popover::chip(
        ui,
        &look.style,
        open,
        Which::Freight,
        look_of,
        width::POPOVER,
        |ui| {
            let style = &look.style;
            let mut picked = None;
            popover::heading(ui, style, "Route");
            if popover::option_row(ui, style, "Not counted", "", freight.route.is_none()).clicked()
            {
                picked = Some(Picked::Change(Change::Route(None)));
            }
            for (id, name) in &freight.routes {
                let marked = freight.route == Some(*id);
                if popover::option_row(ui, style, name, "", marked).clicked() {
                    picked = Some(Picked::Change(Change::Route(Some(*id))));
                }
            }
            if freight.route.is_some() {
                popover::heading(ui, style, "Service");
                if popover::option_row(ui, style, "Cheapest", "", freight.service.is_none())
                    .clicked()
                {
                    picked = Some(Picked::Change(Change::Service(None)));
                }
                for service in &freight.services {
                    let detail = service_detail(&service.charge, look.sep);
                    let marked = freight.service == Some(service.id);
                    let response = popover::option_row(ui, style, &service.name, &detail, marked);
                    let response = if service.contracts.is_empty() {
                        response
                    } else {
                        response.on_hover_text(service.contracts.join("\n"))
                    };
                    if response.clicked() {
                        picked = Some(Picked::Change(Change::Service(Some(service.id))));
                    }
                }
                if character_filter::row(
                    ui,
                    style,
                    "Top up the last contract",
                    None,
                    freight.top_up,
                ) {
                    asked.push(Action::Plan(Change::TopUp(!freight.top_up)));
                }
            }
            popover::separator(ui, style);
            if popover::link(ui, style, "Freight services").clicked() {
                picked = Some(Picked::Services);
            }
            picked
        },
    );
    if let Some(picked) = picked.flatten() {
        open.close();
        match picked {
            Picked::Change(change) => asked.push(Action::Plan(change)),
            Picked::Services => asked.push(Action::OpenSettings(SetupPanel::FreightServices)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::data::ServiceOption;

    fn service(id: i64, name: &str, charge: Result<Money, String>) -> ServiceOption {
        ServiceOption {
            id,
            name: name.to_owned(),
            charge,
            contracts: Vec::new(),
        }
    }

    fn freight(
        route: Option<i64>,
        services: Vec<ServiceOption>,
        charged: Option<usize>,
    ) -> FreightChoice {
        FreightChoice {
            routes: vec![(1, "Jita to Amarr".to_owned())],
            route,
            services,
            service: None,
            charged,
            top_up: false,
        }
    }

    #[test]
    fn the_freight_chip_says_not_counted_no_service_or_the_charged_name() {
        let ok = || Ok(Money::from_ten_thousandths(50_000_000));
        let bad = || Err("cannot carry Tritanium".to_owned());
        assert_eq!(
            value(&freight(
                None,
                vec![service(7, "Rift Haulers", ok())],
                Some(0)
            )),
            ("Not counted".to_owned(), false)
        );
        assert_eq!(
            value(&freight(
                Some(1),
                vec![service(7, "Rift Haulers", ok())],
                Some(0)
            )),
            ("Rift Haulers".to_owned(), false)
        );
        assert_eq!(
            value(&freight(Some(1), Vec::new(), None)),
            ("No service".to_owned(), true)
        );
        assert_eq!(
            value(&freight(
                Some(1),
                vec![service(7, "Rift Haulers", bad())],
                Some(0)
            )),
            ("No service".to_owned(), true)
        );
        assert_eq!(
            value(&freight(
                Some(1),
                vec![service(7, "Rift Haulers", ok())],
                Some(9)
            )),
            ("No service".to_owned(), true)
        );
    }

    #[test]
    fn a_service_shows_its_charge_or_reason() {
        assert_eq!(
            service_detail(
                &Ok(Money::from_ten_thousandths(1_000_000_000)),
                Separators::CommaDot
            ),
            "100,000"
        );
        assert_eq!(
            service_detail(
                &Err("cannot carry Tritanium".to_owned()),
                Separators::CommaDot
            ),
            "cannot carry Tritanium"
        );
    }
}
