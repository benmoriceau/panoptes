//! Merging of the communication links reported by polling adapters and push notifications.

use panoptes_dash_protocol::{LinkDirection, SessionEndpoint, SessionLink, SessionSnapshot};
use std::collections::HashMap;

/// Unordered pair of endpoints, smallest first: both directions of a link share one key.
type PairKey = (SessionEndpoint, SessionEndpoint);

/// One merged link plus the data needed to merge further links into it order-independently.
struct MergedLink {
    link: SessionLink,
    /// `(last_activity_ms, summary)` of the most recent contributing link that had a summary.
    latest_summary: Option<(u64, String)>,
}

impl MergedLink {
    fn new(link: SessionLink) -> Self {
        let latest_summary = link
            .last_message_summary
            .clone()
            .map(|s| (link.last_activity_ms, s));
        Self {
            link,
            latest_summary,
        }
    }

    fn absorb(&mut self, other: SessionLink) {
        let same_direction = self.link.source == other.source && self.link.target == other.target;
        if !same_direction
            || self.link.direction == LinkDirection::Bidirectional
            || other.direction == LinkDirection::Bidirectional
        {
            self.link.direction = LinkDirection::Bidirectional;
        }
        self.link.message_count = self.link.message_count.max(other.message_count);
        self.link.last_activity_ms = self.link.last_activity_ms.max(other.last_activity_ms);
        if let Some(summary) = other.last_message_summary {
            let candidate = (other.last_activity_ms, summary);
            if self
                .latest_summary
                .as_ref()
                .is_none_or(|cur| candidate > *cur)
            {
                self.latest_summary = Some(candidate);
            }
        }
    }

    fn finish(self, (low, high): PairKey) -> SessionLink {
        let mut link = self.link;
        if link.direction == LinkDirection::Bidirectional {
            // A bidirectional link has no meaningful source: normalise it so the result does
            // not depend on which raw link was seen first.
            link.source = low;
            link.target = high;
        }
        link.last_message_summary = self.latest_summary.map(|(_, summary)| summary);
        link
    }
}

