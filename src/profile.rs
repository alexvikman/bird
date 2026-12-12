//! `bird profile`: runs one request with Xdebug's profiler and says where its
//! time went, as text or JSON.
//!
//! Xdebug writes a cachegrind file: one block per finished call, children
//! before their parents, so the call tree can be built again from it. That
//! tree says what cachegrind viewers leave to the reader: which line of the
//! project's own code the time spent in the framework and in PHP comes from.

use std::collections::HashMap;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::config::{Config, XdebugMode};
use crate::paths::paths;
use crate::sites::{self, Site, Target};
use crate::ui::{self, bold, dim, green, yellow};
use crate::{control, php};

/// Sends a request to the Xdebug pool even when `bird xdebug` is off: someone
/// asked for this one. Only Bird's own CLI sends it; a page on another site
/// can't, since browsers ask before they send a header of their own.
pub const HEADER: &str = "x-bird-profile";

/// Xdebug's response header naming the file it writes.
const FILE_HEADER: &str = "x-xdebug-profile-filename";

/// Xdebug makes PHP many times slower, and a page worth profiling is slow.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

/// PHP goes on after the response has been sent (Laravel's terminate), and
/// the profile is complete only when it is done.
const FINISH_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Options {
    /// A URL, or a path on the site of the current directory.
    pub target: Option<String>,
    pub headers: Vec<String>,
    pub last: bool,
    pub top: usize,
    pub json: bool,
}

