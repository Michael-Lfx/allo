//! App Server Installer adapter for the composition root (`nomifun-app`),
//! mirroring `app_server_importer.rs`.
//!
//! Installation registers imported snapshot components into the runtime:
//! - `skill`      → copied under the managed skills root (`skills/agent-store/`),
//!                  which the system skill scanner already observes;
//! - `agent/team` → a user Preset (PresetService.create) so the preset list and
//!                  agent runs can use it;
//! - `connector`  → an MCP server config (McpRegistrar.upsert) with the
//!                  transport derived from the component payload.
//!
//! The adapter never executes content, never returns absolute source paths,
//! and never carries credential values across the protocol seam.

use std::sync::Arc;

use async_trait::async_trait;

use nomifun_api_types::{
    AppServerInstallComponent, AppServerInstallOutcome, AppServerInstallReplaceResult,
    AppServerInstallRequest, AppServerInstallResult, AppServerInstallState, AppServerInstallStatus,
};
use nomifun_app_server::InstallProvider;
use nomifun_common::AppError;
use nomifun_db::{ComponentRuntimeRef, IPluginSnapshotRepository};
use nomifun_importer::{InstallerConfig, InstallerService};

/// Internal Nomi runtime agent id (`agent_builtin_nomi`). The App Server
/// compatibility surface only allows Presets resolved to a Nomi Runtime
/// Agent, so agent-store presets pin this agent to be runnable.
const NOMI_RUNTIME_AGENT_ID: &str = "0190f5fe-7c00-7a00-8000-000000000114";

/// MCP config seam (kept narrow so tests can fake it; the production adapter
/// wraps `nomifun_mcp::McpConfigService`).
#[async_trait]
pub trait McpRegistrar: Send + Sync {
    /// Upsert an MCP server config by name; returns the server id.
    async fn upsert(&self, name: &str, transport_json: &str) -> Result<String, AppError>;

    /// Remove an MCP server this installer registered.
    ///
    /// Only ever called with the id recorded in the component's `runtime_ref`,
    /// never by name: a name-keyed delete could remove a server the user added
    /// themselves that happens to collide.
    async fn remove(&self, server_id: &str) -> Result<(), AppError>;

    /// Enable or disable a registered MCP server. Idempotent: unlike a toggle,
    /// repeating the call leaves the requested state in place.
    async fn set_enabled(&self, server_id: &str, enabled: bool) -> Result<(), AppError>;
}

/// Preset creation seam (the production adapter wraps
/// `nomifun_preset::PresetService`; tests fake it).
#[async_trait]
pub trait PresetRegistrar: Send + Sync {
    /// `instructions` carries the Agent Markdown body (the persona); store
    /// installs must not drop it or the expert runs with an empty prompt.
    async fn create_agent_store_preset(
        &self,
        name: &str,
        description: Option<&str>,
        instructions: Option<&str>,
        agent_id: Option<&str>,
        model: Option<nomifun_api_types::ModelPreference>,
    ) -> Result<String, AppError>;

    /// Whether a Preset the installer recorded for a component still resolves.
    ///
    /// Install must be re-entrant: `PresetService::create` mints a fresh id
    /// whenever `preset_id` is absent, so a client retry (the natural reaction
    /// to a timeout) would otherwise mint a second Preset and orphan the first,
    /// whose id was overwritten in the record. The recorded id is the only
    /// admissible evidence of reuse — see the reuse branch in `install`.
    ///
    /// `NotFound` answers `false` (the user deleted it by hand; recreate), any
    /// other failure is reported so the caller can surface it.
    async fn preset_exists(&self, preset_id: &str) -> Result<bool, AppError>;

    /// Refresh an existing Preset **in place** (`36` D1).
    ///
    /// An upgrade must not mint a second Preset: the id is what conversations,
    /// ordering state and any external reference point at, so replacing the row
    /// would silently break them — the user would see "one expert upgraded"
    /// where the data says "one vanished, another appeared".
    ///
    /// Only the fields a snapshot owns are written (name / description /
    /// instructions / bound agent / model). Everything else on the Preset —
    /// skills, tags, knowledge, and the enable state, which lives elsewhere —
    /// stays exactly as the user left it. The caller passes the id it inherited
    /// from the previous version, never a name lookup.
    async fn update_agent_store_preset(
        &self,
        preset_id: &str,
        name: &str,
        description: Option<&str>,
        instructions: Option<&str>,
        agent_id: Option<&str>,
        model: Option<nomifun_api_types::ModelPreference>,
    ) -> Result<(), AppError>;

    /// Delete a Preset this installer created (uninstall).
    ///
    /// Only ever called with the id recorded for the component. A Preset that
    /// is already gone is not an error — uninstall is re-entrant.
    async fn delete_preset(&self, preset_id: &str) -> Result<(), AppError>;

    /// Enable or disable a Preset this installer created. Idempotent.
    ///
    /// Disabling here is what makes `install/disable` real for an expert: the
    /// run paths resolve through `PresetService`, which refuses a disabled
    /// Preset, so no run-path change is needed for the flag to bite.
    async fn set_preset_enabled(&self, preset_id: &str, enabled: bool) -> Result<(), AppError>;
}

/// Production MCP registrar over `nomifun_mcp::McpConfigService`.
pub struct AppServerMcpRegistrar {
    config: nomifun_mcp::McpConfigService,
}

impl AppServerMcpRegistrar {
    pub fn new(config: nomifun_mcp::McpConfigService) -> Self {
        Self { config }
    }
}

#[async_trait]
impl McpRegistrar for AppServerMcpRegistrar {
    async fn upsert(&self, name: &str, transport_json: &str) -> Result<String, AppError> {
        let request: nomifun_api_types::CreateMcpServerRequest =
            serde_json::from_str(&serde_json::json!({
                "name": name,
                "transport": serde_json::from_str::<serde_json::Value>(transport_json)
                    .unwrap_or_else(|_| serde_json::json!({ "type": "http", "url": "" })),
            })
            .to_string())
            .map_err(|error| AppError::Internal(format!("mcp upsert request: {error}")))?;
        let response = self
            .config
            .add_server(request)
            .await
            .map_err(|error| AppError::Internal(format!("mcp upsert: {error}")))?;
        Ok(response.mcp_server_id.to_string())
    }

    async fn remove(&self, server_id: &str) -> Result<(), AppError> {
        let parsed = nomifun_api_types::McpServerId::parse(server_id)
            .map_err(|error| AppError::BadRequest(format!("invalid connector id: {error}")))?;
        // `delete_server` reports a missing row as `McpError::NotFound`, which
        // `From<McpError> for AppError` preserves — the uninstall path reads
        // that as "already released".
        self.config.delete_server(&parsed).await.map_err(AppError::from)?;
        Ok(())
    }

    async fn set_enabled(&self, server_id: &str, enabled: bool) -> Result<(), AppError> {
        let parsed = nomifun_api_types::McpServerId::parse(server_id)
            .map_err(|error| AppError::BadRequest(format!("invalid connector id: {error}")))?;
        self.config
            .set_server_enabled(&parsed, enabled)
            .await
            .map_err(AppError::from)?;
        Ok(())
    }
}

/// Production preset registrar over `nomifun_preset::PresetService`.
pub struct AppServerPresetRegistrar {
    service: Arc<nomifun_preset::PresetService>,
}

