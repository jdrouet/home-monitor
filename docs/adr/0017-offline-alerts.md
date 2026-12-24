# ADR-0017: Offline alert decisions

Status: accepted (alert state persistence superseded by ADR-0019; MQTT
subscription replaced by an in-process queue, ADR-0029; startup amended for #56)

## Context
Issue #6 needs a notification when a sensor stops reporting. ADR-0004,
ADR-0011 and ADR-0012 leave the details open, and ADR-0011's alert state file
is out of scope for this issue.

## Decision
- `alerter` subscribes to `measurements/#` at QoS 1 with a persistent session
  under client id `alerter`. It watches configured sensors only; unknown
  sensors never raise an alert.
- A sensor is offline once its newest measurement is 1 h old. The first
  notification names its room; a reminder follows 12 h after the last delivered
  one; a "back" notification follows its next measurement, only if an offline
  notification was delivered.
- Last seen is the measurement's own timestamp, never the receive time, and it
  only moves forward, so redelivered or backlog batches cannot hide or end an
  outage.
- Alert state is kept in memory only, replacing for now the JSON state file of
  ADR-0011. At startup a configured sensor counts as last seen at its newest
  stored reading, or at the startup time when it has none (amended for #56).
  Stored readings dated after the startup time are ignored, because they come
  from a wrong clock. A saved alert's last seen is used when it is later than
  the newest stored reading.
- No new offline alert is sent in the first 10 minutes after a start, so that
  sensors can report first. The wait is fixed. Reminders and "back"
  notifications are not held, so the 12 h rhythm does not move (#56).
- A check runs every 60 s. State changes only after ntfy accepts a
  notification; a failed send is retried at the next check.
- Each notification is decided from current state just before it is sent, and a
  reminder counts from the moment the previous notification was accepted.
- Notifications go through a `Notifier` port in `use-cases`, implemented by a
  new `ntfy` crate: a POST to `<url>/<topic>` with the message as body and the
  title as the `title` query parameter.
- The ntfy URL is `[alerter] ntfy_url` in `config.toml`. The topic is a secret
  (ADR-0012): the `NTFY_TOPIC` environment variable from `.env`, validated at
  startup as 1 to 64 letters, digits, `-` or `_`. Errors never include the ntfy
  URL, so the topic stays out of logs.
- ntfy runs as a Compose service on the LAN, host port 8081, with its default
  in-memory cache. The image builder now compiles the `alerter` binary too.

## Consequences
- After a restart, a sensor that is already silent alerts 1 h after its last
  reading, or 10 minutes after the start if that is later. Active alerts are
  kept (ADR-0019). A sensor with no usable stored reading and no saved alert
  counts from the start.
- If a sensor reported again before a restart but its "back" notification was
  not delivered, the notification is still sent while that reading is less
  than 1 h old. After that the alert stays active until the sensor reports
  again.
- The 10 minutes are measured on the wall clock, so a forward clock correction
  of more than 10 minutes just after a start can end the wait early. A backward
  correction lengthens the wait by the same amount.
- A notification whose response is lost is sent again at the next check.
- Notifications arrive up to 60 s after their threshold.
- Compose needs a `.env` file before the stack starts.
