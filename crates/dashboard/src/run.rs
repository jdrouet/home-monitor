use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::anyhow;
use axum::Router;
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::get;
use config::Config;
use domain::{Measurement, SeriesQuery, Thermometer, Timestamp};
use paris_clock::paris_day_start;
use reqwest::Url;
use tokio::net::TcpListener;
use tracing::error;
use use_cases::{
    CalendarDay, HEALTH_METRICS, ImportReader, build_alert_summary, build_health, build_history,
    build_import_summary, build_overview, history_query, read_part_blocking,
};

use crate::alerter_client::AlerterClient;
use crate::health_days::health_days;
use crate::imports_page::Imports;
use crate::store_client::{StoreClient, StoreClientError};
use crate::{
    alerts_page, health_page, history_page, history_params, imports_page, overview_page,
    uplot_assets,
};

const HEALTH_DAYS: usize = 30;

struct AppState<I> {
    store: StoreClient,
    alerter: AlerterClient,
    /// Absent without a `[health_collector]` section.
    imports: Option<Arc<I>>,
    thermometers: Vec<Thermometer>,
}

/// Where the other parts answer.
pub struct PartAddresses {
    pub store: SocketAddr,
    pub alerter: SocketAddr,
}

pub async fn run<I: ImportReader>(
    config: Config,
    listener: TcpListener,
    parts: PartAddresses,
    imports: Option<Arc<I>>,
) -> anyhow::Result<Infallible> {
    let served = axum::serve(listener, app(&config, &parts, imports)?).await;
    Err(anyhow!("http server ended: {served:?}"))
}

fn base_url(address: SocketAddr) -> anyhow::Result<Url> {
    Ok(Url::parse(&format!("http://{address}/"))?)
}

fn app<I: ImportReader>(
    config: &Config,
    parts: &PartAddresses,
    imports: Option<Arc<I>>,
) -> anyhow::Result<Router> {
    let store_url = base_url(parts.store)?;
    let alerter_url = base_url(parts.alerter)?;
    let state = AppState {
        store: StoreClient::new(store_url.join("latest")?, store_url.join("series")?),
        alerter: AlerterClient::new(alerter_url.join("alerts")?),
        imports,
        thermometers: config.thermometers.clone(),
    };
    Ok(state.router())
}

impl<I: ImportReader> AppState<I> {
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

    async fn overview(State(state): State<Arc<Self>>) -> Response {
        let now = Timestamp::now();
        let (latest, alerts) = tokio::join!(state.store.latest(), state.alerter.alerts());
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
            .store
            .series(&history_query(&selection, now))
            .await
            .inspect_err(|error| error!(%error, "cannot read the series from the store"))
            .ok()
            .map(|rows| build_history(&state.thermometers, &selection, now, &rows));
        history_page::render(&selection, &state.thermometers, chart.as_ref())
    }

    async fn alerts(State(state): State<Arc<Self>>) -> Response {
        let now = Timestamp::now();
        let summary = state
            .alerter
            .alerts()
            .await
            .inspect_err(|error| error!(%error, "cannot read the alerts from the alerter"))
            .ok()
            .map(|alert_state| build_alert_summary(&state.thermometers, &alert_state));
        alerts_page::render(summary.as_ref(), now)
    }

    async fn health(State(state): State<Arc<Self>>) -> Response {
        let days = health_days(Timestamp::now(), HEALTH_DAYS);
        let rows = health_measurements(&state.store, &days)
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
}

/// One store query per health metric over all of `days`, run in turn.
async fn health_measurements(
    store: &StoreClient,
    days: &[CalendarDay],
) -> Result<Vec<Measurement>, StoreClientError> {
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
        measurements.extend(store.series(&query).await?);
    }
    Ok(measurements)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use axum::extract::{Query, State};
    use axum::http::StatusCode;
    use config::Config;
    use domain::{ImportStatus, Timestamp};
    use reqwest::Url;
    use tokio::sync::Notify;
    use tokio::time::advance;
    use use_cases::{ImportReader, READ_LIMIT};

    use crate::alerter_client::AlerterClient;
    use crate::page::read;
    use crate::store_client::StoreClient;

    use super::{AppState, PartAddresses, app};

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

    type TestState = AppState<FakeImports>;

    /// A state whose store and alerter refuse every connection.
    fn state(imports: Option<FakeImports>) -> Arc<TestState> {
        let unreachable = Url::parse("http://127.0.0.1:1/").expect("valid url");
        Arc::new(AppState {
            store: StoreClient::new(unreachable.clone(), unreachable.clone()),
            alerter: AlerterClient::new(unreachable),
            imports: imports.map(Arc::new),
            thermometers: Vec::new(),
        })
    }

    const EXAMPLE: &str = include_str!("../../../config.example.toml");

    #[test]
    fn the_app_builds_from_the_example_config() {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let address = "127.0.0.1:1".parse().expect("valid address");
        let parts = PartAddresses {
            store: address,
            alerter: address,
        };
        assert!(app::<FakeImports>(&config, &parts, None).is_ok());
    }

    #[tokio::test]
    async fn an_unreachable_alerter_is_a_bad_gateway_with_a_notice() {
        let state = state(None);
        let (status, html) = read(TestState::alerts(State(state)).await).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("Alerts unavailable"));
    }

    #[tokio::test]
    async fn an_unreachable_store_and_alerter_render_both_notices() {
        let state = state(None);
        let (status, html) = read(TestState::overview(State(state)).await).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        let alerts = html.find("Alerts unavailable").expect("alerts notice");
        let rooms = html.find("Room values unavailable").expect("rooms notice");
        assert!(alerts < rooms);
    }

    #[tokio::test]
    async fn an_unreachable_store_is_a_bad_gateway_on_the_history_page() {
        let state = state(None);
        let (status, html) = read(TestState::history(State(state), Query(Vec::new())).await).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("History unavailable"));
    }

    #[tokio::test]
    async fn an_unreachable_store_is_a_bad_gateway_on_the_health_page() {
        let state = state(None);
        let (status, html) = read(TestState::health(State(state)).await).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(html.contains("Health data unavailable"));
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
            started.notified().await;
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
