//! `bird share`: a site on the internet through a Cloudflare tunnel.
//!
//! By default this opens a Cloudflare quick tunnel (needs no account, gets a
//! random https://….trycloudflare.com address). Power users who run
//! `bird share:login <domain>` get an instant named tunnel on their own
//! Cloudflare domain (`https://<site>.<domain>`), sharing one `cloudflared`
//! process across all currently shared sites and rejecting unshared hostnames
//! with 404.
//!
//! `cloudflared` reaches Bird over a Unix socket made for the tunnel, and the
//! app sees the public address and visitor IP while Xdebug stays off (see
//! `server::handle_shared`).

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::net::{UdpSocket, UnixListener};
use tokio::process::{Child, ChildStderr, Command};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::daemon::State;
use crate::paths::paths;
use crate::server;

/// How long cloudflared may take to get an address and connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the CLI waits for the daemon's answer: longer than that.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(45);
/// Where Bird itself answers on a shared site, to see that its address works
/// (see `reaches_bird`).
pub const PROBE_PATH: &str = "/.well-known/bird-share";
pub const PROBE_HEADER: &str = "x-bird-share";

#[derive(Debug, Clone, serde::Serialize)]
pub struct TunnelStatus {
    /// Name of the shared site or proxy, without the TLD.
    pub site: String,
    pub url: String,
    /// Who gets in after a one-time code by email; empty: anyone.
    pub mail: Vec<String>,
    /// Whether the address works: instant for named tunnels, seconds to
    /// minutes for quick tunnels.
    pub ready: bool,
}

/// A shared tunnel whose `cloudflared` process exited unexpectedly (not via
/// `bird unshare`). Each unexpected exit gets a monotonic `id` so the UI alerts
/// once per drop without false positives when the user unshares from the CLI.
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct DroppedTunnel {
    pub id: u64,
    pub site: String,
}

struct Tunnel {
    id: u32,
    url: String,
    mail: Vec<String>,
    ready: Arc<AtomicBool>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

struct NamedSite {
    host: String,
    ready: Arc<AtomicBool>,
    pending: PathBuf,
    _probe: AbortOnDrop,
}

impl Drop for NamedSite {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.pending);
    }
}

struct NamedTunnel {
    id: u32,
    tunnel_id: String,
    domain: String,
    sites: Arc<Mutex<BTreeMap<String, NamedSite>>>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

#[derive(Default)]
pub struct Tunnels {
    open: Mutex<BTreeMap<String, Tunnel>>,
    named: Mutex<Option<NamedTunnel>>,
    /// Sites whose tunnel exited unexpectedly, mapped to a monotonic drop ID.
    dropped: Mutex<BTreeMap<String, u64>>,
    /// Held while a tunnel opens or closes, so asking twice doesn't race.
    opening: tokio::sync::Mutex<()>,
    last_id: AtomicU32,
    last_drop_id: AtomicU64,
}

impl Tunnels {
    /// The tunnel of `site`, opened if it has none. When logged in with
    /// `bird share:login`, uses the named tunnel unless `quick` is set or
    /// `mail` is non-empty (`--allowed-mail` only exists on quick tunnels).
    pub async fn open(
        &self,
        state: &Arc<State>,
        site: &str,
        mail: Vec<String>,
        replace: bool,
        quick: bool,
    ) -> Result<TunnelStatus> {
        let _opening = self.opening.lock().await;
        self.clear_dropped(Some(site));
        let named_cfg = (!quick && mail.is_empty()).then(|| {
            let cfg = state.config();
            match (&cfg.share_domain, &cfg.share_tunnel) {
                (Some(domain), Some(tunnel_id)) if paths().tunnel_credentials().is_file() => {
                    Some((domain.clone(), tunnel_id.clone()))
                }
                _ => None,
            }
        });
        let named_cfg = named_cfg.flatten();

        if let Some((domain, tunnel_id)) = named_cfg {
            // If currently shared as a quick tunnel, close that first.
            let was_quick = self.open.lock().unwrap().contains_key(site);
            if was_quick {
                self.close_quick_now(Some(site)).await;
            }
            return self.open_named(state, site, &domain, &tunnel_id).await;
        }

        // Quick tunnel path: if currently shared on the named tunnel, close that first.
        let was_named = self
            .named
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|n| n.sites.lock().unwrap().contains_key(site));
        if was_named {
            self.close_named_site_now(site).await;
        }

        let current = self.quick_status(site);
        if let Some(current) = current {
            if !replace || current.mail == mail {
                return Ok(current);
            }
            self.close_quick_now(Some(site)).await;
        }
        let id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        let files = Files::create(id, None)?;
        let listener = UnixListener::bind(&files.socket)
            .with_context(|| format!("could not bind {}", files.socket.display()))?;
        let server = AbortOnDrop(tokio::spawn(serve(listener, state.clone(), site.into())));
        let (child, log, host) = connect(&files.config, &mail).await?;
        std::fs::write(&files.pending, "")?;
        let ready = Arc::new(AtomicBool::new(false));

        let url = format!("https://{host}");
        tracing::info!("sharing {site} at {url}");
        let (stop, stopped) = oneshot::channel();
        // Locked until the tunnel is in the map: its task takes it out again
        // when cloudflared exits, which may be at once.
        let mut open = self.open.lock().unwrap();
        let task = tokio::spawn(supervise(
            state.clone(),
            site.to_string(),
            id,
            (child, log),
            stopped,
            (host, ready.clone()),
            (server, files),
        ));
        open.insert(
            site.to_string(),
            Tunnel {
                id,
                url: url.clone(),
                mail: mail.clone(),
                ready: ready.clone(),
                stop,
                task,
            },
        );
        Ok(TunnelStatus {
            site: site.to_string(),
            url,
            mail,
            ready: false,
        })
    }

