# rtwitchminer

Watches Twitch streams for you and collects channel points. A Rust port of
[Twitch-Channel-Points-Miner-v2](https://github.com/rdavydov/Twitch-Channel-Points-Miner-v2):
one small static binary (or a distroless image) in place of a Python runtime.

[![CI](https://github.com/arumes31/rtwitchminer/actions/workflows/ci.yml/badge.svg)](https://github.com/arumes31/rtwitchminer/actions/workflows/ci.yml)
[![Docker](https://github.com/arumes31/rtwitchminer/actions/workflows/docker.yml/badge.svg)](https://github.com/arumes31/rtwitchminer/actions/workflows/docker.yml)

## Features

- Watch time on up to two channels at once (Twitch's limit), picked by priority: `STREAK`, `DROPS`, `ORDER`, `SUBSCRIBED`, `POINTS_ASCENDING`, `POINTS_DESCENDING`
- Bonus chest claiming, watch streaks, raids, moments, community goals
- Predictions with the upstream strategies (`SMART`, `MOST_VOTED`, `HIGH_ODDS`, `PERCENTAGE`, `SMART_MONEY`, `NUMBER_1`–`NUMBER_8`), filters, stealth mode and delay modes
- Drop campaign progress and automatic claiming
- Chat presence, with mention notifications
- Notifications to Discord, Telegram or a generic webhook
- Web dashboard: searchable channel list, balance and gains per range, a "where points came from" breakdown, live log, light and dark theme; served from the binary (no CDN)
- Login through the Twitch TV device code flow; the token is saved in `cookies/<user>.json`

## Quick start with Docker

```sh
mkdir -p rtwitchminer/{cookies,logs,analytics} && cd rtwitchminer
curl -sSLo config.toml https://raw.githubusercontent.com/arumes31/rtwitchminer/main/config.example.toml
# edit config.toml: username, streamers, and set [analytics] enabled = true, host = "0.0.0.0"
# (0.0.0.0 is inside the container; -p 127.0.0.1:... below keeps the dashboard on this machine)
sudo chown -R 65532:65532 cookies logs analytics   # the image runs as an unprivileged user
docker run -it --name rtwitchminer \
  -v "$PWD/config.toml:/data/config.toml:ro" \
  -v "$PWD/cookies:/data/cookies" -v "$PWD/logs:/data/logs" -v "$PWD/analytics:/data/analytics" \
  -p 127.0.0.1:5000:5000 ghcr.io/arumes31/rtwitchminer:latest
```

On the first start the log shows a code: open <https://www.twitch.tv/activate>, enter it, and the token
is saved for later starts. Then run it detached (`-d --restart unless-stopped`).

`docker-compose.yml`:

```yaml
services:
  miner:
    image: ghcr.io/arumes31/rtwitchminer:latest
    restart: unless-stopped
    ports: ["127.0.0.1:5000:5000"]
    volumes:
      - ./config.toml:/data/config.toml:ro
      - ./cookies:/data/cookies
      - ./logs:/data/logs
      - ./analytics:/data/analytics
```

## Dashboard access

The dashboard has **no login and no TLS**. Whoever can reach its port can read your point history, the
channels you watch, prediction titles and the log, which contains chat messages other people wrote. Keep
it on loopback (the default `host = "127.0.0.1"`, or `-p 127.0.0.1:5000:5000` with Docker). To reach it
from elsewhere, use an SSH tunnel or put a reverse proxy with authentication and TLS in front; do not
publish the port directly.

Requests are rate limited (100 per 10 seconds, for all clients together), and responses carry a
Content-Security-Policy, `X-Frame-Options: DENY`, `nosniff` and `Referrer-Policy: no-referrer`.

## Data on disk

- `cookies/<user>.json` holds your Twitch OAuth token: anyone with that file can act as your account.
  It is written with mode `0600`. Keep it out of backups you do not control.
- `logs/` contains chat mentions written by other people; `analytics/<user>/` your point history.
  `keep_days` (default 7) limits the logs; deleting these folders deletes the data.
- On Linux and macOS the miner tries to set `cookies/`, `logs/` and `analytics/<user>/` to mode `0700`,
  so other local users cannot read them. Some mounts refuse that: the miner then prints
  `Cannot restrict a data folder ...` at startup and keeps running, and you have to restrict access
  with the mount's own permissions or ACLs. On Windows nothing is changed: the folders inherit the ACL of
  their parent, so run the miner from a folder only your account can read (such as your profile).

## Binary

Download a release for your platform, or build it with `cargo build --release`. Run it from the directory
that holds `config.toml`, `cookies/`, `logs/` and `analytics/`:

```sh
rtwitchminer             # reads ./config.toml
rtwitchminer my.toml     # or a path; RTM_CONFIG works too
```

## Configuration

Every option is listed with its default in [`config.example.toml`](config.example.toml). It maps one to
one onto the upstream `run.py` arguments; `[streamer_settings]` sets the defaults and `[streamer.<login>]`
overrides single channels.

## Moving from the Python miner

- **Analytics**: the JSON files in `analytics/<user>/` have the same format. Point the volume at the old
  folder and the history carries over.
- **Login**: the Python miner keeps its token in a pickle. Either log in again, or convert it once:

  ```sh
  python3 -c "import pickle,json,sys; c={x['name']:x['value'] for x in pickle.load(open(sys.argv[1],'rb'))}; print(json.dumps({'auth-token': c['auth-token']}))" cookies/<user>.pkl > cookies/<user>.json
  ```

- **Config**: write `config.toml` from the values in your `run.py`.

## Troubleshooting

- **Points stop and the log says `Error while trying to send minute watched`**: watch time is reported to
  `spade.twitch.tv` (the URL is read from Twitch's settings script). Ad and tracker blocklists in DNS
  filters such as Pi-hole, AdGuard or NextDNS often block that host. Allow it, or give the container its
  own resolver (`dns: [1.1.1.1]` in compose).
- **`ERR_BADAUTH`**: the saved token expired. Delete `cookies/<user>.json` and log in again.
- **Log level**: keep `file_level = "info"`. `debug` writes every GraphQL response (up to 2000 characters
  each), which is large and includes account data and stream playback tokens; the dashboard shows the
  log to everyone who can open it.

## How it works

No browser runs. The miner fetches two pages over plain HTTPS and reads values from them with regular
expressions: the Twitch home page for the current client build id, and a channel page for the settings
script that holds the spade URL. Everything else uses Twitch's GraphQL API, PubSub over WebSocket, and
chat over WebSocket, as the upstream project does.

## Differences from upstream

- Config is TOML instead of a Python script; the password option is gone (Twitch login is device-code only).
- The client version and the spade URL are cached for an hour instead of fetched before every request.
- A corrupt analytics file is moved aside (`*.corrupt-<time>`) instead of failing every write.
- The dashboard is redesigned: a searchable sidebar for many channels, range presets, stat cards and a points-by-reason breakdown. It needs no jQuery or Bulma, and its log view sends only the tail of the log.
- Drop campaigns are matched to streams by game id.
- Chat presence uses one IRC connection for all channels (joins paced at Twitch's limit), not one per channel.
- Discord messages are sent one at a time and retried after a rate limit; a PubSub `RECONNECT` reconnects within seconds.
- Prediction refunds are netted out of the REFUND history correctly (upstream undid 0 points).
- The dashboard's `/json` endpoint takes `from`/`to` in epoch milliseconds; upstream's `startDate`/`endDate` are gone.
- The generic webhook sends `POST` with a JSON body (`event_name`, `message`) by default; upstream's
  query-string format needs `method = "GET"`. A `POST` no longer carries the query string.
- Chat mention notifications are limited to 5 per minute (every mention is still logged).
- `username` must be a Twitch login (letters, digits, `_`).
- Not ported: Matrix, Pushover and Gotify notifications, and the browser cookie login fallback.

## License

GPL-3.0-or-later, like the project it is ported from. Credit to
[Tkd-Alex](https://github.com/Tkd-Alex/Twitch-Channel-Points-Miner-v2) and
[rdavydov](https://github.com/rdavydov/Twitch-Channel-Points-Miner-v2).
Vendored dashboard library: ApexCharts 3.42.0 (MIT), in `assets/vendor/`; it is not covered by Dependabot,
so update it by hand.
