use std::convert::Infallible;
use std::time::Duration;

use anyhow::anyhow;
use config::Config;
use mqtt::MqttPublisher;
use use_cases::Collector;

const CLIENT_ID: &str = "ble-collector";
const FLUSH_PERIOD: Duration = Duration::from_secs(60);

pub async fn run(config: Config) -> anyhow::Result<Infallible> {
    let source = bluez::start().await?;
    let publisher = MqttPublisher::connect(&config.mqtt.host, config.mqtt.port, CLIENT_ID);
    Collector::default()
        .run(source, &publisher, FLUSH_PERIOD)
        .await;
    Err(anyhow!("advertisement source ended"))
}
