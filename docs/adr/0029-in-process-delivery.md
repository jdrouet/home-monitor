# ADR-0029: Readings delivered in process

Status: accepted (supersedes the MQTT part of ADR-0005, amends ADR-0028)

## Context
Issue #60 asks to run without Mosquitto. ADR-0028 put every part in one
process, so the broker only carried messages from that process back to itself.
It also accepted a batch when it was queued, not when it was saved.

## Decision
- Mosquitto and the `mqtt` crate are removed. Collectors keep the `Publisher`
  port. Its adapter hands each batch to the `store` part and waits for the
  answer.
- One `store` loop takes one batch at a time, saves it, offers its finite
  rows to the alerter and answers.
- "Saved" means that new rows are written to the log and `sync_data` succeeded
  on each date's segment. Rows already in the log or a day file count as saved;
  the first value wins (ADR-0015). Rows that are not a finite number, or are
  outside years 1 to 9999, are dropped with a warning, and the answer is still
  a success.
- A value that is not a number is dropped alone and the rest of its batch is
  saved. JSON has no NaN or infinity: it would become `null` in the log and stop
  the store from opening.
- A Garmin day is marked done only after that success. A day whose save did not
  succeed is fetched again, also after a crash.
- After a failed save nothing more is appended: the program ends with a non-zero
  status and the log names the store. Otherwise a later batch could follow a
  torn line and make the log unreadable.
- The alerter receives batches from a queue of 64. When it is full or closed,
  the batch is dropped for alerts with a warning, and saving goes on. Batches
  queued before the alerter has loaded its state wait for it.
- A closed queue ends no part. It closes because another part already failed,
  and the log must name that part.
- The append is synchronous, on the thread the parts share, so cancellation
  cannot split it. The hourly flush already blocks that thread.
- An `[mqtt]` section in `config.toml` is accepted, ignored and logged with one
  warning.

## Consequences
- The Pi runs two containers.
- The alerter can lose a batch in a crash. What it has observed is in memory
  only until its next state save (about 60 s, longer when ntfy is slow). Room
  readings return within a minute. The Garmin login status is sent again only
  by a pull that completes or whose session fails.
- A day whose fetch failed is still passed over by the Garmin cursor, as before
  (#49). This decision covers failed saves only.
- Readings held in the `ble-collector` when the program crashes are lost.
- No other device can send or read readings over MQTT.
- An update from a Mosquitto install must first let the store save what the
  broker holds. The README gives the steps.

## Rejected
- Collectors appending to the store directly: an append could follow a torn
  line, and a panic would be reported under the collector's name.
- MQTT as an option: two delivery paths to keep and test.
- Another broker: still a container.
- `spawn_blocking` for the append: it needs panic forwarding and leaves the
  flush stall.
- A supervisor that restarts a failed part.
