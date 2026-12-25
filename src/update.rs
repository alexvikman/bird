//! `bird self-update`: installs the latest Bird release from GitHub on the
//! selected channel (`stable` or `nightly`).
//!
//! Downloads the archive for this platform (and Bird.app on macOS, when it is
//! installed), verifies the Ed25519 signature of `SHA256SUMS.txt` (or legacy
//! `SHA256SUMS`) fail-closed using the channel's dedicated namespace and
//! compiled-in keys, checks every archive's SHA-256 digest, swaps binaries in
//! atomically, and restarts the daemon so it runs the new version.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::json;

use crate::config::{Config, UpdateChannel};
use crate::paths::{paths, user_home};
use crate::{control, install, php, ui};

const REPO: &str = "alexvikman/bird";
const TARGET: &str = env!("BIRD_TARGET");

/// Allowed HTTPS hosts for GitHub API and release asset downloads.
const ALLOWED_DOWNLOAD_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Commit SHA baked into CI nightly builds via `BIRD_NIGHTLY_COMMIT`; `None`
/// for stable and local builds.
pub fn current_nightly_commit() -> Option<&'static str> {
    option_env!("BIRD_NIGHTLY_COMMIT")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// First 7 lowercase hex characters of a commit SHA, if valid.
pub fn short_sha(sha: &str) -> Option<String> {
    let sha = sha.trim();
    (sha.len() >= 7 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| sha[..7].to_ascii_lowercase())
}

/// Current Cargo package semantic version (`"0.4.25"`).
pub fn current_semver() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Human-readable label for the running build (`"0.4.25"` or `"nightly-76b0d6c"`).
pub fn current_version_label() -> String {
    match current_nightly_commit().and_then(short_sha) {
        Some(short) => format!("nightly-{short}"),
        None => current_semver().to_string(),
    }
}

// What GitHub's API says about a release is not signed. Its notes (`body`)
// and page link can be changed by anyone who can edit the release, so
// neither is read: the notes come from a signed asset (`signed_notes`) and
// the link is built from the validated tag (`Release::url`).
#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub target_commitish: String,
    // Deserialized for completeness, never used to compare Stable vs Nightly:
    // GitHub keeps `published_at` frozen across in-place rolling edits, and
    // manually approved stable releases can have newer timestamps than main.
    #[allow(dead_code)]
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

/// The release notes as an asset, so the signed checksums file covers them.
const NOTES_ASSET: &str = "RELEASE_NOTES.md";

/// The archive with the bird binary of `asset_version` (`"0.4.25"` or `"nightly"`)
/// for this platform.
fn binary_archive(asset_version: &str) -> String {
    format!("bird-{asset_version}-{TARGET}.tar.gz")
}

/// The page of a stable release (`version` is digits and dots, see `release_version`).
fn release_url(version: &str) -> String {
    format!("https://github.com/{REPO}/releases/tag/v{version}")
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

impl Release {
    fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }

    /// Checksums file attached to the release (`SHA256SUMS.txt`, falling back
    /// to legacy `SHA256SUMS` from earlier releases).
    fn sums_asset(&self) -> Option<&Asset> {
        self.asset("SHA256SUMS.txt")
            .or_else(|| self.asset("SHA256SUMS"))
    }

    pub fn is_nightly(&self) -> bool {
        self.tag_name == "nightly" || self.tag_name.starts_with("nightly-")
    }

    pub fn nightly_short_sha(&self) -> Option<String> {
        nightly_tag(&self.tag_name, &self.target_commitish).map(|(_, commit)| commit)
    }

    /// Asset version token used in filenames: `"nightly-76b0d6c"` for
    /// versioned immutable nightlies, `"nightly"` for a legacy rolling tag,
    /// or `"0.4.27"` for stable semver releases.
    pub fn asset_version(&self) -> String {
        if self.tag_name == "nightly" {
            "nightly".to_string()
        } else if let Some(commit) = self.nightly_short_sha() {
            format!("nightly-{commit}")
        } else if self.is_nightly() {
            "nightly".to_string()
        } else {
            release_version(&self.tag_name)
                .unwrap_or(&self.tag_name)
                .to_string()
        }
    }

    /// Human-readable display version (`"0.4.27"` or `"nightly-76b0d6c"`).
    pub fn display_version(&self) -> String {
        if self.is_nightly() {
            match self.nightly_short_sha() {
                Some(short) => format!("nightly-{short}"),
                None => "nightly".to_string(),
            }
        } else {
            release_version(&self.tag_name)
                .unwrap_or(&self.tag_name)
                .to_string()
        }
    }

    /// Safe GitHub release page URL derived from the validated tag.
    pub fn url(&self) -> String {
        if self.tag_name == "nightly" {
            format!("https://github.com/{REPO}/releases/tag/nightly")
        } else if nightly_tag(&self.tag_name, &self.target_commitish).is_some() {
            format!("https://github.com/{REPO}/releases/tag/{}", self.tag_name)
        } else {
            release_url(release_version(&self.tag_name).unwrap_or(""))
        }
    }

    /// `(namespace, allowed_keys)` required to verify this release's checksums
    /// signature. Stable and Nightly use separate keys and namespaces.
    pub fn signing_policy(&self) -> (&'static str, &'static [&'static str]) {
        if self.is_nightly() {
            (
                crate::signing::NIGHTLY_NAMESPACE,
                crate::signing::NIGHTLY_KEYS,
            )
        } else {
            (crate::signing::NAMESPACE, crate::signing::RELEASE_KEYS)
        }
    }

    /// Decide whether this release should be offered to the currently running
    /// build on `channel`.
    pub fn is_update_for(
        &self,
        running_semver: &str,
        running_nightly_commit: Option<&str>,
        channel: UpdateChannel,
    ) -> bool {
        if self.draft {
            return false;
        }
        let running_short = running_nightly_commit.and_then(short_sha);
        match channel {
            UpdateChannel::Stable => {
                if self.is_nightly() || self.prerelease || release_version(&self.tag_name).is_none()
                {
                    return false;
                }
                // Switching from Nightly back to Stable always offers the
                // latest stable `vX.Y.Z` release, even when semver matches.
                if running_short.is_some() {
                    return true;
                }
                is_newer(&self.asset_version(), running_semver)
            }
            UpdateChannel::Nightly => {
                if self.is_nightly() {
                    let Some(avail) = self.nightly_short_sha() else {
                        return false;
                    };
                    match running_short {
                        Some(running) => avail != running,
                        None => true,
                    }
                } else {
                    !self.prerelease
                        && release_version(&self.tag_name).is_some()
                        && is_newer(&self.asset_version(), running_semver)
                }
            }
        }
    }
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Whether `latest` (e.g. `0.3.0`) is newer than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    version_key(latest) > version_key(current)
}

/// Validates that a download URL uses HTTPS and points to an allowlisted
/// GitHub host without embedded credentials.
pub fn validate_download_url(url: &str) -> Result<()> {
    let rest = url
        .strip_prefix("https://")
        .context("refusing non-HTTPS update URL")?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.contains('@') {
        bail!("refusing update URL with userinfo");
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if ALLOWED_DOWNLOAD_HOSTS.contains(&host.as_str()) {
        Ok(())
    } else {
        bail!("refusing update download from untrusted host '{host}'")
    }
}

/// `<sha256>  <file>` lines, as written by sha256sum.
fn checksum_for(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.split_once(char::is_whitespace)?;
        let hash = hash.trim();
        let name = name.trim().trim_start_matches('*');
        if name == file && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            Some(hash.to_ascii_lowercase())
        } else {
            None
        }
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// `0.2.0` for a `v0.2.0` tag; other tags (like `php` or `nightly-*`) are not
/// stable semver Bird releases.
fn release_version(tag: &str) -> Option<&str> {
    let v = tag.strip_prefix('v')?;
    let parts: Vec<&str> = v.split('.').collect();
    (parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())))
    .then_some(v)
}

