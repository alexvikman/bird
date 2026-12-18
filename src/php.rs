//! PHP versions: naming, resolution per directory, and installation.
//!
//! PHP comes from Bird's own builds (php-builds/, published as the `php`
//! GitHub release with a signed `manifest.json` carrying sha256 sums). A
//! dl.static-php.dev distribution still works as `php_mirror`, without
//! checksums and with fewer extensions.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::config::Config;
use crate::paths::paths;
use crate::sites;
use crate::ui;

/// Normalizes user input to a `major.minor` version: `8.4.3`, `84`, `php8.4` → `8.4`.
pub fn normalize(input: &str) -> Option<String> {
    let s = input
        .trim()
        .trim_start_matches("php")
        .trim_start_matches('@');
    let (major, minor) = if let Some((major, rest)) = s.split_once('.') {
        let minor: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        (major.to_string(), minor)
    } else if s.len() == 2 && s.chars().all(|c| c.is_ascii_digit()) {
        (s[..1].to_string(), s[1..].to_string())
    } else {
        return None;
    };
    let major: u32 = major.parse().ok()?;
    let minor: u32 = minor.parse().ok()?;
    (5..=9).contains(&major).then(|| format!("{major}.{minor}"))
}

pub fn require_normalized(input: &str) -> Result<String> {
    normalize(input).ok_or_else(|| anyhow!("'{input}' is not a PHP version (expected e.g. 8.4)"))
}

fn version_key(v: &str) -> Vec<u32> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Reads a `.php-version` file in `dir` (as used by phpenv, asdf, Forge...).
pub fn read_php_version_file(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(".php-version")).ok()?;
    normalize(text.lines().next()?)
}

fn find_php_version_file(start: &Path) -> Option<(String, PathBuf)> {
    start
        .ancestors()
        .find_map(|dir| read_php_version_file(dir).map(|v| (v, dir.join(".php-version"))))
}

#[derive(Debug, Clone)]
pub struct Installed {
    /// `8.4`
    pub minor: String,
    /// `8.4.23`
    pub version: String,
    /// Where the build came from: `bird` or `static-php`.
    pub source: String,
    /// Which build of `version` (the sha256 of its cli archive), for Bird's
    /// builds; a rebuild with more extensions keeps the PHP version.
    pub build: Option<String>,
}

pub fn installed() -> Vec<Installed> {
    let Ok(entries) = std::fs::read_dir(paths().php_root()) else {
        return Vec::new();
    };
    let mut out: Vec<Installed> = entries
        .flatten()
        .filter_map(|e| {
            let minor = e.file_name().to_string_lossy().to_string();
            normalize(&minor).filter(|n| *n == minor)?;
            if !paths().php_binary(&minor).is_file() {
                return None;
            }
            let read = |file: &str| {
                std::fs::read_to_string(e.path().join(file))
                    .ok()
                    .map(|s| s.trim().to_string())
            };
            let version = read("VERSION").unwrap_or_else(|| minor.clone());
            // Installs from before Bird had its own builds have no SOURCE file.
            let source = read("SOURCE").unwrap_or_else(|| SOURCE_STATIC_PHP.into());
            let build = read("BUILD");
            Some(Installed {
                minor,
                version,
                source,
                build,
            })
        })
        .collect();
    out.sort_by_key(|i| version_key(&i.minor));
    out
}

pub fn is_installed(minor: &str) -> bool {
    paths().php_binary(minor).is_file()
}

/// Which PHP version applies in `dir`, and a human-readable reason.
pub fn resolve_for_dir(cfg: &Config, dir: &Path) -> Option<(String, String)> {
    if let Some(v) = std::env::var("BIRD_PHP").ok().and_then(|v| normalize(&v)) {
        return Some((v, "BIRD_PHP environment variable".into()));
    }
    if let Some(site) = sites::site_for_dir(cfg, dir)
        && let Some((v, source)) = site.php_version(cfg)
    {
        let why = match source {
            sites::PhpSource::Isolated => format!("site {} is isolated", cfg.domain(&site.name)),
            sites::PhpSource::PhpVersionFile => format!("{}/.php-version", site.path.display()),
            sites::PhpSource::Global => "global default".into(),
        };
        return Some((v, why));
    }
    if let Some((v, file)) = find_php_version_file(dir) {
        return Some((v, file.display().to_string()));
    }
    cfg.php.clone().map(|v| (v, "global default".into()))
}

// ---------------------------------------------------------------------------
// Installation

fn platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-aarch64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", _) => "linux-x86_64",
        _ => "unsupported",
    }
}

pub const DEFAULT_MIRROR: &str = "https://github.com/alexvikman/bird/releases/download/php";
pub const SOURCE_BIRD: &str = "bird";
pub const SOURCE_STATIC_PHP: &str = "static-php";

enum Mirror<'a> {
    /// Bird's own builds: `<base>/manifest.json` plus the archives next to it.
    Manifest(&'a str),
    /// A dl.static-php.dev distribution (directory listing, no checksums).
    StaticPhp(&'a str),
}

fn mirror(cfg: &Config) -> Mirror<'_> {
    let base = cfg.php_mirror.trim_end_matches('/');
    if base.contains("dl.static-php.dev") {
        Mirror::StaticPhp(base)
    } else {
        Mirror::Manifest(base)
    }
}

/// `bird` or `static-php`, depending on `php_mirror`.
pub fn mirror_source(cfg: &Config) -> &'static str {
    match mirror(cfg) {
        Mirror::Manifest(_) => SOURCE_BIRD,
        Mirror::StaticPhp(_) => SOURCE_STATIC_PHP,
    }
}

