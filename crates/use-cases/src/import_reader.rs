use domain::{ImportStatus, Timestamp};

/// The status of the Garmin imports.
pub trait ImportReader: Send + Sync + 'static {
    /// Reads files on the caller's thread.
    fn status(&self, now: Timestamp) -> ImportStatus;
}
