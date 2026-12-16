//! System integration: launchd service, `/etc/resolver` and CA trust.
//!
//! `bird install` runs as the user and re-invokes itself through `sudo` for
//! the few steps that need root (`bird system-install`). Nothing privileged
//! keeps running afterwards: launchd binds ports 80/443 and hands them to
//! the daemon, which runs as the user.

use std::io::Write;
use std::net::{TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::config::Config;
use crate::paths::{paths, user_home};
use crate::ui::{self, dim};
use crate::{control, dns, linux, php, shim, tls};

pub const LABEL: &str = "dev.bird.daemon";
const RESOLVER_MARKER: &str = "# Managed by Bird";
const SYSTEM_KEYCHAIN: &str = "/Library/Keychains/System.keychain";
// By full path: `bird install` runs these as root, and sudo on macOS keeps the
// user's PATH, which starts with the user-writable ~/.bird/bin.
const LAUNCHCTL: &str = "/bin/launchctl";
const SECURITY: &str = "/usr/bin/security";

fn plist_path() -> PathBuf {
    PathBuf::from(format!("/Library/LaunchDaemons/{LABEL}.plist"))
}

fn resolver_path(tld: &str) -> PathBuf {
    PathBuf::from(format!("/etc/resolver/{tld}"))
}

pub fn is_system_installed() -> bool {
    if cfg!(target_os = "linux") {
        return linux::is_installed();
    }
    plist_path().exists()
}

fn current_user() -> Result<(String, String)> {
    let out = |args: &[&str]| -> Result<String> {
        let o = Command::new("id").args(args).output()?;
        Ok(String::from_utf8(o.stdout)?.trim().to_string())
    };
    Ok((out(&["-un"])?, out(&["-gn"])?))
}

pub fn install(user_only: bool, php_version: Option<String>) -> Result<()> {
    if crate::sys::is_root() {
        bail!("run `bird install` as your normal user; it asks for sudo when needed");
    }
    let p = paths();
    p.ensure_dirs()?;

    // A stable copy of the binary, so the service and shims survive `cargo clean`.
    let exe = std::env::current_exe()?.canonicalize()?;
    if exe != p.bird_binary() {
        let tmp = p.bird_binary().with_extension("new");
        std::fs::copy(&exe, &tmp).context("could not copy the bird binary")?;
        std::fs::rename(&tmp, p.bird_binary())?;
        ui::ok(format!("installed {}", p.bird_binary().display()));
    }

    // Existing installs are brought up to date; a fresh one just records
    // that every migration is in place.
    crate::migrate::run_for_cli()?;
    let mut cfg = Config::load()?;
    cfg.save()?;
    let ca_status = tls::ensure_ca(&cfg.tld)?;
    match ca_status {
        tls::CaStatus::Created => ui::ok(format!(
            "created a local certificate authority for *.{}",
            cfg.tld
        )),
        tls::CaStatus::Replaced => ui::ok(format!(
            "replaced the certificate authority with one limited to *.{}",
            cfg.tld
        )),
        tls::CaStatus::Existing => {}
    }
    // PHP trusts the (possibly new) CA for calls between sites.
    php::write_managed_inis(&cfg)?;

    if php::installed().is_empty() {
        let version = match php_version {
            Some(v) => php::require_normalized(&v)?,
            None => php::available(&cfg)?
                .keys()
                .max_by_key(|v| {
                    v.split('.')
                        .map(|p| p.parse::<u32>().unwrap_or(0))
                        .collect::<Vec<_>>()
                })
                .cloned()
                .context("no PHP versions available")?,
        };
        // Not fatal: the service, DNS and CA are useful without PHP too, and
        // `bird php:install` can be run later.
        match php::install(&cfg, &version) {
            Ok(full) => {
                ui::ok(format!("installed PHP {full}"));
                // Installing takes a while; don't undo what changed meanwhile.
                cfg = Config::load()?;
                cfg.php = Some(version);
                cfg.save()?;
            }
            Err(e) => ui::warn(format!("could not install PHP {version}: {e:#}")),
        }
    } else if cfg.php.is_none() {
        cfg.php = php::installed().last().map(|i| i.minor.clone());
        cfg.save()?;
    }
    shim::refresh()?;
    crate::cli::sync_certificates(&cfg);
    match crate::skill::refresh_if_installed() {
        Ok(true) => ui::ok("updated coding-agent skill"),
        Ok(false) => {}
        Err(e) => ui::warn(format!("could not update coding-agent skill: {e:#}")),
    }
    if !p.composer_phar().exists() {
        match shim::install_composer() {
            Ok(()) => ui::ok("installed Composer"),
            Err(e) => ui::warn(format!(
                "could not download Composer ({e:#}); it is fetched on first use"
            )),
        }
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p.daemon_log())?;

    if user_only {
        if ca_status == tls::CaStatus::Replaced {
            ui::warn(
                "restart the daemon and run `bird install` (without --user-only) to trust the new CA",
            );
        }
        ui::ok("user setup done; run `bird daemon --http-port 8080 --https-port 8443` to try it");
    } else {
        println!(
            "\nThe next steps need administrator rights (DNS resolver, background service, trusting the CA)."
        );
        sudo_system_install()?;
        if cfg!(target_os = "linux") {
            // Browsers on Linux use their own (per-user) certificate stores.
            linux::trust_ca_in_browsers();
        }
        wait_for_daemon();
    }
    path_hint();
    Ok(())
}

pub fn sudo_system_install() -> Result<()> {
    let (user, group) = current_user()?;
    let status = Command::new("sudo")
        .arg("/usr/bin/env")
        .arg(format!("BIRD_HOME={}", paths().home.display()))
        .arg(paths().bird_binary())
        .arg("system-install")
        .arg("--user")
        .arg(&user)
        .arg("--group")
        .arg(&group)
        .arg("--home")
        .arg(user_home())
        .status()?;
    if !status.success() {
        bail!("system setup failed");
    }
    Ok(())
}

fn wait_for_daemon() {
    for _ in 0..50 {
        if control::is_running() {
            ui::ok("bird is running");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    ui::warn(format!(
        "the daemon did not come up; check `bird logs` ({})",
        paths().daemon_log().display()
    ));
}

fn path_hint() {
    let bin = paths().bin();
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d == bin))
        .unwrap_or(false);
    if !on_path {
        println!(
            "\nFor `bird`, `php` and `composer` in your terminal, put Bird first in PATH:\n\n    {} add-to-path\n",
            paths().bird_binary().display()
        );
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn plist(user: &str, group: &str, home: &Path, cfg: &Config) -> String {
    let p = paths();
    let path_env = format!(
        "{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        p.bin().display()
    );
    let socket = |name: &str, port: u16| {
        format!(
            "        <key>{name}</key>\n        <dict>\n            <key>SockNodeName</key><string>{ip}</string>\n            \
             <key>SockServiceName</key><string>{port}</string>\n            <key>SockType</key><string>stream</string>\n            \
             <key>SockFamily</key><string>IPv4</string>\n        </dict>\n",
            ip = cfg.listen
        )
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{bin}</string>
        <string>daemon</string>
    </array>
    <key>UserName</key><string>{user}</string>
    <key>GroupName</key><string>{group}</string>
    <key>EnvironmentVariables</key>
    <dict>
        <key>BIRD_HOME</key><string>{bird_home}</string>
        <key>HOME</key><string>{home}</string>
        <key>PATH</key><string>{path_env}</string>
    </dict>
    <key>Sockets</key>
    <dict>
{http}{https}    </dict>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><true/>
    <key>ProcessType</key><string>Interactive</string>
    <key>StandardOutPath</key><string>{log}</string>
    <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
        bin = xml_escape(&p.bird_binary().display().to_string()),
        user = xml_escape(user),
        group = xml_escape(group),
        bird_home = xml_escape(&p.home.display().to_string()),
        home = xml_escape(&home.display().to_string()),
        path_env = xml_escape(&path_env),
        http = socket("http", cfg.http_port),
        https = socket("https", cfg.https_port),
        log = xml_escape(&p.daemon_log().display().to_string()),
    )
}

fn launchctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new(LAUNCHCTL).args(args).output()
}

fn service_loaded() -> bool {
    launchctl(&["print", &format!("system/{LABEL}")]).is_ok_and(|o| o.status.success())
}

/// Unloads the service and waits until launchd has really let go of it:
/// `bootout` returns before the job is gone, and a `bootstrap` in that
/// window fails with "5: Input/output error".
fn stop_service() {
    if !service_loaded() {
        return;
    }
    let _ = launchctl(&["bootout", &format!("system/{LABEL}")]);
    for _ in 0..100 {
        if !service_loaded() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Loads the service, retrying while launchd is still busy with an old job.
fn start_service(plist_file: &Path) -> Result<()> {
    let plist_file = plist_file.display().to_string();
    let mut last_error = String::new();
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(1));
        }
        let out = launchctl(&["bootstrap", "system", &plist_file])?;
        if out.status.success() || service_loaded() {
            return Ok(());
        }
        last_error = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    bail!("launchctl bootstrap failed: {last_error}")
}

/// Root part of the install. Idempotent: re-running it rewrites everything.
pub fn system_install(user: &str, group: &str, home: &Path) -> Result<()> {
    if !crate::sys::is_root() {
        bail!("system-install must run as root (use `bird install`)");
    }
    // These end up in the launchd plist or the systemd unit, one per line.
    for (what, value) in [
        ("--user", user.to_string()),
        ("--group", group.to_string()),
        ("--home", home.display().to_string()),
        ("BIRD_HOME", paths().home.display().to_string()),
    ] {
        if value.is_empty() || value.chars().any(char::is_control) {
            bail!("{what} is empty or has control characters");
        }
    }
    let cfg = Config::load()?;
    // Everything below runs as root on files in the user's ~/.bird. The CA is
    // read once and checked before anything changes; what gets trusted is a
    // private copy of exactly those bytes, not whatever the path holds later.
    let ca_pem = std::fs::read_to_string(paths().ca_cert())
        .context("could not read the CA certificate; run `bird install`")?;
    let ca_name = tls::check_ca_for_trust(&ca_pem, &cfg.tld)?;
    if cfg!(target_os = "linux") {
        return linux::system_install(user, group, home, &cfg, &ca_pem);
    }

    // DNS: /etc/resolver/<tld> → Bird's DNS server on an unprivileged port.
    std::fs::create_dir_all("/etc/resolver")?;
    if let Ok(entries) = std::fs::read_dir("/etc/resolver") {
        for e in entries.flatten() {
            let ours =
                std::fs::read_to_string(e.path()).is_ok_and(|t| t.starts_with(RESOLVER_MARKER));
            if ours && e.file_name() != cfg.tld.as_str() {
                std::fs::remove_file(e.path())?;
            }
        }
    }
    let resolver = resolver_path(&cfg.tld);
    if let Ok(existing) = std::fs::read_to_string(&resolver)
        && !existing.starts_with(RESOLVER_MARKER)
    {
        ui::warn(format!(
            "replacing {} (it belonged to another tool, e.g. Herd or Valet)",
            resolver.display()
        ));
    }
    std::fs::write(
        &resolver,
        format!(
            "{RESOLVER_MARKER}\nnameserver 127.0.0.1\nport {}\n",
            cfg.dns_port
        ),
    )?;
    ui::ok(format!("*.{} resolves via {}", cfg.tld, resolver.display()));

    // launchd: root binds the ports, the daemon runs as the user.
    let plist_file = plist_path();
    stop_service();
    std::fs::write(&plist_file, plist(user, group, home, &cfg))?;
    start_service(&plist_file)?;
    ui::ok(format!("started launchd service {LABEL}"));

    // Trust the CA for TLS in the system keychain (macOS may ask for confirmation).
    let checked = PrivateTempDir::new()?;
    let ca = checked.write("ca.pem", ca_pem.as_bytes())?;
    if ca_trusted(&ca) {
        ui::ok("certificate authority already trusted");
    } else {
        println!("Trusting Bird's certificate authority (macOS may ask you to confirm)…");
        let status = Command::new(SECURITY)
            .args([
                "add-trusted-cert",
                "-d",
                "-r",
                "trustRoot",
                "-k",
                SYSTEM_KEYCHAIN,
            ])
            .arg(&ca)
            .status()?;
        if status.success() {
            ui::ok("certificate authority trusted");
        } else {
            ui::warn("could not trust the CA; HTTPS will show certificate warnings until you do");
        }
    }
    // Drop CAs from earlier installs (other TLD, or made before name constraints).
    if let Some(current) = tls::sha1_fingerprint(&ca_pem) {
        let removed = remove_cas(&ca_name, Some(&current));
        if removed > 0 {
            ui::ok(format!(
                "removed {removed} old certificate authorit{} from the system keychain",
                if removed == 1 { "y" } else { "ies" }
            ));
        }
    }
    Ok(())
}

/// A new directory with an unpredictable name that only the current user
/// can access (mkdtemp creates it 0700), deleted again on drop.
struct PrivateTempDir(PathBuf);

impl PrivateTempDir {
    fn new() -> std::io::Result<Self> {
        let mut template = b"/tmp/bird-XXXXXXXX\0".to_vec();
        // SAFETY: template is our own writable, NUL-terminated buffer ending
        // in X's, alive for the whole call; mkdtemp only overwrites the X's.
        let ptr = unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) };
        if ptr.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        template.pop(); // trailing NUL
        let path = String::from_utf8(template).map_err(std::io::Error::other)?;
        Ok(Self(PathBuf::from(path)))
    }

    fn write(&self, name: &str, contents: &[u8]) -> std::io::Result<PathBuf> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.0.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        file.write_all(contents)?;
        Ok(path)
    }
}

