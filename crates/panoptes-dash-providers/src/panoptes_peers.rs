//! Shared panoptes-protocol peer link reconstruction used by every built-in provider.
//!
//! Only messages transmitted through the `panoptes` protocol count as peer links:
//! - confirmed outbound `panoptes send` shell invocations (`PanoptesOutbound`);
//! - inbound `[Panoptes Peer from <agent_id>/<session_id>]` envelopes (`PanoptesInbound`).
//!
//! Agent-specific peer messaging transports (such as Claude Code `SendMessage` / `/tmp/cc-socks`
//! or Antigravity `send_message` / `parent_conversation_id`) are deliberately ignored.

use panoptes_dash_core::provider_support::text::normalize_whitespace;
use panoptes_dash_protocol::{LinkDirection, SessionEndpoint, SessionLink};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashSet};
use std::hash::{Hash, Hasher};

/// Hash of a whitespace-normalized message body. Only compared within one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct BodyHash(u64);

impl BodyHash {
    /// Hashes `body` after collapsing runs of whitespace, so formatting differences between the
    /// sender's and receiver's copies deduplicate cleanly.
    pub(crate) fn of(body: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        normalize_whitespace(body).hash(&mut hasher);
        Self(hasher.finish())
    }
}

/// A confirmed outbound `panoptes send` shell invocation observed in a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PanoptesOutbound {
    /// Target session ID or unique prefix passed to `panoptes send`.
    pub target_query: String,
    /// Optional concise summary (first non-blank line of the message).
    pub summary: Option<String>,
    /// Hash of the normalized message body.
    pub body_hash: BodyHash,
    /// Timestamp in milliseconds since the Unix epoch.
    pub ts_ms: u64,
}

/// An inbound `[Panoptes Peer from <agent_id>/<session_id>]` message observed in a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PanoptesInbound {
    /// Sender endpoint parsed from the canonical header.
    pub from: SessionEndpoint,
    /// Optional concise summary (first non-blank line of the body).
    pub summary: Option<String>,
    /// Hash of the normalized message body.
    pub body_hash: BodyHash,
    /// Timestamp in milliseconds since the Unix epoch.
    pub ts_ms: u64,
}

/// Panoptes-protocol peer activity collected for one session of a provider.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PanoptesPeerSession<'a> {
    /// Owning session ID (within the provider's `agent_id`).
    pub session_id: &'a str,
    /// Confirmed outbound `panoptes send` calls made by this session, each once.
    pub outbound: &'a [PanoptesOutbound],
    /// Inbound `[Panoptes Peer from ...]` messages received by this session, each once.
    pub inbound: &'a [PanoptesInbound],
}

/// A text sent from one session to another, once or several times.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DirectedMessage {
    source: SessionEndpoint,
    target: SessionEndpoint,
    body_hash: BodyHash,
}

/// How often a [`DirectedMessage`] is recorded, and when last.
#[derive(Debug, Default)]
struct MessageSighting {
    /// Times in the sender's transcript.
    sent: usize,
    /// Times in the receiver's transcript.
    received: usize,
    ts_ms: u64,
    summary: Option<String>,
}

