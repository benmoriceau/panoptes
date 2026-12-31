//! The tab bar: `All`, `Ungrouped`, then one tab per user tab group.

use super::ViewOptions;
use crate::factories::FactoryStore;
use crate::tab_groups::TabGroupStore;
use panoptes_dash_protocol::{DashboardState, SessionEndpoint, SessionStatus};
use std::collections::HashSet;

/// The tab whose tiles are shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveTab {
    /// Every session.
    All,
    /// Sessions not assigned to any tab group.
    Ungrouped,
    /// Sessions assigned to the named tab group.
    TabGroup(String),
}

impl ActiveTab {
    /// Tab title.
    pub fn label(&self) -> &str {
        match self {
            ActiveTab::All => "All",
            ActiveTab::Ungrouped => "Ungrouped",
            ActiveTab::TabGroup(name) => name.as_str(),
        }
    }

    /// Whether a session assigned to tab group `assigned` (if any) belongs on this tab.
    pub fn contains(&self, assigned: Option<&str>) -> bool {
        match self {
            ActiveTab::All => true,
            ActiveTab::Ungrouped => assigned.is_none(),
            ActiveTab::TabGroup(name) => assigned == Some(name.as_str()),
        }
    }

    /// Whether the tab still exists (its tab group may have been deleted).
    pub fn exists_in(&self, tab_groups: &TabGroupStore) -> bool {
        match self {
            ActiveTab::TabGroup(name) => tab_groups.contains_group(name),
            ActiveTab::All | ActiveTab::Ungrouped => true,
        }
    }
}

/// A tab with the number of matching sessions on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSummary {
    /// The tab.
    pub tab: ActiveTab,
    /// Sessions passing the status filters on this tab.
    pub count: usize,
    /// Whether one of them is waiting for input.
    pub has_waiting: bool,
    /// Whether this tab represents a Factory group.
    pub is_factory: bool,
}

/// Tabs in display order.
pub fn tabs(tab_groups: &TabGroupStore) -> Vec<ActiveTab> {
    let mut out = Vec::with_capacity(2 + tab_groups.groups().len());
    out.push(ActiveTab::All);
    out.push(ActiveTab::Ungrouped);
    out.extend(tab_groups.groups().iter().cloned().map(ActiveTab::TabGroup));
    out
}

/// Index of `active` in [`tabs`] (`0` if it no longer exists).
pub fn tab_index(tab_groups: &TabGroupStore, active: &ActiveTab) -> usize {
    tabs(tab_groups)
        .iter()
        .position(|t| t == active)
        .unwrap_or(0)
}

/// The tab after `active` (`forward`) or before it, wrapping around.
pub fn neighbour_tab(tab_groups: &TabGroupStore, active: &ActiveTab, forward: bool) -> ActiveTab {
    let all = tabs(tab_groups);
    let current = tab_index(tab_groups, active);
    let next = if forward {
        (current + 1) % all.len()
    } else {
        current.checked_sub(1).unwrap_or(all.len() - 1)
    };
    all[next].clone()
}

/// The tab with the given one-based number, if it exists.
pub fn numbered_tab(tab_groups: &TabGroupStore, one_based: usize) -> Option<ActiveTab> {
    let index = one_based.checked_sub(1)?;
    tabs(tab_groups).get(index).cloned()
}