/// Merges raw links into at most one link per session pair.
///
/// Links that loop on one session or reference an unknown session are dropped; a link with an
/// [`LinkDirection::Unknown`] direction counts as bidirectional. Links for the same pair merge
/// into one: opposite or bidirectional directions become bidirectional, the
/// message count and activity time are the maxima, and the summary is the one of the most
/// recent link that carried a summary. The result is sorted by activity (most recent first)
/// and does not depend on the order of `raw_links`.
pub(super) fn merge_valid_links<I>(
    raw_links: I,
    sessions: &HashMap<SessionEndpoint, SessionSnapshot>,
) -> Vec<SessionLink>
where
    I: IntoIterator<Item = SessionLink>,
{
    let mut merged: HashMap<PairKey, MergedLink> = HashMap::new();

    for mut link in raw_links {
        if link.direction == LinkDirection::Unknown {
            // Communication was observed, but in a direction this version cannot interpret.
            link.direction = LinkDirection::Bidirectional;
        }
        if link.source == link.target
            || !sessions.contains_key(&link.source)
            || !sessions.contains_key(&link.target)
        {
            continue;
        }
        let key = if link.source <= link.target {
            (link.source.clone(), link.target.clone())
        } else {
            (link.target.clone(), link.source.clone())
        };
        match merged.get_mut(&key) {
            Some(existing) => existing.absorb(link),
            None => {
                merged.insert(key, MergedLink::new(link));
            }
        }
    }

    let mut out: Vec<SessionLink> = merged
        .into_iter()
        .map(|(key, merged)| merged.finish(key))
        .collect();
    out.sort_by(|a, b| {
        b.last_activity_ms
            .cmp(&a.last_activity_ms)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.target.cmp(&b.target))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{endpoint, link, session};
    use LinkDirection::{Bidirectional, SourceToTarget};
    use proptest::prelude::*;

    fn known(ids: &[&str]) -> HashMap<SessionEndpoint, SessionSnapshot> {
        ids.iter()
            .map(|id| (endpoint("ag", id), session("ag", id).build()))
            .collect()
    }

    #[test]
    fn drops_self_loops() {
        let merged = merge_valid_links(
            [link("ag", "a", "a", Bidirectional).build()],
            &known(&["a"]),
        );
        assert!(merged.is_empty());
    }

    #[test]
    fn drops_links_to_unknown_sessions() {
        let merged = merge_valid_links(
            [link("ag", "a", "missing", SourceToTarget).build()],
            &known(&["a"]),
        );
        assert!(merged.is_empty());
    }

    #[test]
    fn opposite_directions_merge_into_one_bidirectional_link() {
        let merged = merge_valid_links(
            [
                link("ag", "a", "b", SourceToTarget)
                    .count(2)
                    .at(200)
                    .summary("first")
                    .build(),
                link("ag", "b", "a", SourceToTarget)
                    .count(4)
                    .at(300)
                    .build(),
            ],
            &known(&["a", "b"]),
        );
        assert_eq!(merged.len(), 1);
        let ab = &merged[0];
        assert_eq!(ab.source, endpoint("ag", "a"));
        assert_eq!(ab.target, endpoint("ag", "b"));
        assert_eq!(ab.direction, Bidirectional);
        assert_eq!(ab.message_count, 4);
        assert_eq!(ab.last_activity_ms, 300);
        // The newer link had no summary, so the older one's is kept.
        assert_eq!(ab.last_message_summary.as_deref(), Some("first"));
    }

    #[test]
    fn same_direction_links_keep_their_direction() {
        let merged = merge_valid_links(
            [
                link("ag", "b", "a", SourceToTarget).at(100).build(),
                link("ag", "b", "a", SourceToTarget).at(200).build(),
            ],
            &known(&["a", "b"]),
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].direction, SourceToTarget);
        assert_eq!(merged[0].source, endpoint("ag", "b"));
        assert_eq!(merged[0].target, endpoint("ag", "a"));
    }

    #[test]
    fn a_bidirectional_link_upgrades_the_pair_and_newest_summary_wins() {
        let merged = merge_valid_links(
            [
                link("ag", "b", "c", SourceToTarget)
                    .count(1)
                    .at(100)
                    .summary("old")
                    .build(),
                link("ag", "b", "c", Bidirectional)
                    .count(3)
                    .at(250)
                    .summary("newer")
                    .build(),
            ],
            &known(&["b", "c"]),
        );
        assert_eq!(merged[0].direction, Bidirectional);
        assert_eq!(merged[0].message_count, 3);
        assert_eq!(merged[0].last_message_summary.as_deref(), Some("newer"));
    }

    #[test]
    fn a_link_of_unknown_direction_is_shown_as_bidirectional() {
        let merged = merge_valid_links(
            [link("ag", "b", "a", LinkDirection::Unknown).build()],
            &known(&["a", "b"]),
        );
        assert_eq!(merged[0].direction, Bidirectional);
        assert_eq!(merged[0].source, endpoint("ag", "a"));
    }

    #[test]
    fn output_is_sorted_by_most_recent_activity() {
        let merged = merge_valid_links(
            [
                link("ag", "b", "c", SourceToTarget).at(250).build(),
                link("ag", "a", "b", SourceToTarget).at(300).build(),
            ],
            &known(&["a", "b", "c"]),
        );
        let order: Vec<u64> = merged.iter().map(|l| l.last_activity_ms).collect();
        assert_eq!(order, vec![300, 250]);
    }

    fn arb_link() -> impl Strategy<Value = SessionLink> {
        let id = prop::sample::select(vec!["a", "b", "c", "d"]);
        let summary = prop::option::of(prop::sample::select(vec!["x", "y", "z"]));
        let direction =
            prop::sample::select(vec![Bidirectional, SourceToTarget, LinkDirection::Unknown]);
        (id.clone(), id, direction, 0usize..5, 0u64..4, summary).prop_map(
            |(src, dst, direction, count, at, summary)| {
                let mut builder = link("ag", src, dst, direction).count(count).at(at);
                if let Some(summary) = summary {
                    builder = builder.summary(summary);
                }
                builder.build()
            },
        )
    }

    proptest! {
        #[test]
        fn merge_is_independent_of_input_order(
            (links, shuffled) in prop::collection::vec(arb_link(), 0..12)
                .prop_flat_map(|links| (Just(links.clone()), Just(links).prop_shuffle()))
        ) {
            let sessions = known(&["a", "b", "c", "d"]);
            prop_assert_eq!(
                merge_valid_links(links, &sessions),
                merge_valid_links(shuffled, &sessions)
            );
        }
    }
}
