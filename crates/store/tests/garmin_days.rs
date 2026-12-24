use std::convert::Infallible;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::NaiveDate;
use domain::{ImportFailure, Metric, SeriesQuery, SourceId, Timestamp};
use storage::ParquetStore;
use store::{StorePublisher, store_publisher};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use use_cases::{
    BackfillCursor, BackfillStore, DailyHealth, HealthBackfill, HealthProvider, MeasurementStore,
    RunEnd,
};

// Virtual time: longer than every wait the import makes between two steps.
const LIMIT: Duration = Duration::from_secs(20 * 60);

#[derive(Default)]
struct Garmin {
    fetched: Mutex<Vec<NaiveDate>>,
}

impl HealthProvider for Garmin {
    type Session = ();
    type Error = io::Error;

    async fn open(&self) -> Result<(), io::Error> {
        Ok(())
    }

    async fn daily(&self, _session: &(), date: NaiveDate) -> Result<DailyHealth, io::Error> {
        self.fetched.lock().expect("lock").push(date);
        Ok(DailyHealth {
            steps: Some(10),
            ..DailyHealth::default()
        })
    }

    fn is_session_error(_error: &io::Error) -> bool {
        false
    }

    fn is_throttled(_error: &io::Error) -> bool {
        false
    }
}

/// A cursor file that requires, on every save, a log row for each day from
/// `first` up to the saved `next`.
struct Cursors {
    first: NaiveDate,
    wal: PathBuf,
    saved: Mutex<Option<BackfillCursor>>,
    fail_after_a_publish: Mutex<bool>,
}

impl BackfillStore for Cursors {
    type Error = io::Error;

    fn load(&self) -> Result<Option<BackfillCursor>, io::Error> {
        Ok(*self.saved.lock().expect("lock"))
    }

    fn save(&self, cursor: &BackfillCursor) -> Result<(), io::Error> {
        for day in self.first.iter_days().take_while(|day| *day < cursor.next) {
            let rows = fs::read_to_string(self.wal.join(format!("{day}.ndjson")));
            assert!(
                rows.is_ok_and(|rows| rows.contains(r#""metric":"steps""#)),
                "the log lacks {day} while the cursor passes it"
            );
        }
        let published = cursor.next > self.first;
        if published && std::mem::take(&mut *self.fail_after_a_publish.lock().expect("lock")) {
            return Err(io::Error::other("crash"));
        }
        *self.saved.lock().expect("lock") = Some(*cursor);
        Ok(())
    }
}

fn jan(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 1, day).expect("valid date")
}

fn noon(date: NaiveDate) -> Timestamp {
    let instant = date.and_hms_opt(12, 0, 0).expect("noon").and_utc();
    Timestamp::from_micros(instant.timestamp_micros())
}

fn cursors(dir: &TempDir) -> Cursors {
    Cursors {
        first: jan(1),
        wal: dir.path().join("wal"),
        saved: Mutex::new(None),
        fail_after_a_publish: Mutex::new(false),
    }
}

fn start(
    dir: &TempDir,
) -> (
    Arc<ParquetStore>,
    StorePublisher,
    JoinHandle<anyhow::Result<Infallible>>,
) {
    let store = Arc::new(ParquetStore::open(dir.path()).expect("open"));
    let (publisher, deliveries) = store_publisher();
    let (alerts, _) = mpsc::channel(1);
    let running = tokio::spawn(store::run(Arc::clone(&store), deliveries, alerts));
    (store, publisher, running)
}

async fn import(
    garmin: &Garmin,
    publisher: &StorePublisher,
    cursors: &Cursors,
    last: NaiveDate,
) -> RunEnd {
    let source_id = SourceId::from("garmin".to_owned());
    let backfill = HealthBackfill {
        provider: garmin,
        publisher,
        store: cursors,
        source_id: &source_id,
    };
    let started = Instant::now();
    let clock = move || noon(jan(20)).saturating_add(started.elapsed());
    let until = noon(jan(21));
    let plan =
        |stored: Option<BackfillCursor>| stored.unwrap_or(BackfillCursor { next: jan(1), last });
    timeout(LIMIT, backfill.run(plan, until, clock, noon))
        .await
        .expect("the import ends")
        .end
}

#[tokio::test(start_paused = true)]
async fn a_garmin_day_is_marked_done_only_once_on_disk() {
    let dir = TempDir::new().expect("tempdir");
    let (garmin, cursors) = (Garmin::default(), cursors(&dir));
    let (_store, publisher, _running) = start(&dir);
    assert_eq!(
        import(&garmin, &publisher, &cursors, jan(2)).await,
        RunEnd::Done
    );
    assert_eq!(cursors.load().expect("cursor").expect("saved").next, jan(3));

    fs::remove_dir_all(dir.path().join("wal")).expect("removes the log");
    *cursors.saved.lock().expect("lock") = Some(BackfillCursor {
        next: jan(3),
        last: jan(3),
    });
    let cursors = Cursors {
        first: jan(3),
        ..cursors
    };
    let end = import(&garmin, &publisher, &cursors, jan(3)).await;
    assert_eq!(end, RunEnd::Stopped(ImportFailure::PublishFailed));
    assert_eq!(cursors.load().expect("cursor").expect("saved").next, jan(3));
}

#[tokio::test(start_paused = true)]
async fn a_garmin_day_saved_before_a_crash_is_fetched_again_and_stored_once() {
    let dir = TempDir::new().expect("tempdir");
    let (garmin, cursors) = (Garmin::default(), cursors(&dir));
    *cursors.fail_after_a_publish.lock().expect("lock") = true;
    let (store, publisher, running) = start(&dir);
    assert_eq!(
        import(&garmin, &publisher, &cursors, jan(1)).await,
        RunEnd::Stopped(ImportFailure::ProgressNotSaved)
    );
    running.abort();
    assert!(running.await.expect_err("aborted").is_cancelled());
    drop(store);

    // The restart moves the day to long-term storage, which empties the log.
    let (store, publisher, _running) = start(&dir);
    let cursors = Cursors {
        first: jan(2),
        ..cursors
    };
    assert_eq!(
        import(&garmin, &publisher, &cursors, jan(1)).await,
        RunEnd::Done
    );
    assert_eq!(*garmin.fetched.lock().expect("lock"), [jan(1), jan(1)]);
    assert_eq!(cursors.load().expect("cursor").expect("saved").next, jan(2));
    let query = SeriesQuery {
        metric: Metric::Steps,
        source_id: None,
        from: noon(jan(1)),
        to: noon(jan(2)),
        bucket_secs: None,
    };
    let rows = store.series(&query).await.expect("series");
    assert_eq!(rows.len(), 1);
}
