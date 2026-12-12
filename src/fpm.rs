//! Supervises PHP-FPM pools: one per PHP version, plus an Xdebug pool per
//! version for requests that ask for a debug session. Pools start on the
//! first request that needs them. One that is idle for a while rests (it
//! gives most of its memory back but stays as fast), and stops when it has
//! been idle much longer.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::paths::paths;
use crate::php;

struct Pool {
    child: Child,
    started: Instant,
    last_used: Instant,
    /// Whether the pool has rested since its last request (see `rest`).
    rested: bool,
}

/// A pool stops when it has been idle this many times as long as it takes
/// for it to rest: 8 hours with the default 30 minutes, so compiled code
/// lasts through a working day's breaks and the memory is free overnight.
const STOP_AFTER_RESTS: u32 = 16;

#[derive(Debug, PartialEq)]
enum Idle {
    Leave,
    Rest,
    Stop,
}

/// What becomes of a pool whose last request was `idle_for` ago, when pools
/// rest after `rest_after`.
fn idle_step(idle_for: Duration, rest_after: Duration, rested: bool) -> Idle {
    if idle_for >= rest_after.saturating_mul(STOP_AFTER_RESTS) {
        Idle::Stop
    } else if idle_for >= rest_after && !rested {
        Idle::Rest
    } else {
        Idle::Leave
    }
}

/// Pool name: `8.4`, or `8.4-xdebug` for the Xdebug pool. Socket, config,
/// pid and log files are named after it.
pub fn pool_name(version: &str, xdebug: bool) -> String {
    if xdebug {
        format!("{version}-xdebug")
    } else {
        version.to_string()
    }
}

#[derive(Debug, serde::Serialize)]
pub struct PoolStatus {
    /// Pool name, e.g. `8.4` or `8.4-xdebug`.
    pub version: String,
    pub pid: Option<u32>,
    pub uptime_secs: u64,
    pub idle_secs: u64,
}

#[derive(Default)]
pub struct FpmManager {
    pools: Mutex<HashMap<String, Pool>>,
}

impl FpmManager {
    /// Socket of a running pool for `version` (its Xdebug pool when `xdebug`),
    /// starting it if needed.
    pub async fn socket_for(&self, version: &str, xdebug: bool) -> Result<PathBuf> {
        let name = pool_name(version, xdebug);
        let mut pools = self.pools.lock().await;
        if let Some(pool) = pools.get_mut(&name) {
            if pool.child.try_wait()?.is_none() {
                pool.last_used = Instant::now();
                pool.rested = false;
                return Ok(paths().fpm_socket(&name));
            }
            tracing::warn!("php-fpm {name} exited; restarting");
            pools.remove(&name);
        }
        let pool = spawn(version, xdebug).await?;
        pools.insert(name.clone(), pool);
        Ok(paths().fpm_socket(&name))
    }

    /// Forget a pool whose socket stopped accepting connections.
    pub async fn mark_broken(&self, version: &str, xdebug: bool) {
        let name = pool_name(version, xdebug);
        if let Some(pool) = self.pools.lock().await.remove(&name) {
            stop_pool(&name, pool).await;
        }
    }

    /// Stops all pools, or both pools of one PHP version.
    pub async fn stop(&self, version: Option<&str>) -> Vec<String> {
        let mut pools = self.pools.lock().await;
        let versions: Vec<String> = match version {
            Some(v) => pools
                .keys()
                .filter(|k| *k == v || **k == pool_name(v, true))
                .cloned()
                .collect(),
            None => pools.keys().cloned().collect(),
        };
        for v in &versions {
            if let Some(pool) = pools.remove(v) {
                stop_pool(v, pool).await;
            }
        }
        versions
    }

    /// Looks after the pools nothing has asked for in a while: one idle for
    /// `rest_after` rests (see `rest`), and one idle `STOP_AFTER_RESTS` times
    /// as long is stopped.
    pub async fn tend_idle(&self, rest_after: Duration) {
        let mut pools = self.pools.lock().await;
        let mut stop = Vec::new();
        for (name, pool) in pools.iter_mut() {
            match idle_step(pool.last_used.elapsed(), rest_after, pool.rested) {
                Idle::Leave => {}
                Idle::Rest => {
                    tracing::info!("resting idle php-fpm {name}");
                    rest(pool).await;
                    pool.rested = true;
                }
                Idle::Stop => stop.push(name.clone()),
            }
        }
        for name in stop {
            if let Some(pool) = pools.remove(&name) {
                tracing::info!("stopping idle php-fpm {name}");
                stop_pool(&name, pool).await;
            }
        }
    }

    pub async fn status(&self) -> Vec<PoolStatus> {
        let pools = self.pools.lock().await;
        let mut out: Vec<PoolStatus> = pools
            .iter()
            .map(|(v, p)| PoolStatus {
                version: v.clone(),
                pid: p.child.id(),
                uptime_secs: p.started.elapsed().as_secs(),
                idle_secs: p.last_used.elapsed().as_secs(),
            })
            .collect();
        out.sort_by(|a, b| a.version.cmp(&b.version));
        out
    }
}

