//! Model names, context-window sizes and the locally cached Claude Code model catalog.

pub(super) use crate::pricing::{ONE_MILLION_TOKENS, has_1m_marker};
use crate::pricing::{claude_family_context_limit, normalize_model_id};
use panoptes_dash_protocol::ModelOption;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::Path;

/// A model name split from its optional `[1m]` context-window suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ModelSpec<'a> {
    /// The name without any `[…]` suffix, trimmed.
    pub base: &'a str,
    /// Whether the name carries the `[1m]` (1M-token context) marker, in any case.
    pub has_1m: bool,
}

impl<'a> ModelSpec<'a> {
    /// Splits `raw` (e.g. `claude-opus-5-5[1m]`) into base name and 1M marker.
    pub fn parse(raw: &'a str) -> Self {
        Self {
            base: raw.split('[').next().unwrap_or(raw).trim(),
            has_1m: has_1m_marker(raw),
        }
    }
}

/// The trimmed model name, or `None` for blanks and the `<synthetic>` placeholder Claude Code
/// writes on locally generated error messages.
pub(super) fn clean_model_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty() && trimmed != "<synthetic>").then(|| trimmed.to_string())
}

/// Model metadata from `~/.claude/cache/model-catalog/*-cc.json` and `~/.claude/settings.json`.
#[derive(Debug, Clone, Default)]
pub(super) struct ModelCatalog {
    /// `max_input_tokens` per lower-cased model id.
    limits: HashMap<String, u64>,
    /// Provider alias (e.g. `opus`) to canonical model id, both lower-cased.
    aliases: HashMap<String, String>,
    /// Effort levels per lower-cased model id, lowest to highest.
    effort_levels: HashMap<String, Vec<String>>,
    /// The `model` setting from `settings.json`.
    default_model: Option<String>,
}

impl ModelCatalog {
    /// Loads the catalog and default model under `claude_dir`.
    ///
    /// Everything here is optional, best-effort metadata: missing files give an empty
    /// catalog, and unreadable or malformed files are logged and skipped.
    pub fn load(claude_dir: &Path) -> Self {
        let mut catalog = Self {
            default_model: read_default_model(&claude_dir.join("settings.json")),
            ..Self::default()
        };
        for path in catalog_files(&claude_dir.join("cache").join("model-catalog")) {
            match read_json(&path) {
                Ok(json) => catalog.merge_catalog_file(&json),
                Err(err) => {
                    tracing::warn!(path = %path.display(), %err, "skipping model catalog file");
                }
            }
        }
        catalog
    }

    /// Builds a catalog from explicit tables (tests and callers with their own data).
    #[cfg(test)]
    pub fn from_parts(
        limits: &[(&str, u64)],
        aliases: &[(&str, &str)],
        default_model: Option<&str>,
    ) -> Self {
        Self {
            limits: limits
                .iter()
                .map(|(id, n)| ((*id).to_string(), *n))
                .collect(),
            aliases: aliases
                .iter()
                .map(|(a, t)| ((*a).to_string(), (*t).to_string()))
                .collect(),
            effort_levels: HashMap::new(),
            default_model: default_model.map(str::to_string),
        }
    }

