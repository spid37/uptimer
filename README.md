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