    async fn open_named(
        &self,
        state: &Arc<State>,
        site: &str,
        domain: &str,
        tunnel_id: &str,
    ) -> Result<TunnelStatus> {
        let host = format!("{}.{domain}", share_label(site));
        let url = format!("https://{host}");

        // If a named tunnel is already running for a different tunnel_id/domain, restart it.
        let restart = self
            .named
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|n| n.tunnel_id != tunnel_id || n.domain != domain);
        if restart {
            self.close_named_now().await;
        }

        // Return existing entry if already shared on this named tunnel.
        if let Some(existing) = self.named.lock().unwrap().as_ref().and_then(|n| {
            let sites = n.sites.lock().unwrap();
            sites.get(site).map(|s| TunnelStatus {
                site: site.to_string(),
                url: format!("https://{}", s.host),
                mail: Vec::new(),
                ready: s.ready.load(Ordering::Relaxed),
            })
        }) {
            return Ok(existing);
        }

        // Prevent two different sites from claiming the same subdomain label.
        if let Some(other) = self.named.lock().unwrap().as_ref().and_then(|n| {
            let sites = n.sites.lock().unwrap();
            sites
                .iter()
                .find(|(name, s)| name.as_str() != site && s.host == host)
                .map(|(name, _)| name.clone())
        }) {
            bail!("{host} is already shared for site {other}; run `bird unshare {other}` first");
        }

        // Start the shared named-tunnel cloudflared process if not running yet.
        if self.named.lock().unwrap().is_none() {
            let id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
            let creds = paths().tunnel_credentials();
            let files = Files::create(id, Some((tunnel_id, &creds)))?;
            let listener = UnixListener::bind(&files.socket)
                .with_context(|| format!("could not bind {}", files.socket.display()))?;
            let sites: Arc<Mutex<BTreeMap<String, NamedSite>>> =
                Arc::new(Mutex::new(BTreeMap::new()));
            let server = AbortOnDrop(tokio::spawn(serve_named(
                listener,
                state.clone(),
                sites.clone(),
            )));
            let (child, log) = connect_named(&files.config, tunnel_id).await?;
            let (stop, stopped) = oneshot::channel();
            let mut guard = self.named.lock().unwrap();
            let task = tokio::spawn(supervise_named(
                state.clone(),
                id,
                (child, log),
                stopped,
                (server, files),
            ));
            *guard = Some(NamedTunnel {
                id,
                tunnel_id: tunnel_id.to_string(),
                domain: domain.to_string(),
                sites,
                stop,
                task,
            });
        }

        let marker_id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        let pending = paths()
            .run()
            .join(format!("t{}-{marker_id}.new", std::process::id()));
        let _ = std::fs::write(&pending, "");
        let ready = Arc::new(AtomicBool::new(false));
        let probe_host = host.clone();
        let probe_ready = ready.clone();
        let probe_pending = pending.clone();
        let probe = AbortOnDrop(tokio::spawn(async move {
            wait_until_reachable_named(&probe_host).await;
            probe_ready.store(true, Ordering::Relaxed);
            tracing::info!("{probe_host} works now");
            let _ = std::fs::remove_file(&probe_pending);
        }));

        tracing::info!("sharing {site} at {url}");
        if let Some(named) = self.named.lock().unwrap().as_ref() {
            named.sites.lock().unwrap().insert(
                site.to_string(),
                NamedSite {
                    host,
                    ready,
                    pending,
                    _probe: probe,
                },
            );
        }

