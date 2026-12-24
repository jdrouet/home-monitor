use std::time::Duration;

use crate::{OfflineAlert, OfflineEvent, Timestamp};

/// A sensor counts as not reporting once its newest measurement is this old.
pub const OFFLINE_AFTER: Duration = Duration::from_secs(60 * 60);

/// An offline sensor is reminded about this long after the last notification.
pub const REMIND_EVERY: Duration = Duration::from_secs(12 * 60 * 60);

/// No new alert is sent this soon after a start, so sensors can report first.
const HOLD_AFTER_START: Duration = Duration::from_secs(10 * 60);

/// Tracks one sensor's silence and which offline notification was delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfflineWatch {
    started: Timestamp,
    last_seen: Timestamp,
    notified: Option<Notified>,
}

/// The delivered alert: when its episode began and when it was last notified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Notified {
    since: Timestamp,
    at: Timestamp,
}

impl OfflineWatch {
    /// Last seen at the later of the saved and newest stored times, else at
    /// `started`. Stored times after `started` come from a wrong clock and are
    /// ignored.
    pub fn new(
        started: Timestamp,
        stored: impl IntoIterator<Item = Timestamp>,
        saved: Option<OfflineAlert>,
    ) -> Self {
        let newest = stored.into_iter().filter(|at| *at <= started).max();
        Self {
            started,
            last_seen: saved
                .map(|alert| alert.last_seen)
                .max(newest)
                .unwrap_or(started),
            notified: saved.map(|alert| Notified {
                since: alert.since,
                at: alert.notified_at,
            }),
        }
    }

    /// The alert delivered and not yet resolved, if any.
    pub fn active(&self) -> Option<OfflineAlert> {
        self.notified.map(|notified| OfflineAlert {
            last_seen: self.last_seen,
            since: notified.since,
            notified_at: notified.at,
        })
    }

    /// Records a measurement time; it never moves `last_seen` backwards.
    pub fn saw(&mut self, at: Timestamp) {
        self.last_seen = self.last_seen.max(at);
    }

    /// The notification owed at `now`, if any. Pure: state changes only
    /// through `delivered`.
    pub fn due(&self, now: Timestamp) -> Option<OfflineEvent> {
        let silent_for = now.duration_since(self.last_seen);
        match (silent_for >= OFFLINE_AFTER, self.notified) {
            (true, None) if now.duration_since(self.started) >= HOLD_AFTER_START => {
                Some(OfflineEvent::Offline { silent_for })
            }
            (true, Some(n)) if now.duration_since(n.at) >= REMIND_EVERY => {
                Some(OfflineEvent::StillOffline { silent_for })
            }
            (false, Some(_)) => Some(OfflineEvent::Back),
            _ => None,
        }
    }

    /// Records that `event` was accepted by the notifier at `now`.
    pub fn delivered(&mut self, event: OfflineEvent, now: Timestamp) {
        self.notified = match event {
            OfflineEvent::Offline { .. } => Some(Notified {
                since: now,
                at: now,
            }),
            OfflineEvent::StillOffline { .. } => Some(Notified {
                since: self.notified.map_or(now, |n| n.since),
                at: now,
            }),
            OfflineEvent::Back => None,
        };
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::{OfflineAlert, OfflineEvent, Timestamp};

    use super::OfflineWatch;

    const BASELINE: i64 = 1_000_000_000_000;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_micros(BASELINE + secs * 1_000_000)
    }

    fn hours(h: u64) -> Duration {
        Duration::from_secs(h * 3600)
    }

    fn fresh(start: Timestamp) -> OfflineWatch {
        OfflineWatch::new(start, [], None)
    }

    fn notified_offline() -> OfflineWatch {
        let mut watch = fresh(at(0));
        let event = watch.due(at(3600)).expect("offline is due");
        watch.delivered(event, at(3600));
        watch
    }

    #[test]
    fn silent_just_under_an_hour_is_fine() {
        assert_eq!(fresh(at(0)).due(at(3599)), None);
    }

    #[test]
    fn silent_for_an_hour_is_offline() {
        assert_eq!(
            fresh(at(0)).due(at(3600)),
            Some(OfflineEvent::Offline {
                silent_for: hours(1)
            })
        );
    }

    #[test]
    fn due_does_not_change_state() {
        let watch = fresh(at(0));
        let _ = watch.due(at(3600));
        assert_eq!(watch, fresh(at(0)));
    }

    #[test]
    fn reminder_comes_twelve_hours_after_delivery() {
        let watch = notified_offline();
        assert_eq!(watch.due(at(3600 + 12 * 3600 - 1)), None);
        assert_eq!(
            watch.due(at(3600 + 12 * 3600)),
            Some(OfflineEvent::StillOffline {
                silent_for: hours(13)
            })
        );
    }

