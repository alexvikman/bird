//! Cloudflare Access protection for named tunnels (`bird share:access`).
//!
//! Manages a single self-hosted wildcard Access application (`*.<domain>`) and
//! its email allow-list policy through the Cloudflare API, using the account
//! ID already stored in `~/.bird/tunnel/cert.pem` and a narrowly scoped API
//! token (`Access: Apps and Policies: Edit`) stored in
//! `~/.bird/tunnel/access-token` (`0600`).

use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde_json::{Value, json};

use crate::paths::paths;
use crate::ui;

const CF_API: &str = "https://api.cloudflare.com/client/v4";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const SESSION_DURATION: &str = "24h";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessState {
    pub app_id: String,
    pub policy_id: String,
}

/// Extracts Cloudflare's `accountID` from `~/.bird/tunnel/cert.pem`.
pub fn account_id_from_cert(pem: &str) -> Result<String> {
    const BEGIN: &str = "-----BEGIN ARGO TUNNEL TOKEN-----";
    const END: &str = "-----END ARGO TUNNEL TOKEN-----";
    let (_, after_begin) = pem
        .split_once(BEGIN)
        .context("cert.pem does not contain an ARGO TUNNEL TOKEN block")?;
    let (body, _) = after_begin
        .split_once(END)
        .context("cert.pem has an incomplete ARGO TUNNEL TOKEN block")?;
    let b64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&b64)
        .context("could not base64-decode ARGO TUNNEL TOKEN in cert.pem")?;
    let json: Value = serde_json::from_slice(&decoded)
        .context("ARGO TUNNEL TOKEN in cert.pem is not valid JSON")?;
    let account_id = json
        .get("accountID")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .context("cert.pem has no accountID")?;
    Ok(account_id.to_string())
}

/// Pre-filled Cloudflare dashboard link that creates an API token with only
/// `Access: Apps and Policies: Edit` scoped to `account_id`.
pub fn token_template_url(account_id: &str) -> String {
    // [{"key":"access","type":"edit"}]
    const PERMS: &str = "[%7B%22key%22%3A%22access%22%2C%22type%22%3A%22edit%22%7D]";
    format!(
        "https://dash.cloudflare.com/profile/api-tokens?permissionGroupKeys={PERMS}&accountId={account_id}&name=Bird%20Share%20Access"
    )
}

/// Maps Bird mail rules (`me@example.com`, `*@example.com`) to Cloudflare
/// Access policy `include` objects.
pub fn include_rules(mail: &[String]) -> Vec<Value> {
    mail.iter()
        .map(|rule| match rule.strip_prefix("*@") {
            Some(domain) => json!({ "email_domain": { "domain": domain } }),
            None => json!({ "email": { "email": rule } }),
        })
        .collect()
}

fn read_account_id() -> Result<String> {
    let cert = paths().tunnel_cert();
    let pem = std::fs::read_to_string(&cert).with_context(|| {
        format!(
            "could not read {}; run `bird share:login <domain>` first",
            cert.display()
        )
    })?;
    account_id_from_cert(&pem)
}

fn read_saved_token() -> Option<String> {
    std::fs::read_to_string(paths().tunnel_access_token())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn save_token(token: &str) -> Result<()> {
    let dir = paths().tunnel_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let file = paths().tunnel_access_token();
    let tmp = dir.join(format!(".access-token.tmp.{}", std::process::id()));
    std::fs::write(&tmp, format!("{token}\n"))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&tmp, &file)?;
    Ok(())
}

fn resolve_token(
    account_id: &str,
    explicit: Option<&str>,
    allow_prompt: bool,
) -> Result<(String, bool)> {
    if let Some(t) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok((t.to_string(), true));
    }
    if let Some(t) = read_saved_token() {
        return Ok((t, false));
    }
    if let Ok(t) = std::env::var("CLOUDFLARE_API_TOKEN") {
        let t = t.trim();
        if !t.is_empty() {
            return Ok((t.to_string(), true));
        }
    }
    let url = token_template_url(account_id);
    if !allow_prompt || !io::stdin().is_terminal() {
        bail!(
            "Cloudflare Access needs a Cloudflare API token with `Access: Apps and Policies: Edit`.\n\
             Create one here: {url}\n\
             Then pass `--token <TOKEN>` or set `CLOUDFLARE_API_TOKEN`."
        );
    }

    println!("Cloudflare Access needs an API token with `Access: Apps and Policies: Edit`.");
    println!("Open this pre-filled link, click Create Token, and paste it below:\n");
    println!("  {url}\n");
    open_browser_best_effort(&url);

    eprint!("API token: ");
    io::stderr().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let token = input.trim().to_string();
    if token.is_empty() {
        bail!("no API token entered");
    }
    Ok((token, true))
}