pub fn run(options: Options) -> Result<()> {
    let mut cfg = Config::load()?;
    let report = if options.last {
        last(&cfg, options.top)?
    } else {
        // The ports the daemon really listens on.
        let status = control::send(serde_json::json!({"cmd": "status"}))
            .context("could not profile (start Bird with `bird start`)")?;
        if let Some(port) = status["https_port"].as_u64() {
            cfg.https_port = port as u16;
        }
        if let Some(port) = status["http_port"].as_u64() {
            cfg.http_port = port as u16;
        }
        request(&cfg, &options)?
    };
    if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        report.print();
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The request

fn request(cfg: &Config, options: &Options) -> Result<Report> {
    let url = target_url(cfg, options.target.as_deref())?;
    let host = url.host_str().unwrap_or_default().to_string();
    let site = match sites::resolve_host(cfg, &host) {
        Some(Target::Site(site)) => site,
        Some(Target::Proxy(_)) => bail!("{host} is a proxy; only PHP sites can be profiled"),
        None => bail!("{host} is not a Bird site (see `bird sites`)"),
    };
    let Some((version, _)) = site.php_version(cfg) else {
        bail!("no PHP version is configured; run `bird php:install 8.4`");
    };
    if !php::has_xdebug(&version) {
        bail!(
            "PHP {version} has no Xdebug; `bird php:update {version}` installs Bird's build, which has it"
        );
    }
    if cfg.xdebug == XdebugMode::On {
        bail!(
            "`bird xdebug on` starts a debug session for every request and can't profile; \
             run `bird xdebug auto` (or `off`) first"
        );
    }

    let client = client(cfg, &host)?;
    let headers = headers(&options.headers)?;
    // The Xdebug pool has an opcache of its own, often empty: the first
    // request would mostly show PHP compiling the code.
    let (_, warmup) = send(&client, &url, &headers)?;
    if let Some(file) = warmup {
        let _ = std::fs::remove_file(file);
    }
    let (response, file) = send(&client, &url, &headers)?;
    let status = response.status().as_u16();
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .map(|v| String::from_utf8_lossy(v.as_bytes()).to_string());
    let Some(file) = file else {
        let hint = match &location {
            Some(to) => format!("it redirects to {to} before PHP runs"),
            None => "is it a static file? If Bird was just updated, \
                     `bird restart --daemon` starts the new version"
                .into(),
        };
        bail!("{url} answered {status}, but Xdebug wrote no profile: {hint}");
    };

    let text = wait_for(&file)?;
    let mut report = Report::new(&Profile::parse(&text)?, Some(&site), &file, options.top);
    report.request = Some(RequestInfo {
        url: url.to_string(),
        status,
        location,
        php: version,
    });
    Ok(report)
}

/// `https://app.test/orders` as it is; `/orders`, or nothing, on the site of
/// the current directory; `app.test/orders` with https.
fn target_url(cfg: &Config, target: Option<&str>) -> Result<reqwest::Url> {
    let target = target.unwrap_or("/");
    let url = if target.starts_with('/') {
        let dir = std::env::current_dir().context("could not determine the current directory")?;
        let Some(site) = sites::site_for_dir(cfg, &dir) else {
            bail!(
                "the current directory is not a Bird site; give the whole URL, e.g. \
                 `bird profile https://myapp.{}{target}`",
                cfg.tld
            );
        };
        format!("https://{}{target}", cfg.domain(&site.name))
    } else if target.contains("://") {
        target.to_string()
    } else {
        format!("https://{target}")
    };
    let mut url: reqwest::Url = url
        .parse()
        .with_context(|| format!("{url} is not a valid URL"))?;
    if url.port().is_none() {
        let (port, default) = match url.scheme() {
            "https" => (cfg.https_port, 443),
            "http" => (cfg.http_port, 80),
            other => bail!("can't profile a {other} URL"),
        };
        if port != default {
            let _ = url.set_port(Some(port));
        }
    }
    Ok(url)
}

/// Talks to Bird itself, whatever DNS and proxy settings say, and trusts
/// Bird's CA only.
fn client(cfg: &Config, host: &str) -> Result<reqwest::blocking::Client> {
    let ca = std::fs::read(paths().ca_cert()).context("could not read Bird's CA certificate")?;
    let address = if cfg.listen.is_unspecified() {
        Ipv4Addr::LOCALHOST
    } else {
        cfg.listen
    };
    Ok(reqwest::blocking::Client::builder()
        .user_agent(concat!("bird/", env!("CARGO_PKG_VERSION")))
        .tls_certs_only([reqwest::Certificate::from_pem(&ca)?])
        .resolve(host, SocketAddr::from((address, 0)))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()?)
}

/// The user's headers plus the profiler's trigger. It is a cookie, as a query
/// parameter would break signed URLs, and shares one header with theirs.
fn headers(given: &[String]) -> Result<reqwest::header::HeaderMap> {
    use reqwest::header::{COOKIE, HeaderMap, HeaderName, HeaderValue};
    let mut headers = HeaderMap::new();
    let mut cookies = vec!["XDEBUG_PROFILE=1".to_string()];
    for line in given {
        let parsed = line.split_once(':').and_then(|(name, value)| {
            let name = HeaderName::from_bytes(name.trim().as_bytes()).ok()?;
            let value = value.trim();
            Some((name, value, HeaderValue::from_str(value).ok()?))
        });
        // The value may be a secret: name the problem, not the header.
        let Some((name, text, value)) = parsed else {
            bail!("a header must look like \"Name: value\"");
        };
        if name == COOKIE {
            cookies.push(text.to_string());
        } else {
            headers.append(name, value);
        }
    }
    headers.insert(COOKIE, HeaderValue::from_str(&cookies.join("; "))?);
    headers.insert(HEADER, HeaderValue::from_static("1"));
    Ok(headers)
}

fn send(
    client: &reqwest::blocking::Client,
    url: &reqwest::Url,
    headers: &reqwest::header::HeaderMap,
) -> Result<(reqwest::blocking::Response, Option<PathBuf>)> {
    let mut response = client
        .get(url.clone())
        .headers(headers.clone())
        .send()
        .with_context(|| format!("could not load {url}"))?;
    std::io::copy(&mut response, &mut std::io::sink())
        .with_context(|| format!("could not load {url}"))?;
    let file = response
        .headers()
        .get(FILE_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(PathBuf::from);
    Ok((response, file))
}

/// Reads a profile once PHP has finished writing it.
fn wait_for(file: &Path) -> Result<String> {
    let deadline = Instant::now() + FINISH_TIMEOUT;
    loop {
        match read(file) {
            Ok(text) if is_complete(&text) => return Ok(text),
            _ if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(_) => bail!("{} is not complete; did PHP crash?", file.display()),
            Err(e) => return Err(e),
        }
    }
}

fn is_complete(text: &str) -> bool {
    let tail = text.trim_end().rsplit('\n').next().unwrap_or("");
    tail.starts_with("summary:")
}

fn read(file: &Path) -> Result<String> {
    let mut bytes = std::fs::read(file)
        .with_context(|| format!("could not read the profile {}", file.display()))?;
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(bytes.as_slice())
            .read_to_end(&mut plain)
            .with_context(|| format!("could not unpack the profile {}", file.display()))?;
        bytes = plain;
    }
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

/// The newest profile there is, e.g. of a page loaded in the browser.
fn last(cfg: &Config, top: usize) -> Result<Report> {
    let dir = paths().log().join("xdebug");
    let newest = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("cachegrind."))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max();
    let Some((_, file)) = newest else {
        bail!(
            "no profiles in {}; load a page with ?XDEBUG_PROFILE=1 (`bird xdebug auto`) first",
            dir.display()
        );
    };
    let profile = Profile::parse(&wait_for(&file)?)?;
    let site = Path::new(&profile.command)
        .parent()
        .filter(|dir| dir.is_absolute())
        .and_then(|dir| sites::site_for_dir(cfg, dir));
    Ok(Report::new(&profile, site.as_ref(), &file, top))
}

// ---------------------------------------------------------------------------
// Cachegrind

struct Function {
    name: String,
    /// Empty for PHP's own functions.
    file: String,
    /// Where it is defined.
    line: u32,
}

/// One call. Children come before their parent, so a call and everything
/// below it are the calls `first..=` its own index.
struct Call {
    function: usize,
    /// 10 ns units, as everything here.
    own: u64,
    total: u64,
    first: usize,
    /// The line in the caller.
    line: u32,
}

struct Profile {
    /// The script that ran.
    command: String,
    functions: Vec<Function>,
    calls: Vec<Call>,
    total: u64,
}

impl Profile {
    fn parse(text: &str) -> Result<Self> {
        if !text.contains("events: Time_(10ns)") {
            bail!("this is not a profile of Xdebug 3");
        }
        let mut files: HashMap<&str, &str> = HashMap::new();
        let mut ids: HashMap<&str, usize> = HashMap::new();
        let mut functions: Vec<Function> = Vec::new();
        let mut calls: Vec<Call> = Vec::new();
        // Finished calls whose parent has not finished yet.
        let mut open: Vec<usize> = Vec::new();
        let (mut command, mut summary) = ("", None);

        let mut file = "";
        let mut current: Option<Call> = None;
        let mut children: Vec<(usize, u32)> = Vec::new();
        let mut callee = None;

        for line in text.lines() {
            if let Some(v) = line.strip_prefix("cfl=") {
                file_of(&mut files, v);
            } else if let Some(v) = line.strip_prefix("cfn=") {
                callee = ids.get(split_id(v).0).copied();
            } else if line.starts_with("calls=") {
                // The cost follows on the next line.
            } else if let Some(v) = line.strip_prefix("fl=") {
                file = file_of(&mut files, v);
            } else if let Some(v) = line.strip_prefix("fn=") {
                finish(&mut calls, &mut open, current.take(), &mut children);
                let (id, name) = split_id(v);
                let function = *ids.entry(id).or_insert_with(|| {
                    functions.push(Function {
                        name: name.unwrap_or(id).to_string(),
                        file: if file == "php:internal" { "" } else { file }.to_string(),
                        line: 0,
                    });
                    functions.len() - 1
                });
                current = Some(Call {
                    function,
                    own: 0,
                    total: 0,
                    first: 0,
                    line: 0,
                });
                callee = None;
            } else if let Some(v) = line.strip_prefix("cmd: ") {
                command = v;
            } else if let Some(v) = line.strip_prefix("summary: ") {
                summary = v.split(' ').next().and_then(|v| v.parse::<u64>().ok());
            } else if let (Some(call), Some((line, cost))) = (current.as_mut(), cost(line)) {
                call.total += cost;
                match callee.take() {
                    Some(function) => children.push((function, line)),
                    None => {
                        call.own += cost;
                        functions[call.function].line = line;
                    }
                }
            }
        }
        finish(&mut calls, &mut open, current, &mut children);
        if calls.is_empty() {
            bail!("the profile has no calls in it");
        }
        let total = summary.unwrap_or_else(|| open.iter().map(|&i| calls[i].total).sum());
        Ok(Self {
            command: command.to_string(),
            functions,
            calls,
            total,
        })
    }

    /// Goes through the calls, parents first, with the calls each is inside of.
    fn walk(&self, mut visit: impl FnMut(&Call, &[usize])) {
        let mut above: Vec<usize> = Vec::new();
        for (i, call) in self.calls.iter().enumerate().rev() {
            while above.last().is_some_and(|&p| self.calls[p].first > i) {
                above.pop();
            }
            visit(call, &above);
            above.push(i);
        }
    }
}

/// `(12) name` or, once named, `(12)`.
fn split_id(value: &str) -> (&str, Option<&str>) {
    match value.split_once(") ") {
        Some((id, name)) => (id.trim_start_matches('('), Some(name)),
        None => (value.trim_matches(['(', ')']), None),
    }
}

fn file_of<'a>(files: &mut HashMap<&'a str, &'a str>, value: &'a str) -> &'a str {
    let (id, name) = split_id(value);
    if let Some(name) = name {
        files.insert(id, name);
    }
    files.get(id).copied().unwrap_or("")
}

