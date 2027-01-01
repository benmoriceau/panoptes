//! Zero-token simulated `claude` agent for end-to-end tests.
//!
//! Installs a POSIX `sh` executable named `claude` into [`SimTerminal::bin_dir`] that behaves
//! like a live Claude Code process:
//! - writes `~/.claude/sessions/<pid>.json` with its own live PID;
//! - writes realistic user + assistant turns (with token usage for `claude-sonnet-4-5`) to
//!   `~/.claude/projects/<encoded-cwd>/<session_id>.jsonl`;
//! - handles `claude [prompt]` and `claude --resume=<id>`;
//! - watches its inbox directory for messages delivered via fake `tmux send-keys` and replies
//!   with `"echo: <message>"` (or enters `waiting` status on `"WAIT_CONFIRM"`);
//! - cleans up its pid and pane files on SIGTERM or stop file.
//!
//! [`SimRig`] combines a [`Fixture`], [`SimTerminal`], and simulated `claude`, and terminates
//! every spawned simulated agent process on [`Drop`] even if a test panics.

#![cfg(unix)]

use super::sim_terminal::SimTerminal;
use super::{Fixture, sh_quote, write_executable};
use rustix::process::{Pid, Signal, kill_process};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Options for spawning a simulated `claude` session directly from a test.
#[derive(Debug, Default)]
pub struct SimClaudeOpts<'a> {
    /// Deterministic session ID (auto-generated from PID if `None`).
    pub session_id: Option<&'a str>,
    /// Initial prompt passed on the command line.
    pub prompt: Option<&'a str>,
    /// Start in `busy` status until `release()` is called via control file.
    pub start_busy: bool,
    /// Optional peer name written into `<pid>.json`.
    pub peer_name: Option<&'a str>,
}

/// Handle to a running simulated `claude` process spawned directly by a test.
pub struct SimClaudeHandle {
    pid: u32,
    session_id: String,
    state_dir: PathBuf,
    claude_dir: PathBuf,
    project_dir: PathBuf,
}

impl SimClaudeHandle {
    /// OS process ID of the simulated agent.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Session ID reported in `~/.claude/sessions/<pid>.json` and the JSONL transcript.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Writes a synthetic subagent transcript under
    /// `<claude_dir>/projects/<encoded-cwd>/<session_id>/subagents/agent-<agent_id>.jsonl`
    /// with one assistant turn carrying `model` and token counts.
    pub fn write_subagent_transcript(
        &self,
        agent_id: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_creation_tokens: u64,
    ) {
        let canonical_dir =
            fs::canonicalize(&self.project_dir).unwrap_or_else(|_| self.project_dir.clone());
        let cwd_str = canonical_dir.to_str().expect("project_dir is UTF-8");
        let encoded: String = cwd_str
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let subagents_dir = self
            .claude_dir
            .join("projects")
            .join(encoded)
            .join(&self.session_id)
            .join("subagents");
        fs::create_dir_all(&subagents_dir).unwrap();
        let path = subagents_dir.join(format!("agent-{agent_id}.jsonl"));
        let line = serde_json::json!({
            "type": "assistant",
            "isSidechain": true,
            "agentId": agent_id,
            "sessionId": self.session_id,
            "timestamp": "2026-12-19T12:00:05Z",
            "message": {
                "id": format!("msg_sub_{agent_id}"),
                "model": model,
                "role": "assistant",
                "content": [{ "type": "text", "text": "subagent result" }],
                "usage": {
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                    "cache_read_input_tokens": cache_read_tokens,
                    "cache_creation_input_tokens": cache_creation_tokens
                }
            }
        });
        fs::write(&path, format!("{line}\n")).unwrap();
    }

    /// Instructs the running simulated agent to change its status (`"busy"`, `"idle"`, or
    /// `"waiting:<reason>"`).
    pub fn set_status(&self, status_cmd: &str) {
        let cmd_dir = self.state_dir.join(format!("cmd_{}", self.pid));
        fs::create_dir_all(&cmd_dir).unwrap();
        let seq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = cmd_dir.join(format!(".cmd_{seq}.tmp"));
        let dst = cmd_dir.join(format!("cmd_{seq}.txt"));
        fs::write(&tmp, format!("status:{status_cmd}\n")).unwrap();
        fs::rename(&tmp, &dst).unwrap();
    }

