//! Queue, print-object, power, light and extrusion-tuning controls reported by the printer.
use gpui_kit::component::Sizable as _;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::{AnyElement, Context, IntoElement as _};

use super::intent::parse_decimal;
use super::{
    Button, Choice, Control, ControlError, K, LocalPrinterId, MachineAction, MakerCalcGpuiApp,
    PrinterEntry, ResourceId, availability, localized_decimal, t,
};
use crate::gpui_app::overview::readings::presentation::device_name;
use crate::shared::machine::Retraction;
use crate::shared::printer::PrintStatus;
use crate::shared::workspace::{Device, QueueStatus, ReadStatus};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum RetractionField {
    Length,
    Speed,
    ExtraRecovery,
    RecoverySpeed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Peripheral {
    QueuePaused(bool),
    RemoveQueued(ResourceId),
    ExcludeObject(ResourceId),
    Power(ResourceId, bool),
    Light(ResourceId),
    PressureAdvance(ResourceId),
    Retraction(RetractionField),
}

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Queue,
    Objects,
    Retraction,
}

impl Menu {
    fn label(self) -> String {
        match self {
            Self::Queue => t!("printers.queue.title"),
            Self::Objects => t!("printers.controls.exclude_object"),
            Self::Retraction => t!("printers.controls.retraction"),
        }
        .into_owned()
    }
}

impl Peripheral {
    fn menu(self) -> Option<Menu> {
        match self {
            Self::QueuePaused(_) | Self::RemoveQueued(_) => Some(Menu::Queue),
            Self::ExcludeObject(_) => Some(Menu::Objects),
            Self::Retraction(_) => Some(Menu::Retraction),
            Self::Power(..) | Self::Light(_) | Self::PressureAdvance(_) => None,
        }
    }
}

impl Control {
    /// Lists of unknown length open from one button instead of flooding the row.
    pub(super) fn is_grouped(self) -> bool {
        matches!(self, Self::Peripheral(peripheral) if peripheral.menu().is_some())
    }
}

fn retraction(printer: &PrinterEntry) -> Option<[f64; 4]> {
    let Retraction {
        length_mm,
        speed_mm_s,
        extra_recovery_mm,
        recovery_speed_mm_s,
    } = printer
        .detail_state
        .devices
        .iter()
        .find_map(|device| device.readings.retraction.as_ref())?;
    // The printer replaces all four values at once, so an unknown one cannot be preserved.
    Some([
        (*length_mm)?,
        (*speed_mm_s)?,
        (*extra_recovery_mm)?,
        (*recovery_speed_mm_s)?,
    ])
}

fn printing(printer: &PrinterEntry) -> bool {
    matches!(
        printer.state.telemetry.print_state,
        PrintStatus::Printing | PrintStatus::Paused
    )
}

fn light(printer: &PrinterEntry, id: ResourceId) -> Option<&Device> {
    let lights = printer.detail_state.lights.value.iter().flatten();
    lights.into_iter().find(|device| device.id == id)
}

