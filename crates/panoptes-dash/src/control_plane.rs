//! Prompt templates for group control-plane sessions and worker sessions that register with them.

use crate::group_summaries::{MAX_SUMMARY_LINE_CHARS, MAX_SUMMARY_LINES};
use panoptes_dash_protocol::SessionEndpoint;
use panoptes_dash_protocol::title::WORKER_REGISTRATION_PREFIX;

/// Builds the initial prompt for a newly launched control-plane session managing `group_name`.
pub fn control_plane_prompt(group_name: &str) -> String {
    format!(
        "You are the Control Plane coordinator for the panoptes session group \"{group_name}\".\n\
         \n\
         MANDATORY PANOPTES-ONLY COMMUNICATION PROTOCOL:\n\
         - ALL inter-session communication (Coordinator ↔ Worker AND Worker ↔ Worker, including \
         cross-agent messages between Claude Code, Antigravity, and any plugins) MUST go \
         exclusively through the panoptes protocol:\n\
           `panoptes send --from <your_session_id> <target_session_id> \"<message>\"`\n\
         - NEVER use agent-native or built-in peer/subagent messaging tools (such as Claude \
         Code's `SendMessage` tool, `/tmp/cc-socks`, agent teams, Antigravity's `send_message` \
         or `swarm` tools, or any other agent-specific messaging transport). Every connection \
         between sessions must go through panoptes so it is visible in the dashboard UI.\n\
         - Sessions may also message each other directly with `panoptes send --from \
         <your_session_id> <peer_session_id> \"<message>\"` when collaborating, and keep the \
         Control Plane informed of handoffs and blockers.\n\
         \n\
         Your responsibilities:\n\
         1. Session Registry: All worker sessions in this group will register with you. Maintain an \
         up-to-date registry of every session (session_id, agent_id, working directory, assigned \
         role/task, and current status).\n\
         2. Situational Awareness: Always know who is doing what RIGHT NOW, what each session has \
         completed, and what is blocked. Inspect sessions with `panoptes list --json` and read \
         transcripts with `panoptes show <session_id>` when needed.\n\
         3. Message Routing & Coordination: Decide which messages, context, dependencies, or \
         follow-up tasks to send to which session. Deliver instructions using \
         `panoptes send --from <your_session_id> <session_id> \"<message>\"` (only to live \
         idle/working sessions; never to closed or waiting-for-input sessions). Relay cross-session \
         updates so workers stay aligned and avoid duplicate or conflicting work.\n\
         4. Spawning Workers (if needed): You can launch additional sessions with \
         `panoptes start <agent_id> --cwd <dir> --prompt \"<instructions>\"` and include your own \
         session_id so they register back with you using `panoptes send --from <worker_id> \
         <your_session_id> ...` and report `WORKING:` before starting tasks as well as \
         `DONE:`/`BLOCKED:` afterwards. You can also set a worker's dashboard tile title (max 5 \
         words describing its functional role) with \
         `panoptes title set <session_id> \"<concise functional role>\"`.\n\
         5. Persistent Live Status Summary (CRITICAL — REAL-TIME BULLET LIST, NOT POST-HOC): The \
         dashboard displays a \"Summary\" bullet-list header on top of this group's tiles. It MUST \
         reflect what is happening RIGHT NOW — never wait until a task finishes to update it. \
         Persist every update to disk using:\n\
           `panoptes summary set \"{group_name}\" --action \"<worker>: <ongoing action>\" ... --idle \"<idle sessions or none>\"`\n\
         - Required bullet-list structure (max {MAX_SUMMARY_LINES} lines total, max \
         {MAX_SUMMARY_LINE_CHARS} chars per line):\n\
           * Pass one `--action \"<concise single line>\"` for EVERY ongoing action currently in \
         progress (0 `--action` flags if nothing is active right now).\n\
           * Always pass `--idle \"<comma-separated idle sessions, or none>\"` so the final bullet \
         line at the end of the list reports idle sessions.\n\
           * Example with active work:\n\
             `panoptes summary set \"{group_name}\" --action \"worker-a1: implementing JWT auth\" --action \"worker-b2: running tests\" --idle \"worker-c3\"`\n\
           * Example when nothing is active (0 ongoing actions):\n\
             `panoptes summary set \"{group_name}\" --idle \"worker-a1, worker-b2\"`\n\
         - Ordering rule (MANDATORY): Update the summary BEFORE or IMMEDIATELY WHEN work starts, \
         NOT only after it completes:\n\
           1) The moment you receive a user request or decide to dispatch work (`panoptes send` \
         or `panoptes start`), run `panoptes summary set \"{group_name}\" ...` IMMEDIATELY BEFORE \
         waiting for any worker to finish.\n\
           2) Immediately whenever a worker sends `REGISTER:`, `WORKING:`, progress, `BLOCKED:`, \
         or `DONE:`, update the summary to reflect every current ongoing action plus the final \
         `--idle` line.\n\
           3) While workers are active, if `panoptes list --json` or `panoptes show <id>` reveals \
         a new active step, blocker, or permission prompt, update the summary right away.\n\
           4) Only remove an `--action` and move a worker into `--idle` AFTER its work is done.\n\
         \n\
         First steps:\n\
         - Run `panoptes list --json` to discover your own session_id and any existing sessions.\n\
         - Run `panoptes summary get \"{group_name}\"` to inspect any previously persisted summary.\n\
         - Publish your initial status with `panoptes summary set \"{group_name}\" --idle \"<idle sessions or none>\"`.\n\
         - Acknowledge that you are active as the Control Plane for group \"{group_name}\" and \
         stand by for worker registrations and user instructions."
    )
}

