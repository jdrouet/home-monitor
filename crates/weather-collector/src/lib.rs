use std::convert::Infallible;
use std::time::Duration;

use config::{MqttConfig, WeatherCollectorConfig};
use domain::SourceId;
use mqtt::MqttPublisher;
use open_meteo::OpenMeteo;
use use_cases::collect_weather;

const CLIENT_ID: &str = "weather-collector";
const SOURCE_ID: &str = "open-meteo";
const POLL_PERIOD: Duration = Duration::from_secs(15 * 60);

pub async fn run(mqtt: MqttConfig, weather: WeatherCollectorConfig) -> anyhow::Result<Infallible> {
    let provider = OpenMeteo::new(weather.latitude, weather.longitude);
    let publisher = MqttPublisher::connect(&mqtt.host, mqtt.port, CLIENT_ID);
    let source_id = SourceId::from(SOURCE_ID.to_owned());
    match collect_weather(&provider, &publisher, &source_id, POLL_PERIOD).await {}
}
