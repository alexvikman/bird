//! `bird share`: a site on the internet through a Cloudflare quick tunnel,
//! which needs no account and gets a random https://….trycloudflare.com
//! address that lasts as long as the tunnel.
//!
//! `cloudflared` does the tunnelling. It reaches Bird over a Unix socket made
//! for that one tunnel, and everything that arrives there is for the shared
//! site whatever its Host header says (see `server::handle_shared`): no other
//! site can be reached through it, and the app sees the public address, so
//! the links and redirects it makes work for the visitor.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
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
    /// Whether the address works: that takes Cloudflare from some seconds to
    /// some minutes.
    pub ready: bool,
}

struct Tunnel {
    id: u32,
    url: String,
    mail: Vec<String>,
    ready: Arc<AtomicBool>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

#[derive(Default)]
pub struct Tunnels {
    open: Mutex<BTreeMap<String, Tunnel>>,
    /// Held while a tunnel opens, so asking twice doesn't open two.
    opening: tokio::sync::Mutex<()>,
    last_id: AtomicU32,
}

impl Tunnels {
    /// The tunnel of `site`, opened if it has none. `mail` says who gets in
    /// (empty: anyone). A tunnel can't change that once it is open, so one
    /// that lets others in is kept as it is, or with `replace` closed and
    /// opened again, at another address.
    pub async fn open(
        &self,
        state: &Arc<State>,
        site: &str,
        mail: Vec<String>,
        replace: bool,
    ) -> Result<TunnelStatus> {
        let _opening = self.opening.lock().await;
        let current = self.status().into_iter().find(|t| t.site == site);
        if let Some(current) = current {
            if !replace || current.mail == mail {
                return Ok(current);
            }
            self.close_now(Some(site)).await;
        }
        let id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        let files = Files::create(id)?;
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

    /// Closes the tunnel of one site, or all of them; returns the sites.
    pub async fn close(&self, site: Option<&str>) -> Vec<String> {
        // One that is opening right now is closed too.
        let _opening = self.opening.lock().await;
        self.close_now(site).await
    }

    async fn close_now(&self, site: Option<&str>) -> Vec<String> {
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

    pub fn status(&self) -> Vec<TunnelStatus> {
        let open = self.open.lock().unwrap();
        open.iter()
            .map(|(site, t)| TunnelStatus {
                site: site.clone(),
                url: t.url.clone(),
                mail: t.mail.clone(),
                ready: t.ready.load(Ordering::Relaxed),
            })
            .collect()
    }

    /// Forgets a tunnel whose cloudflared is gone, unless the site has been
    /// shared again since.
    fn forget(&self, site: &str, id: u32) {
        let mut open = self.open.lock().unwrap();
        if open.get(site).is_some_and(|t| t.id == id) {
            open.remove(site);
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
    fn create(id: u32) -> Result<Self> {
        // Named after this process too: a cloudflared that outlived a crashed
        // daemon must not find its way to a site shared later.
        let name = format!("t{}-{id}", std::process::id());
        let files = Self {
            socket: paths().run().join(format!("{name}.sock")),
            config: paths().run().join(format!("{name}.yml")),
            pending: paths().run().join(format!("{name}.new")),
        };
        let _ = std::fs::remove_file(&files.socket);
        std::fs::write(&files.config, config(&files.socket)?)?;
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

type Log = Lines<BufReader<ChildStderr>>;

/// Starts cloudflared and waits until it is connected; returns the public
/// hostname it was given.
async fn connect(config: &Path, mail: &[String]) -> Result<(Child, Log, String)> {
    let mut command = Command::new("cloudflared");
    // Every option can also come from a TUNNEL_… variable; only ours count.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TUNNEL_") {
            command.env_remove(name);
        }
    }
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
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => anyhow::anyhow!(
                "sharing needs cloudflared, which is not installed — {}",
                if cfg!(target_os = "macos") {
                    "run `brew install cloudflared`"
                } else {
                    "see https://github.com/cloudflare/cloudflared/releases"
                }
            ),
            _ => anyhow::anyhow!("could not start cloudflared: {e}"),
        })?;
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

/// Whether Cloudflare sends a visitor here to sign in. Requests to a protected
/// site get no further without that, so this is as good as arriving.
fn is_sign_in(location: &str) -> bool {
    location.starts_with("https://login.trycloudflare.com/")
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
            if let Some(pid) = child.id() {
                let _ = crate::sys::signal(pid, libc::SIGTERM);
            }
            if tokio::time::timeout(Duration::from_secs(3), child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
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
}