pub(super) fn choices(printer: &PrinterEntry) -> Vec<Choice> {
    let detail = &printer.detail_state;
    let supports = |kind| detail.machine.actions.contains(&kind);
    let mut choices = Vec::new();
    let mut add = |label: std::borrow::Cow<'_, str>, peripheral, value| {
        choices.push(Choice {
            label: label.into_owned(),
            control: Control::Peripheral(peripheral),
            value,
        });
    };
    if let Some(queue) = &detail.queue.value {
        if supports(K::SetPrintQueuePaused) {
            match queue.status {
                QueueStatus::Ready | QueueStatus::Running => add(
                    t!("printers.controls.queue_pause"),
                    Peripheral::QueuePaused(true),
                    None,
                ),
                QueueStatus::Paused if !queue.entries.is_empty() => add(
                    if printing(printer) {
                        t!("printers.controls.queue_resume")
                    } else {
                        t!("printers.controls.queue_start")
                    },
                    Peripheral::QueuePaused(false),
                    None,
                ),
                QueueStatus::Paused | QueueStatus::Unknown => {}
            }
        }
        if supports(K::RemoveQueuedPrint) {
            for entry in &queue.entries {
                add(
                    t!("printers.controls.queue_remove", name = entry.display_name),
                    Peripheral::RemoveQueued(entry.id),
                    None,
                );
            }
        }
    }
    if supports(K::ExcludePrintObject) && printing(printer) {
        for object in detail.print_objects.value.iter().flatten() {
            if object.excluded == Some(false) {
                add(
                    if object.current == Some(true) {
                        t!(
                            "printers.controls.object_current",
                            name = object.display_name
                        )
                    } else {
                        object.display_name.as_str().into()
                    },
                    Peripheral::ExcludeObject(object.id),
                    None,
                );
            }
        }
    }
    for device in detail.power_devices.value.iter().flatten() {
        if device.actions.contains(&K::SetPowerEnabled)
            && let Some(enabled) = device.enabled
        {
            add(
                if enabled {
                    t!("printers.controls.power_off", name = device.display_name)
                } else {
                    t!("printers.controls.power_on", name = device.display_name)
                },
                Peripheral::Power(device.id, !enabled),
                None,
            );
        }
    }
    for device in detail.lights.value.iter().flatten() {
        if device.actions.contains(&K::SetLightBrightness)
            && let Some([min, max]) = device.output_control_range_pct
        {
            let current = device.output_pct.map_or(f64::from(max), |value| {
                value.round().clamp(f64::from(min), f64::from(max))
            });
            add(
                t!("printers.controls.light", name = device.display_name),
                Peripheral::Light(device.id),
                Some(current.to_string()),
            );
        }
    }
    for device in &detail.devices {
        if device.actions.contains(&K::SetPressureAdvance)
            && let Some(extrusion) = &device.readings.extrusion
            && let Some(current) = extrusion.pressure_advance_s
        {
            add(
                t!(
                    "printers.controls.resource",
                    action = t!("printers.controls.pressure_advance"),
                    resource = device_name(device, &detail.devices, rust_i18n::locale().as_ref())
                ),
                Peripheral::PressureAdvance(device.id),
                Some(localized_decimal(&current.to_string())),
            );
        }
    }
    if supports(K::SetRetraction)
        && let Some([length, speed, extra, recovery]) = retraction(printer)
    {
        use RetractionField as F;
        for (field, label, current) in [
            (F::Length, t!("printers.controls.retraction_length"), length),
            (F::Speed, t!("printers.controls.retraction_speed"), speed),
            (
                F::ExtraRecovery,
                t!("printers.controls.retraction_extra"),
                extra,
            ),
            (
                F::RecoverySpeed,
                t!("printers.controls.retraction_recovery_speed"),
                recovery,
            ),
        ] {
            add(
                label,
                Peripheral::Retraction(field),
                Some(localized_decimal(&current.to_string())),
            );
        }
    }
    choices
}

pub(super) fn available(
    printer: &PrinterEntry,
    peripheral: Peripheral,
) -> Result<(), ControlError> {
    let status = printer.state.telemetry.print_state;
    let idle = matches!(
        status,
        PrintStatus::Idle | PrintStatus::Completed | PrintStatus::Cancelled
    );
    let allowed = match peripheral {
        // Resuming an idle queue starts a print now, so it follows the same rule as Start print.
        Peripheral::QueuePaused(false) => {
            if printer.detail_state.queue.status == ReadStatus::Loading {
                return Err(ControlError::Busy);
            }
            printing(printer) || printer.detail_state.permits_start_from(status)
        }
        Peripheral::ExcludeObject(_) => printing(printer),
        Peripheral::Power(..) | Peripheral::Retraction(_) => idle,
        _ => idle || printing(printer),
    };
    allowed.then_some(()).ok_or(ControlError::InvalidState)
}

pub(super) fn action(
    printer: &PrinterEntry,
    peripheral: Peripheral,
    value: &str,
) -> Result<MachineAction, ControlError> {
    Ok(match peripheral {
        Peripheral::QueuePaused(paused) => MachineAction::SetPrintQueuePaused { paused },
        Peripheral::RemoveQueued(queue_item_id) => {
            MachineAction::RemoveQueuedPrint { queue_item_id }
        }
        Peripheral::ExcludeObject(object_id) => MachineAction::ExcludePrintObject { object_id },
        Peripheral::Power(device_id, enabled) => {
            MachineAction::SetPowerEnabled { device_id, enabled }
        }
        Peripheral::Light(light_id) => {
            let percent = value
                .trim()
                .parse::<u8>()
                .map_err(|_| ControlError::InvalidData)?;
            let [min, max] = light(printer, light_id)
                .and_then(|device| device.output_control_range_pct)
                .ok_or(ControlError::Unsupported)?;
            if !(min..=max).contains(&percent) {
                return Err(ControlError::InvalidData);
            }
            MachineAction::SetLightBrightness { light_id, percent }
        }
        Peripheral::PressureAdvance(nozzle_id) => MachineAction::SetPressureAdvance {
            nozzle_id,
            advance_s: parse_decimal(value)?,
        },
        Peripheral::Retraction(field) => {
            let mut values = retraction(printer).ok_or(ControlError::InvalidState)?;
            values[field as usize] = parse_decimal(value)?;
            let [
                length_mm,
                speed_mm_s,
                extra_recovery_mm,
                recovery_speed_mm_s,
            ] = values;
            MachineAction::SetRetraction {
                length_mm,
                speed_mm_s,
                extra_recovery_mm,
                recovery_speed_mm_s,
            }
        }
    })
}

