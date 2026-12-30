//! Stateful zero-token stdio JSON-RPC plugin for end-to-end tests.
//!
//! Stores sessions and conversation transcripts in a temporary state directory so `list`,
//! `show`, `send`, `start`, and `resume` mutate real state across invocations without using
//! any LLM tokens or external runtimes (POSIX `sh` + `awk` + `sed` only).

#![cfg(unix)]

use super::{sh_quote, write_executable};
use std::fs;
use std::path::{Path, PathBuf};

/// `agent_id` of the stateful simulated plugin.
pub const SIM_PLUGIN_AGENT: &str = "sim-plugin";
/// Pre-seeded live (idle) session ID.
pub const SIM_PLUGIN_LIVE: &str = "51a01100-0000-4000-8000-000000000001";
/// Pre-seeded closed session ID.
pub const SIM_PLUGIN_CLOSED: &str = "51a0c105-0000-4000-8000-000000000002";

/// The `--plugin` value that runs `script` through `sh` instead of executing the new file itself:
/// macOS checks a freshly written executable on its first launch, which on a loaded machine can
/// take longer than the plugin handshake is allowed to.
pub fn via_sh(script: &Path) -> String {
    let script = script.to_str().expect("fixture paths are UTF-8");
    format!("exec sh {}", sh_quote(script))
}