/// `<line> <time> <memory>`
fn cost(line: &str) -> Option<(u32, u64)> {
    let mut parts = line.split(' ');
    let number = parts.next()?.parse().ok()?;
    // Xdebug's clock can step back a little: count that as no time.
    let time = parts.next()?.parse::<i64>().ok()?;
    Some((number, time.max(0) as u64))
}

/// Adds a call whose block has ended, and gives it its children: the last
/// calls that have no parent yet.
fn finish(
    calls: &mut Vec<Call>,
    open: &mut Vec<usize>,
    call: Option<Call>,
    children: &mut Vec<(usize, u32)>,
) {
    let Some(mut call) = call else { return };
    call.first = calls.len();
    for (function, line) in children.drain(..).rev() {
        match open.last() {
            Some(&child) if calls[child].function == function => {
                calls[child].line = line;
                call.first = calls[child].first;
                open.pop();
            }
            _ => break,
        }
    }
    open.push(calls.len());
    calls.push(call);
}

// ---------------------------------------------------------------------------
// The report

#[derive(Serialize)]
struct Report {
    #[serde(flatten)]
    request: Option<RequestInfo>,
    site: Option<String>,
    /// The PHP file that ran, e.g. public/index.php.
    script: String,
    /// The cachegrind file, for KCachegrind, PhpStorm and the like.
    profile: PathBuf,
    /// Milliseconds with Xdebug, which is much slower than without.
    total_ms: f64,
    /// The project's own functions, by the time they took with all they called.
    project: Vec<ProjectRow>,
    /// All functions, by the time spent in the function itself.
    hottest: Vec<HotRow>,
}

