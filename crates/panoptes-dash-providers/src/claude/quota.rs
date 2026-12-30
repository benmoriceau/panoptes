//! Account quota discovery for Claude Code via the Anthropic OAuth usage endpoint.
//!
//! Only runs when the `claude` CLI is installed and local OAuth credentials are present (in
//! `<claude_dir>/.credentials.json` or, on macOS, the `Claude Code-credentials` keychain item),
//! and only while an engine polls quotas (`DashboardEngine::with_quota_polling`).
//! The bearer token is piped to `curl` via stdin (`-K -`) so it never appears in process argv,
//! and neither credentials nor tokens are ever logged. `curl` ignores the user's `~/.curlrc`
//! (`-q`), which could otherwise print the token (`verbose`) or route it elsewhere (`proxy`).
//! Any missing tool, missing credential, or network/parse error returns an empty list silently.

use super::AGENT_ID;
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec};
use panoptes_dash_protocol::{ProviderQuota, QuotaWindow};
use serde::Deserialize;
use std::env;
use std::fs;
use std::path::Path;
use std::time::Duration;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(3);
const CURL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize)]
struct CredentialsFile {
    #[serde(rename = "claudeAiOauth")]
    claude_ai_oauth: Option<OAuthCredentials>,
    #[serde(rename = "oauthAccessToken")]
    oauth_access_token: Option<String>,
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthCredentials {
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
    #[serde(rename = "expiresAt")]
    expires_at: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct UsageResponse {
    five_hour: Option<UsageWindow>,
    seven_day: Option<UsageWindow>,
}

#[derive(Debug, Deserialize)]
struct UsageWindow {
    utilization: Option<f64>,
    resets_at: Option<String>,
}

/// Returns `true` if `claude` is found on `PATH`.
pub(super) fn claude_binary_available() -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| dir.join("claude").is_file())
}

/// Fetches remaining session (5h) and weekly (7d) quotas for Claude Code.
pub(super) fn poll_quota(
    claude_dir: &Path,
    runner: &dyn CommandRunner,
    now_ms: u64,
    tool_available: bool,
) -> Vec<ProviderQuota> {
    if !tool_available {
        return Vec::new();
    }
    let Some(token) = load_access_token(claude_dir, runner, now_ms) else {
        return Vec::new();
    };
    if !is_safe_header_token(&token) {
        return Vec::new();
    }
    let curl_config = format!(
        "header = \"Authorization: Bearer {token}\"\n\
         header = \"anthropic-beta: oauth-2025-04-20\"\n\
         header = \"User-Agent: claude-code/2.0\"\n"
    );
    let spec = CommandSpec::new("curl")
        // `-q` (ignore ~/.curlrc) only works as the first argument.
        .args([
            "-q",
            "-sS",
            "--fail",
            "--max-time",
            "8",
            "-K",
            "-",
            USAGE_URL,
        ])
        .stdin(curl_config.into_bytes())
        .timeout(CURL_TIMEOUT);
    let output = match runner.run(&spec) {
        Ok(out) => out,
        Err(err) => {
            tracing::debug!(error = %err, "claude usage request failed");
            return Vec::new();
        }
    };
    if !output.success {
        tracing::debug!("claude usage request returned non-zero status");
        return Vec::new();
    }
    parse_usage_json(&output.stdout_text())
}

/// Reads the OAuth access token from `<claude_dir>/.credentials.json` or (on macOS) Keychain.
fn load_access_token(claude_dir: &Path, runner: &dyn CommandRunner, now_ms: u64) -> Option<String> {
    let creds_path = claude_dir.join(".credentials.json");
    if let Ok(raw) = fs::read_to_string(&creds_path) {
        return extract_token(&raw, now_ms);
    }
    load_keychain_token(runner, now_ms)
}

#[cfg(target_os = "macos")]
fn load_keychain_token(runner: &dyn CommandRunner, now_ms: u64) -> Option<String> {
    let spec = CommandSpec::new("security")
        .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-w"])
        .timeout(KEYCHAIN_TIMEOUT);
    let output = runner.run(&spec).ok()?;
    if !output.success {
        return None;
    }
    extract_token(output.stdout_text().trim(), now_ms)
}

#[cfg(not(target_os = "macos"))]
fn load_keychain_token(_runner: &dyn CommandRunner, _now_ms: u64) -> Option<String> {
    let _ = (KEYCHAIN_SERVICE, KEYCHAIN_TIMEOUT);
    None
}

fn extract_token(raw: &str, now_ms: u64) -> Option<String> {
    let parsed: CredentialsFile = serde_json::from_str(raw).ok()?;
    if let Some(oauth) = parsed.claude_ai_oauth {
        if let Some(expires_at) = oauth.expires_at
            && expires_at <= now_ms
        {
            return None;
        }
        if let Some(token) = oauth.access_token.filter(|t| !t.is_empty()) {
            return Some(token);
        }
    }
    parsed
        .oauth_access_token
        .or(parsed.access_token)
        .filter(|t| !t.is_empty())
}

/// Ensures the token cannot break out of a double-quoted curl `-K` config line.
fn is_safe_header_token(token: &str) -> bool {
    !token.is_empty()
        && !token
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\'))
}

