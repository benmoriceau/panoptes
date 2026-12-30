//! Shared setup for the end-to-end tests: the real `panoptes` binary run in an isolated
//! environment.
//!
//! `HOME` and the XDG base directories point into a temporary directory, so no real provider
//! state or plugin is discovered, no real config is read or written, and log files stay inside
//! it (on macOS the config dir is `$HOME/Library/Application Support`).

// Each test crate uses a different subset of these helpers.
#![allow(dead_code)]

pub mod claude;
#[cfg(unix)]
pub mod control;
pub mod plugin;
#[cfg(unix)]
pub mod pty;
pub mod screen;
#[cfg(unix)]
pub mod sim_claude;
#[cfg(unix)]
pub mod sim_plugin;
#[cfg(unix)]
pub mod sim_terminal;
pub mod terminal;

use assert_cmd::Command;
use panoptes_dash_core::display_text::is_unsafe_char;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

/// Checks that `output` holds no control character other than newlines, and no invisible one that
/// reorders or disguises text.
pub fn assert_no_unsafe_chars(output: &str) {
    let found: Vec<char> = output
        .chars()
        .filter(|&c| is_unsafe_char(c) && c != '\n')
        .collect();
    assert!(
        found.is_empty(),
        "unsafe characters {found:?} in {output:?}"
    );
}

/// Closed session with tool calls and usage.
pub const ALPHA: &str = "aaaa1111-0000-4000-8000-000000000001";
/// Second closed session sharing the `aaaa` prefix with [`ALPHA`].
pub const BETA: &str = "aaaa2222-0000-4000-8000-000000000002";
/// Closed session with `"process exited"` status detail.
pub const DEAD: &str = "bbbb3333-0000-4000-8000-000000000003";
/// Open (idle) when installed with [`Fixture::with_live_session`], otherwise closed.
pub const LIVE: &str = "cccc4444-0000-4000-8000-000000000004";

/// The variables of this process that `panoptes` gets too:
/// - `PATH`;
/// - `LLVM_PROFILE_FILE`, set by `make coverage`: where an instrumented binary writes what it ran
///   when it exits. Without it, the end-to-end runs would not be counted, and each would leave a
///   `default_*.profraw` file in the crate directory.
const PASSED_THROUGH: [&str; 2] = ["PATH", "LLVM_PROFILE_FILE"];

/// Isolated home directory for running the `panoptes` binary.
pub struct Fixture {
    dir: TempDir,
}

impl Fixture {
    /// Four synthetic closed sessions provided by a scripted stdio plugin.
    #[cfg(unix)]
    pub fn closed_sessions() -> Self {
        let fixture = Self::empty();
        plugin::install_fixture(&fixture.plugin_dir().join("00-fixture-agent"), false);
        fixture
    }

    /// Four synthetic sessions with [`LIVE`] open (idle) under this test process's PID.
    #[cfg(unix)]
    pub fn with_live_session() -> Self {
        let fixture = Self::empty();
        plugin::install_fixture(&fixture.plugin_dir().join("00-fixture-agent"), true);
        fixture
    }

    /// An isolated environment with no sessions.
    pub fn empty() -> Self {
        let fixture = Self {
            dir: TempDir::new().unwrap(),
        };
        fs::create_dir_all(fixture.home()).unwrap();
        fixture
    }

    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// `$XDG_CONFIG_HOME`; it contains a space so Linux runs exercise spaced paths as macOS
    /// does with `Application Support`.
    pub fn config_home(&self) -> PathBuf {
        self.home().join("xdg config")
    }

    /// `$XDG_RUNTIME_DIR`, kept inside the fixture so nothing reaches the real one.
    pub fn runtime_dir(&self) -> PathBuf {
        self.dir.path().join("run")
    }

    /// The directory panoptes scans for plugins under this fixture's environment.
    pub fn plugin_dir(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home()
                .join("Library/Application Support/panoptes/plugins")
        } else {
            self.config_home().join("panoptes/plugins")
        }
    }

    /// `panoptes` with a cleared environment, except for [`PASSED_THROUGH`].
    pub fn cmd(&self) -> Command {
        Command::from_std(self.std_cmd())
    }

    /// [`Fixture::cmd`] as a plain [`std::process::Command`], for long-running children.
    pub fn std_cmd(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_panoptes"));
        cmd.env_clear()
            .env("HOME", self.home())
            .env("XDG_CONFIG_HOME", self.config_home())
            .env("XDG_STATE_HOME", self.home().join(".local/state"))
            .env("XDG_CACHE_HOME", self.home().join(".cache"))
            .env("XDG_RUNTIME_DIR", self.runtime_dir());
        for name in PASSED_THROUGH {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd
    }
}

/// PID used for the live session: this test process.
pub fn live_pid() -> u32 {
    std::process::id()
}

/// Runs `cmd`, asserts it succeeded, and parses its stdout as JSON.
pub fn json_stdout(cmd: &mut Command) -> serde_json::Value {
    let output = cmd.assert().success().get_output().stdout.clone();
    serde_json::from_slice(&output).expect("stdout is JSON")
}

/// `text` as a single-quoted POSIX `sh` word.
pub fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Writes `contents` to `path` as an executable (mode 755) script. A `sh` child does the
/// writing, so this process never holds the file open for writing.
///
/// Tests run in parallel threads. On Linux, a child that another test spawns keeps a copy of
/// every descriptor open at that moment until it execs. If one is this script, still open for
/// writing, running it fails with `ETXTBSY` ("Text file busy").
#[cfg(unix)]
pub fn write_executable(path: &std::path::Path, contents: &str) {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(contents.as_bytes())
        .unwrap();
    let status = writer.wait().unwrap();
    assert!(
        status.success(),
        "writing {} failed: {status}",
        path.display()
    );
}

/// Writes a stdio plugin with [`write_executable`] and runs it once without input, which ends it.
///
/// macOS checks a new executable on its first launch. With many tests writing scripts at once,
/// that can take longer than the few seconds a plugin has to answer the handshake.
#[allow(dead_code)]
pub fn write_plugin(path: &std::path::Path, contents: &str) {
    write_executable(path, contents);
    #[cfg(unix)]
    std::process::Command::new(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
}

/// Scripts are only run on Unix.
#[cfg(not(unix))]
pub fn write_executable(path: &std::path::Path, contents: &str) {
    fs::write(path, contents).unwrap();
}