impl Drop for PrivateTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Removes trust settings and keychain entries for this user's Bird CAs,
/// except the one with fingerprint `keep`. Returns how many were removed.
fn remove_cas(common_name: &str, keep: Option<&str>) -> usize {
    let Ok(out) = Command::new(SECURITY)
        .args([
            "find-certificate",
            "-a",
            "-c",
            common_name,
            "-p",
            SYSTEM_KEYCHAIN,
        ])
        .output()
    else {
        return 0;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut removed = 0;
    for block in text.split_inclusive("-----END CERTIFICATE-----\n") {
        let Some(begin) = block.find("-----BEGIN CERTIFICATE-----") else {
            continue;
        };
        let pem = &block[begin..];
        // `-c` matches substrings; only touch exact matches.
        if tls::common_name(pem).as_deref() != Some(common_name) {
            continue;
        }
        let Some(fingerprint) = tls::sha1_fingerprint(pem) else {
            continue;
        };
        if keep == Some(fingerprint.as_str()) {
            continue;
        }
        // Trust settings outlive the keychain item, so remove them explicitly.
        // This runs as root: never write to a predictable path in a shared dir.
        let written = PrivateTempDir::new().and_then(|dir| {
            let file = dir.write("old-ca.pem", pem.as_bytes())?;
            Ok((dir, file))
        });
        if let Ok((_dir, file)) = written {
            let _ = Command::new(SECURITY)
                .args(["remove-trusted-cert", "-d"])
                .arg(&file)
                .output();
        }
        let deleted = Command::new(SECURITY)
            .args(["delete-certificate", "-Z", &fingerprint, SYSTEM_KEYCHAIN])
            .output()
            .is_ok_and(|o| o.status.success());
        if deleted {
            removed += 1;
        }
    }
    removed
}

fn ca_trusted(ca: &Path) -> bool {
    Command::new(SECURITY)
        .args(["verify-cert", "-p", "ssl", "-c"])
        .arg(ca)
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn uninstall(purge: bool) -> Result<()> {
    if is_system_installed() {
        let ca_name = tls::ca_common_name();
        let mut cmd = Command::new("sudo");
        cmd.arg("/usr/bin/env")
            .arg(format!("BIRD_HOME={}", paths().home.display()))
            .arg(std::env::current_exe()?)
            .arg("system-uninstall");
        if let Some(name) = &ca_name {
            cmd.arg("--ca-name").arg(name);
        }
        if !cmd.status()?.success() {
            bail!("system uninstall failed");
        }
        if let (true, Some(name)) = (cfg!(target_os = "linux"), &ca_name) {
            linux::untrust_ca_in_browsers(name);
        }
    }
    match crate::certs::remove_link() {
        Ok(true) => ui::ok(format!("removed {}", crate::certs::valet_link().display())),
        Ok(false) => {}
        Err(e) => ui::warn(format!(
            "could not remove {}: {e}",
            crate::certs::valet_link().display()
        )),
    }
    match crate::skill::remove_links() {
        Ok(removed) => {
            for link in removed {
                ui::ok(format!("removed {}", link.display()));
            }
        }
        Err(e) => ui::warn(format!("could not remove coding-agent skill links: {e:#}")),
    }
    if purge {
        if paths().home.join("config.toml").exists() || paths().php_root().exists() {
            std::fs::remove_dir_all(&paths().home)?;
            ui::ok(format!("deleted {}", paths().home.display()));
        }
    } else {
        println!(
            "{}",
            dim(&format!(
                "kept {} (use --purge to delete it)",
                paths().home.display()
            ))
        );
    }
    Ok(())
}

pub fn system_uninstall(ca_name: Option<&str>) -> Result<()> {
    if !crate::sys::is_root() {
        bail!("system-uninstall must run as root (use `bird uninstall`)");
    }
    if cfg!(target_os = "linux") {
        return linux::system_uninstall();
    }
    stop_service();
    let _ = std::fs::remove_file(plist_path());
    ui::ok("removed launchd service");
    if let Ok(entries) = std::fs::read_dir("/etc/resolver") {
        for e in entries.flatten() {
            if std::fs::read_to_string(e.path()).is_ok_and(|t| t.starts_with(RESOLVER_MARKER)) {
                std::fs::remove_file(e.path())?;
                ui::ok(format!("removed {}", e.path().display()));
            }
        }
    }
    // As root, only ever touch certificates Bird made: the file and the name
    // both come from the user's side.
    let ours = |name: &str| name.starts_with(tls::CA_NAME_PREFIX);
    if let Ok(pem) = std::fs::read_to_string(paths().ca_cert())
        && tls::common_name(&pem).is_some_and(|name| ours(&name))
        && let Ok(dir) = PrivateTempDir::new()
        && let Ok(ca) = dir.write("ca.pem", pem.as_bytes())
    {
        let _ = Command::new(SECURITY)
            .args(["remove-trusted-cert", "-d"])
            .arg(&ca)
            .status();
    }
    match ca_name {
        Some(name) if !ours(name) => ui::warn(format!(
            "not removing {name:?} from the system keychain: it is not one of Bird's certificate authorities"
        )),
        Some(name) if remove_cas(name, None) > 0 => {
            ui::ok("removed the certificate authority from the system keychain");
        }
        _ => {}
    }
    Ok(())
}

pub fn start() -> Result<()> {
    if !is_system_installed() {
        bail!(
            "Bird is not installed as a service. Run `bird install` (or `bird daemon` in the foreground)"
        );
    }
    if cfg!(target_os = "linux") {
        linux::start()?;
        wait_for_daemon();
        return Ok(());
    }
    // Right after `bird stop`, launchd may still be unloading the old job and
    // bootstrap fails with "5: Input/output error"; retry for a few seconds.
    for attempt in 0..5 {
        if service_loaded() {
            break;
        }
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(1));
        }
        let _ = Command::new("sudo")
            .args([LAUNCHCTL, "bootstrap", "system"])
            .arg(plist_path())
            .status()?;
    }
    if !service_loaded() && !control::is_running() {
        bail!("could not start the service");
    }
    wait_for_daemon();
    Ok(())
}