#[derive(Serialize)]
struct RequestInfo {
    url: String,
    status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<String>,
    php: String,
}

#[derive(Serialize)]
struct ProjectRow {
    function: String,
    file: String,
    line: u32,
    calls: u64,
    total_ms: f64,
    own_ms: f64,
    /// Of the whole request.
    percent: f64,
}

#[derive(Serialize)]
struct HotRow {
    function: String,
    /// None for PHP's own functions.
    file: Option<String>,
    line: Option<u32>,
    calls: u64,
    own_ms: f64,
    percent: f64,
    /// The lines of the project's code that led here, most time first.
    from: Vec<Origin>,
}

#[derive(Serialize)]
struct Origin {
    file: String,
    line: u32,
    calls: u64,
    own_ms: f64,
}

/// Origins listed per function.
const ORIGINS: usize = 3;

#[derive(Default, Clone, Copy)]
struct Sum {
    calls: u64,
    own: u64,
    total: u64,
}

impl Report {
    fn new(profile: &Profile, site: Option<&Site>, file: &Path, top: usize) -> Self {
        // PHP names files by their real path.
        let root = site.map(|s| s.path.canonicalize().unwrap_or_else(|_| s.path.clone()));
        let is_project: Vec<bool> = profile
            .functions
            .iter()
            .map(|f| {
                f.name != "{main}"
                    && root.as_deref().is_some_and(|root| {
                        Path::new(&f.file)
                            .strip_prefix(root)
                            .is_ok_and(|path| !path.starts_with("vendor"))
                    })
            })
            .collect();

        let mut sums = vec![Sum::default(); profile.functions.len()];
        let mut origins: HashMap<(usize, usize, u32), Sum> = HashMap::new();
        profile.walk(|call, above| {
            let sum = &mut sums[call.function];
            sum.calls += 1;
            sum.own += call.own;
            // What a function that calls itself took is in the outer call.
            if !above
                .iter()
                .any(|&p| profile.calls[p].function == call.function)
            {
                sum.total += call.total;
            }
            // The innermost project call, and the line it was at.
            let mut line = call.line;
            for &p in above.iter().rev() {
                let parent = &profile.calls[p];
                if is_project[parent.function] {
                    let origin = origins
                        .entry((call.function, parent.function, line))
                        .or_default();
                    origin.calls += 1;
                    origin.own += call.own;
                    break;
                }
                line = parent.line;
            }
        });

        let percent = |time: u64| round(100.0 * time as f64 / profile.total.max(1) as f64);
        let names = Names {
            root,
            views: views(profile, &is_project),
        };
        let ranked = |keep: &dyn Fn(usize) -> bool, key: &dyn Fn(&Sum) -> u64| {
            let mut order: Vec<usize> = (0..sums.len())
                .filter(|&f| keep(f) && key(&sums[f]) > 0)
                .collect();
            order.sort_by_key(|&f| std::cmp::Reverse(key(&sums[f])));
            order.truncate(top);
            order
        };

        let project = ranked(&|f| is_project[f], &|s| s.total)
            .into_iter()
            .map(|f| {
                let function = &profile.functions[f];
                ProjectRow {
                    function: names.function(function),
                    file: names.file(&function.file),
                    line: function.line,
                    calls: sums[f].calls,
                    total_ms: ms(sums[f].total),
                    own_ms: ms(sums[f].own),
                    percent: percent(sums[f].total),
                }
            })
            .collect();
        let hottest = ranked(&|_| true, &|s| s.own)
            .into_iter()
            .map(|f| {
                let function = &profile.functions[f];
                let mut from: Vec<_> = origins.iter().filter(|((of, ..), _)| *of == f).collect();
                from.sort_by_key(|((_, parent, line), s)| {
                    (std::cmp::Reverse(s.own), *parent, *line)
                });
                HotRow {
                    function: names.function(function),
                    file: (!function.file.is_empty()).then(|| names.file(&function.file)),
                    line: (!function.file.is_empty()).then_some(function.line),
                    calls: sums[f].calls,
                    own_ms: ms(sums[f].own),
                    percent: percent(sums[f].own),
                    from: from
                        .into_iter()
                        .take(ORIGINS)
                        .map(|((_, parent, line), sum)| Origin {
                            file: names.file(&profile.functions[*parent].file),
                            line: *line,
                            calls: sum.calls,
                            own_ms: ms(sum.own),
                        })
                        .collect(),
                }
            })
            .collect();
        Self {
            request: None,
            site: site.map(|s| s.name.clone()),
            script: names.file(&profile.command),
            profile: file.to_path_buf(),
            total_ms: ms(profile.total),
            project,
            hottest,
        }
    }

