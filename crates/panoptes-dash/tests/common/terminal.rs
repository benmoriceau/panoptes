//! A fake terminal host, so built-in providers can launch agent CLIs in end-to-end tests
//! without opening a real terminal.
//!
//! [`FakeTerminal`] is a directory meant to be the whole `PATH` of `panoptes`. Its `ps` reports
//! every process as a `tmux` client, so the launcher picks its tmux backend, and its `tmux`
//! records its arguments and prints a window name instead of opening anything. With nothing
//! else on `PATH`, no real terminal, `osascript` or agent CLI can be reached even if the
//! launcher chose another backend.

use super::{make_executable, sh_quote};
use std::fs;
use std::path::{Path, PathBuf};

/// The window the fake `tmux` reports opening.
pub const TMUX_WINDOW: &str = "dev:3";

/// A `PATH` directory holding a fake `ps` and a recording `tmux`.
pub struct FakeTerminal {
    bin: PathBuf,
    log: PathBuf,
}

impl FakeTerminal {
    /// Installs the fake commands in `bin` (created if needed).
    pub fn install(bin: &Path) -> Self {
        fs::create_dir_all(bin).unwrap();
        let log = bin.join("tmux.calls");
        // `ps -o pid=,ppid=,tty=,comm= -p <pid>`: the pid is the last argument.
        write_script(
            &bin.join("ps"),
            "for arg in \"$@\"; do pid=$arg; done\nprintf '%s 1 ?? /usr/bin/tmux\\n' \"$pid\"\n",
        );
        // One argument per line, each call ended by an empty line.
        write_script(
            &bin.join("tmux"),
            &format!(
                "{{ for arg in \"$@\"; do printf '%s\\n' \"$arg\"; done; printf '\\n'; }} >> {}\n\
                 printf '%s\\n' {}\n",
                sh_quote(log.to_str().expect("fixture paths are UTF-8")),
                sh_quote(TMUX_WINDOW),
            ),
        );
        Self {
            bin: bin.to_path_buf(),
            log,
        }
    }

    /// The value to give `PATH`.
    pub fn path_env(&self) -> &Path {
        &self.bin
    }

    /// The arguments of every `tmux` call, oldest first.
    pub fn tmux_calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .split_terminator("\n\n")
            .map(|call| call.lines().map(str::to_string).collect())
            .collect()
    }
}

fn write_script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    make_executable(path);
}
