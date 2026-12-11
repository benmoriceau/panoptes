//! Process wiring: logging, adapter registry, plugin discovery and dashboard engine.
//!
//! Every command starts from a [`Runtime`]; the interactive dashboard then spawns the engine
//! with [`EngineTask`].

pub mod logging;
pub mod paths;

use crate::cli::GlobalArgs;
use anyhow::{Context, Result};
use panoptes_dash_core::adapter::{AdapterRegistry, AgentAdapter, PollContext};
use panoptes_dash_core::engine::{DashboardEngine, INGEST_CAPACITY};
use panoptes_dash_core::plugin_host::{
    StdioPluginAdapter, default_plugin_dir, discover_plugin_executables,
};
use panoptes_dash_protocol::PluginNotification;
use panoptes_dash_providers::register_builtin_providers;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::info;

/// A configured engine plus the non-fatal problems met while building it.
pub struct Runtime {
    /// Polling engine with the built-in providers and every plugin that started.
    pub engine: DashboardEngine,
    /// Human-readable startup problems (e.g. a plugin that failed to start).
    pub warnings: Vec<String>,
}

impl Runtime {
    /// Registers the built-in providers, starts auto-discovered and `--plugin` plugins, and
    /// builds the engine. Plugin failures become [`Runtime::warnings`], never errors.
    pub async fn start(args: &GlobalArgs) -> Self {
        let mut registry = AdapterRegistry::new();
        register_builtin_providers(&mut registry, &args.provider_dir_map());

        let (plugin_tx, plugin_rx) = mpsc::channel(INGEST_CAPACITY);
        let sources = plugin_sources(default_plugin_dir().as_deref(), &args.plugins);
        let warnings = start_plugins(&mut registry, sources, &plugin_tx).await;

        let poll_ctx = PollContext {
            recent_hours: args.recent_hours,
        };
        let engine = DashboardEngine::new(registry, poll_ctx, args.poll_interval());
        let ingest = engine.ingest_sender();
        forward_notifications(plugin_rx, move |msg| {
            let ingest = ingest.clone();
            async move { ingest.send(msg).await.is_ok() }
        });

        Self { engine, warnings }
    }
}

/// A plugin to start at launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginSource {
    /// An executable found in the plugin directory, run directly without a shell (its path
    /// may contain spaces, as under `~/Library/Application Support` on macOS).
    Discovered(PathBuf),
    /// A `--plugin` value: an existing file runs directly, any other value containing
    /// whitespace runs with `sh -c`.
    Explicit(String),
}

impl fmt::Display for PluginSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Discovered(path) => write!(f, "{}", path.display()),
            Self::Explicit(command) => f.write_str(command),
        }
    }
}

/// Plugins to start: the executables discovered in `plugin_dir` (sorted by path) first, then
/// the explicit `--plugin` values in command-line order.
///
/// `plugin_dir` is [`default_plugin_dir`] in production: `<config dir>/panoptes/plugins`.
pub fn plugin_sources(plugin_dir: Option<&Path>, explicit: &[String]) -> Vec<PluginSource> {
    let discovered = plugin_dir
        .map(discover_plugin_executables)
        .unwrap_or_default();
    discovered
        .into_iter()
        .map(PluginSource::Discovered)
        .chain(explicit.iter().cloned().map(PluginSource::Explicit))
        .collect()
}

/// Spawns each plugin and registers the ones that complete their handshake.
///
/// A plugin whose handshake claims an `agent_id` that is already registered (a built-in
/// provider's, or an earlier plugin's) is shut down instead: [`AdapterRegistry::find`] returns
/// the first match, so registering it would leave it silently unreachable. Returns one warning
/// per plugin that failed to start or was refused.
async fn start_plugins(
    registry: &mut AdapterRegistry,
    sources: Vec<PluginSource>,
    notifications: &mpsc::Sender<PluginNotification>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for source in sources {
        let started = match &source {
            PluginSource::Discovered(path) => {
                StdioPluginAdapter::spawn_executable(path, notifications.clone()).await
            }
            PluginSource::Explicit(command) => {
                StdioPluginAdapter::spawn(command, notifications.clone()).await
            }
        };
        match started {
            Ok(adapter) => {
                let agent_id = adapter.manifest().agent_id;
                if registry.find(&agent_id).is_some() {
                    adapter.shutdown().await;
                    warnings.push(format!(
                        "plugin `{source}` ignored: agent_id `{agent_id}` is already used by \
                         another provider"
                    ));
                    continue;
                }
                info!(plugin = %source, %agent_id, "plugin started");
                registry.register(Arc::new(adapter));
            }
            Err(err) => warnings.push(format!("plugin `{source}` failed to start: {err:#}")),
        }
    }
    warnings
}

