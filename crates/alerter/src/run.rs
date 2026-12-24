use std::convert::Infallible;
use std::env::{self, VarError};
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use config::Config;
use domain::{AlertState, Measurement, Timestamp};
use ntfy::{NtfyNotifier, NtfyTopic};
use paris_clock::paris_datetime;
use state_file::StateFile;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior, interval, interval_at};
use tracing::warn;
use use_cases::{
    AlertStateStore, Alerts, ImportReader, MeasurementStore, Notifier, read_part_blocking,
};

const TOPIC_ENV: &str = "NTFY_TOPIC";
const CHECK_PERIOD: Duration = Duration::from_secs(60);
const POLL_PERIOD: Duration = Duration::from_secs(60);

fn notifier(config: &Config) -> anyhow::Result<NtfyNotifier> {
    let topic = topic_from_env(env::var(TOPIC_ENV))?;
    Ok(NtfyNotifier::new(&config.alerter.ntfy_url, &topic)?)
}

// The error must never carry the variable's value: the topic is a secret.
fn topic_from_env(value: Result<String, VarError>) -> anyhow::Result<NtfyTopic> {
    let value = value.map_err(|_| anyhow!("{TOPIC_ENV} is not set or not valid UTF-8"))?;
    Ok(value.parse()?)
}

pub async fn run<I: ImportReader, M: MeasurementStore>(
    config: Config,
    imports: Option<Arc<I>>,
    readings: Arc<M>,
    measurements: mpsc::Receiver<Vec<Measurement>>,
    report: watch::Sender<Option<AlertState>>,
) -> anyhow::Result<Infallible> {
    let notifier = notifier(&config)?;
    let store = StateFile::new(config.alerter.state_path());
    let alerts = Alerts::new(
        &config.thermometers,
        &store,
        &readings.latest(),
        Timestamp::now(),
    );
    report.send_replace(Some(alerts.state(Timestamp::now())));
    tokio::select! {
        never = observe(&alerts, measurements) => match never {},
        never = notify_every(&alerts, &notifier, &store, &report) => match never {},
        never = poll_imports(imports.as_ref(), &alerts, &notifier, &store) => match never {},
    }
}

/// Feeds every saved batch to the alerts. Never ends: a closed queue means the
/// store stopped, and the store reports why.
async fn observe(
    alerts: &Alerts,
    mut measurements: mpsc::Receiver<Vec<Measurement>>,
) -> Infallible {
    while let Some(batch) = measurements.recv().await {
        alerts.observe(&batch);
    }
    std::future::pending().await
}

/// Reads the import status every `POLL_PERIOD` and sends the notifications it
/// owes, beside the alert loop. Never ends; without a reader it never wakes.
async fn poll_imports<I: ImportReader, N: Notifier, S: AlertStateStore>(
    reader: Option<&Arc<I>>,
    alerts: &Alerts,
    notifier: &N,
    store: &S,
) -> Infallible {
    let Some(reader) = reader else {
        match std::future::pending::<Infallible>().await {}
    };
    let mut ticker = interval(POLL_PERIOD);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        poll_once(reader, alerts, notifier, store).await;
    }
}

/// `at` on the Europe/Paris clock, as the notifications show the next try.
fn paris_time(at: Timestamp) -> String {
    paris_datetime(at).map_or_else(
        || "an unknown time".to_owned(),
        |time| format!("{} Paris time", time.format("%Y-%m-%d %H:%M")),
    )
}

/// A failed poll is logged by category and skipped; it changes nothing else.
async fn poll_once<I: ImportReader, N: Notifier, S: AlertStateStore>(
    reader: &Arc<I>,
    alerts: &Alerts,
    notifier: &N,
    store: &S,
) {
    let reader = Arc::clone(reader);
    match read_part_blocking(move || reader.status(Timestamp::now())).await {
        Ok(status) => {
            alerts
                .notify_imports(&status, notifier, store, Timestamp::now, paris_time)
                .await;
        }
        Err(error) => warn!(%error, "cannot read the import status, skipping this poll"),
    }
}

/// Checks every `CHECK_PERIOD` and publishes the alert state after each pass.
/// A pass waits for its notifications, so the published state is refreshed normally
/// every 60 s and later when ntfy is slow.
async fn notify_every<N: Notifier, S: AlertStateStore>(
    alerts: &Alerts,
    notifier: &N,
    store: &S,
    report: &watch::Sender<Option<AlertState>>,
) -> Infallible {
    let mut ticker = interval_at(Instant::now() + CHECK_PERIOD, CHECK_PERIOD);
    loop {
        ticker.tick().await;
        alerts.notify_due(notifier, store, Timestamp::now).await;
        report.send_replace(Some(alerts.state(Timestamp::now())));
    }
}