        Ok(TunnelStatus {
            site: site.to_string(),
            url,
            mail: Vec::new(),
            ready: false,
        })
    }

    /// Closes the tunnel of one site, or all of them; returns the sites.
    pub async fn close(&self, site: Option<&str>) -> Vec<String> {
        // One that is opening right now is closed too.
        let _opening = self.opening.lock().await;
        self.clear_dropped(site);
        match site {
            Some(site) => {
                let mut closed = self.close_quick_now(Some(site)).await;
                if self.close_named_site_now(site).await {
                    closed.push(site.to_string());
                }
                closed
            }
            None => {
                let mut closed = self.close_quick_now(None).await;
                closed.extend(self.close_named_now().await);
                closed.sort();
                closed
            }
        }
    }

    /// Closes only the named tunnel (used by `bird share:logout`), leaving
    /// quick tunnels alone.
    pub async fn close_named(&self) -> Vec<String> {
        let _opening = self.opening.lock().await;
        let closed = self.close_named_now().await;
        for site in &closed {
            self.clear_dropped(Some(site));
        }
        closed
    }

    async fn close_quick_now(&self, site: Option<&str>) -> Vec<String> {
        let closing: Vec<(String, Tunnel)> = {
            let mut open = self.open.lock().unwrap();
            match site {
                Some(site) => open.remove_entry(site).into_iter().collect(),
                None => std::mem::take(&mut *open).into_iter().collect(),
            }
        };
        let mut closed = Vec::new();
        for (site, tunnel) in closing {
            let _ = tunnel.stop.send(());
            let _ = tunnel.task.await;
            tracing::info!("stopped sharing {site}");
            closed.push(site);
        }
        closed
    }

    async fn close_named_site_now(&self, site: &str) -> bool {
        let (removed, stop_tunnel) = {
            let mut guard = self.named.lock().unwrap();
            let Some(named) = guard.as_ref() else {
                return false;
            };
            let mut sites = named.sites.lock().unwrap();
            let removed = sites.remove(site).is_some();
            let empty = sites.is_empty();
            drop(sites);
            let taken = if removed && empty { guard.take() } else { None };
            (removed, taken)
        };
        if let Some(tunnel) = stop_tunnel {
            let _ = tunnel.stop.send(());
            let _ = tunnel.task.await;
        }
        if removed {
            tracing::info!("stopped sharing {site}");
        }
        removed
    }

    async fn close_named_now(&self) -> Vec<String> {
        let taken = self.named.lock().unwrap().take();
        let Some(tunnel) = taken else {
            return Vec::new();
        };
        let sites: Vec<String> = {
            let mut map = tunnel.sites.lock().unwrap();
            std::mem::take(&mut *map).into_keys().collect()
        };
        let _ = tunnel.stop.send(());
        let _ = tunnel.task.await;
        for site in &sites {
            tracing::info!("stopped sharing {site}");
        }
        sites
    }

    fn quick_status(&self, site: &str) -> Option<TunnelStatus> {
        let open = self.open.lock().unwrap();
        open.get(site).map(|t| TunnelStatus {
            site: site.to_string(),
            url: t.url.clone(),
            mail: t.mail.clone(),
            ready: t.ready.load(Ordering::Relaxed),
        })
    }

    pub fn status(&self) -> Vec<TunnelStatus> {
        let mut out: Vec<TunnelStatus> = {
            let open = self.open.lock().unwrap();
            open.iter()
                .map(|(site, t)| TunnelStatus {
                    site: site.clone(),
                    url: t.url.clone(),
                    mail: t.mail.clone(),
                    ready: t.ready.load(Ordering::Relaxed),
                })
                .collect()
        };
        if let Some(named) = self.named.lock().unwrap().as_ref() {
            let sites = named.sites.lock().unwrap();
            for (site, s) in sites.iter() {
                out.push(TunnelStatus {
                    site: site.clone(),
                    url: format!("https://{}", s.host),
                    mail: Vec::new(),
                    ready: s.ready.load(Ordering::Relaxed),
                });
            }
        }
        out.sort_by(|a, b| a.site.cmp(&b.site));
        out
    }

    pub fn dropped(&self) -> Vec<DroppedTunnel> {
        self.dropped
            .lock()
            .unwrap()
            .iter()
            .map(|(site, &id)| DroppedTunnel {
                id,
                site: site.clone(),
            })
            .collect()
    }

    fn record_dropped(&self, site: &str) {
        let id = self.last_drop_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.dropped.lock().unwrap().insert(site.to_string(), id);
    }

    fn clear_dropped(&self, site: Option<&str>) {
        let mut dropped = self.dropped.lock().unwrap();
        match site {
            Some(site) => {
                dropped.remove(site);
            }
            None => dropped.clear(),
        }
    }

    /// Forgets a tunnel whose cloudflared is gone, unless the site has been
    /// shared again since.
    fn forget(&self, site: &str, id: u32) {
        let removed = {
            let mut open = self.open.lock().unwrap();
            if open.get(site).is_some_and(|t| t.id == id) {
                open.remove(site).is_some()
            } else {
                false
            }
        };
        if removed {
            self.record_dropped(site);
        }
    }

    fn forget_named(&self, id: u32) {
        let taken = {
            let mut named = self.named.lock().unwrap();
            if named.as_ref().is_some_and(|n| n.id == id) {
                named.take()
            } else {
                None
            }
        };
        if let Some(tunnel) = taken {
            let sites: Vec<String> = tunnel.sites.lock().unwrap().keys().cloned().collect();
            for site in sites {
                self.record_dropped(&site);
            }
        }
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The socket and cloudflared config of one tunnel, removed with it. The app
/// watches their directory, so it sees tunnels come and go.
struct Files {
    socket: PathBuf,
    config: PathBuf,
    /// There until the address works, so that the app sees that change.
    pending: PathBuf,
}

impl Files {
    fn create(id: u32, named: Option<(&str, &Path)>) -> Result<Self> {
        // Named after this process too: a cloudflared that outlived a crashed
        // daemon must not find its way to a site shared later.
        let name = format!("t{}-{id}", std::process::id());
        let files = Self {
            socket: paths().run().join(format!("{name}.sock")),
            config: paths().run().join(format!("{name}.yml")),
            pending: paths().run().join(format!("{name}.new")),
        };
        let _ = std::fs::remove_file(&files.socket);
        let yaml = match named {
            Some((tunnel_id, creds)) => named_config(tunnel_id, creds, &files.socket)?,
            None => config(&files.socket)?,
        };
        std::fs::write(&files.config, yaml)?;
        Ok(files)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_file(&self.config);
        let _ = std::fs::remove_file(&self.pending);
    }
}

/// cloudflared only takes a Unix socket for a quick tunnel from a config
/// file. Having one also keeps it from reading ~/.cloudflared/config.yml,
/// which belongs to the user's own tunnels.
fn config(socket: &Path) -> Result<String> {
    // JSON strings are YAML strings, so any path is quoted right.
    let service = serde_json::to_string(&format!("unix:{}", socket.display()))?;
    Ok(format!("ingress:\n  - service: {service}\n"))
}

fn named_config(tunnel_id: &str, credentials: &Path, socket: &Path) -> Result<String> {
    let tunnel = serde_json::to_string(tunnel_id)?;
    let creds = serde_json::to_string(&credentials.display().to_string())?;
    let service = serde_json::to_string(&format!("unix:{}", socket.display()))?;
    Ok(format!(
        "tunnel: {tunnel}\ncredentials-file: {creds}\ningress:\n  - service: {service}\n"
    ))
}

/// Removes what a daemon that was killed left behind.
pub fn clean_up() {
    let Ok(entries) = std::fs::read_dir(paths().run()) else {
        return;
    };
    for entry in entries.flatten() {
        if is_tunnel_file(&entry.file_name().to_string_lossy()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `t<pid>-<id>.sock`, `.yml` or `.new`
fn is_tunnel_file(name: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix('t')
        .and_then(|n| n.rsplit_once('.'))
        .filter(|(_, kind)| matches!(*kind, "sock" | "yml" | "new"))
        .and_then(|(n, _)| n.split_once('-'))
        .is_some_and(|(pid, id)| number(pid) && number(id))
}

async fn serve(listener: UnixListener, state: Arc<State>, site: Arc<str>) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!("tunnel accept: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let (state, site) = (state.clone(), site.clone());
        tokio::spawn(async move {
            let service =
                service_fn(move |req| server::handle_shared(state.clone(), site.clone(), req));
            let mut builder = auto::Builder::new(TokioExecutor::new());
            builder.http1().timer(TokioTimer::new());
            if let Err(e) = builder
                .serve_connection_with_upgrades(TokioIo::new(stream), service)
                .await
            {
                tracing::debug!("tunnel connection: {e}");
            }
        });
    }
}

async fn serve_named(
    listener: UnixListener,
    state: Arc<State>,
    sites: Arc<Mutex<BTreeMap<String, NamedSite>>>,
) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!("named tunnel accept: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let (state, sites) = (state.clone(), sites.clone());
        tokio::spawn(async move {
            let service = service_fn(move |req| {
                let state = state.clone();
                let sites = sites.clone();
                async move {
                    let host = host_without_port(server::request_host(&req).as_deref());
                    let matched: Option<Arc<str>> = host.and_then(|h| {
                        let map = sites.lock().unwrap();
                        map.iter()
                            .find(|(_, s)| s.host == h)
                            .map(|(name, _)| Arc::from(name.as_str()))
                    });
                    match matched {
                        Some(site) => server::handle_shared(state, site, req).await,
                        None => Ok(server::not_found_shared()),
                    }
                }
            });
            let mut builder = auto::Builder::new(TokioExecutor::new());
            builder.http1().timer(TokioTimer::new());
            if let Err(e) = builder
                .serve_connection_with_upgrades(TokioIo::new(stream), service)
                .await
            {
                tracing::debug!("named tunnel connection: {e}");
            }
        });
    }
}

fn host_without_port(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let host = raw.split(':').next().unwrap_or(raw).trim_end_matches('.');
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

type Log = Lines<BufReader<ChildStderr>>;

fn cloudflared_missing(e: std::io::Error) -> anyhow::Error {
    match e.kind() {
        std::io::ErrorKind::NotFound => anyhow::anyhow!(
            "sharing needs cloudflared, which is not installed — {}",
            if cfg!(target_os = "macos") {
                "run `brew install cloudflared`"
            } else {
                "see https://github.com/cloudflare/cloudflared/releases"
            }
        ),
        _ => anyhow::anyhow!("could not start cloudflared: {e}"),
    }
}

fn clean_tunnel_env(command: &mut Command) {
    // Every option can also come from a TUNNEL_… variable; only ours count.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TUNNEL_") {
            command.env_remove(name);
        }
    }
}

fn clean_tunnel_env_std(command: &mut std::process::Command) {
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TUNNEL_") {
            command.env_remove(name);
        }
    }
}