/// Relays plugin notifications to `deliver` (the engine's ingest queue) until the source
/// closes or `deliver` reports that the engine side is gone by returning `false`.
pub fn forward_notifications<F, Fut>(
    mut rx: mpsc::Receiver<PluginNotification>,
    mut deliver: F,
) -> JoinHandle<()>
where
    F: FnMut(PluginNotification) -> Fut + Send + 'static,
    Fut: Future<Output = bool> + Send,
{
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if !deliver(msg).await {
                break;
            }
        }
    })
}

/// The engine's polling loop running on a background task.
pub struct EngineTask {
    shutdown_tx: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

impl EngineTask {
    /// Moves `engine` onto a background task that polls until [`EngineTask::stop`].
    pub fn spawn(engine: DashboardEngine) -> Self {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(engine.run(shutdown_rx));
        Self {
            shutdown_tx,
            handle,
        }
    }

    /// Signals shutdown and waits for the loop to finish.
    ///
    /// # Errors
    /// Fails if the engine task panicked.
    pub async fn stop(self) -> Result<()> {
        // `send_replace` succeeds even if the loop already exited and dropped its receiver.
        self.shutdown_tx.send_replace(true);
        self.handle.await.context("dashboard engine task failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn remove_notification(session_id: &str) -> PluginNotification {
        PluginNotification::SessionRemove {
            agent_id: "a".into(),
            session_id: session_id.into(),
        }
    }

    #[cfg(unix)]
    fn write_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn explicit(command: &str) -> PluginSource {
        PluginSource::Explicit(command.to_string())
    }

    /// Forwards into a bounded channel, as the engine's ingest queue does.
    fn forward_into(
        in_rx: mpsc::Receiver<PluginNotification>,
        out_tx: mpsc::Sender<PluginNotification>,
    ) -> JoinHandle<()> {
        forward_notifications(in_rx, move |msg| {
            let out_tx = out_tx.clone();
            async move { out_tx.send(msg).await.is_ok() }
        })
    }

    #[test]
    fn plugin_sources_without_plugin_dir_are_the_explicit_ones() {
        let values = vec!["p1".to_string(), "p2 --flag".to_string()];
        assert_eq!(
            plugin_sources(None, &values),
            [explicit("p1"), explicit("p2 --flag")]
        );
    }

    #[test]
    fn plugin_sources_with_missing_plugin_dir_are_the_explicit_ones() {
        let cfg = TempDir::new().unwrap();
        let sources = plugin_sources(Some(&cfg.path().join("missing")), &["p1".to_string()]);
        assert_eq!(sources, [explicit("p1")]);
    }

    #[cfg(unix)]
    #[test]
    fn plugin_sources_list_discovered_executables_before_explicit_ones() {
        let cfg = TempDir::new().unwrap();
        let dir = cfg.path().join("Application Support/panoptes/plugins");
        std::fs::create_dir_all(&dir).unwrap();
        write_executable(&dir.join("b agent"));
        write_executable(&dir.join("a-agent"));
        std::fs::write(dir.join("README"), "not executable").unwrap();

        let sources = plugin_sources(Some(&dir), &["explicit".to_string()]);

        assert_eq!(
            sources,
            [
                PluginSource::Discovered(dir.join("a-agent")),
                PluginSource::Discovered(dir.join("b agent")),
                explicit("explicit"),
            ]
        );
    }

    #[test]
    fn plugin_sources_display_as_path_or_command() {
        assert_eq!(
            PluginSource::Discovered(PathBuf::from("/a b/plugin")).to_string(),
            "/a b/plugin"
        );
        assert_eq!(explicit("node x.js").to_string(), "node x.js");
    }

    /// A plugin that answers the handshake as `agent_id`, and on `agent.shutdown` creates
    /// `<path>.shutdown` and exits.
    #[cfg(unix)]
    fn write_handshake_plugin(path: &Path, agent_id: &str) {
        use std::os::unix::fs::PermissionsExt;
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%,*}
  case "$line" in
    *'"method":"agent.handshake"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" '{"agent_id":"AGENT_ID","display_name":"Plugin","protocol_version":"0.1.0"}' ;;
    *'"method":"agent.shutdown"'*)
      : > "$0.shutdown"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"ok":true}}\n' "$id"; exit 0 ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id" ;;
  esac