#[cfg(test)]
mod tests {
    use std::env::VarError;
    use std::ffi::OsString;

    use super::topic_from_env;

    #[test]
    fn non_unicode_value_is_not_leaked() {
        let error = topic_from_env(Err(VarError::NotUnicode(OsString::from("SECRET_SENTINEL"))))
            .expect_err("not unicode");
        assert!(!format!("{error:#}").contains("SECRET_SENTINEL"));
        assert!(!format!("{error:?}").contains("SECRET_SENTINEL"));
    }

    #[test]
    fn missing_variable_is_named() {
        let error = topic_from_env(Err(VarError::NotPresent)).expect_err("not set");
        assert!(error.to_string().contains("NTFY_TOPIC"));
    }

    #[test]
    fn invalid_topic_is_rejected_without_echo() {
        let error = topic_from_env(Ok("SECRET/SENTINEL".to_owned())).expect_err("invalid");
        assert!(!format!("{error:#}").contains("SECRET"));
        assert!(topic_from_env(Ok("good_topic".to_owned())).is_ok());
    }

    use std::cell::RefCell;
    use std::future::{self, Future};
    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, LazyLock, Mutex, mpsc};
    use std::time::Duration;

    use domain::{
        AlertState, AttemptEnd, AttemptOutcome, GARMIN, ImportAttempt, ImportCounts, ImportFailure,
        ImportJob, ImportStatus, Measurement, Metric, SourceKind, Timestamp,
    };
    use tokio::sync::mpsc as queue;
    use tokio::sync::{Notify, watch};
    use tokio::time::{advance, timeout};
    use tracing_subscriber::fmt::MakeWriter;
    use use_cases::{AlertStateStore, Alerts, ImportReader, Notification, Notifier, READ_LIMIT};

    use super::{CHECK_PERIOD, notify_every, observe, paris_time, poll_once};

    const SENTINEL: &str = "SENTINEL_PANIC_TEXT";

    #[test]
    fn the_next_try_is_shown_in_paris_time() {
        let summer = Timestamp::from_micros(1_784_188_800_000_000);
        assert_eq!(paris_time(summer), "2026-07-16 10:00 Paris time");
        assert_eq!(
            paris_time(Timestamp::from_micros(i64::MAX)),
            "an unknown time"
        );
    }

    #[derive(Default)]
    struct FakeNotifier {
        sent: RefCell<Vec<Notification>>,
    }

    impl Notifier for FakeNotifier {
        type Error = io::Error;

        fn notify(
            &self,
            notification: &Notification,
        ) -> impl Future<Output = Result<(), Self::Error>> + Send {
            self.sent.borrow_mut().push(notification.clone());
            future::ready(Ok(()))
        }
    }

    struct FakeStore;

    impl AlertStateStore for FakeStore {
        type Error = io::Error;

        fn load(&self) -> Result<AlertState, Self::Error> {
            Ok(AlertState::default())
        }

        fn save(&self, _state: &AlertState) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("lock").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl MakeWriter<'_> for Captured {
        type Writer = Self;

        fn make_writer(&self) -> Self {
            self.clone()
        }
    }

    /// A global subscriber: a scoped one races with callsites that other
    /// tests already registered with no subscriber.
    fn capture() -> &'static Captured {
        static CAPTURED: LazyLock<Captured> = LazyLock::new(|| {
            let captured = Captured::default();
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(captured.clone())
                .init();
            captured
        });
        &CAPTURED
    }

    fn give_up_status() -> ImportStatus {
        let now = Timestamp::now().as_micros();
        let (started, retry_at) = (
            Timestamp::from_micros(now),
            Timestamp::from_micros(now + 3_600_000_000),
        );
        let attempt = ImportAttempt {
            started,
            ended: Some(AttemptEnd {
                at: started,
                outcome: AttemptOutcome::Failed(ImportFailure::GarminDown),
                counts: ImportCounts::default(),
            }),
        };
        let mut status = ImportStatus::default();
        status.record(ImportJob::Workouts, attempt, retry_at, None);
        status
    }

    /// What the first read does; later reads report a give-up.
    enum FirstRead {
        Panics,
        /// Until the sender is dropped, then reports the give-up too.
        Blocks(Mutex<mpsc::Receiver<()>>),
    }

    struct FakeImports {
        first: FirstRead,
        /// Built once: a give-up keeps its `retry_at` between reads.
        status: ImportStatus,
        reads: AtomicUsize,
        /// Signals that the blocking read is running.
        blocked: Notify,
    }

    impl ImportReader for FakeImports {
        fn status(&self, _now: Timestamp) -> ImportStatus {
            if self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
                match &self.first {
                    FirstRead::Panics => panic!("{SENTINEL}"),
                    FirstRead::Blocks(released) => {
                        let released = released.lock().expect("lock");
                        self.blocked.notify_one();
                        let _ = released.recv_timeout(Duration::from_secs(10));
                    }
                }
            }
            self.status.clone()
        }
    }

    fn imports(first: FirstRead) -> Arc<FakeImports> {
        Arc::new(FakeImports {
            first,
            status: give_up_status(),
            reads: AtomicUsize::new(0),
            blocked: Notify::new(),
        })
    }

    fn alerts() -> Alerts {
        Alerts::new(&[], &FakeStore, &[], Timestamp::now())
    }

    fn session_expired() -> Vec<Measurement> {
        vec![Measurement {
            timestamp: Timestamp::from_micros(1),
            source_kind: SourceKind::Health,
            source_id: GARMIN.to_owned().into(),
            metric: Metric::SessionValid,
            value: 0.0,
        }]
    }

    fn login_failed_at(alerts: &Alerts) -> Option<Timestamp> {
        alerts.state(Timestamp::now()).garmin_login?.failed_at
    }

    #[tokio::test(start_paused = true)]
    async fn batches_queued_before_the_start_are_observed() {
        let (sender, measurements) = queue::channel(1);
        sender.try_send(session_expired()).expect("queued");
        let alerts = alerts();
        let running = timeout(Duration::from_secs(1), observe(&alerts, measurements)).await;
        assert_eq!(login_failed_at(&alerts), Some(Timestamp::from_micros(1)));
        assert!(running.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_queue_does_not_end_the_loop() {
        let (sender, measurements) = queue::channel::<Vec<Measurement>>(1);
        drop(sender);
        let alerts = alerts();
        let running = timeout(Duration::from_secs(1), observe(&alerts, measurements)).await;
        assert!(running.is_err(), "the loop returned");
    }

    #[tokio::test(start_paused = true)]
    async fn the_alert_state_is_reported_after_each_check() {
        let (alerts, notifier) = (alerts(), FakeNotifier::default());
        let (report, mut reported) = watch::channel(None);
        let wait = timeout(CHECK_PERIOD + Duration::from_secs(1), reported.changed());
        tokio::select! {
            never = notify_every(&alerts, &notifier, &FakeStore, &report) => match never {},
            _ = wait => {}
        }
        assert_eq!(*reported.borrow(), Some(alerts.state(Timestamp::now())));
    }

    #[tokio::test]
    async fn a_poll_after_a_panicking_one_notifies_the_give_up() {
        let reader = imports(FirstRead::Panics);
        let (alerts, notifier) = (alerts(), FakeNotifier::default());
        poll_once(&reader, &alerts, &notifier, &FakeStore).await;
        assert!(notifier.sent.borrow().is_empty());
        poll_once(&reader, &alerts, &notifier, &FakeStore).await;
        poll_once(&reader, &alerts, &notifier, &FakeStore).await;
        assert_eq!(notifier.sent.borrow().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_poll_sends_nothing_and_the_next_one_notifies() {
        let (release, released) = mpsc::channel();
        let reader = imports(FirstRead::Blocks(Mutex::new(released)));
        let (alerts, notifier) = (alerts(), FakeNotifier::default());
        // Advancing before the read runs would abort it before it starts.
        tokio::join!(poll_once(&reader, &alerts, &notifier, &FakeStore), async {
            let signalled = timeout(Duration::from_secs(1), reader.blocked.notified()).await;
            signalled.expect("the read starts");
            advance(READ_LIMIT).await;
        });
        assert!(notifier.sent.borrow().is_empty());
        poll_once(&reader, &alerts, &notifier, &FakeStore).await;
        assert_eq!(notifier.sent.borrow().len(), 1);
        drop(release);
    }

    #[tokio::test]
    async fn a_panicking_read_warns_with_a_category_only() {
        let captured = capture();
        let reader = imports(FirstRead::Panics);
        let (alerts, notifier) = (alerts(), FakeNotifier::default());
        poll_once(&reader, &alerts, &notifier, &FakeStore).await;
        let logs = String::from_utf8(captured.0.lock().expect("lock").clone()).expect("utf8");
        assert!(!logs.contains(SENTINEL), "{logs}");
        assert!(logs.contains("stopped before it answered"), "{logs}");
        assert!(notifier.sent.borrow().is_empty());
    }
}
