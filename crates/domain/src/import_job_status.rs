use crate::{ImportAttempt, ImportEta, ImportProgress, Timestamp};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportJobStatus {
    /// First try, then retries, oldest first.
    pub attempts: Vec<ImportAttempt>,
    /// The scheduled pull a job that gave up waits for; unset otherwise.
    pub retry_at: Option<Timestamp>,
    /// The instant of a planned retry; never set together with `retry_at`.
    pub next_retry: Option<Timestamp>,
    pub progress: Option<ImportProgress>,
    pub eta: Option<ImportEta>,
}

impl ImportJobStatus {
    /// Retries that ran in the current window: every attempt after the first.
    pub fn retries(&self) -> usize {
        self.attempts.len().saturating_sub(1)
    }
}
