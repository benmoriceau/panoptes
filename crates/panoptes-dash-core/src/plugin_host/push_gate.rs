//! Which of a plugin's push notifications reach the engine.
//!
//! A notification says which agent it is about, and the engine shows it as such. A plugin may
//! only push about its own agent, the `agent_id` of its handshake manifest, or it could close or
//! replace the sessions that a built-in provider or another plugin reports. [`PushGate`] drops
//! everything else, at the point where the plugin's output is read:
//!
//! - an empty `agent_id` stands for the plugin's own, as it does in polls;
//! - a notification about another agent is dropped, and so are the foreign sessions inside a
//!   snapshot of the plugin's own;
//! - a link needs one end in the plugin's own agent. The other may be any session: a link is
//!   what one end saw of a conversation, and agents of different kinds do talk to each other.
//!   It cannot change anything about the session at the other end.
//!
//! A plugin may start pushing before it answers the handshake. What it pushes until its manifest
//! is accepted is held, up to [`MAX_HELD_BYTES`], and goes through the same checks then. A plugin
//! that is refused gets nothing through.

use crate::display_text::clean_line;
use panoptes_dash_protocol::{PluginNotification, SessionLink};
use tracing::{debug, warn};

/// How much a plugin may push before its manifest is accepted, in bytes of JSON.
///
/// Far more than a first snapshot of its sessions takes, and little enough for a plugin that
/// pushes in a loop.
const MAX_HELD_BYTES: usize = 8 * 1024 * 1024;

/// How much of a refused `agent_id` is logged, in characters.
const LOGGED_ID_CHARS: usize = 64;

/// Decides what to do with each notification of one plugin.
pub(super) struct PushGate {
    /// The plugin, as named in logs.
    label: String,
    /// The `agent_id` this plugin may push about, once its manifest is accepted.
    own_id: Option<String>,
    /// Notifications that arrived before that.
    held: Vec<PluginNotification>,
    held_bytes: usize,
    /// How many notifications were refused, in whole or in part.
    refused: u64,
}

impl PushGate {
    /// A gate that holds every notification until [`Self::open`].
    pub(super) fn new(label: String) -> Self {
        Self {
            label,
            own_id: None,
            held: Vec::new(),
            held_bytes: 0,
            refused: 0,
        }
    }

    /// Whether the plugin's manifest was accepted.
    pub(super) fn is_open(&self) -> bool {
        self.own_id.is_some()
    }

    /// Accepts pushes about `own_id` from now on, and returns the held ones that may pass, in
    /// the order they came.
    pub(super) fn open(&mut self, own_id: String) -> Vec<PluginNotification> {
        self.own_id = Some(own_id);
        let held = std::mem::take(&mut self.held);
        held.into_iter()
            .filter_map(|notification| self.check(notification))
            .collect()
    }

    /// What to forward to the engine now for `notification`, which took `bytes` of JSON.
    pub(super) fn admit(
        &mut self,
        notification: PluginNotification,
        bytes: usize,
    ) -> Option<PluginNotification> {
        if self.is_open() {
            return self.check(notification);
        }
        if bytes > MAX_HELD_BYTES - self.held_bytes {
            self.log_refusal(
                notification.method(),
                None,
                "dropping a push: too much was pushed before the handshake",
            );
            return None;
        }
        self.held_bytes += bytes;
        self.held.push(notification);
        None
    }

    /// `notification` without what is not about the plugin's own agent; `None` if that is all
    /// of it. Fills in the `agent_id`s left empty.
    fn check(&mut self, mut notification: PluginNotification) -> Option<PluginNotification> {
        let mut ids = OwnId {
            own: self.own_id.as_deref()?,
            foreign: None,
        };
        let passes = match &mut notification {
            PluginNotification::SessionUpsert { session } => ids.owns(&mut session.agent_id),
            PluginNotification::SessionRemove { agent_id, .. } => ids.owns(agent_id),
            PluginNotification::SessionsSnapshot { agent_id, sessions } => {
                let passes = ids.owns(agent_id);
                if passes {
                    sessions.retain_mut(|session| ids.owns(&mut session.agent_id));
                }
                passes
            }
            PluginNotification::LinksSnapshot { agent_id, links } => {
                let passes = ids.owns(agent_id);
                if passes {
                    links.retain_mut(|link| ids.owns_an_end_of(link));
                }
                passes
            }
            PluginNotification::ConversationSnapshot { conversation } => {
                ids.owns(&mut conversation.agent_id)
            }
            // A kind of push added to the protocol passes only once it is checked here.
            _ => false,
        };
        let foreign = ids.foreign;
        if foreign.is_some() || !passes {
            self.log_refusal(
                notification.method(),
                foreign.as_deref(),
                "dropping a push, or part of one, that is not about the plugin's own agent",
            );
        }
        passes.then_some(notification)
    }

