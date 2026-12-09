//! Resolved local view of an installed snapshot (`store/resources`, doc `53`
//! §3.3).
//!
//! ## What this face is for
//!
//! A caller that brings **its own agent runtime** does not need the host's
//! conversation/run surface; it needs the installed resources. Today getting
//! them means downloading the pack and pulling every skill back through
//! `skill/files` + `skill/file` — a second copy on disk. This provider answers
//! the question the caller actually has: *where are the bytes I already
//! installed?*
//!
//! ## Path discipline
//!
//! `root` is the one absolute path in the payload: the immutable snapshot
//! directory under `{work_dir}/agent-store-imports/`. Every other path is
//! POSIX-separated and relative to `root`. The market `live/` tree is never
//! referenced — a refresh replaces it atomically, so a reference into it would
//! dangle.
//!
//! Paths come out of the database (`plugin_snapshot_components.relative_path`),
//! so they are re-validated here before being published: no `..`, no absolute
//! form, no drive letter, no backslash. A row that fails validation is dropped
//! rather than allowed to steer a consumer outside the snapshot.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;

use nomifun_api_types::{
    APP_SERVER_EXPERT_PACK_FORMAT, AppServerExpertAssetRef, AppServerResourceConnector,
    AppServerResourceManifest, AppServerResourcePersona, AppServerResourceSkill,
};
use nomifun_app_server::{ResourceManifestProvider, SnapshotAssetProvider};
use nomifun_common::AppError;
use nomifun_db::{IPluginSnapshotRepository, PluginSnapshotComponentRow, PluginSnapshotRow};

/// Reads installed-component rows and the snapshot header, and projects them
/// into [`AppServerResourceManifest`].
#[derive(Clone)]
pub struct AppServerResourceManifests {
    snapshot_root: PathBuf,
    repo: Arc<dyn IPluginSnapshotRepository>,
    /// Optional: the snapshot-asset face already walks `avatars/`, `bin/` and
    /// `scripts/` with its own path rules, so the manifest borrows that listing
    /// instead of re-implementing the walk. `None` publishes an empty list.
    assets: Option<Arc<dyn SnapshotAssetProvider>>,
}

impl AppServerResourceManifests {
    pub fn new(
        snapshot_root: PathBuf,
        repo: Arc<dyn IPluginSnapshotRepository>,
        assets: Option<Arc<dyn SnapshotAssetProvider>>,
    ) -> Self {
        Self { snapshot_root, repo, assets }
    }
}

#[async_trait]
impl ResourceManifestProvider for AppServerResourceManifests {
    async fn manifest(&self, snapshot_id: &str) -> Result<AppServerResourceManifest, AppError> {
        let snapshot = self
            .repo
            .get_by_snapshot_id(snapshot_id)
            .await
            .map_err(|error| AppError::Internal(format!("read snapshot {snapshot_id}: {error}")))?
            .ok_or_else(|| AppError::NotFound(format!("snapshot {snapshot_id} not found")))?;

        let rows = self
            .repo
            .list_installation_state(Some(snapshot_id))
            .await
            .map_err(|error| {
                AppError::Internal(format!("read install state for {snapshot_id}: {error}"))
            })?;

        let root = std::path::absolute(self.snapshot_root.join(snapshot_id)).map_err(|error| {
            AppError::Internal(format!("resolve snapshot root for {snapshot_id}: {error}"))
        })?;
        if !root.is_dir() {
            // A row that says installed with no bytes behind it is a defect on
            // this host, not a caller mistake — but the caller can do nothing
            // with either, so report it as "not found" with a precise message.
            return Err(AppError::NotFound(format!(
                "snapshot {snapshot_id} is recorded as installed but its content is missing at {}",
                root.display()
            )));
        }

        let (assets, assets_truncated) = match &self.assets {
            Some(provider) => {
                let listing = provider.assets(snapshot_id).await.map_err(|error| {
                    AppError::Internal(format!("list snapshot assets for {snapshot_id}: {error:?}"))
                })?;
                (listing.assets, listing.truncated)
            }
            None => (Vec::new(), false),
        };

        project(&snapshot, &rows, &root, assets, assets_truncated)
    }
}

