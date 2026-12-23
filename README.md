# home-monitor

Reads Bluetooth temperature and humidity sensors and shows the climate of each
room on a dashboard and charts past temperature and humidity per room, and sends a phone notification when a sensor stops
reporting or a room gets too hot or too cold. It also shows the outdoor weather and today's forecast from
Open-Meteo ([ADR-0018](docs/adr/0018-weather-collection.md)). It can also pull
daily sleep, resting heart rate, steps and Body Battery from Garmin Connect
([ADR-0022](docs/adr/0022-health-collection.md)). It runs as three containers:
Mosquitto, ntfy and `home-monitor`. `home-monitor` is one program made of parts:
`ble-collector`, `store`, `dashboard`, `alerter`, `weather-collector` and
`health-collector` ([ADR-0028](docs/adr/0028-one-program.md)). The host needs
BlueZ and D-Bus, because `ble-collector` talks to the Bluetooth adapter through
them.

## Images

CI publishes one image, `ghcr.io/jdrouet/home-monitor`, for `linux/amd64` and
`linux/arm64`. Tags are `latest` (head of main) and `sha-<7-char commit>`. See
[ADR-0016](docs/adr/0016-multi-arch-images.md).

The package must be public, or the host must run `docker login ghcr.io` with a
personal access token that has `read:packages`.

## Raspberry Pi setup (Alpine, 64-bit)

```sh
apk add docker docker-cli-compose bluez
rc-update add bluetooth default
rc-update add docker default
echo 'rc_after="bluetooth"' >> /etc/conf.d/docker
service bluetooth start
service docker start

git clone https://github.com/jdrouet/home-monitor.git
cd home-monitor
cp config.example.toml config.toml
cp .env.example .env
```

Edit `config.toml` to list your thermometers and set the `latitude` and
`longitude` of `[weather_collector]`. Keep `[store] data_dir = "/data"`.
Edit `.env` and set `NTFY_TOPIC` to a hard-to-guess name (letters, digits, `-`
or `_`, up to 64 characters): anyone who knows the topic can read your alerts.
Create the data folders, then start the services:

```sh
install -d -m 0700 data/garmin-tokens
docker compose up -d
```

All state lives in folders under `data/`, next to `compose.yaml`, bind-mounted
into the containers (Docker creates any missing folder at startup):

| Folder | Used by | Contents |
|---|---|---|
| `data/mosquitto` | the `mosquitto` container | broker persistence |
| `data/store` | `store` | readings: write-ahead log and Parquet day files |
| `data/alerter` | `alerter` | sent alerts and their history |
| `data/garmin-tokens` | `health-collector` | Garmin tokens and import cursors |
| `data/garmin-archive` | `health-collector` | Garmin's original files |

`data/garmin-tokens` holds secrets. `health-collector` sets it to 0700 and the
token file to 0600 whenever it reads or writes them; creating it with
`install -d -m 0700` keeps it private before the first run too. `data/` is in
`.gitignore`.

Containers use `restart: unless-stopped`, and Docker starts after BlueZ at boot,
so the services come back after a reboot. After a cold reboot, check
`docker compose ps` and that `docker compose logs --since 10m home-monitor` shows
`first packet from sensor` and no `Error:` line. `bluetooth` pulls in `dbus`, which `ble-collector` needs.

If one part fails, the whole program exits, the log names the part
(`Error: <part>: ...`), and Docker restarts the container. A missing Bluetooth
adapter or `NTFY_TOPIC` therefore keeps the dashboard down too. While the
program restarts more than once an hour, it sends no new offline alert.

## Alerts

`alerter` sends a notification through ntfy when a sensor has not reported for
an hour, a reminder every 12 hours while it stays offline, and a message when it
reports again. Install the ntfy app on your phone, set the server to
`http://<pi>:8081` and subscribe to your `NTFY_TOPIC`. ntfy is reachable on the
local network only; do not expose port 8081 to the internet. See
[ADR-0017](docs/adr/0017-offline-alerts.md).

It also warns when a room stays outside its temperature range for 15 minutes,
repeats the warning every 12 hours, and says when the room is back in range. Set
the range per room with `min_temperature` and `max_temperature` (°C) in its
`[[thermometers]]` entry in `config.toml`; a room without them is not checked.
`alerter` keeps the alerts it has sent in `/alerter/alerts.json`, which is
`data/alerter/alerts.json` on the host (`[alerter] state_file` changes the
path), so a restart does not repeat them. See
[ADR-0019](docs/adr/0019-temperature-alerts-and-alert-state.md).