    /// Tells the simulated agent to exit cleanly and waits until its pid file is removed.
    pub fn stop(&self) {
        let stop_file = self.state_dir.join(format!("stop_{}", self.pid));
        fs::write(&stop_file, "stop\n").unwrap();
        let pid_file = self
            .claude_dir
            .join("sessions")
            .join(format!("{}.json", self.pid));
        let deadline = Instant::now() + Duration::from_secs(5);
        while pid_file.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Complete isolated E2E rig: [`Fixture`] + [`SimTerminal`] + simulated `claude` + RAII cleanup.
pub struct SimRig {
    fixture: Fixture,
    terminal: SimTerminal,
    project_dir: PathBuf,
    children: Vec<Child>,
}

impl SimRig {
    /// Creates an isolated fixture, installs [`SimTerminal`] and the simulated `claude` script,
    /// and prepares a clean project working directory.
    pub fn new() -> Self {
        let fixture = Fixture::empty();
        let terminal = SimTerminal::install(&fixture.home().join("sim-host"));
        install_sim_claude(&terminal);
        let project_dir = fixture.home().join("work/sim-project");
        fs::create_dir_all(&project_dir).unwrap();
        Self {
            fixture,
            terminal,
            project_dir,
            children: Vec::new(),
        }
    }

    /// Underlying isolated fixture.
    pub fn fixture(&self) -> &Fixture {
        &self.fixture
    }

    /// Simulated terminal host (`ps` + `tmux`).
    pub fn terminal(&self) -> &SimTerminal {
        &self.terminal
    }

    /// Project working directory inside the fixture.
    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    /// `std::process::Command` for `panoptes` configured with the isolated `PATH` and cwd.
    pub fn panoptes_std_cmd(&self) -> Command {
        let mut cmd = self.fixture.std_cmd();
        cmd.env("PATH", self.terminal.path_env())
            .current_dir(&self.project_dir);
        cmd
    }

    /// `assert_cmd::Command` for `panoptes` configured with the isolated `PATH` and cwd.
    pub fn panoptes_cmd(&self) -> assert_cmd::Command {
        assert_cmd::Command::from_std(self.panoptes_std_cmd())
    }

    /// Spawns a live simulated `claude` process in [`Self::project_dir`] and waits until its
    /// pid file is written on disk.
    pub fn spawn_claude(&mut self, opts: SimClaudeOpts<'_>) -> SimClaudeHandle {
        let mut cmd = Command::new(self.terminal.bin_dir().join("claude"));
        cmd.env_clear()
            .env("HOME", self.fixture.home())
            .env("PATH", self.terminal.path_env())
            .current_dir(&self.project_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(id) = opts.session_id {
            cmd.env("SIM_SESSION_ID", id);
        }
        if opts.start_busy {
            cmd.env("SIM_START_BUSY", "1");
        }
        if let Some(peer) = opts.peer_name {
            cmd.env("SIM_PEER_NAME", peer);
        }
        if let Some(prompt) = opts.prompt {
            cmd.arg(prompt);
        }

        let child = cmd.spawn().expect("spawn simulated claude");
        let pid = child.id();
        self.children.push(child);

        let claude_dir = self.fixture.home().join(".claude");
        let pid_file = claude_dir.join("sessions").join(format!("{pid}.json"));
        // Generous: macOS checks each new script before its first run, which can take seconds when
        // many tests start theirs together.
        let deadline = Instant::now() + Duration::from_secs(20);
        let session_id = loop {
            if let Ok(raw) = fs::read_to_string(&pid_file)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
                && let Some(id) = val["sessionId"].as_str()
            {
                break id.to_string();
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for simulated claude pid file {}",
                pid_file.display()
            );
            thread::sleep(Duration::from_millis(20));
        };

        SimClaudeHandle {
            pid,
            session_id,
            state_dir: self.terminal.state_dir().to_path_buf(),
            claude_dir,
            project_dir: self.project_dir.clone(),
        }
    }
}

impl Drop for SimRig {
    fn drop(&mut self) {
        // 1. Kill and reap any simulated claude processes spawned directly by the test.
        let mut reaped = std::collections::HashSet::new();
        for child in &mut self.children {
            reaped.insert(child.id());
            let _ = child.kill();
            let _ = child.wait();
        }
        // 2. Send SIGTERM to every remaining PID recorded in spawned.pids (ones launched via
        //    fake `tmux new-window` during `start` or `resume`), skipping PIDs we already reaped
        //    so a recycled PID from a concurrent test is never signalled.
        let pids_file = self.terminal.state_dir().join("spawned.pids");
        if let Ok(contents) = fs::read_to_string(&pids_file) {
            let self_pid = std::process::id();
            for line in contents.lines() {
                if let Ok(raw_pid) = line.trim().parse::<i32>()
                    && raw_pid > 1
                    && let Ok(pid_u32) = u32::try_from(raw_pid)
                    && pid_u32 != self_pid
                    && !reaped.contains(&pid_u32)
                    && let Some(pid) = Pid::from_raw(raw_pid)
                {
                    let _ = kill_process(pid, Signal::TERM);
                }
            }
        }
    }
}

fn install_sim_claude(terminal: &SimTerminal) {
    let state_q = sh_quote(
        terminal
            .state_dir()
            .to_str()
            .expect("fixture paths are UTF-8"),
    );

    let script = format!(
        r#"#!/bin/sh
SIM_STATE={state_q}
CLAUDE_DIR="${{SIM_CLAUDE_DIR:-$HOME/.claude}}"
SESSIONS_DIR="$CLAUDE_DIR/sessions"
PROJECTS_DIR="$CLAUDE_DIR/projects"
PID=$$
STARTED_AT="$(date +%s)000"
PID_FILE="$SESSIONS_DIR/$PID.json"
PANE_FILE="$SIM_STATE/panes/$PID"
INBOX_DIR="$SIM_STATE/inbox_$PID"
CMD_DIR="$SIM_STATE/cmd_$PID"
STOP_FILE="$SIM_STATE/stop_$PID"

mkdir -p "$SESSIONS_DIR" "$SIM_STATE/panes" "$INBOX_DIR" "$CMD_DIR"
printf '%s\n' "$PID" >> "$SIM_STATE/spawned.pids"

cleanup() {{
  rm -f "$PID_FILE" "$PID_FILE.tmp" "$PANE_FILE"
  exit 0
}}
trap cleanup INT TERM EXIT

json_escape() {{
  printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' | tr '\n' ' '
}}

is_resume=0
name_from_flag=0
session_id=""
initial_prompt=""
args_log="$SIM_STATE/args_$PID"
for raw_arg in "$@"; do
  printf '%s\n' "$raw_arg"
done > "$args_log.tmp"
mv "$args_log.tmp" "$args_log"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --resume=*)
      is_resume=1
      session_id="${{1#--resume=}}"
      shift
      ;;
    --resume)
      is_resume=1
      session_id="$2"
      shift 2
      ;;
    --name=*)
      SIM_PEER_NAME="${{1#--name=}}"
      name_from_flag=1
      shift
      ;;
    --name)
      SIM_PEER_NAME="$2"
      name_from_flag=1
      shift 2
      ;;
    --disallowed-tools=*|--disallowedTools=*|--add-dir=*|--model=*|--effort=*)
      shift
      ;;
    --disallowed-tools|--disallowedTools|--add-dir|--model|--effort)
      shift 2
      ;;
    --)
      shift
      if [ "$#" -gt 0 ]; then initial_prompt="$*"; fi
      break
      ;;
    *)
      if [ -z "$initial_prompt" ]; then
        initial_prompt="$1"
      else
        initial_prompt="$initial_prompt $1"
      fi
      shift
      ;;
  esac
