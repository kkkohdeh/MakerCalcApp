#[derive(Default)]
pub(in crate::cloud) struct WorkCounts {
    pub(in crate::cloud) observed_serializations: usize,
    pub(in crate::cloud) batch_serializations: usize,
    pub(in crate::cloud) telemetry_serializations: usize,
    pub(in crate::cloud) candidate_serializations: usize,
    pub(in crate::cloud) state_clones: usize,
}
