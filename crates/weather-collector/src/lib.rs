use std::convert::Infallible;
use std::time::Duration;

use config::WeatherCollectorConfig;
use domain::SourceId;
use open_meteo::OpenMeteo;
use use_cases::{Publisher, collect_weather};

const SOURCE_ID: &str = "open-meteo";
const POLL_PERIOD: Duration = Duration::from_secs(15 * 60);

pub async fn run<P: Publisher>(
    weather: WeatherCollectorConfig,
    publisher: P,
) -> anyhow::Result<Infallible> {
    let provider = OpenMeteo::new(weather.latitude, weather.longitude);
    let source_id = SourceId::from(SOURCE_ID.to_owned());
    match collect_weather(&provider, &publisher, &source_id, POLL_PERIOD).await {}
}