    /// Logs one refused notification, as a warning only now and then: a plugin can push
    /// thousands per second.
    fn log_refusal(&mut self, method: &str, claimed: Option<&str>, message: &str) {
        self.refused += 1;
        let (plugin, own, refused) = (&self.label, self.own_id.as_deref(), self.refused);
        let claimed = claimed.map(loggable);
        if is_worth_a_warning(refused) {
            warn!(plugin, method, own, claimed, refused, "{message}");
        } else {
            debug!(plugin, method, own, claimed, refused, "{message}");
        }
    }
}

/// Compares the ids in one notification with the plugin's own.
struct OwnId<'a> {
    own: &'a str,
    /// The first other id that was found where the plugin's own belongs.
    foreign: Option<String>,
}

impl OwnId<'_> {
    /// Whether `agent_id` is the plugin's own. Replaces an empty one with it.
    fn owns(&mut self, agent_id: &mut String) -> bool {
        fill_in(agent_id, self.own);
        let owns = agent_id == self.own;
        if !owns {
            self.foreign.get_or_insert_with(|| agent_id.clone());
        }
        owns
    }

    /// Whether at least one end of `link` is a session of the plugin's own agent.
    fn owns_an_end_of(&mut self, link: &mut SessionLink) -> bool {
        fill_in(&mut link.source.agent_id, self.own);
        fill_in(&mut link.target.agent_id, self.own);
        link.target.agent_id == self.own || self.owns(&mut link.source.agent_id)
    }
}

fn fill_in(agent_id: &mut String, own: &str) {
    if agent_id.is_empty() {
        agent_id.push_str(own);
    }
}

/// Whether the `refused`-th refusal of a plugin is logged as a warning: the first one, and then
/// each time their number has doubled.
fn is_worth_a_warning(refused: u64) -> bool {
    refused.is_power_of_two()
}

