use std::convert::Infallible;
use std::sync::Arc;

use anyhow::anyhow;
use axum::Router;
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::get;
use config::Config;
use domain::{AlertState, Measurement, SeriesQuery, Thermometer, Timestamp};
use paris_clock::paris_day_start;
use tokio::net::TcpListener;
use tracing::error;
use use_cases::{
    AlertReader, CalendarDay, HEALTH_METRICS, ImportReader, MeasurementStore, ReadError,
    build_alert_summary, build_health, build_history, build_import_summary, build_overview,
    history_query, read_part, read_part_blocking,
};

use crate::health_days::health_days;
use crate::imports_page::Imports;
use crate::{
    alerts_page, health_page, history_page, history_params, imports_page, overview_page,
    uplot_assets,
};

const HEALTH_DAYS: usize = 30;

struct AppState<S, A, I> {
    store: Arc<S>,
    alerts: Arc<A>,
    /// Absent without a `[health_collector]` section.
    imports: Option<Arc<I>>,
    thermometers: Vec<Thermometer>,
}

pub async fn run<S, A, I>(
    config: Config,
    listener: TcpListener,
    store: Arc<S>,
    alerts: A,
    imports: Option<Arc<I>>,
) -> anyhow::Result<Infallible>
where
    S: MeasurementStore + Send + Sync + 'static,
    A: AlertReader,
    I: ImportReader,
{
    let served = axum::serve(listener, app(&config, store, alerts, imports)).await;
    Err(anyhow!("http server ended: {served:?}"))
}

fn app<S, A, I>(config: &Config, store: Arc<S>, alerts: A, imports: Option<Arc<I>>) -> Router
where
    S: MeasurementStore + Send + Sync + 'static,
    A: AlertReader,
    I: ImportReader,
{
    let state = AppState {
        store,
        alerts: Arc::new(alerts),
        imports,
        thermometers: config.thermometers.clone(),
    };
    state.router()
}