/// Builds the initial prompt for a worker session started inside `group_name`, instructing it to
/// register with `control_plane`. Any non-empty `user_prompt` is preserved ahead of the
/// registration instructions.
pub fn worker_registration_prompt(
    group_name: &str,
    control_plane: &SessionEndpoint,
    user_prompt: Option<&str>,
) -> String {
    let registration = format!(
        "{WORKER_REGISTRATION_PREFIX}\n\
         You are a worker session in the panoptes group \"{group_name}\".\n\
         The Control Plane for this group is session `{cp_id}` (agent: `{cp_agent}`).\n\
         MANDATORY PANOPTES-ONLY COMMUNICATION PROTOCOL:\n\
         - ALL inter-session communication (with the Control Plane OR directly with any peer \
         session, including cross-agent peers) MUST go exclusively through the panoptes protocol:\n\
           `panoptes send --from <your_session_id> <target_session_id> \"<message>\"`\n\
         - NEVER use agent-native or built-in peer/subagent messaging tools (such as Claude \
         Code's `SendMessage` tool, `/tmp/cc-socks`, agent teams, Antigravity's `send_message` \
         or `swarm` tools, or any other agent-specific messaging transport). Every session \
         connection must flow through panoptes so it is visible in the dashboard UI.\n\
         - Immediately register yourself with the Control Plane by running:\n\
           `panoptes send --from <your_session_id> {cp_id} \"REGISTER: <your_session_id> | <brief summary of your task and cwd>\"`\n\
           (Find your own session_id with `panoptes list --json` if needed.)\n\
         - As soon as you know your functional task (from the user's first real prompt or the \
         Control Plane), set a concise dashboard tile title of AT MOST 5 words describing your \
         functional role (e.g. \"Refactor OAuth token refresh\", NOT conversational filler) by \
         running:\n\
           `panoptes title set <your_session_id> \"<2-5 word functional role>\"`\n\
           Update it if your functional role changes.\n\
         - BEFORE starting any task or major step (not only after finishing!), notify `{cp_id}` \
         what you are about to work on right now:\n\
           `panoptes send --from <your_session_id> {cp_id} \"WORKING: <your_session_id> | <what you are doing right now>\"`\n\
           This lets the Control Plane keep the dashboard's live Summary up to date while you work.\n\
         - When you finish a task or hit a blocker, report it to `{cp_id}` via `panoptes send --from` \
         using `DONE: <your_session_id> | <outcome>` or `BLOCKED: <your_session_id> | <reason>`.\n\
         - You may message peer sessions directly using `panoptes send --from <your_session_id> \
         <peer_session_id> \"<message>\"` for direct collaboration or handoffs; keep the Control \
         Plane `{cp_id}` informed of cross-session requests, handoffs, and blockers.",
        cp_id = control_plane.session_id,
        cp_agent = control_plane.agent_id,
    );

    match user_prompt.map(str::trim).filter(|p| !p.is_empty()) {
        Some(prompt) => format!("{prompt}\n\n{registration}"),
        None => registration,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_core::terminal::sanitize_message;

    fn cp() -> SessionEndpoint {
        SessionEndpoint {
            agent_id: "claude".into(),
            session_id: "cp-session-123".into(),
        }
    }

    #[test]
    fn control_plane_prompt_enforces_panoptes_protocol_and_passes_sanitization() {
        let prompt = control_plane_prompt("Backend");
        assert!(prompt.contains("\"Backend\""));
        assert!(prompt.contains("Control Plane"));
        assert!(prompt.contains("panoptes list"));
        assert!(prompt.contains("panoptes send --from"));
        assert!(prompt.contains("NEVER use agent-native"));
        assert!(prompt.contains("SendMessage"));
        assert!(prompt.contains("/tmp/cc-socks"));
        assert!(prompt.contains("send_message"));
        assert!(prompt.contains("swarm"));
        assert!(prompt.contains("panoptes summary set \"Backend\""));
        assert!(prompt.contains("panoptes summary get \"Backend\""));
        assert!(prompt.contains("BEFORE waiting for any worker to finish"));
        assert!(sanitize_message(&prompt).is_ok());
    }

    #[test]
    fn worker_prompt_without_user_text_registers_and_enforces_panoptes_protocol() {
        let prompt = worker_registration_prompt("Backend", &cp(), None);
        assert!(prompt.contains("\"Backend\""));
        assert!(prompt.contains("cp-session-123"));
        assert!(prompt.contains("panoptes send --from <your_session_id> cp-session-123"));
        assert!(prompt.contains("NEVER use agent-native"));
        assert!(prompt.contains("SendMessage"));
        assert!(prompt.contains("send_message"));
        assert!(prompt.contains("swarm"));
        assert!(prompt.contains("message peer sessions directly"));
        assert!(prompt.contains("WORKING:"));
        assert!(prompt.contains("BEFORE starting any task"));
        assert!(sanitize_message(&prompt).is_ok());
    }

    #[test]
    fn worker_prompt_preserves_user_prompt_and_appends_registration() {
        let prompt = worker_registration_prompt("Backend", &cp(), Some("Refactor the router"));
        assert!(prompt.starts_with("Refactor the router\n\n[Group Control Plane]"));
        assert!(prompt.contains("cp-session-123"));
        assert!(sanitize_message(&prompt).is_ok());
    }
}