    /// The default model from `settings.json`, if configured.
    pub fn default_model(&self) -> Option<ModelSpec<'_>> {
        self.default_model.as_deref().map(ModelSpec::parse)
    }

    /// Available models in display order: common Claude aliases first, followed by any
    /// catalog aliases and concrete model IDs from `~/.claude/cache/model-catalog/`.
    pub fn list_models(&self) -> Vec<ModelOption> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for (alias, label) in [
            ("opus", "Claude Opus (latest)"),
            ("sonnet", "Claude Sonnet (latest)"),
            ("haiku", "Claude Haiku (latest)"),
        ] {
            seen.insert(alias.to_string());
            let resolved = self
                .aliases
                .get(alias)
                .map(|target| format!("{label} → {target}"))
                .unwrap_or_else(|| label.to_string());
            out.push(ModelOption {
                id: alias.to_string(),
                display_name: Some(resolved),
                effort_levels: self.effort_levels(alias),
            });
        }
        let mut extra_aliases: Vec<_> = self.aliases.iter().collect();
        extra_aliases.sort_by(|a, b| a.0.cmp(b.0));
        for (alias, target) in extra_aliases {
            if seen.insert(alias.clone()) {
                out.push(ModelOption {
                    id: alias.clone(),
                    display_name: Some(format!("alias → {target}")),
                    effort_levels: self.effort_levels(alias),
                });
            }
        }
        let mut ids: Vec<_> = self.limits.keys().cloned().collect();
        ids.sort();
        for id in ids {
            if seen.insert(id.clone()) {
                out.push(ModelOption {
                    effort_levels: self.effort_levels(&id),
                    id,
                    display_name: None,
                });
            }
        }
        out
    }

    /// The effort levels of a model id or alias, empty when the catalog lists none.
    fn effort_levels(&self, model: &str) -> Vec<String> {
        let id = self.aliases.get(model).map_or(model, String::as_str);
        self.effort_levels.get(id).cloned().unwrap_or_default()
    }

    fn merge_catalog_file(&mut self, json: &Value) {
        let models = json
            .pointer("/catalog/config/models")
            .and_then(Value::as_array);
        for model in models.into_iter().flatten() {
            let id = model.get("id").and_then(Value::as_str);
            let max_input = model
                .pointer("/runtime/max_input_tokens")
                .and_then(Value::as_u64);
            if let (Some(id), Some(max_input)) = (id, max_input) {
                self.limits.insert(id.to_ascii_lowercase(), max_input);
            }
            let levels = model
                .pointer("/runtime/effort_levels")
                .and_then(Value::as_array);
            if let (Some(id), Some(levels)) = (id, levels) {
                let levels = levels.iter().filter_map(Value::as_str);
                self.effort_levels.insert(
                    id.to_ascii_lowercase(),
                    levels.map(str::to_string).collect(),
                );
            }
        }

        let aliases = json
            .pointer("/catalog/config/provider_alias_targets")
            .and_then(Value::as_object);
        for (alias, target) in aliases.into_iter().flatten() {
            if let Some(default) = target.get("default").and_then(Value::as_str) {
                self.aliases
                    .insert(alias.to_ascii_lowercase(), default.to_ascii_lowercase());
            }
        }
    }

    /// Context window of `model` in tokens.
    ///
    /// Precedence: the 1M beta or `[1m]` marker, then the catalog (after resolving aliases),
    /// then built-in family defaults. `None` for non-Claude or unknown models.
    pub fn context_limit_tokens(&self, model: Option<&str>, has_1m_beta: bool) -> Option<u64> {
        if has_1m_beta || model.is_some_and(has_1m_marker) {
            return Some(ONE_MILLION_TOKENS);
        }
        let id = ModelSpec::parse(model?).base.to_ascii_lowercase();
        let canonical = self.aliases.get(&id).map_or(id.as_str(), String::as_str);
        if let Some(&limit) = self.limits.get(canonical).or_else(|| self.limits.get(&id)) {
            return Some(limit);
        }
        let normalized = normalize_model_id(canonical);
        if let Some(&limit) = self.limits.get(&normalized) {
            return Some(limit);
        }
        claude_family_context_limit(&normalized)
    }
}

/// `*-cc.json` files in the catalog directory; empty when the directory does not exist.
fn catalog_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            tracing::warn!(dir = %dir.display(), %err, "cannot list model catalog");
            return Vec::new();
        }
    };
    entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry.path()),
            Err(err) => {
                tracing::debug!(%err, "skipping unreadable model catalog entry");
                None
            }
        })
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("-cc.json"))
        })
        .collect()
}

