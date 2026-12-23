use std::convert::Infallible;
use std::time::Duration;

use anyhow::anyhow;
use use_cases::{Collector, Publisher};

const FLUSH_PERIOD: Duration = Duration::from_secs(60);

pub async fn run<P: Publisher>(publisher: P) -> anyhow::Result<Infallible> {
    let source = bluez::start().await?;
    Collector::default()
        .run(source, &publisher, FLUSH_PERIOD)
        .await;
    Err(anyhow!("advertisement source ended"))
}
