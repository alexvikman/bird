use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths::paths;

/// Global Bird configuration, stored in `~/.bird/config.toml`.
///
/// The CLI owns this file but it is meant to be human-editable; the daemon
/// picks up changes automatically.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Top-level domain sites are served under (`myapp.test`).
    pub tld: String,
    /// Global default PHP version (`8.4`), used by sites and the CLI unless overridden.
    pub php: Option<String>,
    /// Address the web server listens on.
    pub listen: Ipv4Addr,
    pub http_port: u16,
    pub https_port: u16,
    /// Port of Bird's DNS server; `/etc/resolver/<tld>` points here.
    pub dns_port: u16,
    /// A PHP-FPM pool that has had no request for this many minutes rests:
    /// it gives most of its memory back, and its next request is as fast as
    /// any. After 16 times as long (8 hours by default) it stops, and the
    /// first request after that waits for PHP to start and compile the code
    /// again. 0 = pools neither rest nor stop.
    pub php_idle_minutes: u64,
    /// Opcache for PHP-FPM (`bird opcache on|off`). It revalidates files on
    /// every request, so edits are picked up immediately.
    pub opcache: bool,
    /// When requests run with Xdebug (`bird xdebug auto|on|off`).
    pub xdebug: XdebugMode,
    /// Release channel used by `bird self-update` (`stable` or `nightly`).
    #[serde(skip_serializing_if = "UpdateChannel::is_stable")]
    pub update_channel: UpdateChannel,
    /// Where PHP builds are downloaded from: Bird's own release (with
    /// manifest.json), or a dl.static-php.dev distribution.
    pub php_mirror: String,
    /// PHP's upload_max_filesize and post_max_size in MB (`bird php:limits`).
    /// Unset: php.ini decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub php_upload_mb: Option<u64>,
    /// PHP's memory_limit in MB, -1 for no limit (`bird php:limits`).
    /// Unset: php.ini decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub php_memory_mb: Option<i64>,
    /// Email addresses (or `*@example.com`) that get into shared sites
    /// (`bird share:mail`). Empty: anyone with the address does.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub share_mail: Vec<String>,
    /// Own Cloudflare domain for instant named tunnels (`bird share:login`).
    /// Unset: quick tunnels on `*.trycloudflare.com`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_domain: Option<String>,
    /// Cloudflare named tunnel UUID created by `bird share:login`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_tunnel: Option<String>,
    /// Cloudflare Access application ID protecting `*.share_domain` (`bird share:access`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_access_app: Option<String>,
    /// Cloudflare Access policy ID for `share_access_app`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_access_policy: Option<String>,
    /// Email addresses (or `*@example.com`) allowed by Cloudflare Access on `*.share_domain`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub share_access_mail: Vec<String>,
    /// Parked directories: every subdirectory is served as `<dir>.<tld>`.
    pub paths: Vec<PathBuf>,
    /// memory_limit for single PHP versions, over `php_memory_mb`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub php_memory_mb_by_version: BTreeMap<String, i64>,
    /// Upload size for single PHP versions, over `php_upload_mb`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub php_upload_mb_by_version: BTreeMap<String, u64>,
    /// Linked sites and per-site settings for parked sites, keyed by site name.
    pub sites: BTreeMap<String, SiteConfig>,
    /// Reverse proxies, keyed by site name.
    pub proxies: BTreeMap<String, ProxyConfig>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    /// Tagged semantic version releases (`vX.Y.Z`).
    #[default]
    Stable,
    /// Rolling pre-releases published on every green push to `main`.
    Nightly,
}

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "nightly" => Self::Nightly,
            _ => Self::Stable,
        }
    }

    pub fn is_stable(&self) -> bool {
        matches!(self, Self::Stable)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum XdebugMode {
    /// Only requests that carry an Xdebug trigger (the browser extension's
    /// XDEBUG_SESSION cookie, or ?XDEBUG_SESSION=1) go to the Xdebug pool.
    #[default]
    Auto,
    /// Every request runs with Xdebug and starts a debug session.
    On,
    /// Never, triggers are ignored.
    Off,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SiteConfig {
    /// Set for linked sites; parked sites only carry overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// PHP version pinned for this site (`bird isolate`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub php: Option<String>,
    /// Redirect plain HTTP to HTTPS. HTTPS itself always works.
    #[serde(skip_serializing_if = "is_false")]
    pub secure: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProxyConfig {
    pub upstream: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub secure: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Whether `tld` is one DNS label in lowercase (`test`, `my-dev`): no dots,
/// slashes or anything else that would change what a path or a config line
/// built from it means.
pub fn is_tld(tld: &str) -> bool {
    !tld.is_empty()
        && tld.len() <= 63
        && !tld.starts_with('-')
        && !tld.ends_with('-')
        && tld
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tld: "test".into(),
            php: None,
            listen: Ipv4Addr::LOCALHOST,
            http_port: 80,
            https_port: 443,
            dns_port: 53535,
            php_idle_minutes: 30,
            opcache: true,
            xdebug: XdebugMode::Auto,
            update_channel: UpdateChannel::Stable,
            php_mirror: crate::php::DEFAULT_MIRROR.into(),
            php_upload_mb: None,
            php_memory_mb: None,
            php_memory_mb_by_version: BTreeMap::new(),
            php_upload_mb_by_version: BTreeMap::new(),
            share_mail: Vec::new(),
            share_domain: None,
            share_tunnel: None,
            share_access_app: None,
            share_access_policy: None,
            share_access_mail: Vec::new(),
            paths: Vec::new(),
            sites: BTreeMap::new(),
            proxies: BTreeMap::new(),
        }
    }
}

impl SiteConfig {
    fn is_empty(&self) -> bool {
        self == &SiteConfig::default()
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        Self::load_from(&paths().config())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        // Changes to stored configs belong in a migration (see migrate.rs),
        // not here.
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let cfg: Self = toml::from_str(&text)
                    .with_context(|| format!("could not parse {}", path.display()))?;
                cfg.validate()
                    .with_context(|| format!("{} is not valid", path.display()))?;
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
        }
    }

    /// The file is hand-editable, and `tld` ends up in file names: the
    /// certificate files, and (written as root by `bird install`)
    /// `/etc/resolver/<tld>` and the systemd-resolved drop-in.
    fn validate(&self) -> Result<()> {
        if !is_tld(&self.tld) {
            anyhow::bail!(
                "tld {:?} must be a single lowercase label like `test` (letters, digits, `-`)",
                self.tld
            );
        }
        Ok(())
    }

    pub fn save(&mut self) -> Result<()> {
        self.save_to(&paths().config())
    }

    pub fn save_to(&mut self, path: &Path) -> Result<()> {
        self.sites.retain(|_, s| !s.is_empty());
        std::fs::create_dir_all(path.parent().unwrap())?;
        let body = toml::to_string_pretty(self)?;
        let text =
            format!("# Bird configuration. Managed by `bird`, safe to edit by hand.\n\n{body}");
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn site_mut(&mut self, name: &str) -> &mut SiteConfig {
        self.sites.entry(name.to_string()).or_default()
    }

    /// The memory_limit Bird sets for a PHP version, if any.
    pub fn php_memory_mb_for(&self, minor: &str) -> Option<i64> {
        self.php_memory_mb_by_version
            .get(minor)
            .copied()
            .or(self.php_memory_mb)
    }

    /// The upload size Bird sets for a PHP version, if any.
    pub fn php_upload_mb_for(&self, minor: &str) -> Option<u64> {
        self.php_upload_mb_by_version
            .get(minor)
            .copied()
            .or(self.php_upload_mb)
    }

    pub fn domain(&self, name: &str) -> String {
        format!("{name}.{}", self.tld)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tld_is_one_plain_label() {
        for ok in ["test", "dev", "my-dev", "x1"] {
            assert!(is_tld(ok), "{ok}");
        }
        for bad in [
            "",
            ".test",
            "a.b",
            "Test",
            "-x",
            "x-",
            "../x",
            "a/b",
            "te st",
            "test\nDNS=1.2.3.4",
        ] {
            assert!(!is_tld(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_config_whose_tld_is_a_path_is_refused() {
        let dir = std::env::temp_dir().join(format!("bird-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "tld = \"../../Library/LaunchDaemons/x\"\n").unwrap();
        assert!(Config::load_from(&path).is_err());
        std::fs::write(&path, "tld = \"dev\"\n").unwrap();
        assert_eq!(Config::load_from(&path).unwrap().tld, "dev");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