    fn print(&self) {
        if let Some(r) = &self.request {
            let status = r.status.to_string();
            let status = if r.status < 300 {
                green(&status)
            } else {
                yellow(&status)
            };
            let to = match &r.location {
                Some(to) => format!(" to {to}: this is a profile of the redirect"),
                None => String::new(),
            };
            println!("{} → {status}{to}", bold(&r.url));
        } else {
            let site = self.site.as_deref().unwrap_or("not a Bird site");
            println!("{} ({site})", bold(&self.script));
        }
        println!(
            "{:.0} ms with Xdebug, which slows PHP down: compare the shares, not the times",
            self.total_ms
        );
        println!("{}", dim(&self.profile.display().to_string()));

        println!("\n{}", bold("Your code, with everything it calls"));
        if self.project.is_empty() {
            println!("  {}", dim("none of the project's own functions ran"));
        } else {
            let rows: Vec<_> = self
                .project
                .iter()
                .map(|r| {
                    vec![
                        format!("{:.1}%", r.percent),
                        format!("{:.2} ms", r.total_ms),
                        r.calls.to_string(),
                        r.function.clone(),
                        dim(&format!("{}:{}", r.file, r.line)),
                    ]
                })
                .collect();
            ui::table(&["SHARE", "TIME", "CALLS", "FUNCTION", "WHERE"], &rows);
        }

        println!(
            "\n{}",
            bold("Where the time is spent, in the function itself")
        );
        let rows: Vec<_> = self
            .hottest
            .iter()
            .map(|r| {
                // Framework functions are called from all over: name a line
                // only when it stands for most of the time.
                let from = match r.from.first() {
                    Some(o) if o.own_ms * 2.0 >= r.own_ms => {
                        format!("{}:{} ({}×)", o.file, o.line, o.calls)
                    }
                    _ => String::new(),
                };
                let function = match (&r.file, r.line) {
                    (Some(file), Some(line)) if r.function.ends_with("{closure}") => {
                        format!("{} {}", r.function, dim(&format!("{file}:{line}")))
                    }
                    _ => r.function.clone(),
                };
                vec![
                    format!("{:.1}%", r.percent),
                    format!("{:.2} ms", r.own_ms),
                    r.calls.to_string(),
                    function,
                    dim(&from),
                ]
            })
            .collect();
        ui::table(
            &["SHARE", "TIME", "CALLS", "FUNCTION", "MOSTLY FROM"],
            &rows,
        );
    }
}

