# home-monitor

Reads Bluetooth temperature and humidity sensors and shows the climate of each
room on a dashboard and charts past temperature and humidity per room, and sends a phone notification when a sensor stops
reporting or a room gets too hot or too cold. It also shows the outdoor weather and today's forecast from
Open-Meteo ([ADR-0018](docs/adr/0018-weather-collection.md)). It can also pull
daily sleep, resting heart rate, steps and Body Battery from Garmin Connect
([ADR-0022](docs/adr/0022-health-collection.md)). It runs as two containers:
ntfy and `home-monitor`. `home-monitor` is one program made of parts:
`ble-collector`, `store`, `dashboard`, `alerter`, `weather-collector` and
`health-collector` ([ADR-0028](docs/adr/0028-one-program.md)). Readings pass
between the parts inside the program
([ADR-0029](docs/adr/0029-in-process-delivery.md)). The host needs BlueZ and
D-Bus, because `ble-collector` talks to the Bluetooth adapter through them.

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
adapter or `NTFY_TOPIC` therefore keeps the dashboard down too. After a start,
the program waits 10 minutes before it sends a new offline alert, so that the
sensors can report first. If it restarts again within 10 minutes each time, it
sends none.

## Alerts

`alerter` sends a notification through ntfy when a sensor has not reported for
an hour, a reminder every 12 hours while it stays offline, and a message when it
reports again. A restart does not reset the hour, except for a sensor with no
stored reading yet. Install the ntfy app on your phone, set the server to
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

Before you run anything, find your case:

