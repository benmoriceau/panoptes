//! Cross-session peer link reconstruction for Antigravity sessions using the `panoptes`
//! protocol.
//!
//! Only `panoptes`-protocol evidence is used:
//! - outbound `run_command` tool calls invoking `panoptes send [--from <id>] <target> <message>`;
//! - inbound `[Panoptes Peer from <agent_id>/<session_id>]` envelopes delivered in `USER_INPUT`.
//!
//! Antigravity's native `send_message` tool and `parent_conversation_id` subagent metadata are
//! intentionally excluded from peer link reconstruction.

use super::AGENT_ID;
use crate::panoptes_peers::{
    PanoptesInbound, PanoptesOutbound, PanoptesPeerSession, compute_links,
};
use panoptes_dash_protocol::{SessionLink, SessionSnapshot};
use std::collections::HashMap;

/// Panoptes-protocol link activity collected for one Antigravity session during polling.
#[derive(Debug, Clone, Default)]
pub(super) struct LinkActivity {
    pub outbound: Vec<PanoptesOutbound>,
    pub inbound: Vec<PanoptesInbound>,
}

/// Builds canonical [`SessionLink`]s across the currently listed Antigravity `sessions`
/// from panoptes-protocol transcript evidence only.
pub(super) fn build_links(
    activities: &HashMap<String, LinkActivity>,
    sessions: &[SessionSnapshot],
) -> Vec<SessionLink> {
    let entries: Vec<PanoptesPeerSession<'_>> = sessions
        .iter()
        .map(|session| {
            let activity = activities.get(&session.session_id);
            PanoptesPeerSession {
                session_id: &session.session_id,
                outbound: activity.map_or(&[], |a| a.outbound.as_slice()),
                inbound: activity.map_or(&[], |a| a.inbound.as_slice()),
            }
        })
        .collect();
    compute_links(AGENT_ID, &entries)
}
