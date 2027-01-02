//! Exporting and importing [`FactoryBlueprint`] definitions as standalone JSON files.
//!
//! Each file is written atomically as `<folder>/<sanitized-name>.blueprint.json` with a format
//! tag and version so newer files produce a clear error instead of a partial decode.

use crate::factories::FactoryBlueprint;
use panoptes_dash_core::provider_support::text::truncate_chars;
use panoptes_dash_core::state_file::{StateFile, StateFileError};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Format tag written to every exported blueprint file.
pub const BLUEPRINT_FILE_FORMAT: &str = "panoptes-factory-blueprint";

/// Current version of the exported blueprint file envelope.
pub const BLUEPRINT_FILE_VERSION: u32 = 1;

/// Maximum blueprint file size accepted by [`read_blueprint`] and [`export_blueprint`] (1 MiB).
pub const MAX_BLUEPRINT_FILE_BYTES: u64 = 1024 * 1024;

/// Maximum characters included from an unrecognized `format` value in error messages.
const MAX_FORMAT_PREVIEW_CHARS: usize = 64;

/// Maximum characters kept from a `serde_json` decode error detail.
const MAX_ERROR_DETAIL_CHARS: usize = 200;

/// On-disk JSON envelope for an exported factory blueprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BlueprintFile {
    format: String,
    version: u32,
    blueprint: FactoryBlueprint,
}

/// Why exporting or reading a blueprint file failed.
#[derive(Debug, Error)]
pub enum TransferError {
    /// Target export path is missing or not a directory.
    #[error("Export folder does not exist or is not a directory: {}", path.display())]
    NotADirectory {
        /// Target folder path.
        path: PathBuf,
    },
    /// Export destination file already exists and `replace` was not set.
    #[error("File already exists: {}", path.display())]
    AlreadyExists {
        /// Destination file path.
        path: PathBuf,
    },
    /// Import path exceeds [`MAX_BLUEPRINT_FILE_BYTES`].
    #[error("Blueprint file {} is larger than {max_bytes} bytes", path.display())]
    TooLarge {
        /// Source file path.
        path: PathBuf,
        /// Maximum allowed byte length.
        max_bytes: u64,
    },
    /// Import path is not a regular file (for example, a directory or special file).
    #[error("Not a regular file: {}", path.display())]
    NotARegularFile {
        /// Source path.
        path: PathBuf,
    },
    /// File is not a valid panoptes factory blueprint JSON document.
    #[error("Not a valid blueprint file ({}): {detail}", path.display())]
    NotABlueprintFile {
        /// Source file path.
        path: PathBuf,
        /// Reason the content was rejected.
        detail: String,
    },
    /// File was written by a newer panoptes version.
    #[error(
        "Blueprint file {} uses format version {found}, and this panoptes reads up to {supported}",
        path.display()
    )]
    NewerVersion {
        /// Source file path.
        path: PathBuf,
        /// Version found in the file.
        found: u32,
        /// Latest supported version.
        supported: u32,
    },
    /// Atomic save failed while writing the export file.
    #[error("Cannot write blueprint file {}: {source}", path.display())]
    Save {
        /// Destination file path.
        path: PathBuf,
        /// Underlying state-file error.
        #[source]
        source: StateFileError,
    },
    /// Underlying filesystem error.
    #[error("Cannot access {}: {source}", path.display())]
    Io {
        /// Path being accessed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
}

/// Expands a leading `~` component in `path` using `home`, leaving other paths untouched.
pub fn expand_tilde(path: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    if let Ok(rest) = path.strip_prefix("~") {
        if rest.as_os_str().is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        }
    } else {
        path.to_path_buf()
    }
}

/// Builds a safe single-component file name `<sanitized>.blueprint.json` from a blueprint name.
pub fn blueprint_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let stem = cleaned.trim().trim_start_matches('.').trim();
    let stem = if stem.is_empty() { "blueprint" } else { stem };
    format!("{stem}.blueprint.json")
}