/// Parses an immutable nightly tag (`nightly-YYYYMMDD-HHMMSS-<sha>`) or legacy
/// `nightly` tag into a deterministic lexicographical sort key and 7-char
/// lowercase commit SHA.
pub fn nightly_tag(tag: &str, target_commitish: &str) -> Option<(String, String)> {
    if tag == "nightly" {
        let commit = short_sha(target_commitish)?;
        return Some(("0".to_string(), commit));
    }
    let rest = tag.strip_prefix("nightly-")?;
    let parts: Vec<&str> = rest.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let (date, time, sha) = (parts[0], parts[1], parts[2]);
    if date.len() != 8
        || !date.bytes().all(|b| b.is_ascii_digit())
        || time.len() != 6
        || !time.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let commit = short_sha(sha)?;
    Some((format!("1-{date}-{time}"), commit))
}

/// How long to wait (`17 minutes`) if GitHub refused a request because of its
/// limit: 60 an hour without an account, shared by everyone behind the same
/// address. `None` when the answer is something else.
fn rate_limited(status: u16, header: impl Fn(&str) -> Option<i64>, now: i64) -> Option<String> {
    if status != 403 && status != 429 {
        return None;
    }
    let seconds = match header("retry-after") {
        Some(seconds) => seconds,
        None if header("x-ratelimit-remaining") == Some(0) => {
            header("x-ratelimit-reset")?.saturating_sub(now)
        }
        None => return None,
    };
    // Rounded up, so that trying again then works.
    let minutes = seconds.max(1).saturating_add(59) / 60;
    Some(match minutes {
        1 => "a minute".into(),
        _ => format!("{minutes} minutes"),
    })
}

/// Selects the candidate release from a list of GitHub releases for `channel`.
///
/// Channels are strictly separated without ever comparing `published_at`:
/// - `Stable` picks the highest semver published, non-draft, non-prerelease `vX.Y.Z` tag.
/// - `Nightly` picks the newest published nightly pre-release ordered
///   deterministically by its embedded tag timestamp (`nightly-YYYYMMDD-HHMMSS-<sha7>`,
///   with legacy `nightly` sorted below versioned tags), falling back to the
///   latest `Stable` release only when no published nightly release exists.
pub fn select_release_for_channel(releases: &[Release], channel: UpdateChannel) -> Option<Release> {
    let stable = releases
        .iter()
        .filter(|r| !r.draft && !r.prerelease && release_version(&r.tag_name).is_some())
        .max_by_key(|r| version_key(release_version(&r.tag_name).unwrap_or("0")))
        .cloned();

    if channel == UpdateChannel::Stable {
        return stable;
    }

    let published_nightlies: Vec<&Release> = releases
        .iter()
        .filter(|r| !r.draft && r.is_nightly())
        .collect();

    if !published_nightlies.is_empty() {
        return published_nightlies
            .into_iter()
            .filter_map(|r| {
                let (order, _) = nightly_tag(&r.tag_name, &r.target_commitish)?;
                Some((order, r))
            })
            .max_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, r)| r.clone());
    }

    stable
}

