//! Interactive fake terminal host (`ps` + `tmux`) for end-to-end simulation tests.
//!
//! Unlike [`super::terminal::FakeTerminal`] (which only records `tmux` calls), [`SimTerminal`]
//! builds an isolated `PATH` containing:
//! - a fake `ps` that reports processes as running behind `tmux` on `/dev/ttys<pid>`;
//! - a fake `tmux` with one session (id `$0`, called `0` as tmux names its first one) that lists
//!   panes for running simulated agents, routes `send-keys` into the target agent's inbox
//!   directory, and actually spawns launched commands on `new-window`, whose target it reads as
//!   strictly as tmux does;
//! - a minimal directory of symlinks to basic POSIX utilities (`sh`, `awk`, `sed`, `sleep`, ...)
//!   so scripts work without exposing real `tmux`, `osascript`, `wezterm`, `kitty`, `claude`, or
//!   `agy` on `PATH`.

#![cfg(unix)]

use super::{sh_quote, write_executable};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// Minimal POSIX utilities symlinked into the isolated `PATH` for the simulated agent scripts.
const POSIX_UTILS: &[&str] = &[
    "awk", "basename", "cat", "date", "dirname", "head", "kill", "ls", "mkdir", "mv", "printf",
    "rm", "sed", "sh", "sleep", "tail", "touch", "tr", "wc",
];

/// Interactive fake terminal environment backed by a temporary state directory.
pub struct SimTerminal {
    bin_dir: PathBuf,
    posix_dir: PathBuf,
    state_dir: PathBuf,
    tmux_log: PathBuf,
}

impl SimTerminal {
    /// Installs fake `ps`, `tmux`, and minimal POSIX utility symlinks under `root`.
    pub fn install(root: &Path) -> Self {
        let bin_dir = root.join("sim-bin");
        let posix_dir = root.join("sim-posix");
        let state_dir = root.join("sim-state");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&posix_dir).unwrap();
        fs::create_dir_all(state_dir.join("panes")).unwrap();

        link_posix_utils(&posix_dir);

        let tmux_log = state_dir.join("tmux.calls");
        let state_q = sh_quote(state_dir.to_str().expect("fixture paths are UTF-8"));
        let log_q = sh_quote(tmux_log.to_str().expect("fixture paths are UTF-8"));

        // Fake `ps`: puts every process in a tmux pane of its own (`-o pid=,ppid=,tty=,comm=`), and
        // tells how long it has really been running (`-o etime=`).
        write_executable(
            &bin_dir.join("ps"),
            "#!/bin/sh\n\
             mode=\"\"\n\
             pid=\"\"\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 -o) mode=\"$2\"; shift 2 ;;\n\
                 -p) pid=\"$2\"; shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             case \"$mode\" in\n\
               etime*)\n\
                 exec /bin/ps -o etime= -p \"$pid\"\n\
                 ;;\n\
               *)\n\
                 printf '%s 1 /dev/ttys%s /usr/bin/tmux\\n' \"$pid\" \"$pid\"\n\
                 ;;\n\
             esac\n",
        );