/// Writes `blueprint` to `<folder>/<name>.blueprint.json`.
///
/// The target `folder` must already exist as a directory. Without `replace`, an existing file is
/// refused and left untouched.
pub fn export_blueprint(
    blueprint: &FactoryBlueprint,
    folder: &Path,
    replace: bool,
    home: Option<&Path>,
) -> Result<PathBuf, TransferError> {
    let dir = expand_tilde(folder, home);
    if dir.as_os_str().is_empty() {
        return Err(TransferError::NotADirectory { path: dir });
    }
    match fs::metadata(&dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(TransferError::NotADirectory { path: dir }),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(TransferError::NotADirectory { path: dir });
        }
        Err(source) => return Err(TransferError::Io { path: dir, source }),
    }

    let path = dir.join(blueprint_file_name(&blueprint.name));
    let envelope = BlueprintFile {
        format: BLUEPRINT_FILE_FORMAT.to_string(),
        version: BLUEPRINT_FILE_VERSION,
        blueprint: blueprint.clone(),
    };
    let encoded = serde_json::to_vec_pretty(&envelope).map_err(|source| TransferError::Save {
        path: path.clone(),
        source: StateFileError::Encode {
            path: path.clone(),
            source,
        },
    })?;
    if u64::try_from(encoded.len() + 1).unwrap_or(u64::MAX) > MAX_BLUEPRINT_FILE_BYTES {
        return Err(TransferError::TooLarge {
            path,
            max_bytes: MAX_BLUEPRINT_FILE_BYTES,
        });
    }

    if !replace {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                return Err(TransferError::AlreadyExists { path });
            }
            Err(source) => return Err(TransferError::Io { path, source }),
        }
    }

    if let Err(source) = StateFile::new(path.clone()).save(&envelope) {
        if !replace {
            let _ = fs::remove_file(&path);
        }
        return Err(TransferError::Save { path, source });
    }
    Ok(path)
}

/// Opens `path` for reading without blocking on FIFOs on Unix.
fn open_read_nonblock(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let nonblock =
            i32::try_from(rustix::fs::OFlags::NONBLOCK.bits()).expect("O_NONBLOCK fits in i32");
        opts.custom_flags(nonblock);
    }
    opts.open(path)
}