/// Starts cloudflared for a quick tunnel and waits until it is connected;
/// returns the public hostname it was given.
async fn connect(config: &Path, mail: &[String]) -> Result<(Child, Log, String)> {
    let mut command = Command::new("cloudflared");
    clean_tunnel_env(&mut command);
    // See fpm.rs: cloudflared must not get the capability to bind ports.
    #[cfg(target_os = "linux")]
    // SAFETY: the closure only makes system calls (no allocation, no locks),
    // so it is safe between fork and exec.
    unsafe {
        command.pre_exec(crate::sys::drop_capabilities);
    }
    let mut child = command
        .args(["tunnel", "--config"])
        .arg(config)
        // Asks for a quick tunnel. The config says where it leads; should a
        // cloudflared ever prefer this, nothing answers there.
        .args(["--url", "http://127.0.0.1:1"])
        .args(["--no-autoupdate", "--metrics", "127.0.0.1:0"])
        .args(["--grace-period", "1s"])
        .args(mail.iter().map(|m| format!("--allowed-mail={m}")))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(cloudflared_missing)?;
    let mut log = BufReader::new(child.stderr.take().context("no stderr")?).lines();

    let mut host = None;
    let mut protected = false;
    let mut problem = String::new();
    let connected = tokio::time::timeout(CONNECT_TIMEOUT, async {
        while let Ok(Some(line)) = log.next_line().await {
            tracing::debug!("cloudflared: {line}");
            if host.is_none() {
                host = quick_tunnel_host(&line);
            }
            protected |= is_protected(&line);
            if line.contains("Registered tunnel connection") {
                return true;
            }
            if !line.contains(" INF ") && !line.trim().is_empty() {
                problem = line;
            }
        }
        false
    })
    .await;
    if problem.contains("not defined") && problem.contains("allowed-mail") {
        bail!(
            "this cloudflared is too old to let in only some email addresses (2026.9.2 is the \
             first that can) — update it, e.g. `brew upgrade cloudflared`"
        );
    }
    match (connected, host) {
        // Never hand out an open address for a site that was to be protected.
        (Ok(true), Some(_)) if !mail.is_empty() && !protected => {
            bail!("cloudflared did not say that the tunnel is protected, so it was closed")
        }
        (Ok(true), Some(host)) => Ok((child, log, host)),
        (Ok(_), _) if is_rate_limit(&problem) => bail!(
            "Cloudflare gives out no more tunnels right now: too many were asked for. Wait some \
             minutes and try again"
        ),
        (Ok(_), _) => bail!("cloudflared could not open a tunnel: {problem}"),
        (Err(_), _) => bail!(
            "cloudflared did not connect within {} s. {problem}",
            CONNECT_TIMEOUT.as_secs()
        ),
    }
}

