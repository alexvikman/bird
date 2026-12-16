---
name: bird
description: Local PHP environment managed by the Bird CLI. Use when working in a PHP project for *.test sites and HTTPS/proxies, per-project PHP versions, PCOV coverage or Xdebug, profiling slow pages or commands, inspecting Bird/PHP-FPM logs, or sharing a local site over a tunnel.
---

# Bird

Bird serves local PHP projects at `https://<site>.test` (built-in DNS, HTTPS CA, HTTP/2 server, and per-version PHP-FPM pools). The binary lives at `~/.bird/bin/bird` if `bird` is not on `PATH`. Run `bird --help` or `bird <cmd> --help` for full flag lists; this reference covers agent-first commands and non-obvious behavior.

## Inspect state first

Run `bird state` to get the full live state as JSON in one call: daemon status, running PHP-FPM pools, all linked/parked sites (URL, path, effective PHP version, source), proxies, installed PHP versions, memory/upload limits, opcache/Xdebug mode, `share_domain`, and `share_mail`.

- `bird doctor --json` checks wiring (CA, DNS, PATH shims, daemon, certificates).
- Use Bird's `https://<site>.test` URL directly whenever the project is linked or parked instead of starting `php artisan serve` or `php -S`.
- HTTPS works on every site by default; `bird secure` only adds an HTTP → HTTPS redirect.

## PHP, Composer, coverage, and Xdebug

Bird resolves PHP versions in order: `bird isolate` → `.php-version` → global (`bird use`). Run `bird which-php` in the project directory to confirm which binary serves it and why.

- `~/.bird/bin` shims (`php`, `php8.4`, `composer`) pick the project's PHP version automatically. When `~/.bird/bin` is not first on `PATH` in a shell, run `bird php …` and `bird composer …` so the project's version is used.
- Code coverage: run `bird coverage vendor/bin/pest --coverage` (or `phpunit …`). This uses PCOV, which is much faster than Xdebug.
- CLI debugging: `bird debug <script> …` runs PHP with Xdebug loaded.
- Web Xdebug: `auto` by default (zero overhead until a request carries `XDEBUG_SESSION`, `?XDEBUG_SESSION=1`, `?XDEBUG_PROFILE=1`, or `?XDEBUG_TRACE=1`). Switch modes with `bird xdebug auto|on|off`.
- Config changes: use Bird CLI commands (`link`, `isolate`, `proxy`, `php:limits`, `opcache`, `xdebug`, `restart`) so config and TLS certificates stay in sync. Put custom PHP ini overrides in `~/.bird/php/<version>/conf.d/99-local.ini` (loaded after `00-bird.ini`).

## Profiling slow pages and commands

Use `bird profile` with `--json` for structured output (top project functions, inclusive/self time, up to three project call sites per function, and the cachegrind file path):

```bash
bird profile /orders --json                    # relative path on cwd's site
bird profile https://myapp.test/orders --json
bird profile /orders -H "Cookie: laravel_session=…" --json
```

Caveats:
- `bird profile` sends two `GET` requests (first warms opcache, second is measured) and does not follow redirects.
- For authenticated or POST/form flows, load the page in the browser with `?XDEBUG_PROFILE=1`, then inspect it with `bird profile --last --json`.
- For CLI commands, run `XDEBUG_PROFILE=1 bird debug artisan …`, then inspect with `bird profile --last --json`.
- Compare **percentage shares**, not absolute timings—Xdebug slows small functions disproportionately.
- Requires `bird xdebug` to be `auto` or `off` (`on` fails because it opens a debug session on every request).

## Logs and daemon troubleshooting

- `bird logs` prints the last 100 lines of `~/.bird/log/bird.log`; `bird logs 8.4` prints PHP 8.4's FPM log. Run without `-f` in non-interactive shells so the command exits.
- `bird status` shows daemon state, active PHP pools, and active shared tunnels.
- `bird restart [VERSION]` reloads config and PHP-FPM pools; `bird restart --daemon` restarts the daemon itself.

## Sharing a site over a tunnel

`bird share [NAME]` (defaults to the current directory's site) exposes a site or proxy via `cloudflared`:
- Without login: opens a temporary Cloudflare quick tunnel (`https://….trycloudflare.com`, no account required) and waits up to 90s for Cloudflare DNS to propagate (`--no-wait` returns immediately).
- With `bird share:login <domain>` (optional): shares immediately at `https://<site>.<domain>` through a named tunnel on the user's Cloudflare domain (`--quick` forces a temporary quick tunnel; `bird share:access me@example.com` / `off` manages Cloudflare Access email login on `*.<domain>`; `bird share:logout` removes both).

- **Access control:** anyone with the URL can reach the site (including debug error pages) unless Cloudflare Access (`bird share:access …` on a named domain) or `--mail me@example.com` (`bird share:mail …`, quick tunnels only) is set. Check `share_access_mail`, `share_mail`, and `share_domain` in `bird state` when needed, and state in your reply whether the tunnel is public or email-restricted.
- Run `bird unshare [NAME|--all]` when done unless the user asks to keep the tunnel open.
- Vite's dev server is unreachable over quick tunnels; stop it and run `npm run build` when assets are needed remotely.
- Clear domain-pinned env vars (`APP_URL`, `SESSION_DOMAIN`, `ASSET_URL`) if links or redirects bounce back to `*.test`.