/// Parses Anthropic's `/api/oauth/usage` JSON into a [`ProviderQuota`] entry.
pub(super) fn parse_usage_json(raw: &str) -> Vec<ProviderQuota> {
    let parsed: UsageResponse = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            tracing::debug!(error = %err, "failed to parse claude usage JSON");
            return Vec::new();
        }
    };
    let session = parsed.five_hour.and_then(to_quota_window);
    let weekly = parsed.seven_day.and_then(to_quota_window);
    if session.is_none() && weekly.is_none() {
        return Vec::new();
    }
    vec![ProviderQuota {
        agent_id: AGENT_ID.to_string(),
        label: "Claude".to_string(),
        session,
        weekly,
    }]
}

fn to_quota_window(window: UsageWindow) -> Option<QuotaWindow> {
    let used = window.utilization?;
    if !used.is_finite() {
        return None;
    }
    Some(QuotaWindow {
        remaining_percent: (100.0 - used).clamp(0.0, 100.0),
        resets_at_ms: window.resets_at.as_deref().and_then(parse_rfc3339_ms),
    })
}

fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let dt = chrono::DateTime::parse_from_rfc3339(raw).ok()?;
    u64::try_from(dt.timestamp_millis()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_core::terminal::{CommandOutput, testing::FakeRunner};
    use tempfile::TempDir;

    const SAMPLE_USAGE_JSON: &str = r#"{
        "five_hour": {
            "utilization": 14.5,
            "resets_at": "2026-12-30T18:00:00+00:00"
        },
        "seven_day": {
            "utilization": 32.0,
            "resets_at": "2027-01-01T14:00:00+00:00"
        }
    }"#;

    #[test]
    fn skips_all_commands_when_claude_tool_is_missing() {
        let dir = TempDir::new().unwrap();
        let runner = FakeRunner::new();
        assert!(poll_quota(dir.path(), &runner, 1_000, false).is_empty());
        assert!(runner.calls().is_empty());
    }

    #[test]
    fn reads_credentials_file_and_passes_token_via_stdin_not_argv() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"sk-test-token","expiresAt":9999999999999}}"#,
        )
        .unwrap();
        let runner = FakeRunner::new().on_program("curl", CommandOutput::ok(SAMPLE_USAGE_JSON));

        let quotas = poll_quota(dir.path(), &runner, 1_000, true);
        assert_eq!(quotas.len(), 1);
        assert_eq!(quotas[0].agent_id, "claude-code");
        assert_eq!(quotas[0].label, "Claude");
        assert_eq!(quotas[0].session.as_ref().unwrap().remaining_percent, 85.5);
        assert_eq!(quotas[0].weekly.as_ref().unwrap().remaining_percent, 68.0);

        let runs = runner.runs();
        assert_eq!(runs.len(), 1);
        // `-q` only disables the user's `~/.curlrc` as the very first argument.
        assert_eq!(
            runs[0].argv(),
            [
                "curl",
                "-q",
                "-sS",
                "--fail",
                "--max-time",
                "8",
                "-K",
                "-",
                USAGE_URL
            ]
        );
        // Token must never appear in argv.
        assert!(!runs[0].args.iter().any(|a| a.contains("sk-test-token")));
        let stdin = String::from_utf8(runs[0].stdin.clone().unwrap()).unwrap();
        assert!(stdin.contains("Authorization: Bearer sk-test-token"));
    }

    #[test]
    fn ignores_expired_oauth_token() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"sk-expired","expiresAt":500}}"#,
        )
        .unwrap();
        let runner = FakeRunner::new();
        assert!(poll_quota(dir.path(), &runner, 1_000, true).is_empty());
        assert!(runner.runs().is_empty());
    }

    #[test]
    fn rejects_unsafe_token_characters() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"bad\"token\nurl = evil"}}"#,
        )
        .unwrap();
        let runner = FakeRunner::new();
        assert!(poll_quota(dir.path(), &runner, 1_000, true).is_empty());
        assert!(runner.runs().is_empty());
    }

    #[test]
    fn clamps_utilization_bounds_and_handles_missing_windows() {
        let raw = r#"{"five_hour":{"utilization":120.0,"resets_at":null},"seven_day":null}"#;
        let quotas = parse_usage_json(raw);
        assert_eq!(quotas.len(), 1);
        assert_eq!(quotas[0].session.as_ref().unwrap().remaining_percent, 0.0);
        assert_eq!(quotas[0].weekly, None);

        assert!(parse_usage_json(r#"{"five_hour":null,"seven_day":null}"#).is_empty());
        assert!(parse_usage_json("not json").is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn falls_back_to_macos_keychain_when_credentials_file_is_absent() {
        let dir = TempDir::new().unwrap();
        let runner = FakeRunner::new()
            .on_program(
                "security",
                CommandOutput::ok(
                    r#"{"claudeAiOauth":{"accessToken":"sk-kc-token","expiresAt":9999999999999}}"#,
                ),
            )
            .on_program("curl", CommandOutput::ok(SAMPLE_USAGE_JSON));

        let quotas = poll_quota(dir.path(), &runner, 1_000, true);
        assert_eq!(quotas.len(), 1);
        assert_eq!(quotas[0].session.as_ref().unwrap().remaining_percent, 85.5);
        let runs = runner.runs();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].program, "security");
        assert_eq!(runs[1].program, "curl");
    }
}