done
"#
        .replace("AGENT_ID", agent_id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    fn shutdown_marker(plugin: &Path) -> PathBuf {
        let mut marker = plugin.as_os_str().to_owned();
        marker.push(".shutdown");
        PathBuf::from(marker)
    }

    #[cfg(unix)]
    async fn shutdown_all(registry: &AdapterRegistry) {
        for adapter in registry.adapters() {
            adapter.shutdown().await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn discovered_plugin_in_a_directory_with_spaces_starts() {
        let cfg = TempDir::new().unwrap();
        let dir = cfg.path().join("Application Support/panoptes/plugins");
        write_handshake_plugin(&dir.join("spaced agent"), "spaced");
        let mut registry = AdapterRegistry::new();
        let (tx, _rx) = mpsc::channel(8);

        let warnings = start_plugins(&mut registry, plugin_sources(Some(&dir), &[]), &tx).await;

        assert_eq!(warnings, Vec::<String>::new());
        assert_eq!(registry.manifests()[0].agent_id, "spaced");
        shutdown_all(&registry).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn plugin_reusing_a_builtin_agent_id_is_refused_and_stopped() {
        let cfg = TempDir::new().unwrap();
        let mut registry = AdapterRegistry::new();
        register_builtin_providers(&mut registry, &std::collections::BTreeMap::new());
        let builtins = registry.manifests();
        let taken_id = builtins[0].agent_id.clone();
        let plugin = cfg.path().join("plugins/dup-builtin");
        write_handshake_plugin(&plugin, &taken_id);
        let (tx, _rx) = mpsc::channel(8);

        let warnings = start_plugins(
            &mut registry,
            vec![PluginSource::Discovered(plugin.clone())],
            &tx,
        )
        .await;

        assert_eq!(
            warnings,
            [format!(
                "plugin `{}` ignored: agent_id `{taken_id}` is already used by another provider",
                plugin.display()
            )]
        );
        assert_eq!(registry.manifests(), builtins);
        assert!(
            shutdown_marker(&plugin).exists(),
            "the refused plugin was not shut down"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn second_plugin_with_the_same_agent_id_is_refused_and_stopped() {
        let cfg = TempDir::new().unwrap();
        let dir = cfg.path().join("plugins");
        write_handshake_plugin(&dir.join("a-first"), "dup");
        write_handshake_plugin(&dir.join("b-second"), "dup");
        let mut registry = AdapterRegistry::new();
        let (tx, _rx) = mpsc::channel(8);

        let warnings = start_plugins(&mut registry, plugin_sources(Some(&dir), &[]), &tx).await;

        assert_eq!(
            warnings,
            [format!(
                "plugin `{}` ignored: agent_id `dup` is already used by another provider",
                dir.join("b-second").display()
            )]
        );
        assert_eq!(registry.adapters().len(), 1);
        assert!(shutdown_marker(&dir.join("b-second")).exists());
        assert!(!shutdown_marker(&dir.join("a-first")).exists());
        shutdown_all(&registry).await;
    }

    #[tokio::test]
    async fn plugin_that_fails_to_start_becomes_a_warning() {
        let cfg = TempDir::new().unwrap();
        let missing = cfg.path().join("no such plugin");
        let mut registry = AdapterRegistry::new();
        let (tx, _rx) = mpsc::channel(8);

        let warnings = start_plugins(
            &mut registry,
            vec![PluginSource::Discovered(missing.clone())],
            &tx,
        )
        .await;

        assert!(registry.adapters().is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].starts_with(&format!("plugin `{}` failed to start: ", missing.display())),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn forward_notifications_preserves_order() {
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, mut out_rx) = mpsc::channel(8);
        let task = forward_into(in_rx, out_tx);

        in_tx.send(remove_notification("1")).await.unwrap();
        in_tx.send(remove_notification("2")).await.unwrap();
        drop(in_tx);
        task.await.unwrap();

        assert_eq!(out_rx.recv().await, Some(remove_notification("1")));
        assert_eq!(out_rx.recv().await, Some(remove_notification("2")));
    }

    #[tokio::test]
    async fn forward_notifications_ends_when_the_source_closes() {
        let (in_tx, in_rx) = mpsc::channel::<PluginNotification>(8);
        let (out_tx, mut out_rx) = mpsc::channel(8);
        let task = forward_into(in_rx, out_tx);

        drop(in_tx);
        task.await.unwrap();

        assert_eq!(out_rx.recv().await, None);
    }

    #[tokio::test]
    async fn forward_notifications_ends_when_the_engine_side_closes() {
        let (in_tx, in_rx) = mpsc::channel(8);
        let (out_tx, out_rx) = mpsc::channel(8);
        drop(out_rx);
        let task = forward_into(in_rx, out_tx);

        in_tx.send(remove_notification("1")).await.unwrap();
        task.await.unwrap();

        assert!(in_tx.is_closed());
    }

    #[tokio::test]
    async fn engine_task_stops_on_request() {
        let engine = DashboardEngine::new(
            AdapterRegistry::new(),
            PollContext::default(),
            std::time::Duration::from_secs(1),
        );
        let task = EngineTask::spawn(engine);
        task.stop().await.unwrap();
    }
}
