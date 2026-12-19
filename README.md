<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg">
  <img alt="rtwitchminer: Track Twitch activity in a local dashboard" src=".github/assets/banner-light.svg" width="100%">
</picture>

**Track Twitch activity in a local dashboard.**

</div>

<p align="center">
  <a href="https://github.com/arumes31/rtwitchminer/actions/workflows/ci.yml"><img src="https://github.com/arumes31/rtwitchminer/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="https://github.com/arumes31/rtwitchminer/actions/workflows/docker.yml"><img src="https://github.com/arumes31/rtwitchminer/actions/workflows/docker.yml/badge.svg" alt="Docker image build status"></a>
  <a href="https://github.com/arumes31/rtwitchminer/actions/workflows/codeql.yml"><img src="https://github.com/arumes31/rtwitchminer/actions/workflows/codeql.yml/badge.svg" alt="CodeQL status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-8b5cf6" alt="License: GPL-3.0-or-later"></a>
  <img src="https://img.shields.io/badge/rust-1.88%2B-8b5cf6" alt="Rust 1.88 or newer">
</p>

# rtwitchminer

**rtwitchminer** watches Twitch streams for you and collects channel points: watch time, bonus chests,
watch streaks, raids, predictions and drops. It is a Rust port of
[Twitch-Channel-Points-Miner-v2](https://github.com/rdavydov/Twitch-Channel-Points-Miner-v2) that ships as
one small static binary (or a distroless container image) in place of a Python runtime. No browser runs.

<p align="center">
  <img src="./assets/readme/dashboard.png?v=1" width="100%" alt="The built-in dashboard: a searchable channel list, balance and gains for the chosen range, a chart of the point balance with prediction and watch streak markers, a breakdown of where points came from, and the live log. The data shown is made up.">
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

### Docker Compose (recommended)

The first start needs a Twitch activation code. Keep the dashboard on the loopback binding below; it does not have a login. Configure the local files first:

```sh
mkdir -p rtwitchminer/cookies rtwitchminer/logs rtwitchminer/analytics && cd rtwitchminer
curl -sSLo config.toml https://raw.githubusercontent.com/arumes31/rtwitchminer/main/config.example.toml
# edit config.toml: username, streamers, and set [analytics] enabled = true, host = "0.0.0.0"
# (0.0.0.0 is inside the container; -p 127.0.0.1:... below keeps the dashboard on this machine)
chmod 600 config.toml                              # it can hold webhook and bot secrets
sudo chown -R 65532:65532 config.toml cookies logs analytics   # the image runs as an unprivileged user
```

Save this as `docker-compose.yml` alongside `config.toml`:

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

```sh
docker compose up -d
docker compose logs -f miner
```

Enter the code printed in the log at <https://www.twitch.tv/activate>. After activation, open <http://127.0.0.1:5000> when analytics are enabled. The token is stored under `cookies/`; don't share it.

<details><summary>Standalone docker run</summary>

Use the same files and permission setup:

```sh
docker run -it --name rtwitchminer \
  -v "$PWD/config.toml:/data/config.toml:ro" \
  -v "$PWD/cookies:/data/cookies" -v "$PWD/logs:/data/logs" -v "$PWD/analytics:/data/analytics" \
  -p 127.0.0.1:5000:5000 ghcr.io/arumes31/rtwitchminer:latest

```

</details>

### Binary

Download a [release](https://github.com/arumes31/rtwitchminer/releases) for your platform, or build it
with `cargo build --release`. Run it from the directory that holds `config.toml`, `cookies/`, `logs/` and
`analytics/`:

```sh
rtwitchminer             # reads ./config.toml
rtwitchminer my.toml     # or a path; RTM_CONFIG works too
```

### Configuration

Every option is listed with its default in [`config.example.toml`](config.example.toml). It maps one to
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

## Documentation

- [Architecture, stack, development and tests](docs/reference.md#project-architecture)
- [Moving from the Python miner](docs/reference.md#moving-from-the-python-miner)
- [Troubleshooting](docs/reference.md#troubleshooting)

## Contributing

Issues and pull requests are welcome.

- Keep a change small and say what it fixes. Add a test when it changes logic.
- Follow the [coding standards](docs/reference.md#coding-standards) and run the checks from the
  [development workflow](docs/reference.md#development-workflow).
- Good examples to follow: `settle` in [`src/pubsub.rs`](src/pubsub.rs) for a small pure function with its
  test, `host_allowed` in [`src/analytics.rs`](src/analytics.rs) for a check at a trust boundary, and
  `BetConfig::check` in [`src/config.rs`](src/config.rs) for config validation.
- Update this README and `config.example.toml` when behaviour or an option changes.

## License

GPL-3.0-or-later, like the project it is ported from; see [LICENSE](LICENSE). Credit to
[Tkd-Alex](https://github.com/Tkd-Alex/Twitch-Channel-Points-Miner-v2) and
[rdavydov](https://github.com/rdavydov/Twitch-Channel-Points-Miner-v2).
Vendored dashboard library: ApexCharts 3.42.0 (MIT), in `assets/vendor/`; it is not covered by Dependabot,
so update it by hand.

This project is not affiliated with Twitch. Automated viewing may break Twitch's terms of service; you
use it at your own risk.
