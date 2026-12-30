//! Account quota discovery for Antigravity via `agy usage --json`.
//!
//! Runs `agy usage --json` through [`CommandRunner`]. Without the `agy` binary there are no
//! quotas (an empty list). When it exits non-zero, times out, or prints something unexpected,
//! the check failed, which is a [`QuotaError`].

use super::AGENT_ID;
use panoptes_dash_core::error::QuotaError;
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec, RunError};
use panoptes_dash_protocol::{ProviderQuota, QuotaWindow};
use serde::Deserialize;
use std::io;
use std::time::Duration;

/// Names the command in errors.
const USAGE_COMMAND: &str = "agy usage";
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
pub(super) fn poll_quota(runner: &dyn CommandRunner) -> Result<Vec<ProviderQuota>, QuotaError> {
    let spec = CommandSpec::new("agy")
        .args(["usage", "--json"])
        .timeout(QUOTA_COMMAND_TIMEOUT);
    let output = match runner.run(&spec) {
        Ok(output) => output,
        Err(RunError::Spawn { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(err) => return Err(err.into()),
    };
    if !output.success {
        return Err(QuotaError::CommandFailed {
            command: USAGE_COMMAND,
            reason: output.stderr_text(),
        });
    }
    parse_usage_json(&output.stdout_text())
}

/// Parses the JSON emitted by `agy usage --json` into normalized [`ProviderQuota`] entries.
fn parse_usage_json(raw: &str) -> Result<Vec<ProviderQuota>, QuotaError> {
    let parsed: UsageOutput =
        serde_json::from_str(raw).map_err(|source| QuotaError::InvalidAnswer {
            command: USAGE_COMMAND,
            source,
        })?;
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
    Ok(entries
        .into_iter()
        .map(|(name, session, weekly)| ProviderQuota {
            agent_id: AGENT_ID.to_string(),
            label: format_group_label(&name, multiple),
            session,
            weekly,
            updated_at_ms: None,
        })
        .collect())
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
        let quotas = poll_quota(&runner).unwrap();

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
        let quotas = parse_usage_json(raw).unwrap();
        assert_eq!(quotas.len(), 1);
        assert_eq!(quotas[0].label, "Antigravity");
        assert_eq!(quotas[0].session.as_ref().unwrap().remaining_percent, 50.0);
        assert_eq!(quotas[0].weekly.as_ref().unwrap().remaining_percent, 25.0);
    }

    #[test]
    fn missing_binary_leaves_no_quotas_and_is_not_an_error() {
        let runner = FakeRunner::new().on_program_err("agy", FakeRunner::not_installed);
        assert_eq!(poll_quota(&runner).unwrap(), []);
    }

    #[test]
    fn nonzero_exit_timeout_and_invalid_json_are_errors() {
        let failed = FakeRunner::new().on_program("agy", CommandOutput::failed("no network"));
        let err = poll_quota(&failed).unwrap_err();
        assert_eq!(err.to_string(), "agy usage failed: no network");

        let stuck = FakeRunner::new().on_program_err("agy", FakeRunner::timeout);
        let err = poll_quota(&stuck).unwrap_err();
        assert!(matches!(err, QuotaError::Command(_)), "{err:?}");

        let bad_json = FakeRunner::new().on_program("agy", CommandOutput::ok("not json"));
        let err = poll_quota(&bad_json).unwrap_err();
        assert!(matches!(err, QuotaError::InvalidAnswer { .. }), "{err:?}");
    }
}