/// Reads and decodes an exported [`FactoryBlueprint`] from `file`.
///
/// Accepts regular files up to [`MAX_BLUEPRINT_FILE_BYTES`] and checks `format` and `version`
/// before decoding the blueprint body.
pub fn read_blueprint(file: &Path, home: Option<&Path>) -> Result<FactoryBlueprint, TransferError> {
    let path = expand_tilde(file, home);
    if path.as_os_str().is_empty() {
        return Err(TransferError::NotARegularFile { path });
    }
    let handle = open_read_nonblock(&path).map_err(|source| TransferError::Io {
        path: path.clone(),
        source,
    })?;
    let meta = handle.metadata().map_err(|source| TransferError::Io {
        path: path.clone(),
        source,
    })?;
    if !meta.is_file() {
        return Err(TransferError::NotARegularFile { path });
    }
    if meta.len() > MAX_BLUEPRINT_FILE_BYTES {
        return Err(TransferError::TooLarge {
            path,
            max_bytes: MAX_BLUEPRINT_FILE_BYTES,
        });
    }

    let mut bytes = Vec::new();
    handle
        .take(MAX_BLUEPRINT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| TransferError::Io {
            path: path.clone(),
            source,
        })?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BLUEPRINT_FILE_BYTES {
        return Err(TransferError::TooLarge {
            path,
            max_bytes: MAX_BLUEPRINT_FILE_BYTES,
        });
    }

    let raw: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|err| TransferError::NotABlueprintFile {
            path: path.clone(),
            detail: truncate_chars(&err.to_string(), MAX_ERROR_DETAIL_CHARS),
        })?;
    let obj = raw
        .as_object()
        .ok_or_else(|| TransferError::NotABlueprintFile {
            path: path.clone(),
            detail: "expected a JSON object".into(),
        })?;
    match obj.get("format").and_then(serde_json::Value::as_str) {
        Some(fmt) if fmt == BLUEPRINT_FILE_FORMAT => {}
        Some(other) => {
            let preview = truncate_chars(other, MAX_FORMAT_PREVIEW_CHARS);
            return Err(TransferError::NotABlueprintFile {
                path,
                detail: format!("unexpected format '{preview}'"),
            });
        }
        None => {
            return Err(TransferError::NotABlueprintFile {
                path,
                detail: "missing 'format' field".into(),
            });
        }
    }
    let version_u64 = obj
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| TransferError::NotABlueprintFile {
            path: path.clone(),
            detail: "missing or invalid 'version' field".into(),
        })?;
    let version = u32::try_from(version_u64).unwrap_or(u32::MAX);
    if version == 0 {
        return Err(TransferError::NotABlueprintFile {
            path,
            detail: "invalid format version 0".into(),
        });
    }
    if version > BLUEPRINT_FILE_VERSION {
        return Err(TransferError::NewerVersion {
            path,
            found: version,
            supported: BLUEPRINT_FILE_VERSION,
        });
    }

    let decoded: BlueprintFile =
        serde_json::from_value(raw).map_err(|err| TransferError::NotABlueprintFile {
            path: path.clone(),
            detail: truncate_chars(&err.to_string(), MAX_ERROR_DETAIL_CHARS),
        })?;
    Ok(decoded.blueprint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::SharedStore;
    use crate::factories::{FactoryError, FactoryStore, MAX_UNIT_ROLE_CHARS, UnitSpec};
    use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
    use proptest::prelude::*;
    use tempfile::TempDir;

    fn full_2000_char_role() -> String {
        let head = "Implement:\n\t• Parse UTF-8 日本語 🦀\n\t• Keep invariants intact\n";
        let tail = "End.";
        let fill_len = MAX_UNIT_ROLE_CHARS - head.chars().count() - tail.chars().count();
        let role = format!("{head}{}{tail}", "x".repeat(fill_len));
        assert_eq!(role.chars().count(), MAX_UNIT_ROLE_CHARS);
        role
    }

    #[test]
    fn exported_deleted_and_imported_blueprint_is_identical() {
        let dir = TempDir::new().unwrap();
        let store_path = dir.path().join("factories.json");
        let export_dir = dir.path().join("exports");
        fs::create_dir(&export_dir).unwrap();

        let original = FactoryBlueprint {
            name: "Panoptes Builder".into(),
            cwd: Some("/workspace/panoptes".into()),
            agent_id: "claude-code".into(),
            model: Some("opus".into()),
            effort: Some("high".into()),
            units: vec![
                UnitSpec {
                    title: "Implementor".into(),
                    role: full_2000_char_role(),
                    attached_documents: vec![
                        "/docs/spec.md".into(),
                        "/docs/architecture.md".into(),
                    ],
                    work_in_sub_unit: true,
                    agent_id: Some("antigravity".into()),
                    model: Some("gemini-neon".into()),
                    effort: Some("high".into()),
                },
                UnitSpec {
                    title: "Reviewer".into(),
                    role: "Review every change carefully.\nReport concrete bugs.".into(),
                    attached_documents: vec!["/docs/checklist.md".into()],
                    work_in_sub_unit: false,
                    agent_id: Some("claude-code".into()),
                    model: Some("sonnet".into()),
                    effort: None,
                },
                UnitSpec {
                    title: "Legacy Unit".into(),
                    role: "Unit from an earlier version without agent or model.".into(),
                    attached_documents: Vec::new(),
                    work_in_sub_unit: false,
                    agent_id: None,
                    model: None,
                    effort: None,
                },
            ],
        };

        let (mut store, warn) = FactoryStore::load_from_path(store_path.clone());
        assert!(warn.is_none());
        let saved = store.save_blueprint(&original, None).unwrap();
        store.save().unwrap();

        let exported_path = export_blueprint(&saved, &export_dir, false, None).unwrap();
        assert_eq!(exported_path.parent(), Some(export_dir.as_path()));

        store.delete_blueprint(&saved.name).unwrap();
        store.save().unwrap();

        let (mut reloaded_after_delete, warn) = FactoryStore::load_from_path(store_path.clone());
        assert!(warn.is_none());
        assert!(reloaded_after_delete.blueprint(&saved.name).is_none());

        let decoded = read_blueprint(&exported_path, None).unwrap();
        reloaded_after_delete
            .import_blueprint(&decoded, None)
            .unwrap();
        reloaded_after_delete.save().unwrap();

        let (reloaded_after_import, warn) = FactoryStore::load_from_path(store_path);
        assert!(warn.is_none());
        let round_tripped = reloaded_after_import
            .blueprint(&saved.name)
            .expect("imported blueprint exists");
        assert_eq!(round_tripped, &saved);
    }

    #[test]
    fn sanitized_names_stay_inside_export_folder_and_keep_real_name_inside_json() {
        let dir = TempDir::new().unwrap();
        for weird in ["../escape", "a/b\\c:d", ".hidden", "..."] {
            let bp = FactoryBlueprint::new(weird, None);
            let path = export_blueprint(&bp, dir.path(), false, None).unwrap();
            assert_eq!(path.parent(), Some(dir.path()), "escaped for {weird:?}");
            let fname = path.file_name().unwrap().to_str().unwrap();
            assert!(
                !fname.starts_with('.'),
                "hidden file for {weird:?}: {fname}"
            );
            assert!(fname.ends_with(".blueprint.json"));
            let read_back = read_blueprint(&path, None).unwrap();
            assert_eq!(read_back.name, weird);
        }
    }

    #[test]
    fn export_refuses_missing_folder_and_existing_file_unless_replace() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("nope");
        let bp = FactoryBlueprint::new("Acme", None);
        let err = export_blueprint(&bp, &missing, false, None).unwrap_err();
        assert!(
            matches!(err, TransferError::NotADirectory { .. }),
            "{err:?}"
        );
        assert!(!missing.exists());

        let path = export_blueprint(&bp, dir.path(), false, None).unwrap();
        fs::write(&path, "sentinel").unwrap();
        let err = export_blueprint(&bp, dir.path(), false, None).unwrap_err();
        assert!(
            matches!(err, TransferError::AlreadyExists { .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains("--force"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "sentinel");

        let replaced = export_blueprint(&bp, dir.path(), true, None).unwrap();
        assert_eq!(replaced, path);
        assert_eq!(read_blueprint(&replaced, None).unwrap(), bp);
    }

    #[test]
    fn export_refuses_blueprint_exceeding_size_limit_before_creating_file() {
        let dir = TempDir::new().unwrap();
        let mut bp = FactoryBlueprint::new("Huge", None);
        let role = "x".repeat(MAX_UNIT_ROLE_CHARS);
        for i in 0..600 {
            bp.units.push(UnitSpec {
                title: format!("Unit {i}"),
                role: role.clone(),
                ..UnitSpec::default()
            });
        }
        let err = export_blueprint(&bp, dir.path(), false, None).unwrap_err();
        assert!(matches!(err, TransferError::TooLarge { .. }), "{err:?}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn unexpected_format_error_truncates_huge_format_string() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("weird.json");
        let huge_fmt = "f".repeat(10_000);
        fs::write(&path, format!(r#"{{"format":"{huge_fmt}","version":1}}"#)).unwrap();
        let err = read_blueprint(&path, None).unwrap_err();
        assert!(matches!(err, TransferError::NotABlueprintFile { .. }));
        let msg = err.to_string();
        assert!(msg.len() < 400, "error too long ({} bytes)", msg.len());
        assert!(msg.contains('…'), "{msg}");
    }

    #[test]
    fn decode_error_truncates_huge_wrong_typed_string() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("bad-units.json");
        let huge_units = "u".repeat(10_000);
        fs::write(
            &path,
            format!(
                r#"{{"format":"{BLUEPRINT_FILE_FORMAT}","version":1,"blueprint":{{"name":"Acme","units":"{huge_units}"}}}}"#
            ),
        )
        .unwrap();
        let err = read_blueprint(&path, None).unwrap_err();
        let TransferError::NotABlueprintFile { detail, .. } = err else {
            panic!("expected NotABlueprintFile, got {err:?}");
        };
        assert_eq!(detail.chars().count(), MAX_ERROR_DETAIL_CHARS);
        assert!(detail.ends_with('…'), "{detail}");
    }

    #[cfg(unix)]
    #[test]
    fn read_blueprint_rejects_fifo_without_blocking() {
        let dir = TempDir::new().unwrap();
        let fifo = dir.path().join("pipe.blueprint.json");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success());

        let err = read_blueprint(&fifo, None).unwrap_err();
        assert!(
            matches!(err, TransferError::NotARegularFile { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn tilde_expansion_uses_given_home_folder() {
        let home = TempDir::new().unwrap();
        let sub = home.path().join("exports");
        fs::create_dir(&sub).unwrap();
        let bp = FactoryBlueprint::new("Acme", None);

        let exported =
            export_blueprint(&bp, Path::new("~/exports"), false, Some(home.path())).unwrap();
        assert_eq!(exported, sub.join("Acme.blueprint.json"));

        let imported = read_blueprint(
            Path::new("~/exports/Acme.blueprint.json"),
            Some(home.path()),
        )
        .unwrap();
        assert_eq!(imported, bp);
    }

    #[test]
    fn read_and_import_refusals_leave_store_unchanged() {
        let dir = TempDir::new().unwrap();
        let mut store = FactoryStore::new_in_memory();
        let existing = FactoryBlueprint::new("Acme", None);
        store.save_blueprint(&existing, None).unwrap();
        let before = store.clone();

        // Bad JSON.
        let bad_json = dir.path().join("bad.json");
        fs::write(&bad_json, "{not json").unwrap();
        assert!(matches!(
            read_blueprint(&bad_json, None),
            Err(TransferError::NotABlueprintFile { .. })
        ));

        // Other JSON object (wrong/missing format).
        let other_json = dir.path().join("other.json");
        fs::write(&other_json, r#"{"version": 1, "blueprints": []}"#).unwrap();
        assert!(matches!(
            read_blueprint(&other_json, None),
            Err(TransferError::NotABlueprintFile { .. })
        ));

        // Newer version (even with incompatible body).
        let newer = dir.path().join("newer.json");
        fs::write(
            &newer,
            format!(r#"{{"format":"{BLUEPRINT_FILE_FORMAT}","version":99,"blueprint":"future"}}"#),
        )
        .unwrap();
        assert!(matches!(
            read_blueprint(&newer, None),
            Err(TransferError::NewerVersion { found: 99, .. })
        ));

        // Too large (> 1 MiB).
        let huge = dir.path().join("huge.json");
        let over_limit = usize::try_from(MAX_BLUEPRINT_FILE_BYTES + 1).unwrap();
        fs::write(&huge, vec![b' '; over_limit]).unwrap();
        assert!(matches!(
            read_blueprint(&huge, None),
            Err(TransferError::TooLarge { .. })
        ));

        // Directory (not a regular file).
        assert!(matches!(
            read_blueprint(dir.path(), None),
            Err(TransferError::NotARegularFile { .. })
        ));

        // Name taken (case-insensitive).
        let taken = FactoryBlueprint::new("acme", None);
        assert!(matches!(
            store.import_blueprint(&taken, None),
            Err(FactoryError::AlreadyExists { .. })
        ));

        // Overlong role.
        let mut long_role = FactoryBlueprint::new("LongRole", None);
        long_role.units.push(UnitSpec {
            title: "U1".into(),
            role: "r".repeat(MAX_UNIT_ROLE_CHARS + 1),
            ..UnitSpec::default()
        });
        assert!(matches!(
            store.import_blueprint(&long_role, None),
            Err(FactoryError::UnitRoleTooLong)
        ));

        // Duplicate unit titles.
        let mut dup_units = FactoryBlueprint::new("DupUnits", None);
        dup_units.units.push(UnitSpec {
            title: "API".into(),
            role: "First".into(),
            ..UnitSpec::default()
        });
        dup_units.units.push(UnitSpec {
            title: "api".into(),
            role: "Second".into(),
            ..UnitSpec::default()
        });
        assert!(matches!(
            store.import_blueprint(&dup_units, None),
            Err(FactoryError::DuplicateUnitTitle { .. })
        ));

        assert_eq!(store, before);

        // Importing under another name succeeds.
        let renamed = store.import_blueprint(&taken, Some("Acme Copy")).unwrap();
        assert_eq!(renamed.name, "Acme Copy");
        assert!(store.blueprint("Acme Copy").is_some());
    }

    fn arb_unit(idx: usize) -> impl Strategy<Value = UnitSpec> {
        (
            "[a-zA-Z0-9 _-]{1,12}",
            "[a-zA-Z0-9日本🦀 \t\n]{1,40}",
            proptest::collection::vec("/docs/[a-z0-9]{1,8}\\.md", 0..3),
            any::<bool>(),
            prop_oneof![
                Just((None, None, None)),
                Just((Some("claude-code".into()), Some("opus".into()), None)),
                Just((
                    Some("claude-code".into()),
                    Some("sonnet".into()),
                    Some("high".into()),
                )),
            ],
        )
            .prop_map(
                move |(title_part, role, docs, sub, (agent_id, model, effort))| UnitSpec {
                    title: format!("U{idx}-{title_part}"),
                    role: format!("R{role}E"),
                    attached_documents: docs,
                    work_in_sub_unit: sub,
                    agent_id,
                    model,
                    effort,
                },
            )
    }

    fn arb_blueprint() -> impl Strategy<Value = FactoryBlueprint> {
        (
            "[a-zA-Z0-9 _./-]{1,20}",
            proptest::option::of("/work/[a-z0-9_-]{1,12}"),
            prop_oneof![
                Just((None, None)),
                Just((Some("opus".into()), None)),
                Just((Some("opus".into()), Some("high".into()))),
            ],
            0usize..4,
        )
            .prop_flat_map(|(name, cwd, (model, effort), count)| {
                let units: Vec<_> = (0..count).map(arb_unit).collect();
                (Just((name, cwd, model, effort)), units)
            })
            .prop_map(|((name, cwd, model, effort), units)| {
                let mut trimmed: String = name.chars().take(MAX_TAB_GROUP_NAME_CHARS).collect();
                if trimmed.trim().is_empty()
                    || trimmed.trim().eq_ignore_ascii_case("all")
                    || trimmed.trim().eq_ignore_ascii_case("ungrouped")
                {
                    trimmed = "Blueprint".into();
                }
                FactoryBlueprint {
                    name: trimmed,
                    cwd,
                    agent_id: "claude-code".into(),
                    model,
                    effort,
                    units,
                }
            })
    }

    proptest! {
        #[test]
        fn export_delete_import_round_trip_preserves_every_saved_blueprint(bp in arb_blueprint()) {
            let dir = TempDir::new().unwrap();
            let store_path = dir.path().join("factories.json");
            let export_dir = dir.path().join("out");
            fs::create_dir(&export_dir).unwrap();

            let (mut store, _) = FactoryStore::load_from_path(store_path.clone());
            let Ok(saved) = store.save_blueprint(&bp, None) else {
                return Ok(());
            };
            store.save().unwrap();

            let exported = export_blueprint(&saved, &export_dir, false, None).unwrap();
            prop_assert_eq!(exported.parent(), Some(export_dir.as_path()));

            store.delete_blueprint(&saved.name).unwrap();
            store.save().unwrap();

            let (mut after_delete, _) = FactoryStore::load_from_path(store_path.clone());
            prop_assert!(after_delete.blueprint(&saved.name).is_none());

            let decoded = read_blueprint(&exported, None).unwrap();
            after_delete.import_blueprint(&decoded, None).unwrap();
            after_delete.save().unwrap();

            let (after_import, _) = FactoryStore::load_from_path(store_path);
            prop_assert_eq!(after_import.blueprint(&saved.name), Some(&saved));
        }
    }
}