/// Whether the daemon answering on this BIRD_HOME's control socket runs as
/// the installed service (launchd or systemd), not `bird daemon` by hand.
/// `None` when no daemon answers.
pub fn running_as_service() -> Option<bool> {
    let status = control::send(serde_json::json!({"cmd": "status"})).ok()?;
    // Daemons from before the `service` field reported `launchd`; even older
    // ones neither: assume the service if it is installed.
    Some(
        status["service"]
            .as_bool()
            .or_else(|| status["launchd"].as_bool())
            .unwrap_or_else(is_system_installed),
    )
}

pub fn stop() -> Result<()> {
    // A foreground daemon (`bird daemon`) is stopped directly, even when the
    // service is installed too; only the service needs launchctl/systemctl.
    match running_as_service() {
        Some(false) => {
            control::send(serde_json::json!({"cmd": "shutdown"}))?;
            ui::ok("stopped the foreground daemon");
            return Ok(());
        }
        None if !is_system_installed() => bail!("Bird is not running"),
        _ => {}
    }
    if cfg!(target_os = "linux") {
        return linux::stop();
    }
    let status = Command::new("sudo")
        .args([LAUNCHCTL, "bootout", &format!("system/{LABEL}")])
        .status()?;
    if !status.success() {
        bail!("could not stop the service (is it running?)");
    }
    // bootout returns before launchd has let go of the job.
    for _ in 0..100 {
        if !service_loaded() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    ui::ok("bird stopped");
    Ok(())
}

// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Outcome {
    Ok,
    Warning,
    Problem,
}