- One container per part, state in `data/`: follow
  [Switching from six containers](#switching-from-six-containers).
- State in Docker named volumes: follow
  [Moving an existing install](#moving-an-existing-install-from-named-volumes-to-data).
- Otherwise, if `docker compose ps` lists `mosquitto`: follow
  [Switching from Mosquitto](#switching-from-mosquitto).
- Otherwise, run:

```sh
git pull && docker compose pull && docker compose up -d --remove-orphans
```

If `config.example.toml` gained new sections or keys, update first, then copy
them into your `config.toml` and run
`docker compose up -d --force-recreate home-monitor`. Older images reject keys
they do not know.

### Moving an existing install from named volumes to `data/`

Installs from before the `data/` folders keep their state in Docker named
volumes and run one container per part. This procedure moves the state and
switches to the current version. Run it as root in the `home-monitor` folder.

Keep this page open on GitHub: the steps are not in your old checkout. If you
already ran `git pull`, first run `git checkout <previous commit>`;
`git reflog` shows that commit. If `mosquitto/mosquitto.conf` is then a
folder, remove it with `rmdir mosquitto/mosquitto.conf` and run the checkout
again.

The volume names start with the Compose project name, usually `home-monitor_`.
Check them with `docker volume ls`, and adjust the paths below if yours differ.

1. Note the current commit, for a rollback:

   ```sh
   git rev-parse HEAD
   ```

2. Fetch the new image and check that it matches `main`:

   ```sh
   docker pull ghcr.io/jdrouet/home-monitor:latest
   git fetch origin
   docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' ghcr.io/jdrouet/home-monitor:latest
   git rev-parse origin/main
   ```

   The last two commands must print the same commit. If they differ, or a
   command fails, stop: the old containers still run unchanged. Try again
   later. See [Images](#images).
3. Check that the collectors reach the broker. Name only the collectors that
   `docker compose config --services` lists:

   ```sh
   docker compose logs --since 10m ble-collector weather-collector health-collector | grep 'mqtt connection error'
   ```

   It must print nothing. If it prints lines, run
   `docker compose up -d --no-recreate mosquitto`, wait 10 minutes and check
   again. Readings that a collector has not sent yet are lost when it stops.
4. Stop the collectors, again only those you have, then everything else:

   ```sh
   docker compose stop ble-collector weather-collector health-collector
   sleep 10
   docker compose stop
   ```

5. Check that the broker holds no unsaved reading:

   ```sh
   grep -ac 'measurements/[a-z]' /var/lib/docker/volumes/home-monitor_mosquitto-data/_data/mosquitto.db
   ```

   It must print `0`. If it prints another number, run these commands, then
   this check again:

   ```sh
   docker compose start mosquitto ntfy store alerter
   sleep 15
   docker compose stop
   ```

   If it is still not `0` after three tries, or `grep` cannot find the file, do
   not continue: `docker compose start` brings the old version back.
6. Check that `data` holds nothing yet:

   ```sh
   ls data
   ```

   It must print nothing, or say that `data` does not exist. If it lists
   anything, rename the folder and keep it (it can hold Garmin tokens):

   ```sh
   mv data data.kept-$(date +%Y%m%d-%H%M%S)
   ```

7. Remove the old containers. The volumes stay.

   ```sh
   docker compose down --remove-orphans
   ```

8. Get the new files, copy the volumes and start. Before you run this block,
   delete the line of each volume you do not have (and the `chmod` line if you
   have no `garmin-tokens` volume). Run it as one command, so that nothing
   starts after a failure.

   ```sh
   V=/var/lib/docker/volumes/home-monitor
   git checkout main && git pull &&
     mkdir -p data &&
     cp -a "${V}_store-data/_data" data/store &&
     cp -a "${V}_alerter-data/_data" data/alerter &&
     cp -a "${V}_garmin-tokens/_data" data/garmin-tokens &&
     cp -a "${V}_garmin-archive/_data" data/garmin-archive &&
     chmod 0700 data/garmin-tokens &&
     docker compose up -d
   ```

   If it fails, fix the reported error, rename `data` as in step 6 if it
   exists, and run the block again, or follow
   [Rolling back](#rolling-back-to-named-volumes).
9. Check the result:

   ```sh
   docker compose ps
   docker compose logs home-monitor | grep -F '[mqtt] is ignored'
   docker compose logs home-monitor | grep -e 'mqtt connection error' -e 'Error:'
   ```

   `ps` must list only `home-monitor` and `ntfy`, both healthy after a minute.
   The second command must print one warning and the third nothing. The
   dashboard must show your history, then new readings within two minutes.
   About a minute after the start, the log must show no Garmin login error. If
   a check fails, follow the rollback below.

Only when you are satisfied, for example after a few days, remove the old
volumes. You cannot roll back after this.

```sh
docker volume rm home-monitor_mosquitto-data home-monitor_store-data home-monitor_alerter-data home-monitor_garmin-tokens home-monitor_garmin-archive
```

Then remove the old images with `docker image rm eclipse-mosquitto:2` and
step 9 of [Switching from six containers](#switching-from-six-containers), and
delete the settings that the log reports as ignored from
`config.toml`.

#### Rolling back to named volumes

The old version does not show readings taken since the switch: they stay in
`data/`. Do not run `docker compose pull` while rolled back.

1. Stop the new version:

   ```sh
   docker compose down --remove-orphans
   ```

2. Copy the newest Garmin token back, so that you need no new login. Skip this
   without a `garmin-tokens` volume, or if `data/garmin-tokens` does not exist:
   then the volume still has the newest token. Copy only this file:

   ```sh
   cp -p data/garmin-tokens/garmin_tokens.json /var/lib/docker/volumes/home-monitor_garmin-tokens/_data/
   ```

3. Return to the commit you noted:

   ```sh
   git checkout <commit>
   ```

4. Start the old version:

   ```sh
   docker compose up -d
   ```

5. Check that `docker compose ps` lists the old containers as running and that
   the dashboard shows the earlier history.

If Garmin still reports an expired login after the first pull, log in once.
Never repeat a login after a failure: repeated logins can lock the account for
48 hours. If Garmin answers 403, 427 or 429, wait before trying again.

```sh
docker compose stop health-collector
docker compose run --rm health-collector login
docker compose up -d --force-recreate health-collector
```

To return to the new version, stay on the old commit, rename `data` with
`mv data data.kept-$(date +%Y%m%d-%H%M%S)`, keep that folder, and follow the
steps above again. The readings of the two periods are not merged.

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

## Switching from Mosquitto

Use this for an install that runs `home-monitor`, `mosquitto` and `ntfy`. The
new version has no broker. `config.toml` needs no edit, and `data/` stays in
place.

Follow these steps instead of the one-line command in [Update](#update). That
command also removes Mosquitto and keeps your history, but it does not check
the broker first: a reading still queued there stays in `data/mosquitto`, where
the new version does not read it.

Keep this page open on GitHub: the steps are not in your old checkout. If you
already ran `git pull`, first run `git checkout <previous commit>`;
`git reflog` shows that commit. If `mosquitto/mosquitto.conf` is then a
folder, remove it with `rmdir mosquitto/mosquitto.conf` and run the checkout
again.

Run the steps as root in the `home-monitor` folder. Until step 4, do not run
`docker compose up` except as written here: it would start the new version too
early. To give up before step 4, run these two commands, which leave the old
version running:

```sh
docker tag home-monitor:with-mosquitto ghcr.io/jdrouet/home-monitor:latest
docker compose start
```

1. Note the commit, keep a tag on the running image, then fetch the new image
   and check that it matches `main`:

   ```sh
   git rev-parse HEAD
   docker tag "$(docker inspect --format '{{.Image}}' "$(docker compose ps -a -q home-monitor)")" home-monitor:with-mosquitto
   docker compose pull home-monitor
   git fetch origin
   docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' ghcr.io/jdrouet/home-monitor:latest
   git rev-parse origin/main
   ```

   Write down the first line printed. The last two commands must print the same
   commit. If they differ, or a command fails, give up with the two commands
   above and try again later. If `docker tag` itself failed, there is no tag
   to restore and nothing has changed.
2. Check that the program reaches the broker:

   ```sh
   docker compose ps
   docker compose logs --since 10m home-monitor | grep 'mqtt connection error'
   ```

   `home-monitor` and `mosquitto` must be running: if one is not, run
   `docker compose start`. The second command must print nothing: if it prints
   lines, run `docker compose up -d --no-recreate mosquitto`. In both cases,
   wait 10 minutes and check again. Readings not yet sent to the broker are lost when the program stops.
3. Stop the program and the broker, then check that the broker holds no unsaved
   reading:

   ```sh
   docker compose stop -t 1 home-monitor
   docker compose stop mosquitto
   grep -ac 'measurements/[a-z]' data/mosquitto/mosquitto.db
   ```

   `grep` must print `0`. If it prints another number, let the old version save
   the readings and run the three commands above again:

   ```sh
   docker compose start mosquitto
   sleep 15
   docker compose start home-monitor
   sleep 20
   ```

   Keep the 20 s wait: it ends before the first Garmin pull. If the count is
   still not `0` after three tries, or `grep` cannot find the file, give up.
4. Remove the old containers, then get the new files and start:

   ```sh
   docker compose down --remove-orphans
   git checkout main && git pull && docker compose up -d
   ```

   If the second line fails before the start, fix the reported error and run
   that line again, or follow [Rolling back](#rolling-back-to-mosquitto).
5. Check the result:

   ```sh
   docker compose ps
   docker compose logs home-monitor | grep -F '[mqtt] is ignored'
   docker compose logs home-monitor | grep -e 'mqtt connection error' -e 'Error:'
   ```

   `ps` must list only `home-monitor` and `ntfy`, both healthy after a minute.
   The second command must print one warning and the third nothing. The
   dashboard must show your history, then new readings within two minutes. If
   a check fails, follow [Rolling back](#rolling-back-to-mosquitto).

If a Garmin day is missing afterwards, fetch it again. Deleting
`garmin_gap.json` as below re-fetches the last 30 days; deleting
`garmin_backfill.json` instead re-fetches the past year. Stored days are not
duplicated.

```sh
docker compose stop home-monitor
rm data/garmin-tokens/garmin_gap.json
docker compose start home-monitor
```

### After you confirm the new version

Until you do this, keep `[mqtt]` in `config.toml`, `data/mosquitto` and the
`home-monitor:with-mosquitto` tag: a rollback needs them. When you are
satisfied, for example after a few days:

1. Remove the broker's data, which the new version does not read:

   ```sh
   rm -r data/mosquitto
   ```

2. Remove the old images:

   ```sh
   docker image rm eclipse-mosquitto:2 home-monitor:with-mosquitto
   ```

3. Delete the `[mqtt]` section from `config.toml`.

### Rolling back to Mosquitto

Readings saved by the new version stay in `data/`, and the old version shows
them. Do not run `docker compose pull` while rolled back, except in step 1 of
the switch when you return.

1. Stop the new version:

   ```sh
   docker compose down --remove-orphans
   ```

2. Return to the commit noted in step 1 of the switch:

   ```sh
   git checkout <commit>
   ```

3. Point the image name back at the old image and start:

   ```sh
   docker tag home-monitor:with-mosquitto ghcr.io/jdrouet/home-monitor:latest
   docker compose up -d
   ```

4. Check that `docker compose ps` lists `home-monitor`, `mosquitto` and `ntfy`
   and that the dashboard shows your history.

To return to the new version, stay on the old commit and follow steps 1 to 5
of [Switching from Mosquitto](#switching-from-mosquitto) again.

## Switching from six containers

Earlier installs ran one container per part. `config.toml` needs no edit, and
the data folders under `data/` stay in place. If your install still keeps its
state in named volumes, follow
[Moving an existing install](#moving-an-existing-install-from-named-volumes-to-data)
instead. Run the steps as root in the `home-monitor` folder.

Keep this page open on GitHub: the steps are not in your old checkout. If you
already ran `git pull`, first run `git checkout <previous commit>`;
`git reflog` shows that commit. If `mosquitto/mosquitto.conf` is then a
folder, remove it with `rmdir mosquitto/mosquitto.conf` and run the checkout
again.

1. Note the figures you want to compare, and the current commit for a rollback:

   ```sh
   docker stats --no-stream
   docker image ls
   git rev-parse HEAD
   ```

2. Fetch the new image and check that it matches `main`:

   ```sh
   docker pull ghcr.io/jdrouet/home-monitor:latest
   git fetch origin
   docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' ghcr.io/jdrouet/home-monitor:latest
   git rev-parse origin/main
   ```

   The last two commands must print the same commit. If they differ, or a
   command fails, stop: the old containers still run unchanged. Try again
   later. See [Images](#images).
3. Check that the collectors reach the broker. Name only the collectors that
   `docker compose config --services` lists:

   ```sh
   docker compose logs --since 10m ble-collector weather-collector health-collector | grep 'mqtt connection error'
   ```

   It must print nothing. If it prints lines, run
   `docker compose up -d --no-recreate mosquitto`, wait 10 minutes and check
   again. Readings that a collector has not sent yet are lost when it stops.
4. Stop the collectors, again only those you have, then everything else:

   ```sh
   docker compose stop ble-collector weather-collector health-collector
   sleep 10
   docker compose stop
   ```

5. Check that the broker holds no unsaved reading:

   ```sh
   grep -ac 'measurements/[a-z]' data/mosquitto/mosquitto.db
   ```

   It must print `0`. If it prints another number, run these commands, then
   this check again:

   ```sh
   docker compose start mosquitto ntfy store alerter
   sleep 15
   docker compose stop
   ```

   If it is still not `0` after three tries, or `grep` cannot find the file, do
   not continue: `docker compose start` brings the old version back.
6. Remove the old containers, then get the new files and start:

   ```sh
   docker compose down --remove-orphans
   git checkout main && git pull && docker compose up -d
   ```

   If the second line fails before the start, fix the reported error and run
   that line again, or follow [Rolling back](#rolling-back-to-six-containers).
7. Check the result:

   ```sh
   docker compose ps
   docker compose logs home-monitor | grep -F '[mqtt] is ignored'
   docker compose logs home-monitor | grep -e 'mqtt connection error' -e 'Error:'
   ```

   `ps` must list only `home-monitor` and `ntfy`, both healthy after a minute.
   The second command must print one warning and the third nothing. The
   dashboard must show your history, then new readings within two minutes. If
   a check fails, follow the rollback below.

Only when you are satisfied, for example after a few days, clean up. You
cannot roll back after this.

8. Remove the broker's data and image:

   ```sh
   rm -r data/mosquitto
   docker image rm eclipse-mosquitto:2
   ```

9. Remove the six old images:

   ```sh
   docker image rm ghcr.io/jdrouet/home-monitor-ble-collector ghcr.io/jdrouet/home-monitor-store ghcr.io/jdrouet/home-monitor-dashboard ghcr.io/jdrouet/home-monitor-alerter ghcr.io/jdrouet/home-monitor-weather-collector ghcr.io/jdrouet/home-monitor-health-collector
   ```

10. The program ignores `[mqtt]` and the address settings of the old parts, and
    logs one warning naming each. `[dashboard] http_listen` still applies.
    Delete the ignored lines from `config.toml`.
11. Optional: `docker image prune` removes every untagged image on the host,
    including images of other projects.

### Rolling back to six containers

The old version needs `[mqtt]` and the old address settings in `config.toml`.
Do not run `docker compose pull` while rolled back.

1. Stop the new version:

   ```sh
   docker compose down --remove-orphans
   ```

2. Return to the commit noted in step 1 of the switch:

   ```sh
   git checkout <commit>
   ```

3. Start the old version:

   ```sh
   docker compose up -d
   ```

4. Check that `docker compose ps` lists the old containers as running and that
   the dashboard shows your history.

To return to the new version, stay on the old commit and follow the switch
steps again.

## Build locally

```sh
docker compose -f compose.yaml -f compose.build.yaml up -d --build
```

Outside Docker, the `home-monitor` binary reads the file named by
`HOME_MONITOR_CONFIG` (default `config.toml`). It needs D-Bus and writable data
folders.
