use super::*;
use crate::shared::history::HistorySource;

fn file(id: u64, name: &str, modified: Option<f64>) -> PrinterFile {
    PrinterFile {
        id: ResourceId(id),
        display_name: name.to_owned(),
        size_bytes: None,
        modified_at_unix_s: modified,
        estimated_duration_s: None,
        duration_read_status: ReadStatus::NotLoaded,
    }
}

fn files(status: ReadStatus, value: Option<Vec<PrinterFile>>) -> ReadResult<Vec<PrinterFile>> {
    ReadResult {
        status,
        value,
        error: None,
    }
}

#[test]
fn a_recorded_print_matches_only_one_file_with_its_exact_name() {
    let names = ["a.gcode", "A.gcode", "b.gcode", "b.gcode"];
    let list = || {
        names
            .iter()
            .enumerate()
            .map(|(id, name)| file(id as u64, name, None))
            .collect::<Vec<_>>()
    };
    let ready = files(ReadStatus::Ready, Some(list()));
    assert_eq!(
        find(&ready, "a.gcode").map(|file| file.id),
        Ok(ResourceId(0))
    );
    assert_eq!(find(&ready, "b.gcode").err(), Some(Missing::Duplicate));
    assert_eq!(find(&ready, "c.gcode").err(), Some(Missing::NotFound));

    let partial = files(ReadStatus::Limited, Some(list()));
    assert_eq!(find(&partial, "c.gcode").err(), Some(Missing::NotListed));

    let refreshing = files(ReadStatus::Loading, Some(list()));
    assert!(find(&refreshing, "a.gcode").is_ok());
    for status in [ReadStatus::NotLoaded, ReadStatus::Loading] {
        assert_eq!(
            find(&files(status, None), "a.gcode").err(),
            Some(Missing::Searching)
        );
    }
    let failed = files(ReadStatus::Error, Some(list()));
    assert_eq!(find(&failed, "a.gcode").err(), Some(Missing::Unreadable));
}

#[test]
fn a_file_written_after_the_print_ended_is_reported() {
    let at = |seconds| chrono::DateTime::from_timestamp(seconds, 0).unwrap();
    let mut record = HistoryRecord {
        printer_id: "printer".into(),
        job_uid: "job".into(),
        source: HistorySource::Observed,
        started_at: at(1_000),
        first_observed_at: at(1_000),
        last_observed_at: at(2_000),
        ended_at: Some(at(1_900)),
        incomplete: false,
        job: Default::default(),
        filament_supplies: None,
    };
    assert!(changed_since(
        &file(1, "a", Some(1_950.)),
        finished_at(&record)
    ));
    assert!(!changed_since(
        &file(1, "a", Some(900.)),
        finished_at(&record)
    ));
    assert!(!changed_since(&file(1, "a", None), finished_at(&record)));
    record.ended_at = None;
    assert!(!changed_since(
        &file(1, "a", Some(1_950.)),
        finished_at(&record)
    ));
}
