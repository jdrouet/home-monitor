use config::HealthCollectorConfig;
use domain::{ImportStatus, Timestamp};
use garmin_connect::GarminConnect;
use state_file::{ActivityCursorFile, BackfillFile};
use tokio::sync::watch;
use use_cases::{ImportCursors, ImportReader};

use crate::run::{ACTIVITIES_FILE, ARCHIVE_FILE, BACKFILL_FILE, GAP_FILE};

/// The recorded job status joined with the progress read from the cursors.
pub struct ImportView {
    jobs: watch::Receiver<ImportStatus>,
    cursors: ImportCursors<BackfillFile, ActivityCursorFile>,
}

impl ImportView {
    pub fn new(section: &HealthCollectorConfig, jobs: watch::Receiver<ImportStatus>) -> Self {
        let path = |name: &str| section.token_file.with_file_name(name);
        Self {
            jobs,
            cursors: ImportCursors {
                gap: BackfillFile::new(path(GAP_FILE)),
                yearly: BackfillFile::new(path(BACKFILL_FILE)),
                activities: ActivityCursorFile::new(path(ACTIVITIES_FILE)),
                archive: BackfillFile::new(path(ARCHIVE_FILE)),
            },
        }
    }
}

impl ImportReader for ImportView {
    /// The next pull is the one the pull loop recorded, never recomputed here.
    fn status(&self, now: Timestamp) -> ImportStatus {
        let jobs = self.jobs.borrow().clone();
        self.cursors.status::<GarminConnect>(jobs, now)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::NaiveDate;
    use config::Config;
    use domain::{
        AttemptEnd, AttemptOutcome, ImportAttempt, ImportCounts, ImportEta, ImportFailure,
        ImportJob, ImportProgress, ImportStatus, Timestamp,
    };
    use state_file::{ActivityCursorFile, BackfillFile};
    use tokio::sync::watch;
    use use_cases::{
        ActivityCursor, ActivityCursorStore, BackfillCursor, BackfillStore, ImportCursors,
        ImportReader,
    };

    use crate::run::{ACTIVITIES_FILE, ARCHIVE_FILE, BACKFILL_FILE, GAP_FILE};

    use super::ImportView;

    const EXAMPLE: &str = include_str!("../../../config.example.toml");

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).expect("valid date")
    }

    fn missing(name: &str) -> PathBuf {
        PathBuf::from("/nonexistent-health-collector-dir").join(name)
    }

    fn view(status: ImportStatus) -> (watch::Sender<ImportStatus>, ImportView) {
        let (sender, receiver) = watch::channel(status);
        let view = ImportView {
            jobs: receiver,
            cursors: ImportCursors {
                gap: BackfillFile::new(missing("gap.json")),
                yearly: BackfillFile::new(missing("yearly.json")),
                activities: ActivityCursorFile::new(missing("activities.json")),
                archive: BackfillFile::new(missing("archive.json")),
            },
        };
        (sender, view)
    }

    fn recorded() -> ImportStatus {
        let mut status = ImportStatus {
            next_pull: Some(Timestamp::from_micros(100)),
            ..ImportStatus::default()
        };
        let attempt = ImportAttempt {
            started: Timestamp::from_micros(1),
            ended: Some(AttemptEnd {
                at: Timestamp::from_micros(2),
                outcome: AttemptOutcome::Failed(ImportFailure::GarminDown),
                counts: ImportCounts::default(),
            }),
        };
        status.record(
            ImportJob::Workouts,
            attempt,
            Timestamp::from_micros(100),
            None,
        );
        status
    }

    #[test]
    fn the_report_holds_the_recorded_job_and_the_next_pull() {
        let (_sender, view) = view(recorded());
        let status = view.status(Timestamp::from_micros(50));
        assert_eq!(status.next_pull, Some(Timestamp::from_micros(100)));
        let workouts = &status.jobs[&ImportJob::Workouts];
        assert_eq!(workouts.retry_at, Some(Timestamp::from_micros(100)));
        assert_eq!(workouts.attempts.len(), 1);
    }

    #[test]
    fn missing_cursors_give_no_progress_and_an_unknown_finish_for_a_running_job() {
        let mut status = ImportStatus {
            next_pull: Some(Timestamp::from_micros(100)),
            ..ImportStatus::default()
        };
        let running = ImportAttempt {
            started: Timestamp::from_micros(1),
            ended: None,
        };
        status.record(
            ImportJob::HealthHistory,
            running,
            Timestamp::from_micros(100),
            None,
        );
        let (_sender, view) = view(status);
        let report = view.status(Timestamp::from_micros(50));
        let job = &report.jobs[&ImportJob::HealthHistory];
        assert_eq!(job.progress, None::<ImportProgress>);
        assert_eq!(job.eta, Some(ImportEta::Unknown));
    }

    #[test]
    fn a_new_record_shows_in_the_next_report() {
        let (sender, view) = view(ImportStatus::default());
        let before = view.status(Timestamp::from_micros(0));
        assert!(before.jobs.is_empty() || before.jobs.values().all(|job| job.attempts.is_empty()));
        sender.send_replace(recorded());
        let after = view.status(Timestamp::from_micros(0));
        assert_eq!(after.jobs[&ImportJob::Workouts].attempts.len(), 1);
    }

    #[test]
    fn each_job_takes_its_progress_from_its_own_cursor_file() {
        let folder = tempfile::tempdir().expect("temp folder");
        let token_file = folder.path().join("tokens.json");
        let section = format!(
            "[health_collector]\ntoken_file = \"{}\"\n",
            token_file.display()
        );
        let config: Config = EXAMPLE
            .replace("[health_collector]\n", &section)
            .parse()
            .expect("config is valid");
        for (file, next) in [(GAP_FILE, 10), (BACKFILL_FILE, 11), (ARCHIVE_FILE, 12)] {
            let cursor = BackfillCursor {
                next: date(next),
                last: date(20),
            };
            BackfillFile::new(folder.path().join(file))
                .save(&cursor)
                .expect("cursor saves");
        }
        let walked = ActivityCursor {
            done: true,
            ..ActivityCursor::fresh()
        };
        ActivityCursorFile::new(folder.path().join(ACTIVITIES_FILE))
            .save(&walked)
            .expect("cursor saves");

        let section = config.health_collector.expect("section is present");
        let (_sender, jobs) = watch::channel(ImportStatus::default());
        let status = ImportView::new(&section, jobs).status(Timestamp::from_micros(0));

        let days = |done, left| {
            Some(ImportProgress::Days {
                done_through: date(done),
                left,
            })
        };
        let progress = |job| status.jobs[&job].progress;
        assert_eq!(progress(ImportJob::MissedDays), days(9, 11));
        assert_eq!(progress(ImportJob::HealthHistory), days(10, 10));
        assert_eq!(progress(ImportJob::DailyArchive), days(11, 9));
        assert_eq!(
            progress(ImportJob::Workouts),
            Some(ImportProgress::Workouts { complete: true })
        );
    }
}