pub(crate) fn http() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(concat!("bird/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

const MANIFEST_SCHEMA: u32 = 1;

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    /// When it was published (`2026-10-22T09:52:05Z`).
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    latest: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    builds: Vec<Build>,
}

#[derive(Deserialize)]
struct Build {
    version: String,
    platform: String,
    cli: Asset,
    fpm: Asset,
    #[serde(default)]
    shared_extensions: BTreeMap<String, Asset>,
}

#[derive(Deserialize)]
struct Asset {
    file: String,
    sha256: String,
    size: u64,
}

fn fetch_manifest(base: &str) -> Result<Manifest> {
    let client = http()?;
    let url = format!("{base}/manifest.json");
    let body = fetch(&client, &url, MAX_MANIFEST)?;
    // Bird's own builds count only with a signature from a key compiled into
    // Bird: the manifest's sha256 sums then vouch for every archive. A custom
    // mirror is trusted as configured.
    let signature = if base == DEFAULT_MIRROR {
        let sig_url = format!("{url}.sig");
        let sig = fetch(&client, &sig_url, MAX_SIGNATURE)
            .context("not trusting an unsigned PHP manifest")?;
        Some(String::from_utf8(sig).context("the manifest signature is not text")?)
    } else {
        None
    };
    let manifest = check_manifest(&url, &body, signature.as_deref(), crate::signing::PHP_KEYS)?;
    if signature.is_some() {
        check_not_rolled_back(manifest.updated_at.as_deref(), &seen_manifest_file())?;
    }
    Ok(manifest)
}

/// The most Bird reads of a manifest (the real one is well under 1 MB) and
/// of its signature, both fetched before anything vouches for them.
const MAX_MANIFEST: u64 = 16 << 20;
const MAX_SIGNATURE: u64 = 64 << 10;

/// The most Bird downloads for a file whose size it doesn't know beforehand
/// (PHP and Bird archives are some tens of MB).
pub(crate) const MAX_DOWNLOAD: u64 = 512 << 20;

/// Fetches a small file into memory, refusing more than `max` bytes.
pub(crate) fn fetch(client: &reqwest::blocking::Client, url: &str, max: u64) -> Result<Vec<u8>> {
    let resp = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .with_context(|| format!("could not fetch {url}"))?;
    let mut body = Vec::new();
    resp.take(max + 1)
        .read_to_end(&mut body)
        .with_context(|| format!("could not fetch {url}"))?;
    if body.len() as u64 > max {
        bail!("{url} is larger than the {max} bytes Bird accepts for it");
    }
    Ok(body)
}

/// Where the date of the newest signed manifest seen so far is kept.
fn seen_manifest_file() -> PathBuf {
    paths().php_root().join(".manifest-seen")
}

/// `2026-10-22T09:52:05Z`, the one format manifest.py writes; such dates
/// compare as text.
fn is_manifest_date(s: &str) -> bool {
    s.len() == 20
        && s.bytes().zip("0000-00-00T00:00:00Z".bytes()).all(|(b, p)| {
            if p == b'0' {
                b.is_ascii_digit()
            } else {
                b == p
            }
        })
}

/// Refuses a signed manifest older than one this Bird has seen before, and
/// remembers the newest. An old manifest still carries a valid signature, so
/// whoever can replace the files of the release (without the signing key)
/// could otherwise serve one, and `bird php:update` would move to old PHP
/// builds with known holes.
fn check_not_rolled_back(updated_at: Option<&str>, seen_file: &Path) -> Result<()> {
    let seen = std::fs::read_to_string(seen_file)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| is_manifest_date(s));
    let current = updated_at.filter(|d| is_manifest_date(d));
    match (seen.as_deref(), current) {
        (Some(seen), Some(current)) if current < seen => bail!(
            "the PHP manifest is from {current}, older than the one from {seen} this Bird has \
             already seen; not trusting a rollback (if the date really went back, delete {})",
            seen_file.display()
        ),
        (Some(seen), None) => bail!(
            "the PHP manifest has no date, and this Bird has already seen one from {seen}; \
             not trusting a rollback"
        ),
        (seen, Some(current)) if seen != Some(current) => {
            // Best effort: before `bird install` there is no ~/.bird/php yet.
            let _ = std::fs::write(seen_file, format!("{current}\n"));
        }
        _ => {}
    }
    Ok(())
}

/// Verifies `signature` (when given) over the raw manifest bytes, then parses
/// them. Nothing in the manifest is read before the signature checks out.
fn check_manifest(
    url: &str,
    body: &[u8],
    signature: Option<&str>,
    keys: &[&str],
) -> Result<Manifest> {
    if let Some(signature) = signature {
        crate::signing::verify(body, signature, crate::signing::PHP_NAMESPACE, keys)
            .with_context(|| format!("the signature of {url} is not valid; not trusting it"))?;
    }
    let manifest: Manifest = serde_json::from_slice(body)
        .with_context(|| format!("{url} is not a valid PHP manifest"))?;
    if manifest.schema != MANIFEST_SCHEMA {
        bail!(
            "{url} has manifest schema {}, this bird understands {MANIFEST_SCHEMA}; update bird",
            manifest.schema
        );
    }
    Ok(manifest)
}

#[derive(Debug, Clone)]
pub struct Remote {
    /// `8.4.26`
    pub version: String,
    /// Build id (cli archive sha256), when the mirror has a manifest.
    pub build: Option<String>,
}

/// Latest available patch release per minor version on the mirror.
pub fn available(cfg: &Config) -> Result<BTreeMap<String, String>> {
    Ok(available_builds(cfg)?
        .into_iter()
        .map(|(minor, r)| (minor, r.version))
        .collect())
}

/// Like `available`, with the build id of each latest release.
pub fn available_builds(cfg: &Config) -> Result<BTreeMap<String, Remote>> {
    match mirror(cfg) {
        Mirror::Manifest(base) => {
            let manifest = fetch_manifest(base)?;
            Ok(manifest
                .latest
                .iter()
                .filter_map(|(minor, platforms)| {
                    let version = platforms.get(platform())?.clone();
                    let build = manifest
                        .builds
                        .iter()
                        .find(|b| b.version == version && b.platform == platform())
                        .map(|b| b.cli.sha256.to_ascii_lowercase());
                    Some((minor.clone(), Remote { version, build }))
                })
                .collect())
        }
        Mirror::StaticPhp(base) => Ok(static_php_available(base)?
            .into_iter()
            .map(|(minor, version)| {
                (
                    minor,
                    Remote {
                        version,
                        build: None,
                    },
                )
            })
            .collect()),
    }
}