/// Pure projection: rows + snapshot header → manifest.
///
/// Split out from the provider so the mapping rules — the installed filter, the
/// path validation and the deterministic order — are testable without a
/// database or a filesystem.
fn project(
    snapshot: &PluginSnapshotRow,
    rows: &[PluginSnapshotComponentRow],
    root: &Path,
    assets: Vec<AppServerExpertAssetRef>,
    assets_truncated: bool,
) -> Result<AppServerResourceManifest, AppError> {
    let installed: Vec<&PluginSnapshotComponentRow> =
        rows.iter().filter(|row| row.installed == 1).collect();
    if installed.is_empty() {
        // The manifest describes the *installed* view. An imported but
        // uninstalled snapshot has no resource view to publish, and saying so
        // with `not_found` keeps one code for "nothing installed here".
        return Err(AppError::NotFound(format!(
            "snapshot {} is not installed",
            snapshot.snapshot_id
        )));
    }

    let mut personas = Vec::new();
    let mut skills = Vec::new();
    let mut connectors = Vec::new();

    for row in &installed {
        match row.kind.as_str() {
            "agent" | "team" => {
                let Some(path) = relative_path(row.relative_path.as_deref()) else {
                    continue;
                };
                personas.push(AppServerResourcePersona {
                    id: row.component_id.clone(),
                    name: row.name.clone(),
                    path,
                });
            }
            "skill" => {
                let Some(manifest_path) = relative_path(row.relative_path.as_deref()) else {
                    continue;
                };
                let Some(directory) = skill_directory(&manifest_path) else {
                    continue;
                };
                skills.push(AppServerResourceSkill {
                    id: row.component_id.clone(),
                    name: row.name.clone(),
                    path: directory,
                    icon: payload_string(&row.payload_json, "avatar")
                        .and_then(|value| relative_path(Some(&value))),
                });
            }
            "connector" => {
                connectors.push(AppServerResourceConnector {
                    id: row.component_id.clone(),
                    name: row.name.clone(),
                    mcp_server_id: runtime_ref_field(row.runtime_ref.as_deref(), "mcp_server_id"),
                    enabled: row.disabled == 0,
                });
            }
            // Other kinds (command/hook/lsp/credential/dependency/script) have
            // no resource view in this contract.
            _ => {}
        }
    }

    // Deterministic order: the same install must serialize identically, so a
    // caller can cache by digest without churn.
    personas.sort_by(|left, right| left.name.cmp(&right.name).then_with(|| left.id.cmp(&right.id)));
    skills.sort_by(|left, right| left.name.cmp(&right.name).then_with(|| left.id.cmp(&right.id)));
    connectors
        .sort_by(|left, right| left.name.cmp(&right.name).then_with(|| left.id.cmp(&right.id)));

    Ok(AppServerResourceManifest {
        snapshot_id: snapshot.snapshot_id.clone(),
        version: snapshot.version.clone(),
        pack_format: APP_SERVER_EXPERT_PACK_FORMAT,
        root: root.to_string_lossy().into_owned(),
        content_digest: snapshot.content_digest.clone(),
        personas,
        skills,
        assets,
        assets_truncated,
        connectors,
    })
}

