//! Account quota discovery for Antigravity via `agy usage --json`.
//!
//! Runs `agy usage --json` through [`CommandRunner`]. If the `agy` binary is not installed,
//! exits non-zero, times out, or returns unparseable output, this module logs at debug level
//! and returns an empty list so missing tools never surface as dashboard errors.

use super::AGENT_ID;
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec};
use panoptes_dash_protocol::{ProviderQuota, QuotaWindow};
use serde::Deserialize;
use std::time::Duration;

const QUOTA_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize)]
struct UsageOutput {
    command: Option<UsageCommand>,
}

#[derive(Debug, Deserialize)]
struct UsageCommand {
    data: Option<UsageData>,
}

#[derive(Debug, Deserialize)]
struct UsageData {
    #[serde(default)]
    groups: Vec<UsageGroup>,
}

#[derive(Debug, Deserialize)]
struct UsageGroup {
    name: String,
    #[serde(default)]
    buckets: Vec<UsageBucket>,
}

#[derive(Debug, Deserialize)]
struct UsageBucket {
    window: Option<String>,
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
}

/// Fetches remaining session (5h) and weekly quotas from `agy usage --json`.
pub(super) fn poll_quota(runner: &dyn CommandRunner) -> Vec<ProviderQuota> {
    let spec = CommandSpec::new("agy")
        .args(["usage", "--json"])
        .timeout(QUOTA_COMMAND_TIMEOUT);
    let output = match runner.run(&spec) {
        Ok(out) => out,
        Err(err) => {
            tracing::debug!(error = %err, "agy usage unavailable");
            return Vec::new();
        }
    };
    if !output.success {
        tracing::debug!(stderr = %output.stderr_text(), "agy usage exited non-zero");
        return Vec::new();
    }
    parse_usage_json(&output.stdout_text())
}

/// Parses the JSON emitted by `agy usage --json` into normalized [`ProviderQuota`] entries.
pub(super) fn parse_usage_json(raw: &str) -> Vec<ProviderQuota> {
    let parsed: UsageOutput = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            tracing::debug!(error = %err, "failed to parse agy usage JSON");
            return Vec::new();
        }
    };
    let groups = parsed
        .command
        .and_then(|c| c.data)
        .map(|d| d.groups)
        .unwrap_or_default();

    let mut entries: Vec<(String, Option<QuotaWindow>, Option<QuotaWindow>)> = Vec::new();
    for group in groups {
        let mut session = None;
        let mut weekly = None;
        for bucket in group.buckets {
            let Some(fraction) = bucket.remaining_fraction else {
                continue;
            };
            if !fraction.is_finite() {
                continue;
            }
            let window = QuotaWindow {
                remaining_percent: (fraction * 100.0).clamp(0.0, 100.0),
                resets_at_ms: bucket.reset_time.as_deref().and_then(parse_rfc3339_ms),
            };
            match bucket.window.as_deref() {
                Some("5h") => session = Some(window),
                Some("weekly") => weekly = Some(window),
                _ => {}
            }
        }
        if session.is_some() || weekly.is_some() {
            entries.push((group.name, session, weekly));
        }
    }

    let multiple = entries.len() > 1;
    entries
        .into_iter()
        .map(|(name, session, weekly)| ProviderQuota {
            agent_id: AGENT_ID.to_string(),
            label: format_group_label(&name, multiple),
            session,
            weekly,
        })
        .collect()
}

fn format_group_label(name: &str, multiple: bool) -> String {
    if !multiple {
        return "Antigravity".to_string();
    }
    let lower = name.to_ascii_lowercase();
    if lower.contains("gemini") {
        "Antigravity (Gemini)".to_string()
    } else if lower.contains("claude") && lower.contains("gpt") {
        "Antigravity (Claude/GPT)".to_string()
    } else {
        format!("Antigravity ({name})")
    }
}

fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let dt = chrono::DateTime::parse_from_rfc3339(raw).ok()?;
    u64::try_from(dt.timestamp_millis()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_core::terminal::{CommandOutput, testing::FakeRunner};

    const SAMPLE_AGY_JSON: &str = r#"{
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {
                        "name": "Gemini Models",
                        "buckets": [
                            {
                                "id": "gemini-weekly",
                                "window": "weekly",
                                "remaining_fraction": 0.9505209,
                                "reset_time": "2027-01-02T07:45:44Z"
                            },
                            {
                                "id": "gemini-5h",
                                "window": "5h",
                                "remaining_fraction": 0.98927635,
                                "reset_time": "2026-12-30T10:34:42Z"
                            }
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {
                                "id": "3p-weekly",
                                "window": "weekly",
                                "remaining_fraction": 1
                            },
                            {
                                "id": "3p-5h",
                                "window": "5h",
                                "remaining_fraction": 1
                            }
                        ]
                    }
                ]
            }
        }
    }"#;

    #[test]
    fn parses_multiple_groups_with_session_and_weekly_windows() {
        let runner = FakeRunner::new().on_program("agy", CommandOutput::ok(SAMPLE_AGY_JSON));
        let quotas = poll_quota(&runner);

        let runs = runner.runs();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].argv(), ["agy", "usage", "--json"]);
        assert_eq!(quotas.len(), 2);

        assert_eq!(quotas[0].agent_id, "antigravity");
        assert_eq!(quotas[0].label, "Antigravity (Gemini)");
        let s0 = quotas[0].session.as_ref().unwrap();
        assert!((s0.remaining_percent - 98.927635).abs() < 1e-4);
        assert!(s0.resets_at_ms.is_some());
        let w0 = quotas[0].weekly.as_ref().unwrap();
        assert!((w0.remaining_percent - 95.05209).abs() < 1e-4);
        assert!(w0.resets_at_ms.is_some());

        assert_eq!(quotas[1].label, "Antigravity (Claude/GPT)");
        assert_eq!(quotas[1].session.as_ref().unwrap().remaining_percent, 100.0);
        assert_eq!(quotas[1].weekly.as_ref().unwrap().remaining_percent, 100.0);
        assert_eq!(quotas[1].session.as_ref().unwrap().resets_at_ms, None);
    }

    #[test]
    fn single_group_uses_plain_antigravity_label() {
        let raw = r#"{
            "command": {
                "data": {
                    "groups": [{
                        "name": "Gemini Models",
                        "buckets": [
                            {"window": "5h", "remaining_fraction": 0.5},
                            {"window": "weekly", "remaining_fraction": 0.25}
                        ]
                    }]
                }
            }
        }"#;
        let quotas = parse_usage_json(raw);
        assert_eq!(quotas.len(), 1);
        assert_eq!(quotas[0].label, "Antigravity");
        assert_eq!(quotas[0].session.as_ref().unwrap().remaining_percent, 50.0);
        assert_eq!(quotas[0].weekly.as_ref().unwrap().remaining_percent, 25.0);
    }

    #[test]
    fn missing_binary_returns_empty() {
        let runner = FakeRunner::new().on_program_err("agy", FakeRunner::not_installed);
        assert!(poll_quota(&runner).is_empty());
    }

    #[test]
    fn nonzero_exit_and_invalid_json_return_empty() {
        let failed = FakeRunner::new().on_program("agy", CommandOutput::failed("not logged in"));
        assert!(poll_quota(&failed).is_empty());

        let bad_json = FakeRunner::new().on_program("agy", CommandOutput::ok("not json"));
        assert!(poll_quota(&bad_json).is_empty());
    }
}