/// The `model` setting, or `None` when `settings.json` is absent, malformed or has none.
fn read_default_model(settings_path: &Path) -> Option<String> {
    match read_json(settings_path) {
        Ok(json) => json.get("model")?.as_str().map(str::to_string),
        Err(ReadJsonError::Io(err)) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => {
            tracing::warn!(path = %settings_path.display(), %err, "ignoring Claude settings");
            None
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum ReadJsonError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("malformed JSON: {0}")]
    Json(#[from] serde_json::Error),
}

fn read_json(path: &Path) -> Result<Value, ReadJsonError> {
    let raw = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&raw)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use tempfile::TempDir;

    #[rstest]
    #[case::lower("claude-opus-5-5[1m]", "claude-opus-5-5", true)]
    #[case::upper("claude-opus-5-5[1M]", "claude-opus-5-5", true)]
    #[case::plain("claude-sonnet-4-5", "claude-sonnet-4-5", false)]
    #[case::padded("  claude-sonnet-4-5  ", "claude-sonnet-4-5", false)]
    fn parses_model_specs(#[case] raw: &str, #[case] base: &str, #[case] has_1m: bool) {
        assert_eq!(ModelSpec::parse(raw), ModelSpec { base, has_1m });
    }

    #[rstest]
    #[case::empty("", None)]
    #[case::blank("   ", None)]
    #[case::synthetic("<synthetic>", None)]
    #[case::padded("  claude-opus-5-5  ", Some("claude-opus-5-5"))]
    fn cleans_model_names(#[case] raw: &str, #[case] expected: Option<&str>) {
        assert_eq!(clean_model_name(raw).as_deref(), expected);
    }

    fn catalog() -> ModelCatalog {
        ModelCatalog::from_parts(
            &[("claude-custom-model", 512_000)],
            &[("myalias", "claude-custom-model")],
            None,
        )
    }

    #[rstest]
    #[case::beta_overrides_model(Some("claude-3-5-sonnet"), true, Some(ONE_MILLION_TOKENS))]
    #[case::marker(Some("claude-sonnet-4-5[1m]"), false, Some(ONE_MILLION_TOKENS))]
    #[case::alias_in_catalog(Some("myalias"), false, Some(512_000))]
    #[case::id_in_catalog(Some("Claude-Custom-Model"), false, Some(512_000))]
    #[case::opus_5(Some("claude-opus-5-5"), false, Some(ONE_MILLION_TOKENS))]
    #[case::sonnet_5(Some("claude-sonnet-5-5"), false, Some(ONE_MILLION_TOKENS))]
    #[case::haiku_5(Some("claude-haiku-5-5"), false, Some(ONE_MILLION_TOKENS))]
    #[case::fable_5(Some("claude-fable-5"), false, Some(ONE_MILLION_TOKENS))]
    #[case::opus_4_6(Some("claude-opus-4-6"), false, Some(ONE_MILLION_TOKENS))]
    #[case::opus_4_7(Some("claude-opus-4-7"), false, Some(ONE_MILLION_TOKENS))]
    #[case::opus_4_8(Some("claude-opus-4-8"), false, Some(ONE_MILLION_TOKENS))]
    #[case::sonnet_4_6(Some("claude-sonnet-4-6"), false, Some(ONE_MILLION_TOKENS))]
    #[case::bedrock_opus_4_6(
        Some("us.anthropic.claude-opus-4-6-v1:0"),
        false,
        Some(ONE_MILLION_TOKENS)
    )]
    #[case::bedrock_sonnet_4_6(
        Some("global.anthropic.claude-sonnet-4-6-v1:0"),
        false,
        Some(ONE_MILLION_TOKENS)
    )]
    #[case::bedrock_haiku_4_5(
        Some("anthropic.claude-haiku-4-5-20251001-v1:0"),
        false,
        Some(200_000)
    )]
    #[case::vertex_opus_4_6(Some("claude-opus-4-6@20250101"), false, Some(ONE_MILLION_TOKENS))]
    #[case::older_claude(Some("claude-3-5-sonnet"), false, Some(200_000))]
    #[case::not_claude(Some("gpt-5"), false, None)]
    #[case::no_model(None, false, None)]
    fn context_limits(
        #[case] model: Option<&str>,
        #[case] has_1m_beta: bool,
        #[case] expected: Option<u64>,
    ) {
        assert_eq!(catalog().context_limit_tokens(model, has_1m_beta), expected);
    }

    fn write(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    #[test]
    fn loads_limits_aliases_and_default_model_from_disk() {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "cache/model-catalog/prod-cc.json",
            include_str!("testdata/model_catalog.json"),
        );
        write(tmp.path(), "settings.json", r#"{ "model": "next" }"#);

        let catalog = ModelCatalog::load(tmp.path());

        assert_eq!(catalog.default_model().map(|m| m.base), Some("next"));
        assert_eq!(
            catalog.context_limit_tokens(Some("next"), false),
            Some(750_000)
        );
    }

    #[test]
    fn effort_levels_come_from_the_catalog_also_through_aliases() {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "cache/model-catalog/prod-cc.json",
            include_str!("testdata/model_catalog.json"),
        );

        let models = ModelCatalog::load(tmp.path()).list_models();

        let levels = |id: &str| {
            let model = models.iter().find(|m| m.id == id).unwrap();
            model.effort_levels.join(",")
        };
        assert_eq!(levels("claude-next-9"), "low,high,max");
        assert_eq!(levels("next"), "low,high,max");
        assert_eq!(levels("opus"), "low,high,max");
        assert_eq!(levels("claude-small-1"), "");
        assert_eq!(levels("sonnet"), "", "no built-in guess");
    }

    #[test]
    fn skips_malformed_and_unrelated_catalog_files() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "cache/model-catalog/ignored.json", "not json");
        write(tmp.path(), "cache/model-catalog/broken-cc.json", "{bad");
        write(
            tmp.path(),
            "cache/model-catalog/prod-cc.json",
            include_str!("testdata/model_catalog.json"),
        );

        let catalog = ModelCatalog::load(tmp.path());

        assert_eq!(
            catalog.context_limit_tokens(Some("claude-next-9"), false),
            Some(750_000)
        );
    }

    #[test]
    fn missing_files_give_an_empty_catalog() {
        let tmp = TempDir::new().unwrap();
        let catalog = ModelCatalog::load(tmp.path());
        assert!(catalog.default_model().is_none());
        assert_eq!(catalog.context_limit_tokens(Some("next"), false), None);
    }

    #[test]
    fn malformed_settings_give_no_default_model() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "settings.json", "{");
        assert!(ModelCatalog::load(tmp.path()).default_model().is_none());
    }
}