    #[test]
    fn delivered_reminder_restarts_the_timer() {
        let mut watch = notified_offline();
        let reminder_at = at(3600 + 12 * 3600);
        let event = watch.due(reminder_at).expect("reminder is due");
        watch.delivered(event, reminder_at);
        assert_eq!(watch.due(at(3600 + 24 * 3600 - 1)), None);
        assert!(watch.due(at(3600 + 24 * 3600)).is_some());
    }

    #[test]
    fn a_new_measurement_after_an_alert_is_back() {
        let mut watch = notified_offline();
        watch.saw(at(4000));
        assert_eq!(watch.due(at(4001)), Some(OfflineEvent::Back));
    }

    #[test]
    fn delivered_back_clears_the_alert() {
        let mut watch = notified_offline();
        watch.saw(at(4000));
        watch.delivered(OfflineEvent::Back, at(4001));
        assert_eq!(watch.due(at(4002)), None);
    }

    #[test]
    fn older_measurements_do_not_move_last_seen_back() {
        let mut watch = fresh(at(1000));
        watch.saw(at(10));
        assert_eq!(watch.due(at(1000 + 3599)), None);
        assert!(watch.due(at(1000 + 3600)).is_some());
    }

    #[test]
    fn a_restored_alert_reminds_twelve_hours_after_its_notification() {
        let mut watch = OfflineWatch::new(
            at(3600),
            [],
            Some(OfflineAlert {
                last_seen: at(0),
                since: at(3600),
                notified_at: at(3600),
            }),
        );
        assert_eq!(watch.due(at(3600 + 12 * 3600 - 1)), None);
        assert_eq!(
            watch.due(at(3600 + 12 * 3600)),
            Some(OfflineEvent::StillOffline {
                silent_for: hours(13)
            })
        );
        watch.saw(at(4000));
        assert_eq!(watch.due(at(4001)), Some(OfflineEvent::Back));
    }

    #[test]
    fn the_active_alert_round_trips() {
        let alert = OfflineAlert {
            last_seen: at(10),
            since: at(3000),
            notified_at: at(3610),
        };
        assert_eq!(
            OfflineWatch::new(at(3600), [], Some(alert)).active(),
            Some(alert)
        );
        assert_eq!(fresh(at(10)).active(), None);
        assert_eq!(
            notified_offline().active().map(|a| a.notified_at),
            Some(at(3600))
        );
    }

    #[test]
    fn reminders_keep_the_onset() {
        let mut watch = notified_offline();
        let reminder_at = at(3600 + 12 * 3600);
        let event = watch.due(reminder_at).expect("reminder is due");
        watch.delivered(event, reminder_at);
        let alert = watch.active().expect("still active");
        assert_eq!(alert.since, at(3600));
        assert_eq!(alert.notified_at, reminder_at);
    }

    #[test]
    fn a_sensor_never_alerted_is_never_back() {
        let mut watch = fresh(at(0));
        watch.saw(at(100));
        assert_eq!(watch.due(at(200)), None);
    }

    #[test]
    fn a_resumed_watch_holds_the_next_new_alert() {
        let saved = OfflineAlert {
            last_seen: at(-5 * 3600),
            since: at(-4 * 3600),
            notified_at: at(-4 * 3600),
        };
        let mut watch = OfflineWatch::new(at(0), [at(-58 * 60)], Some(saved));
        assert_eq!(watch.due(at(60)), Some(OfflineEvent::Back));
        watch.delivered(OfflineEvent::Back, at(60));
        assert_eq!(watch.due(at(120)), None);
        assert_eq!(watch.due(at(599)), None);
        assert_eq!(
            watch.due(at(600)),
            Some(OfflineEvent::Offline {
                silent_for: Duration::from_secs(68 * 60)
            })
        );
    }

    #[test]
    fn a_saved_alert_seen_later_than_the_store_keeps_its_time() {
        let alert = OfflineAlert {
            last_seen: at(0),
            since: at(3600),
            notified_at: at(3600),
        };
        let watch = OfflineWatch::new(at(3600), [at(-3600)], Some(alert));
        assert_eq!(watch.active(), Some(alert));
    }

    #[test]
    fn a_stored_time_after_the_start_is_ignored() {
        let watch = OfflineWatch::new(at(0), [at(24 * 3600)], None);
        assert_eq!(watch.due(at(3599)), None);
        assert_eq!(
            watch.due(at(3600)),
            Some(OfflineEvent::Offline {
                silent_for: hours(1)
            })
        );
    }

    #[test]
    fn an_older_stored_time_counts_when_the_newest_is_after_the_start() {
        let watch = OfflineWatch::new(at(0), [at(24 * 3600), at(-30 * 60)], None);
        assert_eq!(watch.due(at(1799)), None);
        assert_eq!(
            watch.due(at(1800)),
            Some(OfflineEvent::Offline {
                silent_for: hours(1)
            })
        );
    }
}
