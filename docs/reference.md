<p align="center">
  <img src="../assets/readme/hero.svg?v=1" width="100%" alt="rtwitchminer: watches Twitch streams for you and collects channel points. One Rust binary, no browser, no Python, dashboard built in.">
</p>

<p align="center">
  <a href="https://github.com/arumes31/rtwitchminer/actions/workflows/ci.yml"><img src="https://github.com/arumes31/rtwitchminer/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="https://github.com/arumes31/rtwitchminer/actions/workflows/docker.yml"><img src="https://github.com/arumes31/rtwitchminer/actions/workflows/docker.yml/badge.svg" alt="Docker image build status"></a>
  <a href="https://github.com/arumes31/rtwitchminer/actions/workflows/codeql.yml"><img src="https://github.com/arumes31/rtwitchminer/actions/workflows/codeql.yml/badge.svg" alt="CodeQL status"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-8b5cf6" alt="License: GPL-3.0-or-later"></a>
  <img src="https://img.shields.io/badge/rust-1.88%2B-8b5cf6" alt="Rust 1.88 or newer">
</p>

# rtwitchminer

**rtwitchminer** watches Twitch streams for you and collects channel points: watch time, bonus chests,
watch streaks, raids, predictions and drops. It is a Rust port of
[Twitch-Channel-Points-Miner-v2](https://github.com/rdavydov/Twitch-Channel-Points-Miner-v2) that ships as
one small static binary (or a distroless container image) in place of a Python runtime. No browser runs.

<p align="center">
  <img src="../assets/readme/dashboard.png?v=1" width="100%" alt="The built-in dashboard: a searchable channel list, balance and gains for the chosen range, a chart of the point balance with prediction and watch streak markers, a breakdown of where points came from, and the live log. The data shown is made up.">
</p>
<p align="center"><sub>The built-in dashboard, here with made-up demo data.</sub></p>

## Key Features

- **Watch time** on up to two channels at once (Twitch's limit), picked by priority: `STREAK`, `DROPS`,
  `ORDER`, `SUBSCRIBED`, `POINTS_ASCENDING`, `POINTS_DESCENDING`.
- **Claims**: bonus chests, watch streaks, raids, moments and community goals.
- **Predictions** with the upstream strategies (`SMART`, `MOST_VOTED`, `HIGH_ODDS`, `PERCENTAGE`,
  `SMART_MONEY`, `NUMBER_1`–`NUMBER_8`), filters, stealth mode and delay modes.
- **Drops**: campaign progress and automatic claiming.
- **Chat presence**, with notifications when someone mentions you.
- **Notifications** to Discord, Telegram or a generic webhook.
- **Web dashboard**: searchable channel list, balance and gains per range, a "where points came from"
  breakdown, live log, light and dark theme. It is served from the binary; nothing loads from a CDN.
- **Login** through the Twitch TV device code flow. The miner never sees your password.

## Getting Started

### Prerequisites

- A Twitch account.
- Docker, **or** a release binary for Linux (x86-64, ARM64), Windows (x86-64) or macOS (Apple silicon).

### Docker

```sh
mkdir -p rtwitchminer/{cookies,logs,analytics} && cd rtwitchminer
curl -sSLo config.toml https://raw.githubusercontent.com/arumes31/rtwitchminer/main/config.example.toml
# edit config.toml: username, streamers, and set [analytics] enabled = true, host = "0.0.0.0"
# (0.0.0.0 is inside the container; -p 127.0.0.1:... below keeps the dashboard on this machine)
chmod 600 config.toml                              # it can hold webhook and bot secrets
sudo chown -R 65532:65532 config.toml cookies logs analytics   # the image runs as an unprivileged user
docker run -it --name rtwitchminer \
  -v "$PWD/config.toml:/data/config.toml:ro" \
  -v "$PWD/cookies:/data/cookies" -v "$PWD/logs:/data/logs" -v "$PWD/analytics:/data/analytics" \
  -p 127.0.0.1:5000:5000 ghcr.io/arumes31/rtwitchminer:latest
```

On the first start the log shows a code: open <https://www.twitch.tv/activate>, enter it, and the token
is saved for later starts. Then run it detached (`-d --restart unless-stopped`) and open
<http://127.0.0.1:5000>.

`docker-compose.yml`:

```yaml
services:
  miner:
    image: ghcr.io/arumes31/rtwitchminer:latest
    restart: unless-stopped
    ports: ["127.0.0.1:5000:5000"]
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    volumes:
      - ./config.toml:/data/config.toml:ro
      - ./cookies:/data/cookies
      - ./logs:/data/logs
      - ./analytics:/data/analytics
```

### Binary

Download a [release](https://github.com/arumes31/rtwitchminer/releases) for your platform, or build it
with `cargo build --release`. Run it from the directory that holds `config.toml`, `cookies/`, `logs/` and
`analytics/`:

```sh
rtwitchminer             # reads ./config.toml
rtwitchminer my.toml     # or a path; RTM_CONFIG works too
```

### Configuration

Every option is listed with its default in [`config.example.toml`](../config.example.toml). It maps one to
one onto the upstream `run.py` arguments; `[streamer_settings]` sets the defaults and `[streamer.<login>]`
overrides single channels. The miner refuses to start on values it cannot work with (a `username` that is
not a Twitch login, a bet `percentage` outside 0–100, a negative or non-numeric `delay`).

## Security

### Dashboard access

The dashboard has **no login and no TLS**. Whoever can reach its port can read your point history, the
channels you watch, prediction titles and the log, which contains chat messages other people wrote. Keep
it on loopback (the default `host = "127.0.0.1"`, or `-p 127.0.0.1:5000:5000` with Docker). To reach it
from elsewhere, use an SSH tunnel or put a reverse proxy with authentication and TLS in front; do not
publish the port directly. The miner logs a warning at startup when the dashboard listens on anything
but loopback.

What the dashboard does on its own:

- **Host check**: it answers only when opened by IP address, as `localhost`, or under a name listed in
  `allowed_hosts` under `[analytics]`. This stops DNS rebinding, where a web page points its own domain
  at `127.0.0.1` to read the dashboard through your browser. If you open it by name (a reverse proxy's
  domain, `nas.local`), add that name to `allowed_hosts`; otherwise you get `403`.
- **Rate limit**: 100 requests per 10 seconds, for all clients together.
- **Headers**: a Content-Security-Policy without inline script, `X-Frame-Options: DENY`, `nosniff` and
  `Referrer-Policy: no-referrer`. There is no HSTS because the dashboard speaks plain HTTP; set it on
  your reverse proxy.
- It is read-only (`GET` only) and sends no CORS headers, so other sites cannot read it across origins.

### Data on disk

- `cookies/<user>.json` holds your Twitch OAuth token: anyone with that file can act as your account.
  It is written with mode `0600`. Keep it out of backups you do not control. To log out, stop the
  miner and delete the file (a running miner keeps the token in memory). That does not cancel the
  token; to cancel it, disconnect the app under
  [Twitch settings → Connections](https://www.twitch.tv/settings/connections).
- `config.toml` holds your Discord webhook URL, Telegram bot token and webhook endpoint if you use
  them. Keep it readable by you only (`chmod 600`).
- `logs/` contains chat mentions written by other people; `analytics/<user>/` your point history.
  `keep_days` (default 7) limits the logs; deleting these folders deletes the data.
- On Linux and macOS the miner tries to set `cookies/`, `logs/` and `analytics/<user>/` to mode `0700`,
  so other local users cannot read them. Some mounts refuse that: the miner then prints
  `Cannot restrict a data folder ...` at startup and keeps running, and you have to restrict access
  with the mount's own permissions or ACLs. On Windows nothing is changed: the folders inherit the ACL of
  their parent, so run the miner from a folder only your account can read (such as your profile).
- Nothing is encrypted at rest. Use an encrypted disk if the machine is shared or portable.

### What leaves your machine

- Requests to Twitch, always over HTTPS or WSS with certificate checks.
- Notifications, only to the Discord, Telegram or webhook targets you configure. A chat mention
  notification contains the message another person wrote; at most 5 are sent per minute. The generic
  webhook is sent as you configure it: use an `https://` endpoint.
- Nothing else: no telemetry, no update checks.

To report a vulnerability, use
[GitHub's private reporting](https://github.com/arumes31/rtwitchminer/security/advisories/new).

## Project Architecture

<p align="center">
  <img src="../assets/readme/architecture.svg?v=1" width="100%" alt="Architecture: the miner talks to four Twitch services (GraphQL API, PubSub over WebSocket, chat over WebSocket, watch events). On your machine it stores the token, point history and logs, serves the dashboard on loopback and sends notifications to Discord, Telegram or a webhook.">
</p>

One process, one async runtime (tokio), no database:

1. **Login** (`twitch.rs`): the TV device code flow yields an OAuth token, checked against the configured
   login before it is saved.
2. **Events** (`pubsub.rs`): Twitch PubSub over WebSocket reports points earned, bonus chests, stream
   up/down, raids, moments and predictions. State changes apply in the order received; slow follow-ups
   (GraphQL calls) run in the background.
3. **Watch loop** (`miner.rs`): it picks up to two online channels by priority and reports a minute
   watched for each, the way a player would: playback token, playlist, segment, then the watch event.
4. **Predictions** (`bet.rs`): when a prediction opens, a bet is scheduled for the configured moment,
   then re-checked against the current status and balance before it is placed.
5. **Chat** (`chat.rs`): one IRC connection over WebSocket for all channels, with joins paced at
   Twitch's limit.
6. **Output**: point history goes to `analytics/<user>/<streamer>.json` through one writer thread
   (`analytics.rs`), which also serves the dashboard with axum; `notify.rs` forwards events.

No browser runs. The miner fetches two pages over HTTPS and reads values from them with regular
expressions: the Twitch home page for the current client build id, and a channel page for the settings
script that holds the watch event URL.

## Technology Stack

| Area | Technology |
| --- | --- |
| Language | Rust, edition 2024, minimum version 1.88 |
| Async runtime | tokio 1 |
| HTTP client | reqwest 0.12 with rustls (no OpenSSL) |
| WebSocket | tokio-tungstenite 0.27 with rustls and webpki roots |
| Dashboard server | axum 0.8 |
| Dashboard frontend | plain JavaScript and CSS, ApexCharts 3.42.0 (vendored) |
| Config and data | TOML (`toml` 0.9), JSON (`serde`, `serde_json`) |
| Time and logging | `jiff` with a bundled time zone database, `tracing` with daily rotated files |
| Container | `rust:1.100-alpine` build stage, `gcr.io/distroless/static-debian12:nonroot` runtime |
| CI | GitHub Actions, cargo-deny, CodeQL, Dependabot |

## Project Structure

```text
src/
  main.rs        startup, logging, shutdown
  config.rs      config.toml types, defaults and validation
  twitch.rs      login, GraphQL client, watch events
  pubsub.rs      PubSub WebSocket client and event handling
  chat.rs        IRC chat presence and mentions
  miner.rs       shared state, watch loop, predictions, drops
  streamer.rs    per-channel state and settings
  bet.rs         prediction maths
  drops.rs       drop campaigns and progress
  analytics.rs   point history files and the dashboard server
  notify.rs      Discord, Telegram and webhook notifications
assets/          dashboard page, script, style; vendor/ holds ApexCharts
assets/readme/   images for this README
.github/         CI, CodeQL, Docker, release workflows; Dependabot
config.example.toml   every option with its default
deny.toml             cargo-deny rules (advisories, licenses, sources)
Dockerfile            static musl build into a distroless image
```

## Development Workflow

1. Work on a branch; `main` only changes through pull requests.
2. Before pushing, run what CI runs:

   ```sh
   cargo fmt --all --check
   cargo clippy --all-targets --locked -- -D warnings
   cargo test --locked
   ```

   Without a local toolchain, the build image works too:

   ```sh
   docker run --rm -v "$PWD:/src" -w /src rust:1.100-alpine \
     sh -c "apk add --no-cache musl-dev && cargo test --locked"
   ```

3. Open a pull request. CI runs formatting, clippy, tests on Linux, Windows and macOS, a build with the
   minimum Rust version, `cargo doc`, cargo-deny (advisories, licenses, sources), CodeQL and a container
   build.
4. Pull requests are squash-merged once CI is green.

Releases: a `v*` tag builds binaries for the four targets and publishes a multi-arch image to
`ghcr.io/arumes31/rtwitchminer` with a build provenance attestation. Dependabot proposes updates for
crates, GitHub Actions and the Docker base images every week; actions are pinned by commit SHA and base
images by digest.

## Coding Standards

- `rustfmt` defaults and `clippy` with warnings as errors. No `unsafe`.
- Errors are `anyhow::Result` with context. A failed Twitch request is logged and retried by the caller's
  loop; it does not end the process.
- Comments say why, not what. A known shortcut is marked `shortcut: <limit>, <when to upgrade>`.
- Validate at the edges: config values in `config.rs`, request paths and headers in `analytics.rs`.
  Never log tokens or raw login responses; notification errors are logged without the URL.
- The dashboard builds DOM with `textContent`. Text that goes into an HTML string must pass `esc()`.
  Keep scripts in files: the Content-Security-Policy blocks inline script.
- Assets are served from the binary. Do not add CDN links.
- Prefer the standard library and the crates already in `Cargo.toml` over a new dependency.

## Testing

Tests are unit tests next to the code they cover (`#[cfg(test)] mod tests` in each file) and run with
`cargo test`. They cover the parts that can be wrong without Twitch noticing: prediction maths and
strategies, PubSub message parsing, refund accounting, watch priority, drop progress, config parsing
(the example config must parse), analytics file handling, and the security checks (path names, host
header, rate limiter, login validation, token file mode).

There are no tests against the live Twitch API; that part is checked by running the miner. New logic
with a branch, a parser or a security check gets a test.

## Contributing

Issues and pull requests are welcome.

- Keep a change small and say what it fixes. Add a test when it changes logic.
- Follow the [coding standards](#coding-standards) and run the checks from the
  [development workflow](#development-workflow).
- Good examples to follow: `settle` in [`src/pubsub.rs`](../src/pubsub.rs) for a small pure function with its
  test, `host_allowed` in [`src/analytics.rs`](../src/analytics.rs) for a check at a trust boundary, and
  `BetConfig::check` in [`src/config.rs`](../src/config.rs) for config validation.
- Update this README and `config.example.toml` when behaviour or an option changes.

## Moving from the Python miner

- **Analytics**: the JSON files in `analytics/<user>/` have the same format. Point the volume at the old
  folder and the history carries over.
- **Login**: the Python miner keeps its token in a pickle. Either log in again, or convert it once:

  ```sh
  python3 -c "import pickle,json,sys; c={x['name']:x['value'] for x in pickle.load(open(sys.argv[1],'rb'))}; print(json.dumps({'auth-token': c['auth-token']}))" cookies/<user>.pkl > cookies/<user>.json
  ```

- **Config**: write `config.toml` from the values in your `run.py`.

<details>
<summary>Differences from upstream</summary>

- Config is TOML instead of a Python script; the password option is gone (Twitch login is device-code only).
- The client version and the watch event URL are cached for an hour instead of fetched before every request.
- A corrupt analytics file is moved aside (`*.corrupt-<time>`) instead of failing every write.
- The dashboard is redesigned: a searchable sidebar for many channels, range presets, stat cards and a
  points-by-reason breakdown. It needs no jQuery or Bulma, and its log view sends only the tail of the log.
- Drop campaigns are matched to streams by game id.
- Chat presence uses one IRC connection for all channels (joins paced at Twitch's limit), not one per channel.
- Discord messages are sent one at a time and retried after a rate limit; a PubSub `RECONNECT` reconnects
  within seconds.
- Prediction refunds are netted out of the REFUND history correctly (upstream undid 0 points).
- The dashboard's `/json` endpoint takes `from`/`to` in epoch milliseconds; upstream's
  `startDate`/`endDate` are gone.
- The generic webhook sends `POST` with a JSON body (`event_name`, `message`) by default; upstream's
  query-string format needs `method = "GET"`. A `POST` no longer carries the query string.
- Chat mention notifications are limited to 5 per minute (every mention is still logged).
- `username` and every streamer name must be a Twitch login (letters, digits, `_`).
- The dashboard refuses host names it does not know (see [Dashboard access](#dashboard-access)).
- Not ported: Matrix, Pushover and Gotify notifications, and the browser cookie login fallback.

</details>

## Troubleshooting

- **Points stop and the log says `Error while trying to send minute watched`**: watch time is reported to
  `spade.twitch.tv` (the URL is read from Twitch's settings script). Ad and tracker blocklists in DNS
  filters such as Pi-hole, AdGuard or NextDNS often block that host. Allow it, or give the container its
  own resolver (`dns: [1.1.1.1]` in compose).
- **`ERR_BADAUTH`**: the saved token expired. Delete `cookies/<user>.json` and log in again.
- **The dashboard answers `403 This host name is not allowed`**: you opened it by a name. Use the IP
  address, or add the name to `allowed_hosts` under `[analytics]`.
- **Log level**: keep `file_level = "info"`. `debug` writes every GraphQL response (up to 2000 characters
  each) and every PubSub message, which is large and includes account data and stream playback tokens;
  the dashboard shows the log to everyone who can open it.

## License

GPL-3.0-or-later, like the project it is ported from; see [LICENSE](../LICENSE). Credit to
[Tkd-Alex](https://github.com/Tkd-Alex/Twitch-Channel-Points-Miner-v2) and
[rdavydov](https://github.com/rdavydov/Twitch-Channel-Points-Miner-v2).
Vendored dashboard library: ApexCharts 3.42.0 (MIT), in `assets/vendor/`; it is not covered by Dependabot,
so update it by hand.

This project is not affiliated with Twitch. Automated viewing may break Twitch's terms of service; you
use it at your own risk.
