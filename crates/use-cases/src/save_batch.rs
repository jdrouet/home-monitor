use domain::Measurement;
use tracing::warn;

use crate::MeasurementStore;

/// Drops non-finite values with a warning, saves the rest and returns the finite
/// values, including any the store already had.
pub fn save_batch<S: MeasurementStore>(
    store: &S,
    mut batch: Vec<Measurement>,
) -> Result<Vec<Measurement>, S::Error> {
    batch.retain(|measurement| {
        let finite = measurement.value.is_finite();
        if !finite {
            warn!(
                source_id = measurement.source_id.as_str(),
                metric = measurement.metric.as_str(),
                "dropping a value that is not a number"
            );
        }
        finite
    });
    if !batch.is_empty() {
        store.append(batch.clone())?;
    }
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Mutex;

    use domain::{Measurement, Metric, SeriesQuery, SourceKind, Timestamp};

    use super::save_batch;
    use crate::MeasurementStore;

    #[derive(Default)]
    struct FakeStore {
        appends: Mutex<Vec<Vec<f64>>>,
    }

    impl MeasurementStore for FakeStore {
        type Error = io::Error;

        fn append(&self, batch: Vec<Measurement>) -> Result<(), io::Error> {
            let values = batch.iter().map(|measurement| measurement.value).collect();
            self.appends.lock().expect("lock").push(values);
            Ok(())
        }

        fn latest(&self) -> Vec<Measurement> {
            Vec::new()
        }

        async fn series(&self, _query: &SeriesQuery) -> Result<Vec<Measurement>, io::Error> {
            Ok(Vec::new())
        }

        async fn flush_due(&self, _now: Timestamp) -> Result<(), io::Error> {
            Ok(())
        }
    }

    fn readings(values: &[f64]) -> Vec<Measurement> {
        values
            .iter()
            .map(|value| Measurement {
                timestamp: Timestamp::from_micros(1),
                source_kind: SourceKind::Weather,
                source_id: String::from("open-meteo").into(),
                metric: Metric::Temperature,
                value: *value,
            })
            .collect()
    }

    #[test]
    fn invalid_values_are_dropped_and_the_others_saved() {
        let store = FakeStore::default();
        let batch = readings(&[21.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 48.0]);
        let saved = save_batch(&store, batch).expect("saves");
        assert_eq!(*store.appends.lock().expect("lock"), [vec![21.5, 48.0]]);
        assert_eq!(saved, readings(&[21.5, 48.0]));
    }

    #[test]
    fn a_batch_of_only_invalid_values_is_accepted() {
        let store = FakeStore::default();
        let saved = save_batch(&store, readings(&[f64::NAN])).expect("accepted");
        assert!(store.appends.lock().expect("lock").is_empty());
        assert!(saved.is_empty());
    }
}
