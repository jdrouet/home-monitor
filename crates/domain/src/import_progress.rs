use chrono::NaiveDate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportProgress {
    /// Days of a cursor: finished through `done_through`, `left` to go.
    Days { done_through: NaiveDate, left: u32 },
    /// Garmin gives no workout total, so only whether the history walk is over.
    Workouts { complete: bool },
}
