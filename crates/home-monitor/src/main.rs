mod command;
mod parts;

use std::env;
use std::net::{Ipv4Addr, SocketAddr};
use std::process;
use std::sync::Arc;

use alerter::AlertView;
use anyhow::{Context, anyhow};
use command::Command;
use config::Config;
use dashboard::PartAddresses;
use health_collector::ImportView;
use parts::Parts;
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::watch;
use tokio::task::LocalSet;
use tracing::{info, warn};

const USAGE: &str = "usage: home-monitor [health-collector login]";

fn main() {
    tracing_subscriber::fmt::init();
    let runtime = Runtime::new().expect("the tokio runtime starts");
    // The alerter's futures are not `Send`, so the parts share a `LocalSet`.
    if let Err(error) = LocalSet::new().block_on(&runtime, start()) {
        eprintln!("Error: {error:#}");
        // Exiting with the runtime alive: a stuck blocking thread cannot delay it.
        process::exit(1);
    }
}

async fn start() -> anyhow::Result<()> {
    let command = Command::parse(env::args().skip(1)).ok_or_else(|| anyhow!(USAGE))?;
    let config = config::load()?;
    match command {
        Command::Run => run(config).await,
        Command::Login => login(&config).await,
    }
}

async fn login(config: &Config) -> anyhow::Result<()> {
    let health = config
        .health_collector
        .as_ref()
        .context("config has no [health_collector] section")?;
    health_collector::login(health).await
}

struct Loopback {
    listener: TcpListener,
    address: SocketAddr,
}

async fn loopback(part: &str) -> anyhow::Result<Loopback> {
    let context = || format!("{part}: cannot listen on a loopback port");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .with_context(context)?;
    let address = listener.local_addr().with_context(context)?;
    Ok(Loopback { listener, address })
}

async fn run(config: Config) -> anyhow::Result<()> {
    for warning in config.warnings() {
        warn!("{warning}");
    }
    let http_listen = config.dashboard.http_listen;
    let dashboard = TcpListener::bind(http_listen)
        .await
        .with_context(|| format!("dashboard: cannot listen on {http_listen}"))?;
    let store = loopback("store").await?;
    let addresses = PartAddresses {
        store: store.address,
    };
    let (report, alerts) = watch::channel(None);
    let (jobs, watched) = watch::channel(Default::default());
    let imports = config
        .health_collector
        .as_ref()
        .map(|section| Arc::new(ImportView::new(section, watched)));

    let mut parts = Parts::default();
    parts.add("store", store::run(config.clone(), store.listener));
    parts.add(
        "alerter",
        alerter::run(config.clone(), imports.clone(), report),
    );
    parts.add("ble-collector", ble_collector::run(config.clone()));
    match &config.weather_collector {
        Some(weather) => parts.add(
            "weather-collector",
            weather_collector::run(config.mqtt.clone(), weather.clone()),
        ),
        None => info!("skipping weather-collector: config has no [weather_collector] section"),
    }
    match &config.health_collector {
        Some(section) => parts.add(
            "health-collector",
            health_collector::run(config.mqtt.clone(), section.clone(), jobs),
        ),
        None => info!("skipping health-collector: config has no [health_collector] section"),
    }
    parts.add(
        "dashboard",
        dashboard::run(config, dashboard, addresses, AlertView(alerts), imports),
    );
    Err(parts.first_failure().await)
}
