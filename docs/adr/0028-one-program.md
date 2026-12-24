# ADR-0028: One program and one image

Status: accepted (internal HTTP replaced by in-process reads for #53;
Mosquitto removed by ADR-0029; offline alerts after a restart amended for #56)

## Context
Issue #52 asks for less memory and disk on the Pi, one image to pull and one
image to build. ADR-0005 has one binary per service and ADR-0016 one image per
service. Existing `config.toml` files must keep working unedited.

## Decision
- One binary, `home-monitor`, runs the former services as parts of one process,
  from one image and one Compose service. The service crates are libraries.
  `home-monitor health-collector login` replaces the old login command.
- Measurements still go through Mosquitto (amended by ADR-0029: they are now
  delivered in process). The dashboard reads the store, the
  alerts and the import status through ports in `use-cases`, and the alerter
  reads the import status the same way. `home-monitor` wires the adapters.
- Each of these reads runs in its own task with a 5 s limit. On a failure, a
  panic or no answer, the page shows its "unavailable" state and the alerter
  skips that poll. The alerts count as unavailable until the alerter has loaded
  its state.
- The alerter also reads the newest stored readings once, when it starts and
  before its first check (#56). This read has no 5 s limit and no failure
  path: it copies values the store already holds in memory. A store that
  cannot be opened has already ended the program, and the log names the store.
- The parts run on one `LocalSet`, because the alerter's state is not `Send`.
- Only the dashboard listens, on its `http_listen`.
- The old internal `http_listen` and URL settings are accepted, ignored and
  logged with one warning each.
- The alerter's folder is mounted at `/alerter`, because `store` owns `/data`.
  The default `state_file` is `/alerter/alerts.json`, and a configured path
  under `/data` moves to `/alerter`.
- A part without its config section (weather, Garmin) is skipped.
- Any part's failure ends the process with a non-zero status, and the log names
  the part. The process exits without waiting for blocked threads. Docker
  restarts it (`restart: unless-stopped`).
- `health-collector` waits 60 s before its first pull, so a fast restart loop
  never contacts Garmin.
- `/healthz` on the published port is the dashboard's only.
- Compose waits for `ntfy` to be started, not healthy (`service_started`): an
  unhealthy ntfy must not hold back the dashboard, and the alerter retries
  delivery.

## Consequences
- The parts share their fate. A missing Bluetooth adapter or `NTFY_TOPIC` also
  takes the dashboard down.
- A restart does not reset the hour after which a silent sensor is reported,
  but no new offline alert is sent in the first 10 minutes after a start
  (ADR-0017). A program that restarts again within 10 minutes each time sends
  none. A sensor with no usable stored reading and no saved alert counts from
  the start.
- Restart loops slower than 60 s pull from Garmin once per restart. An exit
  between Garmin's refresh answer and the token save can lose a rotated token.
- A store flush stalls the shared thread, including the dashboard and
  `/healthz`.
- D-Bus or bluetoothd lost without an adapter-removed signal does not end
  `ble-collector`, as before.
- A blocking read that has started runs to its end after the page gave up.
- The Garmin login stops every part.
- Updating from six containers needs `--remove-orphans`.

## Rejected
- One binary with subcommands, still run as six containers: it does not lighten
  the Pi.
- One process with MQTT replaced by in-memory channels: too large, and it would
  rewrite ADR-0005. Done later, on its own, in ADR-0029.
- A bare binary under OpenRC or systemd: Compose stays.
- README steps to edit the internal ports by hand: the file would need a second
  edit once the internal ports went away.
- Loopback HTTP for the reads: extra ports and encoding.
- A Unix socket for the reads: it still encodes data that stays in one process.
- A supervisor that keeps a failed part down while the others run.
