//! [`App`]: the factory list, starting factories and talking to their Manager.

use super::App;
use crate::factories::{
    DefaultFactoryBackend, FactoryBackend, FactoryBlueprint, FactoryError, FactoryLaunchSpec,
    FactoryStore, UnitSpec, next_factory_name,
};
use crate::pending::PendingAttachment;
use crate::tui::action::{Effect, FactoryRowAction};
use crate::tui::peers::short_peer_label;
use crate::tui::state::{
    ActiveTab, BlueprintFileMode, FactoryModalState, FactoryModalView, FactoryRow, Modal,
    NOTICE_LONG_MS, NOTICE_MS, NewFactoryState, factory_rows, find_session,
};
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::terminal::{ensure_sendable, sanitize_message};
use panoptes_dash_protocol::SessionEndpoint;
use std::path::PathBuf;

impl App {
    /// Opens the list of blueprints and factories, highlighting the factory whose tab is active.
    pub(super) fn open_factories(&mut self) {
        let active = self.active_factory_name();
        let selected_idx = self
            .list_row(|row| active.is_some_and(|name| row.is_factory(name)))
            .unwrap_or(0);
        self.modal = Modal::Factory(FactoryModalState::list(selected_idx));
    }

    /// Position in the list of the first row that `wanted` accepts.
    fn list_row(&self, wanted: impl Fn(&FactoryRow<'_>) -> bool) -> Option<usize> {
        factory_rows(&self.factories, &self.tab_groups)
            .iter()
            .position(wanted)
    }

    /// The row highlighted in the list, if that is open: whether it is a factory, and its name.
    pub(super) fn highlighted_factory_row(&self) -> Option<(bool, String)> {
        let Modal::Factory(FactoryModalState {
            view: FactoryModalView::List { selected_idx, .. },
        }) = &self.modal
        else {
            return None;
        };
        let rows = factory_rows(&self.factories, &self.tab_groups);
        Some(match rows.get(*selected_idx)? {
            FactoryRow::Blueprint(blueprint) => (false, blueprint.name.clone()),
            FactoryRow::Factory(factory, _) => (true, factory.group.clone()),
        })
    }

    /// Highlights the row again that [`Self::highlighted_factory_row`] returned. If it is gone,
    /// the first one, rather than whatever took its place.
    pub(super) fn highlight_factory_row(&mut self, row: Option<(bool, String)>) {
        let Some((is_factory, name)) = row else {
            return;
        };
        let found = self.list_row(|row| {
            if is_factory {
                row.is_factory(&name)
            } else {
                row.is_blueprint(&name)
            }
        });
        if let Modal::Factory(modal) = &mut self.modal
            && let FactoryModalView::List { selected_idx, .. } = &mut modal.view
        {
            *selected_idx = found.unwrap_or(0);
        }
    }

    /// Saves the blueprint in the editor and optionally starts it. Its factories keep their own
    /// definition.
    pub(super) fn save_factory_blueprint(&mut self, start_after: bool) -> Vec<Effect> {
        let Modal::Factory(FactoryModalState {
            view: FactoryModalView::BlueprintEditor(editor),
        }) = &mut self.modal
        else {
            return Vec::new();
        };
        let saved = match self
            .factories
            .save_blueprint(&editor.to_blueprint(), editor.original_name.as_deref())
        {
            Ok(saved) => saved,
            Err(err) => {
                editor.error = Some(err.to_string());
                return Vec::new();
            }
        };
        // The editor stays open if the start is refused, and may save again.
        editor.original_name = Some(saved.name.clone());
        let mut effects = vec![self.save_factories()];

        if start_after {
            effects.append(&mut self.start_blueprint(&saved.name));
        } else {
            let idx = self
                .list_row(|row| row.is_blueprint(&saved.name))
                .unwrap_or(0);
            self.modal = Modal::Factory(FactoryModalState::list(idx));
            let running = self.factories.running_from(&saved.name, &self.tab_groups);
            let notice = match running.count() {
                0 => format!("Saved factory blueprint '{}'", saved.name),
                1 => "Saved. 1 running factory keeps the version it started with.".into(),
                n => format!("Saved. {n} running factories keep the version they started with."),
            };
            self.inform(notice, NOTICE_MS);
        }
        effects
    }

    /// Adds a unit to a running factory only, from the unit editor.
    pub(super) fn add_factory_unit(&mut self, factory: &str, unit: &UnitSpec) -> Vec<Effect> {
        match self.factories.add_factory_unit(factory, unit) {
            Ok(title) => {
                self.modal = Modal::None;
                self.inform(
                    format!(
                        "Added '{title}' to '{factory}' only. Press F, then Enter, to start it."
                    ),
                    NOTICE_LONG_MS,
                );
                vec![self.save_factories()]
            }
            Err(err) => {
                if let Modal::Factory(modal) = &mut self.modal
                    && let FactoryModalView::UnitEditor { unit, .. } = &mut modal.view
                {
                    unit.error = Some(err.to_string());
                }
                Vec::new()
            }
        }
    }

    /// Deletes a saved factory blueprint (leaving any active instance untouched).
    pub(super) fn delete_factory_blueprint(&mut self, name: &str) -> Vec<Effect> {
        match self.factories.delete_blueprint(name) {
            Ok(deleted) => {
                let last = factory_rows(&self.factories, &self.tab_groups)
                    .len()
                    .saturating_sub(1);
                if let Modal::Factory(modal) = &mut self.modal
                    && let FactoryModalView::List { selected_idx, .. } = &mut modal.view
                {
                    *selected_idx = (*selected_idx).min(last);
                }
                self.inform(
                    format!("Deleted factory blueprint '{}'", deleted.name),
                    NOTICE_MS,
                );
                vec![self.save_factories()]
            }
            Err(err) => {
                self.warn(format!("Delete factory failed: {err}"), NOTICE_MS);
                Vec::new()
            }
        }
    }

    /// Starts a factory from the blueprint `name`: at once under its own name and folder, or
    /// through the dialog that asks for others if it has a factory or a tab has its name.
    pub(super) fn start_blueprint(&mut self, name: &str) -> Vec<Effect> {
        let Some(blueprint) = self.startable(name) else {
            return Vec::new();
        };
        let taken = |name: &str| self.tab_groups.canonical_group_name(name).is_some();
        if self
            .factories
            .running_from(name, &self.tab_groups)
            .next()
            .is_some()
            || taken(&blueprint.name)
        {
            let suggested = next_factory_name(&blueprint.name, taken);
            let back = match &self.modal {
                Modal::Factory(modal) => modal.view.clone(),
                _ => FactoryModalState::list(0).view,
            };
            let dialog = NewFactoryState::new(&blueprint, &suggested, back);
            self.modal = Modal::Factory(FactoryModalState {
                view: FactoryModalView::NewFactory(Box::new(dialog)),
            });
            return Vec::new();
        }
        let folder = blueprint.cwd.clone().unwrap_or_default();
        self.create_factory(name, &blueprint.name, &folder)
    }

    /// Starts the factory `name` in `folder` from the blueprint `blueprint`, with a tab of its
    /// own.
    pub(super) fn create_factory(
        &mut self,
        blueprint: &str,
        name: &str,
        folder: &str,
    ) -> Vec<Effect> {
        let Some(blueprint) = self.startable(blueprint) else {
            return Vec::new();
        };
        let checked = FactoryStore::validate_cwd(Some(folder)).map_err(|err| err.to_string());
        let created = checked.and_then(|folder| {
            let group = self.tab_groups.create_group(name);
            Ok((folder, group.map_err(|err| err.to_string())?))
        });
        let (folder, group) = match created {
            Ok(created) => created,
            Err(err) => {
                self.refuse_start(err);
                return Vec::new();
            }
        };
        let factory = self
            .factories
            .create_factory(&blueprint, &group, folder, self.now_ms);
        let mut effects = vec![self.save_tab_groups(), self.save_factories()];
        // A summary left by an earlier tab of this name would be shown as this factory's.
        self.group_summaries.remove_in_memory(&group);
        if let Some(dir) = self.group_summaries.persist_dir() {
            effects.push(Effect::DeleteGroupSummary {
                dir: dir.to_path_buf(),
                group,
            });
        }
        effects.extend(self.launch_missing(&factory));
        effects
    }

    /// Starts the sessions that the factory `name` is missing, from its own definition.
    pub(super) fn start_missing(&mut self, name: &str) -> Vec<Effect> {
        let Some(factory) = self.factories.definition(name) else {
            return Vec::new();
        };
        if let Err(err) = self.check_startable(&factory) {
            self.refuse_start(err);
            return Vec::new();
        }
        self.launch_missing(&factory)
    }

    /// The blueprint `name`, or `None` if it cannot be started, which the user is told.
    fn startable(&mut self, name: &str) -> Option<FactoryBlueprint> {
        let found = self.factories.blueprint(name).cloned();
        let checked = found
            .ok_or_else(|| format!("Factory blueprint '{name}' does not exist"))
            .and_then(|blueprint| {
                blueprint.check_models().map_err(|err| err.to_string())?;
                self.check_startable(&blueprint)?;
                Ok(blueprint)
            });
        checked.map_err(|err| self.refuse_start(err)).ok()
    }

    /// Whether `factory` has units and every agent it needs is registered and able to take part.
    fn check_startable(&self, factory: &FactoryBlueprint) -> Result<(), String> {
        if factory.units.is_empty() {
            let blueprint = factory.name.clone();
            return Err(FactoryError::NoUnits { blueprint }.to_string());
        }
        match factory.missing_agent(&self.state.providers) {
            Some(agent_id) => Err(format!(
                "Provider '{agent_id}' is not available, or cannot start sessions and receive messages"
            )),
            None => Ok(()),
        }
    }

    /// Tells the user why nothing was started, also in the dialog that is open.
    fn refuse_start(&mut self, err: String) {
        if let Modal::Factory(modal) = &mut self.modal {
            match &mut modal.view {
                FactoryModalView::BlueprintEditor(editor) => editor.error = Some(err.clone()),
                FactoryModalView::NewFactory(dialog) => dialog.error = Some(err.clone()),
                FactoryModalView::List { error, .. } => *error = Some(err.clone()),
                _ => {}
            }
        }
        self.warn(err, NOTICE_LONG_MS);
    }

    /// Launches the Manager of `factory` if none is open, and every unit without an open
    /// session. Closes the dialog and shows the factory's tab.
    fn launch_missing(&mut self, factory: &FactoryBlueprint) -> Vec<Effect> {
        let group = &factory.name;
        let backend = DefaultFactoryBackend;
        let manager = self.open_control_plane_for_group(group, None);
        let mut launches = Vec::new();
        if manager.is_none() {
            launches.push((None, backend.manager_launch(factory)));
        }
        for unit in &factory.units {
            let open = self
                .factories
                .open_unit_session(group, &unit.title, &self.state.sessions);
            if open.is_none() {
                match backend.unit_launch(factory, unit, manager.as_ref()) {
                    Ok(launch) => launches.push((Some(unit.title.clone()), launch)),
                    Err(err) => {
                        self.refuse_start(err.to_string());
                        return Vec::new();
                    }
                }
            }
        }

        self.modal = Modal::None;
        self.set_active_tab(ActiveTab::TabGroup(group.clone()));
        if launches.is_empty() {
            self.inform(format!("Factory '{group}' is already running"), NOTICE_MS);
            return Vec::new();
        }
        let starting = format!(
            "Starting factory '{group}' ({} session(s))…",
            launches.len()
        );
        let warnings = factory.subagent_warnings(&self.state.providers);
        if warnings.is_empty() {
            self.inform(starting, NOTICE_LONG_MS);
        } else {
            self.warn(
                format!("{starting} {}", warnings.join("; ")),
                NOTICE_LONG_MS,
            );
        }
        launches
            .into_iter()
            .map(|(unit, launch)| self.launch_member(group, unit, launch, manager.clone()))
            .collect()
    }

    /// Launches one session of the factory `group`, as `unit` or as its Manager.
    fn launch_member(
        &mut self,
        group: &str,
        unit: Option<String>,
        launch: FactoryLaunchSpec,
        manager: Option<SessionEndpoint>,
    ) -> Effect {
        let ticket = self.take_launch_ticket();
        let cwd = launch.params.cwd.clone();
        self.pending_attachments.push(PendingAttachment {
            ticket,
            agent_id: launch.agent_id.clone(),
            group: Some(group.to_string()),
            cwd: cwd.or_else(|| self.info.default_cwd.clone()),
            resolved_cwd: None,
            factory_model: launch.model_choice(),
            known: self.known_session_ids(&launch.agent_id),
            created_ms: self.now_ms,
            is_control_plane: unit.is_none(),
            launch_name: launch.params.title.clone(),
            expected_title: Some(launch.expected_title),
            factory_unit: unit,
        });
        Effect::StartSession {
            ticket,
            display_name: self.provider_display_name(&launch.agent_id),
            agent_id: launch.agent_id,
            params: launch.params,
            co_locate_with: manager,
        }
    }

    /// Says where a factory in the list is edited, deleted or exported.
    pub(super) fn explain_factory_row(&mut self, action: FactoryRowAction) {
        let text = match action {
            FactoryRowAction::Delete => "This is a running factory. To delete it, delete its tab.",
            FactoryRowAction::Edit => {
                "A running factory cannot be edited. Edit its blueprint for later ones."
            }
            FactoryRowAction::Export => "This is a running factory. Export its blueprint instead.",
        };
        self.warn(text, NOTICE_LONG_MS);
    }

    /// Starts exporting `blueprint` to `folder` in the background.
    pub(super) fn export_blueprint(&mut self, blueprint: &str, folder: &str) -> Vec<Effect> {
        let trimmed = folder.trim();
        if trimmed.is_empty() {
            self.set_blueprint_file_error("Export folder cannot be empty".into());
            return Vec::new();
        }
        let Some(bp) = self.factories.blueprint(blueprint).cloned() else {
            self.set_blueprint_file_error(
                FactoryError::UnknownBlueprint {
                    name: blueprint.to_string(),
                }
                .to_string(),
            );
            return Vec::new();
        };
        let ticket = self.take_transfer_ticket();
        self.set_blueprint_file_pending(Some(ticket));
        vec![Effect::ExportBlueprint {
            ticket,
            blueprint: Box::new(bp),
            folder: PathBuf::from(trimmed),
        }]
    }

    /// Starts reading a blueprint JSON file in the background for import.
    pub(super) fn import_blueprint_file(
        &mut self,
        file: &str,
        name: Option<String>,
    ) -> Vec<Effect> {
        let trimmed = file.trim();
        if trimmed.is_empty() {
            self.set_blueprint_file_error("Blueprint file path cannot be empty".into());
            return Vec::new();
        }
        let ticket = self.take_transfer_ticket();
        self.set_blueprint_file_pending(Some(ticket));
        vec![Effect::ReadBlueprint {
            ticket,
            file: PathBuf::from(trimmed),
            name,
        }]
    }

    /// Handles the completion of [`Effect::ExportBlueprint`]. Only closes or updates the export
    /// dialog if its pending ticket still matches `ticket`.
    pub(super) fn on_blueprint_exported(
        &mut self,
        ticket: u64,
        blueprint: &str,
        result: Result<PathBuf, String>,
    ) {
        let matches_open = matches!(
            &self.modal,
            Modal::Factory(FactoryModalState {
                view: FactoryModalView::BlueprintFile(dialog),
            }) if matches!(&dialog.mode, BlueprintFileMode::Export { .. })
                && dialog.pending_ticket == Some(ticket)
        );
        match result {
            Ok(path) => {
                if matches_open
                    && let Modal::Factory(modal) = &mut self.modal
                    && let FactoryModalView::BlueprintFile(dialog) = &modal.view
                {
                    modal.view = (*dialog.back).clone();
                }
                self.inform(
                    format!("Exported '{blueprint}' to {}", path.display()),
                    NOTICE_LONG_MS,
                );
            }
            Err(err) => {
                if matches_open {
                    self.set_blueprint_file_error(err.clone());
                }
                self.warn(err, NOTICE_LONG_MS);
            }
        }
    }

    /// Handles the completion of [`Effect::ReadBlueprint`]; drops the result if the user left
    /// or replaced the import dialog while the file was being read.
    pub(super) fn on_blueprint_read(
        &mut self,
        ticket: u64,
        name: Option<String>,
        result: Result<FactoryBlueprint, String>,
    ) -> Vec<Effect> {
        let still_waiting = matches!(
            &self.modal,
            Modal::Factory(FactoryModalState {
                view: FactoryModalView::BlueprintFile(dialog),
            }) if dialog.is_import() && dialog.pending_ticket == Some(ticket)
        );
        if !still_waiting {
            return Vec::new();
        }
        let blueprint = match result {
            Ok(bp) => bp,
            Err(err) => {
                self.set_blueprint_file_error(err);
                return Vec::new();
            }
        };
        let saved = match self.factories.import_blueprint(&blueprint, name.as_deref()) {
            Ok(saved) => saved,
            Err(err) => {
                self.set_blueprint_file_error(err.to_string());
                return Vec::new();
            }
        };
        let idx = self
            .list_row(|row| row.is_blueprint(&saved.name))
            .unwrap_or(0);
        self.modal = Modal::Factory(FactoryModalState::list(idx));
        self.inform(
            format!("Imported factory blueprint '{}'", saved.name),
            NOTICE_MS,
        );
        vec![self.save_factories()]
    }

    fn set_blueprint_file_pending(&mut self, ticket: Option<u64>) {
        if let Modal::Factory(modal) = &mut self.modal
            && let FactoryModalView::BlueprintFile(dialog) = &mut modal.view
        {
            dialog.pending_ticket = ticket;
            if ticket.is_some() {
                dialog.error = None;
            }
        }
    }

    fn set_blueprint_file_error(&mut self, error: String) {
        if let Modal::Factory(modal) = &mut self.modal
            && let FactoryModalView::BlueprintFile(dialog) = &mut modal.view
        {
            dialog.pending_ticket = None;
            dialog.error = Some(error);
        }
    }

    /// Sends the message typed in the Factory Manager input bar directly to the active factory's
    /// manager session.
    pub(super) fn submit_factory_message(&mut self) -> Vec<Effect> {
        let Some(factory_name) = self.active_factory_name().map(str::to_string) else {
            return Vec::new();
        };
        let Some(manager_ep) = self.manager_of(&factory_name).cloned() else {
            self.factory_input.error =
                Some("Factory Manager is not running yet — start the factory first".into());
            return Vec::new();
        };
        let raw = self.factory_input.editor.text().to_string();
        let checked = sanitize_message(&raw).and_then(|message| {
            let session = find_session(&self.state, &manager_ep).ok_or(SendError::NotFound)?;
            ensure_sendable(session)?;
            Ok((message, short_peer_label(session)))
        });
        let (message, label) = match checked {
            Ok(ok) => ok,
            Err(err) => {
                self.factory_input.error = Some(err.to_string());
                return Vec::new();
            }
        };
        self.factory_input.unsent = Some(raw);
        self.factory_input.editor = crate::tui::state::TextArea::multi_line(
            panoptes_dash_core::terminal::MAX_MESSAGE_CHARS,
        );
        self.factory_input.error = None;
        self.inform("Sending instruction to Factory Manager…", NOTICE_MS);
        vec![Effect::SendMessage {
            target: manager_ep,
            label,
            message: message.into_string(),
        }]
    }

    pub(super) fn provider_display_name(&self, agent_id: &str) -> String {
        self.state
            .providers
            .iter()
            .find(|p| p.agent_id == agent_id)
            .map_or_else(|| agent_id.to_string(), |p| p.display_name.clone())
    }

    pub(super) fn known_session_ids(&self, agent_id: &str) -> std::collections::HashSet<String> {
        self.state
            .sessions
            .iter()
            .filter(|s| s.agent_id == agent_id)
            .map(|s| s.session_id.clone())
            .collect()
    }
}