impl Installed {
    /// Whether `remote` is a different build than this install: another
    /// version, another source, or a rebuild of the same version.
    pub fn outdated(&self, remote: &Remote, mirror_source: &str) -> bool {
        self.version != remote.version
            || self.source != mirror_source
            || (remote.build.is_some() && self.build != remote.build)
    }
}

#[derive(Deserialize)]
struct MirrorEntry {
    name: String,
}

fn static_php_available(base: &str) -> Result<BTreeMap<String, String>> {
    let url = format!("{base}/?format=json");
    let entries: Vec<MirrorEntry> = http()?
        .get(&url)
        .send()
        .and_then(|r| r.error_for_status())
        .with_context(|| format!("could not fetch PHP index from {url}"))?
        .json()
        .context("unexpected PHP index format")?;
    let names: std::collections::HashSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    let suffix = format!("-fpm-{}.tar.gz", platform());
    let mut latest: BTreeMap<String, String> = BTreeMap::new();
    for name in &names {
        let Some(full) = name
            .strip_prefix("php-")
            .and_then(|n| n.strip_suffix(&suffix))
        else {
            continue;
        };
        if !names.contains(format!("php-{full}-cli-{}.tar.gz", platform()).as_str()) {
            continue;
        }
        let Some(minor) = normalize(full) else {
            continue;
        };
        let newer = latest
            .get(&minor)
            .is_none_or(|cur| version_key(full) > version_key(cur));
        if newer {
            latest.insert(minor, full.to_string());
        }
    }
    Ok(latest)
}

fn not_available(minor: &str, available: impl Iterator<Item = String>) -> anyhow::Error {
    let list: Vec<String> = available.collect();
    anyhow!(
        "PHP {minor} is not available for {}. Available: {}",
        platform(),
        if list.is_empty() {
            "none".into()
        } else {
            list.join(", ")
        }
    )
}