/// Starts cloudflared for the user's named tunnel and waits until it registers
/// a connection with Cloudflare's edge.
async fn connect_named(config: &Path, tunnel_id: &str) -> Result<(Child, Log)> {
    let mut command = Command::new("cloudflared");
    clean_tunnel_env(&mut command);
    #[cfg(target_os = "linux")]
    // SAFETY: the closure only makes system calls (no allocation, no locks),
    // so it is safe between fork and exec.
    unsafe {
        command.pre_exec(crate::sys::drop_capabilities);
    }
    let mut child = command
        .args(["tunnel", "--config"])
        .arg(config)
        .args(["--no-autoupdate", "--metrics", "127.0.0.1:0"])
        .args(["--grace-period", "1s", "run", tunnel_id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(cloudflared_missing)?;
    let mut log = BufReader::new(child.stderr.take().context("no stderr")?).lines();

    let mut problem = String::new();
    let connected = tokio::time::timeout(CONNECT_TIMEOUT, async {
        while let Ok(Some(line)) = log.next_line().await {
            tracing::debug!("cloudflared: {line}");
            if line.contains("Registered tunnel connection") {
                return true;
            }
            if !line.contains(" INF ") && !line.trim().is_empty() {
                problem = line;
            }
        }
        false
    })
    .await;
    match connected {
        Ok(true) => Ok((child, log)),
        Ok(false) => bail!("cloudflared could not start the named tunnel: {problem}"),
        Err(_) => bail!(
            "cloudflared did not connect within {} s. {problem}",
            CONNECT_TIMEOUT.as_secs()
        ),
    }
}

/// Validates and normalizes a domain for `bird share:login` (e.g. `example.com`).
pub fn normalize_share_domain(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_start_matches("*.").trim_end_matches('.');
    let domain = trimmed.to_ascii_lowercase();
    if domain.is_empty() || domain.len() > 253 || !domain.contains('.') {
        bail!("not a valid domain: {raw:?} (expected e.g. example.com)");
    }
    if domain == "trycloudflare.com" || domain.ends_with(".trycloudflare.com") {
        bail!(
            "trycloudflare.com is Cloudflare's quick-tunnel domain; pass a domain in your Cloudflare account"
        );
    }
    for label in domain.split('.') {
        let valid = !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !valid {
            bail!("not a valid domain: {raw:?}");
        }
    }
    Ok(domain)
}

/// Turns a site name into a single valid DNS label so `<label>.<domain>` stays
/// one level deep (covered by Cloudflare's free Universal SSL `*.<domain>`).
pub fn share_label(site: &str) -> String {
    let mut out = String::with_capacity(site.len());
    let mut last_dash = false;
    for ch in site.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    let capped = if trimmed.len() > 63 {
        trimmed[..63].trim_end_matches('-')
    } else {
        trimmed
    };
    if capped.is_empty() {
        "site".into()
    } else {
        capped.to_string()
    }
}

fn random_tunnel_name() -> Result<String> {
    let mut bytes = [0u8; 4];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("could not generate random tunnel name"))?;
    let mut hex = String::with_capacity(8);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(format!("bird-{hex}"))
}

fn parse_created_tunnel_id(stdout: &str, stderr: &str) -> Option<String> {
    for text in [stdout, stderr] {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(text.trim())
            && let Some(id) = v.get("id").and_then(|i| i.as_str())
            && !id.is_empty()
        {
            return Some(id.to_string());
        }
        // Fallback if cloudflared printed log lines around a JSON object.
        if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}'))
            && start < end
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text[start..=end])
            && let Some(id) = v.get("id").and_then(|i| i.as_str())
            && !id.is_empty()
        {
            return Some(id.to_string());
        }
    }
    None
}

struct RemoveDirOnDrop(PathBuf);