/// Normalize a snapshot-relative path for publication, or reject it.
///
/// Returns `None` for anything that could escape the snapshot: absolute paths,
/// drive letters (`C:` / `file:`), `..` segments or an empty result. Backslashes
/// are normalized to `/` because the wire is POSIX-separated; a stored row on
/// Windows may still carry them.
fn relative_path(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() || raw.starts_with('/') || raw.starts_with('\\') {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return None;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// The skill **directory** a manifest row points at (`skills/<slug>/SKILL.md`
/// → `skills/<slug>`). A single-skill snapshot stores `<dir>/SKILL.md` at the
/// root, for which the parent is the directory itself.
fn skill_directory(manifest_path: &str) -> Option<String> {
    let (directory, _file) = manifest_path.rsplit_once('/')?;
    if directory.is_empty() {
        None
    } else {
        Some(directory.to_owned())
    }
}

/// One string field of a stored component payload, when readable.
fn payload_string(payload_json: &str, key: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(payload_json)
        .ok()?
        .get(key)?
        .as_str()
        .map(str::to_owned)
        .filter(|value| !value.is_empty())
}

/// One string field of a stored `runtime_ref` JSON, when readable.
fn runtime_ref_field(runtime_ref: Option<&str>, key: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(runtime_ref?)
        .ok()?
        .get(key)?
        .as_str()
        .map(str::to_owned)
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> PluginSnapshotRow {
        PluginSnapshotRow {
            id: 1,
            snapshot_id: "snap-1".to_owned(),
            name: "Team Tools".to_owned(),
            version: "1.2.0".to_owned(),
            source_kind: "workbuddy-skill-market".to_owned(),
            source_uri: None,
            plugin_id: "team-tools".to_owned(),
            declared_version: "1.2.0".to_owned(),
            resolved_revision: None,
            content_digest: "sha256:abc".to_owned(),
            status: "completed".to_owned(),
            imported_at: 0,
            updated_at: 0,
            marketplace_id: None,
            entry_name: None,
            source_revision: None,
        }
    }

    fn row(
        component_id: &str,
        kind: &str,
        name: &str,
        relative_path: Option<&str>,
        installed: i64,
    ) -> PluginSnapshotComponentRow {
        PluginSnapshotComponentRow {
            id: 0,
            snapshot_id: "snap-1".to_owned(),
            component_id: component_id.to_owned(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            relative_path: relative_path.map(str::to_owned),
            compatibility_json: "{}".to_owned(),
            payload_json: "{}".to_owned(),
            installed,
            disabled: 0,
            installed_at: None,
            preset_id: None,
            runtime_ref: None,
        }
    }

    fn root() -> PathBuf {
        PathBuf::from("C:\\data\\agent-store-imports\\snap-1")
    }

    #[test]
    fn only_installed_components_appear() {
        let rows = vec![
            row("wb-x-lead", "agent", "Lead", Some("agents/lead.md"), 1),
            row("wb-x-demo", "skill", "demo", Some("skills/demo/SKILL.md"), 1),
            row("wb-x-off", "skill", "off", Some("skills/off/SKILL.md"), 0),
        ];
        let manifest = project(&snapshot(), &rows, &root(), Vec::new(), false).expect("manifest");

        assert_eq!(manifest.snapshot_id, "snap-1");
        assert_eq!(manifest.version, "1.2.0");
        assert_eq!(manifest.pack_format, APP_SERVER_EXPERT_PACK_FORMAT);
        assert_eq!(manifest.root, root().to_string_lossy());
        assert_eq!(manifest.personas.len(), 1);
        assert_eq!(manifest.personas[0].path, "agents/lead.md");
        assert_eq!(manifest.skills.len(), 1);
        assert_eq!(manifest.skills[0].path, "skills/demo");
    }

    #[test]
    fn an_import_with_nothing_installed_is_not_found() {
        let rows = vec![row("wb-x-demo", "skill", "demo", Some("skills/demo/SKILL.md"), 0)];
        let error = project(&snapshot(), &rows, &root(), Vec::new(), false).expect_err("not installed");
        assert!(matches!(error, AppError::NotFound(_)), "got {error:?}");
    }

    #[test]
    fn paths_that_escape_the_snapshot_are_dropped() {
        let rows = vec![
            row("wb-x-bad", "skill", "bad", Some("../../etc/passwd"), 1),
            row("wb-x-abs", "agent", "Abs", Some("C:\\Windows\\System32\\x.md"), 1),
            row("wb-x-ok", "skill", "ok", Some("skills/ok/SKILL.md"), 1),
        ];
        let manifest = project(&snapshot(), &rows, &root(), Vec::new(), false).expect("manifest");

        assert_eq!(manifest.skills.len(), 1);
        assert_eq!(manifest.skills[0].path, "skills/ok");
        assert!(manifest.personas.is_empty());
    }

    #[test]
    fn output_order_is_deterministic() {
        let rows = vec![
            row("wb-x-b", "skill", "beta", Some("skills/beta/SKILL.md"), 1),
            row("wb-x-a", "skill", "alpha", Some("skills/alpha/SKILL.md"), 1),
        ];
        let manifest = project(&snapshot(), &rows, &root(), Vec::new(), false).expect("manifest");
        let names: Vec<&str> = manifest.skills.iter().map(|skill| skill.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "beta"]);
    }

    #[test]
    fn connectors_carry_registration_and_enabled_state() {
        let mut disabled = row("wb-x-gh", "connector", "github", None, 1);
        disabled.disabled = 1;
        disabled.runtime_ref =
            Some(r#"{"type":"connector","mcp_server_id":"srv-1"}"#.to_owned());
        let rows = vec![row("wb-x-mail", "connector", "mail", None, 1), disabled];

        let manifest = project(&snapshot(), &rows, &root(), Vec::new(), false).expect("manifest");
        assert_eq!(manifest.connectors.len(), 2);
        // Sorted by name: github before mail.
        assert_eq!(manifest.connectors[0].name, "github");
        assert_eq!(manifest.connectors[0].mcp_server_id.as_deref(), Some("srv-1"));
        assert!(!manifest.connectors[0].enabled);
        assert_eq!(manifest.connectors[1].name, "mail");
        assert_eq!(manifest.connectors[1].mcp_server_id, None);
        assert!(manifest.connectors[1].enabled);
    }

    #[test]
    fn skill_icon_comes_from_the_payload_avatar() {
        let mut skill = row("wb-x-demo", "skill", "demo", Some("skills/demo/SKILL.md"), 1);
        skill.payload_json = r#"{"avatar":"assets/icon.png"}"#.to_owned();
        let rows = vec![skill];

        let manifest = project(&snapshot(), &rows, &root(), Vec::new(), false).expect("manifest");
        assert_eq!(manifest.skills[0].icon.as_deref(), Some("assets/icon.png"));
    }

    #[test]
    fn asset_truncation_is_reported_not_hidden() {
        let rows = vec![row("wb-x-demo", "skill", "demo", Some("skills/demo/SKILL.md"), 1)];
        let manifest = project(&snapshot(), &rows, &root(), Vec::new(), true).expect("manifest");
        assert!(manifest.assets_truncated);
    }

    #[test]
    fn relative_path_rejects_escapes_and_normalizes() {
        assert_eq!(
            relative_path(Some("skills/demo/SKILL.md")).as_deref(),
            Some("skills/demo/SKILL.md")
        );
        assert_eq!(
            relative_path(Some("skills\\demo\\SKILL.md")).as_deref(),
            Some("skills/demo/SKILL.md")
        );
        assert_eq!(relative_path(Some("./skills/demo")), Some("skills/demo".into()));
        assert_eq!(relative_path(Some("../outside")), None);
        assert_eq!(relative_path(Some("skills/../../outside")), None);
        assert_eq!(relative_path(Some("/absolute/path")), None);
        assert_eq!(relative_path(Some(r"C:\windows\system32")), None);
        assert_eq!(relative_path(Some("  ")), None);
        assert_eq!(relative_path(None), None);
    }

    #[test]
    fn skill_directory_takes_the_parent_of_the_manifest() {
        assert_eq!(skill_directory("skills/demo/SKILL.md").as_deref(), Some("skills/demo"));
        assert_eq!(skill_directory("demo/SKILL.md").as_deref(), Some("demo"));
        assert_eq!(skill_directory("SKILL.md"), None);
    }

    #[test]
    fn payload_and_runtime_ref_fields_are_tolerant() {
        assert_eq!(
            payload_string(r#"{"avatar":"assets/icon.png"}"#, "avatar").as_deref(),
            Some("assets/icon.png")
        );
        assert_eq!(payload_string("not json", "avatar"), None);
        assert_eq!(payload_string("{}", "avatar"), None);
        assert_eq!(
            runtime_ref_field(
                Some(r#"{"type":"connector","mcp_server_id":"srv-1"}"#),
                "mcp_server_id"
            )
            .as_deref(),
            Some("srv-1")
        );
        assert_eq!(runtime_ref_field(None, "mcp_server_id"), None);
    }
}