/// Installs a stateful simulated plugin script at `script_path` backed by `state_dir`.
pub fn install(script_path: &Path, state_dir: &Path) -> PathBuf {
    let sessions_dir = state_dir.join("sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    fs::write(state_dir.join("next_id"), "1\n").unwrap();

    // Seed one idle session with realistic usage and cost.
    fs::write(
        sessions_dir.join(format!("{SIM_PLUGIN_LIVE}.meta")),
        format!(
            "id={SIM_PLUGIN_LIVE}\n\
             title=Sim plugin live task\n\
             status=idle\n\
             cwd=/tmp/sim-plugin/live\n\
             peer_name=sim-live\n\
             total_tokens=24000\n\
             cost_usd=0.42\n\
             updated_at_ms=1764590000000\n"
        ),
    )
    .unwrap();
    fs::write(
        sessions_dir.join(format!("{SIM_PLUGIN_LIVE}.msgs")),
        concat!(
            r#"{"role":"user","content":"Initial plugin task","timestamp_ms":1764590000000}"#,
            "\n",
            r#"{"role":"assistant","content":"echo: Initial plugin task","timestamp_ms":1764590001000}"#,
            "\n"
        ),
    )
    .unwrap();

    // Seed one closed session that can be resumed.
    fs::write(
        sessions_dir.join(format!("{SIM_PLUGIN_CLOSED}.meta")),
        format!(
            "id={SIM_PLUGIN_CLOSED}\n\
             title=Sim plugin closed task\n\
             status=close\n\
             cwd=/tmp/sim-plugin/closed\n\
             peer_name=sim-closed\n\
             total_tokens=12000\n\
             cost_usd=0.18\n\
             updated_at_ms=1764580000000\n"
        ),
    )
    .unwrap();
    fs::write(
        sessions_dir.join(format!("{SIM_PLUGIN_CLOSED}.msgs")),
        concat!(
            r#"{"role":"user","content":"Old closed task","timestamp_ms":1764580000000}"#,
            "\n",
            r#"{"role":"assistant","content":"Done.","timestamp_ms":1764580001000}"#,
            "\n"
        ),
    )
    .unwrap();

    let state_q = sh_quote(state_dir.to_str().expect("fixture paths are UTF-8"));
    let proto_v = panoptes_dash_protocol::PROTOCOL_VERSION;

    let script = format!(
        r#"#!/bin/sh
STATE_DIR={state_q}
SESSIONS_DIR="$STATE_DIR/sessions"

json_escape() {{
  printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' | tr '\n' ' '
}}

json_str() {{
  printf '%s\n' "$1" | awk -v key="\"$2\"" '
    {{
      n = length($0)
      depth = 0
      in_str = 0
      esc = 0
      for (i = 1; i <= n; i++) {{
        c = substr($0, i, 1)
        if (in_str) {{
          if (esc) {{
            esc = 0
          }} else if (c == "\\") {{
            esc = 1
          }} else if (c == "\"") {{
            in_str = 0
          }}
          continue
        }}
        if (c == "{{") {{
          depth++
          continue
        }}
        if (c == "}}") {{
          depth--
          continue
        }}
        if (c == "\"") {{
          if (depth == 2 && substr($0, i, length(key)) == key) {{
            j = i + length(key)
            while (j <= n && (substr($0, j, 1) == " " || substr($0, j, 1) == "\t")) j++
            if (substr($0, j, 1) == ":") {{
              j++
              while (j <= n && (substr($0, j, 1) == " " || substr($0, j, 1) == "\t")) j++
              if (substr($0, j, 1) != "\"") exit 0
              j++
              out = ""
              vesc = 0
              for (; j <= n; j++) {{
                vc = substr($0, j, 1)
                if (vesc) {{
                  if (vc == "n") out = out "\n"
                  else if (vc == "t") out = out "\t"
                  else out = out vc
                  vesc = 0
                }} else if (vc == "\\") {{
                  vesc = 1
                }} else if (vc == "\"") {{
                  printf "%s", out
                  exit 0
                }} else {{
                  out = out vc
                }}
              }}
              exit 0
            }}
          }}
          in_str = 1
        }}
      }}
    }}
  '
}}

read_meta() {{
  awk -F= -v k="$2" '$1 == k {{ sub(/^[^=]*=/, ""); print; exit }}' "$1"
}}

emit_sessions_json() {{
  first=1
  printf '['
  for mf in "$SESSIONS_DIR/"*.meta; do
    [ -e "$mf" ] || continue
    sid=$(read_meta "$mf" id)
    title=$(json_escape "$(read_meta "$mf" title)")
    st=$(read_meta "$mf" status)
    cwd=$(json_escape "$(read_meta "$mf" cwd)")
    peer=$(json_escape "$(read_meta "$mf" peer_name)")
    toks=$(read_meta "$mf" total_tokens)
    cost=$(read_meta "$mf" cost_usd)
    upd=$(read_meta "$mf" updated_at_ms)
    if [ "$first" -eq 0 ]; then printf ','; fi
    first=0
    printf '{{"session_id":"%s","agent_id":"{SIM_PLUGIN_AGENT}","agent_display_name":"Sim Plugin","title":"%s","status":"%s","cwd":"%s","peer_name":"%s","updated_at_ms":%s,"usage":{{"model":"sim-model-1","context_tokens":%s,"context_limit_tokens":200000,"input_tokens":%s,"output_tokens":2000,"total_tokens":%s,"cost_usd":%s}}}}' \
      "$sid" "$title" "$st" "$cwd" "$peer" "$upd" "$toks" "$toks" "$toks" "$cost"
  done
  printf ']'
}}

emit_msgs_json() {{
  msg_file="$SESSIONS_DIR/$1.msgs"
  printf '['
  if [ -f "$msg_file" ]; then
    first=1
    while IFS= read -r mline; do
      [ -n "$mline" ] || continue
      if [ "$first" -eq 0 ]; then printf ','; fi
      first=0
      printf '%s' "$mline"
    done < "$msg_file"
  fi
  printf ']'
}}

while IFS= read -r line; do
  [ -n "$line" ] || continue
  id=${{line#*\"id\":}}
  id=${{id%%,*}}
  case "$line" in
    *'"method":"agent.handshake"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"agent_id":"{SIM_PLUGIN_AGENT}","display_name":"Sim Plugin","protocol_version":"{proto_v}","supports_poll":true,"supports_push":false,"supports_send_message":true,"supports_start_session":true,"supports_resume_session":true}}}}\n' "$id"
      ;;
    *'"method":"agent.list_sessions"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessions":' "$id"
      emit_sessions_json
      printf '}}}}\n'
      ;;
    *'"method":"agent.list_links"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"links":[]}}}}\n' "$id"
      ;;
    *'"method":"agent.get_conversation"'*)
      sid=$(json_str "$line" session_id)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"conversation":{{"agent_id":"{SIM_PLUGIN_AGENT}","session_id":"%s","messages":' "$id" "$sid"
      emit_msgs_json "$sid"
      printf '}}}}}}\n'
      ;;
    *'"method":"agent.send_message"'*)
      sid=$(json_str "$line" session_id)
      msg=$(json_str "$line" message)
      mf="$SESSIONS_DIR/$sid.meta"
      if [ ! -f "$mf" ]; then
        printf '{{"jsonrpc":"2.0","id":%s,"result":{{"ok":false,"delivery":"session not found"}}}}\n' "$id"
      else
        msg_esc=$(json_escape "$msg")
        reply_esc=$(json_escape "echo: $msg")
        printf '{{"role":"user","content":"%s","timestamp_ms":1764590010000}}\n' "$msg_esc" >> "$SESSIONS_DIR/$sid.msgs"
        printf '{{"role":"assistant","content":"%s","timestamp_ms":1764590011000}}\n' "$reply_esc" >> "$SESSIONS_DIR/$sid.msgs"
        old_toks=$(read_meta "$mf" total_tokens)
        new_toks=$((old_toks + 5000))
        title=$(read_meta "$mf" title)
        st=$(read_meta "$mf" status)
        cwd=$(read_meta "$mf" cwd)
        peer=$(read_meta "$mf" peer_name)
        printf 'id=%s\ntitle=%s\nstatus=%s\ncwd=%s\npeer_name=%s\ntotal_tokens=%s\ncost_usd=0.55\nupdated_at_ms=1764590011000\n' \
          "$sid" "$title" "$st" "$cwd" "$peer" "$new_toks" > "$mf.tmp"
        mv "$mf.tmp" "$mf"
        printf '{{"jsonrpc":"2.0","id":%s,"result":{{"ok":true,"delivery":"sim-plugin-rpc"}}}}\n' "$id"
      fi
      ;;
    *'"method":"agent.start_session"'*)
      cwd=$(json_str "$line" cwd)
      prompt=$(json_str "$line" prompt)
      [ -n "$cwd" ] || cwd="/tmp/sim-plugin/new"
      [ -n "$prompt" ] || prompt="New sim plugin session"
      n=$(cat "$STATE_DIR/next_id")
      printf '%s\n' "$((n + 1))" > "$STATE_DIR/next_id"
      new_id=$(printf '51a05000-0000-4000-8000-%012d' "$n")
      printf 'id=%s\ntitle=%s\nstatus=idle\ncwd=%s\npeer_name=sim-new-%s\ntotal_tokens=6000\ncost_usd=0.09\nupdated_at_ms=1764590020000\n' \
        "$new_id" "$prompt" "$cwd" "$n" > "$SESSIONS_DIR/$new_id.meta"
      p_esc=$(json_escape "$prompt")
      r_esc=$(json_escape "echo: $prompt")
      printf '{{"role":"user","content":"%s","timestamp_ms":1764590020000}}\n{{"role":"assistant","content":"%s","timestamp_ms":1764590021000}}\n' \
        "$p_esc" "$r_esc" > "$SESSIONS_DIR/$new_id.msgs"
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"ok":true,"session_id":"%s","launch":"sim-plugin-rpc"}}}}\n' "$id" "$new_id"
      ;;
    *'"method":"agent.resume_session"'*)
      sid=$(json_str "$line" session_id)
      mf="$SESSIONS_DIR/$sid.meta"
      if [ ! -f "$mf" ]; then
        printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"session not found"}}}}\n' "$id"
      else
        st=$(read_meta "$mf" status)
        if [ "$st" != "close" ]; then
          printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"session is already open"}}}}\n' "$id"
        else
          title=$(read_meta "$mf" title)
          cwd=$(read_meta "$mf" cwd)
          peer=$(read_meta "$mf" peer_name)
          toks=$(read_meta "$mf" total_tokens)
          cost=$(read_meta "$mf" cost_usd)
          printf 'id=%s\ntitle=%s\nstatus=idle\ncwd=%s\npeer_name=%s\ntotal_tokens=%s\ncost_usd=%s\nupdated_at_ms=1764590030000\n' \
            "$sid" "$title" "$cwd" "$peer" "$toks" "$cost" > "$mf.tmp"
          mv "$mf.tmp" "$mf"
          printf '{{"jsonrpc":"2.0","id":%s,"result":{{"ok":true,"launch":"sim-plugin-rpc"}}}}\n' "$id"
        fi
      fi
      ;;
    *'"method":"agent.shutdown"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"ok":true}}}}\n' "$id"
      exit 0
      ;;
    *)
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"Method not found"}}}}\n' "$id"
      ;;
  esac
done
"#
    );

    fs::create_dir_all(script_path.parent().expect("plugin path has a parent")).unwrap();
    write_executable(script_path, &script);
    script_path.to_path_buf()
}
