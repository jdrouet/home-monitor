use domain::AlertState;

/// The alerts delivered and not yet resolved, and the resolved ones.
pub trait AlertReader: Send + Sync + 'static {
    type Error: std::error::Error + Send + Sync + 'static;

    /// Waits until the alerter has loaded its state.
    fn alerts(&self) -> impl Future<Output = Result<AlertState, Self::Error>> + Send;
}
