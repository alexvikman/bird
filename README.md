# Bird

Local PHP development without the bloat: `*.test` domains, HTTPS and several
PHP versions side by side. One Rust binary with a CLI, plus an optional menu
bar app on macOS. Runs on macOS and Linux.

## Install

**macOS:** download `Bird-<version>.pkg` from the
[latest release](https://github.com/alexvikman/bird/releases/latest) and open
it. That is the whole install: the package puts Bird.app in /Applications and
sets up `~/.bird` with the latest PHP and Composer, DNS for `*.test`, the
background service and the certificate authority. The package is not
notarized, so macOS wants you to allow it first under System Settings →
Privacy & Security → Open Anyway.

**Linux, or macOS without the menu bar app:** download
`bird-<version>-<target>.tar.gz`, check it against `SHA256SUMS.txt` (or
`gh attestation verify <file> -R alexvikman/bird`), unpack it and run
`./bird install` (asks for sudo once).

Then, with `~/.bird/bin` first on your `PATH`:

```bash
cd ~/Code && bird park  # every folder in ~/Code is now <folder>.test
cd my-app && bird isolate 8.3
```

`bird self-update` installs new releases (and updates Bird.app); `bird
self-update --check` only looks, and `bird self-update --set-channel nightly`
(or **Settings → Updates** in Bird.app) switches between Stable and rolling
Nightly builds. From source: `cargo build --release &&
./target/release/bird install`.

## How it works

| Piece | Bird |
|---|---|
| DNS | Built-in DNS server on `127.0.0.1:53535`. On macOS `/etc/resolver/test` points at it; on Linux a systemd-resolved drop-in routes `~test` to it. No dnsmasq. |
| Web server | Built-in HTTP/1.1 + HTTP/2 server (hyper + rustls). Static files are served directly, PHP goes to PHP-FPM over FastCGI. No nginx, no config to regenerate. |
| HTTPS | A local CA (trusted once at install) issues a certificate the first time a hostname is requested. Every site and subdomain works over HTTPS. The CA is name-constrained to the TLD (and no IP addresses), so even a leaked key can't impersonate real domains; `bird tld` replaces it. On Linux it goes into the system trust store and Chrome/Firefox's NSS stores (needs `certutil`). PHP trusts it too (`~/.bird/ca/ca-bundle.pem`, the system roots plus Bird's CA, set in each version's `conf.d/00-bird.ini`), so one site can call another over `https://<site>.test`. It is rebuilt whenever the daemon starts, so root updates reach PHP, and holds Bird's CA only while that is Bird's own, limited to the TLD. conf.d wins over php.ini, so a bundle of your own (e.g. a corporate proxy's CA) goes in `conf.d/99-local.ini`; one already set in php.ini is left alone (Bird then sets none for that version). Add `~/.bird/ca/ca.pem` to your own bundle to call other sites from PHP. |
| Ports 80/443 | macOS: launchd binds them as root and hands the sockets to the daemon, which runs as you. Linux: a systemd service runs the daemon as you with only `CAP_NET_BIND_SERVICE`, which it drops right after binding. No privileged helper stays running. |
| PHP | Bird's own static builds ([php-builds/](php-builds/), made with [static-php-cli](https://static-php.dev)), checked against sha256 sums from the signed release manifest, in `~/.bird/php/<version>`. One FPM pool per version, started on first request. After 30 idle minutes (`php_idle_minutes`) a pool gives most of its memory back but keeps its compiled code, so the next request is as fast as any; after 8 idle hours it stops. |
| CLI | `~/.bird/bin/php`, `php8.4` and `composer` are shims that pick the same PHP version the site is served with. |

PHP version per site, in order: `bird isolate` → `.php-version` in the project → global (`bird use`).

Opcache is on by default with `opcache.revalidate_freq = 0`: every request
checks the files' modification times, so an edit shows up on the next request
(a Laravel page goes from ~65 ms to ~9 ms). `bird opcache off` turns it off for
all versions. Bird's settings live in `~/.bird/php/<version>/conf.d/00-bird.ini`;
override them in a later file such as `conf.d/99-local.ini`.

Xdebug costs nothing until you ask for it. Each PHP version gets a second
FPM pool with Xdebug loaded, started on demand; requests that carry an Xdebug
trigger (the Xdebug browser extension's `XDEBUG_SESSION` cookie, or
`?XDEBUG_SESSION=1`, `?XDEBUG_PROFILE=1`, `?XDEBUG_TRACE=1` in the URL) go
there, everything else to the normal pool. Your IDE listens on port 9003;
profiles and traces land in `~/.bird/log/xdebug` (kept for a week, at most
1 GB). `bird xdebug on` debugs
every request, `off` ignores triggers. Xdebug's settings live in
`~/.bird/php/<version>/xdebug.d/` and can be overridden in `conf.d/`.

### Profiling

`bird profile https://myapp.test/orders` (or `bird profile /orders` in the
project) loads a page with Xdebug's profiler and says what took the time: the
project's own functions with everything they call, and the functions, the
framework's and PHP's included, where the time was spent, with the line in the
project that most of it comes from. It works whatever `bird xdebug` is set to,
except `on`.

- The page is loaded twice, the first time only to warm PHP up, always with
  GET. Redirects are not followed.
- For a page behind a login, send your session along:
  `-H "Cookie: laravel_session=…"`. Or load it in the browser with
  `?XDEBUG_PROFILE=1` (forms work too) and run `bird profile --last`.
- `XDEBUG_PROFILE=1 bird debug artisan …` profiles a command; `bird profile
  --last` shows it.
- Xdebug slows PHP down, small functions the most. Compare the shares, not the
  times.
- `--json` prints the same for scripts and coding agents, with up to three
  lines of the project per function. The cachegrind file it names opens in
  KCachegrind, QCachegrind and PhpStorm.

### Sharing a site

`bird share` in a project (or `bird share myapp`) puts the site on the
internet and prints its address, a random `https://….trycloudflare.com`:
to look at your work from a phone, or while a coding agent works on this
computer and you are somewhere else. `bird tunnel` is the same command. It
uses a Cloudflare [quick tunnel](https://developers.cloudflare.com/tunnel/get-started/quick-tunnels/),
so it needs `cloudflared` (`brew install cloudflared`) but no account.

- **Anyone with the address can use the site**, and see its error pages with
  the code and settings they show, unless you say who gets in (below).
  `bird unshare` takes it off the internet;
  `bird status` lists what is shared.
- `bird share --mail me@example.com` lets in only that address: Cloudflare
  asks visitors for their email and sends a one-time code there. Repeat it for
  more people, or use `'*@example.com'` for everyone there. `bird share:mail
  me@example.com` (or Settings in the app) makes it the default for sites you
  share from then on, `bird share:mail off` takes it away, and `bird share
  --public` ignores it once. Cloudflare gets the addresses. It needs cloudflared
  2026.9.2 or later, and a browser: `curl` and API clients can't sign in.
- Only that site can be reached, not your other ones. The app sees the public
  address and the visitor's own IP address, so links and redirects work and
  nobody passes for 127.0.0.1. Xdebug is off for these requests.
- A new address works after some seconds, or some minutes when Cloudflare is
  slow. `bird share` waits until a request to it arrives at Bird (at most one
  and a half minutes, then it says that it doesn't work yet); `bird status` and
  the app show when it does. Opening many tunnels in a row makes Cloudflare
  refuse more for a while.
- The address lasts until `bird unshare`, or until Bird or the computer
  restarts. Sharing again gives a new one.
- Vite's dev server can't be reached from elsewhere. Stop it and run `npm run
  build`, or the pages have no CSS or JavaScript.
- An app tied to its own domain (`SESSION_DOMAIN`, `ASSET_URL`, links made
  from `APP_URL`, routes for one domain) still points visitors to
  `myapp.test`. Leave those unset while sharing.
- Proxies can be shared too, WebSockets included. Quick tunnels are for
  testing: Cloudflare allows 200 requests at a time and no server-sent events.
- **Instant tunnels on your own Cloudflare domain (optional):** if you have a
  domain in a Cloudflare account, run `bird share:login example.com`. It logs
  in through `cloudflared` (isolated from `~/.cloudflared`), creates a named
  tunnel and routes `*.example.com` to it automatically—no dashboard steps.
  After that, `bird share` serves sites at `https://<site>.example.com` in
  seconds, without quick-tunnel DNS waits or rate limits (and unshared
  subdomains return 404). Free Cloudflare Universal SSL covers one level
  (`*.example.com`). To require email login (24h session) in front of
  `*.example.com`, run `bird share:access me@example.com` (or pass `--mail`
  directly to `bird share:login`) — Bird opens a pre-filled link for a scoped
  Cloudflare API token (`Access: Apps and Policies: Edit`) and creates/updates
  the wildcard Cloudflare Access app and policy automatically; `bird
  share:access off` removes it. Use `bird share --quick` to use
  `trycloudflare.com`, and `bird share:logout` to delete the tunnel, Access app
  and local credentials.

### Vite over HTTPS

laravel-vite-plugin's `detectTls: 'myapp.test'` (or `valetTls`) works with
Bird alone. The plugin reads `Certificates/myapp.test.crt` and `.key` from
Valet's config directory, so Bird keeps such a pair for every site and proxy
in `~/.bird/valet/Certificates` and links `~/.config/valet` there. The `.crt`
holds the leaf and Bird's CA, is valid for `myapp.test` and `*.myapp.test`,
and is renewed 30 days before it expires (after 397 days); the `.key` is
readable only by you. The daemon keeps the files in step with your sites
within seconds, and `link`, `unlink`, `park`, `forget`, `proxy`, `unproxy`
and `tld` update them right away. `detectTls: true` (the directory name plus
the TLD) works too: Bird writes a `config.json` with the TLD next to them.

- **Herd wins while its config directory exists.** The plugin uses
  `~/Library/Application Support/Herd/config/valet` whenever that directory
  is there, Herd running or not, and only then looks at `~/.config/valet`.
  Delete (or move away) Herd's directory to switch to Bird's certificates;
  `bird doctor` warns while it exists.
- **A real Valet install is left alone.** If `~/.config/valet` is already a
  directory (or a link somewhere else), Bird doesn't touch it, and the plugin
  keeps using Valet's certificates. Bird's are still in
  `~/.bird/valet/Certificates` if you want to point Vite at them yourself.
- `bird uninstall` removes the `~/.config/valet` link.

### Coding-agent skill

`bird skill install` (opt-in) installs [skills/bird/SKILL.md](skills/bird/SKILL.md)
so coding agents know Bird is available for `*.test` sites, PHP versions, PCOV
coverage, `bird profile --json`, logs and tunnels. It writes
`~/.bird/skill/SKILL.md` and links `~/.agents/skills/bird` (plus
`~/.claude/skills/bird` when `~/.claude` exists), leaving any existing non-Bird
skill alone. Once installed, `bird self-update` keeps it up to date; `bird skill
remove` and `bird uninstall` clean up the links. Use `--dir PATH` for a plain
copy (for example inside a repository), `bird skill print` to inspect the file,
or `npx skills add alexvikman/bird`.

## Commands

```
bird install | uninstall [--purge] | doctor | status
bird add-to-path                               # Bird's php first, in your shell's startup file
bird start | stop | restart [VERSION] [--daemon]
bird park [PATH] | forget [PATH] | paths
bird link [NAME] [--secure] [--isolate 8.3] | unlink [NAME] | sites
bird secure [NAME] | unsecure [NAME]          # redirect HTTP → HTTPS
bird proxy NAME http://127.0.0.1:5173 | unproxy NAME
bird share [NAME] [--mail ADDRESS|--public|--quick] | unshare [NAME|--all]   # a public address through a Cloudflare tunnel
bird share:mail [ADDRESS…|off]                 # who gets into shared sites (default: anyone)
bird share:login [DOMAIN] [--mail ADDRESS…] [--overwrite-dns] | share:logout   # optional Cloudflare login for instant *.DOMAIN tunnels
bird share:access [ADDRESS…|off] [--token TOKEN]   # protect *.DOMAIN with Cloudflare Access email login
bird use 8.4 | isolate 8.3 [--site NAME] | unisolate | which-php
bird php:install 8.3 8.4 | php:list [--available] | php:update | php:remove 8.3
bird php:limits [--memory MB|-1] [--upload MB] [--php 8.3]   # memory_limit, upload size
bird opcache [on|off]                          # on by default; files revalidated every request
bird xdebug [auto|on|off]                      # auto by default: Xdebug only when triggered
bird debug artisan migrate                     # php with Xdebug, starts a debug session
bird coverage vendor/bin/pest --coverage       # php with PCOV
bird profile [URL|/PATH] [-H HEADER] [--last] [--top N] [--json]   # what takes the time on a page
bird ini [VERSION] [--edit] | logs [bird|8.4] [-f] | tld [NAME] | open [NAME]
bird php …  | bird composer …
bird import herd [--install-php]
bird skill [install|remove|print] [--dir PATH] # optional coding-agent skill
```

## Menu bar app

`app/` holds Bird's macOS app (SwiftUI):

- **Menu bar menu** for the quick things: status, open a site, restart Bird or
  PHP, start/stop Bird, switch the global PHP version (⌘1…), opcache, Xdebug,
  check for updates (⌘U, answered in a dialog). When an update is waiting, the
  menu bar icon gets a dot and the menu offers it.
- **Bird window** (⌘O) to manage everything else: sites (PHP version per
  site, HTTPS redirect, share on the internet, open in browser/Finder/Terminal,
  link, unlink, park a folder), proxies, PHP versions (install, update, remove, make global, and
  their limits), Doctor (`bird doctor` with a button for what Bird can fix, and
  start, stop or restart Bird) and settings (including updates: check, install
  with one click, and an option to check at launch and once a day; it never
  installs on its own).

It reads `bird state` and makes every change through the normal `bird`
commands, so it never edits Bird's files itself.

The installer package puts it in /Applications, and `bird self-update` keeps
it up to date there. To build it, and the package, yourself:

```bash
app/build.sh       # builds app/build/Bird.app, with the bird command inside
app/pkg/build.sh   # builds app/build/Bird-<version>.pkg from it
```

Needs the Xcode command line tools (no Xcode) and cargo. The app is signed ad
hoc, which is enough on your own Mac; "Open Bird at login" is in Settings.

## Files

```
~/.bird/config.toml   global config, sites, proxies (hand-editable; picked up live)
~/.bird/bin/          bird + shims — put this first on PATH
~/.bird/php/8.4/      bin/php, bin/php-fpm, php.ini, conf.d/
~/.bird/ca/           local certificate authority, ca-bundle.pem for PHP
~/.bird/valet/        Certificates/<site>.test.crt|.key for Vite (~/.config/valet links here)
~/.bird/skill/        optional coding-agent SKILL.md (`bird skill install`)
~/.bird/tunnel/       optional Cloudflare named tunnel credentials (`bird share:login`)
~/.bird/log/          bird.log, php-8.4-fpm.log (rotated at 10 MB; 5 gzipped generations kept)
```

Set `BIRD_HOME` to use another directory (handy for testing:
`BIRD_HOME=/tmp/bird bird daemon --http-port 8080 --https-port 8443`).

## Not in scope

Databases, mail catchers, dump servers, AI assistants, deployment, telemetry.
Use DBngin/Docker/Homebrew for services and fnm/nvm for Node.

## Updates and migrations

`bird self-update` (or Update Now in the app) installs a new release. When a
version needs to change something in `~/.bird` (config.toml, installed PHP,
anything stored later), it does so with a migration in `src/migrate.rs`,
applied automatically: by the new binary right after `self-update`, when the
daemon starts, and before CLI commands. Applied migrations are recorded in
`~/.bird/migrations.json`, `config.toml` is backed up to `~/.bird/backups/`
first, and an older Bird that finds newer migrations warns instead of
touching the data. `bird migrate --status` shows what ran.

Adding one: append a `Migration` with the next id (`YYYY_MM_DD_NNNNNN_name`)
to `MIGRATIONS`. Make it idempotent, never change a released one, and add a
test.

Releases are signed. The release workflow signs `SHA256SUMS.txt` with Bird's
release key (`ssh-keygen -Y sign -n bird-release`, Ed25519) into
`SHA256SUMS.sig`, and `bird self-update` only installs a release whose
signature matches a public key compiled into the running binary
(`RELEASE_KEYS` in `src/signing.rs`) and whose files match `SHA256SUMS.txt`.
The private key is a secret of the `release` environment (scoped to `v*.*.*`
tags with manual approval required), so pushing a tag or editing a release
can't produce a stable update Bird accepts. The release notes Bird.app shows
before an update come from the signed `RELEASE_NOTES.md` asset (everything
above `---`, sourced from `docs/releases/vX.Y.Z.md` when present or commit
history otherwise, while install and verification instructions live below
`---` for the GitHub release page); the unsigned text on the release page
itself is never shown. The stable release key is

```text
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII5iuep2RhMNGoxLgz+sc8qaXQ9as6/ZcDCzVpJPXVyn bird-release
```

and a download can be checked by hand with:

```bash
echo "bird-release ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII5iuep2RhMNGoxLgz+sc8qaXQ9as6/ZcDCzVpJPXVyn" > allowed_signers
ssh-keygen -Y verify -f allowed_signers -I bird-release -n bird-release -s SHA256SUMS.sig < SHA256SUMS.txt
sha256sum -c --ignore-missing SHA256SUMS.txt   # macOS: shasum -a 256 -c --ignore-missing SHA256SUMS.txt
```

Immutable nightly pre-releases (`nightly-YYYYMMDD-HHMMSS-<sha>`, built on every
green push to `main` with automatic pruning of older nightlies) are signed with
a separate key and namespace (`bird-nightly`, compiled into `NIGHTLY_KEYS` in
`src/signing.rs`) stored in the `nightly` environment scoped to `main`, so CI
nightly credentials can never sign a stable release. Each nightly archive name
includes its commit SHA, binding `SHA256SUMS.txt` cryptographically to that
exact commit. The nightly key is

```text
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILn/59/OooV4rKLzjNILsOHH0yDuWuMgSndiaKFYOtfo bird-nightly
```

PHP builds are signed the same way, with a separate key. The PHP workflow
signs `manifest.json` (`ssh-keygen -Y sign -n bird-php`) in the `php-release`
environment, which only `main` can use and which needs the owner's approval,
and Bird refuses the default mirror's manifest unless `manifest.json.sig`
matches a key in `PHP_KEYS` (`src/signing.rs`). Every archive is then checked
against the manifest's sha256 sums, and a manifest older than one Bird has
already seen is refused (an old one still has a valid signature). See
[php-builds/README.md](php-builds/README.md#signing). The PHP key is

```text
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOFCBm+uCYPaByT8wvmM5u+Fw9t0f302T2/bJ1FXGsbp bird-php
```

Composer is downloaded from getcomposer.org and only installed if its
signature (`composer.phar.sig`) matches Composer's own release key, which is
compiled into Bird (`COMPOSER_RELEASE_KEY` in `src/shim.rs`, the "Tags Public
Key" on [composer.github.io/pubkeys.html](https://composer.github.io/pubkeys.html)),
and if the file is not an older Composer than `MIN_COMPOSER` (an old release
has a valid signature too).

## Development

```bash
cargo test
cargo clippy --all-targets
```