/// Workers of a pool on a machine with `cpus` cores.
#[derive(Debug, PartialEq)]
struct Workers {
    /// Started with the pool, and kept when idle.
    ready: usize,
    /// With fewer idle than this, php-fpm starts more.
    min_spare: usize,
    max: usize,
}

/// A request that finds no idle worker waits for one: php-fpm only adds
/// workers once a second, and one at first. So a page that fires several
/// requests at once (XHR, Livewire, images that end up in PHP) is answered a
/// few at a time unless that many workers are already waiting. With 2 ready,
/// 12 requests of 150 ms each took 0.4 s on average and 0.6 s for the last;
/// with 12 ready, 0.17 s each. A worker costs about 2 MB until it has served
/// a request and about 5 MB after, so one per core is ready (4 to 12): more
/// would not make PHP any faster.
fn workers(cpus: usize) -> Workers {
    let ready = cpus.clamp(4, 12);
    Workers {
        ready,
        min_spare: ready / 2,
        // Room for requests that wait on something else, such as a site
        // calling another site served by the same pool.
        max: (ready * 2).max(16),
    }
}

fn pool_config(version: &str, name: &str) -> String {
    let p = paths();
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let Workers {
        ready,
        min_spare,
        max,
    } = workers(cpus);
    format!(
        "; Generated by Bird on every start; edit {ini} for PHP settings.\n\
         [global]\n\
         pid = {pid}\n\
         error_log = {log}\n\
         daemonize = no\n\
         \n\
         [bird]\n\
         listen = {sock}\n\
         listen.mode = 0600\n\
         pm = dynamic\n\
         pm.max_children = {max}\n\
         pm.start_servers = {ready}\n\
         pm.min_spare_servers = {min_spare}\n\
         pm.max_spare_servers = {ready}\n\
         catch_workers_output = yes\n\
         decorate_workers_output = no\n\
         clear_env = no\n",
        ini = p.php_ini(version).display(),
        pid = p.fpm_pid(name).display(),
        log = p.fpm_log(name).display(),
        sock = p.fpm_socket(name).display(),
    )
}

/// Kills an FPM master left behind by a previous daemon (e.g. after a crash).
fn kill_stale(name: &str) {
    let pid_file = paths().fpm_pid(name);
    let Some(pid) = std::fs::read_to_string(&pid_file)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
    else {
        return;
    };
    // Only kill it if it is still a php-fpm we started.
    let is_ours = std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .contains(&paths().fpm_config(name).display().to_string())
        })
        .unwrap_or(false);
    if is_ours {
        tracing::info!("stopping stale php-fpm {name} (pid {pid})");
        let _ = crate::sys::signal(pid, libc::SIGTERM);
        std::thread::sleep(Duration::from_millis(300));
    }
    let _ = std::fs::remove_file(pid_file);
}

async fn spawn(version: &str, xdebug: bool) -> Result<Pool> {
    if !php::is_installed(version) {
        bail!("PHP {version} is not installed. Run: bird php:install {version}");
    }
    let name = pool_name(version, xdebug);
    let p = paths();
    std::fs::create_dir_all(p.run())?;
    std::fs::create_dir_all(p.log())?;
    std::fs::create_dir_all(p.php_conf_d(version))?;
    let scan_dirs = if xdebug {
        php::xdebug_scan_dirs(version)?
    } else {
        p.php_conf_d(version).into_os_string()
    };
    std::fs::write(p.fpm_config(&name), pool_config(version, &name))?;
    kill_stale(&name);
    let socket = p.fpm_socket(&name);
    let _ = std::fs::remove_file(&socket);

    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p.fpm_log(&name))?;
    tracing::info!("starting php-fpm {name}");
    let mut command = Command::new(p.fpm_binary(version));
    // Started from a tokio worker thread, which still holds the capability the
    // systemd unit grants for binding ports 80/443: PHP must not get it.
    #[cfg(target_os = "linux")]
    // SAFETY: the closure only makes system calls (no allocation, no locks),
    // so it is safe between fork and exec.
    unsafe {
        command.pre_exec(crate::sys::drop_capabilities);
    }
    let mut child = command
        .arg("--nodaemonize")
        .arg("--fpm-config")
        .arg(p.fpm_config(&name))
        .arg("-c")
        .arg(p.php_ini(version))
        .env("PHP_INI_SCAN_DIR", scan_dirs)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("could not start php-fpm {name}"))?;

    let spawned = Instant::now();
    let deadline = spawned + Duration::from_secs(10);
    loop {
        if tokio::net::UnixStream::connect(&socket).await.is_ok() {
            let now = Instant::now();
            return Ok(Pool {
                child,
                started: now,
                last_used: now,
                rested: false,
            });
        }
        if let Some(status) = child.try_wait()? {
            bail!(
                "php-fpm {name} exited with {status} during startup:\n{}",
                tail(&p.fpm_log(&name), 10)
            );
        }
        if Instant::now() > deadline {
            let _ = child.kill().await;
            bail!(
                "php-fpm {name} did not start within 10s:\n{}",
                tail(&p.fpm_log(&name), 10)
            );
        }
        // php-fpm listens some 20 ms after it starts, and the request that
        // started it is waiting: looking every millisecond until then costs
        // next to nothing, while looking every 20 ms cost it up to 20 more.
        let wait = if spawned.elapsed() < Duration::from_millis(200) {
            1
        } else {
            20
        };
        tokio::time::sleep(Duration::from_millis(wait)).await;
    }
}

