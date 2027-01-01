//! Finds the sessions that `panoptes factory start` launched and saves which Unit each one is.

use crate::changes::SharedStore;
use crate::factories::FactoryStore;
use crate::pending::PendingAttachments;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use panoptes_dash_core::clock::now_ms;
use panoptes_dash_core::engine::DashboardEngine;
use panoptes_dash_core::state_file::StateFileError;
use panoptes_dash_protocol::SessionEndpoint;
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::{Instant, sleep};

/// How long the command waits for launched sessions to appear.
pub const ATTACH_TIMEOUT: Duration = Duration::from_secs(30);

const POLL_PAUSE: Duration = Duration::from_millis(500);

/// The saved files a found session is recorded in.
pub struct SavedState {
    pub factories: FactoryStore,
    pub groups: TabGroupStore,
    pub titles: SessionTitleStore,
}

impl SavedState {
    /// What is saved now, or `None` if a file is damaged: saving would then replace it.
    pub fn load() -> Option<Self> {
        let (factories, factories_error) = FactoryStore::load_default();
        let (groups, groups_error) = TabGroupStore::load_default();
        let (titles, titles_error) = SessionTitleStore::load_default();
        let damaged = factories_error.or(groups_error).or(titles_error).is_some();
        (!damaged).then_some(Self {
            factories,
            groups,
            titles,
        })
    }
}

/// Polls until every launch in `pending` has its session, or [`ATTACH_TIMEOUT`] has passed.
/// Returns the sessions found, by launch ticket.
///
/// `load` runs again for each poll, so a change saved by a dashboard meanwhile is kept.
///
/// # Errors
/// If a file cannot be saved.
pub async fn attach_launched(
    engine: &mut DashboardEngine,
    mut pending: PendingAttachments,
    load: impl Fn() -> Option<SavedState>,
) -> Result<Vec<(u64, SessionEndpoint)>, StateFileError> {
    let deadline = Instant::now() + ATTACH_TIMEOUT;
    let mut taken = HashSet::new();
    let mut attached = Vec::new();
    while !pending.is_empty() && Instant::now() < deadline {
        let sessions = engine.tick_once().await.sessions;
        if let Some(mut saved) = load() {
            let found = pending.apply_discovered(
                &sessions,
                &mut saved.groups,
                &saved.factories,
                &mut taken,
                now_ms(),
            );
            let recorded = found.record(&mut saved.factories, &mut saved.titles);
            if found.assigned_any {
                saved.groups.save()?;
            }
            if recorded.factories {
                saved.factories.save()?;
            }
            if recorded.titles {
                saved.titles.save()?;
            }
            attached.extend(found.matched);
        }
        if !pending.is_empty() {
            sleep(POLL_PAUSE).await;
        }
    }
    Ok(attached)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pending::PendingAttachment;
    use panoptes_dash_core::adapter::{AdapterRegistry, ModelChoice, PollContext};

    #[tokio::test(start_paused = true)]
    async fn waiting_for_a_session_that_never_appears_ends() {
        let mut engine = DashboardEngine::new(
            AdapterRegistry::new(),
            PollContext::default(),
            Duration::from_secs(60),
        );
        let mut pending = PendingAttachments::default();
        pending.push(PendingAttachment {
            ticket: 1,
            agent_id: "ag".into(),
            group: None,
            cwd: None,
            resolved_cwd: None,
            factory_model: ModelChoice::default(),
            known: HashSet::new(),
            created_ms: now_ms(),
            is_control_plane: false,
            launch_name: Some("Acme: API".into()),
            expected_title: Some("API".into()),
            factory_unit: None,
        });
        let in_memory = || {
            Some(SavedState {
                factories: FactoryStore::new_in_memory(),
                groups: TabGroupStore::new_in_memory(),
                titles: SessionTitleStore::new_in_memory(),
            })
        };

        let started = Instant::now();
        let attached = attach_launched(&mut engine, pending, in_memory).await;
        assert_eq!(attached.unwrap(), []);
        assert!(started.elapsed() >= ATTACH_TIMEOUT);
    }
}
