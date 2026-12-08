# Security policy

## Reporting a vulnerability

Please **do not open a public issue** for security problems. Report them privately through GitHub: **Security tab → Report a vulnerability** on this repository.

Include what you found, how to reproduce it, and the version or commit. You should get a first reply within a few days. Please give me reasonable time to fix the problem before disclosing it.

## Scope and design notes

- The dashboard and API are **read-only and unauthenticated by design**. Anything shown there is visible to anyone who can reach the URL. Put it behind Cloudflare Access, a VPN or a reverse-proxy login if that is not what you want.
- Monitors are private by default. Only monitors with `"public": true` appear in badges, and badges show only the name, status and an uptime percentage.
- Config is read from JSON files at startup. `channels.json` holds webhook URLs and SMTP credentials in plain text, so keep it out of git, out of the image and readable only by the service.
- Reports of leaked secrets, SSRF-style abuse of the checkers, injection in alerts, or anything that exposes monitor targets or error text through a public endpoint are in scope.

## Dependencies

`cargo audit` and `cargo deny check` are run against the lockfile; see `deny.toml` and `.github/workflows/audit.yml`.
