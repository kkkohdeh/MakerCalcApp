//! Routes a file's materials to station slots and compares its plan with the printer's readings.
use std::collections::BTreeMap;

use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, Context, IntoElement as _, ParentElement as _, Styled as _, div, px};

use super::{Button, MakerCalcGpuiApp, t};
use crate::gpui_app::{PrinterEntry, materials::parse_hex_color};
use crate::shared::gcode::{GcodeFacts, GcodeMaterialChannel};
use crate::shared::machine::SupplyKind;
use crate::shared::telemetry::{ElementId, FilamentSupplyTelemetry};
use crate::shared::workspace::{MaterialAssignment, ResourceId};

pub(in crate::gpui_app) type Assignments = BTreeMap<u32, ElementId>;

/// `PLA+`, `PLA-CF` and `PLA Basic` share a family; `PET` and `PETG` do not.
fn family(material: &str) -> String {
    material
        .trim()
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_uppercase()
}

fn differs(file: &str, printer: &str) -> bool {
    let (file, printer) = (family(file), family(printer));
    !file.is_empty() && !printer.is_empty() && file != printer
}

/// Suggests only unambiguous slots: same material and color, or the single slot of that material.
fn suggest(channels: &[GcodeMaterialChannel], slots: &[&FilamentSupplyTelemetry]) -> Assignments {
    channels
        .iter()
        .filter_map(|channel| {
            let wanted = family(channel.material.as_deref()?);
            let candidates: Vec<_> = slots
                .iter()
                .filter(|slot| {
                    slot.filament_present != Some(false)
                        && slot.material.as_deref().map(family).as_ref() == Some(&wanted)
                })
                .collect();
            let slot = candidates
                .iter()
                .find(|slot| {
                    channel
                        .color
                        .as_deref()
                        .zip(slot.color.as_deref())
                        .is_some_and(|(file, slot)| file.eq_ignore_ascii_case(slot))
                })
                .or_else(|| candidates.first().filter(|_| candidates.len() == 1))?;
            Some((channel.id, slot.id))
        })
        .collect()
}

/// Advisory only: the printer's own readings may be incomplete, so nothing here blocks a print.
fn mismatches(
    facts: &GcodeFacts,
    nozzles_mm: &[f64],
    station: Option<(&Assignments, &[&FilamentSupplyTelemetry])>,
    loaded: Option<&str>,
) -> Vec<String> {
    let mut found = Vec::new();
    if let Some(planned) = facts.print.nozzle_diameter_mm
        && let Some(&installed) = nozzles_mm.first()
        && nozzles_mm.iter().all(|mm| (mm - planned).abs() > 0.01)
    {
        found.push(
            t!(
                "printers.confirmations.start.check_nozzle",
                file = planned,
                printer = installed
            )
            .into_owned(),
        );
    }
    if let Some((assignments, slots)) = station {
        for channel in &facts.material_channels {
            let slot = assignments
                .get(&channel.id)
                .and_then(|id| slots.iter().find(|slot| slot.id == *id));
            if let Some(slot) = slot
                && let (Some(file), Some(printer)) = (&channel.material, &slot.material)
                && differs(file, printer)
            {
                found.push(
                    t!(
                        "printers.confirmations.start.check_slot",
                        channel = u64::from(channel.id) + 1,
                        file = file,
                        number = slot.id.0,
                        printer = printer
                    )
                    .into_owned(),
                );
            }
        }
    } else if let Some(printer) = loaded {
        let planned: Vec<&str> = if facts.material_channels.is_empty() {
            facts.filament.material.iter().map(String::as_str).collect()
        } else {
            facts
                .material_channels
                .iter()
                .filter_map(|channel| channel.material.as_deref())
                .collect()
        };
        // Slicers join several filaments with `;`; only a single material has one answer.
        if let [file] = planned[..]
            && !file.contains(';')
            && differs(file, printer)
        {
            found.push(
                t!(
                    "printers.confirmations.start.check_material",
                    file = file,
                    printer = printer
                )
                .into_owned(),
            );
        }
    }
    found
}

fn slots(printer: &PrinterEntry) -> Vec<&FilamentSupplyTelemetry> {
    printer
        .detail_state
        .machine
        .supplies
        .iter()
        .filter(|supply| supply.kind == SupplyKind::StationSlot)
        .map(|supply| &supply.reading)
        .collect()
}

fn facts(printer: &PrinterEntry, file: ResourceId) -> Option<&GcodeFacts> {
    let details = printer.detail_state.file_details.get(&file)?;
    details.value.as_ref().map(|details| &details.analysis)
}

fn channels(printer: &PrinterEntry, file: ResourceId) -> &[GcodeMaterialChannel] {
    facts(printer, file)
        .map(|facts| facts.material_channels.as_slice())
        .unwrap_or_default()
}

fn suggested(printer: &PrinterEntry, file: ResourceId) -> Assignments {
    suggest(channels(printer, file), &slots(printer))
}

/// `None` while a material of the file still has no slot.
fn complete(
    printer: &PrinterEntry,
    file: ResourceId,
    assignments: &Assignments,
) -> Option<Vec<MaterialAssignment>> {
    channels(printer, file)
        .iter()
        .map(|channel| {
            Some(MaterialAssignment {
                channel_id: channel.id,
                supply_id: *assignments.get(&channel.id)?,
            })
        })
        .collect()
}

