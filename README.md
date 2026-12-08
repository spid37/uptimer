# Uptimer

Self-hosted uptime monitor. Probes HTTP(S), TCP, ICMP and gRPC targets, logs downtime as incidents, and alerts via Discord, Slack or email. Configuration lives in JSON files and is validated at startup; the dashboard is read-only.

## Configuration
Set `UPTIMER_CONFIG_DIR` (default `./config`, `/config` in the Docker image):

- `monitors.json` (required): see `config/monitors.example.json`.
- `channels.json` (optional): see `config/channels.example.json`. **Contains secrets; never commit it** (it is git-ignored).

Defaults per monitor: `interval_s` 60, `timeout_s` 10 (capped at the interval), `retries` 2 (consecutive failures before DOWN), `enabled` true. `channels` lists the channel names to alert; omit it to alert all enabled channels.

Check a config without starting the server (exit code 1 and a full error list if invalid):

    uptimer validate --dir config

On startup an invalid config makes the process exit with every problem listed. Monitors are matched by `name`: new ones are added, changed ones updated (history kept), removed ones archived (history kept, hidden from the dashboard). Changes apply on restart.

## Environment
`UPTIMER_CONFIG_DIR`, `UPTIMER_BIND` (`0.0.0.0:8080`), `UPTIMER_DB` (`sqlite://data/uptimer.db`), `UPTIMER_RETENTION_DAYS` (90), and optional `UPTIMER_SMTP_URL` / `UPTIMER_SMTP_FROM` as a fallback when `channels.json` has no `smtp` block.

ICMP checks need `CAP_NET_RAW` (Docker grants it by default).
- Dashboard assets (mascots, wordmark, fonts) live in `web/assets/`, copied from `brand/`; the page follows the OS light/dark setting.

## Badges for other sites

Monitors are private by default. Set `"public": true` in `monitors.json` to let a monitor appear in badges; the badge id (`slug`) defaults to the name in lowercase with dashes (`"My API"` becomes `my-api`) and can be set with `"slug": "my-api"`.

```html
<img src="https://uptimer.s3r.dev/badge/my-api/status.svg" alt="status">
<img src="https://uptimer.s3r.dev/badge/my-api/uptime.svg?window=7d" alt="uptime">
```

```markdown
[![uptime](https://uptimer.s3r.dev/badge/my-api/uptime.svg)](https://uptimer.s3r.dev)
```

- `status.svg`: the monitor name and `up` / `down` / `pending` / `paused`.
- `uptime.svg`: uptime over `?window=24h`, `7d` or `30d` (default `30d`), green at 99.5% or more, amber at 95% or more, red below.
- Badges show only the name, the status and a percentage, never the target, errors or incident details. A private monitor and an unknown slug return the same grey "not found" badge.
- Responses are cached for about 60 seconds, so a badge can lag the dashboard by a minute.

## Licence

The source code is released under the [MIT licence](LICENSE). The Uptimer name and brand assets (the mascot, wordmark and icons in `brand/`, `web/assets/` and `docs/mockups/`) are **not** covered by it and remain all rights reserved; see [brand/LICENSE.md](brand/LICENSE.md). If you fork the project, please swap in your own branding.