/// Per-tab counts of the sessions passing the status and scope filters.
pub fn tab_summaries(
    state: &DashboardState,
    view: &ViewOptions,
    tab_groups: &TabGroupStore,
    factories: &FactoryStore,
    app_created: &HashSet<SessionEndpoint>,
) -> Vec<TabSummary> {
    let matching: Vec<_> = state
        .sessions
        .iter()
        .filter(|s| view.passes(s, app_created))
        .collect();
    tabs(tab_groups)
        .into_iter()
        .map(|tab| {
            let (count, has_waiting) = matching
                .iter()
                .filter(|s| tab.contains(tab_groups.group_for(&s.agent_id, &s.session_id)))
                .fold((0, false), |(n, waiting), s| {
                    (n + 1, waiting || s.status == SessionStatus::WaitingForInput)
                });
            let is_factory =
                matches!(&tab, ActiveTab::TabGroup(name) if factories.is_factory(name));
            TabSummary {
                tab,
                count,
                has_waiting,
                is_factory,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{AGENT_ID, WAITING_ID, WORKING_ID, sample_dashboard};
    use rstest::rstest;

    fn grouped() -> TabGroupStore {
        let mut tab_groups = TabGroupStore::new_in_memory();
        tab_groups.create_group("Frontend").unwrap();
        tab_groups.create_group("Backend").unwrap();
        tab_groups
            .assign_session(AGENT_ID, WAITING_ID, Some("Frontend"))
            .unwrap();
        tab_groups
            .assign_session(AGENT_ID, WORKING_ID, Some("Backend"))
            .unwrap();
        tab_groups
    }

    #[rstest]
    #[case::all(ActiveTab::All, None, true)]
    #[case::all_grouped(ActiveTab::All, Some("x"), true)]
    #[case::ungrouped(ActiveTab::Ungrouped, None, true)]
    #[case::ungrouped_grouped(ActiveTab::Ungrouped, Some("x"), false)]
    #[case::group_match(ActiveTab::TabGroup("x".into()), Some("x"), true)]
    #[case::group_other(ActiveTab::TabGroup("x".into()), Some("y"), false)]
    #[case::group_none(ActiveTab::TabGroup("x".into()), None, false)]
    fn tab_membership(#[case] tab: ActiveTab, #[case] group: Option<&str>, #[case] expected: bool) {
        assert_eq!(tab.contains(group), expected);
    }

    #[test]
    fn tabs_list_all_ungrouped_then_tab_groups() {
        let labels: Vec<String> = tabs(&grouped())
            .iter()
            .map(|t| t.label().to_string())
            .collect();
        assert_eq!(labels, ["All", "Ungrouped", "Frontend", "Backend"]);
    }

    #[test]
    fn neighbours_wrap_around() {
        let groups = grouped();
        assert_eq!(
            neighbour_tab(&groups, &ActiveTab::All, false),
            ActiveTab::TabGroup("Backend".into())
        );
        assert_eq!(
            neighbour_tab(&groups, &ActiveTab::TabGroup("Backend".into()), true),
            ActiveTab::All
        );
    }

    #[rstest]
    #[case::zero(0, None)]
    #[case::third(3, Some(ActiveTab::TabGroup("Frontend".into())))]
    #[case::out_of_range(9, None)]
    fn tab_numbers(#[case] number: usize, #[case] expected: Option<ActiveTab>) {
        assert_eq!(numbered_tab(&grouped(), number), expected);
    }

    #[test]
    fn deleted_tab_group_no_longer_exists() {
        let mut groups = grouped();
        let tab = ActiveTab::TabGroup("Backend".into());
        assert!(tab.exists_in(&groups));
        groups.delete_group("Backend").unwrap();
        assert!(!tab.exists_in(&groups));
        assert_eq!(tab_index(&groups, &tab), 0);
    }

    #[test]
    fn summaries_count_sessions_and_waiting_per_tab() {
        let summaries = tab_summaries(
            &sample_dashboard(),
            &ViewOptions::default(),
            &grouped(),
            &FactoryStore::new_in_memory(),
            &HashSet::new(),
        );
        let counts: Vec<(usize, bool)> =
            summaries.iter().map(|s| (s.count, s.has_waiting)).collect();
        assert_eq!(counts, [(4, true), (2, false), (1, true), (1, false)]);
    }

    #[test]
    fn summaries_respect_status_filters() {
        let view = ViewOptions {
            hide_closed: true,
            ..ViewOptions::default()
        };
        assert_eq!(
            tab_summaries(
                &sample_dashboard(),
                &view,
                &grouped(),
                &FactoryStore::new_in_memory(),
                &HashSet::new()
            )[1]
            .count,
            1
        );
    }

    #[test]
    fn summaries_respect_app_created_only_mode() {
        let view = ViewOptions {
            app_created_only: true,
            ..ViewOptions::default()
        };
        let app_created = HashSet::from([SessionEndpoint {
            agent_id: AGENT_ID.into(),
            session_id: WAITING_ID.into(),
        }]);
        let counts: Vec<(usize, bool)> = tab_summaries(
            &sample_dashboard(),
            &view,
            &grouped(),
            &FactoryStore::new_in_memory(),
            &app_created,
        )
        .iter()
        .map(|s| (s.count, s.has_waiting))
        .collect();
        assert_eq!(counts, [(1, true), (0, false), (1, true), (0, false)]);
    }
}