pub(super) fn warnings(
    printer: &PrinterEntry,
    file: ResourceId,
    station: Option<&Assignments>,
) -> Vec<String> {
    let Some(facts) = facts(printer, file) else {
        return Vec::new();
    };
    let nozzles: Vec<f64> = printer
        .detail_state
        .devices
        .iter()
        .filter_map(|device| device.nozzle_diameter_mm)
        .collect();
    let slots = slots(printer);
    let supplies = &printer.detail_state.machine.supplies;
    let loaded = supplies
        .iter()
        .find(|supply| supply.reading.is_active == Some(true))
        .or_else(|| supplies.first().filter(|_| supplies.len() == 1))
        .and_then(|supply| supply.reading.material.as_deref());
    mismatches(
        facts,
        &nozzles,
        station.map(|assignments| (assignments, slots.as_slice())),
        loaded,
    )
}

impl MakerCalcGpuiApp {
    pub(super) fn prints_from_station(&self, printer: &PrinterEntry) -> bool {
        self.print_material_station
            && printer
                .detail_state
                .capabilities
                .start_with_material_station
    }

    pub(super) fn set_print_material_station(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.print_material_station = enabled;
        if enabled
            && self.print_material_assignments.is_empty()
            && let Some(pending) = &self.pending_print
            && let Some(printer) = self.printers.get(&pending.printer_id)
        {
            self.print_material_assignments = suggested(printer, pending.file_id);
        }
        cx.notify();
    }

    /// The assignments to send, or `None` while the station still needs a choice.
    pub(super) fn start_print_assignments(&self) -> Option<Vec<MaterialAssignment>> {
        let station = self.pending_print.as_ref().and_then(|pending| {
            let printer = self.printers.get(&pending.printer_id)?;
            self.prints_from_station(printer)
                .then_some((printer, pending.file_id))
        });
        station.map_or(Some(Vec::new()), |(printer, file)| {
            complete(printer, file, &self.print_material_assignments)
        })
    }

    pub(super) fn render_material_assignments(
        &self,
        printer: &PrinterEntry,
        file: ResourceId,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let channels = channels(printer, file);
        let slots: Vec<FilamentSupplyTelemetry> = slots(printer).into_iter().cloned().collect();
        let help = if channels.is_empty() {
            t!("printers.confirmations.start.material_unreported")
        } else if complete(printer, file, &self.print_material_assignments).is_none() {
            t!("printers.confirmations.start.material_missing")
        } else {
            t!("printers.confirmations.start.material_help")
        };
        v_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .children(channels.iter().map(|channel| {
                let channel_id = channel.id;
                let name = t!(
                    "files.details.slicing.material_channel",
                    number = u64::from(channel_id) + 1
                )
                .into_owned();
                let label = channel
                    .material
                    .as_ref()
                    .map_or_else(|| name.clone(), |material| format!("{name} · {material}"));
                let chosen = self.print_material_assignments.get(&channel_id).copied();
                let position = slots.iter().position(|slot| Some(slot.id) == chosen);
                let app = cx.entity();
                let menu_slots = slots.clone();
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_none()
                            .size(px(14.))
                            .rounded_full()
                            .border_1()
                            .border_color(cx.theme().border)
                            .when_some(
                                channel.color.as_deref().and_then(parse_hex_color),
                                |swatch, color| swatch.bg(color),
                            ),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(label))
                    .child(
                        Button::new(("start-print-material", channel_id as usize))
                            .outline()
                            .small()
                            .popup_trigger()
                            .disabled(closing || slots.is_empty())
                            .accessibility_label(
                                t!(
                                    "printers.confirmations.start.material_select",
                                    channel = name
                                )
                                .into_owned(),
                            )
                            .label(position.map_or_else(
                                || t!("printers.confirmations.start.material_choose").into_owned(),
                                |index| slot_label(&slots[index]),
                            ))
                            .select_menu(position.unwrap_or(0), move |mut menu, _, _| {
                                for slot in &menu_slots {
                                    let app = app.clone();
                                    let id = slot.id;
                                    menu = menu.item(
                                        PopupMenuItem::new(slot_label(slot))
                                            .checked(Some(id) == chosen)
                                            .disabled(slot.filament_present == Some(false))
                                            .on_click(move |_, _, cx| {
                                                app.update(cx, |app, cx| {
                                                    app.print_material_assignments
                                                        .insert(channel_id, id);
                                                    cx.notify();
                                                });
                                            }),
                                    );
                                }
                                menu
                            }),
                    )
            }))
            .child(
                div()
                    .text_xs()
                    .whitespace_normal()
                    .text_color(cx.theme().muted_foreground)
                    .child(help),
            )
            .into_any_element()
    }
}

fn slot_label(slot: &FilamentSupplyTelemetry) -> String {
    let name = t!("printers.overview.slot", number = slot.id.0);
    let content = if slot.filament_present == Some(false) {
        Some(t!("printers.materials.empty").into_owned())
    } else {
        slot.material.clone()
    };
    content.map_or_else(
        || name.clone().into_owned(),
        |content| format!("{name} · {content}"),
    )
}

#[cfg(test)]
#[path = "../../../test/gpui_app/start_print/test.rs"]
mod tests;
