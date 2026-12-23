use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use config::MqttConfig;
use domain::Timestamp;
use tokio::time::{Instant, interval_at};
use use_cases::MeasurementStore;

const CLIENT_ID: &str = "store";
const FLUSH_INTERVAL: Duration = Duration::from_secs(3600);

pub async fn run<S: MeasurementStore + Send + Sync + 'static>(
    mqtt: MqttConfig,
    store: Arc<S>,
) -> anyhow::Result<Infallible> {
    store.flush_due(Timestamp::now()).await?;
    let writer = Arc::clone(&store);
    tokio::select! {
        error = mqtt::subscribe(&mqtt.host, mqtt.port, CLIENT_ID, move |batch| {
            writer.append(batch)
        }) => Err(error.into()),
        error = flush_hourly(&*store) => Err(error.into()),
    }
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
