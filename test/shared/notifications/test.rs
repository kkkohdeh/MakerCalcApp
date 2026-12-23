use super::*;
use crate::shared::telemetry::PrinterAlert;

struct Bench {
    capture: NoticeCapture,
    notices: mpsc::Receiver<PrinterNotice>,
    _enabled: watch::Sender<bool>,
}

impl Bench {
    fn new() -> Self {
        let (sender, notices) = mpsc::channel(QUEUE_CAPACITY);
        let (enabled, receiver) = watch::channel(true);
        Self {
            capture: NoticeCapture::new(LocalPrinterId(1), sender, receiver),
            notices,
            _enabled: enabled,
        }
    }

    fn observe(&mut self, status: PrintStatus, alerts: &[(&str, &str)]) -> Vec<NoticeKind> {
        self.report(status, Some(alerts))
    }

    fn report(&mut self, status: PrintStatus, alerts: Option<&[(&str, &str)]>) -> Vec<NoticeKind> {
        let alerts = alerts.map(|alerts| {
            alerts
                .iter()
                .map(|(category, message)| PrinterAlert {
                    id: None,
                    category: (*category).to_owned(),
                    message: (*message).to_owned(),
                })
                .collect()
        });
        self.capture.observe(
            &PrinterObservation {
                status: Some(status),
                alerts,
                ..Default::default()
            },
            Instant::now(),
        );
        std::iter::from_fn(|| self.notices.try_recv().ok())
            .map(|notice| notice.kind)
            .collect()
    }
}

#[test]
fn a_pause_is_announced_once_per_transition() {
    let mut bench = Bench::new();
    assert_eq!(bench.observe(PrintStatus::Printing, &[]), []);
    assert_eq!(
        bench.observe(PrintStatus::Paused, &[]),
        [NoticeKind::Paused]
    );
    assert_eq!(bench.observe(PrintStatus::Paused, &[]), []);
    assert_eq!(bench.observe(PrintStatus::Printing, &[]), []);
    assert_eq!(
        bench.observe(PrintStatus::Paused, &[]),
        [NoticeKind::Paused]
    );
}

#[test]
fn what_was_already_happening_at_startup_is_not_news() {
    let mut bench = Bench::new();
    let alert = [("runout", "No filament")];
    assert_eq!(bench.observe(PrintStatus::Paused, &alert), []);
    assert_eq!(bench.observe(PrintStatus::Paused, &alert), []);
}

#[test]
fn only_new_and_relevant_alerts_of_a_running_job_notify() {
    let mut bench = Bench::new();
    let runout = ("runout", "No filament");
    assert_eq!(bench.observe(PrintStatus::Idle, &[("door", "Open")]), []);
    assert_eq!(bench.observe(PrintStatus::Printing, &[]), []);
    assert_eq!(
        bench.observe(PrintStatus::Printing, &[("hms_info", "Tip")]),
        []
    );
    assert_eq!(
        bench.observe(PrintStatus::Printing, &[runout]),
        [NoticeKind::Alert]
    );
    assert_eq!(bench.observe(PrintStatus::Printing, &[runout]), []);
    // A pause that carries its own cause is a single notice.
    assert_eq!(
        bench.observe(PrintStatus::Paused, &[runout, ("jam", "Jam")]),
        [NoticeKind::Paused]
    );
}

/// Some printers ask for attention without a print state, and report no alerts once it is solved.
#[test]
fn every_request_for_attention_during_a_job_notifies() {
    let mut bench = Bench::new();
    let attention: Option<&[_]> = Some(&[("needs_attention", "Check the printer")]);
    assert_eq!(bench.report(PrintStatus::Printing, None), []);
    for _ in 0..2 {
        assert_eq!(
            bench.report(PrintStatus::Unknown, attention),
            [NoticeKind::Alert]
        );
        assert_eq!(bench.report(PrintStatus::Unknown, attention), []);
        assert_eq!(bench.report(PrintStatus::Printing, None), []);
    }
}
