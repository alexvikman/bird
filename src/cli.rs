use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde_json::json;

use crate::config::{Config, ProxyConfig};
use crate::paths::paths;
use crate::sites::{self, SiteKind, Target};
use crate::ui::{self, bold, dim, green, yellow};
use crate::{control, herd, install, php, proxy, shim};

#[derive(Parser)]
#[command(
    name = "bird",
    version = env!("BIRD_VERSION"),
    about = "Fast, minimal local PHP development: *.test sites, HTTPS and multiple PHP versions."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set Bird up: CA, PHP, shims, DNS resolver and the background service (asks for sudo)
    Install {
        /// Only set up ~/.bird; skip everything that needs sudo
        #[arg(long)]
        user_only: bool,
        /// PHP version to install if none is installed yet (default: latest)
        #[arg(long)]
        php: Option<String>,
    },
    /// Remove the background service, DNS resolver and CA trust (asks for sudo)
    Uninstall {
        /// Also delete ~/.bird (PHP versions, config, CA)
        #[arg(long)]
        purge: bool,
    },
    /// Check that everything is wired up correctly
    Doctor {
        /// Print the result as JSON, with PATH as in a new terminal (used by
        /// the macOS app)
        #[arg(long)]
        json: bool,
    },
    /// Put Bird's php, composer and bird first in PATH, in your shell's startup file
    AddToPath,
    /// Update Bird (and Bird.app) to the latest release
    SelfUpdate {
        /// Only check whether a newer release exists
        #[arg(long)]
        check: bool,
        /// With --check: print the result as JSON (used by the macOS app)
        #[arg(long, requires = "check")]
        json: bool,
        /// Release channel to check or install (`stable` or `nightly`).
        /// Defaults to `update_channel` in config.toml.
        #[arg(long, value_parser = ["stable", "nightly"])]
        channel: Option<String>,
        /// Save the default update channel (`stable` or `nightly`) in config.toml
        #[arg(
            long = "set-channel",
            value_parser = ["stable", "nightly"],
            conflicts_with_all = ["check", "json", "channel"]
        )]
        set_channel: Option<String>,
    },
    /// Show the daemon state and running PHP pools
    Status,
    /// Show which migrations of ~/.bird have run (they run automatically)
    Migrate {
        /// Only list applied and pending migrations
        #[arg(long)]
        status: bool,
    },
    /// Start the background service
    Start,
    /// Stop the background service
    Stop,
    /// Restart PHP-FPM pools (all, or one version) and reload the config
    Restart {
        /// Only this PHP version
        version: Option<String>,
        /// Restart the whole daemon instead
        #[arg(long)]
        daemon: bool,
    },

    /// Serve every subdirectory of PATH (default: current directory) as <dir>.test
    Park { path: Option<PathBuf> },
    /// Stop serving a parked directory
    Forget { path: Option<PathBuf> },
    /// List parked directories
    Paths,
    /// Serve the current directory as NAME.test (default: directory name)
    Link {
        name: Option<String>,
        /// Redirect HTTP to HTTPS
        #[arg(long)]
        secure: bool,
        /// Pin a PHP version for this site
        #[arg(long, value_name = "VERSION")]
        isolate: Option<String>,
    },
    /// Stop serving a linked site
    Unlink { name: Option<String> },
    /// List all sites and proxies
    #[command(visible_aliases = ["links", "parked"])]
    Sites,
    /// Redirect HTTP to HTTPS for a site (HTTPS always works)
    Secure { name: Option<String> },
    /// Stop redirecting HTTP to HTTPS
    Unsecure { name: Option<String> },
    /// Serve NAME.test as a reverse proxy, e.g. `bird proxy vite http://127.0.0.1:5173`
    Proxy {
        name: String,
        upstream: String,
        #[arg(long)]
        secure: bool,
    },
    /// Remove a proxy
    Unproxy { name: String },
    /// Open a site in the browser
    Open { name: Option<String> },
    /// Put a site on the internet through a Cloudflare tunnel and print its
    /// public address (needs cloudflared; no account for quick tunnels, or
    /// `bird share:login` for instant tunnels on your own domain)
    #[command(visible_alias = "tunnel")]
    Share {
        name: Option<String>,
        /// Only let in this email address (or *@example.com), with a code
        /// Cloudflare sends there; can be repeated (uses a quick tunnel)
        #[arg(long, value_name = "ADDRESS")]
        mail: Vec<String>,
        /// Let anyone in, whatever `bird share:mail` says
        #[arg(long, conflicts_with = "mail")]
        public: bool,
        /// Use a temporary trycloudflare.com quick tunnel even when logged in
        #[arg(long)]
        quick: bool,
        /// Don't wait until the address works
        #[arg(long)]
        no_wait: bool,
    },
    /// Show or set the email addresses that shared sites let in from now on:
    /// `bird share:mail me@example.com`, or `off` for anyone (the default)
    #[command(name = "share:mail")]
    ShareMail {
        #[arg(value_name = "ADDRESS")]
        addresses: Vec<String>,
    },
    /// Log in to Cloudflare to share sites instantly on your own domain (`*.<domain>`)
    #[command(name = "share:login")]
    ShareLogin {
        /// A domain in your Cloudflare account (e.g. example.com); omit to show current login
        domain: Option<String>,
        /// Overwrite an existing `*.<domain>` DNS record if one already exists
        #[arg(long)]
        overwrite_dns: bool,
        /// Also protect `*.<domain>` with Cloudflare Access for these email addresses (or `*@example.com`)
        #[arg(long, value_name = "ADDRESS")]
        mail: Vec<String>,
        /// Cloudflare API token (`Access: Apps and Policies: Edit`) when used with `--mail`
        #[arg(long, value_name = "TOKEN", requires = "mail")]
        token: Option<String>,
    },
    /// Protect `*.<domain>` with Cloudflare Access email login:
    /// `bird share:access me@example.com`, or `off` to remove it
    #[command(name = "share:access")]
    ShareAccess {
        /// Email addresses (or `*@example.com`), or `off` to remove protection; omit to show status
        #[arg(value_name = "ADDRESS")]
        addresses: Vec<String>,
        /// Cloudflare API token (`Access: Apps and Policies: Edit`)
        #[arg(long, value_name = "TOKEN")]
        token: Option<String>,
    },
    /// Delete Bird's named Cloudflare tunnel (and Access app, if any) and remove local credentials
    #[command(name = "share:logout")]
    ShareLogout,
    /// Take a shared site off the internet
    Unshare {
        name: Option<String>,
        /// Every shared site
        #[arg(long, conflicts_with = "name")]
        all: bool,
    },

    /// Set the global PHP version (installs it if needed)
    Use { version: String },
    /// Pin a PHP version for the current (or given) site
    Isolate {
        version: String,
        #[arg(long)]
        site: Option<String>,
    },
    /// Remove a site's PHP pin
    Unisolate {
        #[arg(long)]
        site: Option<String>,
    },
    /// Turn opcache on or off for all PHP versions (no argument: show the state)
    Opcache {
        #[arg(value_parser = ["on", "off"])]
        state: Option<String>,
    },
    /// Show which PHP binary serves the current directory, and why
    WhichPhp,
    /// Install PHP versions, e.g. `bird php:install 8.3 8.4`
    #[command(name = "php:install")]
    PhpInstall {
        #[arg(required = true)]
        versions: Vec<String>,
    },
    /// List installed (and with --available, downloadable) PHP versions
    #[command(name = "php:list")]
    PhpList {
        #[arg(long)]
        available: bool,
    },
    /// Update installed PHP versions to their latest patch release
    #[command(name = "php:update")]
    PhpUpdate { versions: Vec<String> },
    /// Remove a PHP version
    #[command(name = "php:remove")]
    PhpRemove { version: String },
    /// Show or set PHP's memory limit and upload size, e.g.
    /// `bird php:limits --memory 1024 --upload 64` (MB; `default` leaves it to php.ini)
    #[command(name = "php:limits")]
    PhpLimits {
        /// memory_limit in MB, -1 for no limit, or `default`
        #[arg(long, allow_hyphen_values = true)]
        memory: Option<String>,
        /// upload_max_filesize and post_max_size in MB, or `default`
        #[arg(long)]
        upload: Option<String>,
        /// Set --memory and --upload for this PHP version only
        #[arg(long)]
        php: Option<String>,
    },
    /// Print (or --edit) the php.ini of a PHP version
    Ini {
        version: Option<String>,
        #[arg(long)]
        edit: bool,
    },
    /// Run PHP with the version for the current directory
    #[command(disable_help_flag = true)]
    Php {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Run PHP with Xdebug and start a debug session, e.g. `bird debug artisan migrate`
    #[command(disable_help_flag = true)]
    Debug {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Run PHP with PCOV for code coverage, e.g. `bird coverage vendor/bin/pest --coverage`
    #[command(disable_help_flag = true)]
    Coverage {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// When web requests run with Xdebug: auto (on a trigger, default), on or off
    Xdebug {
        #[arg(value_parser = ["auto", "on", "off"])]
        mode: Option<String>,
    },
    /// Profile a page with Xdebug: what in your code takes the time, e.g.
    /// `bird profile https://myapp.test/orders` or, in the project, `bird profile /orders`
    Profile {
        /// URL, or a path on the current directory's site (default: /). It is
        /// loaded twice, the first time only to warm PHP up
        target: Option<String>,
        /// Send a header, e.g. -H "Cookie: …" for a page behind a login
        #[arg(short = 'H', long = "header", value_name = "HEADER")]
        headers: Vec<String>,
        /// Show the newest profile instead, e.g. of a page loaded in the
        /// browser with ?XDEBUG_PROFILE=1
        #[arg(long, conflicts_with_all = ["target", "headers"])]
        last: bool,
        /// How many functions to list
        #[arg(long, default_value_t = 15, value_name = "N")]
        top: usize,
        /// Print the result as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run Composer with the PHP version for the current directory
    #[command(disable_help_flag = true)]
    Composer {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },

    /// Show or change the top-level domain (default: test)
    Tld { tld: Option<String> },
    /// Tail a log: `bird` (default) or a PHP version for its FPM log
    Logs {
        which: Option<String>,
        #[arg(short, long)]
        follow: bool,
    },
    /// Import sites, parked paths and PHP pins from another tool
    Import {
        #[arg(value_parser = ["herd"])]
        from: String,
        /// Also install the PHP versions the imported sites need
        #[arg(long)]
        install_php: bool,
    },
    /// Install, inspect or remove Bird's optional coding-agent skill
    Skill {
        #[command(subcommand)]
        action: Option<SkillAction>,
    },

    /// Run the server in the foreground (used by launchd)
    Daemon {
        #[arg(long)]
        http_port: Option<u16>,
        #[arg(long)]
        https_port: Option<u16>,
        /// Write the log here instead of to stdout/stderr (the systemd service)
        #[arg(long, hide = true)]
        log_file: Option<PathBuf>,
        /// The open HTTP and HTTPS sockets of the Bird this one takes over from
        #[arg(long, hide = true, value_delimiter = ',')]
        listen_fds: Vec<std::os::fd::RawFd>,
    },
    /// Print everything about this Bird as JSON (used by the menu bar app)
    #[command(hide = true)]
    State {
        /// Also list the PHP versions available for download (needs network)
        #[arg(long)]
        available: bool,
    },
    #[command(hide = true)]
    SystemInstall {
        #[arg(long)]
        user: String,
        #[arg(long)]
        group: String,
        #[arg(long)]
        home: PathBuf,
    },
    #[command(hide = true)]
    SystemUninstall {
        #[arg(long)]
        ca_name: Option<String>,
    },
}

#[derive(Subcommand)]
enum SkillAction {
    /// Install Bird's coding-agent skill (links ~/.agents/skills/bird, and ~/.claude/skills/bird if ~/.claude exists)
    Install {
        /// Install a plain copy into PATH/bird/SKILL.md instead of linking globally
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
    },
    /// Remove Bird's coding-agent skill
    Remove {
        /// Remove PATH/bird/SKILL.md instead of the global install
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
    },
    /// Print the bundled SKILL.md to stdout
    Print,
    #[command(hide = true)]
    Refresh,
}

pub fn main() -> Result<()> {
    let cli = Cli::parse();
    // Bring ~/.bird up to date with this version before doing anything else.
    // Not for commands that run as root, the daemon (it migrates on start),
    // install (it migrates once ~/.bird exists), migrate itself, or `skill`
    // (which never touches config.toml and may print SKILL.md to stdout).
    let migrates_itself = matches!(
        cli.command,
        Command::Daemon { .. }
            | Command::SystemInstall { .. }
            | Command::SystemUninstall { .. }
            | Command::Install { .. }
            | Command::Uninstall { .. }
            | Command::Migrate { .. }
            | Command::Skill { .. }
    );
    // A failed migration is reported, not fatal: stop, doctor, state and
    // self-update (the way to a release that fixes it) must keep working.
    if !migrates_itself && let Err(e) = crate::migrate::run_for_cli() {
        ui::warn(format!(
            "could not migrate ~/.bird: {e:#} (`bird migrate` tries again)"
        ));
    }
    match cli.command {
        Command::Install { user_only, php } => install::install(user_only, php),
        Command::Uninstall { purge } => install::uninstall(purge),
        Command::Doctor { json } => install::doctor(json),
        Command::AddToPath => crate::shell::add_to_path(),
        Command::SelfUpdate {
            set_channel: Some(ch),
            ..
        } => crate::update::set_channel(crate::config::UpdateChannel::from_name(&ch)),
        Command::SelfUpdate {
            check: true,
            json: true,
            channel,
            ..
        } => crate::update::check_json(
            channel
                .as_deref()
                .map(crate::config::UpdateChannel::from_name),
        ),
        Command::SelfUpdate { check, channel, .. } => crate::update::self_update(
            check,
            channel
                .as_deref()
                .map(crate::config::UpdateChannel::from_name),
        ),
        Command::Status => status(),
        Command::Migrate { status } => {
            if !status {
                crate::migrate::run_for_cli()?;
            }
            crate::migrate::print_status()
        }
        Command::Start => install::start(),
        Command::Stop => install::stop(),
        Command::Restart { version, daemon } => restart(version, daemon),

        Command::Park { path } => park(path),
        Command::Forget { path } => forget(path),
        Command::Paths => {
            for p in Config::load()?.paths {
                println!("{}", p.display());
            }
            Ok(())
        }
        Command::Link {
            name,
            secure,
            isolate,
        } => link(name, secure, isolate),
        Command::Unlink { name } => unlink(name),
        Command::Sites => list_sites(),
        Command::Secure { name } => set_secure(name, true),
        Command::Unsecure { name } => set_secure(name, false),
        Command::Proxy {
            name,
            upstream,
            secure,
        } => add_proxy(name, upstream, secure),
        Command::Unproxy { name } => {
            let mut cfg = Config::load()?;
            if cfg.proxies.remove(&name).is_none() {
                bail!("no proxy named {name}");
            }
            cfg.save()?;
            sync_certificates(&cfg);
            ui::ok(format!("removed proxy {}", cfg.domain(&name)));
            Ok(())
        }
        Command::Open { name } => open(name),
        Command::Share {
            name,
            mail,
            public,
            quick,
            no_wait,
        } => share(name, &mail, public, quick, !no_wait),
        Command::ShareMail { addresses } => share_mail(&addresses),
        Command::ShareLogin {
            domain,
            overwrite_dns,
            mail,
            token,
        } => share_login(domain, overwrite_dns, &mail, token.as_deref()),
        Command::ShareAccess { addresses, token } => share_access(&addresses, token.as_deref()),
        Command::ShareLogout => share_logout(),
        Command::Unshare { name, all } => unshare(name, all),

        Command::Use { version } => use_version(&version),
        Command::Isolate { version, site } => isolate(&version, site),
        Command::Unisolate { site } => unisolate(site),
        Command::Opcache { state } => opcache(state.as_deref()),
        Command::WhichPhp => which_php(),
        Command::PhpInstall { versions } => php_install(&versions),
        Command::PhpList { available } => php_list(available),
        Command::PhpUpdate { versions } => php_update(&versions),
        Command::PhpRemove { version } => php_remove(&version),
        Command::PhpLimits {
            memory,
            upload,
            php,
        } => php_limits(memory.as_deref(), upload.as_deref(), php.as_deref()),
        Command::Ini { version, edit } => ini(version, edit),
        Command::Php { args } => shim::exec_php(&shim::current_version()?, args),
        Command::Composer { args } => shim::exec_composer(&shim::current_version()?, args),
        Command::Debug { args } => shim::exec_php_xdebug(&shim::current_version()?, args),
        Command::Coverage { args } => shim::exec_php_coverage(&shim::current_version()?, args),
        Command::Xdebug { mode } => xdebug(mode.as_deref()),
        Command::Profile {
            target,
            headers,
            last,
            top,
            json,
        } => crate::profile::run(crate::profile::Options {
            target,
            headers,
            last,
            top,
            json,
        }),

        Command::Tld { tld } => set_tld(tld),
        Command::Logs { which, follow } => logs(which, follow),
        Command::Import { from, install_php } => {
            debug_assert_eq!(from, "herd");
            herd::import(install_php)
        }
        Command::Skill { action } => match action {
            None => crate::skill::status(),
            Some(SkillAction::Install { dir }) => crate::skill::install(dir),
            Some(SkillAction::Remove { dir }) => crate::skill::remove(dir),
            Some(SkillAction::Print) => {
                crate::skill::print();
                Ok(())
            }
            Some(SkillAction::Refresh) => {
                if crate::skill::refresh_if_installed()? {
                    ui::ok("updated coding-agent skill");
                }
                Ok(())
            }
        },

        Command::Daemon {
            http_port,
            https_port,
            log_file,
            listen_fds,
        } => crate::daemon::run(http_port, https_port, log_file, &listen_fds),
        Command::State { available } => state(available),
        Command::SystemInstall { user, group, home } => {
            install::system_install(&user, &group, &home)
        }
        Command::SystemUninstall { ca_name } => install::system_uninstall(ca_name.as_deref()),
    }
}

fn cwd() -> Result<PathBuf> {
    std::env::current_dir().context("could not determine the current directory")
}

/// The site a command applies to: the given name, or the site containing the current directory.
fn target_site(cfg: &Config, name: Option<String>) -> Result<String> {
    if let Some(name) = name {
        let name = sites::slug(name.trim_end_matches(&format!(".{}", cfg.tld)));
        if sites::find_site(cfg, &name).is_none() {
            bail!("no site named {name} (see `bird sites`)");
        }
        return Ok(name);
    }
    match sites::site_for_dir(cfg, &cwd()?) {
        Some(site) => Ok(site.name),
        None => {
            bail!("the current directory is not a Bird site; run `bird link` or pass a site name")
        }
    }
}

/// Like `target_site`, but `name` can be a proxy too.
fn target_site_or_proxy(cfg: &Config, name: Option<String>) -> Result<String> {
    if let Some(name) = &name {
        let name = sites::slug(name.trim_end_matches(&format!(".{}", cfg.tld)));
        if cfg.proxies.contains_key(&name) {
            return Ok(name);
        }
    }
    target_site(cfg, name)
}

fn status() -> Result<()> {
    let mut cfg = Config::load()?;
    match control::send(json!({"cmd": "status"})) {
        Ok(s) => {
            let port = |key: &str, default: u16| s[key].as_u64().map_or(default, |p| p as u16);
            cfg.http_port = port("http_port", cfg.http_port);
            cfg.https_port = port("https_port", cfg.https_port);
            ui::ok(format!(
                "bird {} running (pid {}, up {})",
                s["version"].as_str().unwrap_or("?"),
                s["pid"],
                human_duration(s["uptime_secs"].as_u64().unwrap_or(0))
            ));
            let pools = s["fpm"].as_array().cloned().unwrap_or_default();
            if pools.is_empty() {
                println!(
                    "  {}",
                    dim("no PHP-FPM pools running (they start on the first request)")
                );
            }
            for p in pools {
                println!(
                    "  php-fpm {}  pid {}  idle {}",
                    p["version"].as_str().unwrap_or("?"),
                    p["pid"],
                    human_duration(p["idle_secs"].as_u64().unwrap_or(0))
                );
            }
            for t in s["tunnels"].as_array().into_iter().flatten() {
                println!(
                    "  shared   {}  {}  {}{}",
                    cfg.domain(t["site"].as_str().unwrap_or("?")),
                    t["url"].as_str().unwrap_or("?"),
                    dim(&match mail_list(&t["mail"]) {
                        Some(mail) => format!("only {mail}"),
                        None => "anyone".into(),
                    }),
                    if t["ready"] == false {
                        "  (does not work yet)"
                    } else {
                        ""
                    }
                );
            }
        }
        Err(_) => ui::fail("bird daemon is not running (start it with `bird start`)"),
    }
    println!(
        "  tld .{} · global PHP {} · http :{} · https :{}",
        cfg.tld,
        cfg.php.as_deref().unwrap_or("none"),
        cfg.http_port,
        cfg.https_port
    );
    Ok(())
}

/// Updates the certificate files laravel-vite-plugin reads (see `certs`).
/// The daemon does it too, within seconds; doing it here as well means they
/// are there when the command returns, daemon or not.
pub fn sync_certificates(cfg: &Config) {
    if let Err(e) = crate::certs::sync(cfg) {
        ui::warn(format!(
            "could not update the certificate files for Vite: {e:#}"
        ));
    }
}

fn human_duration(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86400 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        s => format!("{}d {}h", s / 86400, s % 86400 / 3600),
    }
}

fn restart(version: Option<String>, daemon: bool) -> Result<()> {
    if daemon {
        let launchd = install::running_as_service().context("the bird daemon is not running")?;
        if launchd {
            control::restart_service()?;
            ui::ok("daemon restarting");
        } else {
            control::send(json!({"cmd": "shutdown"}))?;
            ui::warn("stopped the foreground daemon; start it again with `bird daemon`");
        }
        return Ok(());
    }
    let version = version.map(|v| php::require_normalized(&v)).transpose()?;
    let reply = control::send(json!({"cmd": "restart-php", "version": version}))?;
    let stopped: Vec<&str> = reply["stopped"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    if stopped.is_empty() {
        ui::ok("config reloaded; no PHP pools were running");
    } else {
        ui::ok(format!(
            "restarted PHP {} (pools start again on the next request)",
            stopped.join(", ")
        ));
    }
    Ok(())
}

fn absolute(path: Option<PathBuf>) -> Result<PathBuf> {
    let path = path.unwrap_or(cwd()?);
    path.canonicalize()
        .with_context(|| format!("{} does not exist", path.display()))
}

fn park(path: Option<PathBuf>) -> Result<()> {
    let path = absolute(path)?;
    let mut cfg = Config::load()?;
    if !cfg.paths.contains(&path) {
        cfg.paths.push(path.clone());
        cfg.save()?;
        sync_certificates(&cfg);
    }
    let count = sites::all_sites(&cfg)
        .iter()
        .filter(|s| s.path.parent() == Some(&path))
        .count();
    ui::ok(format!(
        "parked {} ({count} sites, served as <dir>.{})",
        path.display(),
        cfg.tld
    ));
    Ok(())
}

fn forget(path: Option<PathBuf>) -> Result<()> {
    let path = absolute(path)?;
    let mut cfg = Config::load()?;
    let before = cfg.paths.len();
    cfg.paths.retain(|p| p != &path);
    if cfg.paths.len() == before {
        bail!("{} is not parked", path.display());
    }
    cfg.save()?;
    sync_certificates(&cfg);
    ui::ok(format!("forgot {}", path.display()));
    Ok(())
}

fn link(name: Option<String>, secure: bool, isolate: Option<String>) -> Result<()> {
    let dir = absolute(None)?;
    let mut cfg = Config::load()?;
    let name = sites::slug(&name.unwrap_or_else(|| {
        dir.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    }));
    if !sites::is_site_name(&name) {
        bail!("could not derive a site name; pass one: bird link myapp");
    }
    if cfg.proxies.contains_key(&name) {
        bail!("{} is already a proxy", cfg.domain(&name));
    }
    let isolate = isolate.map(|v| php::require_normalized(&v)).transpose()?;
    if let Some(v) = &isolate {
        ensure_php(&mut cfg, v)?;
    }
    let site = cfg.site_mut(&name);
    site.path = Some(dir.clone());
    site.secure |= secure;
    if isolate.is_some() {
        site.php = isolate;
    }
    cfg.save()?;
    sync_certificates(&cfg);
    ui::ok(format!(
        "{} → {}",
        bold(&format!("https://{}", cfg.domain(&name))),
        dir.display()
    ));
    Ok(())
}

fn unlink(name: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let name = match name {
        Some(n) => sites::slug(&n),
        None => {
            let dir = absolute(None)?;
            cfg.sites
                .iter()
                .find(|(_, s)| s.path.as_deref() == Some(dir.as_path()))
                .map(|(n, _)| n.clone())
                .context("the current directory is not linked")?
        }
    };
    match cfg.sites.get_mut(&name) {
        Some(s) if s.path.is_some() => s.path = None,
        _ => bail!("{name} is not a linked site"),
    }
    // Leftover pins/secure flags stay in case it's also a parked site; save() drops empty entries.
    cfg.save()?;
    sync_certificates(&cfg);
    ui::ok(format!("unlinked {}", cfg.domain(&name)));
    Ok(())
}

/// Machine-readable state for the menu bar app. Works with the daemon
/// stopped (then `daemon` is null); actions go through the normal commands.
fn state(available: bool) -> Result<()> {
    use crate::config::XdebugMode;
    let cfg = Config::load()?;
    let mut daemon = control::send(json!({"cmd": "status"})).ok();
    // Leave out the counters that change every second (the app shows none of
    // them), so the output only changes when something did.
    if let Some(d) = daemon.as_mut().and_then(|d| d.as_object_mut()) {
        d.remove("uptime_secs");
        for pool in d
            .get_mut("fpm")
            .and_then(|f| f.as_array_mut())
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_object_mut())
        {
            pool.remove("uptime_secs");
            pool.remove("idle_secs");
        }
    }
    let scheme = |secure: bool| if secure { "https" } else { "http" };
    let installed = php::installed();
    let sites: Vec<serde_json::Value> = sites::all_sites(&cfg)
        .into_iter()
        .map(|s| {
            let (php_version, php_source) = match s.php_version(&cfg) {
                Some((v, sites::PhpSource::Isolated)) => (Some(v), "isolated"),
                Some((v, sites::PhpSource::PhpVersionFile)) => (Some(v), "php-version-file"),
                Some((v, sites::PhpSource::Global)) => (Some(v), "global"),
                None => (None, "none"),
            };
            let domain = cfg.domain(&s.name);
            json!({
                "name": s.name,
                "domain": domain,
                // HTTPS always works; `secure` only adds the HTTP redirect.
                "url": format!("https://{domain}"),
                "path": s.path,
                "path_exists": s.path.is_dir(),
                "kind": match s.kind { SiteKind::Linked => "linked", SiteKind::Parked => "parked" },
                "secure": s.secure,
                "php": php_version,
                "php_source": php_source,
                "php_installed": php_version.as_deref().is_some_and(php::is_installed),
            })
        })
        .collect();
    let proxies: Vec<serde_json::Value> = cfg
        .proxies
        .iter()
        .map(|(name, p)| {
            let domain = cfg.domain(name);
            json!({
                "name": name,
                "domain": domain,
                "url": format!("{}://{domain}", scheme(true)),
                "upstream": p.upstream,
                "secure": p.secure,
            })
        })
        .collect();
    // Remote builds only when asked: it fetches the manifest.
    let remote = if available {
        Some(php::available_builds(&cfg))
    } else {
        None
    };
    let source = php::mirror_source(&cfg);
    let versions: Vec<serde_json::Value> = installed
        .iter()
        .map(|i| {
            let latest = remote
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|r| r.get(&i.minor));
            let (memory_mb, upload_mb) = php::effective_limits(&cfg, &i.minor);
            json!({
                "minor": i.minor,
                "version": i.version,
                "source": i.source,
                "xdebug": php::has_xdebug(&i.minor),
                // What it runs with (Bird's setting, else php.ini), in MB.
                "memory_mb": memory_mb,
                "upload_mb": upload_mb,
                // Set for this version alone (`bird php:limits --php`).
                "memory_mb_override": cfg.php_memory_mb_by_version.get(&i.minor),
                "upload_mb_override": cfg.php_upload_mb_by_version.get(&i.minor),
                "update": latest.filter(|l| i.outdated(l, source)).map(|l| l.version.clone()),
            })
        })
        .collect();
    let (php_available, available_error) = match &remote {
        Some(Ok(r)) => (
            Some(
                r.iter()
                    .map(|(minor, b)| json!({"minor": minor, "version": b.version}))
                    .collect::<Vec<_>>(),
            ),
            None,
        ),
        Some(Err(e)) => (None, Some(format!("{e:#}"))),
        None => (None, None),
    };
    let out = json!({
        "bird_version": crate::update::current_version_label(),
        "update_channel": cfg.update_channel.as_str(),
        "bird_home": paths().home,
        "log": paths().daemon_log(),
        "service_installed": install::is_system_installed(),
        "daemon": daemon,
        "tld": cfg.tld,
        "php": cfg.php,
        "opcache": cfg.opcache,
        "xdebug": match cfg.xdebug {
            XdebugMode::Auto => "auto",
            XdebugMode::On => "on",
            XdebugMode::Off => "off",
        },
        "php_versions": versions,
        // Bird's settings (`bird php:limits`); null leaves them to php.ini.
        "php_memory_mb": cfg.php_memory_mb,
        "php_upload_mb": cfg.php_upload_mb,
        "php_available": php_available,
        "php_available_error": available_error,
        "share_mail": cfg.share_mail,
        "share_domain": cfg.share_domain,
        "share_access_mail": cfg.share_access_mail,
        "paths": cfg.paths,
        "sites": sites,
        "proxies": proxies,
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

fn list_sites() -> Result<()> {
    let cfg = Config::load()?;
    let all = sites::all_sites(&cfg);
    if all.is_empty() && cfg.proxies.is_empty() {
        println!(
            "No sites yet. Run `bird park` in your projects folder, or `bird link` in a project."
        );
        return Ok(());
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|s| {
            let php = match s.php_version(&cfg) {
                Some((v, sites::PhpSource::Isolated)) => format!("{v} {}", dim("(isolated)")),
                Some((v, sites::PhpSource::PhpVersionFile)) => {
                    format!("{v} {}", dim("(.php-version)"))
                }
                Some((v, sites::PhpSource::Global)) => v,
                None => yellow("none"),
            };
            let php = match s.php_version(&cfg) {
                Some((v, _)) if !php::is_installed(&v) => {
                    format!("{php} {}", yellow("not installed"))
                }
                _ => php,
            };
            let scheme = if s.secure {
                green("https")
            } else {
                "http".into()
            };
            let kind = match s.kind {
                SiteKind::Linked => "linked",
                SiteKind::Parked => "parked",
            };
            vec![
                format!("{scheme}://{}", cfg.domain(&s.name)),
                php,
                kind.into(),
                s.path.display().to_string(),
            ]
        })
        .collect();
    ui::table(&["SITE", "PHP", "TYPE", "PATH"], &rows);
    if !cfg.proxies.is_empty() {
        println!();
        let rows: Vec<Vec<String>> = cfg
            .proxies
            .iter()
            .map(|(n, p)| {
                let scheme = if p.secure {
                    green("https")
                } else {
                    "http".into()
                };
                vec![format!("{scheme}://{}", cfg.domain(n)), p.upstream.clone()]
            })
            .collect();
        ui::table(&["PROXY", "UPSTREAM"], &rows);
    }
    Ok(())
}

fn set_secure(name: Option<String>, secure: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    let name = match name.as_deref().map(sites::slug) {
        Some(n) if cfg.proxies.contains_key(&n) => {
            cfg.proxies.get_mut(&n).unwrap().secure = secure;
            cfg.save()?;
            ui::ok(format!(
                "{} {}",
                cfg.domain(&n),
                if secure {
                    "redirects to HTTPS"
                } else {
                    "served over HTTP and HTTPS"
                }
            ));
            return Ok(());
        }
        _ => target_site(&cfg, name)?,
    };
    cfg.site_mut(&name).secure = secure;
    cfg.save()?;
    if secure {
        ui::ok(format!(
            "https://{} (HTTP now redirects)",
            cfg.domain(&name)
        ));
    } else {
        ui::ok(format!(
            "{} is served over both HTTP and HTTPS",
            cfg.domain(&name)
        ));
    }
    Ok(())
}

fn add_proxy(name: String, upstream: String, secure: bool) -> Result<()> {
    proxy::parse_upstream(&upstream)?;
    let name = sites::slug(&name);
    if !sites::is_site_name(&name) {
        bail!("a proxy needs a name like `vite` or `api.app`");
    }
    let mut cfg = Config::load()?;
    cfg.proxies.insert(
        name.clone(),
        ProxyConfig {
            upstream: upstream.clone(),
            secure,
        },
    );
    cfg.save()?;
    sync_certificates(&cfg);
    ui::ok(format!("https://{} → {upstream}", cfg.domain(&name)));
    Ok(())
}

fn open(name: Option<String>) -> Result<()> {
    let cfg = Config::load()?;
    let name = target_site(&cfg, name)?;
    let url = format!("https://{}", cfg.domain(&name));
    if cfg!(target_os = "linux") {
        crate::linux::open(&url)?;
    } else {
        std::process::Command::new("open").arg(&url).status()?;
    }
    Ok(())
}

/// Splits at commas and checks the addresses.
fn mail_rules(values: &[String]) -> Result<Vec<String>> {
    let mut rules: Vec<String> = values
        .iter()
        .flat_map(|v| v.split(','))
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty())
        .collect();
    if let Some(bad) = rules.iter().find(|r| !crate::tunnel::is_mail_rule(r)) {
        bail!("{bad} is not an email address (or `*@example.com` for everyone there)");
    }
    if rules.is_empty() {
        bail!("no email address given");
    }
    rules.sort();
    rules.dedup();
    Ok(rules)
}

fn share(
    name: Option<String>,
    mail: &[String],
    public: bool,
    quick: bool,
    wait: bool,
) -> Result<()> {
    let cfg = Config::load()?;
    let name = target_site_or_proxy(&cfg, name)?;
    let domain = cfg.domain(&name);
    let explicit = !mail.is_empty();
    let has_named = cfg.share_domain.is_some()
        && cfg.share_tunnel.is_some()
        && paths().tunnel_credentials().is_file();
    let has_access = has_named && !cfg.share_access_mail.is_empty();
    let mail = if public {
        Vec::new()
    } else if !mail.is_empty() {
        mail_rules(mail)?
    } else if !quick && has_access {
        // The named domain already has Cloudflare Access protection.
        Vec::new()
    } else if !cfg.share_mail.is_empty() {
        mail_rules(&cfg.share_mail).context("share_mail in config.toml")?
    } else {
        Vec::new()
    };
    if let Some(share_domain) = &cfg.share_domain
        && !quick
        && !mail.is_empty()
    {
        ui::warn(format!(
            "using a quick tunnel because --mail only works on trycloudflare.com; use `bird share:access` to protect *.{share_domain} with Cloudflare Access, or pass --public"
        ));
    }
    if ui::is_tty() {
        eprintln!(
            "{}",
            dim("Opening a tunnel, and waiting until its address works…")
        );
    }
    let reply = control::send_and_wait(
        // Asked for by name: a tunnel that lets others in makes way.
        json!({
            "cmd": "share",
            "site": name,
            "mail": mail,
            "replace": public || explicit || quick,
            "quick": quick,
        }),
        crate::tunnel::REPLY_TIMEOUT,
    )?;
    let url = reply["url"]
        .as_str()
        .context("the daemon gave no address")?;
    let ready = reply["ready"] == true || (wait && wait_until_shared(&name, url)?);
    ui::ok(format!("{domain} → {}", bold(url)));
    let on_named_domain = cfg
        .share_domain
        .as_deref()
        .is_some_and(|d| url.ends_with(&format!(".{d}")));
    let who = match mail_list(&reply["mail"]) {
        Some(mail) => format!("only {mail} can use the site, with a code sent by email,"),
        None if on_named_domain && !cfg.share_access_mail.is_empty() => format!(
            "only {} can use the site (Cloudflare Access),",
            cfg.share_access_mail.join(", ")
        ),
        None => "anyone with the address can use the site,".into(),
    };
    println!("  {}", dim(&format!("{who} until `bird unshare {name}`")));
    if !ready {
        ui::warn(
            "the address does not work yet: Cloudflare can take some minutes. Don't open it before \
             `bird status` stops saying so, or your computer remembers for a while that it \
             doesn't exist. `bird share` again waits for it",
        );
    }
    if let Some(Target::Site(site)) = sites::find_target(&cfg, &name)
        && site.docroot().join("hot").is_file()
    {
        ui::warn(
            "Vite's dev server is running, and only this computer can reach it: elsewhere the \
             pages have no CSS or JavaScript. Stop it and run `npm run build`",
        );
    }
    Ok(())
}

fn share_login(
    domain: Option<String>,
    overwrite_dns: bool,
    mail: &[String],
    token: Option<&str>,
) -> Result<()> {
    let mut cfg = Config::load()?;
    let Some(raw_domain) = domain else {
        match (&cfg.share_domain, &cfg.share_tunnel) {
            (Some(d), Some(id)) if paths().tunnel_credentials().is_file() => {
                ui::ok(format!("logged in to Cloudflare for *.{d} (tunnel {id})"));
                if !cfg.share_access_mail.is_empty() {
                    ui::ok(format!(
                        "Cloudflare Access protects *.{d} for {}",
                        cfg.share_access_mail.join(", ")
                    ));
                } else {
                    println!(
                        "  {}",
                        dim(&format!(
                            "no Cloudflare Access policy; run `bird share:access me@example.com` to require login on *.{d}"
                        ))
                    );
                }
            }
            (Some(d), _) => {
                ui::warn(format!(
                    "share_domain is set to {d}, but credentials are missing; run `bird share:logout` then `bird share:login {d}`"
                ));
            }
            _ => {
                println!(
                    "Not logged in to Cloudflare (using temporary trycloudflare.com quick tunnels)."
                );
                println!(
                    "Run {} with a domain in your Cloudflare account for instant tunnels.",
                    bold("bird share:login example.com")
                );
            }
        }
        return Ok(());
    };
    if let Some(existing) = &cfg.share_domain {
        bail!("already logged in for *.{existing}; run `bird share:logout` first");
    }
    let access_mail = if mail.is_empty() {
        Vec::new()
    } else {
        mail_rules(mail)?
    };
    let (domain, tunnel_id) = crate::tunnel::login(&raw_domain, overwrite_dns)?;
    cfg.share_domain = Some(domain.clone());
    cfg.share_tunnel = Some(tunnel_id.clone());
    cfg.save()?;
    let _ = control::send(json!({"cmd": "reload"}));
    ui::ok(format!(
        "logged in to Cloudflare for *.{domain} (tunnel {tunnel_id})"
    ));
    if !access_mail.is_empty() {
        configure_access(&mut cfg, &access_mail, token)?;
    } else {
        println!(
            "  {}",
            dim(&format!(
                "`bird share` now serves sites at https://<site>.{domain} (`bird share:access me@example.com` adds Cloudflare Access login)"
            ))
        );
    }
    if domain.matches('.').count() >= 2 {
        ui::warn(format!(
            "*.{domain} is a multi-level wildcard: Cloudflare's free Universal SSL only covers one level (e.g. *.example.com); deeper wildcards need Cloudflare Advanced Certificate Manager"
        ));
    }
    Ok(())
}

fn configure_access(cfg: &mut Config, rules: &[String], token: Option<&str>) -> Result<()> {
    let Some(domain) = cfg.share_domain.clone() else {
        bail!("not logged in to Cloudflare; run `bird share:login <domain>` first");
    };
    let state = crate::access::ensure_access(
        &domain,
        rules,
        cfg.share_access_app.as_deref(),
        cfg.share_access_policy.as_deref(),
        token,
    )?;
    cfg.share_access_app = Some(state.app_id);
    cfg.share_access_policy = Some(state.policy_id);
    cfg.share_access_mail = rules.to_vec();
    cfg.save()?;
    let _ = control::send(json!({"cmd": "reload"}));
    ui::ok(format!(
        "Cloudflare Access protects *.{domain} for {} (24h session)",
        rules.join(", ")
    ));
    Ok(())
}

fn share_access(addresses: &[String], token: Option<&str>) -> Result<()> {
    let mut cfg = Config::load()?;
    let Some(domain) = cfg.share_domain.clone() else {
        bail!("not logged in to Cloudflare; run `bird share:login <domain>` first");
    };
    if addresses.is_empty() {
        if let Some(app_id) = &cfg.share_access_app {
            ui::ok(format!(
                "Cloudflare Access protects *.{domain} for {} (app {app_id})",
                cfg.share_access_mail.join(", ")
            ));
            println!(
                "  {}",
                dim(
                    "run `bird share:access off` to remove it, or pass new email addresses to update"
                )
            );
        } else {
            println!("Cloudflare Access is not enabled for *.{domain}.");
            println!(
                "Run {} to require email login on shared sites.",
                bold("bird share:access me@example.com")
            );
        }
        return Ok(());
    }
    if matches!(addresses, [off] if off == "off") {
        let Some(app_id) = cfg.share_access_app.clone() else {
            ui::warn(format!("Cloudflare Access is not enabled for *.{domain}"));
            return Ok(());
        };
        crate::access::remove_access(&app_id, token)?;
        cfg.share_access_app = None;
        cfg.share_access_policy = None;
        cfg.share_access_mail.clear();
        cfg.save()?;
        let _ = control::send(json!({"cmd": "reload"}));
        ui::ok(format!(
            "removed Cloudflare Access protection for *.{domain}"
        ));
        return Ok(());
    }
    let rules = mail_rules(addresses)?;
    configure_access(&mut cfg, &rules, token)
}

fn share_logout() -> Result<()> {
    let mut cfg = Config::load()?;
    if cfg.share_domain.is_none()
        && cfg.share_tunnel.is_none()
        && cfg.share_access_app.is_none()
        && !paths().tunnel_dir().exists()
    {
        ui::warn("not logged in to Cloudflare");
        return Ok(());
    }
    if let Ok(reply) = control::send_and_wait(
        json!({"cmd": "unshare", "named": true}),
        crate::tunnel::REPLY_TIMEOUT,
    ) {
        let stopped = reply["stopped"].as_array().cloned().unwrap_or_default();
        for site in stopped.iter().filter_map(|s| s.as_str()) {
            ui::ok(format!("{} is no longer shared", cfg.domain(site)));
        }
    }
    let old_domain = cfg.share_domain.take();
    let old_tunnel = cfg.share_tunnel.take();
    let old_access_app = cfg.share_access_app.take();
    cfg.share_access_policy = None;
    cfg.share_access_mail.clear();
    if let Some(app_id) = old_access_app.as_deref() {
        match crate::access::remove_access_best_effort(app_id) {
            Some(warning) => ui::warn(warning),
            None => ui::ok("removed Cloudflare Access application"),
        }
    }
    if let Some(warning) = crate::tunnel::logout(old_tunnel.as_deref())? {
        ui::warn(warning);
    }
    cfg.save()?;
    let _ = control::send(json!({"cmd": "reload"}));
    ui::ok("logged out of Cloudflare");
    if let Some(d) = old_domain {
        println!(
            "  {}",
            dim(&format!(
                "the *.{d} CNAME in Cloudflare DNS now points nowhere and can be deleted if you want"
            ))
        );
    }
    Ok(())
}

/// Waits until the address of a shared site works; false if that takes long.
fn wait_until_shared(name: &str, url: &str) -> Result<bool> {
    // Coding agents tend to give a command two minutes.
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        let status = control::send(json!({"cmd": "status"}))?;
        let tunnel = status["tunnels"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["site"] == name && t["url"] == url)
            .context("the tunnel was closed before its address worked")?;
        if tunnel["ready"] == true {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(false)
}

/// The addresses in a tunnel's `mail`, or `None` if it is open to anyone.
fn mail_list(mail: &serde_json::Value) -> Option<String> {
    let mail: Vec<&str> = mail.as_array()?.iter().filter_map(|m| m.as_str()).collect();
    (!mail.is_empty()).then(|| mail.join(", "))
}

fn share_mail(addresses: &[String]) -> Result<()> {
    let mut cfg = Config::load()?;
    if !addresses.is_empty() {
        cfg.share_mail = match addresses {
            [off] if off == "off" => Vec::new(),
            _ => mail_rules(addresses)?,
        };
        cfg.save()?;
    }
    if cfg.share_mail.is_empty() {
        println!("shared sites let in anyone with the address");
    } else {
        println!(
            "shared sites let in only {}, with a code sent by email",
            cfg.share_mail.join(", ")
        );
    }
    if !addresses.is_empty()
        && let Ok(status) = control::send(json!({"cmd": "status"}))
        && status["tunnels"].as_array().is_some_and(|t| !t.is_empty())
    {
        ui::warn("sites shared already stay as they are until `bird unshare`");
    }
    Ok(())
}

fn unshare(name: Option<String>, all: bool) -> Result<()> {
    let cfg = Config::load()?;
    let request = if all {
        json!({"cmd": "unshare"})
    } else {
        // By name even if the site is gone: it can still be shared.
        let name = match name {
            Some(n) => sites::slug(n.trim_end_matches(&format!(".{}", cfg.tld))),
            None => target_site(&cfg, None)?,
        };
        json!({"cmd": "unshare", "site": name})
    };
    let reply = control::send_and_wait(request.clone(), crate::tunnel::REPLY_TIMEOUT)?;
    let stopped = reply["stopped"].as_array().cloned().unwrap_or_default();
    for site in stopped.iter().filter_map(|s| s.as_str()) {
        ui::ok(format!("{} is no longer shared", cfg.domain(site)));
    }
    if stopped.is_empty() {
        match request["site"].as_str() {
            Some(site) => bail!("{} is not shared", cfg.domain(site)),
            None => println!("No sites are shared."),
        }
    }
    Ok(())
}

/// Installs a PHP version if it isn't there yet. That can take minutes, so
/// `cfg` is read again after it: the caller saves it, and must not undo what
/// was changed meanwhile (such as who gets into shared sites).
fn ensure_php(cfg: &mut Config, version: &str) -> Result<()> {
    if !php::is_installed(version) {
        println!("PHP {version} is not installed yet; installing…");
        let full = php::install(cfg, version)?;
        shim::refresh()?;
        ui::ok(format!("installed PHP {full}"));
        *cfg = Config::load()?;
    }
    Ok(())
}

fn use_version(version: &str) -> Result<()> {
    let version = php::require_normalized(version)?;
    let mut cfg = Config::load()?;
    ensure_php(&mut cfg, &version)?;
    cfg.php = Some(version.clone());
    cfg.save()?;
    shim::refresh()?;
    ui::ok(format!("global PHP is now {version}"));
    Ok(())
}

fn isolate(version: &str, site: Option<String>) -> Result<()> {
    let version = php::require_normalized(version)?;
    let mut cfg = Config::load()?;
    let name = target_site(&cfg, site)?;
    ensure_php(&mut cfg, &version)?;
    cfg.site_mut(&name).php = Some(version.clone());
    cfg.save()?;
    ui::ok(format!("{} uses PHP {version}", cfg.domain(&name)));
    Ok(())
}

fn unisolate(site: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let name = target_site(&cfg, site)?;
    cfg.site_mut(&name).php = None;
    cfg.save()?;
    ui::ok(format!(
        "{} uses the global PHP version again",
        cfg.domain(&name)
    ));
    Ok(())
}

fn opcache(state: Option<&str>) -> Result<()> {
    let mut cfg = Config::load()?;
    if let Some(state) = state {
        cfg.opcache = state == "on";
        cfg.save()?;
        php::write_managed_inis(&cfg)?;
        if control::is_running() {
            control::send(json!({"cmd": "restart-php"}))?;
        }
        if cfg.opcache {
            ui::ok("opcache is on (files are revalidated on every request)");
        } else {
            ui::ok("opcache is off");
        }
    } else {
        println!(
            "opcache is {}",
            if cfg.opcache {
                green("on")
            } else {
                yellow("off")
            }
        );
    }
    for i in php::installed() {
        if !php::has_opcache(&i.minor) {
            ui::warn(format!(
                "PHP {} ({}) has no opcache compiled in; `bird php:update {}` installs Bird's build",
                i.version, i.source, i.minor
            ));
        }
    }
    Ok(())
}

fn xdebug(mode: Option<&str>) -> Result<()> {
    use crate::config::XdebugMode;
    let mut cfg = Config::load()?;
    if let Some(mode) = mode {
        cfg.xdebug = match mode {
            "on" => XdebugMode::On,
            "off" => XdebugMode::Off,
            _ => XdebugMode::Auto,
        };
        cfg.save()?;
        for i in php::installed() {
            if php::has_xdebug(&i.minor) {
                php::write_xdebug_ini(&i.minor, cfg.xdebug == XdebugMode::On)?;
            }
        }
        if control::is_running() {
            control::send(json!({"cmd": "restart-php"}))?;
        }
    }
    match cfg.xdebug {
        XdebugMode::Auto => {
            println!(
                "xdebug is {}: requests with an Xdebug trigger run with Xdebug, all others without",
                green("auto")
            );
            println!(
                "  {}",
                dim(
                    "trigger: the Xdebug browser extension (XDEBUG_SESSION cookie) or ?XDEBUG_SESSION=1 in the URL"
                )
            );
        }
        XdebugMode::On => println!(
            "xdebug is {}: every request runs with Xdebug and starts a debug session",
            yellow("on")
        ),
        XdebugMode::Off => println!("xdebug is {}", dim("off")),
    }
    if cfg.xdebug != XdebugMode::Off {
        println!(
            "  {}",
            dim("your IDE listens on port 9003; profiles and traces go to ~/.bird/log/xdebug")
        );
    }
    for i in php::installed() {
        if !php::has_xdebug(&i.minor) {
            ui::warn(format!(
                "PHP {} ({}) has no Xdebug; `bird php:update {}` installs Bird's build",
                i.version, i.source, i.minor
            ));
        }
    }
    Ok(())
}

fn which_php() -> Result<()> {
    let cfg = Config::load()?;
    match php::resolve_for_dir(&cfg, &cwd()?) {
        Some((v, why)) => {
            let bin = paths().php_binary(&v);
            println!("{}", bin.display());
            let note = if bin.is_file() {
                String::new()
            } else {
                format!(" — {}", yellow("not installed"))
            };
            eprintln!("{}", dim(&format!("PHP {v} ({why}){note}")));
            Ok(())
        }
        None => bail!("no PHP version configured; run `bird use 8.4`"),
    }
}

fn php_install(versions: &[String]) -> Result<()> {
    let mut cfg = Config::load()?;
    for v in versions {
        let v = php::require_normalized(v)?;
        let full = php::install(&cfg, &v)?;
        ui::ok(format!("installed PHP {full}"));
        // Installing takes a while; don't undo what changed meanwhile.
        cfg = Config::load()?;
        if cfg.php.is_none() {
            cfg.php = Some(v.clone());
            cfg.save()?;
            ui::ok(format!("global PHP is now {v}"));
        }
    }
    shim::refresh()
}

fn php_list(available: bool) -> Result<()> {
    let cfg = Config::load()?;
    let installed = php::installed();
    let remote = if available {
        Some(php::available_builds(&cfg)?)
    } else {
        None
    };
    let mut versions: Vec<String> = installed.iter().map(|i| i.minor.clone()).collect();
    if let Some(r) = &remote {
        versions.extend(r.keys().cloned());
    }
    versions.sort_by_key(|v| {
        v.split('.')
            .map(|p| p.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    });
    versions.dedup();
    if versions.is_empty() {
        println!("No PHP versions installed. Install one with `bird php:install 8.4`.");
        return Ok(());
    }
    let rows: Vec<Vec<String>> = versions
        .iter()
        .map(|v| {
            let inst = installed.iter().find(|i| &i.minor == v);
            let marker = if cfg.php.as_deref() == Some(v) {
                green("● global")
            } else {
                String::new()
            };
            let version = match inst {
                Some(i) if i.source != php::SOURCE_BIRD => {
                    format!("{} {}", i.version, dim(&format!("({})", i.source)))
                }
                Some(i) => i.version.clone(),
                None => dim("—"),
            };
            let mut row = vec![v.clone(), version, marker];
            if let Some(r) = &remote {
                let source = php::mirror_source(&cfg);
                let update = match (inst, r.get(v)) {
                    (Some(i), Some(latest)) if i.version != latest.version => {
                        yellow(&format!("{} available", latest.version))
                    }
                    (Some(i), Some(latest)) if i.source != source => {
                        yellow(&format!("{} ({source}) available", latest.version))
                    }
                    (Some(i), Some(latest)) if i.outdated(latest, source) => {
                        yellow(&format!("{} (new build) available", latest.version))
                    }
                    (_, Some(latest)) => dim(&latest.version),
                    (_, None) => String::new(),
                };
                row.push(update);
            }
            row
        })
        .collect();
    let mut header = vec!["PHP", "INSTALLED", ""];
    if remote.is_some() {
        header.push("LATEST");
    }
    ui::table(&header, &rows);
    Ok(())
}

fn php_update(versions: &[String]) -> Result<()> {
    let cfg = Config::load()?;
    let targets: Vec<String> = if versions.is_empty() {
        php::installed().into_iter().map(|i| i.minor).collect()
    } else {
        versions
            .iter()
            .map(|v| php::require_normalized(v))
            .collect::<Result<_>>()?
    };
    let remote = php::available_builds(&cfg)?;
    let installed = php::installed();
    let mut updated = Vec::new();
    let mut failure = None;
    for v in targets {
        let Some(inst) = installed.iter().find(|i| i.minor == v) else {
            ui::warn(format!("PHP {v} is not installed"));
            continue;
        };
        let current = &inst.version;
        let source = php::mirror_source(&cfg);
        match remote.get(&v) {
            // Also replaces static-php builds from Bird 0.1, and rebuilds of the
            // same version (e.g. with more extensions).
            Some(latest) if inst.outdated(latest, source) => match php::install(&cfg, &v) {
                Ok(full) => {
                    if inst.source != source {
                        ui::ok(format!(
                            "PHP {current} ({}) → {full} ({source})",
                            inst.source
                        ));
                    } else if *current == full {
                        ui::ok(format!("PHP {full}: installed the new build"));
                    } else {
                        ui::ok(format!("PHP {current} → {full}"));
                    }
                    updated.push(v);
                }
                Err(err) => {
                    failure = Some(err);
                    break;
                }
            },
            Some(_) => ui::ok(format!("PHP {current} is up to date")),
            None => ui::warn(format!("PHP {v} is not available from {}", cfg.php_mirror)),
        }
    }
    if !updated.is_empty() && control::is_running() {
        php::progress_step("Restarting PHP");
        for v in &updated {
            let _ = control::send(json!({"cmd": "restart-php", "version": v}));
        }
    }
    match failure {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

fn php_remove(version: &str) -> Result<()> {
    let version = php::require_normalized(version)?;
    let mut cfg = Config::load()?;
    if control::is_running() {
        let _ = control::send(json!({"cmd": "restart-php", "version": version}));
    }
    php::remove(&version)?;
    if cfg.php.as_deref() == Some(version.as_str()) {
        cfg.php = php::installed().last().map(|i| i.minor.clone());
        cfg.save()?;
        match &cfg.php {
            Some(v) => ui::warn(format!("global PHP was {version}; it is now {v}")),
            None => ui::warn("no PHP versions left; install one with `bird php:install 8.4`"),
        }
    }
    shim::refresh()?;
    ui::ok(format!("removed PHP {version}"));
    Ok(())
}

/// `None` for `default` (leave it to php.ini), else a size in MB.
fn parse_mb(value: &str, what: &str, allow_unlimited: bool) -> Result<Option<i64>> {
    if value == "default" {
        return Ok(None);
    }
    match value.trim().trim_end_matches(['M', 'm']).parse::<i64>() {
        Ok(-1) if allow_unlimited => Ok(Some(-1)),
        Ok(mb) if mb >= 1 => Ok(Some(mb)),
        _ => bail!(
            "{what} must be a size in MB{}, or `default`",
            if allow_unlimited {
                ", -1 for no limit"
            } else {
                ""
            }
        ),
    }
}

fn php_limits(memory: Option<&str>, upload: Option<&str>, version: Option<&str>) -> Result<()> {
    let mut cfg = Config::load()?;
    let version = version.map(php::require_normalized).transpose()?;
    if version.is_some() && memory.is_none() && upload.is_none() {
        bail!("--php sets the limits of one version; pass --memory or --upload too");
    }
    if let Some(memory) = memory {
        let mb = parse_mb(memory, "--memory", true)?;
        match (&version, mb) {
            (Some(v), Some(mb)) => {
                cfg.php_memory_mb_by_version.insert(v.clone(), mb);
            }
            (Some(v), None) => {
                cfg.php_memory_mb_by_version.remove(v);
            }
            (None, mb) => cfg.php_memory_mb = mb,
        }
    }
    if let Some(upload) = upload {
        let mb = parse_mb(upload, "--upload", false)?.map(|mb| mb as u64);
        match (&version, mb) {
            (Some(v), Some(mb)) => {
                cfg.php_upload_mb_by_version.insert(v.clone(), mb);
            }
            (Some(v), None) => {
                cfg.php_upload_mb_by_version.remove(v);
            }
            (None, mb) => cfg.php_upload_mb = mb,
        }
    }
    if memory.is_some() || upload.is_some() {
        cfg.save()?;
        php::write_managed_inis(&cfg)?;
        if control::is_running() {
            control::send(json!({"cmd": "restart-php"}))?;
        }
    }
    let mb = |v: Option<i64>| match v {
        Some(-1) => "no limit".to_string(),
        Some(mb) => format!("{mb} MB"),
        None => dim("–"),
    };
    let rows: Vec<Vec<String>> = php::installed()
        .iter()
        .map(|i| {
            let (memory, upload) = php::effective_limits(&cfg, &i.minor);
            let from = |set: bool| if set { "" } else { " (php.ini)" };
            vec![
                i.minor.clone(),
                format!(
                    "{}{}",
                    mb(memory),
                    dim(from(cfg.php_memory_mb_for(&i.minor).is_some()))
                ),
                format!(
                    "{}{}",
                    mb(upload),
                    dim(from(cfg.php_upload_mb_for(&i.minor).is_some()))
                ),
            ]
        })
        .collect();
    if rows.is_empty() {
        println!("No PHP versions installed.");
    } else {
        ui::table(&["PHP", "MEMORY LIMIT", "UPLOAD SIZE"], &rows);
    }
    Ok(())
}

fn ini(version: Option<String>, edit: bool) -> Result<()> {
    let cfg = Config::load()?;
    let version = match version {
        Some(v) => php::require_normalized(&v)?,
        None => php::resolve_for_dir(&cfg, &cwd()?)
            .map(|(v, _)| v)
            .context("no PHP version configured")?,
    };
    let path = paths().php_ini(&version);
    if !path.exists() {
        bail!("PHP {version} is not installed");
    }
    if edit {
        let status = match std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")) {
            Ok(editor) => std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("{editor} \"$1\""))
                .arg("sh")
                .arg(&path)
                .status()?,
            Err(_) if cfg!(target_os = "linux") => crate::linux::open(&path.display().to_string())?,
            Err(_) => std::process::Command::new("open")
                .arg("-t")
                .arg(&path)
                .status()?,
        };
        if status.success() && control::is_running() {
            let _ = control::send(json!({"cmd": "restart-php", "version": version}));
            ui::ok(format!(
                "PHP {version} restarts with the new settings on the next request"
            ));
        }
    } else {
        println!("{}", path.display());
    }
    Ok(())
}

fn set_tld(tld: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let Some(tld) = tld else {
        println!("{}", cfg.tld);
        return Ok(());
    };
    let tld = tld.trim_start_matches('.').to_ascii_lowercase();
    if !crate::config::is_tld(&tld) {
        bail!("the TLD must be a single label like `test`");
    }
    // Kept to undo the change if the privileged step fails: the daemon picks
    // up config.toml at once, while /etc/resolver and the trusted CA would
    // still be for the old TLD, and every site would be down.
    let old_tld = cfg.tld.clone();
    let old_ca = std::fs::read_to_string(paths().ca_cert())
        .ok()
        .zip(std::fs::read_to_string(paths().ca_key()).ok());
    cfg.tld = tld.clone();
    cfg.save()?;
    // The CA is name-constrained to the TLD, so a new TLD needs a new CA.
    let replaced = crate::tls::ensure_ca(&tld)? != crate::tls::CaStatus::Existing;
    if install::is_system_installed() {
        println!("Updating /etc/resolver and the trusted CA (needs sudo)…");
        if let Err(e) = install::sudo_system_install() {
            // It may have changed while sudo waited for the password.
            cfg = Config::load()?;
            cfg.tld = old_tld.clone();
            cfg.save()?;
            if replaced && let Some((cert, key)) = &old_ca {
                crate::tls::restore_ca(cert, key, &old_tld)?;
            }
            return Err(e.context(format!("kept .{old_tld}")));
        }
        if cfg!(target_os = "linux") && replaced {
            // Browsers on Linux use their own (per-user) certificate stores.
            crate::linux::trust_ca_in_browsers();
        }
    } else if replaced {
        ui::warn(format!(
            "made a new CA for *.{tld}; restart the daemon and run `bird install` to trust it"
        ));
    }
    sync_certificates(&cfg);
    ui::ok(format!("sites are now served as <name>.{tld}"));
    Ok(())
}

fn logs(which: Option<String>, follow: bool) -> Result<()> {
    let path = match which.as_deref() {
        None | Some("bird") | Some("daemon") => paths().daemon_log(),
        Some(v) => paths().fpm_log(&php::require_normalized(v)?),
    };
    if !Path::new(&path).exists() {
        bail!("{} does not exist yet", path.display());
    }
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new("tail");
    cmd.arg("-n").arg("100");
    if follow {
        cmd.arg("-F");
    }
    Err(cmd.arg(&path).exec()).context("could not run tail")
}