/// Frees the memory of a pool that has nothing to do, without making its
/// next request slow. A worker that has served requests holds several MB it
/// never gives back; asked to quit it leaves, and php-fpm at once starts a
/// fresh one in its place. The master process stays, and with it the
/// opcache, so nothing is compiled again and nothing has to start. With a
/// Laravel app and 12 workers the pool went from 101 MB to 33 MB, and the
/// request after took 10 ms: after a stop it took 180 ms.
async fn rest(pool: &Pool) {
    let Some(master) = pool.child.id() else {
        return;
    };
    for worker in children_of(master).await {
        // SIGQUIT = graceful: a worker still busy finishes its request first.
        let _ = crate::sys::signal(worker, libc::SIGQUIT);
    }
}

/// The processes `parent` started.
async fn children_of(parent: u32) -> Vec<u32> {
    match Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .output()
        .await
    {
        Ok(out) => children_in(&String::from_utf8_lossy(&out.stdout), parent),
        Err(e) => {
            tracing::warn!("could not list processes: {e}");
            Vec::new()
        }
    }
}

/// The children of `parent` in the output of `ps -o pid=,ppid=`.
fn children_in(ps: &str, parent: u32) -> Vec<u32> {
    ps.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid: u32 = fields.next()?.parse().ok()?;
            (ppid == parent).then_some(pid)
        })
        .collect()
}

async fn stop_pool(name: &str, mut pool: Pool) {
    if let Some(pid) = pool.child.id() {
        // SIGQUIT = graceful: workers finish their current request.
        let _ = crate::sys::signal(pid, libc::SIGQUIT);
        if tokio::time::timeout(Duration::from_secs(5), pool.child.wait())
            .await
            .is_err()
        {
            tracing::warn!("php-fpm {name} did not stop in time; killing");
            let _ = pool.child.kill().await;
        }
    }
    let _ = std::fs::remove_file(paths().fpm_socket(name));
}

fn tail(path: &std::path::Path, lines: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pool_keeps_a_worker_per_core_ready() {
        assert_eq!(
            workers(8),
            Workers {
                ready: 8,
                min_spare: 4,
                max: 16
            }
        );
        assert_eq!(workers(1).ready, 4);
        assert_eq!(workers(64).ready, 12);
        // What php-fpm insists on, or it refuses to start.
        for cpus in 1..=64 {
            let w = workers(cpus);
            assert!(1 <= w.min_spare && w.min_spare <= w.ready && w.ready <= w.max);
        }
    }

    #[test]
    fn an_idle_pool_rests_once_and_stops_much_later() {
        let minutes = |m: u64| Duration::from_secs(m * 60);
        let rest_after = minutes(30);
        assert_eq!(idle_step(minutes(29), rest_after, false), Idle::Leave);
        assert_eq!(idle_step(minutes(30), rest_after, false), Idle::Rest);
        // Resting again would only replace fresh workers with fresh ones.
        assert_eq!(idle_step(minutes(31), rest_after, true), Idle::Leave);
        assert_eq!(
            idle_step(minutes(8 * 60 - 1), rest_after, true),
            Idle::Leave
        );
        assert_eq!(idle_step(minutes(8 * 60), rest_after, true), Idle::Stop);
        // Idle that long without having rested (the setting was just
        // lowered, say): stopped all the same.
        assert_eq!(idle_step(minutes(9 * 60), rest_after, false), Idle::Stop);
        // A setting too large to multiply means never, not a panic.
        assert_eq!(
            idle_step(minutes(9 * 60), Duration::MAX, false),
            Idle::Leave
        );
    }

    #[test]
    fn workers_are_the_children_of_the_master() {
        let ps = "    1     0\n  602     1\n 7583   602\n 7584  7583\n 7585  7583\n17583  7584\n";
        assert_eq!(children_in(ps, 7583), vec![7584, 7585]);
        assert_eq!(children_in(ps, 602), vec![7583]);
        assert_eq!(children_in("", 602), Vec::<u32>::new());
        assert_eq!(
            children_in("  PID  PPID\nnot numbers\n", 602),
            Vec::<u32>::new()
        );
    }
}
