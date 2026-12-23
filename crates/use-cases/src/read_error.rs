/// Why a read of another part gave no answer.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReadError<E> {
    #[error(transparent)]
    Failed(E),
    #[error("no answer in time")]
    TimedOut,
    /// The panic message is left out, as it may carry data.
    #[error("the read stopped before it answered")]
    Stopped,
}