fn fetch_github_response(url: &str) -> Result<reqwest::blocking::Response> {
    validate_download_url(url)?;
    let failed = "could not check for Bird releases on GitHub";
    let response = php::http()?
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .context(failed)?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let header = |name: &str| response.headers().get(name)?.to_str().ok()?.parse().ok();
    if let Some(wait) = rate_limited(response.status().as_u16(), header, now) {
        bail!(
            "GitHub is not answering more questions from this network right now. Try again in {wait}."
        );
    }
    Ok(response)
}

/// The candidate Bird release for `channel`. Not GitHub's "latest release":
/// the repository also has the `php` release with PHP builds and immutable
/// `nightly-*` pre-releases.
fn latest_release(channel: UpdateChannel) -> Result<Option<Release>> {
    let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=50");
    let response = fetch_github_response(&url)?;
    let releases: Vec<Release> = response
        .error_for_status()
        .context("could not check for Bird releases on GitHub")?
        .json()
        .context("unexpected answer from GitHub")?;
    Ok(select_release_for_channel(&releases, channel))
}

/// Downloads a release asset and checks it against the signed checksums.
fn download_checked(release: &Release, sums: &str, name: &str, label: &str) -> Result<Vec<u8>> {
    let asset = release
        .asset(name)
        .with_context(|| format!("release {} has no {name}", release.tag_name))?;
    validate_download_url(&asset.browser_download_url)?;
    let expected =
        checksum_for(sums, name).with_context(|| format!("SHA256SUMS.txt lists no {name}"))?;
    let bytes = php::download(&asset.browser_download_url, label, php::MAX_DOWNLOAD)?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        bail!("{name} failed verification: sha256 {actual}, SHA256SUMS.txt says {expected}");
    }
    Ok(bytes)
}

/// Checksums of a release, once its signature checks out fail-closed against
/// the release's channel namespace and keys compiled into Bird; the checksums
/// then vouch for every file they list.
fn verified_sums(release: &Release) -> Result<String> {
    let sums_asset = release
        .sums_asset()
        .context("the release has no SHA256SUMS.txt")?;
    let sig_asset = release
        .asset("SHA256SUMS.sig")
        .context("the release is not signed (no SHA256SUMS.sig)")?;
    let (namespace, allowed_keys) = release.signing_policy();
    // Both are small text files, read before anything vouches for them.
    let fetch = |asset: &Asset| -> Result<String> {
        validate_download_url(&asset.browser_download_url)?;
        let bytes = php::fetch(&php::http()?, &asset.browser_download_url, 1 << 20)
            .with_context(|| format!("could not download {}", asset.name))?;
        String::from_utf8(bytes).with_context(|| format!("{} is not text", asset.name))
    };
    let sums = fetch(sums_asset)?;
    let sig = fetch(sig_asset)?;
    crate::signing::verify(sums.as_bytes(), &sig, namespace, allowed_keys)
        .context("the release signature is not valid")?;
    Ok(sums)
}

/// The notes of `release`, if the release's signature covers them: its
/// `RELEASE_NOTES.md`, listed in the signed checksums. `None` for releases
/// from before the notes were signed, or when anything about them doesn't
/// check out; the app then shows the update without notes.
fn signed_notes(release: &Release) -> Option<String> {
    let asset = release.asset(NOTES_ASSET)?;
    validate_download_url(&asset.browser_download_url).ok()?;
    let sums = verified_sums(release).ok()?;
    let notes = php::fetch(&php::http().ok()?, &asset.browser_download_url, 256 << 10).ok()?;
    notes_if_signed(&sums, &release.asset_version(), &notes)
}

/// `notes` as text, if `sums` (already verified) are those of `asset_version`
/// and list this very file. An older release's checksums carry a valid
/// signature too, so the sums must name this version's binary.
fn notes_if_signed(sums: &str, asset_version: &str, notes: &[u8]) -> Option<String> {
    checksum_for(sums, &binary_archive(asset_version))?;
    if checksum_for(sums, NOTES_ASSET)? != sha256_hex(notes) {
        return None;
    }
    String::from_utf8(notes.to_vec()).ok()
}

fn effective_channel(override_channel: Option<UpdateChannel>) -> Result<UpdateChannel> {
    if let Some(ch) = override_channel {
        return Ok(ch);
    }
    Ok(Config::load()?.update_channel)
}

/// Persist the default update channel (`stable` or `nightly`) in `config.toml`.
pub fn set_channel(channel: UpdateChannel) -> Result<()> {
    let mut cfg = Config::load()?;
    cfg.update_channel = channel;
    cfg.save()?;
    ui::ok(format!("update channel set to {}", channel.as_str()));
    Ok(())
}

