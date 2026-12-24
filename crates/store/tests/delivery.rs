use std::cell::RefCell;
use std::convert::Infallible;
use std::fs;
use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use domain::{
    AlertState, GARMIN, MacAddress, Measurement, Metric, RoomName, SeriesQuery, SourceKind,
    Thermometer, Timestamp,
};
use storage::ParquetStore;
use store::{StorePublisher, StoreStopped, store_publisher};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use use_cases::{AlertStateStore, Alerts, MeasurementStore, Notification, Notifier, Publisher};

const LIMIT: Duration = Duration::from_secs(5);

fn reading(micros: i64, value: f64) -> Measurement {
    Measurement {
        timestamp: Timestamp::from_micros(micros),
        source_kind: SourceKind::Weather,
        source_id: String::from("open-meteo").into(),
        metric: Metric::Temperature,
        value,
    }
}

fn publish(
    publisher: &StorePublisher,
    batch: Vec<Measurement>,
) -> impl Future<Output = Result<(), StoreStopped>> {
    let publisher = publisher.clone();
    async move { publisher.publish(&batch).await }
}

fn start<S: MeasurementStore + Send + Sync + 'static>(
    store: Arc<S>,
    alerts: mpsc::Sender<Vec<Measurement>>,
) -> (StorePublisher, JoinHandle<anyhow::Result<Infallible>>) {
    let (publisher, deliveries) = store_publisher();
    (
        publisher,
        tokio::spawn(store::run(store, deliveries, alerts)),
    )
}

fn open(dir: &TempDir) -> Arc<ParquetStore> {
    Arc::new(ParquetStore::open(dir.path()).expect("open"))
}

fn log(data_dir: &Path) -> String {
    fs::read_dir(data_dir.join("wal"))
        .expect("log folder")
        .map(|entry| fs::read_to_string(entry.expect("entry").path()).expect("segment"))
        .collect()
}

struct NoState;

impl AlertStateStore for NoState {
    type Error = io::Error;

    fn load(&self) -> Result<AlertState, io::Error> {
        Ok(AlertState::default())
    }

    fn save(&self, _state: &AlertState) -> Result<(), io::Error> {
        Ok(())
    }
}

#[derive(Default)]
struct Sent(RefCell<Vec<Notification>>);

impl Notifier for Sent {
    type Error = io::Error;

    fn notify(
        &self,
        notification: &Notification,
    ) -> impl Future<Output = Result<(), io::Error>> + Send {
        self.0.borrow_mut().push(notification.clone());
        std::future::ready(Ok(()))
    }
}

#[tokio::test]
async fn a_sensor_silent_for_days_alerts_after_a_restart() {
    const MICROS_PER_MINUTE: i64 = 60 * 1_000_000;
    let start = 5 * 24 * 60 * MICROS_PER_MINUTE;
    let mac = MacAddress::new([0xA4, 0xC1, 0x38, 0, 0, 1]);
    let dir = TempDir::new().expect("tempdir");
    let store = open(&dir);
    let last = Measurement {
        source_kind: SourceKind::Ble,
        source_id: mac.into(),
        ..reading(1, 21.5)
    };
    store.append(vec![last]).expect("append");
    store
        .flush_due(Timestamp::from_micros(start))
        .await
        .expect("flush");
    assert_eq!(log(dir.path()), "");
    drop(store);

    let thermometer = Thermometer {
        mac,
        room: RoomName::try_from(String::from("bedroom")).expect("valid room"),
        temperature_range: None,
    };
    let alerts = Alerts::new(
        &[thermometer],
        &NoState,
        &open(&dir).latest(),
        Timestamp::from_micros(start),
    );
    let sent = Sent::default();
    let at = |minute| Timestamp::from_micros(start + minute * MICROS_PER_MINUTE);
    alerts.notify_due(&sent, &NoState, || at(9)).await;
    assert_eq!(*sent.0.borrow(), []);
    alerts.notify_due(&sent, &NoState, || at(10)).await;
    let sent: Vec<(String, String)> = sent
        .0
        .borrow()
        .iter()
        .map(|n| (n.title.clone(), n.message.clone()))
        .collect();
    assert_eq!(
        sent,
        [(
            String::from("bedroom thermometer offline"),
            String::from("No reading for 120 h.")
        )]
    );
}

