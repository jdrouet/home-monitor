use crate::{ImportCounts, ImportFailure, Timestamp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportAttempt {
    pub started: Timestamp,
    /// `None` while the attempt runs.
    pub ended: Option<AttemptEnd>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptEnd {
    pub at: Timestamp,
    pub outcome: AttemptOutcome,
    pub counts: ImportCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptOutcome {
    Done,
    /// The job ran out of time and resumes after the next pull.
    Paused,
    /// The activity catch-up read its page limit with time to spare, so later
    /// jobs still ran in the same window.
    Capped,
    Failed(ImportFailure),
}