/// What Bird.app's button next to a problem does.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Fix {
    /// `bird add-to-path`
    AddToPath,
    /// Choose or install a PHP version
    Php,
    /// Start the service
    Start,
    /// `bird restart --daemon`
    Restart,
    /// `bird install`, which asks for a password in the terminal
    Install,
}

#[derive(Serialize)]
struct Check {
    outcome: Outcome,
    title: String,
    /// What to do about it.
    advice: Option<String>,
    fix: Option<Fix>,
}

impl Check {
    /// `text` is a title, or a title and advice with a dash between them.
    fn new(outcome: Outcome, text: String, fix: Option<Fix>) -> Check {
        let (title, advice) = match text.split_once(" — ") {
            Some((title, advice)) => (title.into(), Some(advice.into())),
            None => (text, None),
        };
        Check {
            outcome,
            title,
            advice,
            fix,
        }
    }

    fn print(&self) {
        let text = match &self.advice {
            Some(advice) => format!("{} — {advice}", self.title),
            None => self.title.clone(),
        };
        match self.outcome {
            Outcome::Ok => ui::ok(text),
            Outcome::Warning => ui::warn(text),
            Outcome::Problem => ui::fail(text),
        }
    }
}

/// `bird doctor`. With `json`, PATH is that of a new terminal: the app that
/// asks was not started from one, so its own says nothing.
pub fn doctor(json: bool) -> Result<()> {
    let checks = checks(json)?;
    if json {
        println!("{}", serde_json::to_string(&checks)?);
        return Ok(());
    }
    for check in &checks {
        check.print();
    }
    println!();
    match checks
        .iter()
        .filter(|c| c.outcome == Outcome::Problem)
        .count()
    {
        0 => ui::ok("all good"),
        problems => println!("{problems} problem(s) found"),
    }
    std::io::stdout().flush().ok();
    Ok(())
}