/// Downloads and installs (or updates) PHP `minor`. Returns the full version installed.
pub fn install(cfg: &Config, minor: &str) -> Result<String> {
    let dir = paths().php_dir(minor);
    let fresh = !dir.exists();
    let result = install_into(cfg, minor, &dir);
    if result.is_err() && fresh {
        // Leave no half-installed version behind (an update keeps the old one).
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

fn install_into(cfg: &Config, minor: &str, dir: &Path) -> Result<String> {
    let bin = dir.join("bin");
    let (full, source, build_id) = match mirror(cfg) {
        Mirror::Manifest(base) => {
            let manifest = fetch_manifest(base)?;
            let full = manifest
                .latest
                .get(minor)
                .and_then(|p| p.get(platform()))
                .cloned()
                .ok_or_else(|| {
                    let mut minors: Vec<String> = manifest
                        .latest
                        .iter()
                        .filter(|(_, p)| p.contains_key(platform()))
                        .map(|(m, _)| m.clone())
                        .collect();
                    minors.sort_by_key(|v| version_key(v));
                    not_available(minor, minors.into_iter())
                })?;
            let build = manifest
                .builds
                .iter()
                .find(|b| b.version == full && b.platform == platform())
                .with_context(|| format!("manifest lists PHP {full} but has no build for it"))?;
            std::fs::create_dir_all(&bin)?;
            let cli = download_verified(base, &build.cli, &format!("PHP {full} cli"))?;
            progress_step(format!("Extracting PHP {full} cli"));
            extract_binary(&cli, "php", &bin.join("php"))?;
            extract_licenses(&cli, &dir.join("licenses"))?;
            let fpm = download_verified(base, &build.fpm, &format!("PHP {full} fpm"))?;
            progress_step(format!("Extracting PHP {full} fpm"));
            extract_binary(&fpm, "php-fpm", &bin.join("php-fpm"))?;
            // Optional extensions (Xdebug) are installed but stay disabled.
            let modules = dir.join("modules");
            for (ext, asset) in &build.shared_extensions {
                std::fs::create_dir_all(&modules)?;
                let archive = download_verified(base, asset, &format!("{ext} for PHP {full}"))?;
                let so = format!("{ext}.so");
                progress_step(format!("Extracting {ext} for PHP {full}"));
                extract_binary(&archive, &so, &modules.join(&so))?;
            }
            (
                full,
                SOURCE_BIRD,
                Some(build.cli.sha256.to_ascii_lowercase()),
            )
        }
        Mirror::StaticPhp(base) => {
            let available = static_php_available(base)?;
            let full = available
                .get(minor)
                .cloned()
                .ok_or_else(|| not_available(minor, available.keys().cloned()))?;
            std::fs::create_dir_all(&bin)?;
            for (kind, binary) in [("cli", "php"), ("fpm", "php-fpm")] {
                let url = format!("{base}/php-{full}-{kind}-{}.tar.gz", platform());
                let archive = download(&url, &format!("PHP {full} {kind}"), MAX_DOWNLOAD)?;
                progress_step(format!("Extracting PHP {full} {kind}"));
                extract_binary(&archive, binary, &bin.join(binary))
                    .with_context(|| format!("could not extract {binary} from {url}"))?;
            }
            (full, SOURCE_STATIC_PHP, None)
        }
    };
    write_managed_ini(minor, cfg)?;
    if has_xdebug(minor) {
        write_xdebug_ini(minor, cfg.xdebug == crate::config::XdebugMode::On)?;
    }
    std::fs::write(dir.join("VERSION"), format!("{full}\n"))?;
    std::fs::write(dir.join("SOURCE"), format!("{source}\n"))?;
    match build_id {
        Some(id) => std::fs::write(dir.join("BUILD"), format!("{id}\n"))?,
        None => {
            let _ = std::fs::remove_file(dir.join("BUILD"));
        }
    }
    let ini = paths().php_ini(minor);
    if !ini.exists() {
        std::fs::write(&ini, default_ini(minor))?;
    }
    Ok(full)
}

/// Settings Bird owns, rewritten on install/update and by `bird opcache` and
/// `bird php:limits` (php.ini stays the user's). conf.d is parsed after
/// php.ini, so these win over php.ini.
const MANAGED_INI: &str = "00-bird.ini";

/// Limits Bird sets for one PHP version; unset ones are left to php.ini.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    /// memory_limit in MB, -1 for no limit.
    pub memory_mb: Option<i64>,
    /// upload_max_filesize and post_max_size in MB.
    pub upload_mb: Option<u64>,
}

impl Limits {
    pub fn for_version(cfg: &Config, minor: &str) -> Self {
        Self {
            memory_mb: cfg.php_memory_mb_for(minor),
            upload_mb: cfg.php_upload_mb_for(minor),
        }
    }
}

pub fn managed_ini(opcache: bool, limits: Limits, ca_bundle: Option<&Path>) -> String {
    let enable = u8::from(opcache);
    let mut ini = format!(
        "; Managed by Bird and rewritten on install/update, `bird opcache on|off`\n\
         ; and `bird php:limits`. conf.d is read after php.ini, so override these\n\
         ; in a later file, e.g. conf.d/99-local.ini.\n\
         \n\
         ; Opcache checks every file's modification time on every request\n\
         ; (revalidate_freq = 0), so code changes show up on the next request.\n\
         opcache.enable = {enable}\n\
         opcache.validate_timestamps = 1\n\
         opcache.revalidate_freq = 0\n\
         opcache.memory_consumption = 256\n\
         opcache.max_accelerated_files = 50000\n\
         \n\
         ; imagick sleeps 10 ms every time PHP exits, to let ImageMagick's\n\
         ; OpenMP threads finish. Bird's builds have none, so that only made\n\
         ; every php, artisan and composer command 10 ms slower.\n\
         imagick.shutdown_sleep_count = 0\n"
    );
    if let Some(path) = ca_bundle {
        let path = path.display();
        ini.push_str(&format!(
            "\n; Trusted roots for outgoing TLS (curl, file_get_contents, sockets):\n\
             ; the system's plus Bird's CA, so sites can call https://<site>.test.\n\
             openssl.cafile = \"{path}\"\n\
             curl.cainfo = \"{path}\"\n"
        ));
    }
    if limits.memory_mb.is_some() || limits.upload_mb.is_some() {
        ini.push_str("\n; `bird php:limits` (the app's PHP page)\n");
    }
    if let Some(mb) = limits.memory_mb {
        let value = if mb < 0 {
            "-1".into()
        } else {
            format!("{mb}M")
        };
        ini.push_str(&format!("memory_limit = {value}\n"));
    }
    if let Some(mb) = limits.upload_mb {
        // A form posting the file is a little larger than the file itself;
        // the same size for both is what users expect from one setting.
        ini.push_str(&format!(
            "upload_max_filesize = {mb}M\npost_max_size = {mb}M\n"
        ));
    }
    ini
}

pub fn write_managed_ini(minor: &str, cfg: &Config) -> Result<()> {
    let ca_bundle = crate::tls::write_ca_bundle(&cfg.tld);
    write_managed_ini_in(&paths().php_dir(minor), minor, cfg, ca_bundle.as_deref())
}

/// `write_managed_ini` for a PHP version's directory anywhere (migrations
/// get their own home). A CA bundle the user set in php.ini is theirs to
/// keep: Bird then sets none, where conf.d would win over it.
pub fn write_managed_ini_in(
    php_dir: &Path,
    minor: &str,
    cfg: &Config,
    ca_bundle: Option<&Path>,
) -> Result<()> {
    let ca_bundle = ca_bundle.filter(|_| own_ca_bundle_in(php_dir).is_none());
    let conf_d = php_dir.join("conf.d");
    std::fs::create_dir_all(&conf_d)?;
    std::fs::write(
        conf_d.join(MANAGED_INI),
        managed_ini(cfg.opcache, Limits::for_version(cfg, minor), ca_bundle),
    )?;
    Ok(())
}

/// Rewrites 00-bird.ini for every installed PHP version, e.g. after `bird
/// install` or a config change. The CA bundle is built once for all of them.
pub fn write_managed_inis(cfg: &Config) -> Result<()> {
    let ca_bundle = crate::tls::write_ca_bundle(&cfg.tld);
    for i in installed() {
        write_managed_ini_in(
            &paths().php_dir(&i.minor),
            &i.minor,
            cfg,
            ca_bundle.as_deref(),
        )?;
    }
    Ok(())
}

/// The CA bundle a PHP version's php.ini names, if the user chose one: any
/// but the system's, which Bird's own php.ini files used to set.
pub fn own_ca_bundle_in(php_dir: &Path) -> Option<String> {
    own_ca_bundle(&std::fs::read_to_string(php_dir.join("php.ini")).ok()?)
}

fn own_ca_bundle(php_ini: &str) -> Option<String> {
    ["openssl.cafile", "curl.cainfo"]
        .iter()
        .filter_map(|key| ini_value(php_ini, key))
        .map(|value| value.trim_matches(['"', '\'']).to_string())
        .find(|path| !path.is_empty() && !crate::tls::SYSTEM_CA_BUNDLES.contains(&path.as_str()))
}

/// A size from php.ini (`512M`, `1G`, `-1`, or bytes) in MB; -1 stays -1.
pub fn ini_size_mb(value: &str) -> Option<i64> {
    let value = value.trim().trim_matches('"');
    if value == "-1" {
        return Some(-1);
    }
    let (digits, unit) = match value.char_indices().last()? {
        (i, c) if c.is_ascii_alphabetic() => (&value[..i], c.to_ascii_uppercase()),
        _ => (value, 'B'),
    };
    let n: i64 = digits.trim().parse().ok()?;
    match unit {
        'B' => Some(n >> 20),
        'K' => Some(n >> 10),
        'M' => Some(n),
        'G' => Some(n << 10),
        _ => None,
    }
}

/// The last value of `key` in a PHP version's php.ini (what applies when
/// Bird sets nothing).
pub fn php_ini_value(minor: &str, key: &str) -> Option<String> {
    ini_value(&std::fs::read_to_string(paths().php_ini(minor)).ok()?, key)
}

/// The last value of `key` in an ini file's text.
fn ini_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| line.split(';').next())
        .filter_map(|line| line.split_once('='))
        .filter(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim().to_string())
        .next_back()
}

