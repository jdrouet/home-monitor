# ADR-0028: One program and one image

Status: accepted

## Context
Issue #52 asks for less memory and disk on the Pi, one image to pull and one
image to build. ADR-0005 has one binary per service and ADR-0016 one image per
service. Existing `config.toml` files must keep working unedited.

## Decision
- One binary, `home-monitor`, runs the former services as parts of one process,
  from one image and one Compose service. The service crates are libraries.
  `home-monitor health-collector login` replaces the old login command.
- Parts still talk through Mosquitto and, inside the process, loopback HTTP.
  #53 will replace those HTTP calls and amend this ADR.
- The parts run on one `LocalSet`, because the alerter's state is not `Send`.
- The store, alerter and health-collector listen on loopback ports chosen by
  the kernel. Only the dashboard's `http_listen` is configured.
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
- Every restart resets the alerter's offline timers, so restarts more than once
  an hour silence new offline alerts.
- Restart loops slower than 60 s pull from Garmin once per restart. An exit
  between Garmin's refresh answer and the token save can lose a rotated token.
- A store flush stalls the shared thread, including the dashboard and
  `/healthz`.
- D-Bus or bluetoothd lost without an adapter-removed signal does not end
  `ble-collector`, as before.
- The Garmin login stops every part.
- Updating from six containers needs `--remove-orphans`.

## Rejected
- One binary with subcommands, still run as six containers: it does not lighten
  the Pi.
- One process with MQTT replaced by in-memory channels: too large, and it would
  rewrite ADR-0005.
- A bare binary under OpenRC or systemd: Compose stays.
- README steps to edit the internal ports by hand: the file would probably need
  editing again for #53.
- A supervisor that keeps a failed part down while the others run.