impl AppServerPresetRegistrar {
    pub fn new(service: Arc<nomifun_preset::PresetService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl PresetRegistrar for AppServerPresetRegistrar {
    async fn create_agent_store_preset(
        &self,
        name: &str,
        description: Option<&str>,
        instructions: Option<&str>,
        agent_id: Option<&str>,
        model: Option<nomifun_api_types::ModelPreference>,
    ) -> Result<String, AppError> {
        let response = self
            .service
            .create(nomifun_api_types::CreatePresetRequest {
                preset_id: None,
                name: name.to_owned(),
                description: description.map(str::to_owned),
                routing_description: None,
                instructions: instructions.unwrap_or_default().to_owned(),
                avatar: None,
                fallback_allowed: false,
                targets: vec![],
                agent_preferences: agent_id
                    .map(|agent_id| vec![nomifun_api_types::AgentPreference {
                        agent_id: agent_id.to_owned(),
                        required: true,
                    }])
                    .unwrap_or_default(),
                model_preferences: model.into_iter().collect(),
                included_skills: vec![],
                excluded_auto_skills: vec![],
                knowledge_policy: Default::default(),
                knowledge_bases: vec![],
                mcp_server_ids: vec![],
                examples: vec![],
                examples_i18n: Default::default(),
                audience_tag_ids: vec![],
                scenario_tag_ids: vec![],
                name_i18n: Default::default(),
                description_i18n: Default::default(),
                instructions_i18n: Default::default(),
            })
            .await?;
        Ok(response.preset_id.clone())
    }

    async fn preset_exists(&self, preset_id: &str) -> Result<bool, AppError> {
        match self.service.get(preset_id).await {
            Ok(_) => Ok(true),
            Err(AppError::NotFound(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn update_agent_store_preset(
        &self,
        preset_id: &str,
        name: &str,
        description: Option<&str>,
        instructions: Option<&str>,
        agent_id: Option<&str>,
        model: Option<nomifun_api_types::ModelPreference>,
    ) -> Result<(), AppError> {
        // Field-for-field the same projection `create_agent_store_preset`
        // writes, so an upgraded Preset is indistinguishable from a freshly
        // installed one at the same version. `UpdatePresetRequest` is a patch:
        // `None` keeps, `Some` overrides — which also means a description the new
        // version dropped cannot be cleared through this seam (the DTO has no
        // "set to None" form). Instructions can: they are always written.
        self.service
            .update(
                preset_id,
                nomifun_api_types::UpdatePresetRequest {
                    name: Some(name.to_owned()),
                    description: description.map(str::to_owned),
                    instructions: Some(instructions.unwrap_or_default().to_owned()),
                    agent_preferences: Some(
                        agent_id
                            .map(|agent_id| {
                                vec![nomifun_api_types::AgentPreference {
                                    agent_id: agent_id.to_owned(),
                                    required: true,
                                }]
                            })
                            .unwrap_or_default(),
                    ),
                    model_preferences: Some(model.into_iter().collect()),
                    ..Default::default()
                },
            )
            .await
            .map(|_| ())
    }

    async fn delete_preset(&self, preset_id: &str) -> Result<(), AppError> {
        match self.service.delete(preset_id).await {
            // Already gone: the state the caller asked for.
            Err(AppError::NotFound(_)) => Ok(()),
            other => other,
        }
    }

    async fn set_preset_enabled(&self, preset_id: &str, enabled: bool) -> Result<(), AppError> {
        self.service
            .set_state(
                preset_id,
                nomifun_api_types::SetPresetStateRequest {
                    enabled: Some(enabled),
                    ..Default::default()
                },
            )
            .await?;
        Ok(())
    }
}

/// The runtime references a replacement carries over from the snapshot it
/// supersedes (`36` D1/D5).
///
/// A new snapshot's component rows are freshly written, so they know nothing
/// about the Preset the previous version registered. That recorded id is the
/// only admissible evidence for upgrading in place: adopting a Preset by *name*
/// is unsafe, because two snapshots may legitimately declare the same display
/// name and the second install would silently rebind the component to the other
/// snapshot's Preset. The caller that owns both snapshots therefore hands it
/// over explicitly.
///
/// Only Presets need it. Connectors are upserted by name, so the new row lands
/// on the same `mcp_servers` row and the two rows agree without any hint — the
/// shared-artifact check sees it.
#[derive(Debug, Default, Clone)]
struct Handover {
    /// component id → the Preset id the previous version recorded for it.
    preset_ids: std::collections::HashMap<String, String>,
}

impl Handover {
    /// What the old snapshot's rows recorded, for the components it had
    /// actually installed.
    fn from_rows(rows: &[nomifun_db::PluginSnapshotComponentRow]) -> Self {
        let preset_ids = rows
            .iter()
            .filter(|row| row.installed == 1)
            .filter_map(|row| {
                recorded_preset_id(Some(row)).map(|id| (row.component_id.clone(), id.to_owned()))
            })
            .collect();
        Self { preset_ids }
    }

    fn preset_id(&self, component_id: &str) -> Option<&str> {
        self.preset_ids.get(component_id).map(String::as_str)
    }
}

/// Which host profile an install runs under (doc `53` §3.6).
///
/// `Full` is every agent-hosting build: skills are copied into an independent
/// managed tree and experts become Presets so the Nomi runtime can run them.
/// `StoreCore` is the Agent Store resource host: the caller brings its own
/// agent, so installs register what that agent consumes — skills as zero-byte
/// hard links, experts as snapshot-pack references with **no Preset**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstallProfile {
    #[default]
    Full,
    StoreCore,
}

/// Composition-root Installer. Owns the runtime seams; the InstallerService in
/// `nomifun-importer` owns the copy primitive.
#[derive(Clone)]
pub struct AppServerInstallProvider {
    installer: InstallerService,
    repo: Arc<dyn IPluginSnapshotRepository>,
    presets: Arc<dyn PresetRegistrar>,
    mcp: Arc<dyn McpRegistrar>,
    profile: InstallProfile,
}

impl AppServerInstallProvider {
    pub fn new(
        snapshot_root: std::path::PathBuf,
        skills_root: std::path::PathBuf,
        repo: Arc<dyn IPluginSnapshotRepository>,
        presets: Arc<dyn PresetRegistrar>,
        mcp: Arc<dyn McpRegistrar>,
    ) -> Self {
        Self::new_with_profile(snapshot_root, skills_root, repo, presets, mcp, InstallProfile::Full)
    }

    pub fn new_with_profile(
        snapshot_root: std::path::PathBuf,
        skills_root: std::path::PathBuf,
        repo: Arc<dyn IPluginSnapshotRepository>,
        presets: Arc<dyn PresetRegistrar>,
        mcp: Arc<dyn McpRegistrar>,
        profile: InstallProfile,
    ) -> Self {
        let installer = InstallerService::new(InstallerConfig { snapshot_root, skills_root });
        Self { installer, repo, presets, mcp, profile }
    }

    /// Flip the recorded flag *and* the runtime state it is supposed to mean.
    ///
    /// Before this, a disable only wrote `plugin_snapshot_components.disabled`,
    /// which nothing on the runtime side reads: a "disabled" connector stayed
    /// enabled in `mcp_servers`, and a "disabled" expert still ran. The flag and
    /// the runtime now move together.
    ///
    /// The flag only flips for components whose runtime state actually moved.
    /// Flipping it regardless would put the catalogue back in the business of
    /// claiming a state the runtime never entered — the same defect being fixed
    /// here, one layer up.
    ///
    /// `skill` is the documented exception: the skill corpus is plain
    /// directories with no state to flip, so for a skill the flag stays a
    /// catalogue marker (see `05` §4.5), and it is reported as such on the wire.
    async fn set_components_runtime_enabled(
        &self,
        snapshot_id: &str,
        component_ids: &[String],
        enabled: bool,
    ) -> Result<AppServerInstallStatus, AppError> {
        if component_ids.is_empty() {
            return Err(AppError::BadRequest(
                "install/disable and install/enable require explicit component ids".into(),
            ));
        }
        let rows = self
            .repo
            .list_installation_state(Some(snapshot_id))
            .await
            .map_err(AppError::from)?;
        let mut moved: Vec<String> = Vec::new();
        let mut outcomes: Vec<AppServerInstallOutcome> = Vec::new();
        for row in rows
            .iter()
            .filter(|row| component_ids.iter().any(|id| id == &row.component_id))
        {
            if row.installed != 1 {
                // Nothing is registered, so there is no runtime state to move and
                // the flag would describe nothing.
                tracing::warn!(
                    snapshot_id,
                    component_id = %row.component_id,
                    "ignoring enable/disable for a component that is not installed"
                );
                outcomes.push(skipped_outcome(
                    &row.component_id,
                    &row.kind,
                    "component_not_installed",
                    "component is not installed; there is no runtime state to move",
                ));
                continue;
            }
            let runtime_type = runtime_ref(row)
                .and_then(|runtime| {
                    runtime.get("type").and_then(|value| value.as_str()).map(str::to_owned)
                })
                .unwrap_or_default();
            match set_component_runtime_enabled(&*self.presets, &*self.mcp, row, enabled).await {
                Ok(()) => {
                    moved.push(row.component_id.clone());
                    // A skill has no runtime state to move, so the flag stays a
                    // catalogue marker and the outcome says so rather than
                    // implying the skill stopped (or started) being usable.
                    if runtime_type == "skill" {
                        outcomes.push(AppServerInstallOutcome {
                            component_id: row.component_id.clone(),
                            kind: row.kind.clone(),
                            action: "marked".to_owned(),
                            ok: true,
                            code: Some("skill_disable_flag_only".to_owned()),
                            message: Some(if enabled {
                                "the skill corpus has no enable state; this clears a catalogue \
                                 marker only — the skill was never unavailable"
                                    .to_owned()
                            } else {
                                "the skill corpus has no enable state; this is a catalogue marker \
                                 only — uninstall to remove the skill from the runtime"
                                    .to_owned()
                            }),
                        });
                    } else if runtime_type == "expert-pack" {
                        // `store-core`: an expert is a snapshot reference with no
                        // execution binding on this host (doc `53` §3.2), so the
                        // flag is a catalogue marker — claiming "enabled" would
                        // describe a runtime state that does not exist here.
                        outcomes.push(AppServerInstallOutcome {
                            component_id: row.component_id.clone(),
                            kind: row.kind.clone(),
                            action: "marked".to_owned(),
                            ok: true,
                            code: Some("expert_pack_flag_only".to_owned()),
                            message: Some(
                                "this host registers the pack but owns no execution binding; \
                                 the flag is a catalogue marker only"
                                    .to_owned(),
                            ),
                        });
                    } else {
                        outcomes.push(ok_outcome(
                            &row.component_id,
                            &row.kind,
                            if enabled { "enabled" } else { "disabled" },
                        ));
                    }
                }
                Err(failure) => {
                    tracing::warn!(
                        snapshot_id,
                        component_id = %row.component_id,
                        code = failure.code,
                        message = %failure.message,
                        "could not move the runtime state; leaving the recorded flag alone"
                    );
                    outcomes.push(failed_outcome(&row.component_id, &row.kind, &failure));
                }
            }
        }
        if !moved.is_empty() {
            let ids: Vec<&str> = moved.iter().map(String::as_str).collect();
            self.repo
                .set_components_disabled(snapshot_id, &ids, !enabled)
                .await
                .map_err(AppError::from)?;
        }
        let mut status = self.status(snapshot_id).await?;
        status.errors = outcome_errors(&outcomes);
        status.outcomes = outcomes;
        Ok(status)
    }

    /// The install pipeline, with the runtime references an upgrade inherits
    /// from the snapshot it supersedes (`36` D1/D5).
    ///
    /// `handover` is empty for a standalone install: a component only ever
    /// adopts another snapshot's Preset / MCP server row when a caller that
    /// owns both snapshots says so.
    async fn install_with_handover(
        &self,
        request: AppServerInstallRequest,
        handover: &Handover,
    ) -> Result<AppServerInstallResult, AppError> {
        let snapshot_id = request.snapshot_id;
        let snapshot = self
            .repo
            .get_by_snapshot_id(&snapshot_id)
            .await
            .map_err(AppError::from)?
            .ok_or_else(|| AppError::NotFound(format!("snapshot {snapshot_id} not found")))?;

        let components = self.repo.get_components(&snapshot_id).await.map_err(AppError::from)?;
        let mut skipped = Vec::new();
        let mut warnings = Vec::new();
        let mut outcomes: Vec<AppServerInstallOutcome> = Vec::new();

        // What this snapshot already registered on this host. Install is
        // re-entrant, so every kind consults this before creating anything:
        // `PresetService::create` mints a new id when none is given, and the
        // MCP registrar upserts by name. Both are only idempotent if the
        // *recorded* reference is honoured (see the agent/team branch).
        let installed_state: std::collections::HashMap<String, nomifun_db::PluginSnapshotComponentRow> =
            self.repo
                .list_installation_state(Some(&snapshot_id))
                .await
                .map_err(AppError::from)?
                .into_iter()
                .map(|row| (row.component_id.clone(), row))
                .collect();

        // Registrations accumulate as owned strings first; the borrowed
        // ComponentRuntimeRef vec is built last inside one scope so the
        // borrows outlive only the repo write.
        struct Pending {
            component_id: String,
            runtime_type: &'static str,
            location: String,
            mcp_server_id: Option<String>,
        }
        let mut pending: Vec<Pending> = Vec::new();

        // 1. skills → managed skills root
        //
        // `StoreCore` links instead of copying (doc `53` §3.3): the caller's
        // own agent reads the bytes in place, so a second physical copy would
        // have no reader. The layout is identical, which is what keeps
        // `skill/list` and `skill/files` unchanged (S4).
        let materialized = match self.profile {
            InstallProfile::StoreCore => {
                self.installer.materialize_skills_linked(&snapshot_id).await
            }
            InstallProfile::Full => self.installer.materialize_skills(&snapshot_id).await,
        }
        .map_err(|error| AppError::Internal(error.to_string()))?;
        for location in &materialized.skills {
            let suffix = format!("{}/SKILL.md", location.slug);
            let component_id = components
                .iter()
                .find(|component| {
                    if component.kind != "skill" {
                        return false;
                    }
                    // Nested skills: `skills/<slug>/SKILL.md` matches by path.
                    // Single-skill snapshots keep `SKILL.md` at the snapshot
                    // root but record `<slug>/SKILL.md`; match by name as a
                    // fallback so those still register.
                    let by_path = component
                        .relative_path
                        .as_deref()
                        .map(|rel| rel.ends_with(&suffix))
                        .unwrap_or(false);
                    by_path || component.name == location.slug
                })
                .map(|component| (component.component_id.clone(), component.kind.clone()));
            match component_id {
                Some((component_id, kind)) => {
                    // Every registered component gets a report line, skills
                    // included. Skipping it here made `installed_count` and
                    // `outcomes` disagree: a snapshot of nothing but skills
                    // reported `installed_count: 1` with an empty list, so a
                    // caller branching on the report saw a successful install
                    // as no install at all.
                    let action = if installed_state
                        .get(&component_id)
                        .is_some_and(|row| row.installed == 1)
                    {
                        // Already recorded as installed: the runtime artifact
                        // was re-materialized in place, not created afresh.
                        "reused"
                    } else {
                        "created"
                    };
                    outcomes.push(ok_outcome(&component_id, &kind, action));
                    pending.push(Pending {
                        component_id,
                        runtime_type: "skill",
                        location: location.location.display().to_string(),
                        mcp_server_id: None,
                    });
                }
                None => {
                    // The snapshot materialized a skill that no component row
                    // claims. It is on disk but unregistered and therefore
                    // unremovable through `install/uninstall` — say so.
                    skipped.push(format!("skill:{}", location.slug));
                    outcomes.push(skipped_outcome(
                        &format!("skill:{}", location.slug),
                        "skill",
                        "source_component_unmatched",
                        "materialized skill has no matching component row in the snapshot",
                    ));
                }
            }
        }

        // 2. agent/team → Preset. The agent-store preset binds the internal
        // Nomi runtime agent (`agent_builtin_nomi`, the only runtime type the
        // App Server compatibility surface accepts) so `agent/run` can resolve
        // it to a Nomi Runtime Agent; the model stays unbound and the run
        // layer falls back to the owner's first enabled provider/model.
        //
        // Re-entrancy: a component that already owns a Preset keeps it. The
        // recorded id is the only admissible evidence — adopting a Preset by
        // *name* is unsafe, because two snapshots may legitimately declare the
        // same display name and the second install would silently rebind this
        // component to the other snapshot's Preset.
        //
        // There are two admissible sources for that id (`36` D1): this
        // snapshot's own row (a re-entrant install, which touches nothing) and
        // the row handed over by the snapshot being replaced (an upgrade, which
        // refreshes the content in place and keeps the id).
        for component in &components {
            if component.kind != "agent" && component.kind != "team" {
                continue;
            }
            // `StoreCore` (doc `53` §3.2): record the pack, create no Preset.
            // The caller's own agent resolves the definition from the snapshot
            // through `store/resources`, so a Preset would be a row nothing
            // reads — and an execution binding this host does not own.
            if self.profile == InstallProfile::StoreCore {
                let already_installed = installed_state
                    .get(&component.component_id)
                    .is_some_and(|row| row.installed == 1);
                outcomes.push(ok_outcome(
                    &component.component_id,
                    &component.kind,
                    if already_installed { "reused" } else { "created" },
                ));
                pending.push(Pending {
                    component_id: component.component_id.clone(),
                    runtime_type: "expert-pack",
                    location: snapshot_id.clone(),
                    mcp_server_id: None,
                });
                continue;
            }
            let own = recorded_preset_id(installed_state.get(&component.component_id));
            let inherited = handover.preset_id(&component.component_id);
            let upgrading_in_place = own.is_none() && inherited.is_some();

            let payload = decode_payload(&component.payload_json);
            let description = payload.get("description").and_then(|v| v.as_str());
            let instructions = payload.get("instructions").and_then(|v| v.as_str());
            let preset_name = format!("agent-store: {}", component.name);

            if let Some(preset_id) = own.or(inherited) {
                match self.presets.preset_exists(preset_id).await {
                    Ok(true) if upgrading_in_place => {
                        // Keep the id — conversations, ordering state and any
                        // external reference point at it — and write only the
                        // fields a snapshot owns. The Preset's enable state and
                        // everything the user added to it stay put.
                        match self
                            .presets
                            .update_agent_store_preset(
                                preset_id,
                                &preset_name,
                                description,
                                instructions,
                                Some(NOMI_RUNTIME_AGENT_ID),
                                None,
                            )
                            .await
                        {
                            Ok(()) => {
                                pending.push(Pending {
                                    component_id: component.component_id.clone(),
                                    runtime_type: "preset",
                                    location: preset_id.to_owned(),
                                    mcp_server_id: None,
                                });
                                // `reused`: this component kept the very same
                                // Preset row. "This was an upgrade" is carried by
                                // the store result's `previous_version`.
                                outcomes.push(ok_outcome(&component.component_id, &component.kind, "reused"));
                            }
                            Err(error) => {
                                warnings.push(format!(
                                    "preset update failed for {}: {error}",
                                    component.component_id
                                ));
                                skipped.push(component.component_id.clone());
                                outcomes.push(failed_outcome(
                                    &component.component_id,
                                    &component.kind,
                                    &ComponentFailure::new("preset_update_failed", error.to_string()),
                                ));
                            }
                        }
                        continue;
                    }
                    Ok(true) => {
                        pending.push(Pending {
                            component_id: component.component_id.clone(),
                            runtime_type: "preset",
                            location: preset_id.to_owned(),
                            mcp_server_id: None,
                        });
                        outcomes.push(ok_outcome(&component.component_id, &component.kind, "reused"));
                        continue;
                    }
                    // The user deleted the Preset by hand: recreate it below
                    // rather than leave the component pointing at nothing.
                    Ok(false) => {}
                    Err(error) => {
                        warnings.push(format!(
                            "preset lookup failed for {}: {error}",
                            component.component_id
                        ));
                        skipped.push(component.component_id.clone());
                        outcomes.push(failed_outcome(
                            &component.component_id,
                            &component.kind,
                            &ComponentFailure::new("preset_lookup_failed", error.to_string()),
                        ));
                        continue;
                    }
                }
            }
            match self
                .presets
                .create_agent_store_preset(
                    &preset_name,
                    description,
                    instructions,
                    Some(NOMI_RUNTIME_AGENT_ID),
                    None,
                )
                .await
            {
                Ok(preset_id) => {
                    pending.push(Pending {
                        component_id: component.component_id.clone(),
                        runtime_type: "preset",
                        location: preset_id.clone(),
                        mcp_server_id: None,
                    });
                    outcomes.push(ok_outcome(&component.component_id, &component.kind, "created"));
                }
                Err(error) => {
                    warnings.push(format!("preset create failed for {}: {error}", component.component_id));
                    skipped.push(component.component_id.clone());
                    outcomes.push(failed_outcome(
                        &component.component_id,
                        &component.kind,
                        &ComponentFailure::new("preset_create_failed", error.to_string()),
                    ));
                }
            }
        }

        // 3. connector → MCP server
        for component in &components {
            if component.kind != "connector" {
                continue;
            }
            let payload = decode_payload(&component.payload_json);
            // V1 registers MCP connectors only. `cli` connectors describe a
            // command-line integration (`cli.json` init commands), not an MCP
            // server; projecting their init command into a stdio transport
            // would execute the installer command as a server. Controlled CLI
            // wrapping is Phase 2, so skip with a warning instead of
            // registering a bogus server.
            let connector_kind = payload.get("kind").and_then(|v| v.as_str()).unwrap_or_default();
            if connector_kind == "cli" {
                warnings.push(format!(
                    "cli connector {} is not registered as an MCP server in V1",
                    component.component_id
                ));
                skipped.push(component.component_id.clone());
                outcomes.push(skipped_outcome(
                    &component.component_id,
                    &component.kind,
                    "cli_connector_unsupported",
                    "CLI connectors are not registered as MCP servers in V1",
                ));
                continue;
            }
            let transport_json = connector_transport(&payload);
            let recorded_server_id = installed_state
                .get(&component.component_id)
                .and_then(|row| runtime_ref(row))
                .and_then(|runtime| {
                    runtime_ref_field(&runtime, "mcp_server_id").map(str::to_owned)
                });
            match self.mcp.upsert(&component.name, &transport_json).await {
                Ok(server_id) => {
                    pending.push(Pending {
                        component_id: component.component_id.clone(),
                        runtime_type: "connector",
                        location: component.name.clone(),
                        mcp_server_id: Some(server_id.clone()),
                    });
                    // Upserting by name is the documented behaviour, but if the
                    // name already belonged to a *different* server row this
                    // overwrote it — observable, not silent.
                    match recorded_server_id.as_deref() {
                        Some(previous) if previous != server_id => outcomes.push(
                            AppServerInstallOutcome {
                                component_id: component.component_id.clone(),
                                kind: component.kind.clone(),
                                action: "created".to_owned(),
                                ok: true,
                                code: Some("connector_name_collision".to_owned()),
                                message: Some(format!(
                                    "the connector name was already registered as server {previous}; \
                                     it is now {server_id}"
                                )),
                            },
                        ),
                        _ => outcomes.push(ok_outcome(
                            &component.component_id,
                            &component.kind,
                            "created",
                        )),
                    }
                }
                Err(error) => {
                    warnings.push(format!("connector register failed for {}: {error}", component.component_id));
                    skipped.push(component.component_id.clone());
                    outcomes.push(failed_outcome(
                        &component.component_id,
                        &component.kind,
                        &ComponentFailure::new("connector_register_failed", error.to_string()),
                    ));
                }
            }
        }

        // Re-installing a component the user had disabled must bring the runtime
        // back with it. `mark_components_installed` clears `disabled`, so
        // without this a row would read "enabled" while the Preset / MCP server
        // it refers to is still off — the same catalogue-vs-runtime split the
        // enable/disable path exists to prevent.
        //
        // A component that cannot be re-enabled is dropped from `pending`, so
        // its record keeps saying `disabled` and stays consistent with the
        // runtime instead of the two drifting apart.
        let mut kept: Vec<Pending> = Vec::with_capacity(pending.len());
        for entry in pending {
            let was_disabled = installed_state
                .get(&entry.component_id)
                .is_some_and(|row| row.installed == 1 && row.disabled == 1);
            if !was_disabled {
                kept.push(entry);
                continue;
            }
            let Some(row) = installed_state.get(&entry.component_id) else {
                kept.push(entry);
                continue;
            };
            match set_component_runtime_enabled(&*self.presets, &*self.mcp, row, true).await {
                Ok(()) => kept.push(entry),
                Err(failure) => {
                    warnings.push(format!(
                        "component {} stays disabled: it could not be re-enabled at runtime: {}",
                        entry.component_id, failure.message
                    ));
                    skipped.push(entry.component_id.clone());
                    outcomes.push(failed_outcome(&entry.component_id, &row.kind, &failure));
                }
            }
        }
        let pending = kept;

        // One scope: build borrowed refs from the owned pending list.
        let refs: Vec<ComponentRuntimeRef<'_>> = pending
            .iter()
            .map(|p| ComponentRuntimeRef {
                snapshot_id: &snapshot_id,
                component_id: &p.component_id,
                runtime_type: p.runtime_type,
                location: &p.location,
                mcp_server_id: p.mcp_server_id.as_deref(),
            })
            .collect();

        let installed_count = refs.len();
        if !refs.is_empty() {
            self.repo
                .mark_components_installed(&refs, nomifun_common::now_ms())
                .await
                .map_err(AppError::from)?;
        }
        warnings.dedup();
        skipped.dedup();
        let errors = outcome_errors(&outcomes);
        Ok(AppServerInstallResult {
            snapshot_id,
            name: snapshot.name,
            version: snapshot.version,
            installed_count,
            skipped,
            warnings,
            errors,
            outcomes,
            // Filled in by the protocol layer after a successful install
            // (`store/resources`, doc `53` §3.3); the installer owns no reader.
            resources: None,
        })
    }

    /// Undo a **partially** installed replacement (`36` D5).
    ///
    /// A failed install must not leave the new snapshot as the provenance match:
    /// `find_snapshot_by_provenance` answers with the newest import, so a
    /// half-installed new snapshot hides the old one, makes `store/list` report
    /// the entry as installed at the new version, and turns the next `update`
    /// into a no-op — with a component nobody can install any more. Releasing
    /// what the new snapshot did manage to register puts the entry back on the
    /// old version, which is the state a retry starts from.
    ///
    /// Artifacts the old version still owns are never touched: a connector row is
    /// upserted by name and an in-place Preset upgrade keeps its id, so "release
    /// the new component" would delete what the old snapshot's row still points
    /// at. Those components only lose the *new* snapshot's record.
    ///
    /// Returns warnings for the caller to surface; a rollback failure is reported,
    /// never raised, because the caller is already reporting an install failure.
    async fn rollback_replaced(
        &self,
        new_snapshot_id: &str,
        old_rows: &[nomifun_db::PluginSnapshotComponentRow],
    ) -> Vec<String> {
        let new_rows = match self.repo.list_installation_state(Some(new_snapshot_id)).await {
            Ok(rows) => rows,
            Err(error) => {
                return vec![format!(
                    "could not read the new snapshot's install state to roll it back: {error}"
                )]
            }
        };
        let retained: std::collections::HashMap<&str, String> = old_rows
            .iter()
            .filter(|row| row.installed == 1)
            .filter_map(|row| shared_artifact_key(row).map(|key| (row.component_id.as_str(), key)))
            .collect();

        let mut cleared: Vec<String> = Vec::new();
        let mut warnings = Vec::new();
        for row in &new_rows {
            if row.installed != 1 {
                continue;
            }
            match shared_artifact_key(row) {
                Some(key) if retained.get(row.component_id.as_str()) == Some(&key) => {
                    cleared.push(row.component_id.clone());
                }
                _ => match release_component(&self.installer, &*self.presets, &*self.mcp, row).await {
                    Ok(()) => cleared.push(row.component_id.clone()),
                    Err(failure) => warnings.push(format!(
                        "could not roll back {}: {}",
                        row.component_id, failure.message
                    )),
                },
            }
        }
        if !cleared.is_empty() {
            let ids: Vec<&str> = cleared.iter().map(String::as_str).collect();
            if let Err(error) = self.repo.clear_components_installed(new_snapshot_id, &ids).await {
                warnings.push(format!("could not clear the rolled-back install records: {error}"));
            }
        }
        warnings
    }
}

#[async_trait]
impl InstallProvider for AppServerInstallProvider {
    async fn install(&self, request: AppServerInstallRequest) -> Result<AppServerInstallResult, AppError> {
        // A standalone install never adopts another snapshot's runtime
        // artifacts; only `replace` hands them over (`36` D5).
        self.install_with_handover(request, &Handover::default()).await
    }

    async fn replace(
        &self,
        old_snapshot_id: &str,
        new_snapshot_id: &str,
    ) -> Result<AppServerInstallReplaceResult, AppError> {
        if old_snapshot_id == new_snapshot_id {
            // Nothing to replace. Running the release step against the same
            // snapshot would clear the very records the install just wrote.
            let install = self
                .install_with_handover(
                    AppServerInstallRequest { snapshot_id: new_snapshot_id.to_owned() },
                    &Handover::default(),
                )
                .await?;
            return Ok(AppServerInstallReplaceResult {
                install,
                released_count: 0,
                release_errors: vec![],
            });
        }

        // What the old version already owns, keyed by component id. The recorded
        // reference — never a name — is the only admissible evidence of "this
        // component keeps that Preset / MCP server row" (`36` D1): two snapshots
        // may legitimately declare the same display name.
        let old_rows = self
            .repo
            .list_installation_state(Some(old_snapshot_id))
            .await
            .map_err(AppError::from)?;
        let handover = Handover::from_rows(&old_rows);

        // Install the new version FIRST (`36` D5). Everything below runs only if
        // that install reported no errors, so a failure leaves the previous
        // installation intact and usable instead of leaving the user with
        // nothing.
        let install = self
            .install_with_handover(
                AppServerInstallRequest { snapshot_id: new_snapshot_id.to_owned() },
                &handover,
            )
            .await?;

        if !install.errors.is_empty() {
            // Nothing of the old installation is touched. The new snapshot is
            // rolled back so the entry converges back onto the old one: a failed
            // update must leave something the user can retry, and a half-installed
            // new snapshot would otherwise become the provenance match and make
            // the next `update` a no-op.
            let rolled_back = self.rollback_replaced(new_snapshot_id, &old_rows).await;
            let mut install = install;
            install.warnings.extend(rolled_back);
            return Ok(AppServerInstallReplaceResult {
                install,
                released_count: 0,
                release_errors: vec![],
            });
        }

        // What the new snapshot now owns, so a *shared* artifact is never
        // deleted (a connector's `mcp_servers` row is upserted by name and a
        // Preset upgraded in place keeps its id — `36` D5).
        let new_rows = self
            .repo
            .list_installation_state(Some(new_snapshot_id))
            .await
            .map_err(AppError::from)?;
        let inherited: std::collections::HashMap<&str, String> = new_rows
            .iter()
            .filter(|row| row.installed == 1)
            .filter_map(|row| shared_artifact_key(row).map(|key| (row.component_id.as_str(), key)))
            .collect();

        let mut released: Vec<String> = Vec::new();
        let mut release_errors: Vec<String> = Vec::new();
        for row in &old_rows {
            if row.installed != 1 {
                continue;
            }
            match shared_artifact_key(row) {
                // The new version owns the very same artifact: releasing it
                // would take out what was just installed. Only the old record
                // is cleared, below.
                Some(key) if inherited.get(row.component_id.as_str()) == Some(&key) => {
                    released.push(row.component_id.clone());
                }
                _ => match release_component(&self.installer, &*self.presets, &*self.mcp, row).await {
                    Ok(()) => released.push(row.component_id.clone()),
                    Err(failure) => release_errors.push(format!(
                        "{}: {}",
                        row.component_id, failure.message
                    )),
                },
            }
        }
        if !released.is_empty() {
            let ids: Vec<&str> = released.iter().map(String::as_str).collect();
            self.repo
                .clear_components_installed(old_snapshot_id, &ids)
                .await
                .map_err(AppError::from)?;
        }
        Ok(AppServerInstallReplaceResult {
            install,
            released_count: released.len(),
            release_errors,
        })
    }
    async fn status(&self, snapshot_id: &str) -> Result<AppServerInstallStatus, AppError> {
        let components = self
            .repo
            .list_installation_state(Some(snapshot_id))
            .await
            .map_err(AppError::from)?;
        Ok(project_status(snapshot_id.to_owned(), &components))
    }

    async fn disable(&self, snapshot_id: &str, component_ids: &[String]) -> Result<AppServerInstallStatus, AppError> {
        self.set_components_runtime_enabled(snapshot_id, component_ids, false).await
    }

    async fn enable(&self, snapshot_id: &str, component_ids: &[String]) -> Result<AppServerInstallStatus, AppError> {
        self.set_components_runtime_enabled(snapshot_id, component_ids, true).await
    }

    async fn uninstall(&self, snapshot_id: &str, component_ids: &[String]) -> Result<AppServerInstallStatus, AppError> {
        // An empty list would read as "uninstall the whole snapshot" while the
        // call sites pass an explicit selection; refusing is the only reading
        // that cannot surprise either of them.
        if component_ids.is_empty() {
            return Err(AppError::BadRequest(
                "uninstall requires explicit component ids".into(),
            ));
        }
        let rows = self
            .repo
            .list_installation_state(Some(snapshot_id))
            .await
            .map_err(AppError::from)?;

        // Release the runtime artifacts first, then clear the record — and only
        // for the components that actually came out. Clearing a row whose
        // release failed would erase the only pointer to an artifact still on
        // disk, turning a recoverable failure into a permanent orphan.
        let mut released: Vec<String> = Vec::new();
        let mut outcomes: Vec<AppServerInstallOutcome> = Vec::new();
        for row in rows
            .iter()
            .filter(|row| component_ids.iter().any(|id| id == &row.component_id))
        {
            match release_component(&self.installer, &*self.presets, &*self.mcp, row).await {
                Ok(()) => {
                    released.push(row.component_id.clone());
                    outcomes.push(ok_outcome(&row.component_id, &row.kind, "removed"));
                }
                Err(failure) => {
                    tracing::warn!(
                        snapshot_id,
                        component_id = %row.component_id,
                        code = failure.code,
                        message = %failure.message,
                        "uninstall could not release a component; keeping its install record"
                    );
                    outcomes.push(failed_outcome(&row.component_id, &row.kind, &failure));
                }
            }
        }
        if !released.is_empty() {
            let ids: Vec<&str> = released.iter().map(String::as_str).collect();
            self.repo
                .clear_components_installed(snapshot_id, &ids)
                .await
                .map_err(AppError::from)?;
        }
        let errors = outcome_errors(&outcomes);
        if !errors.is_empty() {
            tracing::warn!(snapshot_id, ?errors, "uninstall finished with components left installed");
        }
        let mut status = self.status(snapshot_id).await?;
        status.outcomes = outcomes;
        status.errors = errors;
        Ok(status)
    }
}

// ---------------------------------------------------------------------------
// projections / helpers
// ---------------------------------------------------------------------------

/// Why one component's runtime step failed, with the code that reaches the wire.
///
/// A stable code is the point: prose messages are for humans and nothing parses
/// them, so a caller must be able to branch without matching on English text.
struct ComponentFailure {
    code: &'static str,
    message: String,
}

impl ComponentFailure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// A component whose record is missing the reference needed to act on it.
    fn bad_ref(component_id: &str, detail: &str) -> Self {
        Self::new(
            "component_ref_invalid",
            format!("component {component_id} {detail}"),
        )
    }
}

fn ok_outcome(component_id: &str, kind: &str, action: &str) -> AppServerInstallOutcome {
    AppServerInstallOutcome {
        component_id: component_id.to_owned(),
        kind: kind.to_owned(),
        action: action.to_owned(),
        ok: true,
        code: None,
        message: None,
    }
}

fn skipped_outcome(
    component_id: &str,
    kind: &str,
    code: &str,
    message: impl Into<String>,
) -> AppServerInstallOutcome {
    AppServerInstallOutcome {
        component_id: component_id.to_owned(),
        kind: kind.to_owned(),
        action: "skipped".to_owned(),
        ok: false,
        code: Some(code.to_owned()),
        message: Some(message.into()),
    }
}

fn failed_outcome(component_id: &str, kind: &str, failure: &ComponentFailure) -> AppServerInstallOutcome {
    AppServerInstallOutcome {
        component_id: component_id.to_owned(),
        kind: kind.to_owned(),
        action: "failed".to_owned(),
        ok: false,
        code: Some(failure.code.to_owned()),
        message: Some(failure.message.clone()),
    }
}

/// The `ok: false` outcomes, as human-readable lines for the `errors` field.
fn outcome_errors(outcomes: &[AppServerInstallOutcome]) -> Vec<String> {
    outcomes
        .iter()
        .filter(|outcome| !outcome.ok)
        .map(|outcome| match outcome.code.as_deref() {
            Some(code) => format!("{}: {code}", outcome.component_id),
            None => outcome.component_id.clone(),
        })
        .collect()
}

/// The parsed `runtime_ref` of a component, when it is readable.
fn runtime_ref(row: &nomifun_db::PluginSnapshotComponentRow) -> Option<serde_json::Value> {
    row.runtime_ref
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
}

/// One non-empty string field of a parsed `runtime_ref`.
fn runtime_ref_field<'a>(runtime: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    runtime
        .get(key)
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
}

/// The runtime artifact a row points at, as an identity two snapshots can share
/// (`36` D5).
///
/// Used on both sides of a replacement: before releasing an old component, and
/// before rolling back a failed install. A shared key means the artifact is not
/// exclusively this snapshot's, so deleting it would take out the other
/// snapshot's registration too:
///
/// - `preset` — an in-place upgrade keeps the id (`36` D1);
/// - `connector` — `add_server` upserts by name and returns the same row id.
///
/// Skills are materialized **per snapshot** (`agent-store/<snapshot_id>/<slug>`),
/// so an old copy is always the old snapshot's alone and has no shared key.
fn shared_artifact_key(row: &nomifun_db::PluginSnapshotComponentRow) -> Option<String> {
    let runtime = runtime_ref(row)?;
    match runtime.get("type").and_then(|value| value.as_str()).unwrap_or_default() {
        "preset" => recorded_preset_id(Some(row)).map(|id| format!("preset:{id}")),
        "connector" => {
            runtime_ref_field(&runtime, "mcp_server_id").map(|id| format!("connector:{id}"))
        }
        _ => None,
    }
}

/// Release everything one installed component owns at runtime.
///
/// The recorded `runtime_ref` is the authority for *what* exists. A row that is
/// `installed == 1` but carries no readable ref is a defect, not a no-op: it is
/// refused rather than cleared, because clearing it would drop the only pointer
/// to an artifact that is still on disk.
///
/// Deleting by recorded id (never by name) is what keeps uninstall from taking
/// out content the user added themselves under a colliding name.
async fn release_component(
    installer: &InstallerService,
    presets: &dyn PresetRegistrar,
    mcp: &dyn McpRegistrar,
    row: &nomifun_db::PluginSnapshotComponentRow,
) -> Result<(), ComponentFailure> {
    if row.installed != 1 {
        // Never registered, or already released: nothing to take out.
        return Ok(());
    }
    let Some(runtime) = runtime_ref(row) else {
        return Err(ComponentFailure::bad_ref(
            &row.component_id,
            "is recorded as installed without a readable runtime_ref",
        ));
    };
    match runtime.get("type").and_then(|value| value.as_str()).unwrap_or_default() {
        "skill" => {
            let location = runtime_ref_field(&runtime, "location").ok_or_else(|| {
                ComponentFailure::bad_ref(&row.component_id, "has no recorded location")
            })?;
            let slug = std::path::Path::new(location)
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| {
                    ComponentFailure::bad_ref(&row.component_id, "has an unusable recorded location")
                })?;
            // `false` (already gone) is success: uninstall is re-entrant.
            installer
                .remove_materialized(&row.snapshot_id, slug)
                .map(|_removed| ())
                .map_err(|error| ComponentFailure::new("skill_remove_failed", error.to_string()))
        }
        // `store-core` experts own no runtime artifact (doc `53` §3.2): the
        // snapshot stays cached and the row is cleared by the caller.
        "expert-pack" => Ok(()),
        "preset" => {
            let preset_id = recorded_preset_id(Some(row)).ok_or_else(|| {
                ComponentFailure::bad_ref(&row.component_id, "has no recorded preset id")
            })?;
            presets
                .delete_preset(preset_id)
                .await
                .map_err(|error| ComponentFailure::new("preset_delete_failed", error.to_string()))
        }
        "connector" => {
            let server_id = runtime_ref_field(&runtime, "mcp_server_id").ok_or_else(|| {
                ComponentFailure::bad_ref(&row.component_id, "has no recorded mcp_server_id")
            })?;
            mcp.remove(server_id)
                .await
                .map_err(|error| ComponentFailure::new("connector_delete_failed", error.to_string()))
        }
        other => Err(ComponentFailure::new(
            "component_kind_unsupported",
            format!("cannot release runtime type {other:?} for component {}", row.component_id),
        )),
    }
}

/// Move the runtime state a component's enable/disable flag is supposed to mean.
///
/// `skill` is deliberately a no-op: the skill corpus is plain directories with
/// no state to flip, so for a skill the flag stays a catalogue marker
/// (`05-flowy-agent-store-app-server-protocol.md` §4.5). Everything else must actually move,
/// or the catalogue would claim a state the runtime never entered.
async fn set_component_runtime_enabled(
    presets: &dyn PresetRegistrar,
    mcp: &dyn McpRegistrar,
    row: &nomifun_db::PluginSnapshotComponentRow,
    enabled: bool,
) -> Result<(), ComponentFailure> {
    let Some(runtime) = runtime_ref(row) else {
        return Err(ComponentFailure::bad_ref(
            &row.component_id,
            "is recorded as installed without a readable runtime_ref",
        ));
    };
    match runtime.get("type").and_then(|value| value.as_str()).unwrap_or_default() {
        // Catalogue marker only — see the doc comment above.
        "skill" => Ok(()),
        // `store-core` experts are snapshot references with no execution
        // binding on this host (doc `53` §3.2): the flag is a catalogue marker,
        // exactly like a skill.
        "expert-pack" => Ok(()),
        "preset" => {
            let preset_id = recorded_preset_id(Some(row)).ok_or_else(|| {
                ComponentFailure::bad_ref(&row.component_id, "has no recorded preset id")
            })?;
            presets
                .set_preset_enabled(preset_id, enabled)
                .await
                .map_err(|error| ComponentFailure::new("preset_state_failed", error.to_string()))
        }
        "connector" => {
            let server_id = runtime_ref_field(&runtime, "mcp_server_id").ok_or_else(|| {
                ComponentFailure::bad_ref(&row.component_id, "has no recorded mcp_server_id")
            })?;
            mcp.set_enabled(server_id, enabled)
                .await
                .map_err(|error| ComponentFailure::new("connector_state_failed", error.to_string()))
        }
        other => Err(ComponentFailure::new(
            "component_kind_unsupported",
            format!(
                "cannot set the runtime enabled state of type {other:?} for component {}",
                row.component_id
            ),
        )),
    }
}

fn project_status(snapshot_id: String, rows: &[nomifun_db::PluginSnapshotComponentRow]) -> AppServerInstallStatus {
    AppServerInstallStatus {
        snapshot_id,
        components: rows
            .iter()
            .map(|row| {
                let state = if row.installed == 0 {
                    AppServerInstallState::NotInstalled
                } else if row.disabled == 1 {
                    AppServerInstallState::Disabled
                } else {
                    AppServerInstallState::Installed
                };
                let runtime_location = row
                    .runtime_ref
                    .as_deref()
                    .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
                    .and_then(|value| value.get("location").and_then(|v| v.as_str()).map(str::to_owned));
                AppServerInstallComponent {
                    id: row.component_id.clone(),
                    kind: row.kind.clone(),
                    name: row.name.clone(),
                    state,
                    runtime_location,
                    preset_id: row.preset_id.clone(),
                }
            })
            .collect(),
        // A plain status read reports state, not a mutation's outcome; the
        // callers that mutate fill these in.
        outcomes: Vec::new(),
        errors: Vec::new(),
    }
}

fn decode_payload(json: &str) -> serde_json::Value {
    serde_json::from_str(json).unwrap_or_else(|_| serde_json::json!({}))
}

/// The Preset id this component is already bound to, if any.
///
/// Only an `installed` row counts: a row that was uninstalled has had its refs
/// nulled, and a row that was never installed has none. Empty strings are
/// rejected because `mark_components_installed` binds `""` for every runtime
/// type that is not a Preset (`sqlite_plugin_snapshot.rs`), so `""` means
/// "not a preset component", not "a preset with an empty id".
fn recorded_preset_id(row: Option<&nomifun_db::PluginSnapshotComponentRow>) -> Option<&str> {
    let row = row?;
    if row.installed != 1 {
        return None;
    }
    row.preset_id.as_deref().map(str::trim).filter(|id| !id.is_empty())
}

/// Derive an MCP transport JSON from a connector component payload. The
/// importer stores `kind` (`remote-mcp` / `stdio-mcp` / `cli`) plus
/// `transport_summary` (URL or command). Unknown shapes land in `http` only
/// when a URL is present; otherwise the component stays unregistered.
fn connector_transport(payload: &serde_json::Value) -> String {
    // Prefer the structured transport captured at import time: the summary is
    // display-oriented and loses argv entries (a stdio server is useless
    // without them). Fall back to deriving from the summary for older
    // snapshots that predate the structured field.
    if let Some(transport) = payload.get("transport").filter(|value| value.is_object()) {
        return transport.to_string();
    }
    let summary = payload.get("transport_summary").and_then(|v| v.as_str()).unwrap_or("");
    let transport = if summary.starts_with("http") {
        serde_json::json!({ "type": "http", "url": summary })
    } else if !summary.is_empty() {
        let mut parts = summary.split_whitespace();
        let base = parts.next().unwrap_or("").to_owned();
        serde_json::json!({
            "type": "stdio",
            "command": base,
            "args": parts.map(str::to_owned).collect::<Vec<_>>()
        })
    } else {
        serde_json::json!({ "type": "stdio", "command": "", "args": [] })
    };
    transport.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connector_transport_derives_http_from_url() {
        let payload = serde_json::json!({ "kind": "remote-mcp", "transport_summary": "https://mcp.example.com/x" });
        let json = connector_transport(&payload);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["type"], "http");
        assert_eq!(value["url"], "https://mcp.example.com/x");
    }

    #[test]
    fn connector_transport_derives_stdio_from_command() {
        let payload = serde_json::json!({ "kind": "stdio-mcp", "transport_summary": "npx @playwright/mcp --flag" });
        let json = connector_transport(&payload);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["type"], "stdio");
        assert_eq!(value["command"], "npx");
        assert_eq!(value["args"], serde_json::json!(["@playwright/mcp", "--flag"]));
    }