/// The limits a PHP version runs with: Bird's, else its php.ini's (in MB).
pub fn effective_limits(cfg: &Config, minor: &str) -> (Option<i64>, Option<i64>) {
    let set = Limits::for_version(cfg, minor);
    let memory = set
        .memory_mb
        .or_else(|| php_ini_value(minor, "memory_limit").and_then(|v| ini_size_mb(&v)));
    let upload = set
        .upload_mb
        .map(|mb| mb as i64)
        .or_else(|| php_ini_value(minor, "upload_max_filesize").and_then(|v| ini_size_mb(&v)));
    (memory, upload)
}

pub fn xdebug_so(minor: &str) -> PathBuf {
    paths().php_dir(minor).join("modules/xdebug.so")
}

pub fn pcov_so(minor: &str) -> PathBuf {
    paths().php_dir(minor).join("modules/pcov.so")
}

pub fn has_xdebug(minor: &str) -> bool {
    xdebug_so(minor).is_file()
}

/// Ini directory loading Xdebug, read before conf.d (so conf.d can
/// override e.g. `xdebug.client_port`). Only the Xdebug pool and
/// `bird debug` use it.
pub fn xdebug_ini_dir(minor: &str) -> PathBuf {
    paths().php_dir(minor).join("xdebug.d")
}

fn xdebug_ini(home: &Path, minor: &str, always: bool) -> String {
    // On every request (`on`), profiling and tracing would write a file per
    // request; with triggers (`auto`) they run only when asked for.
    let (mode, start) = if always {
        ("debug,develop", "yes")
    } else {
        ("debug,develop,profile,trace", "trigger")
    };
    format!(
        "; Managed by Bird (`bird xdebug auto|on|off`). Loaded only by the Xdebug\n\
         ; pool and `bird debug`; override settings in conf.d/99-local.ini.\n\
         zend_extension = {so}\n\
         xdebug.mode = {mode}\n\
         xdebug.start_with_request = {start}\n\
         xdebug.client_host = 127.0.0.1\n\
         xdebug.client_port = 9003\n\
         xdebug.output_dir = {out}\n\
         ; With the time (%u) in it: one PHP-FPM worker (%p) serves many requests,\n\
         ; and each profile would replace the one before.\n\
         xdebug.profiler_output_name = cachegrind.out.%u.%p\n",
        so = home
            .join("php")
            .join(minor)
            .join("modules/xdebug.so")
            .display(),
        out = home.join("log/xdebug").display(),
    )
}

pub fn write_xdebug_ini(minor: &str, always: bool) -> Result<()> {
    write_xdebug_ini_in(&paths().home, minor, always)
}

/// `write_xdebug_ini` for a Bird home anywhere (migrations get their own).
pub fn write_xdebug_ini_in(home: &Path, minor: &str, always: bool) -> Result<()> {
    let dir = home.join("php").join(minor).join("xdebug.d");
    std::fs::create_dir_all(&dir)?;
    std::fs::create_dir_all(home.join("log/xdebug"))?;
    std::fs::write(dir.join("xdebug.ini"), xdebug_ini(home, minor, always))?;
    Ok(())
}

/// PHP_INI_SCAN_DIR for running with Xdebug: xdebug.d, then conf.d.
pub fn xdebug_scan_dirs(minor: &str) -> Result<std::ffi::OsString> {
    if !has_xdebug(minor) {
        bail!(
            "PHP {minor} has no Xdebug; `bird php:update {minor}` installs Bird's build, which has it"
        );
    }
    if !xdebug_ini_dir(minor).join("xdebug.ini").is_file() {
        write_xdebug_ini(minor, false)?;
    }
    let dirs = [xdebug_ini_dir(minor), paths().php_conf_d(minor)];
    Ok(std::env::join_paths(dirs)?)
}

/// Whether this PHP build has opcache compiled in (static-php's "common"
/// builds from Bird 0.1 do not).
pub fn has_opcache(minor: &str) -> bool {
    std::process::Command::new(paths().php_binary(minor))
        .args(["-n", "-m"])
        .output()
        .is_ok_and(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .any(|l| l == "Zend OPcache")
        })
}

