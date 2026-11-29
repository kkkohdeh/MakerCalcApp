use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::{Method, RequestBuilder, StatusCode, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{Session, Status};
use crate::i18n::t;
use crate::shared::control::{
    ControlError, ControlResult, MAX_PRINT_SPEED_OVERRIDE_PCT, MachineAction, MachineActionKind,
    MachineCommand,
};
use crate::shared::printer::{PrintStatus, PrinterObservation};
use crate::shared::workspace::{
    DetailState, HeaterKind, OperationState, PrinterAction, PrinterActionKind,
};
use crate::state::{LanConnection, PrinterState};

const SPEED_RANGE: [u16; 2] = [10, MAX_PRINT_SPEED_OVERRIDE_PCT];
const FLOW_RANGE: [u16; 2] = [10, 999];

pub(super) fn publish_pi_controls(detail: &mut DetailState, pi: bool) {
    let machine = &mut detail.machine;
    machine.actions.clear();
    machine.speed_override_range_pct = None;
    machine.flow_override_range_pct = None;
    if !pi {
        return;
    }
    let readings = detail
        .devices
        .iter()
        .find_map(|device| device.readings.motion.as_ref());
    if readings.is_some_and(|reading| reading.speed_override_pct.is_some()) {
        machine
            .actions
            .push(MachineActionKind::SetPrintSpeedOverride);
        machine.speed_override_range_pct = Some(SPEED_RANGE);
    }
    if readings.is_some_and(|reading| reading.flow_override_pct.is_some()) {
        machine.actions.push(MachineActionKind::SetFlowOverride);
        machine.flow_override_range_pct = Some(FLOW_RANGE);
    }
}

pub(super) fn temperature_targets(snapshot: &PrinterObservation, pi: bool) -> Vec<HeaterKind> {
    let mut targets = Vec::new();
    if pi
        && matches!(
            snapshot.status,
            Some(PrintStatus::Idle | PrintStatus::Printing | PrintStatus::Paused)
        )
    {
        if let [nozzle] = snapshot.nozzles.as_slice()
            && nozzle.nozzle_temp_c.is_some()
            && nozzle.nozzle_target_temp_c.is_some()
        {
            targets.push(HeaterKind::Nozzle);
        }
        if let [bed] = snapshot.beds.as_slice()
            && bed.bed_temp_c.is_some()
            && bed.bed_target_temp_c.is_some()
        {
            targets.push(HeaterKind::Bed);
        }
    }
    targets
}

pub(super) fn live_intent(
    state: &PrinterState,
    connection_epoch: u64,
    submitted_at: Instant,
) -> bool {
    let now = Instant::now();
    state.connection == LanConnection::Connected
        && state.telemetry_ready
        && state.connection_epoch == connection_epoch
        && state.age_ms(now).is_some_and(|age| age <= 15_000)
        && now
            .checked_duration_since(submitted_at)
            .is_some_and(|age| age <= Duration::from_secs(5))
}

impl Session {
    pub(super) async fn control_printer(
        &self,
        action: PrinterAction,
        state: &watch::Sender<PrinterState>,
        operation: &watch::Sender<OperationState>,
        temperature_targets: &[HeaterKind],
    ) {
        let kind = action.kind();
        let rejected = |message: String| OperationState::Rejected {
            action: kind,
            message,
        };
        let stale = || rejected(t!("printers.prusalink.control_unavailable").into_owned());
        let Some((action, remote)) = action.into_permitted(&state.borrow()) else {
            operation.send_replace(stale());
            return;
        };
        let request = match action {
            PrinterAction::SetTemperatureTarget {
                heater,
                target_c,
                connection_epoch,
                submitted_at,
            } if temperature_targets.contains(&heater) && target_c <= heater.max_target_c() => {
                let permitted = || {
                    let state = state.borrow();
                    live_intent(&state, connection_epoch, submitted_at)
                        && state.telemetry.print_state == PrintStatus::Idle
                        && remote.as_ref().is_none_or(|(permit, permission)| {
                            permit.permits_intent(&state, *permission)
                        })
                };
                if !permitted() {
                    operation.send_replace(stale());
                    return;
                }
                let current = self.get::<Status>("/api/v1/status").await;
                if !matches!(current, Ok(Some(status)) if status.printer.idle_heater(heater))
                    || !permitted()
                {
                    operation.send_replace(stale());
                    return;
                }
                match heater {
                    HeaterKind::Nozzle => self.post_control(
                        "/api/printer/tool",
                        json!({"command": "target", "targets": {"tool0": target_c}}),
                    ),
                    HeaterKind::Bed => self.post_control(
                        "/api/printer/bed",
                        json!({"command": "target", "target": target_c}),
                    ),
                }
            }
            PrinterAction::PausePrint(context)
            | PrinterAction::ResumePrint(context)
            | PrinterAction::CancelPrint(context) => {
                let job_id = {
                    let state = state.borrow();
                    state
                        .observed_job_id()
                        .filter(|_| state.permits_print_control(kind, &context))
                };
                let Some(id) = job_id else {
                    operation.send_replace(stale());
                    return;
                };
                if kind == PrinterActionKind::ResumePrint {
                    let current = self.get::<Status>("/api/v1/status").await;
                    let ready_job_matches = current.ok().flatten().is_some_and(|status| {
                        status.job.as_ref().and_then(|job| job.id) == Some(id)
                            && status.printer.state.eq_ignore_ascii_case("PAUSED")
                    });
                    let state = state.borrow();
                    if !ready_job_matches
                        || !state.permits_print_control(kind, &context)
                        || remote.as_ref().is_some_and(|(permit, permission)| {
                            !permit.permits_intent(&state, *permission)
                        })
                    {
                        operation.send_replace(stale());
                        return;
                    }
                }
                let (method, suffix) = match kind {
                    PrinterActionKind::PausePrint => (Method::PUT, "/pause"),
                    PrinterActionKind::ResumePrint => (Method::PUT, "/resume"),
                    _ => (Method::DELETE, ""),
                };
                self.request(method, &format!("/api/v1/job/{id}{suffix}"))
            }
            _ => {
                operation.send_replace(stale());
                return;
            }
        };
        operation.send_replace(OperationState::Sending(kind));
        let outcome = match self.send(request).await.map(|response| response.status()) {
            Ok(StatusCode::NO_CONTENT) => OperationState::Accepted(kind),
            Ok(code) if code.is_client_error() => {
                rejected(t!("printers.prusalink.control_rejected").into_owned())
            }
            _ => OperationState::Unknown(kind),
        };
        operation.send_replace(outcome);
    }

    pub(super) async fn control_machine(
        &self,
        command: MachineCommand,
        state: &watch::Sender<PrinterState>,
        detail: &watch::Sender<Arc<DetailState>>,
        active: &watch::Receiver<bool>,
    ) {
        let result = {
            let state = state.borrow();
            let detail = detail.borrow();
            pi_machine_request(&command, &state, &detail, *active.borrow())
        };
        let result = match result {
            Ok((path, payload)) => {
                let request = self.post_control(path, payload);
                match self.send(request).await.map(|response| response.status()) {
                    Ok(StatusCode::NO_CONTENT) => ControlResult::Accepted,
                    Ok(code) if code.is_client_error() => {
                        ControlResult::Rejected(ControlError::PrinterRejected)
                    }
                    _ => ControlResult::Unknown,
                }
            }
            Err(error) => ControlResult::Rejected(error),
        };
        let _ = command.reply.send(result);
    }

    pub(super) fn post_control(&self, path: &str, payload: Value) -> RequestBuilder {
        self.request(Method::POST, path)
            .header(CONTENT_TYPE, "application/json")
            .body(payload.to_string())
    }
}

fn pi_machine_request(
    command: &MachineCommand,
    state: &PrinterState,
    detail: &DetailState,
    active: bool,
) -> Result<(&'static str, Value), ControlError> {
    command.action.validate()?;
    if !detail.live || !detail.machine.actions.contains(&command.action.kind()) {
        return Err(ControlError::Unsupported);
    }
    if command.reply.is_closed()
        || !live_intent(state, command.connection_epoch, command.submitted_at)
        || !command.permits(state, active)
        || !detail
            .machine
            .allows_print_adjustment(state.telemetry.print_state)
        || command
            .job_target
            .as_ref()
            .is_some_and(|target| !state.matches_machine_job_target(target))
    {
        return Err(ControlError::InvalidState);
    }
    let flow_range = detail
        .machine
        .flow_override_range_pct
        .map(|[min, max]| min..=max);
    match command.action {
        MachineAction::SetPrintSpeedOverride { percent }
            if (SPEED_RANGE[0]..=SPEED_RANGE[1]).contains(&percent) =>
        {
            Ok((
                "/api/printer/printhead",
                json!({"command": "speed", "factor": percent}),
            ))
        }
        MachineAction::SetFlowOverride { percent }
            if flow_range.is_some_and(|range| range.contains(&percent)) =>
        {
            Ok((
                "/api/printer/tool",
                json!({"command": "flowrate", "factor": percent}),
            ))
        }
        _ => Err(ControlError::InvalidData),
    }
}
