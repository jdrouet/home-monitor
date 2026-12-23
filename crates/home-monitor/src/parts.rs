use std::convert::Infallible;
use std::future::Future;

use anyhow::anyhow;
use tokio::task::JoinSet;

/// The running parts. They must be added from inside a `LocalSet`.
#[derive(Default)]
pub struct Parts {
    running: JoinSet<anyhow::Error>,
}

impl Parts {
    pub fn add(
        &mut self,
        name: &'static str,
        part: impl Future<Output = anyhow::Result<Infallible>> + 'static,
    ) {
        self.running.spawn_local(async move {
            // The inner task turns a panic into an error that carries the name.
            match tokio::task::spawn_local(part).await {
                Ok(Ok(never)) => match never {},
                Ok(Err(error)) => error.context(name),
                Err(panic) => anyhow::Error::new(panic).context(name),
            }
        });
    }

    /// Waits until any part fails.
    pub async fn first_failure(mut self) -> anyhow::Error {
        match self.running.join_next().await {
            Some(Ok(error)) => error,
            Some(Err(error)) => error.into(),
            None => anyhow!("there is no part to run"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::fs;
    use std::future::pending;
    use std::sync::Arc;
    use std::time::Duration;

    use anyhow::anyhow;
    use domain::{Measurement, Metric, SourceId, SourceKind, Timestamp};
    use storage::ParquetStore;
    use tempfile::TempDir;
    use tokio::sync::mpsc;
    use tokio::task::{LocalSet, yield_now};
    use tokio::time::timeout;
    use use_cases::Publisher;

    use super::Parts;

    async fn failure_of(
        part: impl Future<Output = anyhow::Result<Infallible>> + 'static,
    ) -> String {
        LocalSet::new()
            .run_until(async {
                let mut parts = Parts::default();
                parts.add("healthy", pending());
                parts.add("broken", part);
                format!("{:#}", parts.first_failure().await)
            })
            .await
    }

    #[tokio::test]
    async fn a_failed_save_names_the_store() {
        let dir = TempDir::new().expect("tempdir");
        let store = Arc::new(ParquetStore::open(dir.path()).expect("open"));
        fs::remove_dir_all(dir.path().join("wal")).expect("removes the log");
        let (publisher, deliveries) = store::store_publisher();
        let (saved, mut measurements) = mpsc::channel(1);
        let collector = async move {
            let source_id = SourceId::from("open-meteo".to_owned());
            let reading = Measurement {
                timestamp: Timestamp::from_micros(1),
                source_kind: SourceKind::Weather,
                source_id: source_id.clone(),
                metric: Metric::Temperature,
                value: 21.5,
            };
            let _ = publisher
                .publish(SourceKind::Weather, &source_id, &[reading])
                .await;
            pending().await
        };
        let alerter = async move {
            while measurements.recv().await.is_some() {}
            pending().await
        };
        let failure = LocalSet::new()
            .run_until(async {
                let mut parts = Parts::default();
                parts.add("collector", collector);
                parts.add("alerter", alerter);
                parts.add("store", store::run(store, deliveries, saved));
                timeout(Duration::from_secs(5), parts.first_failure()).await
            })
            .await
            .expect("a part fails");
        let failure = format!("{failure:#}");
        assert!(
            failure.starts_with("store: storage I/O failed"),
            "{failure}"
        );
    }

    #[tokio::test]
    async fn a_part_that_returns_an_error_is_named() {
        let failure = failure_of(async { Err(anyhow!("boom")) }).await;
        assert_eq!(failure, "broken: boom");
    }

    #[tokio::test]
    async fn a_part_that_panics_before_its_first_await_is_named() {
        let failure = failure_of(async { panic!("boom") }).await;
        assert!(failure.starts_with("broken: "), "{failure}");
        assert!(failure.contains("boom"), "{failure}");
    }

    #[tokio::test]
    async fn a_part_that_panics_after_an_await_is_named() {
        let failure = failure_of(async {
            yield_now().await;
            panic!("boom")
        })
        .await;
        assert!(failure.starts_with("broken: "), "{failure}");
        assert!(failure.contains("boom"), "{failure}");
    }
}
