use std::future::Future;

use domain::Measurement;

/// Hands measurements to the store.
pub trait Publisher {
    type Error: std::error::Error + Send + Sync + 'static;

    /// Returns `Ok` only once the batch is saved.
    fn publish(
        &self,
        measurements: &[Measurement],
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}