/// Downloads a manifest asset and checks its size and sha256.
fn download_verified(base: &str, asset: &Asset, label: &str) -> Result<Vec<u8>> {
    let valid_name = !asset.file.is_empty()
        && asset
            .file
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        && !asset.file.starts_with('.');
    if !valid_name {
        bail!(
            "refusing suspicious file name in manifest: {:?}",
            asset.file
        );
    }
    let url = format!("{base}/{}", asset.file);
    let bytes = download(&url, label, asset.size.min(MAX_DOWNLOAD))?;
    if bytes.len() as u64 != asset.size {
        bail!(
            "{} is {} bytes, the manifest says {}",
            asset.file,
            bytes.len(),
            asset.size
        );
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    let actual: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    if !actual.eq_ignore_ascii_case(asset.sha256.trim()) {
        bail!(
            "{} failed verification: sha256 {actual}, the manifest says {}",
            asset.file,
            asset.sha256
        );
    }
    Ok(bytes)
}

/// Copies `licenses/*` from an archive into `dest` (file names only, no paths).
fn extract_licenses(archive: &[u8], dest: &Path) -> Result<()> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let mut created = false;
    for entry in tar.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.to_path_buf();
        let path = path.strip_prefix("./").unwrap_or(&path);
        let mut parts = path.components();
        let (Some(first), Some(std::path::Component::Normal(name)), None) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if first.as_os_str() != "licenses" {
            continue;
        }
        if !created {
            let _ = std::fs::remove_dir_all(dest);
            std::fs::create_dir_all(dest)?;
            created = true;
        }
        let mut out = std::fs::File::create(dest.join(name))?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

pub fn remove(minor: &str) -> Result<()> {
    let dir = paths().php_dir(minor);
    if !dir.exists() {
        bail!("PHP {minor} is not installed");
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

/// Whether a caller (such as Bird.app) asked for newline-delimited progress
/// lines on stderr even when stderr is not a TTY.
pub(crate) fn stream_progress() -> bool {
    std::env::var_os("BIRD_PROGRESS").is_some_and(|v| v == "1")
}

/// Prints a phase marker on stderr when `BIRD_PROGRESS=1` is set.
pub(crate) fn progress_step(message: impl std::fmt::Display) {
    if stream_progress() {
        eprintln!("  … {message}");
        std::io::stderr().flush().ok();
    }
}

/// Downloads `url` into memory, at most `max` bytes: what the server says or
/// sends never decides how much memory Bird takes.
pub(crate) fn download(url: &str, label: &str, max: u64) -> Result<Vec<u8>> {
    let mut resp = http()?
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .with_context(|| format!("download failed: {url}"))?;
    let total = resp.content_length();
    let too_large = || anyhow!("{url} is larger than the {max} bytes expected");
    if total.is_some_and(|t| t > max) {
        return Err(too_large());
    }
    let streaming = stream_progress();
    let tty = ui::is_tty();
    let mb = |b: u64| b as f64 / 1_048_576.0;
    if streaming {
        match total {
            Some(t) => eprintln!("  ↓ {label}  0.0/{:.1} MB", mb(t)),
            None => eprintln!("  ↓ {label}  0.0 MB"),
        }
        std::io::stderr().flush().ok();
    }
    let mut buf = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut chunk = vec![0u8; 256 * 1024];
    let mut last_shown = 0usize;
    let step = if streaming { 512 * 1024 } else { 1 << 20 };
    loop {
        let n = resp.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        if (buf.len() + n) as u64 > max {
            return Err(too_large());
        }
        buf.extend_from_slice(&chunk[..n]);
        if (streaming || tty) && buf.len() - last_shown >= step {
            last_shown = buf.len();
            if streaming {
                match total {
                    Some(t) => {
                        eprintln!("  ↓ {label}  {:.1}/{:.1} MB", mb(buf.len() as u64), mb(t))
                    }
                    None => eprintln!("  ↓ {label}  {:.1} MB", mb(buf.len() as u64)),
                }
            } else {
                match total {
                    Some(t) => eprint!(
                        "\r  ↓ {label}  {:.1}/{:.1} MB ",
                        mb(buf.len() as u64),
                        mb(t)
                    ),
                    None => eprint!("\r  ↓ {label}  {:.1} MB ", mb(buf.len() as u64)),
                }
            }
            std::io::stderr().flush().ok();
        }
    }
    if tty && !streaming {
        eprint!("\r\x1b[2K");
    }
    eprintln!("  ↓ {label} ({:.1} MB)", mb(buf.len() as u64));
    Ok(buf)
}

pub(crate) fn extract_binary(archive: &[u8], name: &str, dest: &Path) -> Result<()> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in tar.entries()? {
        let mut entry = entry?;
        // Only a regular file at the archive root counts; archives also carry
        // a licenses/ directory, and nothing else may pose as the binary.
        let path = entry.path()?.to_path_buf();
        let path = path.strip_prefix("./").unwrap_or(&path);
        if path != Path::new(name) || !entry.header().entry_type().is_file() {
            continue;
        }
        // Write next to the destination and rename, so running processes keep
        // their (old) inode and nobody ever sees a half-written binary.
        let tmp = dest.with_extension("download");
        let mut out = std::fs::File::create(&tmp)?;
        std::io::copy(&mut entry, &mut out)?;
        drop(out);
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&tmp, dest)?;
        return Ok(());
    }
    bail!("{name} not found in archive")
}

fn system_timezone() -> String {
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|p| {
            let s = p.to_string_lossy().to_string();
            s.split_once("zoneinfo/").map(|(_, tz)| tz.to_string())
        })
        .unwrap_or_else(|| "UTC".into())
}