impl Drop for RemoveDirOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Logs in to Cloudflare via `cloudflared`, creates a dedicated Bird named
/// tunnel, and routes `*.<domain>` to it — no dashboard steps required.
pub fn login(raw_domain: &str, overwrite_dns: bool) -> Result<(String, String)> {
    let domain = normalize_share_domain(raw_domain)?;

    // Check cloudflared is installed before creating ~/.bird/tunnel.
    std::process::Command::new("cloudflared")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(cloudflared_missing)?;

    let tunnel_dir = paths().tunnel_dir();
    std::fs::create_dir_all(&tunnel_dir)?;
    std::fs::set_permissions(&tunnel_dir, std::fs::Permissions::from_mode(0o700))?;

    // Isolate `cloudflared tunnel login` in a private temp HOME so it never
    // reads or overwrites the user's own ~/.cloudflared/cert.pem.
    let login_home = tunnel_dir.join(format!(".login-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&login_home);
    std::fs::create_dir_all(&login_home)?;
    std::fs::set_permissions(&login_home, std::fs::Permissions::from_mode(0o700))?;
    let _cleanup_login_home = RemoveDirOnDrop(login_home.clone());

    let mut login_cmd = std::process::Command::new("cloudflared");
    clean_tunnel_env_std(&mut login_cmd);
    let status = login_cmd
        .args(["tunnel", "--no-autoupdate", "login"])
        .env("HOME", &login_home)
        .status()
        .map_err(cloudflared_missing)?;
    let raw_cert = login_home.join(".cloudflared/cert.pem");
    if !status.success() || !raw_cert.is_file() {
        bail!("Cloudflare login did not complete");
    }

    let cert = paths().tunnel_cert();
    let creds = paths().tunnel_credentials();
    std::fs::set_permissions(&raw_cert, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&raw_cert, &cert)?;
    drop(_cleanup_login_home);

    let tunnel_name = random_tunnel_name()?;
    let mut create_cmd = std::process::Command::new("cloudflared");
    clean_tunnel_env_std(&mut create_cmd);
    let created = create_cmd
        .args(["tunnel", "--no-autoupdate", "--origincert"])
        .arg(&cert)
        .args(["create", "--credentials-file"])
        .arg(&creds)
        .args(["--output", "json", &tunnel_name])
        .output()
        .map_err(cloudflared_missing)?;
    let stdout = String::from_utf8_lossy(&created.stdout);
    let stderr = String::from_utf8_lossy(&created.stderr);
    if !created.status.success() {
        let _ = std::fs::remove_file(&cert);
        let _ = std::fs::remove_file(&creds);
        bail!("could not create Cloudflare tunnel: {}", stderr.trim());
    }
    let Some(tunnel_id) = parse_created_tunnel_id(&stdout, &stderr) else {
        let _ = std::fs::remove_file(&cert);
        let _ = std::fs::remove_file(&creds);
        bail!("cloudflared created a tunnel but did not return its ID");
    };
    if creds.is_file() {
        let _ = std::fs::set_permissions(&creds, std::fs::Permissions::from_mode(0o600));
    }

    let wildcard = format!("*.{domain}");
    let mut route_cmd = std::process::Command::new("cloudflared");
    clean_tunnel_env_std(&mut route_cmd);
    route_cmd
        .args(["tunnel", "--no-autoupdate", "--origincert"])
        .arg(&cert)
        .args(["route", "dns"]);
    if overwrite_dns {
        route_cmd.arg("--overwrite-dns");
    }
    route_cmd.args([&tunnel_id, &wildcard]);
    let routed = route_cmd.output().map_err(cloudflared_missing)?;
    if !routed.status.success() {
        // Best-effort cleanup so we don't leave an orphan tunnel behind.
        let _ = delete_remote_tunnel(&cert, &tunnel_id);
        let _ = std::fs::remove_file(&cert);
        let _ = std::fs::remove_file(&creds);
        let msg = String::from_utf8_lossy(&routed.stderr).trim().to_string();
        if !overwrite_dns && msg.to_ascii_lowercase().contains("already exists") {
            bail!(
                "DNS record for {wildcard} already exists; re-run with `--overwrite-dns` to replace it ({msg})"
            );
        }
        bail!(
            "could not create DNS record for {wildcard} (make sure you authorized {domain} in Cloudflare): {msg}"
        );
    }

    Ok((domain, tunnel_id))
}

fn delete_remote_tunnel(cert: &Path, tunnel_id: &str) -> Result<()> {
    let mut cmd = std::process::Command::new("cloudflared");
    clean_tunnel_env_std(&mut cmd);
    let out = cmd
        .args(["tunnel", "--no-autoupdate", "--origincert"])
        .arg(cert)
        .args(["delete", "-f", tunnel_id])
        .output()
        .map_err(cloudflared_missing)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{}", err.trim());
    }
    Ok(())
}

/// Deletes the remote Bird tunnel (best-effort) and removes `~/.bird/tunnel/`.
/// Returns a warning message if remote deletion failed so local cleanup still finishes.
pub fn logout(tunnel_id: Option<&str>) -> Result<Option<String>> {
    let cert = paths().tunnel_cert();
    let mut warning = None;
    if let Some(id) = tunnel_id
        && cert.is_file()
        && let Err(e) = delete_remote_tunnel(&cert, id)
    {
        warning = Some(format!(
            "could not delete remote tunnel {id} ({e:#}); removed local credentials anyway"
        ));
    }
    let dir = paths().tunnel_dir();
    if dir.exists() {
        std::fs::remove_dir_all(&dir)
            .with_context(|| format!("could not remove {}", dir.display()))?;
    }
    Ok(warning)
}

/// The hostname in the line where cloudflared shows the new address. Not the
/// one of the API it got it from, which error messages mention.
fn quick_tunnel_host(line: &str) -> Option<String> {
    const DOMAIN: &str = ".trycloudflare.com";
    let (_, rest) = line.split_once("https://")?;
    let end = rest.find(DOMAIN)?;
    let name = &rest[..end];
    let is_label = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    (is_label && name != "api").then(|| format!("{name}{DOMAIN}"))
}

/// Whether Cloudflare refused a tunnel because of how many it was asked for.
fn is_rate_limit(problem: &str) -> bool {
    problem.contains("status 429")
}

/// Whether cloudflared says that visitors have to sign in.
fn is_protected(line: &str) -> bool {
    line.contains("Authentication: One-Time PIN")
}

/// Whether `rule` is something cloudflared lets in: `me@example.com`, or
/// `*@example.com` for everyone there.
pub fn is_mail_rule(rule: &str) -> bool {
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| !c.is_whitespace() && !c.is_control() && !"@,*\"<>".contains(c))
    };
    rule.split_once('@')
        .is_some_and(|(user, domain)| (user == "*" || plain(user)) && plain(domain))
}

/// Returns once the address works. cloudflared can't say when that is: it is
/// connected, and says so, up to minutes before Cloudflare knows the address.
/// So it counts as working when Cloudflare has the name in DNS and passes
/// requests for it on to this very tunnel.
async fn wait_until_reachable(host: &str) {
    let mut passed = 0;
    for attempt in 0u32.. {
        // DNS first, at Cloudflare's own name servers, where asking too early
        // does no harm: other resolvers remember for a minute that a name
        // doesn't exist.
        let works = tokio::time::timeout(Duration::from_secs(10), async {
            anyhow::Ok(in_dns(host).await? && reaches_bird(host).await?)
        })
        .await;
        match works {
            Ok(Ok(true)) => passed += 1,
            Ok(Err(e)) => {
                tracing::debug!("{host} does not work yet: {e:#}");
                passed = 0;
            }
            _ => passed = 0,
        }
        // Not all of Cloudflare's servers learn of a tunnel at the same time.
        if passed == 3 {
            return;
        }
        let pause = if attempt < 120 { 1 } else { 5 };
        tokio::time::sleep(Duration::from_secs(pause)).await;
    }
}

/// Fast reachability probe for named tunnels on the user's own domain (where
/// wildcard DNS is already in place).
async fn wait_until_reachable_named(host: &str) {
    for attempt in 0u32.. {
        let works = tokio::time::timeout(Duration::from_secs(5), reaches_bird_named(host)).await;
        match works {
            Ok(Ok(true)) => return,
            Ok(Err(e)) => tracing::debug!("{host} does not work yet: {e:#}"),
            _ => {}
        }
        let pause = if attempt < 30 {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(3)
        };
        tokio::time::sleep(pause).await;
    }
}

