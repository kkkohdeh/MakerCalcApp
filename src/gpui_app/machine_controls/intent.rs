use super::{Context, ControlResult, LocalPrinterId, ToastKind, machine_result_message, motion, t};
use super::{Control, PrinterEntry};
use crate::shared::control::{Axis, ControlError, MachineAction};
use crate::shared::workspace::{Device, ResourceId};

pub(super) fn fan_range(printer: &PrinterEntry, id: ResourceId) -> Option<[u8; 2]> {
    control_device(printer, id)?
        .output_control_range_pct
        .filter(|[min, max]| min <= max && *max <= 100)
}

pub(super) fn control_device(printer: &PrinterEntry, id: ResourceId) -> Option<&Device> {
    printer
        .detail_state
        .devices
        .iter()
        .find(|device| device.id == id)
}

pub(super) fn observed_flow(printer: &PrinterEntry) -> Option<f64> {
    printer
        .detail_state
        .devices
        .iter()
        .filter(|device| {
            device.motion_source == Some(crate::shared::machine::MotionSource::CommandInterpreter)
        })
        .find_map(|device| device.readings.motion.as_ref()?.flow_override_pct)
        .filter(|value| value.is_finite())
}

pub(super) fn parse_decimal(value: &str) -> Result<f64, ControlError> {
    value
        .trim()
        .replace(',', ".")
        .parse::<f64>()
        .map_err(|_| ControlError::InvalidData)
}

pub(super) fn action(
    printer: &PrinterEntry,
    control: Control,
    value: &str,
) -> Result<MachineAction, ControlError> {
    let integer = || {
        value
            .trim()
            .parse::<u16>()
            .map_err(|_| ControlError::InvalidData)
    };
    let machine = &printer.detail_state.machine;
    let action = match control {
        Control::Speed => {
            let percent = integer()?;
            let [min, max] = machine
                .speed_override_range_pct
                .ok_or(ControlError::Unsupported)?;
            if !(min..=max).contains(&percent) {
                return Err(ControlError::InvalidData);
            }
            MachineAction::SetPrintSpeedOverride { percent }
        }
        Control::Flow([min, max]) => {
            let percent = integer()?;
            if !(min..=max).contains(&percent) {
                return Err(ControlError::InvalidData);
            }
            MachineAction::SetFlowOverride { percent }
        }
        Control::ZOffset => {
            let offset_mm = parse_decimal(value)?;
            let [min, max] = machine.z_offset_range_mm.ok_or(ControlError::Unsupported)?;
            if !(min..=max).contains(&offset_mm) {
                return Err(ControlError::InvalidData);
            }
            MachineAction::SetZOffset { offset_mm }
        }
        Control::Fan(fan_id) => {
            let percent = integer()?;
            let range = fan_range(printer, fan_id).ok_or(ControlError::Unsupported)?;
            if !(u16::from(range[0])..=u16::from(range[1])).contains(&percent) {
                return Err(ControlError::InvalidData);
            }
            MachineAction::SetFanPower {
                fan_id,
                percent: u8::try_from(percent).map_err(|_| ControlError::InvalidData)?,
            }
        }
        Control::FanEnabled(fan_id, enabled) => MachineAction::SetFanEnabled { fan_id, enabled },
        Control::Camera(camera_id, enabled) => {
            MachineAction::SetCameraStreamEnabled { camera_id, enabled }
        }
        Control::Calibration(kind) => MachineAction::RunCalibration { kind },
        Control::Home => MachineAction::HomeAxes {
            axes: vec![Axis::X, Axis::Y, Axis::Z],
        },
        Control::Move(axis) => MachineAction::MoveAxisRelative {
            axis,
            distance_mm: parse_decimal(value)?,
            speed_mm_s: None,
        },
        Control::Extrude(nozzle_id) => {
            let length_mm = parse_decimal(value)?;
            let limit = control_device(printer, nozzle_id)
                .and_then(|device| device.extrusion_limit_mm)
                .ok_or(ControlError::InvalidState)?;
            if length_mm.abs() > limit {
                return Err(ControlError::InvalidData);
            }
            MachineAction::ExtrudeFilament {
                nozzle_id,
                length_mm,
                speed_mm_s: None,
                target_c: None,
            }
        }
        Control::ClearPlate => MachineAction::ConfirmBuildPlateCleared,
        Control::AutoShutdown(enabled) => MachineAction::SetAutoShutdown {
            enabled,
            delay_s: if enabled {
                let seconds: u32 = value
                    .trim()
                    .parse()
                    .map_err(|_| ControlError::InvalidData)?;
                let step = machine
                    .auto_shutdown_delay_step_s
                    .ok_or(ControlError::Unsupported)?;
                if step == 0 || !seconds.is_multiple_of(step) {
                    return Err(ControlError::InvalidData);
                }
                seconds
            } else {
                0
            },
        },
        Control::Name => MachineAction::SetDeviceName {
            name: value.trim().into(),
        },
        Control::Acknowledge(alert_id) => MachineAction::AcknowledgePrinterAlert { alert_id },
        Control::Peripheral(peripheral) => super::peripherals::action(printer, peripheral, value)?,
    };
    action.validate()?;
    Ok(action)
}