fn checks(new_terminal: bool) -> Result<Vec<Check>> {
    let mut cfg = Config::load()?;
    // The daemon may listen on other ports than configured (`bird daemon --http-port`).
    let status = control::send(serde_json::json!({"cmd": "status"})).ok();
    if let Some(s) = &status {
        let port = |key: &str, default: u16| s[key].as_u64().map_or(default, |p| p as u16);
        cfg.http_port = port("http_port", cfg.http_port);
        cfg.https_port = port("https_port", cfg.https_port);
    }
    let mut checks = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut check = |ok: bool, good: String, bad: String, fix: Option<Fix>| {
        checks.push(if ok {
            Check::new(Outcome::Ok, good, None)
        } else {
            Check::new(Outcome::Problem, bad, fix)
        });
    };

    let installed = php::installed();
    check(
        !installed.is_empty(),
        format!(
            "PHP installed: {}",
            installed
                .iter()
                .map(|i| i.version.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        "no PHP installed — run `bird php:install 8.4`".into(),
        Some(Fix::Php),
    );
    match &cfg.php {
        Some(v) => check(
            php::is_installed(v),
            format!("global PHP {v}"),
            format!("global PHP {v} is not installed — run `bird use {v}`"),
            Some(Fix::Php),
        ),
        None => check(
            false,
            String::new(),
            "no global PHP version — run `bird use 8.4`".into(),
            Some(Fix::Php),
        ),
    }

    let found = if new_terminal {
        crate::shell::which_php()
    } else {
        Command::new("sh")
            .args(["-c", "command -v php"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .map_err(Into::into)
    };
    match found {
        Ok(php) => check(
            Path::new(&php) == paths().bin().join("php"),
            format!("`php` on PATH is Bird's ({php})"),
            if php.is_empty() {
                format!("`php` is not on PATH — {}", crate::shell::advice())
            } else {
                format!(
                    "`php` on PATH is {php}, not Bird's — {}",
                    crate::shell::advice()
                )
            },
            Some(Fix::AddToPath),
        ),
        Err(e) => check(
            false,
            String::new(),
            format!("could not see which `php` your terminal uses — {e:#}"),
            None,
        ),
    }

    let daemon = status.is_some();
    check(
        daemon,
        "daemon running".into(),
        "daemon not running — `bird start` or `bird install`".into(),
        Some(if is_system_installed() {
            Fix::Start
        } else {
            Fix::Install
        }),
    );

    if cfg!(target_os = "linux") {
        let (ok, detail) = linux::dns_configured(&cfg);
        check(ok, detail.clone(), detail, Some(Fix::Install));
        if linux::unit_logs_as_root() {
            check(
                false,
                String::new(),
                "the systemd service is from an older Bird and lets root open the log file in ~/.bird — run `bird install` to update it".into(),
                Some(Fix::Install),
            );
        }
    } else {
        let resolver = std::fs::read_to_string(resolver_path(&cfg.tld)).unwrap_or_default();
        check(
            resolver.starts_with(RESOLVER_MARKER)
                && resolver.contains(&format!("port {}", cfg.dns_port)),
            format!("/etc/resolver/{} points to Bird", cfg.tld),
            if resolver.is_empty() {
                format!("/etc/resolver/{} is missing — run `bird install`", cfg.tld)
            } else {
                format!(
                    "/etc/resolver/{} belongs to another tool (Herd/Valet?) — run `bird install`",
                    cfg.tld
                )
            },
            Some(Fix::Install),
        );
    }

    if daemon {
        check(
            dns_works(&cfg),
            format!(
                "DNS answers for *.{} on 127.0.0.1:{}",
                cfg.tld, cfg.dns_port
            ),
            format!("no DNS answer on 127.0.0.1:{}", cfg.dns_port),
            Some(Fix::Restart),
        );
        for (name, port) in [("HTTP", cfg.http_port), ("HTTPS", cfg.https_port)] {
            let up =
                TcpStream::connect_timeout(&(cfg.listen, port).into(), Duration::from_millis(500))
                    .is_ok();
            check(
                up,
                format!("{name} listening on {}:{port}", cfg.listen),
                format!("nothing listening on {}:{port}", cfg.listen),
                Some(Fix::Restart),
            );
        }
    }

    let trusted = if cfg!(target_os = "linux") {
        linux::ca_trusted()
    } else {
        ca_trusted(&paths().ca_cert())
    };
    check(
        paths().ca_cert().exists() && trusted,
        "certificate authority trusted".into(),
        "certificate authority not trusted — run `bird install`".into(),
        Some(Fix::Install),
    );

    // The daemon writes the link and the files when it starts; if it doesn't
    // run, that is the problem to fix.
    let rewrite = daemon.then_some(Fix::Restart);
    // laravel-vite-plugin's detectTls/valetTls (see certs.rs).
    let link = crate::certs::valet_link();
    match crate::certs::link_state() {
        crate::certs::Link::Bird => {
            let certificates = paths().valet_dir().join("Certificates");
            let missing: Vec<String> = crate::certs::domains(&cfg)
                .into_iter()
                .filter(|d| {
                    !certificates.join(format!("{d}.crt")).is_file()
                        || !certificates.join(format!("{d}.key")).is_file()
                })
                .collect();
            check(
                missing.is_empty(),
                format!("certificates for Vite in {}/Certificates", link.display()),
                format!(
                    "no certificate files for Vite yet for {} — the daemon writes them",
                    missing.join(", ")
                ),
                rewrite,
            );
        }
        crate::certs::Link::Missing => check(
            false,
            String::new(),
            format!(
                "{} is missing, so Vite's detectTls can't find Bird's certificates — start the daemon",
                link.display()
            ),
            rewrite,
        ),
        crate::certs::Link::Other => warnings.push(format!(
            "{} belongs to another tool (Valet?); Vite's detectTls uses its certificates, not Bird's",
            link.display()
        )),
    }
    if cfg!(target_os = "macos") && crate::certs::herd_config_dir().exists() {
        warnings.push(format!(
            "{} exists, so Vite's detectTls reads Herd's certificates, not Bird's",
            crate::certs::herd_config_dir().display()
        ));
    }

    // Only a running Herd competes for ports 80/443 and /etc/resolver.
    let herd_running = Command::new("pgrep")
        .args(["-x", "Herd"])
        .output()
        .is_ok_and(|o| o.status.success());
    if herd_running {
        warnings.push(
            "Laravel Herd is running — quit it so it doesn't compete for ports 80/443 and /etc/resolver"
                .into(),
        );
    }
    checks.extend(
        warnings
            .into_iter()
            .map(|text| Check::new(Outcome::Warning, text, None)),
    );
    Ok(checks)
}

fn dns_works(cfg: &Config) -> bool {
    let Ok(sock) = UdpSocket::bind("127.0.0.1:0") else {
        return false;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in ["bird-doctor", cfg.tld.as_str()] {
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    if sock.send_to(&q, ("127.0.0.1", cfg.dns_port)).is_err() {
        return false;
    }
    let mut buf = [0u8; 512];
    match sock.recv(&mut buf) {
        Ok(n) => {
            dns::answer(&q, &cfg.tld, cfg.listen).is_some_and(|expected| buf[..n] == expected[..])
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_temp_dir_is_owner_only_and_cleaned_up() {
        use std::os::unix::fs::PermissionsExt;
        let dir = PrivateTempDir::new().unwrap();
        let root = dir.0.clone();
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let file = dir.write("x.pem", b"hello").unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(dir.write("x.pem", b"again").is_err(), "must not overwrite");
        assert_ne!(PrivateTempDir::new().unwrap().0, root, "names must differ");
        drop(dir);
        assert!(!root.exists());
    }

    #[test]
    fn launchd_plist_is_valid() {
        let cfg = Config::default();
        let xml = plist("someone", "staff", Path::new("/Users/some & one"), &cfg);
        assert!(xml.contains("<string>/Users/some &amp; one</string>"));
        assert!(xml.contains("<key>SockServiceName</key><string>443</string>"));
        let file = std::env::temp_dir().join(format!("bird-plist-{}.plist", std::process::id()));
        std::fs::write(&file, xml).unwrap();
        if Path::new("/usr/bin/plutil").exists() {
            let out = Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(&file)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
        }
        std::fs::remove_file(file).ok();
    }
}
