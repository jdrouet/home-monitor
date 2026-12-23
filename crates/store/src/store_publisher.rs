use domain::{Measurement, SourceId, SourceKind};
use tokio::sync::{mpsc, oneshot};
use use_cases::Publisher;

/// Hands each batch to the store part and waits until it is saved.
#[derive(Clone)]
pub struct StorePublisher {
    deliveries: mpsc::Sender<Delivery>,
}

pub(crate) struct Delivery {
    pub(crate) batch: Vec<Measurement>,
    pub(crate) saved: oneshot::Sender<()>,
}

/// The batches published and not yet saved.
pub struct Deliveries(pub(crate) mpsc::Receiver<Delivery>);

#[derive(Debug, thiserror::Error)]
#[error("the store stopped before it saved the batch")]
pub struct StoreStopped;

pub fn store_publisher() -> (StorePublisher, Deliveries) {
    // One slot: every caller waits for its own answer anyway.
    let (sender, receiver) = mpsc::channel(1);
    let publisher = StorePublisher { deliveries: sender };
    (publisher, Deliveries(receiver))
}

impl Publisher for StorePublisher {
    type Error = StoreStopped;

    async fn publish(
        &self,
        _source_kind: SourceKind,
        _source_id: &SourceId,
        measurements: &[Measurement],
    ) -> Result<(), StoreStopped> {
        let (saved, answer) = oneshot::channel();
        let delivery = Delivery {
            batch: measurements.to_vec(),
            saved,
        };
        self.deliveries
            .send(delivery)
            .await
            .map_err(|_| StoreStopped)?;
        answer.await.map_err(|_| StoreStopped)
    }
}
