use std::convert::Infallible;
use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use domain::{Measurement, Timestamp};
use tokio::sync::mpsc;
use tokio::time::{Instant, interval_at};
use tracing::warn;
use use_cases::{MeasurementStore, save_batch};

use crate::Deliveries;
use crate::store_publisher::Delivery;

const FLUSH_INTERVAL: Duration = Duration::from_secs(3600);

pub async fn run<S: MeasurementStore>(
    store: Arc<S>,
    deliveries: Deliveries,
    alerts: mpsc::Sender<Vec<Measurement>>,
) -> anyhow::Result<Infallible> {
    store.flush_due(Timestamp::now()).await?;
    tokio::select! {
        error = save_deliveries(&*store, deliveries, &alerts) => Err(error.into()),
        error = flush_hourly(&*store) => Err(error.into()),
    }
}

/// Saves each batch, offers it to the alerter, then answers its publisher.
/// Returns at the first failed save, so nothing is appended after it.
async fn save_deliveries<S: MeasurementStore>(
    store: &S,
    mut deliveries: Deliveries,
    alerts: &mpsc::Sender<Vec<Measurement>>,
) -> S::Error {
    while let Some(Delivery { batch, saved }) = deliveries.0.recv().await {
        let batch = match save_batch(store, batch) {
            Ok(batch) => batch,
            Err(error) => return error,
        };
        if !batch.is_empty()
            && let Err(error) = alerts.try_send(batch)
        {
            warn!(%error, "cannot hand a batch to the alerter");
        }
        // A publisher that gave up waiting needs no answer.
        let _ = saved.send(());
    }
    // No publisher is left: the part that failed reports the failure.
    pending().await
}

async fn flush_hourly<S: MeasurementStore>(store: &S) -> S::Error {
    let mut ticker = interval_at(Instant::now() + FLUSH_INTERVAL, FLUSH_INTERVAL);
    loop {
        ticker.tick().await;
        if let Err(error) = store.flush_due(Timestamp::now()).await {
            return error;
        }
    }
}