/// Whether a request from the internet to the address arrives here.
async fn reaches_bird(host: &str) -> Result<bool> {
    // The new name is served where all of the domain is. Looking the name
    // itself up would make this computer remember that it doesn't exist.
    let servers: Vec<_> = tokio::net::lookup_host("trycloudflare.com:443")
        .await?
        .collect();
    let reply = reqwest::Client::builder()
        .user_agent(concat!("bird/", env!("CARGO_PKG_VERSION")))
        .resolve_to_addrs(host, &servers)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?
        .get(format!("https://{host}{PROBE_PATH}"))
        .send()
        .await?;
    let location = reply
        .headers()
        .get(http::header::LOCATION)
        .and_then(|l| l.to_str().ok());
    Ok(reply.headers().contains_key(PROBE_HEADER) || location.is_some_and(is_sign_in))
}

async fn reaches_bird_named(host: &str) -> Result<bool> {
    let reply = reqwest::Client::builder()
        .user_agent(concat!("bird/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?
        .get(format!("https://{host}{PROBE_PATH}"))
        .send()
        .await?;
    let location = reply
        .headers()
        .get(http::header::LOCATION)
        .and_then(|l| l.to_str().ok());
    Ok(reply.headers().contains_key(PROBE_HEADER) || location.is_some_and(is_access_sign_in))
}

/// Whether Cloudflare sends a visitor here to sign in. Requests to a protected
/// site get no further without that, so this is as good as arriving.
fn is_sign_in(location: &str) -> bool {
    location.starts_with("https://login.trycloudflare.com/")
}

/// Whether Cloudflare Access on the user's own domain redirects to sign in.
fn is_access_sign_in(location: &str) -> bool {
    let Some(rest) = location.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    host.ends_with(".cloudflareaccess.com")
}

async fn in_dns(host: &str) -> std::io::Result<bool> {
    let query = crate::dns::query(host);
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    // Any of Cloudflare's name servers answers for all domains it hosts.
    socket.connect("ns3.cloudflare.com:53").await?;
    socket.send(&query).await?;
    let mut reply = [0u8; 1500];
    let len = socket.recv(&mut reply).await?;
    Ok(crate::dns::has_answer(&reply[..len], &query))
}

/// Owns a tunnel's cloudflared until it is told to stop or exits by itself.
async fn supervise(
    state: Arc<State>,
    site: String,
    id: u32,
    (mut child, mut log): (Child, Log),
    stopped: oneshot::Receiver<()>,
    (host, ready): (String, Arc<AtomicBool>),
    serving: (AbortOnDrop, Files),
) {
    // cloudflared blocks if nobody reads what it writes.
    let drain = async {
        while let Ok(Some(line)) = log.next_line().await {
            tracing::debug!("cloudflared: {line}");
        }
        std::future::pending::<()>().await;
    };
    let announce = async {
        wait_until_reachable(&host).await;
        ready.store(true, Ordering::Relaxed);
        tracing::info!("{host} works now");
        let _ = std::fs::remove_file(&serving.1.pending);
        std::future::pending::<()>().await;
    };
    tokio::select! {
        _ = stopped => {
            stop_child(&mut child).await;
        }
        status = child.wait() => {
            let status = status.map_or_else(|e| e.to_string(), |s| s.to_string());
            tracing::warn!("{site} is no longer shared: cloudflared exited ({status})");
            state.tunnels.forget(&site, id);
        }
        () = drain => {}
        () = announce => {}
    }
    drop(serving);
}

async fn supervise_named(
    state: Arc<State>,
    id: u32,
    (mut child, mut log): (Child, Log),
    stopped: oneshot::Receiver<()>,
    serving: (AbortOnDrop, Files),
) {
    let drain = async {
        while let Ok(Some(line)) = log.next_line().await {
            tracing::debug!("cloudflared: {line}");
        }
        std::future::pending::<()>().await;
    };
    tokio::select! {
        _ = stopped => {
            stop_child(&mut child).await;
        }
        status = child.wait() => {
            let status = status.map_or_else(|e| e.to_string(), |s| s.to_string());
            tracing::warn!("named tunnel stopped: cloudflared exited ({status})");
            state.tunnels.forget_named(id);
        }
        () = drain => {}
    }
    drop(serving);
}

async fn stop_child(child: &mut Child) {
    if let Some(pid) = child.id() {
        let _ = crate::sys::signal(pid, libc::SIGTERM);
    }
    if tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_address_cloudflared_shows() {
        assert_eq!(
            quick_tunnel_host(
                "2026-12-13T15:57:55Z INF |  https://stamps-hop-roughly-couple.trycloudflare.com        |"
            )
            .as_deref(),
            Some("stamps-hop-roughly-couple.trycloudflare.com")
        );
        for line in [
            "INF Requesting new quick Tunnel on trycloudflare.com...",
            "failed to request quick Tunnel: Post \"https://api.trycloudflare.com/tunnel\": EOF",
            "INF see https://developers.cloudflare.com/x and foo.trycloudflare.com",
            "INF https://.trycloudflare.com",
        ] {
            assert_eq!(quick_tunnel_host(line), None, "{line}");
        }
    }

    #[test]
    fn knows_a_protected_tunnel() {
        assert!(is_protected(
            "2026-12-13T16:06:58Z INF |  Authentication: One-Time PIN (using Cloudflare Access)   |"
        ));
        assert!(!is_protected(
            "2026-12-13T15:57:55Z INF |  Your quick Tunnel has been created! Visit it at (it may"
        ));
    }

    #[test]
    fn mail_rules() {
        for ok in ["me@example.com", "*@example.com", "a.b+c@x.co"] {
            assert!(is_mail_rule(ok), "{ok}");
        }
        for bad in [
            "",
            "me",
            "@example.com",
            "me@",
            "a@b@c",
            "m*@example.com",
            "*@*",
            "a b@c.d",
            "a@b,c",
        ] {
            assert!(!is_mail_rule(bad), "{bad}");
        }
    }

    #[test]
    fn the_config_leads_to_the_socket_only() {
        assert_eq!(
            config(Path::new("/Users/a b/.bird/run/t1-1.sock")).unwrap(),
            "ingress:\n  - service: \"unix:/Users/a b/.bird/run/t1-1.sock\"\n"
        );
    }

    #[test]
    fn named_config_quotes_paths_safely() {
        assert_eq!(
            named_config(
                "1234-5678",
                Path::new("/Users/a b/.bird/tunnel/credentials.json"),
                Path::new("/Users/a b/.bird/run/t1-1.sock"),
            )
            .unwrap(),
            "tunnel: \"1234-5678\"\ncredentials-file: \"/Users/a b/.bird/tunnel/credentials.json\"\ningress:\n  - service: \"unix:/Users/a b/.bird/run/t1-1.sock\"\n"
        );
    }

    #[test]
    fn normalizes_share_domains() {
        assert_eq!(
            normalize_share_domain("Example.COM.").unwrap(),
            "example.com"
        );
        assert_eq!(
            normalize_share_domain("*.dev.example.se").unwrap(),
            "dev.example.se"
        );
        for bad in [
            "",
            "localhost",
            "trycloudflare.com",
            "foo.trycloudflare.com",
            "https://example.com",
            "-bad.example.com",
            "a..b.com",
            "a b.com",
        ] {
            assert!(normalize_share_domain(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn builds_valid_share_labels() {
        assert_eq!(share_label("dacar-web"), "dacar-web");
        assert_eq!(
            share_label("merinfo-web.ifgdev.com"),
            "merinfo-web-ifgdev-com"
        );
        assert_eq!(share_label("My_App--Test!"), "my-app-test");
        assert_eq!(share_label("..."), "site");
        assert_eq!(share_label(&"a".repeat(80)).len(), 63);
    }

    #[test]
    fn parses_created_tunnel_id() {
        assert_eq!(
            parse_created_tunnel_id(r#"{"id":"abc-123","name":"bird-1"}"#, "").as_deref(),
            Some("abc-123")
        );
        assert_eq!(
            parse_created_tunnel_id("Created tunnel\n{\"id\": \"def-456\"}\n", "").as_deref(),
            Some("def-456")
        );
        assert_eq!(parse_created_tunnel_id("no json here", ""), None);
    }

    #[test]
    fn strips_port_from_host_header() {
        assert_eq!(
            host_without_port(Some("Dacar-Web.Example.com:443")).as_deref(),
            Some("dacar-web.example.com")
        );
        assert_eq!(host_without_port(Some("")), None);
        assert_eq!(host_without_port(None), None);
    }

    #[test]
    fn only_cloudflares_sign_in_counts_as_working() {
        assert!(is_sign_in(
            "https://login.trycloudflare.com/authorize?hostname=x"
        ));
        for other in [
            "https://x.trycloudflare.com/login",
            "https://login.trycloudflare.com.example.com/",
            "/login",
        ] {
            assert!(!is_sign_in(other), "{other}");
        }
    }

    #[test]
    fn recognizes_cloudflare_access_sign_in() {
        assert!(is_access_sign_in(
            "https://myteam.cloudflareaccess.com/cdn-cgi/access/login/dacar-web.example.com"
        ));
        for other in [
            "https://dacar-web.example.com/login",
            "https://cloudflareaccess.com.evil.com/",
            "/login",
        ] {
            assert!(!is_access_sign_in(other), "{other}");
        }
    }

    #[test]
    fn knows_when_cloudflare_refuses() {
        assert!(is_rate_limit(
            "quick tunnel provisioning failed with status 429: [10000] Tunnelstore request failed"
        ));
        assert!(!is_rate_limit(
            "quick tunnel provisioning failed with status 500: [1101] Worker threw exception"
        ));
    }

    #[test]
    fn only_tunnel_files_are_cleaned_up() {
        assert!(is_tunnel_file("t123-1.sock"));
        assert!(is_tunnel_file("t123-12.yml"));
        assert!(is_tunnel_file("t123-12.new"));
        for other in [
            "bird.sock",
            "php-8.4.sock",
            "t-1.sock",
            "t1.sock",
            "tx-1.yml",
            "t1-1.pid",
        ] {
            assert!(!is_tunnel_file(other), "{other}");
        }
    }

    #[test]
    fn tracks_and_clears_unexpected_tunnel_drops() {
        let tunnels = Tunnels::default();
        assert!(tunnels.dropped().is_empty());

        tunnels.record_dropped("alpha");
        tunnels.record_dropped("beta");
        let first = tunnels.dropped();
        assert_eq!(
            first,
            vec![
                DroppedTunnel {
                    id: 1,
                    site: "alpha".into()
                },
                DroppedTunnel {
                    id: 2,
                    site: "beta".into()
                },
            ]
        );

        // Re-dropping a site bumps its monotonic ID so the UI alerts again.
        tunnels.record_dropped("alpha");
        assert_eq!(
            tunnels.dropped(),
            vec![
                DroppedTunnel {
                    id: 3,
                    site: "alpha".into()
                },
                DroppedTunnel {
                    id: 2,
                    site: "beta".into()
                },
            ]
        );

        tunnels.clear_dropped(Some("alpha"));
        assert_eq!(
            tunnels.dropped(),
            vec![DroppedTunnel {
                id: 2,
                site: "beta".into()
            }]
        );

        tunnels.clear_dropped(None);
        assert!(tunnels.dropped().is_empty());
    }
}