fn default_ini(minor: &str) -> String {
    format!(
        "; php.ini for PHP {minor}, managed by Bird. Edit freely, then run `bird restart`.\n\
         ; Extra .ini files can go in conf.d/ next to this file.\n\
         \n\
         memory_limit = 512M\n\
         upload_max_filesize = 128M\n\
         post_max_size = 128M\n\
         max_execution_time = 60\n\
         \n\
         error_reporting = E_ALL\n\
         display_errors = On\n\
         display_startup_errors = On\n\
         log_errors = On\n\
         \n\
         date.timezone = {tz}\n",
        tz = system_timezone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tarball(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (path, kind, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(*kind);
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            // Write the name raw, so tests can also build malicious archives
            // (`..` paths) that the tar crate refuses to create itself.
            let name = &mut header.as_old_mut().name;
            name.fill(0);
            name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_cksum();
            builder.append(&header, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn extracts_licenses_without_paths() {
        let dir = std::env::temp_dir().join(format!("bird-lic-{}", std::process::id()));
        let archive = tarball(&[
            ("php", tar::EntryType::Regular, b"bin"),
            (
                "licenses/src_php-src_0.txt",
                tar::EntryType::Regular,
                b"PHP License",
            ),
            ("licenses/../../escape.txt", tar::EntryType::Regular, b"no"),
            ("other/readme.txt", tar::EntryType::Regular, b"no"),
        ]);
        extract_licenses(&archive, &dir).unwrap();
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["src_php-src_0.txt"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn parses_manifest() {
        let m: Manifest = serde_json::from_str(r#"{
            "schema": 1,
            "latest": {"8.4": {"macos-aarch64": "8.4.26"}},
            "builds": [{
                "version": "8.4.26", "minor": "8.4", "platform": "macos-aarch64",
                "cli": {"file": "php-8.4.26-cli-macos-aarch64.tar.gz", "sha256": "ab", "size": 1},
                "fpm": {"file": "php-8.4.26-fpm-macos-aarch64.tar.gz", "sha256": "cd", "size": 2},
                "shared_extensions": {"xdebug": {"version": "3.5.3", "file": "x.tar.gz", "sha256": "ef", "size": 3}},
                "extensions": ["bcmath"], "sources": {}, "built_at": "2026-10-16T19:50:00Z"
            }]
        }"#).unwrap();
        assert_eq!(m.latest["8.4"]["macos-aarch64"], "8.4.26");
        assert_eq!(m.builds[0].shared_extensions["xdebug"].size, 3);
    }

    // Test-only key and signatures (`ssh-keygen -Y sign`); not Bird's PHP key.
    const TEST_PHP_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOqj6KKG7FhsFNuXZ5TgGDRn0zGsEuQErozojaIiLvI/ bird-php-test";
    const SIGNED_MANIFEST: &[u8] =
        b"{\"schema\": 1, \"latest\": {\"8.4\": {\"macos-aarch64\": \"8.4.26\"}}, \"builds\": []}\n";
    // `-n bird-php`
    const MANIFEST_SIG: &str = "-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAg6qPooobsWGwU25dnlOAYNGfTMa
wS5ASujOiNoiIu8j8AAAAIYmlyZC1waHAAAAAAAAAABnNoYTUxMgAAAFMAAAALc3NoLWVk
MjU1MTkAAABACdAX7iuSpDyZs65m9KrDWy6YGzNQcBnYSr9BUoSFjkNQ57QB8IjMhMKfti
7Xdxxqu7hcXhBVCEl9YcyBqx3DCQ==
-----END SSH SIGNATURE-----
";
    // The same file and key, but `-n bird-release`.
    const RELEASE_NAMESPACE_SIG: &str = "-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAg6qPooobsWGwU25dnlOAYNGfTMa
wS5ASujOiNoiIu8j8AAAAMYmlyZC1yZWxlYXNlAAAAAAAAAAZzaGE1MTIAAABTAAAAC3Nz
aC1lZDI1NTE5AAAAQLSM45sFiSVH/V2GC4StWGIUARsZgeILBwnJbaVv4xEpL9+fbjt/UT
Jek2xLuMGjKUUEIcBnDbxJe3uqtkULsQ4=
-----END SSH SIGNATURE-----
";

    #[test]
    fn refuses_a_manifest_older_than_one_seen() {
        let dir = std::env::temp_dir().join(format!("bird-seen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let seen = dir.join(".manifest-seen");
        let (old, new) = ("2026-10-22T09:52:05Z", "2026-11-02T04:10:00Z");

        // Nothing seen yet: anything goes, and the date is remembered.
        check_not_rolled_back(None, &seen).unwrap();
        assert!(!seen.exists());
        check_not_rolled_back(Some(new), &seen).unwrap();
        assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), new);
        // The same manifest again, and a newer one, are fine.
        check_not_rolled_back(Some(new), &seen).unwrap();
        // An older one, or one that hides its date, is a rollback.
        assert!(check_not_rolled_back(Some(old), &seen).is_err());
        assert!(check_not_rolled_back(None, &seen).is_err());
        assert!(check_not_rolled_back(Some("9999"), &seen).is_err());
        assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), new);
        // A seen file that is not a date (edited, truncated) counts as none.
        std::fs::write(&seen, "garbage\n").unwrap();
        check_not_rolled_back(Some(old), &seen).unwrap();
        assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), old);

        assert!(is_manifest_date("2026-10-22T09:52:05Z"));
        for bad in [
            "2026-10-22",
            "2026-10-22T09:52:05+0",
            "2026-10-22 09:52:05Z",
            "",
        ] {
            assert!(!is_manifest_date(bad), "{bad:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn accepts_a_signed_manifest() {
        let m = check_manifest("m", SIGNED_MANIFEST, Some(MANIFEST_SIG), &[TEST_PHP_KEY]).unwrap();
        assert_eq!(m.latest["8.4"]["macos-aarch64"], "8.4.26");
    }

    #[test]
    fn rejects_badly_signed_manifests() {
        let tampered = String::from_utf8_lossy(SIGNED_MANIFEST).replace("8.4.26", "8.4.27");
        assert!(
            check_manifest(
                "m",
                tampered.as_bytes(),
                Some(MANIFEST_SIG),
                &[TEST_PHP_KEY]
            )
            .is_err(),
            "changed manifest"
        );
        assert!(
            check_manifest(
                "m",
                SIGNED_MANIFEST,
                Some(MANIFEST_SIG),
                crate::signing::PHP_KEYS
            )
            .is_err(),
            "signed with a key Bird does not trust"
        );
        assert!(
            check_manifest(
                "m",
                SIGNED_MANIFEST,
                Some(RELEASE_NAMESPACE_SIG),
                &[TEST_PHP_KEY]
            )
            .is_err(),
            "a release signature is not a manifest signature"
        );
        assert!(check_manifest("m", SIGNED_MANIFEST, Some("garbage"), &[TEST_PHP_KEY]).is_err());
    }

    #[test]
    fn custom_mirrors_need_no_signature() {
        check_manifest("m", SIGNED_MANIFEST, None, &[]).unwrap();
    }

    #[test]
    fn extracts_only_the_root_binary() {
        let dir = std::env::temp_dir().join(format!("bird-extract-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("php");
        let archive = tarball(&[
            ("licenses/php", tar::EntryType::Regular, b"not me"),
            ("php", tar::EntryType::Regular, b"the binary"),
            (
                "licenses/src_php-src_0.txt",
                tar::EntryType::Regular,
                b"license",
            ),
        ]);
        extract_binary(&archive, "php", &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"the binary");

        let only_nested = tarball(&[("evil/php", tar::EntryType::Regular, b"x")]);
        assert!(extract_binary(&only_nested, "php", &dest).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn managed_ini_keeps_imagick_from_sleeping_at_exit() {
        let ini = managed_ini(true, Limits::default(), None);
        assert!(ini.contains("\nimagick.shutdown_sleep_count = 0\n"));
    }

    #[test]
    fn managed_ini_revalidates_every_request() {
        let on = managed_ini(true, Limits::default(), None);
        assert!(on.contains("opcache.enable = 1"));
        assert!(on.contains("opcache.validate_timestamps = 1"));
        assert!(on.contains("opcache.revalidate_freq = 0"));
        assert!(managed_ini(false, Limits::default(), None).contains("opcache.enable = 0"));
        // Nothing set: php.ini decides.
        assert!(!on.contains("memory_limit"));
        assert!(!on.contains("upload_max_filesize"));
        assert!(!on.contains("openssl.cafile"));
    }

    #[test]
    fn managed_ini_points_tls_at_the_ca_bundle() {
        let bundle = Path::new("/Users/a b/.bird/ca/ca-bundle.pem");
        let ini = managed_ini(false, Limits::default(), Some(bundle));
        // Quoted, so a BIRD_HOME with spaces still works.
        assert!(ini.contains("openssl.cafile = \"/Users/a b/.bird/ca/ca-bundle.pem\"\n"));
        assert!(ini.contains("curl.cainfo = \"/Users/a b/.bird/ca/ca-bundle.pem\"\n"));
        assert!(
            !default_ini("8.4").contains("cafile"),
            "00-bird.ini owns it"
        );
    }

    #[test]
    fn a_ca_bundle_set_in_php_ini_is_the_users() {
        // What Bird's php.ini files set before there was a bundle.
        for system in crate::tls::SYSTEM_CA_BUNDLES {
            let ini = format!("openssl.cafile = {system}\ncurl.cainfo = {system}\n");
            assert_eq!(own_ca_bundle(&ini), None);
        }
        assert_eq!(
            own_ca_bundle("memory_limit = 512M\n; curl.cainfo = /x.pem\n"),
            None
        );
        assert_eq!(own_ca_bundle("curl.cainfo =\n"), None);
        assert_eq!(
            own_ca_bundle("openssl.cafile = /etc/ssl/cert.pem\ncurl.cainfo = \"/corp/ca.pem\"\n"),
            Some("/corp/ca.pem".into())
        );

        let dir = std::env::temp_dir().join(format!("bird-ownca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bundle = Path::new("/home/a/.bird/ca/ca-bundle.pem");
        let managed = || std::fs::read_to_string(dir.join("conf.d/00-bird.ini")).unwrap();
        let cfg = Config::default();
        // No php.ini, or one with Bird's old lines: Bird's bundle is set.
        write_managed_ini_in(&dir, "8.4", &cfg, Some(bundle)).unwrap();
        assert!(managed().contains("curl.cainfo"));
        std::fs::write(dir.join("php.ini"), "openssl.cafile = /etc/ssl/cert.pem\n").unwrap();
        write_managed_ini_in(&dir, "8.4", &cfg, Some(bundle)).unwrap();
        assert!(managed().contains("curl.cainfo"));
        // The user's own: conf.d must not win over it.
        std::fs::write(dir.join("php.ini"), "openssl.cafile = /corp/ca.pem\n").unwrap();
        write_managed_ini_in(&dir, "8.4", &cfg, Some(bundle)).unwrap();
        assert!(!managed().contains("cafile"));
        assert!(!managed().contains("cainfo"));
        assert!(managed().contains("opcache.enable"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn managed_ini_sets_the_limits() {
        let ini = managed_ini(
            true,
            Limits {
                memory_mb: Some(1024),
                upload_mb: Some(64),
            },
            None,
        );
        assert!(ini.contains("memory_limit = 1024M\n"));
        assert!(ini.contains("upload_max_filesize = 64M\n"));
        assert!(ini.contains("post_max_size = 64M\n"));
        let unlimited = managed_ini(
            true,
            Limits {
                memory_mb: Some(-1),
                upload_mb: None,
            },
            None,
        );
        assert!(unlimited.contains("memory_limit = -1\n"));
        assert!(!unlimited.contains("post_max_size"));
    }

    #[test]
    fn limits_per_version_override_the_global_one() {
        let mut cfg = Config {
            php_memory_mb: Some(512),
            php_upload_mb: Some(64),
            ..Config::default()
        };
        cfg.php_memory_mb_by_version.insert("8.3".into(), 2048);
        cfg.php_upload_mb_by_version.insert("8.3".into(), 256);
        assert_eq!(Limits::for_version(&cfg, "8.3").memory_mb, Some(2048));
        assert_eq!(Limits::for_version(&cfg, "8.3").upload_mb, Some(256));
        assert_eq!(Limits::for_version(&cfg, "8.5").memory_mb, Some(512));
        assert_eq!(Limits::for_version(&cfg, "8.5").upload_mb, Some(64));
        assert_eq!(
            Limits::for_version(&Config::default(), "8.5"),
            Limits::default()
        );
    }

    #[test]
    fn reads_php_ini_sizes() {
        assert_eq!(ini_size_mb("512M"), Some(512));
        assert_eq!(ini_size_mb("1G"), Some(1024));
        assert_eq!(ini_size_mb("2048k"), Some(2));
        assert_eq!(ini_size_mb("134217728"), Some(128));
        assert_eq!(ini_size_mb("-1"), Some(-1));
        assert_eq!(ini_size_mb("\"256M\""), Some(256));
        assert_eq!(ini_size_mb("lots"), None);
        assert_eq!(ini_size_mb(""), None);
    }

    #[test]
    fn detects_outdated_installs() {
        let inst = |version: &str, source: &str, build: Option<&str>| Installed {
            minor: "8.5".into(),
            version: version.into(),
            source: source.into(),
            build: build.map(String::from),
        };
        let remote = Remote {
            version: "8.5.11".into(),
            build: Some("abc".into()),
        };
        assert!(!inst("8.5.11", SOURCE_BIRD, Some("abc")).outdated(&remote, SOURCE_BIRD));
        assert!(
            inst("8.5.11", SOURCE_BIRD, Some("old")).outdated(&remote, SOURCE_BIRD),
            "rebuild"
        );
        assert!(
            inst("8.5.8", SOURCE_STATIC_PHP, None).outdated(&remote, SOURCE_BIRD),
            "static-php"
        );
        assert!(
            inst("8.5.10", SOURCE_BIRD, Some("abc")).outdated(&remote, SOURCE_BIRD),
            "patch"
        );
        let static_remote = Remote {
            version: "8.5.11".into(),
            build: None,
        };
        assert!(
            !inst("8.5.11", SOURCE_STATIC_PHP, None).outdated(&static_remote, SOURCE_STATIC_PHP)
        );
    }

    #[test]
    fn normalizes_versions() {
        assert_eq!(normalize("8.4").as_deref(), Some("8.4"));
        assert_eq!(normalize("8.4.23").as_deref(), Some("8.4"));
        assert_eq!(normalize("84").as_deref(), Some("8.4"));
        assert_eq!(normalize("php8.3").as_deref(), Some("8.3"));
        assert_eq!(normalize("php83").as_deref(), Some("8.3"));
        assert_eq!(normalize(" 8.5\n").as_deref(), Some("8.5"));
        assert_eq!(normalize("latest"), None);
        assert_eq!(normalize("1.2"), None);
    }
}
