use std::num::NonZeroU32;

use crate::{Metric, SourceId, Timestamp};

/// Selects the readings of one metric over a time range. `from` is inclusive
/// and `to` exclusive. With `bucket_secs`, readings are averaged per source
/// into epoch-aligned buckets of that width.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesQuery {
    pub metric: Metric,
    pub source_id: Option<SourceId>,
    pub from: Timestamp,
    pub to: Timestamp,
    pub bucket_secs: Option<NonZeroU32>,
}
