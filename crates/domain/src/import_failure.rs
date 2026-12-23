/// Why an import stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImportFailure {
    LoginRejected,
    Throttled,
    Unreachable,
    GarminDown,
    BadAnswer,
    LoginFileUnreadable,
    ArchiveUnavailable,
    ProgressUnreadable,
    ProgressNotSaved,
    PublishFailed,
}
