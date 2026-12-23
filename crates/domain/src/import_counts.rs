/// What one attempt did, in the job's unit (days or workouts).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportCounts {
    pub stored: u32,
    pub empty: u32,
    pub failed: u32,
}