impl MessageSighting {
    /// How many messages were sent. Each is recorded once in either transcript or in both, so
    /// adding the two up would count most of them twice. The larger number counts none twice,
    /// and all of them unless each transcript lacks some that the other has.
    fn count(&self) -> usize {
        self.sent.max(self.received)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct EndpointPair {
    low: SessionEndpoint,
    high: SessionEndpoint,
}

#[derive(Debug, Default)]
struct PairStats {
    low_to_high: usize,
    high_to_low: usize,
    last_activity_ms: u64,
    last_message_summary: Option<String>,
}

impl PairStats {
    fn into_link(self, pair: EndpointPair) -> SessionLink {
        let (source, target, direction) = match (self.low_to_high > 0, self.high_to_low > 0) {
            (true, true) => (pair.low, pair.high, LinkDirection::Bidirectional),
            (true, false) => (pair.low, pair.high, LinkDirection::SourceToTarget),
            _ => (pair.high, pair.low, LinkDirection::SourceToTarget),
        };
        SessionLink {
            source,
            target,
            direction,
            message_count: self.low_to_high.saturating_add(self.high_to_low),
            last_message_summary: self.last_message_summary,
            last_activity_ms: self.last_activity_ms,
        }
    }
}

/// Computes canonical [`SessionLink`]s from panoptes-protocol transcript evidence for one
/// provider (`agent_id`).
///
/// - Outbound `panoptes send` calls resolve exact IDs or unique prefixes among `sessions`.
/// - Inbound `[Panoptes Peer from <other_agent>/<other_id>]` messages preserve cross-agent
///   sender endpoints so the dashboard engine validates and merges them across providers.
/// - Same-agent messages whose sender/target is missing or equal to itself are ignored.
/// - Each message counts once even when observed in both transcripts, and a text sent several
///   times counts each time.
pub(crate) fn compute_links(
    agent_id: &str,
    sessions: &[PanoptesPeerSession<'_>],
) -> Vec<SessionLink> {
    let local_ids: HashSet<&str> = sessions.iter().map(|s| s.session_id).collect();
    let mut messages: BTreeMap<DirectedMessage, MessageSighting> = BTreeMap::new();

    let ep = |id: &str| SessionEndpoint {
        agent_id: agent_id.to_string(),
        session_id: id.to_string(),
    };

    for session in sessions {
        let source = ep(session.session_id);
        for send in session.outbound {
            let Some(target_id) = resolve_local_target(&send.target_query, &local_ids) else {
                continue;
            };
            if target_id == session.session_id {
                continue;
            }
            let target = ep(target_id);
            let sighting = messages
                .entry(DirectedMessage {
                    source: source.clone(),
                    target,
                    body_hash: send.body_hash,
                })
                .or_default();
            sighting.sent = sighting.sent.saturating_add(1);
            sighting.ts_ms = sighting.ts_ms.max(send.ts_ms);
            if send.summary.is_some() {
                sighting.summary.clone_from(&send.summary);
            }
        }
    }

    for session in sessions {
        let target = ep(session.session_id);
        for inbound in session.inbound {
            if inbound.from == target {
                continue;
            }
            if inbound.from.agent_id == agent_id
                && !local_ids.contains(inbound.from.session_id.as_str())
            {
                continue;
            }
            let sighting = messages
                .entry(DirectedMessage {
                    source: inbound.from.clone(),
                    target: target.clone(),
                    body_hash: inbound.body_hash,
                })
                .or_default();
            sighting.received = sighting.received.saturating_add(1);
            sighting.ts_ms = sighting.ts_ms.max(inbound.ts_ms);
            if sighting.summary.is_none() {
                sighting.summary.clone_from(&inbound.summary);
            }
        }
    }

    let mut pairs: BTreeMap<EndpointPair, PairStats> = BTreeMap::new();
    for (msg, sighting) in messages {
        let low_to_high = msg.source < msg.target;
        let pair = if low_to_high {
            EndpointPair {
                low: msg.source,
                high: msg.target,
            }
        } else {
            EndpointPair {
                low: msg.target,
                high: msg.source,
            }
        };
        let stats = pairs.entry(pair).or_default();
        let count = sighting.count();
        if low_to_high {
            stats.low_to_high = stats.low_to_high.saturating_add(count);
        } else {
            stats.high_to_low = stats.high_to_low.saturating_add(count);
        }
        if sighting.ts_ms >= stats.last_activity_ms {
            stats.last_activity_ms = sighting.ts_ms;
            if sighting.summary.is_some() {
                stats.last_message_summary = sighting.summary;
            }
        }
    }

    let mut links: Vec<SessionLink> = pairs
        .into_iter()
        .map(|(pair, stats)| stats.into_link(pair))
        .collect();
    links.sort_by(|a, b| {
        b.last_activity_ms
            .cmp(&a.last_activity_ms)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.target.cmp(&b.target))
    });
    links
}

fn resolve_local_target<'a>(query: &str, local_ids: &HashSet<&'a str>) -> Option<&'a str> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(&exact) = local_ids.get(trimmed) {
        return Some(exact);
    }
    let mut matches = local_ids
        .iter()
        .copied()
        .filter(|id| id.starts_with(trimmed));
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_protocol::peer::peer_message_summary;
    use proptest::prelude::*;
    use rstest::rstest;

    fn ep(agent: &str, id: &str) -> SessionEndpoint {
        SessionEndpoint {
            agent_id: agent.into(),
            session_id: id.into(),
        }
    }

    fn out(target: &str, body: &str, ts_ms: u64) -> PanoptesOutbound {
        PanoptesOutbound {
            target_query: target.into(),
            summary: peer_message_summary(body),
            body_hash: BodyHash::of(body),
            ts_ms,
        }
    }

    fn inbound(from_agent: &str, from_id: &str, body: &str, ts_ms: u64) -> PanoptesInbound {
        PanoptesInbound {
            from: ep(from_agent, from_id),
            summary: peer_message_summary(body),
            body_hash: BodyHash::of(body),
            ts_ms,
        }
    }

    #[test]
    fn deduplicates_message_seen_on_both_sides_and_upgrades_to_bidirectional() {
        let a_out = vec![out("bbbb-2222", "Hello peer", 10)];
        let a_in = vec![inbound("claude-code", "bbbb-2222", "Reply here", 25)];
        let b_out = vec![out("aaaa-1111", "Reply here", 20)];
        let b_in = vec![inbound("claude-code", "aaaa-1111", "Hello   peer\n", 12)];

        let links = compute_links(
            "claude-code",
            &[
                PanoptesPeerSession {
                    session_id: "aaaa-1111",
                    outbound: &a_out,
                    inbound: &a_in,
                },
                PanoptesPeerSession {
                    session_id: "bbbb-2222",
                    outbound: &b_out,
                    inbound: &b_in,
                },
            ],
        );

        assert_eq!(links.len(), 1);
        assert_eq!(links[0].direction, LinkDirection::Bidirectional);
        assert_eq!(links[0].message_count, 2);
        assert_eq!(links[0].last_activity_ms, 25);
        assert_eq!(links[0].last_message_summary.as_deref(), Some("Reply here"));
    }

    /// `Continue` sent again and again: each one counts, and the sender's and the receiver's
    /// record of one message count once.
    #[rstest]
    #[case::on_both_sides(3, 3, 3)]
    #[case::only_in_the_sender(3, 0, 3)]
    #[case::only_in_the_receiver(0, 3, 3)]
    #[case::one_not_in_the_receiver(3, 2, 3)]
    #[case::one_not_in_the_sender(2, 3, 3)]
    fn counts_every_message_with_the_same_text_once(
        #[case] sent: u64,
        #[case] received: u64,
        #[case] expected: usize,
    ) {
        let tx: Vec<_> = (0..sent).map(|i| out("rx", "Continue", i * 10)).collect();
        let rx: Vec<_> = (0..received)
            .map(|i| inbound("ag", "tx", "Continue", i * 10 + 1))
            .collect();

        let links = compute_links(
            "ag",
            &[
                PanoptesPeerSession {
                    session_id: "tx",
                    outbound: &tx,
                    inbound: &[],
                },
                PanoptesPeerSession {
                    session_id: "rx",
                    outbound: &[],
                    inbound: &rx,
                },
            ],
        );

        assert_eq!(links.len(), 1);
        assert_eq!(links[0].direction, LinkDirection::SourceToTarget);
        assert_eq!(links[0].message_count, expected);
    }

    #[test]
    fn resolves_unique_prefix_and_ignores_ambiguous_or_self_targets() {
        let a_out = vec![
            out("unique", "Valid", 10),
            out("dup", "Ambiguous", 20),
            out("sender-1", "Self", 30),
            out("missing", "Ghost", 40),
        ];
        let links = compute_links(
            "ag",
            &[
                PanoptesPeerSession {
                    session_id: "sender-1",
                    outbound: &a_out,
                    inbound: &[],
                },
                PanoptesPeerSession {
                    session_id: "unique-target",
                    outbound: &[],
                    inbound: &[],
                },
                PanoptesPeerSession {
                    session_id: "dup-1",
                    outbound: &[],
                    inbound: &[],
                },
                PanoptesPeerSession {
                    session_id: "dup-2",
                    outbound: &[],
                    inbound: &[],
                },
            ],
        );
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target.session_id, "unique-target");
    }

    #[test]
    fn preserves_cross_agent_inbound_links() {
        let rx = vec![inbound("antigravity", "agy-99", "From Antigravity", 77)];
        let links = compute_links(
            "claude-code",
            &[PanoptesPeerSession {
                session_id: "cc-1",
                outbound: &[],
                inbound: &rx,
            }],
        );
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].source, ep("antigravity", "agy-99"));
        assert_eq!(links[0].target, ep("claude-code", "cc-1"));
        assert_eq!(links[0].direction, LinkDirection::SourceToTarget);
        assert_eq!(links[0].message_count, 1);
        assert_eq!(
            links[0].last_message_summary.as_deref(),
            Some("From Antigravity")
        );
    }

    #[rstest]
    #[case::empty("", None)]
    #[case::exact("alpha-1", Some("alpha-1"))]
    #[case::unique_prefix("bet", Some("beta-2"))]
    #[case::ambiguous("alp", None)]
    fn target_prefix_resolution(#[case] query: &str, #[case] expected: Option<&str>) {
        let ids: HashSet<&str> = ["alpha-1", "alpha-2", "beta-2"].into_iter().collect();
        assert_eq!(resolve_local_target(query, &ids), expected);
    }

    proptest! {
        #[test]
        fn body_hash_collapses_whitespace(a in "\\PC*", b in "\\PC*") {
            let h1 = BodyHash::of(&format!("{a}   {b}"));
            let h2 = BodyHash::of(&format!("  {a}\n\t{b}  "));
            if !a.is_empty() && !b.is_empty() && !a.ends_with(char::is_whitespace) && !b.starts_with(char::is_whitespace) {
                prop_assert_eq!(h1, h2);
            }
        }
    }
}