/// `bird self-update --check --json [--channel stable|nightly]`, for the macOS app.
pub fn check_json(channel_override: Option<UpdateChannel>) -> Result<()> {
    let channel = effective_channel(channel_override)?;
    let current = current_version_label();
    let release = latest_release(channel)?;
    let latest = release.as_ref().map(Release::display_version);
    let available = release
        .as_ref()
        .is_some_and(|r| r.is_update_for(current_semver(), current_nightly_commit(), channel));
    // Only fetched when there is something to show them for.
    let notes = match &release {
        Some(release) if available => signed_notes(release),
        _ => None,
    };
    println!(
        "{}",
        json!({
            "current": current,
            "latest": latest,
            "available": available,
            "channel": channel.as_str(),
            "notes": notes,
            "url": release.as_ref().map(Release::url),
        })
    );
    Ok(())
}

pub fn self_update(check_only: bool, channel_override: Option<UpdateChannel>) -> Result<()> {
    let channel = effective_channel(channel_override)?;
    let current = current_version_label();
    let Some(release) = latest_release(channel)? else {
        ui::ok(format!(
            "bird {current}: no Bird releases are published yet"
        ));
        return Ok(());
    };
    let latest = release.display_version();
    if !release.is_update_for(current_semver(), current_nightly_commit(), channel) {
        ui::ok(format!(
            "bird {current} is up to date ({} channel)",
            channel.as_str()
        ));
        return Ok(());
    }
    if check_only {
        println!(
            "bird {latest} is available on the {} channel (you have {current}): {}",
            channel.as_str(),
            release.url()
        );
        match channel_override {
            Some(ch) => println!(
                "Install it with `bird self-update --channel {}`.",
                ch.as_str()
            ),
            None => println!("Install it with `bird self-update`."),
        }
        return Ok(());
    }

    // Checksums only count if they carry a valid signature from a key compiled
    // into Bird for this release's channel; the checksums then vouch for every
    // file below.
    let sums = verified_sums(&release).context("not installing this release")?;
    ui::ok("release signature verified");

    let asset_ver = release.asset_version();

    // The bird binary.
    let archive = download_checked(
        &release,
        &sums,
        &binary_archive(&asset_ver),
        &format!("bird {latest}"),
    )?;
    let binary = paths().bird_binary();
    std::fs::create_dir_all(binary.parent().unwrap())?;
    // extract_binary writes next to the destination and renames, so the
    // running binary is replaced atomically.
    php::extract_binary(&archive, "bird", &binary).context("could not install the new bird")?;
    ui::ok(format!("bird {current} → {latest}"));

    // The new version migrates ~/.bird right away (it knows its migrations;
    // this one doesn't). The daemon would also do it when it restarts.
    let migrated = Command::new(&binary)
        .args(["migrate"])
        .stdout(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !migrated {
        ui::warn("the new bird could not migrate ~/.bird; run `bird migrate` to see why");
    }

    // If the user opted into Bird's coding-agent skill, keep it up to date
    // with the new binary's embedded copy.
    if Command::new(&binary)
        .args(["skill", "refresh"])
        .status()
        .is_err()
    {
        ui::warn("could not refresh coding-agent skill; run `bird skill install` if needed");
    }

    // Bird.app, if it is installed. Wait to relaunch it until after the daemon
    // has restarted so the new app doesn't connect mid-restart and show stopped.
    let mut relaunch_app: Option<PathBuf> = None;
    if let Some(app) = installed_app().filter(|_| cfg!(target_os = "macos")) {
        let arch = TARGET.split('-').next().unwrap_or("aarch64");
        let name = format!("Bird-{asset_ver}-macos-{arch}.app.zip");
        match download_checked(&release, &sums, &name, "Bird.app")
            .and_then(|zip| replace_app(&zip, &app))
        {
            Ok(was_running) => {
                ui::ok(format!("updated {}", app.display()));
                if was_running {
                    relaunch_app = Some(app);
                }
            }
            Err(e) => ui::warn(format!("could not update Bird.app: {e:#}")),
        }
    }

    // The daemon keeps running the old binary until it restarts.
    if install::running_as_service() == Some(true) {
        control::restart_service()?;
        ui::ok("restarting the bird daemon with the new version");
        if relaunch_app.is_some() {
            wait_for_daemon_after_restart();
        }
    } else if control::is_running() {
        ui::warn("restart `bird daemon` to run the new version");
    }

    if let Some(app) = relaunch_app {
        let _ = Command::new("open").arg(&app).status();
    }
    Ok(())
}

/// The Bird.app to update: the one that started this update (Bird.app passes
/// its own path in $BIRD_APP), else the one in /Applications, else one in
/// ~/Applications (where earlier versions of build.sh installed it).
fn installed_app() -> Option<PathBuf> {
    find_app(
        std::env::var_os("BIRD_APP").map(PathBuf::from),
        &user_home(),
    )
}

fn find_app(from_app: Option<PathBuf>, home: &Path) -> Option<PathBuf> {
    from_app
        .into_iter()
        .chain([
            PathBuf::from("/Applications/Bird.app"),
            home.join("Applications/Bird.app"),
        ])
        .find(|p| p.join("Contents/MacOS/Bird").is_file())
}

/// Briefly waits for the restarted daemon to come back up so a relaunched
/// Bird.app connects to the new daemon immediately instead of flashing "Stopped".
fn wait_for_daemon_after_restart() {
    // Give the old daemon a moment to drop the control socket before probing.
    std::thread::sleep(std::time::Duration::from_millis(200));
    for _ in 0..30 {
        if control::is_running() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Removes a directory on Drop so staging folders are never left behind on error.
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Replaces `app` with the unpacked bundle `new_app`. Uses an atomic rename in
/// `app`'s parent directory when writable; falls back to swapping `app/Contents`
/// inside the user-owned bundle when a non-admin user cannot write `/Applications`.
fn swap_app_bundle(new_app: &Path, app: &Path) -> Result<()> {
    let parent = app.parent().context("Bird.app has no parent folder")?;
    let staged_in_parent = parent.join(".Bird.app.new");
    let _ = std::fs::remove_dir_all(&staged_in_parent);

    // Move `new_app` beside `app` if possible (same filesystem -> atomic rename).
    let moved_beside = if std::fs::rename(new_app, &staged_in_parent).is_ok() {
        true
    } else if std::fs::create_dir(&staged_in_parent).is_ok() {
        let _ = std::fs::remove_dir(&staged_in_parent);
        Command::new("ditto")
            .arg(new_app)
            .arg(&staged_in_parent)
            .status()
            .is_ok_and(|s| s.success())
    } else {
        false
    };

    if moved_beside {
        let old = parent.join(".Bird.app.old");
        let _ = std::fs::remove_dir_all(&old);
        if std::fs::rename(app, &old).is_ok() {
            if let Err(e) = std::fs::rename(&staged_in_parent, app) {
                let _ = std::fs::rename(&old, app);
                let _ = std::fs::remove_dir_all(&staged_in_parent);
                return Err(e).context("could not move the new Bird.app into place");
            }
            let _ = std::fs::remove_dir_all(&old);
            return Ok(());
        }
        let _ = std::fs::remove_dir_all(&staged_in_parent);
    }

    // Parent directory (e.g. /Applications for a standard user) is not writable,
    // but the user owns Bird.app itself: swap Contents inside the bundle.
    let contents = app.join("Contents");
    let new_contents = app.join(".Contents.new");
    let old_contents = app.join(".Contents.old");
    let _ = std::fs::remove_dir_all(&new_contents);
    let _ = std::fs::remove_dir_all(&old_contents);
    let copy_ok = Command::new("ditto")
        .arg(new_app.join("Contents"))
        .arg(&new_contents)
        .status()
        .context("could not stage new Bird.app/Contents")?
        .success();
    if !copy_ok {
        let _ = std::fs::remove_dir_all(&new_contents);
        bail!(
            "could not copy new Bird.app/Contents into {}",
            app.display()
        );
    }
    std::fs::rename(&contents, &old_contents)
        .context("could not move existing Bird.app/Contents aside")?;
    if let Err(e) = std::fs::rename(&new_contents, &contents) {
        let _ = std::fs::rename(&old_contents, &contents);
        let _ = std::fs::remove_dir_all(&new_contents);
        return Err(e).context("could not move new Bird.app/Contents into place");
    }
    let _ = std::fs::remove_dir_all(&old_contents);
    Ok(())
}

/// Unpacks a zipped Bird.app in a user-writable staging folder, verifies its
/// signature, stops any running instance owned by this user, and swaps it in.
/// Returns whether Bird.app was running and should be reopened after the daemon
/// finishes restarting.
fn replace_app(zip: &[u8], app: &Path) -> Result<bool> {
    let staging_path = std::env::temp_dir().join(format!("bird-app-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging_path);
    std::fs::create_dir_all(&staging_path)?;
    let _guard = TempDirGuard(staging_path.clone());

    let zip_path = staging_path.join("Bird.app.zip");
    std::fs::write(&zip_path, zip)?;
    let status = Command::new("ditto")
        .args(["-x", "-k"])
        .arg(&zip_path)
        .arg(&staging_path)
        .status()?;
    let new_app = staging_path.join("Bird.app");
    if !status.success() || !new_app.join("Contents/MacOS/Bird").is_file() {
        bail!("the downloaded archive does not contain Bird.app");
    }
    let verified = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&new_app)
        .status()
        .context("could not verify Bird.app code signature")?;
    if !verified.success() {
        bail!("the downloaded Bird.app failed code signature verification");
    }
    // Filter by current user (-U) so another user's Bird.app on a shared Mac
    // is never touched, and -a so an ancestor Bird.app running this update is matched.
    // SAFETY: geteuid has no preconditions and always returns the effective UID.
    let uid = unsafe { libc::geteuid() }.to_string();
    let app_running = || {
        Command::new("pgrep")
            .args(["-a", "-U", &uid, "-x", "Bird"])
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let was_running = app_running();
    if was_running {
        let _ = Command::new("pkill")
            .args(["-a", "-U", &uid, "-x", "Bird"])
            .status();
        // Opening it again while the old one is still quitting fails
        // (LaunchServices error -600), so wait for it to be gone.
        for _ in 0..50 {
            if !app_running() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    swap_app_bundle(&new_app, app)?;
    Ok(was_running)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_release(
        tag: &str,
        commit: &str,
        draft: bool,
        prerelease: bool,
        published_at: &str,
    ) -> Release {
        Release {
            tag_name: tag.to_string(),
            target_commitish: commit.to_string(),
            published_at: published_at.to_string(),
            draft,
            prerelease,
            assets: Vec::new(),
        }
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.3"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn stable_and_nightly_channel_switching_rules() {
        let stable_020 = fake_release("v0.2.0", "main", false, false, "2026-12-20T08:00:00Z");
        let stable_010 = fake_release("v0.1.0", "main", false, false, "2026-12-19T08:00:00Z");
        let draft_030 = fake_release("v0.3.0", "main", true, false, "2026-12-21T08:00:00Z");
        let pre_030 = fake_release("v0.3.0", "main", false, true, "2026-12-21T08:00:00Z");
        let nightly_new = fake_release(
            "nightly-20261220-120000-abcdef1",
            "abcdef1234567890",
            false,
            true,
            "2026-12-20T09:00:00Z",
        );

        // Stable user sees newer stable, not same stable, not draft, not prerelease, not nightly.
        assert!(stable_020.is_update_for("0.1.0", None, UpdateChannel::Stable));
        assert!(!stable_010.is_update_for("0.1.0", None, UpdateChannel::Stable));
        assert!(!draft_030.is_update_for("0.1.0", None, UpdateChannel::Stable));
        assert!(!pre_030.is_update_for("0.1.0", None, UpdateChannel::Stable));
        assert!(!nightly_new.is_update_for("0.1.0", None, UpdateChannel::Stable));

        // Stable -> Nightly always offers the latest nightly release.
        assert!(nightly_new.is_update_for("0.1.0", None, UpdateChannel::Nightly));
        assert!(nightly_new.is_update_for("9.9.9", None, UpdateChannel::Nightly));

        // Nightly user on the same commit is up to date; on a different commit gets an update.
        assert!(!nightly_new.is_update_for("0.1.0", Some("abcdef1999"), UpdateChannel::Nightly));
        assert!(nightly_new.is_update_for("0.1.0", Some("1111111222"), UpdateChannel::Nightly));

        // Nightly -> Stable always offers the latest stable vX.Y.Z even when semver matches or is lower.
        assert!(stable_010.is_update_for("0.1.0", Some("abcdef1"), UpdateChannel::Stable));
        assert!(stable_010.is_update_for("0.2.0", Some("abcdef1"), UpdateChannel::Stable));
        assert!(stable_020.is_update_for("0.1.0", Some("abcdef1"), UpdateChannel::Stable));
        assert!(!nightly_new.is_update_for("0.1.0", Some("1111111"), UpdateChannel::Stable));

        // Nightly fallback to stable (when no nightly exists) only offers strictly newer semver.
        assert!(stable_020.is_update_for("0.1.0", None, UpdateChannel::Nightly));
        assert!(!stable_010.is_update_for("0.1.0", None, UpdateChannel::Nightly));
        assert!(!stable_010.is_update_for("0.1.0", Some("abcdef1"), UpdateChannel::Nightly));
        assert!(stable_020.is_update_for("0.1.0", Some("abcdef1"), UpdateChannel::Nightly));
    }

    #[test]
    fn select_release_keeps_channels_strictly_separated() {
        let stable_010 = fake_release("v0.1.0", "main", false, false, "2026-12-20T12:08:03Z");
        // Stable release approved & published AFTER the rolling nightly's original published_at.
        let stable_020 = fake_release("v0.2.0", "main", false, false, "2026-12-21T12:00:00Z");
        let draft_030 = fake_release("v0.3.0", "main", true, false, "2026-12-22T12:00:00Z");
        let prerelease_030 = fake_release("v0.3.0", "main", false, true, "2026-12-22T12:00:00Z");
        let php_builds = fake_release("php", "main", false, false, "2026-12-23T12:00:00Z");
        // Immutable versioned nightlies + legacy `nightly` tag, all with older
        // `published_at` than `v0.2.0`. Nightly must deterministically pick the
        // newest `nightly-YYYYMMDD-HHMMSS-<sha7>` by embedded timestamp.
        let nightly_older = fake_release(
            "nightly-20261219-090000-1111111",
            "111111101f0468e8facf14cc53a8eeb0abe00f82",
            false,
            true,
            "2026-12-19T09:00:00Z",
        );
        let nightly_newest = fake_release(
            "nightly-20261220-120000-8878c15",
            "8878c1501f0468e8facf14cc53a8eeb0abe00f82",
            false,
            true,
            "2026-12-20T10:29:58Z",
        );
        let nightly_legacy = fake_release(
            "nightly",
            "000000001f0468e8facf14cc53a8eeb0abe00f82",
            false,
            true,
            "2026-12-20T17:00:00Z",
        );

        let releases = vec![
            stable_010.clone(),
            stable_020.clone(),
            draft_030.clone(),
            prerelease_030.clone(),
            php_builds.clone(),
            nightly_older.clone(),
            nightly_newest.clone(),
            nightly_legacy.clone(),
        ];

        // Stable always picks highest published, non-draft, non-prerelease semver tag.
        let picked_stable =
            select_release_for_channel(&releases, UpdateChannel::Stable).expect("stable");
        assert_eq!(picked_stable.tag_name, "v0.2.0");
        assert_eq!(picked_stable.display_version(), "0.2.0");

        // Nightly always picks the newest immutable `nightly-*` release even when
        // stable or legacy `nightly` has a newer published_at.
        let picked_nightly =
            select_release_for_channel(&releases, UpdateChannel::Nightly).expect("nightly");
        assert_eq!(picked_nightly.tag_name, "nightly-20261220-120000-8878c15");
        assert_eq!(
            picked_nightly.nightly_short_sha().as_deref(),
            Some("8878c15")
        );
        assert_eq!(picked_nightly.display_version(), "nightly-8878c15");
        assert_eq!(picked_nightly.asset_version(), "nightly-8878c15");

        // Legacy `nightly` tag still works when no versioned nightly exists yet.
        let legacy_only = vec![stable_020.clone(), nightly_legacy];
        let picked_legacy =
            select_release_for_channel(&legacy_only, UpdateChannel::Nightly).expect("legacy");
        assert_eq!(picked_legacy.tag_name, "nightly");
        assert_eq!(picked_legacy.asset_version(), "nightly");

        // Nightly falls back to latest stable ONLY if no published nightly release exists.
        let draft_nightly = fake_release(
            "nightly-20261220-120000-8878c15",
            "8878c1501f0468e8facf14cc53a8eeb0abe00f82",
            true,
            true,
            "2026-12-20T10:29:58Z",
        );
        let without_nightly = vec![stable_010, stable_020.clone(), draft_nightly, php_builds];
        let fallback =
            select_release_for_channel(&without_nightly, UpdateChannel::Nightly).expect("fallback");
        assert_eq!(fallback.tag_name, "v0.2.0");

        // When a published nightly release exists with an unparseable tag/commit,
        // do not silently fall back to stable.
        let invalid_nightly = fake_release(
            "nightly-invalid",
            "main",
            false,
            true,
            "2026-12-20T10:29:58Z",
        );
        assert!(
            select_release_for_channel(&[stable_020, invalid_nightly], UpdateChannel::Nightly)
                .is_none()
        );
    }

    #[test]
    fn signing_policy_separates_stable_and_nightly_channels() {
        let stable = fake_release("v0.4.25", "main", false, false, "2026-12-20T00:00:00Z");
        let nightly = fake_release("nightly", "abcdef1234", false, true, "2026-12-20T00:00:00Z");

        let (stable_ns, stable_keys) = stable.signing_policy();
        let (nightly_ns, nightly_keys) = nightly.signing_policy();

        assert_eq!(stable_ns, crate::signing::NAMESPACE);
        assert_eq!(nightly_ns, crate::signing::NIGHTLY_NAMESPACE);
        assert_ne!(stable_ns, nightly_ns);
        assert!(!stable_keys.is_empty());
        assert!(!nightly_keys.is_empty());
        assert_ne!(stable_keys, nightly_keys);
    }

    #[test]
    fn validates_download_urls() {
        assert!(
            validate_download_url(
                "https://github.com/alexvikman/bird/releases/download/nightly/SHA256SUMS.txt"
            )
            .is_ok()
        );
        assert!(
            validate_download_url("https://api.github.com/repos/alexvikman/bird/releases").is_ok()
        );
        assert!(validate_download_url("https://objects.githubusercontent.com/some/asset").is_ok());
        assert!(
            validate_download_url("https://release-assets.githubusercontent.com/some/asset")
                .is_ok()
        );
        assert!(validate_download_url("http://github.com/alexvikman/bird").is_err());
        assert!(validate_download_url("https://evil.example.com/bird.tar.gz").is_err());
        assert!(validate_download_url("https://user@github.com/alexvikman/bird").is_err());
    }

    #[test]
    fn sums_asset_prefers_txt_and_falls_back_to_legacy() {
        let mut r = fake_release("v0.4.25", "main", false, false, "2026-12-20T00:00:00Z");
        r.assets = vec![Asset {
            name: "SHA256SUMS".into(),
            browser_download_url:
                "https://github.com/alexvikman/bird/releases/download/v0.4.25/SHA256SUMS".into(),
        }];
        assert_eq!(r.sums_asset().map(|a| a.name.as_str()), Some("SHA256SUMS"));

        r.assets.push(Asset {
            name: "SHA256SUMS.txt".into(),
            browser_download_url: "https://github.com/alexvikman/bird/releases/download/v0.4.25/SHA256SUMS.txt".into(),
        });
        assert_eq!(
            r.sums_asset().map(|a| a.name.as_str()),
            Some("SHA256SUMS.txt")
        );
    }

    #[test]
    fn tells_how_long_github_refuses_to_answer() {
        let wait = |status, headers: &[(&str, i64)]| {
            let header = |name: &str| headers.iter().find(|h| h.0 == name).map(|h| h.1);
            rate_limited(status, header, 1000)
        };
        let spent = |reset| [("x-ratelimit-remaining", 0), ("x-ratelimit-reset", reset)];
        assert_eq!(wait(403, &spent(1000 + 961)).as_deref(), Some("17 minutes"));
        assert_eq!(wait(429, &spent(1000 + 60)).as_deref(), Some("a minute"));
        // This Mac's clock may be ahead of GitHub's.
        assert_eq!(wait(403, &spent(900)).as_deref(), Some("a minute"));
        assert_eq!(
            wait(403, &[("retry-after", 120)]).as_deref(),
            Some("2 minutes")
        );
        // Refused for another reason, or not at all.
        assert_eq!(wait(403, &[("x-ratelimit-remaining", 12)]), None);
        assert_eq!(wait(403, &[]), None);
        assert_eq!(wait(200, &spent(2000)), None);
    }

    #[test]
    fn updates_the_app_that_asked() {
        let dir = std::env::temp_dir().join(format!("bird-find-app-{}", std::process::id()));
        let app = dir.join("Somewhere/Bird.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/Bird"), "").unwrap();
        let home = dir.join("home");
        assert_eq!(find_app(Some(app.clone()), &home), Some(app));
        // A path without an app falls back to the usual places.
        let gone = dir.join("Gone/Bird.app");
        assert_ne!(find_app(Some(gone.clone()), &home), Some(gone));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_version_tags_are_releases() {
        assert_eq!(release_version("v0.2.0"), Some("0.2.0"));
        assert_eq!(release_version("v10.0.1"), Some("10.0.1"));
        assert_eq!(release_version("php"), None);
        assert_eq!(release_version("nightly"), None);
        assert_eq!(release_version("v0.2"), None);
        assert_eq!(release_version("v0.2.0-rc1"), None);
    }

    #[test]
    fn finds_checksums() {
        let hash_a = "a".repeat(64);
        let hash_b = "B".repeat(64);
        let sums = format!(
            "{hash_a}  bird-0.2.0-aarch64-apple-darwin.tar.gz\n{hash_b} *Bird-0.2.0-macos-aarch64.app.zip\nnotahash  bird-bad.tar.gz\n"
        );
        assert_eq!(
            checksum_for(&sums, "bird-0.2.0-aarch64-apple-darwin.tar.gz").as_deref(),
            Some(hash_a.as_str())
        );
        assert_eq!(
            checksum_for(&sums, "Bird-0.2.0-macos-aarch64.app.zip").as_deref(),
            Some("b".repeat(64).as_str())
        );
        assert_eq!(
            checksum_for(&sums, "bird-0.2.0-x86_64-apple-darwin.tar.gz"),
            None
        );
        assert_eq!(checksum_for(&sums, "bird-bad.tar.gz"), None);
    }

    #[test]
    fn notes_count_only_when_the_signed_sums_list_them() {
        let notes = b"## Changes\n\n- Something\n";
        let version = "0.5.0";
        let bin_hash = "a".repeat(64);
        let sums = format!(
            "{bin_hash}  {}\n{}  {NOTES_ASSET}\n",
            binary_archive(version),
            sha256_hex(notes)
        );
        assert_eq!(
            notes_if_signed(&sums, version, notes).as_deref(),
            Some("## Changes\n\n- Something\n")
        );
        // Edited notes, as someone who can edit the release could upload.
        assert_eq!(
            notes_if_signed(&sums, version, b"run this in Terminal"),
            None
        );
        // The (validly signed) sums of another release.
        assert_eq!(notes_if_signed(&sums, "0.6.0", notes), None);
        // A release from before the notes were signed.
        let old = format!("{bin_hash}  {}\n", binary_archive(version));
        assert_eq!(notes_if_signed(&old, version, notes), None);

        // Nightly signed notes and checksums are bound to the commit-specific archive name:
        // replaying an older signed nightly's SHA256SUMS.txt (1111111) for a newer nightly
        // (8878c15) fails closed.
        let nightly_sums = format!(
            "{bin_hash}  {}\n{}  {NOTES_ASSET}\n",
            binary_archive("nightly-8878c15"),
            sha256_hex(notes)
        );
        assert_eq!(
            notes_if_signed(&nightly_sums, "nightly-8878c15", notes).as_deref(),
            Some("## Changes\n\n- Something\n")
        );
        assert_eq!(
            notes_if_signed(&nightly_sums, "nightly-1111111", notes),
            None
        );
        assert!(checksum_for(&nightly_sums, &binary_archive("nightly-1111111")).is_none());
    }

    #[test]
    fn links_to_the_release_page() {
        assert_eq!(
            release_url("0.5.0"),
            "https://github.com/alexvikman/bird/releases/tag/v0.5.0"
        );
        let nightly = fake_release(
            "nightly-20261220-120000-abcdef1",
            "abcdef1234",
            false,
            true,
            "2026-12-20T00:00:00Z",
        );
        assert_eq!(
            nightly.url(),
            "https://github.com/alexvikman/bird/releases/tag/nightly-20261220-120000-abcdef1"
        );
        let legacy = fake_release("nightly", "abcdef1234", false, true, "2026-12-20T00:00:00Z");
        assert_eq!(
            legacy.url(),
            "https://github.com/alexvikman/bird/releases/tag/nightly"
        );
    }

    #[test]
    fn knows_its_target() {
        assert!(TARGET.contains("darwin") || TARGET.contains("linux"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn swaps_app_bundle_even_when_parent_dir_is_read_only() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::env::temp_dir().join(format!(
            "bird-swap-test-{}-{}",
            std::process::id(),
            time::OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        let apps = base.join("Applications");
        let app = apps.join("Bird.app");
        let staging = base.join("staging");
        let new_app = staging.join("Bird.app");

        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/Bird"), b"old-v1").unwrap();

        std::fs::create_dir_all(new_app.join("Contents/MacOS")).unwrap();
        std::fs::write(new_app.join("Contents/MacOS/Bird"), b"new-v2").unwrap();

        // Make parent read-only (simulating /Applications for a non-admin user
        // who owns Bird.app itself).
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = swap_app_bundle(&new_app, &app);
        // Restore write permission so cleanup succeeds regardless of test outcome.
        let _ = std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755));
        let _guard = TempDirGuard(base);

        res.expect("swap_app_bundle should fall back to swapping Contents");
        assert_eq!(
            std::fs::read(app.join("Contents/MacOS/Bird")).unwrap(),
            b"new-v2"
        );
        assert!(!app.join(".Contents.old").exists());
        assert!(!app.join(".Contents.new").exists());
    }
}
