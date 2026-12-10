# Uptimer

A small, self-hosted uptime monitor written in Rust. It probes your services on a schedule, records every check, opens an **incident** when something goes down, alerts you on **Discord, Slack or email**, and shows everything on a read-only status dashboard. It ships as one binary (or one Docker image) with an embedded SQLite database, so there is nothing else to run.

<p align="center">
  <img src="docs/screenshots/up-desktop-light.png" alt="Dashboard with every service up (light theme)" width="49%">
  <img src="docs/screenshots/down-desktop-dark.png" alt="Dashboard with one service down and an open incident (dark theme)" width="49%">
</p>

*Screenshots use demo data. The dashboard follows your OS light or dark setting.*

## Contents

- [Features](#features)
- [Quick start](#quick-start)
- [Configuration](#configuration)
  - [monitors.json](#monitorsjson)
  - [Monitor kinds](#monitor-kinds)
  - [channels.json](#channelsjson)
  - [Validate before you deploy](#validate-before-you-deploy)
  - [How config changes are applied](#how-config-changes-are-applied)
- [Environment variables](#environment-variables)
- [The dashboard](#the-dashboard)
- [How alerting works](#how-alerting-works)
- [Badges for other sites](#badges-for-other-sites)
- [HTTP endpoints](#http-endpoints)
- [Deploying](#deploying)
- [Data, backups and retention](#data-backups-and-retention)
- [Security notes](#security-notes)
- [Development](#development)
- [Licence](#licence)

## Features

- **Four check types:** HTTP(S) (status code and optional keyword), TCP connect, ICMP ping and gRPC health.
- **Incidents, not noise:** a monitor goes DOWN only after several consecutive failures, one incident is opened per outage, and a recovery closes it. Alerts are sent once per event.
- **Alerts:** Discord and Slack webhooks and email (SMTP), routed per monitor.
- **Config as files:** two JSON files, validated on startup. The process refuses to start on an invalid config and lists every problem at once.
- **Read-only dashboard:** 60-minute history bars, 24h, 7d and 30d uptime, latency, and an incident log. Works on phones.
- **Public badges:** opt-in SVG badges you can embed on other sites.
- **Small and boring:** SQLite in WAL mode, graceful shutdown, no external services.

## Quick start

### With Docker

```sh
git clone https://github.com/spid37/uptimer.git && cd uptimer
cp config/monitors.example.json config/monitors.json
# edit config/monitors.json, then optionally:
cp config/channels.example.json config/channels.json   # add real webhooks; this file is git-ignored
docker build -t uptimer .
docker run -d --name uptimer --restart unless-stopped \
  -p 8080:8080 \
  -v "$PWD/config:/config:ro" \
  -v uptimer-data:/data \
  uptimer
```

Open <http://localhost:8080>. Config is mounted read-only at `/config` and the database lives in the `uptimer-data` volume. If you bind-mount a host directory at `/data` instead of using a named volume, make it writable by UID 65532 (`sudo chown 65532:65532 <dir>`). Docker grants `NET_RAW` by default, which ICMP checks need. The image is distroless (no shell or package manager), runs as a non-root user (UID 65532) and has a built-in health check (`uptimer healthcheck`), so `docker ps` shows whether it is healthy.

### From source

You need a recent stable Rust toolchain (`rust-toolchain.toml` selects `stable`).

```sh
cp config/monitors.example.json config/monitors.json
cargo run --release
```

The server listens on `0.0.0.0:8080` and writes its database to `data/uptimer.db`. Both are configurable, see [Environment variables](#environment-variables).

## Configuration

Config lives in a directory (`UPTIMER_CONFIG_DIR`, default `./config`, `/config` in the Docker image) holding two files:

| File | Required | Contains |
| --- | --- | --- |
| `monitors.json` | yes | what to check |
| `channels.json` | no | where to send alerts, plus optional SMTP settings. **Contains secrets: never commit it.** It is git-ignored and excluded from the Docker build context. |

Unknown fields are rejected, so a typo such as `intervall_s` is reported instead of silently ignored.

### monitors.json

```json
{
  "monitors": [
    {
      "name": "Website",
      "kind": "http",
      "target": "https://example.com",
      "interval_s": 60,
      "timeout_s": 10,
      "retries": 2,
      "channels": ["discord-main"],
      "public": true,
      "slug": "website",
      "config": { "method": "GET", "expected_status": "200-399", "keyword": "Example Domain" }
    },
    { "name": "Postgres", "kind": "tcp", "target": "db.internal:5432" },
    { "name": "NAS", "kind": "icmp", "target": "192.168.1.10", "channels": ["discord-main", "email-me"] },
    { "name": "API (gRPC)", "kind": "grpc", "target": "api.internal:50051", "config": { "service": "", "tls": false } }
  ]
}
```

| Field | Default | Meaning |
| --- | --- | --- |
| `name` | required | Unique display name. Also the identity used to match monitors across restarts. |
| `kind` | required | `http`, `tcp`, `icmp` or `grpc`. |
| `target` | required | What to probe; the format depends on the kind, see below. |
| `interval_s` | `60` | Seconds between checks. Minimum 5. |
| `timeout_s` | `10` | Per-check timeout. Between 1 and `interval_s`. |
| `retries` | `2` | Consecutive failures before the monitor is DOWN and an alert is sent. Minimum 1. |
| `enabled` | `true` | `false` pauses the monitor and closes any open incident. History is kept. |
| `channels` | all enabled channels | Names of the channels to alert for this monitor. Omit to alert every enabled channel; an empty list alerts none. |
| `public` | `false` | Allow this monitor to appear in [badges](#badges-for-other-sites). |
| `slug` | derived from `name` | URL id for badges: lowercase letters, digits and dashes, up to 40 characters, unique. |
| `notify_version_change` | `false` | Send a `[DEPLOY]` alert to the monitor's channels when its [tracked version](#tracking-a-services-version) changes. |
| `public_errors` | `false` | Show the full error text on the public dashboard and API. By default visitors see a short category (`Timed out`, `Connection failed`, `DNS lookup failed`, `TLS error`, `HTTP 503`, ...). Alerts and logs always carry the full text. |
| `config` | `{}` | Kind-specific options, below. |

### Monitor kinds

| Kind | `target` | `config` options |
| --- | --- | --- |
| `http` | A full `http://` or `https://` URL. | `method` (default `GET`), `expected_status` (default `"200-399"`; accepts `"200"`, `"200-299"` or `"200-299,401"`), `keyword` (the response body must contain it; only the first 1 MiB is read), `version_url` and `version_field` (see [tracking a service's version](#tracking-a-services-version)). |
| `tcp` | `host:port`. UP means the TCP connection opened. | none |
| `icmp` | A hostname or IP address. | none. Needs `CAP_NET_RAW` (Docker grants it by default). |
| `grpc` | `host:port` or an `http(s)://` URL. Uses the standard gRPC health-checking protocol. | `service` (health service name, default empty string), `tls` (default `false`). |

### Tracking a service's version

An `http` monitor can also record which version of the service is running, so the dashboard shows when it was deployed.

```json
{
  "name": "API",
  "kind": "http",
  "target": "https://api.example.com/health",
  "notify_version_change": true,
  "config": { "version_url": "https://api.example.com/version", "version_field": "build.version" }
}
```

- `version_url`: a URL that returns the version. Omit it to read the version from the monitor's own `target` response.
- `version_field`: a dotted path into a JSON response, such as `version` or `build.version`; strings and numbers are accepted. Omit it and the first line of the response body is used as plain text.
- Tracking is on when either is set. A version must be at most 64 characters of letters, digits and `. _ - + ~ : / @ # ( ) [ ]` or spaces; anything else (HTML, markup, mentions) is ignored, and so is an HTML response. The version endpoint is never redirected, and it only gets whatever time is left in the check's `timeout_s`.
- A changed version is recorded once it has been seen on two consecutive checks.
- A version endpoint that is slow, returns an error or has no version never fails the monitor; the last known version stays on show. Turn on debug logging to see why a version is being ignored.
- Removing `version_url`/`version_field` from the config removes the version from the dashboard.
- The dashboard shows the current version on the card and lists recent changes under **Version changes**. The first version seen is recorded without an alert. With `"notify_version_change": true`, later changes are sent to the monitor's channels.
- The dashboard is public, so a version is visible to anyone who can open it. The API never exposes `version_url` or any other `config`.

### channels.json

```json
{
  "smtp": { "url": "smtps://user:password@smtp.example.com:465", "from": "Uptimer <alerts@example.com>" },
  "channels": [
    { "name": "discord-main", "kind": "discord", "target": "https://discord.com/api/webhooks/ID/TOKEN" },
    { "name": "slack-ops", "kind": "slack", "target": "https://hooks.slack.com/services/T000/B000/XXXX", "enabled": false },
    { "name": "email-me", "kind": "email", "target": "you@example.com" }
  ]
}
```

- `discord` and `slack` need a full `https://` webhook URL as `target`.
- `email` needs a valid address as `target`, plus SMTP settings. Put them in the `smtp` block above, or set `UPTIMER_SMTP_URL` and `UPTIMER_SMTP_FROM` instead.
- `enabled` defaults to `true`. Set it to `false` to keep a channel in the file without using it.
- Webhook URLs and SMTP credentials are secrets. They are never logged, never returned by the API and never shown on the dashboard (the footer lists channel names and kinds only).

### Validate before you deploy

Check a config without starting the server. The exit code is 0 when valid and 1 otherwise, with every problem listed:

```sh
uptimer validate --dir config
# or, from source:
cargo run -- validate --dir config
```

On startup an invalid config makes the process exit with the same list, so a bad edit never leaves you half-configured. Typical errors it catches: unknown fields, bad URLs or `host:port` values, `timeout_s` larger than `interval_s`, duplicate names or slugs, alerts routed to a channel that doesn't exist, and email channels with no SMTP settings.

### How config changes are applied

Config is read **at startup**, so restart (or redeploy) after editing. Monitors are matched by `name`:

- a new name is **added**;
- an existing name is **updated in place**, keeping its history;
- a name that is no longer in the file is **archived**: its history is kept but it disappears from the dashboard. Add it back later and it is restored with its history.

Channels are replaced wholesale on each start.

## Environment variables

| Variable | Default | Meaning |
| --- | --- | --- |
| `UPTIMER_CONFIG_DIR` | `./config` (`/config` in Docker) | Directory containing the JSON files. `--dir PATH` on the command line overrides it. |
| `UPTIMER_BIND` | `0.0.0.0:8080` | Address and port to listen on. |
| `UPTIMER_DB` | `sqlite://data/uptimer.db` (`sqlite:///data/uptimer.db` in Docker) | SQLite database URL. The file is created if it doesn't exist. |
| `UPTIMER_RETENTION_DAYS` | `90` | Raw check results older than this are deleted. Incidents are kept. |
| `UPTIMER_SMTP_URL`, `UPTIMER_SMTP_FROM` | unset | SMTP settings for email channels, used when `channels.json` has no `smtp` block. |

## The dashboard

The dashboard at `/` is a single page that refreshes itself every 10 seconds. It is read-only: there is nothing to log into, and nothing on it can change your config.

<p align="center">
  <img src="docs/screenshots/down-mobile-dark.png" alt="Dashboard on a phone during an outage (dark theme)" width="32%">
  &nbsp;&nbsp;
  <img src="docs/screenshots/up-mobile-light.png" alt="Dashboard on a phone with everything up (light theme)" width="32%">
</p>

- **Hero banner:** "All N services are up", or which services are down and for how long, with the last error.
- **Service cards:** one bar per minute for the last hour (30 bars on small screens), green for up and coral for down, with 24h / 7d / 30d uptime, the latest latency and the check interval. Down services get a coral outline.
- **Incidents:** a log of recent incidents with start time, duration and reason. An open incident is highlighted with an `Open` tag.
- **Version changes:** for monitors that [track a version](#tracking-a-services-version), the current version shows on the card and recent changes are listed.
- **Footer:** which config files and alert channels are active.

A monitor shows as `pending` until it has its first result and `paused` when `enabled` is `false`.

## How alerting works

1. Every check result is stored.
2. After `retries` failures in a row the monitor is DOWN: an **incident is opened** and a DOWN alert is sent once to the monitor's channels.
3. Further failures during the same outage do not alert again.
4. The first successful check **closes the incident** and sends one RECOVERED alert with the downtime.
5. A blip shorter than `retries` consecutive failures never alerts and never opens an incident.
6. If a monitor has `notify_version_change` set, a changed version sends one DEPLOY alert (`1.4.1 → 1.4.2`). A new version must be seen on two checks in a row first, so a rolling deploy doesn't flip-flop. Version alerts never open an incident.

Alert delivery has a 30 second timeout per channel, and one failing channel never blocks the others. Discord messages are sent with mentions disabled, so error text can't ping `@everyone`. If Uptimer restarts during an outage it picks the open incident back up and does not alert again.

## Badges for other sites

Monitors are private by default. Set `"public": true` in `monitors.json` to let a monitor appear in badges; the badge id (`slug`) defaults to the name in lowercase with dashes (`"My API"` becomes `my-api`) and can be set with `"slug": "my-api"`.

```html
<img src="https://uptimer.example.com/badge/my-api/status.svg" alt="status">
<img src="https://uptimer.example.com/badge/my-api/uptime.svg?window=7d" alt="uptime">
```

```markdown
[![uptime](https://uptimer.example.com/badge/my-api/uptime.svg)](https://uptimer.example.com)
```

Replace `uptimer.example.com` with your own host.

- `status.svg`: the monitor name and `up` / `down` / `pending` / `paused`.
- `uptime.svg`: uptime over `?window=24h`, `7d` or `30d` (default `30d`), green at 99.5% or more, amber at 95% or more, red below.
- Badges show only the name, the status and a percentage, never the target, errors or incident details. A private monitor and an unknown slug return the same grey "not found" badge, so a badge can't be used to discover which monitors exist.
- Responses are cached for about 60 seconds, so a badge can lag the dashboard by a minute.
- If you put Uptimer behind Cloudflare, check that its **Browser Cache TTL** is set to "Respect Existing Headers"; otherwise browsers may cache badges for hours.

## HTTP endpoints

All endpoints are `GET` and unauthenticated.

| Path | Returns |
| --- | --- |
| `/` | The dashboard. |
| `/healthz` | `ok`. Use it for container or load-balancer health checks. |
| `/api/summary` | Every monitor with status, uptime, latency and its recent checks. |
| `/api/incidents` | Recent incidents. |
| `/api/version-changes` | Recorded version changes. |
| `/api/channels` | Channel names and kinds only. Never the target URLs. |
| `/badge/{slug}/status.svg`, `/badge/{slug}/uptime.svg` | Public badges, see above. |

Monitor targets in API responses have credentials, query strings and fragments removed.

## Deploying

Uptimer is a single container, so any Docker host works. The image is built from the `Dockerfile` in this repo.

1. **Build** the image from the Dockerfile (Dokploy, Coolify, plain `docker build`, anything).
2. **Mount config** read-only at `/config`: `monitors.json`, and `channels.json` if you want alerts. Keep `channels.json` out of git; on Dokploy a file mount is a good fit.
3. **Mount a volume** at `/data` so history survives redeploys.
4. **Expose port 8080** and put it behind TLS. For ICMP checks the container needs `NET_RAW` (Docker's default).
5. Health checks are built in: the image's `HEALTHCHECK` runs `uptimer healthcheck`, which requests `/healthz` on the loopback address. Orchestrators that honour it (Swarm, Compose, Kubernetes via probes) wait for the new container to be healthy before stopping the old one.

After changing a config file, redeploy or restart the container, because config is read at startup.

## Data, backups and retention

History lives in one SQLite file (`UPTIMER_DB`). Raw check results are pruned after `UPTIMER_RETENTION_DAYS`, and incidents are kept.

To back up while the service is running, use SQLite's online backup instead of copying the file, so the WAL is included consistently:

```sh
sqlite3 /data/uptimer.db ".backup '/backups/uptimer-$(date +%F).db'"
```

Only run a single instance against a database file.

## Security notes

- The dashboard and API are **public and read-only by design**. Anything on them is visible to anyone who can reach the URL, including monitor names, kinds, intervals, a short error category (`Timed out`, `HTTP 503`, ...) and versions. A monitor with `"public_errors": true` shows its full error text instead. Everything else in `monitors.json` (`config`, `channels`, `retries`, `slug` and so on) stays in the backend: the API only sends an explicit list of fields. HTTP targets are reduced to scheme and host, so paths, query strings and credentials are never shown; `host:port` targets for TCP, ICMP and gRPC are shown as written. If that isn't acceptable, put it behind Cloudflare Access, a VPN or a reverse-proxy login.
- Only monitors with `"public": true` appear in badges.
- Responses carry a strict Content-Security-Policy and other hardening headers. Remote error text is sanitised before it is stored or sent in an alert.
- `channels.json` is the only place secrets live. Keep it out of git and images.

See [SECURITY.md](SECURITY.md) to report a vulnerability. Dependencies are checked with `cargo audit` (weekly via GitHub Actions) and `cargo deny check`.

## Development

```sh
cargo test                 # unit and CLI integration tests
cargo clippy --all-targets
cargo deny check           # licences, advisories, sources (needs cargo-deny)
cargo audit                # needs cargo-audit
```

The dashboard is a single file, `web/index.html`, embedded into the binary at build time. Assets (mascots, wordmark, self-hosted fonts) are in `web/assets/`, and the design source is in `brand/` and `docs/mockups/`.

## Licence

The source code is released under the [MIT licence](LICENSE). The Uptimer name and brand assets (the mascot, wordmark and icons in `brand/`, `web/assets/` (images only) and `docs/mockups/`) are **not** covered by it and remain all rights reserved; see [brand/LICENSE.md](brand/LICENSE.md). The self-hosted fonts (Inter, JetBrains Mono, Nunito) are third-party and used under the SIL Open Font License; see [web/assets/fonts/LICENSE.md](web/assets/fonts/LICENSE.md). If you fork the project, please swap in your own branding. The screenshots in `docs/screenshots/` contain the brand assets and are covered by the same notice.