impl<S, A, I> AppState<S, A, I>
where
    S: MeasurementStore + Send + Sync + 'static,
    A: AlertReader,
    I: ImportReader,
{
    fn router(self) -> Router {
        Router::new()
            .route("/", get(Self::overview))
            .route("/history", get(Self::history))
            .route("/alerts", get(Self::alerts))
            .route("/health", get(Self::health))
            .route("/imports", get(Self::imports))
            .route("/healthz", get(|| async { "ok" }))
            .route("/assets/uplot-1.6.32.min.js", get(uplot_assets::script))
            .route(
                "/assets/uplot-1.6.32.min.css",
                get(uplot_assets::stylesheet),
            )
            .with_state(Arc::new(self))
    }

    async fn read_alerts(&self) -> Result<AlertState, ReadError<A::Error>> {
        let reader = Arc::clone(&self.alerts);
        read_part(async move { reader.alerts().await }).await
    }

    async fn read_latest(&self) -> Result<Vec<Measurement>, ReadError<Infallible>> {
        let store = Arc::clone(&self.store);
        read_part_blocking(move || store.latest()).await
    }

    async fn read_series(
        &self,
        query: SeriesQuery,
    ) -> Result<Vec<Measurement>, ReadError<S::Error>> {
        let store = Arc::clone(&self.store);
        read_part(async move { store.series(&query).await }).await
    }

    async fn overview(State(state): State<Arc<Self>>) -> Response {
        let now = Timestamp::now();
        let (latest, alerts) = tokio::join!(state.read_latest(), state.read_alerts());
        let overview = latest
            .inspect_err(|error| error!(%error, "cannot read latest values from the store"))
            .ok()
            .map(|latest| build_overview(&state.thermometers, &latest, now, paris_day_start(now)));
        let summary = alerts
            .inspect_err(|error| error!(%error, "cannot read the alerts from the alerter"))
            .ok()
            .map(|alerts| build_alert_summary(&state.thermometers, &alerts));
        overview_page::render(overview.as_ref(), summary.as_ref(), now)
    }

    async fn history(
        State(state): State<Arc<Self>>,
        Query(pairs): Query<Vec<(String, String)>>,
    ) -> Response {
        let selection = history_params::parse(&pairs, &state.thermometers);
        let now = Timestamp::now();
        let chart = state
            .read_series(history_query(&selection, now))
            .await
            .inspect_err(|error| error!(%error, "cannot read the series from the store"))
            .ok()
            .map(|rows| build_history(&state.thermometers, &selection, now, &rows));
        history_page::render(&selection, &state.thermometers, chart.as_ref())
    }

    async fn alerts(State(state): State<Arc<Self>>) -> Response {
        let now = Timestamp::now();
        let summary = state
            .read_alerts()
            .await
            .inspect_err(|error| error!(%error, "cannot read the alerts from the alerter"))
            .ok()
            .map(|alert_state| build_alert_summary(&state.thermometers, &alert_state));
        alerts_page::render(summary.as_ref(), now)
    }

    async fn health(State(state): State<Arc<Self>>) -> Response {
        let days = health_days(Timestamp::now(), HEALTH_DAYS);
        let rows = state
            .health_measurements(&days)
            .await
            .inspect_err(|error| error!(%error, "cannot read the health series from the store"))
            .ok()
            .map(|measurements| build_health(&days, &measurements));
        health_page::render(rows.as_deref())
    }

    async fn imports(State(state): State<Arc<Self>>) -> Response {
        let Some(reader) = &state.imports else {
            return imports_page::render(Imports::NotSetUp, Timestamp::now());
        };
        let reader = Arc::clone(reader);
        let status = read_part_blocking(move || reader.status(Timestamp::now())).await;
        let now = Timestamp::now();
        match status {
            Ok(status) => {
                let summary = build_import_summary(&status);
                imports_page::render(Imports::Report(&summary), now)
            }
            Err(error) => {
                error!(%error, "cannot read the import status from the health collector");
                imports_page::render(Imports::Unavailable, now)
            }
        }
    }

    /// One store query per health metric over all of `days`, run in turn.
    async fn health_measurements(
        &self,
        days: &[CalendarDay],
    ) -> Result<Vec<Measurement>, ReadError<S::Error>> {
        let from = days
            .last()
            .map_or(Timestamp::from_micros(0), |day| day.start);
        let to = days
            .first()
            .map_or(Timestamp::from_micros(0), |day| day.end);
        let mut measurements = Vec::new();
        for metric in HEALTH_METRICS {
            let query = SeriesQuery {
                metric,
                source_id: None,
                from,
                to,
                bucket_secs: None,
            };
            measurements.extend(self.read_series(query).await?);
        }
        Ok(measurements)
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::io;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use axum::extract::{Query, State};
    use axum::http::StatusCode;
    use config::Config;
    use domain::{
        AlertState, Deviation, ImportStatus, MacAddress, Measurement, Metric, SeriesQuery,
        SourceId, SourceKind, TemperatureAlert, Thermometer, Timestamp,
    };
    use tokio::sync::Notify;
    use tokio::time::{Instant, advance, sleep, timeout};
    use use_cases::{AlertReader, ImportReader, MeasurementStore, READ_LIMIT};

    use crate::page::read;

    use super::AppState;

    #[derive(Default)]
    enum FakeLatest {
        #[default]
        Rows,
        Panics,
        /// Until the sender is dropped.
        /// The `Notify` signals that the read is running.
        Blocks(Mutex<mpsc::Receiver<()>>, Arc<Notify>),
    }

    #[derive(Default)]
    enum FakeSeries {
        #[default]
        Rows,
        Fails,
        Panics,
        Pending,
        /// Blocks its thread until the sender is dropped.
        Blocks(Mutex<mpsc::Receiver<()>>),
        Takes(Duration),
    }

    #[derive(Default)]
    struct FakeStore {
        latest: FakeLatest,
        series: FakeSeries,
        /// What a successful read draws from.
        rows: Vec<Measurement>,
    }

    impl MeasurementStore for FakeStore {
        type Error = io::Error;

        fn append(&self, _batch: Vec<Measurement>) -> Result<(), io::Error> {
            Ok(())
        }

        fn latest(&self) -> Vec<Measurement> {
            match &self.latest {
                FakeLatest::Rows => self.rows.clone(),
                FakeLatest::Panics => panic!("the latest read fails"),
                FakeLatest::Blocks(released, started) => {
                    let released = released.lock().expect("lock");
                    started.notify_one();
                    let _ = released.recv_timeout(Duration::from_secs(10));
                    Vec::new()
                }
            }
        }

        async fn series(&self, query: &SeriesQuery) -> Result<Vec<Measurement>, io::Error> {
            match &self.series {
                FakeSeries::Rows => {}
                FakeSeries::Fails => return Err(io::Error::other("the store is broken")),
                FakeSeries::Panics => panic!("the series read fails"),
                FakeSeries::Pending => pending().await,
                FakeSeries::Blocks(released) => {
                    let released = released.lock().expect("lock");
                    let _ = released.recv_timeout(Duration::from_secs(10));
                }
                FakeSeries::Takes(duration) => sleep(*duration).await,
            }
            let matches = |row: &&Measurement| {
                row.metric == query.metric
                    && (query.from..query.to).contains(&row.timestamp)
                    && query
                        .source_id
                        .as_ref()
                        .is_none_or(|id| *id == row.source_id)
            };
            Ok(self.rows.iter().filter(matches).cloned().collect())
        }

        async fn flush_due(&self, _now: Timestamp) -> Result<(), io::Error> {
            Ok(())
        }
    }

    enum FakeImports {
        Reports(ImportStatus),
        Panics,
        /// Until the sender is dropped.
        /// The `Notify` signals that the read is running.
        Blocks(Mutex<mpsc::Receiver<()>>, Arc<Notify>),
    }

    impl ImportReader for FakeImports {
        fn status(&self, _now: Timestamp) -> ImportStatus {
            match self {
                Self::Reports(status) => status.clone(),
                Self::Panics => panic!("the import read fails"),
                Self::Blocks(released, started) => {
                    let released = released.lock().expect("lock");
                    started.notify_one();
                    let _ = released.recv_timeout(Duration::from_secs(10));
                    ImportStatus::default()
                }
            }
        }
    }

    enum FakeAlerts {
        Reports(AlertState),
        Fails,
        Panics,
        Pending,
    }

    impl AlertReader for FakeAlerts {
        type Error = io::Error;

        async fn alerts(&self) -> Result<AlertState, io::Error> {
            match self {
                Self::Reports(state) => Ok(state.clone()),
                Self::Fails => Err(io::Error::other("the alerter is gone")),
                Self::Panics => panic!("the alerts read fails"),
                Self::Pending => pending().await,
            }
        }
    }

    type TestState = AppState<FakeStore, FakeAlerts, FakeImports>;

    fn state_with(
        store: FakeStore,
        alerts: FakeAlerts,
        imports: Option<FakeImports>,
        thermometers: Vec<Thermometer>,
    ) -> Arc<TestState> {
        Arc::new(AppState {
            store: Arc::new(store),
            alerts: Arc::new(alerts),
            imports: imports.map(Arc::new),
            thermometers,
        })
    }

    /// A state with an empty store and failing alerts.
    fn state(imports: Option<FakeImports>) -> Arc<TestState> {
        state_with(FakeStore::default(), FakeAlerts::Fails, imports, Vec::new())
    }

    async fn assert_only_the_alerts_are_unavailable(alerts: FakeAlerts) {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let room = config.thermometers[0].room.to_string();
        let state = state_with(FakeStore::default(), alerts, None, config.thermometers);
        let pages = async {
            tokio::join!(
                TestState::alerts(State(Arc::clone(&state))),
                TestState::overview(State(state)),
            )
        };
        let (alerts, overview) = timeout(Duration::from_secs(30), pages)
            .await
            .expect("both pages answer");

        let (status, html) = read(alerts).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("Alerts unavailable"));
        let (status, html) = read(overview).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Alerts unavailable"));
        assert!(html.contains(&room));
    }

    const EXAMPLE: &str = include_str!("../../../config.example.toml");

    #[tokio::test]
    async fn failing_alerts_leave_the_rooms_on_the_overview() {
        assert_only_the_alerts_are_unavailable(FakeAlerts::Fails).await;
    }

    #[tokio::test]
    async fn panicking_alerts_leave_the_rooms_on_the_overview() {
        assert_only_the_alerts_are_unavailable(FakeAlerts::Panics).await;
    }

    #[tokio::test(start_paused = true)]
    async fn pending_alerts_leave_the_rooms_on_the_overview() {
        assert_only_the_alerts_are_unavailable(FakeAlerts::Pending).await;
    }

    /// A temperature alert on the first room of the example, and that room.
    fn active_alert() -> (Vec<Thermometer>, AlertState, String) {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let mut alerts = AlertState::default();
        alerts.temperature.insert(
            SourceId::from(config.thermometers[0].mac),
            TemperatureAlert {
                deviation: Deviation::TooHot,
                celsius: 31.5,
                since: Timestamp::from_micros(0),
                notified_at: Timestamp::from_micros(0),
            },
        );
        let room = config.thermometers[0].room.to_string();
        (config.thermometers, alerts, room)
    }

    #[tokio::test]
    async fn an_active_alert_is_shown_on_the_alerts_page() {
        let (thermometers, alerts, room) = active_alert();
        let alerts = FakeAlerts::Reports(alerts);
        let state = state_with(FakeStore::default(), alerts, None, thermometers);
        let (status, html) = read(TestState::alerts(State(state)).await).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Active (1)"));
        assert!(html.contains("31.5 °C at last notification"));
        assert!(html.contains(&room));
    }

    /// A store holding `rows`, and the example's thermometers.
    fn state_holding(rows: Vec<Measurement>) -> Arc<TestState> {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let store = FakeStore {
            rows,
            ..FakeStore::default()
        };
        state_with(store, FakeAlerts::Fails, None, config.thermometers)
    }

    /// A temperature of the example's first room, `age` old.
    fn room_temperature(celsius: f64, age: Duration) -> Measurement {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let age = i64::try_from(age.as_micros()).expect("short age");
        Measurement {
            timestamp: Timestamp::from_micros(Timestamp::now().as_micros() - age),
            source_kind: SourceKind::Ble,
            source_id: SourceId::from(config.thermometers[0].mac),
            metric: Metric::Temperature,
            value: celsius,
        }
    }

    #[tokio::test]
    async fn stored_values_reach_the_overview() {
        let state = state_holding(vec![room_temperature(23.7, Duration::ZERO)]);
        let (status, html) = read(TestState::overview(State(state)).await).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(r#"<span class="metric-value">23.7</span>"#));
    }

    #[tokio::test]
    async fn stored_values_reach_the_history_chart() {
        // The 24 h window rolls with the clock, so a day change cannot move the row out.
        let row = room_temperature(23.75, Duration::from_secs(3600));
        let state = state_holding(vec![row]);
        let response = TestState::history(State(state), Query(Vec::new())).await;
        let (status, html) = read(response).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("23.75"));
    }

    #[tokio::test]
    async fn stored_values_reach_the_health_table() {
        // A day change before the page reads the clock leaves the rows in its 30 days.
        let reading = |metric, value| Measurement {
            timestamp: Timestamp::now(),
            source_kind: SourceKind::Health,
            source_id: SourceId::from(MacAddress::new([0; 6])),
            metric,
            value,
        };
        let state = state_holding(vec![
            reading(Metric::Steps, 8431.0),
            reading(Metric::RestingHeartRate, 52.0),
        ]);
        let (status, html) = read(TestState::health(State(state)).await).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(r#"<td class="num">8431</td>"#));
        assert!(html.contains(r#"<td class="num">52</td>"#));
    }

    async fn assert_only_the_rooms_are_unavailable(latest: FakeLatest, started: Option<&Notify>) {
        let (thermometers, alerts, _) = active_alert();
        let store = FakeStore {
            latest,
            ..FakeStore::default()
        };
        let state = state_with(store, FakeAlerts::Reports(alerts), None, thermometers);
        // Advancing before the read runs would abort it before it starts.
        let (overview, ()) = tokio::join!(TestState::overview(State(state)), async {
            if let Some(started) = started {
                let signalled = timeout(Duration::from_secs(1), started.notified()).await;
                signalled.expect("the read starts");
                advance(READ_LIMIT).await;
            }
        });
        let (status, html) = read(overview).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("Room values unavailable"));
        assert!(html.contains("31.5 °C at last notification"));
        assert!(!html.contains("Alerts unavailable"));
    }

    #[tokio::test]
    async fn a_panicking_latest_read_leaves_the_alerts_on_the_overview() {
        assert_only_the_rooms_are_unavailable(FakeLatest::Panics, None).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_latest_read_leaves_the_alerts_on_the_overview() {
        let (release, released) = mpsc::channel();
        let started = Arc::new(Notify::new());
        let blocks = FakeLatest::Blocks(Mutex::new(released), Arc::clone(&started));
        assert_only_the_rooms_are_unavailable(blocks, Some(&started)).await;
        drop(release);
    }

    #[tokio::test]
    async fn a_broken_store_and_failing_alerts_render_both_notices() {
        let store = FakeStore {
            latest: FakeLatest::Panics,
            ..FakeStore::default()
        };
        let state = state_with(store, FakeAlerts::Fails, None, Vec::new());
        let (status, html) = read(TestState::overview(State(state)).await).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        let alerts = html.find("Alerts unavailable").expect("alerts notice");
        let rooms = html.find("Room values unavailable").expect("rooms notice");
        assert!(alerts < rooms);
    }

    async fn assert_the_series_pages_are_unavailable(series: FakeSeries) {
        let store = FakeStore {
            series,
            ..FakeStore::default()
        };
        let state = state_with(store, FakeAlerts::Fails, None, Vec::new());
        let pages = async {
            tokio::join!(
                TestState::history(State(Arc::clone(&state)), Query(Vec::new())),
                TestState::health(State(state)),
            )
        };
        let (history, health) = timeout(Duration::from_secs(60), pages)
            .await
            .expect("both pages answer");

        let (status, html) = read(history).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("History unavailable"));
        let (status, html) = read(health).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("Health data unavailable"));
    }

    #[tokio::test]
    async fn a_failing_series_read_is_a_bad_gateway_on_history_and_health() {
        assert_the_series_pages_are_unavailable(FakeSeries::Fails).await;
    }

    #[tokio::test]
    async fn a_panicking_series_read_is_a_bad_gateway_on_history_and_health() {
        assert_the_series_pages_are_unavailable(FakeSeries::Panics).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_pending_series_read_is_a_bad_gateway_on_history_and_health() {
        assert_the_series_pages_are_unavailable(FakeSeries::Pending).await;
    }

    // Real time: a read that blocks its own thread needs other workers.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_blocked_series_read_is_a_bad_gateway_on_history_and_health() {
        let (release, released) = mpsc::channel();
        assert_the_series_pages_are_unavailable(FakeSeries::Blocks(Mutex::new(released))).await;
        drop(release);
    }

    #[tokio::test(start_paused = true)]
    async fn each_health_query_has_its_own_limit() {
        let store = FakeStore {
            series: FakeSeries::Takes(Duration::from_secs(4)),
            ..FakeStore::default()
        };
        let state = state_with(store, FakeAlerts::Fails, None, Vec::new());
        let start = Instant::now();
        let (status, _) = read(TestState::health(State(state)).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(start.elapsed(), Duration::from_secs(24));
    }

    #[tokio::test]
    async fn a_panicking_import_read_is_a_bad_gateway_with_a_notice() {
        let state = state(Some(FakeImports::Panics));
        let (status, html) = read(TestState::imports(State(state)).await).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("Import status unavailable"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_import_read_is_a_bad_gateway_with_a_notice() {
        let (release, released) = mpsc::channel();
        let started = Arc::new(Notify::new());
        let blocks = FakeImports::Blocks(Mutex::new(released), Arc::clone(&started));
        let state = state(Some(blocks));
        // Advancing before the read runs would abort it before it starts.
        let (response, ()) = tokio::join!(TestState::imports(State(state)), async {
            let signalled = timeout(Duration::from_secs(1), started.notified()).await;
            signalled.expect("the read starts");
            advance(READ_LIMIT).await;
        });
        let (status, html) = read(response).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("Import status unavailable"));
        drop(release);
    }

    #[tokio::test]
    async fn without_a_health_collector_nothing_is_fetched_and_the_page_says_so() {
        let state = state(None);
        let (status, html) = read(TestState::imports(State(state)).await).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Garmin is not set up."));
    }

    #[tokio::test]
    async fn a_good_import_report_renders_the_jobs() {
        let state = state(Some(FakeImports::Reports(ImportStatus::default())));
        let (status, html) = read(TestState::imports(State(state)).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(html.matches("Not run yet").count(), 5);
    }
}
