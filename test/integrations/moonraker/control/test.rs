use std::sync::Arc;

use super::*;
use crate::shared::control::RemoteSession;
use crate::state::LocalPrinterId;

fn printing() -> PrinterState {
    let mut state = PrinterState::new(LocalPrinterId(1));
    state.connection = LanConnection::Connected;
    state.telemetry_ready = true;
    state.last_valid_at = Some(Instant::now());
    state.telemetry.print_state = PrintStatus::Printing;
    state
}

fn source_with(section: &str, data: Value) -> raw::DetailState {
    let mut source = raw::DetailState::empty(1);
    source.live = true;
    source.sections.insert(
        section.to_owned(),
        raw::SectionData {
            status: raw::SectionStatus::Ready,
            data: Some(data),
            gcode_facts: None,
            thumbnail: None,
            error: None,
        },
    );
    source
}

fn queue_with(uid: &str) -> raw::DetailState {
    source_with(
        QUEUE,
        json!({"queued_jobs":[{"job_id":uid,"time_added":10.0}]}),
    )
}

fn removal(uid: &str, remote: Option<RemoteSession>) -> PreparedControl {
    PreparedControl {
        action: A::RemoveQueuedPrint {
            queue_item_id: model::ResourceId(1),
        },
        target: Some(Resource::QueueItem {
            uid: uid.to_owned(),
            added_at: Some(10.0_f64.to_bits()),
        }),
        generation: 1,
        connection_epoch: 0,
        job_generation: 0,
        job_target: None,
        remote,
        submitted_at: Instant::now(),
        file_key: None,
        job: None,
    }
}

#[test]
fn the_queue_is_edited_mid_print_from_the_pc_but_not_remotely() {
    let (source, state) = (queue_with("A"), printing());
    let request = build_request(7, &removal("A", None), &source, &state).unwrap();
    assert_eq!(request["method"], "server.job_queue.delete_job");
    assert_eq!(request["params"], json!({"job_ids":["A"]}));

    let session = Arc::new(());
    let remote = removal("A", Some(RemoteSession(Arc::downgrade(&session))));
    assert_eq!(
        build_request(7, &remote, &source, &state),
        Err(E::InvalidState)
    );
}

#[test]
fn an_entry_that_left_the_queue_is_not_removed_again() {
    assert_eq!(
        build_request(7, &removal("A", None), &queue_with("B"), &printing()),
        Err(E::StaleResource)
    );
}

#[test]
fn the_installed_nozzle_comes_from_the_printer_configuration() {
    assert_eq!(nozzle_diameter_mm(&queue_with("A"), "extruder"), None);
    for (configured, expected) in [(0.4, Some(0.4)), (40.0, None)] {
        let source = source_with(
            CONFIGURATION,
            json!({"status":{"configfile":{"settings":{"extruder":{"nozzle_diameter":configured}}}}}),
        );
        assert_eq!(nozzle_diameter_mm(&source, "extruder"), expected);
    }
}