The dashboard's Alerts page lists the active alerts and those resolved in the
last 30 days. `alerter` keeps that history in the same state file. The overview
lists the active alerts first and still shows the rooms when alerts are
unavailable. See
[ADR-0021](docs/adr/0021-alert-history-and-alerts-page.md).

## Backup

Stop the services and copy `data/` with its permissions and owners, then start
them again:

```sh
docker compose stop
cp -a data /path/to/backup/home-monitor-data
docker compose start
```

Restore by copying the folders back into `data/` while the services are
stopped. The backup contains the Garmin tokens: keep it private.

## Update

If your install still runs one container per part, or keeps its state in named
volumes, follow [Switching from six containers](#switching-from-six-containers)
instead.

```sh
git pull && docker compose pull && docker compose up -d --remove-orphans
```

If `config.example.toml` gained new sections or keys, update first, then copy
them into your `config.toml` and run
`docker compose up -d --force-recreate home-monitor`. Older images reject keys
they do not know.

### Moving an existing install from named volumes to `data/`

Installs from before the `data/` folders keep their state in Docker named
volumes. Move it once, as root, with the services stopped. The volume names
carry the compose project prefix, usually `home-monitor_`; check them with
`docker volume ls` and skip a volume you do not have. The target folders must not
exist yet, except `data/` itself.

```sh
git rev-parse HEAD   # note it for a rollback
git pull
docker compose pull
```

If `docker compose pull` fails, stop: the old containers still run. See
[Images](#images). Otherwise continue:

```sh
docker compose down --remove-orphans
V=/var/lib/docker/volumes/home-monitor
mkdir -p data
cp -a "${V}_mosquitto-data/_data" data/mosquitto
cp -a "${V}_store-data/_data" data/store
cp -a "${V}_alerter-data/_data" data/alerter
cp -a "${V}_garmin-tokens/_data" data/garmin-tokens
cp -a "${V}_garmin-archive/_data" data/garmin-archive
chmod 0700 data/garmin-tokens
docker compose up -d
```

Check that the dashboard shows the history, and that about a minute after the
start `docker compose logs home-monitor` shows no Garmin login error. Then
remove the old volumes with
`docker volume rm home-monitor_mosquitto-data home-monitor_store-data home-monitor_alerter-data home-monitor_garmin-tokens home-monitor_garmin-archive`.
If you came from six containers, also remove their images (step 7 of
[Switching from six containers](#switching-from-six-containers)).

### Adding the weather collector to an existing install

Without a `[weather_collector]` section the program skips the weather and says
so in the log. To add it:

1. [Update](#update).
2. Add `[weather_collector]` from `config.example.toml` to `config.toml`, with
   your latitude and longitude.
3. Run `docker compose up -d --force-recreate home-monitor`.

### Adding the health collector to an existing install

`health-collector` reads your Garmin Connect data through an unofficial API.
Garmin's terms forbid unauthorized third-party access and Garmin blocks
clients, so logins and pulls can stop working without notice. Without a
`[health_collector]` section the program skips it and says so in the log. To add
it:

1. [Update](#update).
2. Add `[health_collector]` from `config.example.toml` to `config.toml`.
3. Stop the program so nothing else touches the tokens, then log in once:

   ```sh
   docker compose stop home-monitor
   docker compose run --rm home-monitor health-collector login
   docker compose up -d --force-recreate home-monitor
   ```

   This stops every part until the last command: the dashboard is down and
   readings sent in that time are missed. Run the last command even if the login
   fails: it restarts the sensors, the dashboard and the alerts. The first Garmin pull starts 60 s
   after the program starts.

   The login asks for your Garmin email, password and, if enabled, the MFA
   code. Run it in a terminal, once. Never script it or repeat it after a
   failure: repeated logins can lock the account for 48 hours. If Garmin
   answers 403, 427 or 429, wait before trying again.
4. When Garmin refuses the session, or there is no token file, the
   program keeps running and `alerter` sends one ntfy notification, "Garmin login
   expired", with the three commands of step 3. The refresh token has expired
   or was revoked: repeat step 3. The alerter repeats the notification every
   12 hours while the login is broken and sends "Garmin login works again"
   after the next successful pull. Throttling and network or Garmin outages do
   not send it ([ADR-0024](docs/adr/0024-garmin-login-alert-and-gap-fill.md)).
5. After a completed pull the collector first fetches the days of the last 30
   that no daily pull fetched, so a broken login leaves no hole. It uses the
   same pace as the import below, and `garmin_gap.json` in `data/garmin-tokens`
   records what is left. Deleting that file re-fetches the last 30 days. A
   corrupt file is logged and the gap fill is skipped until you remove it.
6. After the gap fill the collector imports the past year once, over about
   7 hours at about 2 requests per minute
   ([ADR-0023](docs/adr/0023-health-backfill.md)). Progress is in
   `garmin_backfill.json` in `data/garmin-tokens`. Deleting that file restarts
   the import; days already stored are not duplicated. A corrupt file is
   logged and the import is skipped until you remove it. Each imported day
   logs one INFO line: stored, with the number of values, or empty when
   Garmin has no figures for it (for example before you owned the watch).
7. After the import the collector keeps Garmin's original data in
   `data/garmin-archive` (`/archive/garmin` in the container): every
   workout with its original file, and the documents of each completed day of
   the past year, with a random 3 to 6 s gap between requests. The history
   takes 2 to 3 days of windows, then about 72 requests a day
   ([ADR-0025](docs/adr/0025-garmin-raw-archive.md)). Progress is in
   `garmin_archive.json` (days) and `garmin_activities.json` (activities) in
   `data/garmin-tokens`. Deleting one re-runs that import; files already stored
   are skipped. A `.denied` file marks a document Garmin refused with a 403;
   delete it to fetch the document again. A corrupt cursor file is logged and
   that import is skipped until you remove it. Without the `/archive` mount the
   archive stops and logs; nothing is written to the container.

### Garmin import status

The dashboard's Imports page shows, for each Garmin job (daily pull, missed
days, one-year import, workout archive, daily archive), what its last attempt
did, how far it got and, when it failed, why and when it tries again. The
health collector keeps this in memory, so after a restart a job reads "Not run
yet" until the next pull reaches it. When a job gives up, `alerter` sends one
ntfy notification naming the job and the time of the next try; a daily pull
refused for its login is left to the login alert.
A job that fails because Garmin did not answer, or answered badly, retries after
5, 15 and 60 minutes before it gives up and notifies; throttling, login and disk
problems wait for the next daily pull. A health day skipped on such an error can
stay missing.
The notification can be lost if the program restarts, or the alerter cannot get
the status for more than a minute, around the give-up
([ADR-0027](docs/adr/0027-garmin-import-status.md)).

### Adding temperature ranges to an existing install

1. [Update](#update).
2. Add the range keys from `config.example.toml` to the `[[thermometers]]`
   entries in `config.toml`.
3. Run `docker compose up -d --force-recreate home-monitor`.

To roll back to an image without ranges, remove the range keys first.

## Switching from six containers

Earlier installs ran one container per part. `config.toml` needs no edit, and
the data folders under `data/` stay in place. If your install still keeps its
state in named volumes, follow
[Moving an existing install](#moving-an-existing-install-from-named-volumes-to-data)
instead.

1. Note the figures you want to compare, and the current commit for a rollback:

   ```sh
   docker stats --no-stream
   docker image ls
   git rev-parse HEAD
   ```

2. Run `git pull`.
3. Run `docker compose pull`. If it fails, stop here: the old containers still
   run. See [Images](#images).
4. Run `docker compose down --remove-orphans`.
5. Run `docker compose up -d`.
6. Run `docker compose ps`. It shows only `home-monitor`, `mosquitto` and
   `ntfy`.
7. Remove the six old images:

   ```sh
   docker image rm ghcr.io/jdrouet/home-monitor-ble-collector ghcr.io/jdrouet/home-monitor-store ghcr.io/jdrouet/home-monitor-dashboard ghcr.io/jdrouet/home-monitor-alerter ghcr.io/jdrouet/home-monitor-weather-collector ghcr.io/jdrouet/home-monitor-health-collector
   ```

8. Optional: `docker image prune` removes every untagged image on the host,
   including images of other projects.

The program no longer uses the address settings of the old parts and logs one
warning for each one it finds (`[store] http_listen is ignored`, for example).
`[dashboard] http_listen` still applies. Delete the ignored lines once you no
longer intend to roll back.

To roll back, run these commands with the commit noted in step 1. The old
version needs the old address settings in `config.toml`.

```sh
git checkout <commit>
docker compose down --remove-orphans
docker compose up -d
```

To return to the new version, run `git checkout main`, then follow the switch
steps again.

## Build locally

```sh
docker compose -f compose.yaml -f compose.build.yaml up -d --build
```

Outside Docker, the `home-monitor` binary reads the file named by
`HOME_MONITOR_CONFIG` (default `config.toml`). It needs D-Bus, an MQTT broker
and writable data folders.