    #[test]
    fn connector_transport_prefers_structured_transport() {
        // WP-2 B6: stdio argv must survive import → registration; the summary
        // only carries the command.
        let payload = serde_json::json!({
            "kind": "stdio-mcp",
            "transport": {
                "type": "stdio",
                "command": "C:/appexe/bun.exe",
                "args": ["C:/tmp/mock-mcp.mjs", "--flag"],
                "env": { "TOKEN": "x" },
            },
            "transport_summary": "C:/appexe/bun.exe",
        });
        let json = connector_transport(&payload);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["type"], "stdio");
        assert_eq!(value["command"], "C:/appexe/bun.exe");
        assert_eq!(value["args"], serde_json::json!(["C:/tmp/mock-mcp.mjs", "--flag"]));
        assert_eq!(value["env"]["TOKEN"], "x");
    }

    #[test]
    fn project_status_maps_db_flags_to_states() {
        let rows = vec![
            nomifun_db::PluginSnapshotComponentRow {
                id: 1,
                snapshot_id: "snap".into(),
                component_id: "wb-a".into(),
                kind: "skill".into(),
                name: "a".into(),
                relative_path: Some("skills/a/SKILL.md".into()),
                compatibility_json: "{}".into(),
                payload_json: "{}".into(),
                installed: 1,
                disabled: 0,
                installed_at: Some(1),
                preset_id: None,
                runtime_ref: Some(r#"{"type":"skill","location":"/x/SKILL.md"}"#.into()),
            },
            nomifun_db::PluginSnapshotComponentRow {
                id: 2,
                snapshot_id: "snap".into(),
                component_id: "wb-b".into(),
                kind: "agent".into(),
                name: "b".into(),
                relative_path: None,
                compatibility_json: "{}".into(),
                payload_json: "{}".into(),
                installed: 0,
                disabled: 0,
                installed_at: None,
                preset_id: None,
                runtime_ref: None,
            },
        ];
        let status = project_status("snap".into(), &rows);
        assert_eq!(status.components.len(), 2);
        assert_eq!(status.components[0].state, AppServerInstallState::Installed);
        assert_eq!(status.components[0].runtime_location.as_deref(), Some("/x/SKILL.md"));
        assert_eq!(status.components[1].state, AppServerInstallState::NotInstalled);
    }

    // --- store-core profile (doc `53` §3.2 / §3.3) -------------------------

    #[derive(Default)]
    struct CountingPresets {
        creates: std::sync::atomic::AtomicUsize,
        deletes: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl PresetRegistrar for CountingPresets {
        async fn create_agent_store_preset(
            &self,
            _name: &str,
            _description: Option<&str>,
            _instructions: Option<&str>,
            _agent_id: Option<&str>,
            _model: Option<nomifun_api_types::ModelPreference>,
        ) -> Result<String, AppError> {
            self.creates.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok("preset-should-not-exist".into())
        }

        async fn preset_exists(&self, _preset_id: &str) -> Result<bool, AppError> {
            Ok(false)
        }

        async fn update_agent_store_preset(
            &self,
            _preset_id: &str,
            _name: &str,
            _description: Option<&str>,
            _instructions: Option<&str>,
            _agent_id: Option<&str>,
            _model: Option<nomifun_api_types::ModelPreference>,
        ) -> Result<(), AppError> {
            Ok(())
        }

        async fn delete_preset(&self, _preset_id: &str) -> Result<(), AppError> {
            self.deletes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        async fn set_preset_enabled(
            &self,
            _preset_id: &str,
            _enabled: bool,
        ) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct CountingMcp {
        upserts: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl McpRegistrar for CountingMcp {
        async fn upsert(&self, _name: &str, _transport_json: &str) -> Result<String, AppError> {
            self.upserts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok("srv-should-not-exist".into())
        }

        async fn remove(&self, _server_id: &str) -> Result<(), AppError> {
            Ok(())
        }

        async fn set_enabled(&self, _server_id: &str, _enabled: bool) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn store_core_install_links_skills_and_skips_presets() {
        use nomifun_db::{
            IPluginSnapshotRepository, NewPluginSnapshot, NewPluginSnapshotComponent,
            SqlitePluginSnapshotRepository, init_database_memory,
        };

        let temp = tempfile::tempdir().unwrap();
        let snapshot_root = temp.path().join("agent-store-imports");
        let skills_root = temp.path().join("skills");
        let snapshot_id = nomifun_common::generate_id();
        let snapshot_dir = snapshot_root.join(&snapshot_id);
        let skill_dir = snapshot_dir.join("skills").join("demo");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "---\nname: demo\n---\nbody").unwrap();
        std::fs::create_dir_all(snapshot_dir.join("agents")).unwrap();
        std::fs::write(snapshot_dir.join("agents").join("lead.md"), "---\nname: lead\n---\nbody")
            .unwrap();

        let database = init_database_memory().await.unwrap();
        let repo = std::sync::Arc::new(SqlitePluginSnapshotRepository::new(
            database.pool().clone(),
        ));
        repo.insert_snapshot_with_components(NewPluginSnapshot {
            snapshot_id: &snapshot_id,
            name: "Demo",
            version: "1.0.0",
            source_kind: "workbuddy-skill-market",
            source_uri: None,
            plugin_id: "demo",
            declared_version: "1.0.0",
            resolved_revision: None,
            content_digest: "sha256:demo",
            status: "completed",
            marketplace_id: None,
            entry_name: None,
            source_revision: None,
            components: vec![
                NewPluginSnapshotComponent {
                    component_id: "wb-demo-lead",
                    kind: "agent",
                    name: "Lead",
                    relative_path: Some("agents/lead.md"),
                    compatibility_json: "{}",
                    payload_json: "{}",
                },
                NewPluginSnapshotComponent {
                    component_id: "wb-demo-demo",
                    kind: "skill",
                    name: "demo",
                    relative_path: Some("skills/demo/SKILL.md"),
                    compatibility_json: "{}",
                    payload_json: "{}",
                },
            ],
        })
        .await
        .unwrap();

        let presets = std::sync::Arc::new(CountingPresets::default());
        let mcp = std::sync::Arc::new(CountingMcp::default());
        let provider = AppServerInstallProvider::new_with_profile(
            snapshot_root.clone(),
            skills_root.clone(),
            repo.clone(),
            presets.clone(),
            mcp.clone(),
            InstallProfile::StoreCore,
        );

        let result = nomifun_app_server::InstallProvider::install(
            &provider,
            AppServerInstallRequest { snapshot_id: snapshot_id.clone() },
        )
        .await
        .expect("store-core install");
        assert_eq!(result.installed_count, 2);

        // No execution binding is minted on a resource host.
        assert_eq!(
            presets.creates.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "store-core must not create a Preset"
        );
        assert_eq!(mcp.upserts.load(std::sync::atomic::Ordering::SeqCst), 0);

        let rows = repo.list_installation_state(Some(&snapshot_id)).await.unwrap();
        let agent = rows.iter().find(|row| row.component_id == "wb-demo-lead").unwrap();
        assert_eq!(agent.installed, 1);
        assert!(
            agent.runtime_ref.as_deref().unwrap_or_default().contains("expert-pack"),
            "agent must be recorded as a snapshot pack, got {:?}",
            agent.runtime_ref
        );

        // The managed tree exists at the layout the skill reader already scans.
        let managed = skills_root
            .join("agent-store")
            .join(&snapshot_id)
            .join("demo")
            .join("SKILL.md");
        assert!(managed.is_file());

        // And it shares bytes with the snapshot when the filesystem can link.
        let probe = temp.path().join("probe");
        let probe_link = temp.path().join("probe-link");
        std::fs::write(&probe, b"probe").unwrap();
        if std::fs::hard_link(&probe, &probe_link).is_ok() {
            std::fs::remove_file(&probe_link).unwrap();
            std::fs::write(&managed, "changed").unwrap();
            assert_eq!(
                std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap(),
                "changed"
            );
        }

        // Uninstall clears the rows and touches no execution artifact.
        nomifun_app_server::InstallProvider::uninstall(
            &provider,
            &snapshot_id,
            &["wb-demo-lead".to_owned(), "wb-demo-demo".to_owned()],
        )
        .await
        .expect("store-core uninstall");
        assert_eq!(presets.deletes.load(std::sync::atomic::Ordering::SeqCst), 0);
        let rows = repo.list_installation_state(Some(&snapshot_id)).await.unwrap();
        assert!(rows.iter().all(|row| row.installed == 0));
    }

}