/// 10 ns units as milliseconds.
fn ms(time: u64) -> f64 {
    (time as f64 / 100.0).round() / 1000.0
}

fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// How files and functions are shown: relative to the project, and compiled
/// Blade views under the name of their template.
struct Names {
    root: Option<PathBuf>,
    views: HashMap<String, String>,
}

impl Names {
    fn file(&self, file: &str) -> String {
        let file = self.views.get(file).map_or(file, String::as_str);
        self.root
            .as_deref()
            .and_then(|root| Path::new(file).strip_prefix(root).ok())
            .map_or_else(|| file.to_string(), |p| p.display().to_string())
    }

    fn function(&self, function: &Function) -> String {
        let name = function.name.trim_start_matches("php::");
        if let Some(at) = name.find("{closure:") {
            return format!("{}{{closure}}", &name[..at]);
        }
        match name.split_once("::/") {
            Some((include, file)) => format!("{include} {}", self.file(&format!("/{file}"))),
            None => name.to_string(),
        }
    }
}

/// Compiled Blade views, whose names are hashes, and the templates they say
/// they come from (`/**PATH … ENDPATH**/` at the end).
fn views(profile: &Profile, is_project: &[bool]) -> HashMap<String, String> {
    profile
        .functions
        .iter()
        .zip(is_project)
        .filter(|(f, project)| **project && f.file.contains("/storage/framework/views/"))
        .filter_map(|(f, _)| {
            let code = std::fs::read_to_string(&f.file).ok()?;
            Some((f.file.clone(), template(&code)?.to_string()))
        })
        .collect()
}

