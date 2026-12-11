//! When a process started, to tell a live session from a reused PID.
//!
//! A pid file outlives its process when Claude Code exits without cleaning up. Once the OS
//! hands that PID to an unrelated process, `kill(pid, 0)` says "alive" again. The pid file's
//! `startedAt` (written by the session's own process, so never earlier than that process's
//! start) gives it away: if the process now running under the PID started after the pid file
//! was written, it is not the session's process.

use panoptes_dash_core::terminal::{CommandRunner, CommandSpec};
use std::time::Duration;

/// How much earlier than the process start a pid file's `startedAt` may be and still be
/// trusted. `ps` reports elapsed time in whole seconds, and the wall clock may have been
/// adjusted since the process started; a PID is practically never reused this quickly.
pub(super) const START_TOLERANCE_MS: u64 = 30_000;

/// How long `ps` may take.
const PS_TIMEOUT: Duration = Duration::from_secs(2);

/// When process `pid` started, in ms since the Unix epoch, computed from its elapsed running
/// time (`ps -o etime=`) and `now_ms`. `None` when `ps` cannot tell (no such process, `ps`
/// missing, unexpected output).
pub(super) fn process_start_ms(runner: &dyn CommandRunner, pid: u32, now_ms: u64) -> Option<u64> {
    let spec = CommandSpec::new("ps")
        .args(["-o", "etime=", "-p", &pid.to_string()])
        .timeout(PS_TIMEOUT);
    let output = match runner.run(&spec) {
        Ok(output) if output.success => output,
        Ok(output) => {
            tracing::debug!(pid, stderr = %output.stderr_text(), "ps found no start time");
            return None;
        }
        Err(err) => {
            tracing::debug!(pid, %err, "cannot run ps for the process start time");
            return None;
        }
    };
    let elapsed_secs = parse_elapsed(output.stdout_text().trim())?;
    Some(now_ms.saturating_sub(elapsed_secs.saturating_mul(1_000)))
}

/// Whether a pid file whose process wrote `started_at_ms` can belong to a process that
/// started at `process_start_ms`.
pub(super) fn pid_file_predates_process(started_at_ms: u64, process_start_ms: u64) -> bool {
    started_at_ms.saturating_add(START_TOLERANCE_MS) < process_start_ms
}

/// Parses `ps`'s `etime` column, `[[dd-]hh:]mm:ss`, into seconds.
pub(super) fn parse_elapsed(etime: &str) -> Option<u64> {
    let (days, clock) = match etime.split_once('-') {
        Some((days, clock)) => (digits(days)?, clock),
        None => (0, etime),
    };
    let fields = clock.split(':').map(digits).collect::<Option<Vec<_>>>()?;
    let (hours, minutes, seconds) = match fields.as_slice() {
        [minutes, seconds] => (0, *minutes, *seconds),
        [hours, minutes, seconds] => (*hours, *minutes, *seconds),
        _ => return None,
    };
    days.checked_mul(24)?
        .checked_add(hours)?
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)
}

/// A non-empty run of ASCII digits as a number (no sign, no spaces).
fn digits(field: &str) -> Option<u64> {
    if field.is_empty() || !field.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    field.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_core::terminal::CommandOutput;
    use panoptes_dash_core::terminal::testing::FakeRunner;
    use proptest::prelude::*;
    use rstest::rstest;

    #[rstest]
    #[case::minutes_and_seconds("05:09", 309)]
    #[case::hours("01:02:03", 3_723)]
    #[case::days("2-00:00:01", 172_801)]
    #[case::zero("00:00", 0)]
    fn parses_elapsed_times(#[case] raw: &str, #[case] seconds: u64) {
        assert_eq!(parse_elapsed(raw), Some(seconds));
    }

    #[rstest]
    #[case::empty("")]
    #[case::seconds_only("42")]
    #[case::too_many_fields("1:2:3:4")]
    #[case::not_digits("ab:cd")]
    #[case::signed("-1:00")]
    #[case::empty_field("01::02")]
    fn rejects_malformed_elapsed_times(#[case] raw: &str) {
        assert_eq!(parse_elapsed(raw), None);
    }

    proptest! {
        #[test]
        fn formatted_elapsed_times_round_trip(secs in 0u64..10_000_000) {
            let (days, rest) = (secs / 86_400, secs % 86_400);
            let raw = format!(
                "{days}-{:02}:{:02}:{:02}",
                rest / 3_600,
                rest % 3_600 / 60,
                rest % 60
            );
            prop_assert_eq!(parse_elapsed(&raw), Some(secs));
        }
    }

    #[test]
    fn start_time_is_now_minus_the_elapsed_time() {
        let fake = FakeRunner::new().on_prefix(
            &["ps", "-o", "etime=", "-p", "42"],
            CommandOutput::ok("   01:40\n"),
        );
        assert_eq!(process_start_ms(&fake, 42, 1_000_000), Some(900_000));
    }

    #[test]
    fn unknown_process_has_no_start_time() {
        let fake = FakeRunner::new().on_program("ps", CommandOutput::failed(""));
        assert_eq!(process_start_ms(&fake, 42, 1_000_000), None);
    }

    #[test]
    fn missing_ps_gives_no_start_time() {
        let fake = FakeRunner::new().on_program_err("ps", FakeRunner::not_installed);
        assert_eq!(process_start_ms(&fake, 42, 1_000_000), None);
    }

    #[rstest]
    #[case::written_after_the_start(10_000, 9_000, false)]
    #[case::within_the_tolerance(10_000, 10_000 + START_TOLERANCE_MS, false)]
    #[case::older_than_the_process(10_000, 10_001 + START_TOLERANCE_MS, true)]
    fn detects_pid_files_older_than_their_process(
        #[case] started_at: u64,
        #[case] process_start: u64,
        #[case] predates: bool,
    ) {
        assert_eq!(
            pid_file_predates_process(started_at, process_start),
            predates
        );
    }
}
