<p align="center">
  <img src="assets/icon.png" alt="Bird icon" width="128" height="128" />
</p>

<h1 align="center">Bird</h1>

<p align="center">
  Local PHP development without the bloat: <code>*.test</code> domains, automatic HTTPS, and multiple PHP versions side by side. One Rust binary with a CLI, plus an optional native SwiftUI menu bar app for <strong>macOS</strong> (CLI and daemon also run on <strong>Linux</strong>).
</p>

<p align="center">
  <a href="https://github.com/alexvikman/bird/actions/workflows/ci.yml">
    <img src="https://github.com/alexvikman/bird/actions/workflows/ci.yml/badge.svg" alt="CI" />
  </a>
</p>

## Installation

Download the latest release from [GitHub Releases](https://github.com/alexvikman/bird/releases/latest):

- **macOS (with menu bar app):** Download `Bird-<version>.pkg` and open it. The installer places `Bird.app` in `/Applications` and sets up `~/.bird` with the latest PHP and Composer, DNS for `*.test`, the background service, and the local certificate authority. Because the package is not notarized, allow it once under **System Settings → Privacy & Security → Open Anyway**.
- **Linux, or macOS CLI-only:** Download `bird-<version>-<target>.tar.gz`, verify it against `SHA256SUMS.txt` (or `gh attestation verify <file> -R alexvikman/bird`), unpack it, and run `./bird install` (asks for `sudo` once).
- **From source:** `cargo build --release && ./target/release/bird install`
- **Updates:** Run `bird self-update` (or **Check for Updates…** in `Bird.app`) to install signed releases. Switch between **Stable** and rolling **Nightly** builds with `bird self-update --set-channel nightly` or **Settings → Updates** in `Bird.app`.

### Quick Start

With `~/.bird/bin` first on your `PATH` (`bird add-to-path`):

```bash
cd ~/Code && bird park   # every folder in ~/Code is now https://<folder>.test
cd my-app && bird isolate 8.3
```

## Features

- **Zero External Daemons**: Built-in DNS server, HTTP/1.1 + HTTP/2 server (`hyper` + `rustls`), and local certificate authority in a single Rust binary—no nginx, no dnsmasq, no generated config sprawl.
- **Automatic Local HTTPS**: Every `*.test` site and subdomain gets an on-demand certificate from a TLD-constrained local CA, trusted by your OS, browsers, PHP, and `laravel-vite-plugin`.
- **Multiple PHP Versions Side by Side**: Signed static PHP builds with per-site isolation, CLI shims (`php`, `php8.4`, `composer`), instant-revalidating Opcache, on-demand Xdebug, and PCOV coverage.
- **Built-in Profiler**: `bird profile` runs Xdebug's profiler against any local URL or Artisan command and summarizes where time is spent, with `--json` output for scripts and coding agents.
- **Instant Site Sharing**: `bird share` exposes a single site over HTTPS via Cloudflare quick tunnels (`trycloudflare.com`) or your own Cloudflare domain (`bird share:login`), with optional email OTP access control.
- **Native macOS Menu Bar App**: Optional SwiftUI menu bar app (`Bird.app`) for managing sites, proxies, PHP versions, limits, Doctor checks, and one-click signed updates.

## How It Works

| Piece | Implementation |
|---|---|
| **DNS** | Built-in DNS server on `127.0.0.1:53535`. On macOS `/etc/resolver/test` points at it; on Linux a `systemd-resolved` drop-in routes `~test` to it. No `dnsmasq`. |
| **Web server** | Built-in HTTP/1.1 + HTTP/2 server (`hyper` + `rustls`). Static files are served directly; PHP requests go to PHP-FPM over FastCGI. No `nginx`, no config to regenerate. |
| **HTTPS** | A local CA (trusted once at install, name-constrained to the TLD with no IP addresses) issues certificates on first request for every site and subdomain (`bird tld` replaces it). On Linux it is installed in the system trust store and Chrome/Firefox NSS stores (needs `certutil`). |
| **Ports 80 / 443** | **macOS:** `launchd` binds ports 80/443 as root and hands the sockets to the unprivileged daemon. **Linux:** a `systemd` service runs as your user with `CAP_NET_BIND_SERVICE` and drops it right after binding. No privileged helper stays running. |
| **PHP** | Signed static builds ([php-builds/](php-builds/), built with [static-php-cli](https://static-php.dev)) installed in `~/.bird/php/<version>`. One FPM pool per version starts on first request, sheds idle memory after 30 minutes (`php_idle_minutes`) while keeping compiled code, and stops after 8 idle hours. |
| **CLI shims** | `~/.bird/bin/php`, `php8.4`, and `composer` automatically pick the same PHP version the current site is served with. |

### PHP, Opcache & Xdebug

- **Version resolution order:** `bird isolate` → `.php-version` in the project → global (`bird use`).
- **PHP CA trust:** `~/.bird/ca/ca-bundle.pem` combines system roots with Bird's CA (set via `conf.d/00-bird.ini`, rebuilt on daemon start) so sites can call each other over `https://<site>.test`. `conf.d` overrides `php.ini`, so put a custom corporate CA bundle in `conf.d/99-local.ini` (and append `~/.bird/ca/ca.pem` if sites call each other). If `php.ini` already sets a CA bundle, Bird leaves it alone.
- **Opcache:** Enabled by default with `opcache.revalidate_freq = 0` so edits appear on the next request (a Laravel page drops from ~65 ms to ~9 ms). Toggle globally with `bird opcache off`. Bird's defaults live in `~/.bird/php/<version>/conf.d/00-bird.ini` and can be overridden in a later file like `conf.d/99-local.ini`.
- **On-demand Xdebug:** Zero overhead until triggered. Each PHP version gets a second FPM pool with Xdebug loaded on demand; requests with an Xdebug trigger (`XDEBUG_SESSION` cookie or `?XDEBUG_SESSION=1`, `?XDEBUG_PROFILE=1`, `?XDEBUG_TRACE=1`) route there while everything else hits the normal pool. Your IDE listens on port `9003`, and profiles/traces are stored in `~/.bird/log/xdebug` (retained for 7 days, capped at 1 GB). Use `bird xdebug on` to debug every request or `off` to ignore triggers. Settings live in `~/.bird/php/<version>/xdebug.d/` and can be overridden in `conf.d/`.

### Profiling

`bird profile https://myapp.test/orders` (or `bird profile /orders` inside a project) runs Xdebug's profiler and reports where time was spent—both your project's own functions (inclusive) and hot functions across PHP and frameworks, pinpointing the project lines responsible. It works in any `bird xdebug` mode except `on`.

- Loads the page twice (`GET`, no redirects)—the first warms PHP, the second profiles.
- For authenticated pages, pass a cookie (`-H "Cookie: laravel_session=…"`) or browse with `?XDEBUG_PROFILE=1` (forms work too) and run `bird profile --last`.
- Profile CLI commands with `XDEBUG_PROFILE=1 bird debug artisan …` followed by `bird profile --last`.
- Xdebug adds overhead (small functions most of all)—compare percentage shares rather than raw timings.
- Pass `--json` for structured output (up to three project lines per function) suited for scripts and coding agents. The reported cachegrind file also opens in KCachegrind, QCachegrind, and PhpStorm.

### Sharing a Site

`bird share` (or `bird share myapp`, alias `bird tunnel`) puts a single site on the internet over HTTPS using `cloudflared` (`brew install cloudflared`)—useful for testing on a phone or reviewing work remotely.

- **Quick tunnels (no account):** Generates a random `https://….trycloudflare.com` URL. Anyone with the URL can reach the site (including error pages) unless restricted. Stop sharing with `bird unshare`; inspect active tunnels with `bird status`.
- **Email access control:** `bird share --mail me@example.com` restricts access to specific addresses or patterns (`'*@example.com'`) via Cloudflare one-time email codes (requires `cloudflared` 2026.9.2+ and a browser). Set a default with `bird share:mail me@example.com`, clear it with `bird share:mail off`, or bypass it once with `bird share --public`.
- **Isolation & headers:** Only the shared site is reachable, Xdebug is disabled for tunnel traffic, and the app receives the public hostname and visitor IP so links and redirects work properly. Proxies (including WebSockets) can be shared too. Quick tunnels are capped by Cloudflare at 200 concurrent requests and do not support SSE.
- **Frontend assets & domains:** Stop Vite's dev server and run `npm run build` before sharing, and leave hardcoded local domain variables (`SESSION_DOMAIN`, `ASSET_URL`, `APP_URL`) unset while sharing.
- **Instant tunnels on your own Cloudflare domain (optional):** Run `bird share:login example.com` to authenticate via `cloudflared` (isolated from `~/.cloudflared`), create a named tunnel, and route `*.example.com` automatically. After that, `bird share` publishes sites at `https://<site>.example.com` in seconds without quick-tunnel DNS waits or rate limits (unshared subdomains return `404`). Protect `*.example.com` with Cloudflare Access email login (24h session) via `bird share:access me@example.com` (or pass `--mail` to `bird share:login`); remove it with `bird share:access off`. Use `bird share --quick` to force a quick tunnel, or `bird share:logout` to tear down the named tunnel, Access app, and local credentials.

### Vite over HTTPS

`laravel-vite-plugin`'s `detectTls: 'myapp.test'` (or `detectTls: true` / `valetTls`) works out of the box. Bird maintains leaf + CA certificate pairs (`myapp.test` and `*.myapp.test`, auto-renewed 30 days before their 397-day expiry, with owner-only `.key` permissions) in `~/.bird/valet/Certificates` alongside `config.json`, and symlinks `~/.config/valet` there. Changes from `link`, `unlink`, `park`, `forget`, `proxy`, `unproxy`, and `tld` sync immediately.

- **Existing Herd directory:** `laravel-vite-plugin` checks `~/Library/Application Support/Herd/config/valet` before `~/.config/valet` whether Herd is running or not. Move or remove that directory to use Bird's certificates (`bird doctor` warns while it exists).
- **Existing Valet install:** If `~/.config/valet` is already a directory or links elsewhere, Bird leaves it untouched; Bird's certificates remain available in `~/.bird/valet/Certificates`.
- `bird uninstall` removes the `~/.config/valet` symlink.

### Coding-Agent Skill

`bird skill install` (opt-in) installs [skills/bird/SKILL.md](skills/bird/SKILL.md) to `~/.bird/skill/SKILL.md` and symlinks `~/.agents/skills/bird` (plus `~/.claude/skills/bird` when `~/.claude` exists) so coding agents know how to use Bird for `*.test` sites, PHP versions, PCOV coverage, `bird profile --json`, logs, and tunnels. `bird self-update` keeps it current, and `bird skill remove` / `bird uninstall` clean up the links. Use `--dir PATH` for a plain copy, `bird skill print` to inspect it, or `npx skills add alexvikman/bird`.

## Menu Bar App

`app/` contains Bird's optional macOS SwiftUI app (`Bird.app`):

- **Menu bar menu:** Live status, open a site, restart Bird or PHP, start/stop the daemon, switch global PHP versions (`⌘1`…), toggle Opcache and Xdebug, and check for updates (`⌘U`). The menu bar icon shows a dot whenever a site is shared or an update is available.
- **Bird window (`⌘O`):** Manage sites (per-site PHP version, HTTPS redirect, public sharing, open in Browser/Finder/Terminal, link/unlink, park folders), proxies, PHP versions and memory/upload limits, Doctor diagnostics with one-click fixes, and update/login settings.

`Bird.app` reads `bird state` and runs every action through the standard `bird` CLI—it never edits Bird's files directly.

To build the app and installer package locally (requires Xcode Command Line Tools and `cargo`):

```bash
app/build.sh       # builds app/build/Bird.app (bundling the bird CLI inside)
app/pkg/build.sh   # builds app/build/Bird-<version>.pkg
```

## Commands

```bash
# Lifecycle & diagnostics
bird install | uninstall [--purge] | doctor | status
bird add-to-path                                    # put ~/.bird/bin first in your shell startup file
bird start | stop | restart [VERSION] [--daemon]
bird self-update [--check] [--set-channel stable|nightly]
bird logs [bird|8.4] [-f] | tld [NAME] | open [NAME]

# Sites & proxies
bird park [PATH] | forget [PATH] | paths
bird link [NAME] [--secure] [--isolate 8.3] | unlink [NAME] | sites
bird secure [NAME] | unsecure [NAME]                # redirect HTTP → HTTPS
bird proxy NAME http://127.0.0.1:5173 | unproxy NAME

# Sharing (Cloudflare tunnels)
bird share [NAME] [--mail ADDRESS|--public|--quick] | unshare [NAME|--all]
bird share:mail [ADDRESS…|off]                      # default visitor allowlist
bird share:login [DOMAIN] [--mail ADDRESS…] [--overwrite-dns] | share:logout
bird share:access [ADDRESS…|off] [--token TOKEN]    # Cloudflare Access email login for *.DOMAIN

# PHP, debugging & profiling
bird use 8.4 | isolate 8.3 [--site NAME] | unisolate | which-php
bird php:install 8.3 8.4 | php:list [--available] | php:update | php:remove 8.3
bird php:limits [--memory MB|-1] [--upload MB] [--php 8.3]
bird opcache [on|off]
bird xdebug [auto|on|off]
bird debug artisan migrate                          # run PHP CLI with Xdebug enabled
bird coverage vendor/bin/pest --coverage            # run PHP CLI with PCOV coverage
bird profile [URL|/PATH] [-H HEADER] [--last] [--top N] [--json]
bird ini [VERSION] [--edit]
bird php … | bird composer …

# Migration & integrations
bird import herd [--install-php]
bird skill [install|remove|print] [--dir PATH]
```

## Files

```text
~/.bird/config.toml   global config, sites, proxies (hand-editable; picked up live)
~/.bird/bin/          bird + php/composer shims — put this first on PATH
~/.bird/php/8.4/      bin/php, bin/php-fpm, php.ini, conf.d/, xdebug.d/
~/.bird/ca/           local certificate authority and ca-bundle.pem for PHP
~/.bird/valet/        Certificates/<site>.test.crt|.key for Vite (~/.config/valet links here)
~/.bird/skill/        optional coding-agent SKILL.md (`bird skill install`)
~/.bird/tunnel/       optional Cloudflare named tunnel credentials (`bird share:login`)
~/.bird/log/          bird.log, php-8.4-fpm.log (rotated at 10 MB; 5 gzipped generations kept)
```

Set `BIRD_HOME` to isolate an instance for testing (for example: `BIRD_HOME=/tmp/bird bird daemon --http-port 8080 --https-port 8443`).

## Not in Scope

Databases, mail catchers, dump servers, AI assistants, deployment, and telemetry. Use DBngin, Docker, or Homebrew for services, and `fnm`/`nvm` for Node.

## Security, Updates & Migrations

See [`SECURITY.md`](SECURITY.md) for the full security model, threat boundaries, and vulnerability reporting.

- **Signed releases & builds:** Every stable release (`SHA256SUMS.txt`), rolling nightly build, and PHP build (`manifest.json`) is signed with an isolated Ed25519 key (`ssh-keygen -Y sign`) whose public key is compiled into `src/signing.rs`. `bird self-update` and `bird php:install` verify both signatures and SHA-256 checksums, enforce rollback protection on PHP manifests, and display release notes only from the signed `RELEASE_NOTES.md` asset (everything above `---`, sourced from `docs/releases/vX.Y.Z.md` when present).
- **Signed Composer downloads:** Composer is fetched from `getcomposer.org` and verified against Composer's own compiled release key (`COMPOSER_RELEASE_KEY` in `src/shim.rs`) with a minimum-version floor (`MIN_COMPOSER`).
- **Automatic migrations:** Schema or layout changes in `~/.bird` live in `src/migrate.rs` (`MIGRATIONS`), run automatically after `self-update`, on daemon start, and before CLI commands, back up `config.toml` to `~/.bird/backups/` first, and are tracked in `~/.bird/migrations.json` (`bird migrate --status`). Older Bird binaries warn instead of mutating newer data. To add a migration, append an idempotent `YYYY_MM_DD_NNNNNN_name` entry to `MIGRATIONS` with a test and never alter a released one.

<details>
<summary>Signing public keys and manual verification</summary>

- **Stable release key** (namespace `bird-release`, scoped to `v*.*.*` tags with manual approval):
  ```text
  ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII5iuep2RhMNGoxLgz+sc8qaXQ9as6/ZcDCzVpJPXVyn bird-release
  ```
- **Nightly release key** (namespace `bird-nightly`, scoped to `main`, each archive bound to its commit SHA):
  ```text
  ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILn/59/OooV4rKLzjNILsOHH0yDuWuMgSndiaKFYOtfo bird-nightly
  ```
- **PHP builds key** (namespace `bird-php`, scoped to `main` with owner approval; see [php-builds/README.md](php-builds/README.md#signing)):
  ```text
  ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOFCBm+uCYPaByT8wvmM5u+Fw9t0f302T2/bJ1FXGsbp bird-php
  ```

Verify a stable download manually:

```bash
echo "bird-release ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII5iuep2RhMNGoxLgz+sc8qaXQ9as6/ZcDCzVpJPXVyn" > allowed_signers
ssh-keygen -Y verify -f allowed_signers -I bird-release -n bird-release -s SHA256SUMS.sig < SHA256SUMS.txt
sha256sum -c --ignore-missing SHA256SUMS.txt   # macOS: shasum -a 256 -c --ignore-missing SHA256SUMS.txt
```

</details>

## Development

```bash
cargo test
cargo clippy --all-targets

# macOS menu bar app
(cd app && swift test)
app/build.sh
```

## License

Bird is licensed under the [MIT License](LICENSE).