#[tokio::test]
async fn the_store_reopens_after_an_invalid_value() {
    let dir = TempDir::new().expect("tempdir");
    let (alerts, _received) = mpsc::channel(1);
    let (publisher, running) = start(open(&dir), alerts);
    let batch = vec![reading(1, 21.5), reading(2, f64::NAN)];
    timeout(LIMIT, publish(&publisher, batch))
        .await
        .expect("answers")
        .expect("saved");
    running.abort();
    assert!(running.await.expect_err("aborted").is_cancelled());
    let reopened = ParquetStore::open(dir.path()).expect("reopen");
    assert_eq!(reopened.latest(), [reading(1, 21.5)]);
}

#[tokio::test]
async fn a_published_reading_is_on_disk_and_seen_by_the_alerter() {
    let dir = TempDir::new().expect("tempdir");
    let (alerts, mut received) = mpsc::channel(1);
    let (publisher, _running) = start(open(&dir), alerts);
    let session = Measurement {
        source_kind: SourceKind::Health,
        source_id: GARMIN.to_owned().into(),
        metric: Metric::SessionValid,
        ..reading(2, 0.0)
    };
    timeout(LIMIT, publish(&publisher, vec![reading(1, 21.5), session]))
        .await
        .expect("answers")
        .expect("saved");
    let on_disk = log(dir.path());
    assert!(on_disk.contains(r#""metric":"temperature""#), "{on_disk}");
    assert!(on_disk.contains(r#""metric":"session_valid""#), "{on_disk}");

    let watching = Alerts::new(&[], &NoState, &[], Timestamp::now());
    let batch = timeout(LIMIT, received.recv()).await.expect("offered");
    watching.observe(&batch.expect("a batch"));
    let login = watching.state(Timestamp::now()).garmin_login;
    assert_eq!(
        login.and_then(|login| login.failed_at),
        Some(Timestamp::from_micros(2))
    );
}

#[tokio::test(start_paused = true)]
async fn publish_waits_for_the_save() {
    let dir = TempDir::new().expect("tempdir");
    let (publisher, deliveries) = store_publisher();
    let (alerts, _received) = mpsc::channel(1);
    let mut publishing = pin!(publish(&publisher, vec![reading(1, 21.5)]));
    let early = timeout(Duration::from_secs(1), &mut publishing).await;
    assert!(early.is_err(), "answered before the save: {early:?}");
    let running = tokio::spawn(store::run(open(&dir), deliveries, alerts));
    timeout(LIMIT, publishing)
        .await
        .expect("answers")
        .expect("saved");
    running.abort();
}

/// Refuses every append and counts them.
#[derive(Default)]
struct FullDisk {
    appends: AtomicUsize,
}

impl MeasurementStore for FullDisk {
    type Error = io::Error;

    fn append(&self, _batch: Vec<Measurement>) -> Result<(), io::Error> {
        self.appends.fetch_add(1, Ordering::SeqCst);
        Err(io::Error::other("disk full"))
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

#[tokio::test]
async fn nothing_is_saved_after_a_failed_save() {
    let store = Arc::new(FullDisk::default());
    let (alerts, _received) = mpsc::channel(1);
    let (publisher, running) = start(Arc::clone(&store), alerts);
    let answers = timeout(LIMIT, async {
        tokio::join!(
            publish(&publisher, vec![reading(1, 21.5)]),
            publish(&publisher, vec![reading(2, 21.5)]),
        )
    })
    .await
    .expect("both are answered");
    assert_eq!(store.appends.load(Ordering::SeqCst), 1);
    assert!(matches!(answers, (Err(StoreStopped), Err(StoreStopped))));
    let ended = timeout(LIMIT, running).await.expect("the store stops");
    let error = ended.expect("no panic").expect_err("fails");
    assert_eq!(error.to_string(), "disk full");
}

#[tokio::test(start_paused = true)]
async fn a_full_or_closed_alert_queue_never_blocks_a_save() {
    let dir = TempDir::new().expect("tempdir");
    let (alerts, received) = mpsc::channel(1);
    let (publisher, _running) = start(open(&dir), alerts);
    for micros in 1..=3 {
        timeout(LIMIT, publish(&publisher, vec![reading(micros, 21.5)]))
            .await
            .unwrap_or_else(|_| panic!("publish {micros} is not answered"))
            .expect("saved");
    }
    drop(received);
    timeout(LIMIT, publish(&publisher, vec![reading(4, 21.5)]))
        .await
        .expect("answers with no alerter")
        .expect("saved");
    assert_eq!(log(dir.path()).lines().count(), 4);
}