fn template(compiled: &str) -> Option<&str> {
    let (_, path) = compiled.rsplit_once("/**PATH ")?;
    Some(path.split_once(" ENDPATH**/")?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sites::SiteKind;

    /// {main} calls App\A->run (which queries twice, through the framework)
    /// and App\A->fib, which calls itself.
    const PROFILE: &str = "version: 1
creator: xdebug 3.5.3 (PHP 8.5.13)
cmd: /bird-test/app/public/index.php
part: 1
positions: line

events: Time_(10ns) Memory_(bytes)

fl=(1) php:internal
fn=(1) php::PDOStatement->execute
9 300000 0

fl=(2) /bird-test/app/vendor/db.php
fn=(2) DB->select
5 10000 0
cfl=(1)
cfn=(1)
calls=1 0 0
9 300000 0

fl=(1)
fn=(1)
9 200000 0

fl=(2)
fn=(2)
5 10000 0
cfl=(1)
cfn=(1)
calls=1 0 0
9 200000 0

fl=(3) /bird-test/app/app/A.php
fn=(3) App\\A->run
20 30000 0
cfl=(2)
cfn=(2)
calls=1 0 0
22 310000 0
cfl=(2)
cfn=(2)
calls=1 0 0
22 210000 0

fl=(3)
fn=(4) App\\A->fib
40 20000 0

fl=(3)
fn=(4)
40 30000 0
cfl=(3)
cfn=(4)
calls=1 0 0
41 20000 0

fl=(4) /bird-test/app/public/index.php
fn=(5) {main}
1 100000 0
cfl=(3)
cfn=(3)
calls=1 0 0
3 550000 0
cfl=(3)
cfn=(4)
calls=1 0 0
4 50000 0

summary: 1000000 538520

";

    fn report(top: usize) -> Report {
        let site = Site {
            name: "app".into(),
            path: "/bird-test/app".into(),
            kind: SiteKind::Linked,
            isolated_php: None,
            secure: false,
        };
        let profile = Profile::parse(PROFILE).unwrap();
        Report::new(&profile, Some(&site), Path::new("/p"), top)
    }

    #[test]
    fn counts_the_projects_own_functions_once() {
        let r = report(10);
        assert_eq!(r.total_ms, 10.0);
        // Neither {main} nor the framework.
        let names: Vec<_> = r.project.iter().map(|p| p.function.as_str()).collect();
        assert_eq!(names, ["App\\A->run", "App\\A->fib"]);
        let run = &r.project[0];
        assert_eq!((run.file.as_str(), run.line), ("app/A.php", 20));
        assert_eq!((run.total_ms, run.own_ms, run.percent), (5.5, 0.3, 55.0));
        // The inner call of a recursion is part of the outer one.
        let fib = &r.project[1];
        assert_eq!((fib.calls, fib.total_ms, fib.own_ms), (2, 0.5, 0.5));
    }

    #[test]
    fn traces_time_to_the_line_in_the_project() {
        let r = report(1);
        assert_eq!(r.hottest.len(), 1);
        let query = &r.hottest[0];
        assert_eq!(query.function, "PDOStatement->execute");
        assert_eq!(query.file, None);
        assert_eq!((query.calls, query.own_ms, query.percent), (2, 5.0, 50.0));
        assert_eq!(query.from.len(), 1);
        let from = &query.from[0];
        assert_eq!((from.file.as_str(), from.line), ("app/A.php", 22));
        assert_eq!((from.calls, from.own_ms), (2, 5.0));
    }

    #[test]
    fn refuses_what_is_no_profile_and_notices_an_unfinished_one() {
        assert!(Profile::parse("version: 1\n").is_err());
        assert!(is_complete(PROFILE));
        assert!(!is_complete(PROFILE.split("summary").next().unwrap()));
        assert!(!is_complete(""));
    }

    #[test]
    fn shows_short_names() {
        let names = Names {
            root: Some("/code/app".into()),
            views: HashMap::from([(
                "/code/app/storage/framework/views/ab12.php".into(),
                "/code/app/resources/views/home.blade.php".into(),
            )]),
        };
        let shown = |name: &str| {
            names.function(&Function {
                name: name.into(),
                file: String::new(),
                line: 0,
            })
        };
        assert_eq!(shown("php::usleep"), "usleep");
        assert_eq!(
            shown("App\\A::{closure:/code/app/app/A.php:7-9}"),
            "App\\A::{closure}"
        );
        assert_eq!(
            shown("require::/code/app/storage/framework/views/ab12.php"),
            "require resources/views/home.blade.php"
        );
        assert_eq!(shown("App\\A::go"), "App\\A::go");
        assert_eq!(
            template("<p></p><?php /**PATH /a/b.blade.php ENDPATH**/ ?>"),
            Some("/a/b.blade.php")
        );
    }

    #[test]
    fn the_trigger_shares_the_cookie_header() {
        let h = headers(&["Cookie: a=1".into(), "Accept: text/html".into()]).unwrap();
        assert_eq!(h["cookie"], "XDEBUG_PROFILE=1; a=1");
        assert_eq!(h["accept"], "text/html");
        assert_eq!(h[HEADER], "1");
        // The message must not repeat what could be a token.
        let error = headers(&["secret".into()]).unwrap_err().to_string();
        assert!(!error.contains("secret"));
    }
}