fn open_browser_best_effort(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn client() -> Result<Client> {
    Client::builder()
        .user_agent(concat!("bird/", env!("CARGO_PKG_VERSION")))
        .timeout(REQUEST_TIMEOUT)
        .build()
        .context("could not build HTTP client")
}

fn format_cf_error(status: StatusCode, body: &str) -> String {
    let mut parts = Vec::new();
    let mut codes = Vec::new();
    if let Ok(v) = serde_json::from_str::<Value>(body)
        && let Some(errors) = v.get("errors").and_then(|e| e.as_array())
    {
        for err in errors {
            if let Some(code) = err.get("code").and_then(|c| c.as_u64()) {
                codes.push(code);
            }
            if let Some(msg) = err.get("message").and_then(|m| m.as_str()) {
                parts.push(msg.to_string());
            }
        }
    }
    let detail = if parts.is_empty() {
        body.trim().to_string()
    } else {
        parts.join("; ")
    };
    let lower = detail.to_ascii_lowercase();
    let mut out = format!("Cloudflare API returned {status}: {detail}");
    if status == StatusCode::UNAUTHORIZED
        || status == StatusCode::FORBIDDEN
        || codes.contains(&10000)
    {
        out.push_str(
            "\nMake sure the API token has `Account → Access: Apps and Policies: Edit` (and run with `--token <NEW_TOKEN>` to replace a saved token).",
        );
    } else if lower.contains("organization")
        || lower.contains("zero trust")
        || codes.contains(&12130)
    {
        out.push_str(
            "\nActivate the free Cloudflare Zero Trust plan once at https://one.dash.cloudflare.com (with One-time PIN enabled under Settings → Authentication → Login methods), then retry.",
        );
    }
    out
}

fn parse_result_id(body: &str, what: &str) -> Result<String> {
    let v: Value = serde_json::from_str(body)
        .with_context(|| format!("unexpected Cloudflare response when creating {what}"))?;
    let id = v
        .get("result")
        .and_then(|r| r.get("id"))
        .and_then(|i| i.as_str())
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Cloudflare response had no id for {what}"))?;
    Ok(id.to_string())
}

/// Creates or updates Cloudflare Access on `*.<domain>` for `mail` rules.
pub fn ensure_access(
    domain: &str,
    mail: &[String],
    existing_app: Option<&str>,
    existing_policy: Option<&str>,
    explicit_token: Option<&str>,
) -> Result<AccessState> {
    if mail.is_empty() {
        bail!("at least one email address (or `*@example.com`) is required");
    }
    let account_id = read_account_id()?;
    let (token, should_save_token) = resolve_token(&account_id, explicit_token, true)?;
    let http = client()?;
    let include = include_rules(mail);

    // Update existing policy in place when app + policy already exist.
    if let (Some(app_id), Some(policy_id)) = (existing_app, existing_policy) {
        let resp = http
            .put(format!(
                "{CF_API}/accounts/{account_id}/access/apps/{app_id}/policies/{policy_id}"
            ))
            .bearer_auth(&token)
            .json(&json!({
                "name": "Bird allowed emails",
                "decision": "allow",
                "precedence": 1,
                "include": include,
            }))
            .send()
            .context("could not reach Cloudflare API")?;
        let status = resp.status();
        let body = resp.text().unwrap_or_default();
        if status.is_success() {
            if should_save_token {
                save_token(&token)?;
            }
            return Ok(AccessState {
                app_id: app_id.to_string(),
                policy_id: policy_id.to_string(),
            });
        }
        if status != StatusCode::NOT_FOUND {
            bail!("{}", format_cf_error(status, &body));
        }
        ui::warn("existing Cloudflare Access app/policy was removed remotely; creating a new one");
    }

    // Create the wildcard self-hosted Access application.
    let wildcard = format!("*.{domain}");
    let app_resp = http
        .post(format!("{CF_API}/accounts/{account_id}/access/apps"))
        .bearer_auth(&token)
        .json(&json!({
            "name": format!("Bird ({wildcard})"),
            "domain": wildcard,
            "type": "self_hosted",
            "session_duration": SESSION_DURATION,
            "app_launcher_visible": false,
        }))
        .send()
        .context("could not reach Cloudflare API")?;
    let app_status = app_resp.status();
    let app_body = app_resp.text().unwrap_or_default();
    if !app_status.is_success() {
        bail!("{}", format_cf_error(app_status, &app_body));
    }
    let app_id = parse_result_id(&app_body, "Access application")?;

    // Attach the email allow-list policy; roll back the app on failure.
    let pol_resp = http
        .post(format!(
            "{CF_API}/accounts/{account_id}/access/apps/{app_id}/policies"
        ))
        .bearer_auth(&token)
        .json(&json!({
            "name": "Bird allowed emails",
            "decision": "allow",
            "precedence": 1,
            "include": include,
        }))
        .send()
        .context("could not reach Cloudflare API")?;
    let pol_status = pol_resp.status();
    let pol_body = pol_resp.text().unwrap_or_default();
    if !pol_status.is_success() {
        let _ = delete_app(&http, &account_id, &token, &app_id);
        bail!("{}", format_cf_error(pol_status, &pol_body));
    }
    let policy_id = parse_result_id(&pol_body, "Access policy")?;

    if should_save_token {
        save_token(&token)?;
    }

    Ok(AccessState { app_id, policy_id })
}

fn delete_app(http: &Client, account_id: &str, token: &str, app_id: &str) -> Result<()> {
    let resp = http
        .delete(format!(
            "{CF_API}/accounts/{account_id}/access/apps/{app_id}"
        ))
        .bearer_auth(token)
        .send()
        .context("could not reach Cloudflare API")?;
    let status = resp.status();
    if status.is_success() || status == StatusCode::NOT_FOUND {
        return Ok(());
    }
    let body = resp.text().unwrap_or_default();
    bail!("{}", format_cf_error(status, &body));
}

/// Removes the Cloudflare Access application for `*.<domain>`.
pub fn remove_access(app_id: &str, explicit_token: Option<&str>) -> Result<()> {
    let account_id = read_account_id()?;
    let (token, _) = resolve_token(&account_id, explicit_token, false)?;
    let http = client()?;
    delete_app(&http, &account_id, &token, app_id)
}

/// Best-effort deletion of the Access app during `bird share:logout`.
pub fn remove_access_best_effort(app_id: &str) -> Option<String> {
    let Ok(account_id) = read_account_id() else {
        return Some(format!(
            "could not read account ID to delete Cloudflare Access app {app_id}; delete it in Zero Trust if still present"
        ));
    };
    let Some(token) = read_saved_token() else {
        return Some(format!(
            "no saved API token to delete Cloudflare Access app {app_id}; delete it in Zero Trust if still present"
        ));
    };
    let Ok(http) = client() else {
        return Some(format!("could not delete Cloudflare Access app {app_id}"));
    };
    match delete_app(&http, &account_id, &token, app_id) {
        Ok(()) => None,
        Err(e) => Some(format!(
            "could not delete Cloudflare Access app {app_id} ({e:#}); delete it in Zero Trust if still present"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_account_id_from_cert_pem() {
        let payload = base64::engine::general_purpose::STANDARD
            .encode(r#"{"zoneID":"z1","accountID":"acc-12345","apiToken":"secret"}"#);
        let pem = format!(
            "-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----\n\
             -----BEGIN ARGO TUNNEL TOKEN-----\n{payload}\n-----END ARGO TUNNEL TOKEN-----\n"
        );
        assert_eq!(account_id_from_cert(&pem).unwrap(), "acc-12345");
        assert!(account_id_from_cert("no token here").is_err());
    }

    #[test]
    fn builds_access_include_rules() {
        let rules = include_rules(&["me@example.com".to_string(), "*@company.se".to_string()]);
        assert_eq!(
            rules,
            vec![
                json!({ "email": { "email": "me@example.com" } }),
                json!({ "email_domain": { "domain": "company.se" } }),
            ]
        );
    }

    #[test]
    fn builds_prefilled_token_template_url() {
        let url = token_template_url("acc-999");
        assert!(
            url.starts_with("https://dash.cloudflare.com/profile/api-tokens?permissionGroupKeys=")
        );
        assert!(url.contains("accountId=acc-999"));
        assert!(url.contains("access"));
    }

    #[test]
    fn formats_cloudflare_api_errors() {
        let auth = format_cf_error(
            StatusCode::FORBIDDEN,
            r#"{"success":false,"errors":[{"code":10000,"message":"Authentication error"}]}"#,
        );
        assert!(auth.contains("Authentication error"));
        assert!(auth.contains("Access: Apps and Policies: Edit"));

        let zt = format_cf_error(
            StatusCode::BAD_REQUEST,
            r#"{"success":false,"errors":[{"code":12130,"message":"Zero Trust organization not found"}]}"#,
        );
        assert!(zt.contains("one.dash.cloudflare.com"));
    }
}