/// `agent_id` as shown in a log line: on one line, without control codes, and cut short.
fn loggable(agent_id: &str) -> String {
    let start = match agent_id.char_indices().nth(LOGGED_ID_CHARS) {
        Some((end, _)) => format!("{}…", &agent_id[..end]),
        None => agent_id.to_string(),
    };
    clean_line(&start).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{endpoint, session};
    use panoptes_dash_protocol::{
        LinkDirection, SessionConversation, SessionEndpoint, SessionSnapshot,
    };
    use rstest::rstest;

    const OWN: &str = "mine";
    const OTHER: &str = "claude-code";

    fn open_gate() -> PushGate {
        let mut gate = PushGate::new("plugin".into());
        assert_eq!(gate.open(OWN.into()), []);
        gate
    }

    fn upsert(agent_id: &str) -> PluginNotification {
        PluginNotification::SessionUpsert {
            session: SessionSnapshot {
                agent_display_name: "Agent".into(),
                ..session(agent_id, "s1").build()
            },
        }
    }

    fn remove(agent_id: &str) -> PluginNotification {
        PluginNotification::SessionRemove {
            agent_id: agent_id.into(),
            session_id: "s1".into(),
        }
    }

    fn sessions(agent_id: &str, sessions: Vec<SessionSnapshot>) -> PluginNotification {
        PluginNotification::SessionsSnapshot {
            agent_id: agent_id.into(),
            sessions,
        }
    }

    fn own_sessions(agent_id: &str) -> PluginNotification {
        sessions(agent_id, vec![session(OWN, "s1").build()])
    }

    fn links(agent_id: &str, links: Vec<SessionLink>) -> PluginNotification {
        PluginNotification::LinksSnapshot {
            agent_id: agent_id.into(),
            links,
        }
    }

    fn own_links(agent_id: &str) -> PluginNotification {
        links(agent_id, vec![link(endpoint(OWN, "a"), endpoint(OWN, "b"))])
    }

    fn link(source: SessionEndpoint, target: SessionEndpoint) -> SessionLink {
        SessionLink {
            source,
            target,
            direction: LinkDirection::SourceToTarget,
            message_count: 1,
            last_message_summary: None,
            last_activity_ms: 1,
        }
    }

    fn conversation(agent_id: &str) -> PluginNotification {
        PluginNotification::ConversationSnapshot {
            conversation: SessionConversation {
                agent_id: agent_id.into(),
                session_id: "s1".into(),
                messages: Vec::new(),
            },
        }
    }

    #[rstest]
    #[case::session_upsert(upsert)]
    #[case::session_remove(remove)]
    #[case::sessions_snapshot(own_sessions)]
    #[case::links_snapshot(own_links)]
    #[case::conversation_snapshot(conversation)]
    fn a_push_passes_only_for_the_plugins_own_agent(#[case] push: fn(&str) -> PluginNotification) {
        let mut gate = open_gate();
        assert_eq!(gate.admit(push(OWN), 1), Some(push(OWN)));
        assert_eq!(gate.admit(push(""), 1), Some(push(OWN)), "empty id");
        assert_eq!(gate.admit(push(OTHER), 1), None);
        assert_eq!(gate.admit(push("MINE"), 1), None, "ids are case-sensitive");
        assert_eq!(gate.admit(push("mine "), 1), None);
    }

    #[test]
    fn foreign_sessions_are_left_out_of_a_snapshot() {
        let mut gate = open_gate();
        let pushed = vec![
            session(OWN, "s1").build(),
            session(OTHER, "s2").build(),
            session("", "s3").build(),
        ];
        let own = vec![
            session(OWN, "s1").build(),
            SessionSnapshot {
                agent_id: OWN.into(),
                ..session("", "s3").build()
            },
        ];
        assert_eq!(
            gate.admit(sessions(OWN, pushed), 1),
            Some(sessions(OWN, own))
        );
    }

    #[test]
    fn a_link_needs_one_end_in_the_plugins_own_agent() {
        let mut gate = open_gate();
        let (mine, other) = (endpoint(OWN, "a"), endpoint(OTHER, "b"));
        let sent = link(mine.clone(), other.clone());
        let received = link(other.clone(), mine.clone());
        let unnamed = link(endpoint("", "a"), other.clone());
        let foreign = link(other, endpoint("another-plugin", "c"));
        let pushed = vec![sent.clone(), foreign, received.clone(), unnamed];
        assert_eq!(
            gate.admit(links(OWN, pushed), 1),
            Some(links(OWN, vec![sent.clone(), received, sent]))
        );
    }

    #[test]
    fn early_pushes_are_held_and_checked_when_the_id_is_known() {
        let mut gate = PushGate::new("plugin".into());
        for push in [upsert(OWN), remove(OTHER), conversation(""), remove(OWN)] {
            assert_eq!(gate.admit(push, 1), None);
        }
        assert!(!gate.is_open());
        assert_eq!(
            gate.open(OWN.into()),
            [upsert(OWN), conversation(OWN), remove(OWN)]
        );
        assert!(gate.is_open());
    }

    #[test]
    fn early_pushes_beyond_the_limit_are_dropped() {
        let mut gate = PushGate::new("plugin".into());
        assert_eq!(gate.admit(upsert(OWN), MAX_HELD_BYTES - 10), None);
        assert_eq!(gate.admit(conversation(OWN), 11), None);
        assert_eq!(gate.admit(remove(OWN), 10), None);
        assert_eq!(gate.admit(remove(OWN), 1), None);
        assert_eq!(gate.open(OWN.into()), [upsert(OWN), remove(OWN)]);
    }

    #[test]
    fn a_noisy_plugin_is_warned_about_ever_less_often() {
        let warned: Vec<u64> = (1..=1_000_000).filter(|&n| is_worth_a_warning(n)).collect();
        assert_eq!(warned[..5], [1, 2, 4, 8, 16]);
        assert_eq!(warned.len(), 20);
    }

    #[test]
    fn a_logged_id_is_short_and_has_no_control_codes() {
        assert_eq!(loggable("claude-code"), "claude-code");
        assert_eq!(loggable("a\u{1b}[31mb\n"), "ab ");
        let long = loggable(&"é".repeat(10_000));
        assert_eq!(long.chars().count(), LOGGED_ID_CHARS + 1);
    }
}