done

if [ -z "$session_id" ]; then
  if [ -n "$SIM_SESSION_ID" ]; then
    session_id="$SIM_SESSION_ID"
  else
    session_id=$(printf 'simc0000-0000-4000-8000-%012d' "$PID")
  fi
fi

if [ -z "$initial_prompt" ]; then
  initial_prompt="Simulated Claude session"
fi

CWD=$(pwd)
CWD_ESC=$(json_escape "$CWD")
PROJ_NAME=$(printf '%s' "$CWD" | LC_ALL=C tr -c 'A-Za-z0-9' '-')
PROJ_DIR="$PROJECTS_DIR/$PROJ_NAME"
mkdir -p "$PROJ_DIR"
TRANSCRIPT="$PROJ_DIR/$session_id.jsonl"

write_status() {{
  st="$1"
  wf="$2"
  extra=""
  if [ -n "$wf" ]; then
    wf_esc=$(json_escape "$wf")
    extra="$extra,\"waitingFor\":\"$wf_esc\""
  fi
  if [ -n "$SIM_PEER_NAME" ]; then
    pn_esc=$(json_escape "$SIM_PEER_NAME")
    if [ "$name_from_flag" -eq 1 ]; then
      extra="$extra,\"name\":\"$pn_esc\",\"nameSource\":\"user\""
    else
      extra="$extra,\"name\":\"$pn_esc\""
    fi
  fi
  printf '{{"pid":%s,"sessionId":"%s","cwd":"%s","startedAt":%s,"kind":"interactive","status":"%s"%s}}\n' \
    "$PID" "$session_id" "$CWD_ESC" "$STARTED_AT" "$st" "$extra" > "$PID_FILE.tmp"
  mv "$PID_FILE.tmp" "$PID_FILE"
}}