impl super::MakerCalcGpuiApp {
    pub(in crate::gpui_app) fn track_machine_request(
        &mut self,
        id: LocalPrinterId,
        session: u64,
        epoch: u64,
        action: MachineAction,
        receiver: tokio::sync::oneshot::Receiver<ControlResult>,
        cx: &mut Context<Self>,
    ) {
        let deleted_file = match &action {
            MachineAction::DeleteFile { file_id } => Some(*file_id),
            _ => None,
        };
        let is_motion = matches!(
            action,
            MachineAction::DisableMotors
                | MachineAction::HomeAxes { .. }
                | MachineAction::MoveAxisRelative { .. }
        );
        if is_motion {
            self.machine_controls.motion.feedback = Some(motion::Feedback {
                printer: id,
                session,
                epoch,
                action,
                result: None,
            });
        }
        let task = cx.spawn(async move |app, cx| {
            let result = receiver.await.unwrap_or(ControlResult::Unknown);
            let _ = app.update(cx, |app, cx| {
                app.machine_controls.finish(id, session, epoch);
                app.finish_extrusion(id, session, epoch, result, cx);
                if !app.printers.get(&id).is_some_and(|p| {
                    p.session_generation == session && p.state.connection_epoch == epoch
                }) {
                    return;
                }
                if is_motion
                    && let Some(feedback) = &mut app.machine_controls.motion.feedback
                    && feedback.printer == id
                    && feedback.session == session
                    && feedback.epoch == epoch
                {
                    feedback.result = Some(result);
                    cx.notify();
                    return;
                }
                if result == ControlResult::Accepted
                    && let Some(file) = deleted_file
                {
                    if app.selected == Some(id) && app.selected_file == Some(file) {
                        app.selected_file = None;
                    }
                    if let Some(printer) = app.printers.get(&id) {
                        let _ = printer
                            .detail
                            .requests
                            .try_send(crate::shared::workspace::DetailRequest::ListFiles);
                    }
                }
                let (tone, message) = match result {
                    ControlResult::Accepted => (
                        ToastKind::Info,
                        t!("printers.controls.accepted").into_owned(),
                    ),
                    ControlResult::Unknown => (
                        ToastKind::Warning,
                        t!("printers.controls.uncertain").into_owned(),
                    ),
                    ControlResult::Rejected(error) => {
                        (ToastKind::Error, machine_result_message(error))
                    }
                };
                app.push_toast(tone, message, None, cx);
                cx.notify();
            });
        });
        self.machine_controls
            .tasks
            .insert(id, (session, epoch, task));
        cx.notify();
    }
}