pub(super) fn hint(printer: Option<&PrinterEntry>, control: Control) -> Option<String> {
    let Control::Peripheral(peripheral) = control else {
        return None;
    };
    Some(
        match peripheral {
            Peripheral::QueuePaused(true) => t!("printers.controls.queue_pause_help"),
            Peripheral::QueuePaused(false) => {
                let printer = printer?;
                let next = printer.detail_state.queue.value.as_ref()?.entries.first()?;
                if printing(printer) {
                    t!("printers.controls.queue_resume_help")
                } else {
                    t!(
                        "printers.controls.queue_start_help",
                        name = next.display_name
                    )
                }
            }
            Peripheral::RemoveQueued(_) => t!("printers.controls.queue_remove_help"),
            Peripheral::ExcludeObject(_) => t!("printers.controls.exclude_help"),
            Peripheral::Power(_, true) => t!("printers.controls.power_on_help"),
            Peripheral::Power(_, false) => t!("printers.controls.power_off_help"),
            Peripheral::Light(id) => {
                let [min, max] = light(printer?, id)?.output_control_range_pct?;
                t!("printers.controls.light_range", min = min, max = max)
            }
            Peripheral::PressureAdvance(_) => t!("printers.controls.pressure_advance_help"),
            Peripheral::Retraction(_) => t!("printers.controls.retraction_help"),
        }
        .into_owned(),
    )
}

pub(super) fn submit_label(peripheral: Peripheral) -> String {
    match peripheral {
        Peripheral::QueuePaused(true) => t!("printers.controls.queue_pause"),
        Peripheral::QueuePaused(false) => t!("printers.controls.queue_confirm"),
        Peripheral::RemoveQueued(_) => t!("printers.controls.queue_remove_confirm"),
        Peripheral::ExcludeObject(_) => t!("printers.controls.exclude_confirm"),
        Peripheral::Power(_, true) => t!("printers.controls.power_on_confirm"),
        Peripheral::Power(_, false) => t!("printers.controls.power_off_confirm"),
        _ => t!("printers.controls.send"),
    }
    .into_owned()
}

/// One menu button per reported group; every entry still opens its own confirmation.
pub(super) fn menus(
    id: LocalPrinterId,
    printer: &PrinterEntry,
    choices: &[Choice],
    pending: bool,
    cx: &mut Context<MakerCalcGpuiApp>,
) -> Vec<AnyElement> {
    [Menu::Queue, Menu::Objects, Menu::Retraction]
        .into_iter()
        .filter_map(|menu| {
            let entries: Vec<_> = choices
                .iter()
                .filter(|choice| {
                    matches!(choice.control, Control::Peripheral(item) if item.menu() == Some(menu))
                })
                .map(|choice| {
                    let blocked = availability(printer, choice.control, pending).is_err();
                    (choice.clone(), blocked)
                })
                .collect();
            if entries.is_empty() {
                return None;
            }
            let app = cx.entity().downgrade();
            Some(
                Button::new(("machine-control-menu", menu as usize))
                    .outline()
                    .small()
                    .label(menu.label())
                    .popup_trigger()
                    .disabled(entries.iter().all(|(_, blocked)| *blocked))
                    .dropdown_menu(move |mut popup, _, _| {
                        for (choice, blocked) in &entries {
                            let (choice, app) = (choice.clone(), app.clone());
                            popup = popup.item(
                                PopupMenuItem::new(choice.label.clone())
                                    .disabled(*blocked)
                                    .on_click(move |_, window, cx| {
                                        let _ = app.update(cx, |app, cx| {
                                            app.open_machine_editor(id, choice.clone(), window, cx)
                                        });
                                    }),
                            );
                        }
                        popup.scrollable(true)
                    })
                    .into_any_element(),
            )
        })
        .collect()
}