        // Fake `tmux`: logs every call, serves `list-panes`, delivers `send-keys` to the target
        // simulated agent's inbox, and spawns commands for `new-window`.
        let tmux_script = format!(
            "#!/bin/sh\n\
             SIM_STATE={state_q}\n\
             TMUX_LOG={log_q}\n\
             {{ for arg in \"$@\"; do printf '%s\\n' \"$arg\"; done; printf '\\n'; }} >> \"$TMUX_LOG\"\n\
             case \"$1\" in\n\
               list-panes)\n\
                 idx=0\n\
                 for f in \"$SIM_STATE/panes/\"*; do\n\
                   [ -e \"$f\" ] || continue\n\
                   p=$(basename \"$f\")\n\
                   printf '/dev/ttys%s\\t0\\t%s\\t%%%s\\t$0\\t@%s\\n' \"$p\" \"$idx\" \"$p\" \"$idx\"\n\
                   idx=$((idx + 1))\n\
                 done\n\
                 ;;\n\
               send-keys)\n\
                 shift\n\
                 pane=\"\"\n\
                 literal=0\n\
                 while [ \"$#\" -gt 0 ]; do\n\
                   case \"$1\" in\n\
                     -t) pane=\"$2\"; shift 2 ;;\n\
                     -l) literal=1; shift ;;\n\
                     --) shift; break ;;\n\
                     *) break ;;\n\
                   esac\n\
                 done\n\
                 pid=${{pane#%}}\n\
                 buf=\"$SIM_STATE/buf_$pid\"\n\
                 if [ \"$literal\" -eq 1 ]; then\n\
                   text=\"$1\"\n\
                   case \"$text\" in\n\
                     *'\\;') text=\"${{text%\\;}};\" ;;\n\
                   esac\n\
                   printf '%s' \"$text\" >> \"$buf\"\n\
                 elif [ \"$1\" = \"C-j\" ]; then\n\
                   printf '\\n' >> \"$buf\"\n\
                 elif [ \"$1\" = \"Enter\" ]; then\n\
                   inbox=\"$SIM_STATE/inbox_$pid\"\n\
                   mkdir -p \"$inbox\"\n\
                   seq=$(date +%s)_$$_$(wc -l < \"$TMUX_LOG\" | tr -d ' ')\n\
                   if [ -f \"$buf\" ]; then\n\
                     mv \"$buf\" \"$inbox/msg_${{seq}}.txt\"\n\
                   else\n\
                     printf '' > \"$inbox/msg_${{seq}}.txt\"\n\
                   fi\n\
                 fi\n\
                 ;;\n\
               new-window)\n\
                 shift\n\
                 cwd=\"\"\n\
                 while [ \"$#\" -gt 0 ]; do\n\
                   case \"$1\" in\n\
                     -c) cwd=\"$2\"; shift 2 ;;\n\
                     -P) shift ;;\n\
                     -F) shift 2 ;;\n\
                     -t)\n\
                       case \"$2\" in\n\
                         '$0:'|0:|=0:) ;;\n\
                         0|:0) echo 'create window failed: index 0 in use' >&2; exit 1 ;;\n\
                         *) echo \"can't find window: $2\" >&2; exit 1 ;;\n\
                       esac\n\
                       shift 2 ;;\n\
                     --) shift; break ;;\n\
                     -*) echo \"command new-window: unknown flag $1\" >&2; exit 1 ;;\n\
                     *) break ;;\n\
                   esac\n\
                 done\n\
                 if [ \"$#\" -gt 0 ]; then\n\
                   (\n\
                     if [ -n \"$cwd\" ]; then cd \"$cwd\" || exit 1; fi\n\
                     \"$@\" </dev/null >/dev/null 2>&1 &\n\
                     printf '%s\\n' \"$!\" >> \"$SIM_STATE/spawned.pids\"\n\
                   )\n\
                 fi\n\
                 printf '0:1\\n'\n\
                 ;;\n\
               select-window|select-pane|switch-client|list-clients)\n\
                 ;;\n\
             esac\n"
        );
        write_executable(&bin_dir.join("tmux"), &tmux_script);

        Self {
            bin_dir,
            posix_dir,
            state_dir,
            tmux_log,
        }
    }

    /// Directory holding the fake `ps`, `tmux`, and any simulated agent binaries (e.g. `claude`).
    pub fn bin_dir(&self) -> &Path {
        &self.bin_dir
    }

    /// Shared state directory used by fake `tmux` and simulated agents.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Isolated `PATH` containing only `sim-bin` and minimal POSIX utilities.
    pub fn path_env(&self) -> OsString {
        std::env::join_paths([&self.bin_dir, &self.posix_dir]).expect("join PATH")
    }

    /// Recorded arguments of every `tmux` invocation, oldest first.
    pub fn tmux_calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(&self.tmux_log)
            .unwrap_or_default()
            .split_terminator("\n\n")
            .map(|call| call.lines().map(str::to_string).collect())
            .collect()
    }
}

fn link_posix_utils(posix_dir: &Path) {
    for util in POSIX_UTILS {
        let target = ["/bin", "/usr/bin"]
            .iter()
            .map(|dir| Path::new(dir).join(util))
            .find(|p| p.exists());
        if let Some(src) = target {
            let dst = posix_dir.join(util);
            if !dst.exists() {
                symlink(&src, &dst).unwrap_or_else(|err| {
                    panic!(
                        "symlink {} -> {} failed: {err}",
                        dst.display(),
                        src.display()
                    )
                });
            }
        }
    }
}