msg_seq=0
append_turn() {{
  user_text="$1"
  write_status "busy" ""
  user_esc=$(json_escape "$user_text")
  ts=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
  printf '{{"type":"user","sessionId":"%s","timestamp":"%s","cwd":"%s","message":{{"role":"user","content":"%s"}}}}\n' \
    "$session_id" "$ts" "$CWD_ESC" "$user_esc" >> "$TRANSCRIPT"
  msg_seq=$((msg_seq + 1))
  if [ "$user_text" = "WAIT_CONFIRM" ]; then
    reply_esc="Waiting for confirmation"
    printf '{{"type":"assistant","sessionId":"%s","timestamp":"%s","cwd":"%s","message":{{"id":"msg_%s_%s","model":"claude-sonnet-4-5","role":"assistant","content":[{{"type":"text","text":"%s"}}],"usage":{{"input_tokens":10000,"output_tokens":2000,"cache_read_input_tokens":5000,"cache_creation_input_tokens":1000}}}}}}\n' \
      "$session_id" "$ts" "$CWD_ESC" "$PID" "$msg_seq" "$reply_esc" >> "$TRANSCRIPT"
    write_status "waiting" "Approve simulated command"
  else
    reply_esc=$(json_escape "echo: $user_text")
    printf '{{"type":"assistant","sessionId":"%s","timestamp":"%s","cwd":"%s","message":{{"id":"msg_%s_%s","model":"claude-sonnet-4-5","role":"assistant","content":[{{"type":"text","text":"%s"}}],"usage":{{"input_tokens":10000,"output_tokens":2000,"cache_read_input_tokens":5000,"cache_creation_input_tokens":1000}}}}}}\n' \
      "$session_id" "$ts" "$CWD_ESC" "$PID" "$msg_seq" "$reply_esc" >> "$TRANSCRIPT"
    write_status "idle" ""
  fi
}}

touch "$PANE_FILE"

if [ "$is_resume" -eq 1 ]; then
  write_status "idle" ""
elif [ "$SIM_START_BUSY" = "1" ]; then
  user_esc=$(json_escape "$initial_prompt")
  ts=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
  printf '{{"type":"user","sessionId":"%s","timestamp":"%s","cwd":"%s","message":{{"role":"user","content":"%s"}}}}\n' \
    "$session_id" "$ts" "$CWD_ESC" "$user_esc" >> "$TRANSCRIPT"
  write_status "busy" ""
else
  append_turn "$initial_prompt"
fi

while [ ! -f "$STOP_FILE" ]; do
  for mf in "$INBOX_DIR/"msg_*.txt; do
    [ -e "$mf" ] || continue
    body=$(cat "$mf")
    rm -f "$mf"
    if [ -n "$body" ]; then
      append_turn "$body"
    fi
  done
  for cf in "$CMD_DIR/"cmd_*.txt; do
    [ -e "$cf" ] || continue
    cmd_line=$(cat "$cf")
    rm -f "$cf"
    case "$cmd_line" in
      status:waiting:*)
        write_status "waiting" "${{cmd_line#status:waiting:}}"
        ;;
      status:*)
        write_status "${{cmd_line#status:}}" ""
        ;;
    esac
  done
  sleep 0.05
done

cleanup
"#
    );

    write_executable(&terminal.bin_dir().join("claude"), &script);
}
