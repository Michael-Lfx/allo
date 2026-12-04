//! App Server ExpertPack export adapter for the composition root
//! (`nomifun-app`), mirroring `app_server_importer.rs` / `app_server_installer.rs`.
//!
//! Produces the portable **definition** a third-party runtime can run itself
//! (`agent/export` · `team/export`, `docs/agent-store/32-expert-pack-export.zh.md`):
//! the persona, the model hints, skill *references*, and — for a team — the
//! roster with every member expanded.
//!
//! What it deliberately does **not** carry, and why:
//!
//! - **Execution semantics.** Team planning, step scheduling, tool/credential
//!   policy and event shapes are enforced by the runtime and are not data
//!   (doc `32` §5 lists what a consumer must implement itself).
//! - **Skill bytes.** A skill is a directory and `skill/files` already serves it;
//!   inlining would create a second source of truth (doc `32` §2).
//! - **Connector credentials, transport or tool schemas.** Identity and switch
//!   only — the schema read face is `connector/get` (`24` §2/§5.3).
//! - **Runtime-internal ids.** `runtime_binding` states the binding instead.
//!
//! The adapter never touches the filesystem and never returns an absolute path.

use std::sync::Arc;

use async_trait::async_trait;

use nomifun_api_types::{
    APP_SERVER_EXPERT_PACK_FORMAT, AppServerExpertAssetKind, AppServerExpertAssetRef,
    AppServerExpertConnectorRef, AppServerExpertModel,
    AppServerExpertModelRef, AppServerExpertPack, AppServerExpertPackKind, AppServerExpertPersona,
    AppServerExpertProvenance, AppServerExpertRuntimeBinding, AppServerExpertSkillRef,
    AppServerExpertTeamPack, AppServerExpertToolPolicy, PresetOverrides, PresetTarget,
    ResolvedPresetSnapshot,
};
use nomifun_app_server::agent_store::ExpertExportPolicy;
use nomifun_app_server::{
    ExpertPackError, ExpertPackProvider, MAX_EXPERT_PACK_BYTES, SnapshotAssetProvider,
};
use nomifun_common::AppError;
use nomifun_db::{IPluginSnapshotRepository, PluginSnapshotComponentRow};

use crate::app_server_importer::{localized_field, localized_list, payload, string_array, string_field};

/// The runtime engine every installed expert is pinned to on this host.
///
/// Reported rather than hidden: an expert is a Preset bound to *this* host's
/// runtime agent, which no other runtime has. That is what makes
/// `runtime_binding.portable` false — a fact a consumer should be able to *state*
/// instead of discover.
const EXPERT_RUNTIME: &str = "nomi";

/// Read seam over the Preset service, narrow enough to fake.
///
/// Mirrors `app_server_installer::PresetRegistrar` for the same reason:
/// `nomifun_preset::PresetService` is a concrete struct backed by a database, so
/// without a seam the export rules (which preset states are exportable, which
/// model resolves) could only be tested by booting a real service.
#[async_trait]
pub trait ExpertPresetReader: Send + Sync {
    /// Whether the Preset still exists **and** is switched on.
    ///
    /// `false` for a missing Preset as well as a disabled one; the caller
    /// distinguishes those by whether it had an id at all.
    async fn is_enabled(&self, preset_id: &str) -> Result<bool, AppError>;

    /// The frozen resolution, for the model hints and the revision stamp.
    async fn resolved(&self, preset_id: &str) -> Result<ResolvedPresetSnapshot, AppError>;
}

/// Production reader over `nomifun_preset::PresetService`.
pub struct AppServerExpertPresetReader {
    service: Arc<nomifun_preset::PresetService>,
}

impl AppServerExpertPresetReader {
    pub fn new(service: Arc<nomifun_preset::PresetService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl ExpertPresetReader for AppServerExpertPresetReader {
    async fn is_enabled(&self, preset_id: &str) -> Result<bool, AppError> {
        match self.service.get(preset_id).await {
            Ok(preset) => Ok(preset.enabled),
            // A hand-deleted Preset is "off", not "broken": the same reading
            // `install` takes when its recorded id no longer resolves.
            Err(AppError::NotFound(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn resolved(&self, preset_id: &str) -> Result<ResolvedPresetSnapshot, AppError> {
        // `ExecutionStep` rather than `Conversation`: this describes the
        // definition as a **participant** resolves it, which is exactly what
        // `team_run` does for every member. Default overrides on purpose — the
        // Definition's Skill and Connector bindings are applied at run time by
        // the caller, they are not part of the frozen definition.
        self.service
            .resolve(
                preset_id,
                PresetTarget::ExecutionStep,
                None,
                PresetOverrides::default(),
            )
            .await
    }
}

/// Composition-root expert export provider.
#[derive(Clone)]
pub struct AppServerExpertExport {
    repo: Arc<dyn IPluginSnapshotRepository>,
    presets: Arc<dyn ExpertPresetReader>,
    policy: ExpertExportPolicy,
    /// The plugin-level asset inventory of a snapshot (`avatars/`, `bin/`,
    /// `scripts/`), by reference (doc `38`). Optional by wire shape, not by
    /// laziness: a host that wires no provider emits packs with an empty
    /// `assets` list, and `capabilities.snapshot_assets` is how a consumer tells
    /// that apart from "this package ships none". Production wires the *same*
    /// provider instance `import/assets` serves, so the pack's address space
    /// and the byte face cannot drift.
    assets: Option<Arc<dyn SnapshotAssetProvider>>,
}

impl AppServerExpertExport {
    pub fn new(
        repo: Arc<dyn IPluginSnapshotRepository>,
        presets: Arc<dyn ExpertPresetReader>,
        policy: ExpertExportPolicy,
    ) -> Self {
        Self { repo, presets, policy, assets: None }
    }

    /// Inject the asset provider that fills the pack's `assets` list (doc `38`).
    pub fn with_assets(mut self, assets: Arc<dyn SnapshotAssetProvider>) -> Self {
        self.assets = Some(assets);
        self
    }

    /// The plugin-level assets of the pack's snapshot, after policy.
    ///
    /// `None` (no provider) and `Some(vec![])` (provider answered, package
    /// ships none) are different facts on the wire; both serialize to an empty
    /// list, and the capability bit is what distinguishes them. The policy's
    /// `scripts = false` subtraction drops `kind: "script"` entries here —
    /// exactly the scope of that key: the pack contract, not the byte face.
    async fn pack_assets(
        &self,
        snapshot_id: &str,
    ) -> Result<Vec<AppServerExpertAssetRef>, ExpertPackError> {
        let Some(provider) = self.assets.as_ref() else {
            return Ok(Vec::new());
        };
        let listing = provider
            .assets(snapshot_id)
            .await
            .map_err(|error| ExpertPackError::Internal(format!("snapshot assets: {error:?}")))?;
        let filtered: Vec<AppServerExpertAssetRef> = listing
            .assets
            .into_iter()
            .filter(|asset| {
                self.policy.includes_scripts() || asset.kind != AppServerExpertAssetKind::Script
            })
            .collect();
        // The policy can only subtract, never reorder or duplicate: the provider
        // already returned the inventory sorted by `path` (doc `32` §4.4 keeps
        // two exports byte-identical).
        Ok(filtered)
    }

    /// The package's declared avatar, only when the pack can actually serve it.
    ///
    /// The invariant is stronger than "declared": the path must be one of the
    /// entries this very pack lists, so `pack.avatar` can never name a file a
    /// consumer cannot fetch through `import/asset` (doc `38` D8).
    fn declared_avatar(value: &serde_json::Value, assets: &[AppServerExpertAssetRef]) -> Option<String> {
        Self::declared_asset_path(string_field(value, "avatar"), assets)
    }

    /// "The declared path must be in the inventory" — the one implementation of
    /// that invariant, shared by the package avatar and a connector's icon
    /// (doc `51` §3.3.3 / INV-2).
    ///
    /// A path outside the list is dropped rather than reported: a reference a
    /// consumer cannot resolve is worse than an honest absence, and the encoder
    /// omits the key entirely (`skip_serializing_if`), so "no icon" and "this
    /// format has no icon field" stay distinguishable (doc `38` D8).
    fn declared_asset_path(
        declared: Option<String>,
        assets: &[AppServerExpertAssetRef],
    ) -> Option<String> {
        let path = declared?.trim().to_owned();
        if path.is_empty() {
            return None;
        }
        assets
            .iter()
            .any(|asset| asset.path == path)
            .then_some(path)
    }

    /// The host's gate, evaluated **before** any read.
    ///
    /// First for the same reason `connector/call` gates first: a refused request
    /// must not touch the database, and `policy_denied` must be
    /// distinguishable from `not_found`.
    fn admit(&self, id: &str) -> Result<(), ExpertPackError> {
        self.policy.decide(id).map_err(ExpertPackError::PolicyDenied)
    }

    async fn rows(&self, kind: &str) -> Result<Vec<PluginSnapshotComponentRow>, ExpertPackError> {
        self.repo
            .list_components_by_kind(kind)
            .await
            .map_err(|error| ExpertPackError::Internal(format!("list {kind} components: {error}")))
    }

    /// The snapshot's content digest, for provenance.
    ///
    /// Read best-effort: a missing snapshot row means the pack loses a
    /// reconciliation aid, which is not a reason to refuse a definition that is
    /// otherwise readable.
    async fn content_digest(&self, snapshot_id: &str) -> String {
        match self.repo.get_by_snapshot_id(snapshot_id).await {
            Ok(Some(row)) => row.content_digest,
            Ok(None) => String::new(),
            Err(error) => {
                tracing::warn!(
                    snapshot_id,
                    "expert export could not read the snapshot digest: {error}"
                );
                String::new()
            }
        }
    }

    /// One AgentDefinition row as a pack. Callers have already admitted the id.
    ///
    /// `assets` / `avatar` are the *snapshot-scoped* fields: the caller computes
    /// them once per snapshot and passes them in, so a team's N member packs do
    /// not each re-walk the same three directories — members always receive the
    /// empty list (doc `38` D7), and only the top-level pack names the declared
    /// avatar.
    async fn agent_pack(
        &self,
        row: &PluginSnapshotComponentRow,
        content_digest: &str,
    ) -> Result<AppServerExpertPack, ExpertPackError> {
        self.agent_pack_with(row, content_digest, &[], false).await
    }

    /// [`Self::agent_pack`] with the snapshot-scoped fields filled in.
    async fn agent_pack_with(
        &self,
        row: &PluginSnapshotComponentRow,
        content_digest: &str,
        assets: &[AppServerExpertAssetRef],
        top_level: bool,
    ) -> Result<AppServerExpertPack, ExpertPackError> {
        let value = payload(row);
        // Two admissible install shapes (doc `53` §3.2 / §3.4):
        // - `Full` hosts register a Preset, the execution binding, and it is the
        //   only source of a *resolved* model / revision;
        // - the `store-core` host registers a snapshot pack with **no Preset** at
        //   all — the caller's own agent resolves everything. Export must still
        //   work there, so the gate becomes the row's own `installed` flag and
        //   the model hints stay declared-only.
        let preset_id = recorded_preset_id(row);
        let (resolved_model, preset_revision) = match preset_id {
            Some(preset_id) => {
                if !self
                    .presets
                    .is_enabled(preset_id)
                    .await
                    .map_err(|error| ExpertPackError::Internal(format!("preset lookup: {error}")))?
                {
                    return Err(ExpertPackError::Disabled(format!(
                        "expert {} is disabled; enable it before exporting it",
                        row.component_id
                    )));
                }
                let snapshot = self
                    .presets
                    .resolved(preset_id)
                    .await
                    .map_err(|error| ExpertPackError::Internal(format!("preset resolve: {error}")))?;
                (
                    snapshot.resolved_model.as_ref().map(|model| AppServerExpertModelRef {
                        provider_id: model.provider_id.clone(),
                        model: model.model.clone(),
                    }),
                    Some(snapshot.preset_revision),
                )
            }
            None => {
                // No execution binding on this host: the row is the authority.
                if row.installed != 1 {
                    return Err(ExpertPackError::NotInstalled(format!(
                        "expert {} is not installed; run install/* before exporting it",
                        row.component_id
                    )));
                }
                (None, None)
            }
        };

        let declared_model = string_field(&value, "model");

        Ok(AppServerExpertPack {
            pack_format: APP_SERVER_EXPERT_PACK_FORMAT,
            kind: AppServerExpertPackKind::Agent,
            id: row.component_id.clone(),
            version: string_field(&value, "version").unwrap_or_default(),
            name: row.name.clone(),
            display_name: localized_field(&value, "display_name"),
            description: string_field(&value, "description"),
            // Display metadata (`44` §2.3): on every pack including members —
            // a member's category is its own declaration, not snapshot-scoped.
            tags: localized_list(&value, "tags"),
            category_id: string_field(&value, "category_id"),
            persona: AppServerExpertPersona {
                instructions: string_field(&value, "instructions").unwrap_or_default(),
                memory: string_field(&value, "memory"),
                background: string_field(&value, "background"),
            },
            model: AppServerExpertModel {
                declared: declared_model,
                resolved: resolved_model,
                effort: string_field(&value, "effort"),
                max_turns: value
                    .get("max_turns")
                    .and_then(serde_json::Value::as_u64)
                    .map(|turns| turns as u32),
            },
            skills: skill_refs(&value),
            // Always empty for an agent, and faithfully so: this format has no
            // agent-level connector dependency (`02` §5.1 — a plugin-level
            // `mcpServers` is a plugin capability, explicitly not a per-agent
            // grant). Mapping one here would invent authority the import never
            // established.
            connectors: Vec::new(),
            // Snapshot-scoped fields: members receive the empty list and no
            // avatar — the plugin's assets belong to the pack, not to each
            // member (doc `38` D7).
            assets: assets.to_vec(),
            avatar: if top_level {
                Self::declared_avatar(&value, assets)
            } else {
                None
            },
            tool_policy: AppServerExpertToolPolicy {
                tools: string_array(&value, "tools"),
                disallowed_tools: string_array(&value, "disallowed_tools"),
            },
            team: None,
            provenance: AppServerExpertProvenance {
                source: string_field(&value, "source").unwrap_or_else(|| "imported".into()),
                snapshot_id: row.snapshot_id.clone(),
                content_digest: content_digest.to_owned(),
                preset_id: preset_id.map(str::to_owned),
                preset_revision,
            },
            runtime_binding: AppServerExpertRuntimeBinding {
                runtime: EXPERT_RUNTIME.to_owned(),
                portable: false,
            },
        })
    }

    /// The Connectors this Team's own snapshot installed and left **enabled**.
    ///
    /// Read through `list_installation_state` (the same projection the installer
    /// writes, and the same source `team/get` uses) rather than the manifest, so
    /// a Connector that was uninstalled or switched off is not reported as a
    /// dependency. The member Agents' `mcpServers` are deliberately not consulted
    /// — see `AppServerTeamDetail::connectors`.
    async fn team_connectors(
        &self,
        snapshot_id: &str,
        assets: &[AppServerExpertAssetRef],
    ) -> Result<Vec<AppServerExpertConnectorRef>, ExpertPackError> {
        let rows = self
            .repo
            .list_installation_state(Some(snapshot_id))
            .await
            .map_err(|error| ExpertPackError::Internal(format!("installation state: {error}")))?;
        let mut connectors = Vec::new();
        for row in rows {
            if row.kind != "connector" || row.installed != 1 || row.disabled != 0 {
                continue;
            }
            let Some(server_id) = row
                .runtime_ref
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|value| {
                    value
                        .get("mcp_server_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
            else {
                tracing::warn!(
                    snapshot_id,
                    component_id = %row.component_id,
                    "installed connector component has no readable mcp_server_id; not exportable"
                );
                continue;
            };
            if connectors.iter().any(|existing: &AppServerExpertConnectorRef| existing.id == server_id) {
                continue;
            }
            connectors.push(AppServerExpertConnectorRef {
                id: server_id,
                // The snapshot component's name, which is what the curated
                // Definition called it. The registered MCP row may have been
                // renamed by hand since; the definition is the honest answer here.
                name: row.name.clone(),
                enabled: true,
                // The icon the importer stamped into this component's payload
                // (doc `51` §3.3.2), accepted only when the pack's own asset list
                // can serve it (INV-2). Absent = no icon, or a host whose asset
                // provider is not wired (`capabilities.snapshot_assets`).
                icon: Self::declared_asset_path(
                    string_field(&payload(&row), "avatar"),
                    assets,
                ),
            });
        }
        Ok(connectors)
    }

    /// The Skills this Team's own snapshot installed.
    ///
    /// Read through `list_installation_state` for the same reason
    /// [`Self::team_connectors`] is: the Skills a Definition actually brings are
    /// the ones the installer materialized into the managed skills root, and a
    /// manifest line is not that. Membership is **not** the source — the members'
    /// own frontmatter `skills` lists are a separate, coarser declaration that
    /// stays on `team.members[].skills`, because a Team rarely declares its
    /// Skills member-by-member: the official `stock-partner-team` (1.0.7)
    /// declares three at the package level and none on any of its seven members,
    /// so an export that only walked the members carried **no** Skills at all.
    ///
    /// The row's `disabled` flag is deliberately **not** filtered, unlike a
    /// Connector's: for a skill that flag is a catalogue marker only and the
    /// corpus stays usable meanwhile (`app_server_installer.rs`,
    /// `skill_disable_flag_only`).
    async fn team_skills(
        &self,
        snapshot_id: &str,
    ) -> Result<Vec<AppServerExpertSkillRef>, ExpertPackError> {
        let rows = self
            .repo
            .list_installation_state(Some(snapshot_id))
            .await
            .map_err(|error| ExpertPackError::Internal(format!("installation state: {error}")))?;
        let mut skills: Vec<AppServerExpertSkillRef> = Vec::new();
        for row in rows {
            if row.kind != "skill" || row.installed != 1 {
                continue;
            }
            // The component's `name` is the `SKILL.md` name — the string
            // `skill/list` publishes as its id and `skill/files` accepts
            // (`24` §2). Dedup is by that same string; the read is ordered by row
            // id, so two exports stay byte-identical (§4.4).
            if skills.iter().any(|existing| existing.name == row.name) {
                continue;
            }
            // Read before the move below: the payload is where the importer
            // stamped the icon (doc `51` §3.2.2), and the row is already in hand.
            let icon = string_field(&payload(&row), "avatar");
            skills.push(AppServerExpertSkillRef {
                id: row.name.clone(),
                name: row.name,
                // The skill's icon comes straight off the payload the importer
                // stamped (doc `51` §3.3.2): a **skill-directory-relative** path
                // (`assets/icon.png`), read back with `skill/file` — no snapshot
                // asset lookup, so it is unaffected by `[expert_export] scripts`
                // and by a host that wired no asset provider (doc `51` TC-EX-306).
                icon,
            });
        }
        Ok(skills)
    }

    /// Refuse a pack that serializes past the cap, naming both numbers.
    fn enforce_size(pack: &AppServerExpertPack) -> Result<(), ExpertPackError> {
        let size = serde_json::to_vec(pack).map(|bytes| bytes.len() as u64).unwrap_or(0);
        if size > MAX_EXPERT_PACK_BYTES {
            return Err(ExpertPackError::TooLarge {
                size,
                limit: MAX_EXPERT_PACK_BYTES,
            });
        }
        Ok(())
    }
}

#[async_trait]
impl ExpertPackProvider for AppServerExpertExport {
    async fn export_agent(&self, agent_id: &str) -> Result<AppServerExpertPack, ExpertPackError> {
        self.admit(agent_id)?;
        let row = self
            .rows("agent")
            .await?
            .into_iter()
            .find(|row| row.component_id == agent_id)
            .ok_or_else(|| ExpertPackError::NotFound(format!("agent {agent_id} not found")))?;
        let digest = self.content_digest(&row.snapshot_id).await;
        let assets = self.pack_assets(&row.snapshot_id).await?;
        let pack = self.agent_pack_with(&row, &digest, &assets, true).await?;
        Self::enforce_size(&pack)?;
        Ok(pack)
    }

    async fn export_team(&self, team_id: &str) -> Result<AppServerExpertPack, ExpertPackError> {
        self.admit(team_id)?;
        let row = self
            .rows("team")
            .await?
            .into_iter()
            .find(|row| row.component_id == team_id)
            .ok_or_else(|| ExpertPackError::NotFound(format!("team {team_id} not found")))?;
        let value = payload(&row);
        let digest = self.content_digest(&row.snapshot_id).await;
        // Snapshot-scoped, computed once for the whole roster: every member
        // ships inside the same plugin, so the pack carries one list and the
        // member packs carry none (doc `38` D7).
        let assets = self.pack_assets(&row.snapshot_id).await?;

        // Roster order and de-duplication mirror `team_run::resolve_team_members`
        // exactly: the leader first, then each declared member, and an Agent
        // listed twice occupies one slot. A pack whose order disagreed with the
        // engine's would make "who is the leader" a consumer-side guess.
        let lead_agent_id = string_field(&value, "lead_agent_id").unwrap_or_default();
        let declared_members = string_array(&value, "member_agent_ids");
        let mut order: Vec<String> = Vec::new();
        for id in std::iter::once(lead_agent_id.clone()).chain(declared_members.iter().cloned()) {
            if id.trim().is_empty() || order.contains(&id) {
                continue;
            }
            order.push(id);
        }

        let agents = self.rows("agent").await?;
        let mut members = Vec::with_capacity(order.len());
        for member_id in &order {
            // A member the operator denied cannot be omitted silently, and a
            // partial roster is exactly what doc `32` §6.4 refuses to emit.
            self.admit(member_id)?;
            let member_row = agents
                .iter()
                .find(|row| &row.component_id == member_id)
                .ok_or_else(|| {
                    ExpertPackError::NotFound(format!(
                        "team {team_id} lists member {member_id}, which is not in the catalog"
                    ))
                })?;
            members.push(self.agent_pack(member_row, &digest).await?);
        }

        // Computed before `assets` is moved into the pack.
        let avatar = Self::declared_avatar(&value, &assets);
        let pack = AppServerExpertPack {
            pack_format: APP_SERVER_EXPERT_PACK_FORMAT,
            kind: AppServerExpertPackKind::Team,
            id: row.component_id.clone(),
            version: string_field(&value, "version").unwrap_or_default(),
            name: row.name.clone(),
            display_name: localized_field(&value, "display_name"),
            description: string_field(&value, "description"),
            tags: localized_list(&value, "tags"),
            category_id: string_field(&value, "category_id"),
            // A team has no persona of its own — the members do. The team's own
            // Preset exists so `team/run` and `conversation/create` have
            // something resolvable; it is not part of the Definition, so nothing
            // is read from it here and `preset_revision` stays absent.
            persona: AppServerExpertPersona {
                instructions: string_field(&value, "instructions").unwrap_or_default(),
                memory: None,
                background: None,
            },
            model: AppServerExpertModel {
                declared: None,
                resolved: None,
                effort: None,
                max_turns: None,
            },
            skills: self.team_skills(&row.snapshot_id).await?,
            connectors: self.team_connectors(&row.snapshot_id, &assets).await?,
            assets,
            // The *team row's* declared avatar, not the leader's: the plugin
            // manifest declares one package avatar (`avatars/team.png`), and it
            // is the top-level pack that names it. The invariant that it must
            // also be listed in `assets` lives in `declared_avatar` (doc `38` D8).
            avatar,
            // A team declares no tool surface of its own: its members' policies
            // are what the runtime applies, and each member pack carries its own.
            tool_policy: AppServerExpertToolPolicy {
                tools: Vec::new(),
                disallowed_tools: Vec::new(),
            },
            team: Some(AppServerExpertTeamPack {
                lead_agent_id,
                member_agent_ids: declared_members,
                planner_policy: string_field(&value, "planner_policy")
                    .unwrap_or_else(|| "planned".into()),
                routing_constraints: string_array(&value, "routing_constraints"),
                workflow_limits: value
                    .get("workflow_limits")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({})),
                team_runtime_capabilities: string_array(&value, "team_runtime_capabilities"),
                members,
            }),
            provenance: AppServerExpertProvenance {
                source: string_field(&value, "source").unwrap_or_else(|| "imported".into()),
                snapshot_id: row.snapshot_id.clone(),
                content_digest: digest,
                preset_id: recorded_preset_id(&row).map(str::to_owned),
                preset_revision: None,
            },
            runtime_binding: AppServerExpertRuntimeBinding {
                runtime: EXPERT_RUNTIME.to_owned(),
                portable: false,
            },
        };
        Self::enforce_size(&pack)?;
        Ok(pack)
    }
}

/// The Preset the installer recorded on this component, if any.
///
/// The recorded id is the only admissible evidence of installation — the same
/// rule `app_server_installer::recorded_preset_id` applies (adopting a Preset by
/// *name* would let two snapshots with the same display name rebind each other).
fn recorded_preset_id(row: &PluginSnapshotComponentRow) -> Option<&str> {
    row.preset_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// The Definition's declared Skills, by reference.
///
/// `id` and `name` are the same string because `skill/list` publishes the Skill
/// *name* as its id (`24` §2 records that asymmetry against `agent/list`, which
/// publishes component ids).
fn skill_refs(value: &serde_json::Value) -> Vec<AppServerExpertSkillRef> {
    string_array(value, "skills")
        .into_iter()
        .filter(|name| !name.trim().is_empty())
        .map(|name| AppServerExpertSkillRef {
            id: name.clone(),
            name,
            // An **agent** pack's skills are the agent's own frontmatter
            // declaration — names only. There is no component row behind them, so
            // no payload carries an icon; the skill's own directory still ships
            // one (`assets/icon.*`) and the consumer finds it there (doc `51`
            // §3.1).
            icon: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    //! Adapter-level tests over a real in-memory SQLite snapshot repository.
    //!
    //! The protocol layer's tests (`nomifun-app-server`) pin the seam, the
    //! capability bit and the wire codes; these pin what the *adapter* reads:
    //! that the persona is the payload body verbatim, that an export is
    //! deterministic, that a roster expands the way `team/run` expands it, and
    //! that nothing outside the definition's identity reaches the pack.

    use super::*;
    use nomifun_app_server::{SkillFileBytes, SkillFileError};
    use nomifun_app_server::agent_store::AgentStoreExpertExport;
    use nomifun_db::{ComponentRuntimeRef, NewPluginSnapshot, NewPluginSnapshotComponent};
    use std::collections::HashMap;

    /// The `plugin_snapshots.snapshot_id` CHECK requires a UUIDv7 *shape*
    /// (36 chars, lowercase, `7` version nibble), so this cannot be a friendly
    /// name — see `migrations/059_agent_store_imports.sql`.
    const SNAPSHOT: &str = "0190f5fe-7c00-7a00-8000-00000000de01";
    const DIGEST: &str = "digest-demo";
    const AGENT_ID: &str = "wb-demo-lead";
    const MEMBER_ID: &str = "wb-demo-qa";
    const TEAM_ID: &str = "wb-demo-team";
    const CONNECTOR_ID: &str = "wb-demo-github";
    const MCP_SERVER_ID: &str = "mcp-github-1";
    /// A Skill the **package** brings (a `plugin.json` `skills` entry), as opposed
    /// to `release-notes`, which the leader declares in its own frontmatter. The
    /// two names differ on purpose: one assertion can then tell the two sources
    /// apart.
    const SKILL_ID: &str = "wb-demo-alpha-playbook";
    const SKILL_NAME: &str = "alpha-playbook";
    const SKILL_PATH: &str = "skills/alpha-playbook/SKILL.md";
    const LEAD_PRESET: &str = "preset-lead";
    const MEMBER_PRESET: &str = "preset-qa";
    /// Stands in for a connector's credential. The pack reports connector
    /// *identity* only (doc `24` §2/§5.3), and this constant is what keeps that
    /// claim honest: it is planted in the connector's own payload and must never
    /// turn up in an export.
    const SECRET_SENTINEL: &str = "SECRET-e7f1-must-not-leak";
    /// What the importer stamps into a single-skill snapshot (doc `51` §3.2):
    /// a **skill-directory-relative** path, read back with `skill/file`.
    const SKILL_ICON_PATH: &str = "assets/icon.png";
    /// What it stamps into a single-connector snapshot: a **snapshot-relative**
    /// path under the connector namespace, read back with `import/asset`.
    const CONNECTOR_ICON_PATH: &str = "avatars/connectors/github.svg";

    /// Preset reader stub. Anything absent from `enabled` reads as switched off,
    /// which is what a hand-deleted Preset looks like from the adapter's side.
    struct FakePresets {
        enabled: HashMap<String, bool>,
    }

    impl FakePresets {
        fn with(enabled: &[&str]) -> Self {
            Self {
                enabled: enabled.iter().map(|id| ((*id).to_owned(), true)).collect(),
            }
        }
    }

    #[async_trait]
    impl ExpertPresetReader for FakePresets {
        async fn is_enabled(&self, preset_id: &str) -> Result<bool, AppError> {
            Ok(self.enabled.get(preset_id).copied().unwrap_or(false))
        }

        async fn resolved(&self, preset_id: &str) -> Result<ResolvedPresetSnapshot, AppError> {
            Ok(ResolvedPresetSnapshot {
                preset_id: preset_id.to_owned(),
                preset_revision: 7,
                preset_name: format!("agent-store: {preset_id}"),
                target: PresetTarget::ExecutionStep,
                routing_description: None,
                // Deliberately different from the payload body: if the adapter
                // ever read the persona from the Preset instead of the snapshot,
                // the fidelity test would catch it.
                instructions: "PRESET COPY, NOT THE PERSONA".to_owned(),
                resolved_agent_id: Some("0190f5fe-7c00-7a00-8000-000000000114".to_owned()),
                resolved_agent_type: None,
                resolved_agent_backend: None,
                resolved_model: Some(nomifun_api_types::ModelPreference {
                    provider_id: Some("018f1234-5678-7abc-8def-012345678990".to_owned()),
                    model: "gpt-5".to_owned(),
                    required: true,
                }),
                reasoning_effort: None,
                included_skills: vec![],
                excluded_auto_skills: vec![],
                knowledge_policy: nomifun_api_types::PresetKnowledgePolicy::default(),
                knowledge_base_ids: vec![],
                mcp_server_ids: vec![],
                warnings: vec![],
            })
        }
    }

    async fn new_repo() -> Arc<dyn IPluginSnapshotRepository> {
        let db = nomifun_db::init_database_memory().await.expect("in-memory db");
        Arc::new(nomifun_db::SqlitePluginSnapshotRepository::new(db.pool().clone()))
    }

    /// One snapshot holding a team, its two members and a connector.
    ///
    /// The team lists the leader and a duplicate member on purpose: `team/run`
    /// de-duplicates and puts the leader first, and a pack whose order disagreed
    /// would make "who leads" a consumer-side guess.
    async fn seeded_repo(persona: &str) -> Arc<dyn IPluginSnapshotRepository> {
        seeded_repo_with(persona, false).await
    }

    /// The same fixture, with the icons the importer stamps (doc `51` §3.2.2):
    /// the **skill**'s icon is a skill-directory-relative path, the
    /// **connector**'s is a snapshot-relative one under `avatars/connectors/`.
    async fn seeded_repo_with_icons(persona: &str) -> Arc<dyn IPluginSnapshotRepository> {
        seeded_repo_with(persona, true).await
    }

    async fn seeded_repo_with(
        persona: &str,
        icons: bool,
    ) -> Arc<dyn IPluginSnapshotRepository> {
        let repo = new_repo().await;
        let lead = serde_json::json!({
            "id": AGENT_ID,
            "version": "1.0.0",
            "name": "Lead",
            "description": "lead",
            "skills": ["release-notes"],
            "tools": ["read_file"],
            "disallowed_tools": ["shell"],
            "model": "gpt-5-mini",
            "effort": "high",
            "max_turns": 40,
            "source": "codebuddy-plugin",
            "instructions": persona,
            "display_name": { "zh": "组长", "en": "Lead" },
            "memory": "keep notes",
            "avatar": "avatars/lead.png",
            // Doc `44`: the member's category is its own declaration.
            "category_id": "02-Engineering",
            "tags": [{ "zh": "技术工程", "en": "Engineering" }],
        })
        .to_string();
        let member = serde_json::json!({
            "id": MEMBER_ID,
            "version": "1.0.0",
            "name": "QA",
            "source": "codebuddy-plugin",
            "instructions": "qa persona",
        })
        .to_string();
        let team = serde_json::json!({
            "id": TEAM_ID,
            "version": "2.0.0",
            "name": "Demo team",
            "description": "demo",
            "source": "codebuddy-plugin",
            "lead_agent_id": AGENT_ID,
            "member_agent_ids": [MEMBER_ID, AGENT_ID, MEMBER_ID],
            "planner_policy": "planned",
            "routing_constraints": ["prefer_frontend"],
            "workflow_limits": { "max_parallel": 4 },
            "team_runtime_capabilities": ["planned_dag", "local_parallel"],
            // Doc `44`: package-level display metadata, on the top-level pack.
            "category_id": "04-DataAI",
            "tags": [
                { "zh": "数据智能", "en": "Data & AI" },
                { "zh": "办公效率", "en": null },
            ],
        })
        .to_string();
        let connector = serde_json::json!({
            "id": CONNECTOR_ID,
            "name": "github",
            "transport": {
                "type": "stdio",
                "command": "npx",
                "env": { "TOKEN": SECRET_SENTINEL },
            },
        })
        .to_string();
        let skill = serde_json::json!({
            "id": SKILL_ID,
            "version": "1.0.0",
            "name": SKILL_NAME,
            "slug": SKILL_NAME,
            "mode": "store-agent",
            "invocation_policy": "model-auto",
            "instructions_ref": SKILL_PATH,
            "relative_path": SKILL_PATH,
            "has_arguments_note": false,
        })
        .to_string();

        // Doc `51`: the importer writes the placed icon into the same `avatar`
        // key the package avatar uses, so the exporter's read path is exercised
        // against the payload shape production actually produces.
        let (skill, connector) = if icons {
            let mut skill: serde_json::Value =
                serde_json::from_str(&skill).expect("skill payload parses");
            skill["avatar"] = serde_json::json!(SKILL_ICON_PATH);
            let mut connector: serde_json::Value =
                serde_json::from_str(&connector).expect("connector payload parses");
            connector["avatar"] = serde_json::json!(CONNECTOR_ICON_PATH);
            (skill.to_string(), connector.to_string())
        } else {
            (skill, connector)
        };

        let components = vec![
            NewPluginSnapshotComponent {
                component_id: AGENT_ID,
                kind: "agent",
                name: "Lead",
                relative_path: Some("agents/lead.md"),
                compatibility_json: "{}",
                payload_json: &lead,
            },
            NewPluginSnapshotComponent {
                component_id: MEMBER_ID,
                kind: "agent",
                name: "QA",
                relative_path: Some("agents/qa.md"),
                compatibility_json: "{}",
                payload_json: &member,
            },
            NewPluginSnapshotComponent {
                component_id: TEAM_ID,
                kind: "team",
                name: "Demo team",
                relative_path: Some("plugin.json"),
                compatibility_json: "{}",
                payload_json: &team,
            },
            NewPluginSnapshotComponent {
                component_id: SKILL_ID,
                kind: "skill",
                name: SKILL_NAME,
                relative_path: Some(SKILL_PATH),
                compatibility_json: "{}",
                payload_json: &skill,
            },
            NewPluginSnapshotComponent {
                component_id: CONNECTOR_ID,
                kind: "connector",
                name: "github",
                relative_path: Some("mcp.json"),
                compatibility_json: "{}",
                payload_json: &connector,
            },
        ];

        repo.insert_snapshot_with_components(NewPluginSnapshot {
            snapshot_id: SNAPSHOT,
            name: "demo",
            version: "1.0.0",
            source_kind: "codebuddy-plugin",
            source_uri: Some("internal/traceability/only"),
            plugin_id: "demo",
            declared_version: "1.0.0",
            resolved_revision: None,
            content_digest: DIGEST,
            status: "completed",
            marketplace_id: None,
            entry_name: None,
            source_revision: None,
            components,
        })
        .await
        .expect("insert snapshot");
        repo
    }

    /// Register components as installed, the way the installer does: an
    /// agent/team becomes a Preset (so `preset_id` is the recorded id), a
    /// connector becomes an MCP server row.
    async fn install(repo: &Arc<dyn IPluginSnapshotRepository>, refs: &[(&str, &str, &str)]) {
        let borrowed: Vec<ComponentRuntimeRef<'_>> = refs
            .iter()
            .map(|(component_id, runtime_type, location)| ComponentRuntimeRef {
                snapshot_id: SNAPSHOT,
                component_id: *component_id,
                runtime_type: *runtime_type,
                location: *location,
                mcp_server_id: (*runtime_type == "connector").then_some(*location),
            })
            .collect();
        repo.mark_components_installed(&borrowed, 1)
            .await
            .expect("mark installed");
    }

    fn exporter(
        repo: Arc<dyn IPluginSnapshotRepository>,
        presets: FakePresets,
        policy: ExpertExportPolicy,
    ) -> AppServerExpertExport {
        AppServerExpertExport::new(repo, Arc::new(presets), policy)
    }

    /// The three Presets the standard fixture records: both Agents and the Team.
    fn recorded_presets() -> FakePresets {
        FakePresets::with(&[LEAD_PRESET, MEMBER_PRESET, "preset-team"])
    }

    /// `store-core` shape (doc `53` §3.2 / §3.4): installs record an
    /// `expert-pack` runtime ref and create **no Preset**. Export must still
    /// work — persona from the snapshot, declared-only model, no revision — or
    /// the resource host would have no export at all.
    #[tokio::test]
    async fn store_core_installed_expert_exports_without_a_preset() {
        let repo = seeded_repo("snapshot persona").await;
        install(
            &repo,
            &[
                (AGENT_ID, "expert-pack", SNAPSHOT),
                (MEMBER_ID, "expert-pack", SNAPSHOT),
                (TEAM_ID, "expert-pack", SNAPSHOT),
                (SKILL_ID, "skill", SKILL_PATH),
            ],
        )
        .await;
        // Empty preset reader: any Preset read would answer "disabled", so a
        // passing export proves the adapter no longer needs one.
        let export = exporter(repo, FakePresets::with(&[]), ExpertExportPolicy::allow_all());

        let pack = export.export_agent(AGENT_ID).await.expect("store-core export");
        assert_eq!(pack.persona.instructions, "snapshot persona");
        assert!(pack.provenance.preset_id.is_none());
        assert!(pack.provenance.preset_revision.is_none());
        assert!(pack.model.resolved.is_none());
        assert_eq!(pack.model.declared.as_deref(), Some("gpt-5-mini"));

        let team = export.export_team(TEAM_ID).await.expect("store-core team export");
        let roster = team.team.expect("team pack carries the roster");
        assert_eq!(roster.members.len(), 2);
    }

    /// The standard fixture: everything installed and enabled.
    async fn ready(persona: &str) -> AppServerExpertExport {
        let repo = seeded_repo(persona).await;
        install(
            &repo,
            &[
                (AGENT_ID, "preset", LEAD_PRESET),
                (MEMBER_ID, "preset", MEMBER_PRESET),
                (TEAM_ID, "preset", "preset-team"),
                (SKILL_ID, "skill", SKILL_PATH),
                (CONNECTOR_ID, "connector", MCP_SERVER_ID),
            ],
        )
        .await;
        exporter(repo, recorded_presets(), ExpertExportPolicy::allow_all())
    }

    /// The standard fixture with the package's Skill component left
    /// **un-materialized** (`installed = 0`) — what a component whose install
    /// failed looks like, and what a Team whose package ships no Skills looks
    /// like to this read.
    async fn repo_without_the_installed_skill() -> Arc<dyn IPluginSnapshotRepository> {
        let repo = seeded_repo("persona").await;
        install(
            &repo,
            &[
                (AGENT_ID, "preset", LEAD_PRESET),
                (MEMBER_ID, "preset", MEMBER_PRESET),
                (TEAM_ID, "preset", "preset-team"),
                (CONNECTOR_ID, "connector", MCP_SERVER_ID),
            ],
        )
        .await;
        repo
    }

    #[tokio::test]
    async fn persona_is_the_payload_body_verbatim_even_when_long() {
        // `skill/get` summarises at ~1200 characters. The persona must not
        // inherit that habit, and the Preset's own `instructions` is a different
        // string on purpose — so reading the wrong source fails here.
        let persona = format!("PERSONA-START {}", "x".repeat(1300));
        let provider = ready(&persona).await;
        let pack = provider.export_agent(AGENT_ID).await.expect("export");

        assert_eq!(pack.persona.instructions, persona);
        assert!(pack.persona.instructions.len() > 1200);
        assert_eq!(pack.persona.memory.as_deref(), Some("keep notes"));
        assert_eq!(pack.pack_format, APP_SERVER_EXPERT_PACK_FORMAT);
        assert_eq!(pack.kind, AppServerExpertPackKind::Agent);
        assert_eq!(pack.version, "1.0.0");
        assert_eq!(pack.model.declared.as_deref(), Some("gpt-5-mini"));
        assert_eq!(pack.model.resolved.as_ref().unwrap().model, "gpt-5");
        assert_eq!(pack.model.effort.as_deref(), Some("high"));
        assert_eq!(pack.model.max_turns, Some(40));
        assert_eq!(pack.tool_policy.disallowed_tools, vec!["shell".to_owned()]);
        assert_eq!(pack.provenance.content_digest, DIGEST);
        assert_eq!(pack.provenance.preset_revision, Some(7));
        assert_eq!(pack.provenance.preset_id.as_deref(), Some(LEAD_PRESET));
        assert_eq!(pack.runtime_binding.runtime, "nomi");
        assert!(!pack.runtime_binding.portable);
        // Skills ride as references with id == name.
        assert_eq!(pack.skills.len(), 1);
        assert_eq!(pack.skills[0].name, "release-notes");
        assert_eq!(pack.skills[0].id, "release-notes");
        // An agent has no connector surface, and that is faithful rather than a
        // gap: this format has no agent-level connector dependency (02 §5.1).
        assert!(pack.connectors.is_empty());
        assert!(pack.team.is_none());
    }

    #[tokio::test]
    async fn export_is_byte_identical_across_calls() {
        // No timestamp, and every list ordered: a consumer keys a cache on
        // `content_digest` and diffs two exports to see what changed upstream.
        let provider = ready("stable persona").await;
        let first = serde_json::to_string(&provider.export_agent(AGENT_ID).await.unwrap()).unwrap();
        let second = serde_json::to_string(&provider.export_agent(AGENT_ID).await.unwrap()).unwrap();
        assert_eq!(first, second);

        let team_first = serde_json::to_string(&provider.export_team(TEAM_ID).await.unwrap()).unwrap();
        let team_second = serde_json::to_string(&provider.export_team(TEAM_ID).await.unwrap()).unwrap();
        assert_eq!(team_first, team_second);
    }

    #[tokio::test]
    async fn the_roster_expands_leader_first_and_without_duplicates() {
        let provider = ready("persona").await;
        let pack = provider.export_team(TEAM_ID).await.expect("export team");
        let team = pack.team.as_ref().expect("team section");

        assert_eq!(pack.kind, AppServerExpertPackKind::Team);
        // The declared list is reported verbatim; the expansion is what is
        // de-duplicated. `team/run` does the same, so a consumer reading
        // `members` sees exactly the participants the engine would build.
        assert_eq!(
            team.member_agent_ids,
            vec![MEMBER_ID.to_owned(), AGENT_ID.to_owned(), MEMBER_ID.to_owned()]
        );
        let ids: Vec<&str> = team.members.iter().map(|member| member.id.as_str()).collect();
        assert_eq!(ids, vec![AGENT_ID, MEMBER_ID], "leader first, duplicate dropped");
        assert_eq!(team.routing_constraints, vec!["prefer_frontend".to_owned()]);
        assert_eq!(team.workflow_limits["max_parallel"], 4);
        // The team's own Preset is not part of the definition: no revision stamp,
        // and no model — the members carry theirs.
        assert_eq!(pack.provenance.preset_revision, None);
        assert!(pack.model.resolved.is_none());
        // …but the Skills the package brought **are** part of the definition, and
        // they come from the snapshot's install state rather than from the roster.
        assert_eq!(pack.skills.len(), 1);
        assert_eq!(pack.skills[0].id, SKILL_NAME);
        assert_eq!(pack.skills[0].name, SKILL_NAME);
        assert_eq!(pack.provenance.preset_id.as_deref(), Some("preset-team"));
    }

    #[tokio::test]
    async fn team_skills_and_member_skills_stay_two_sources() {
        // The package's own Skill (`alpha-playbook`) and the leader's frontmatter
        // declaration (`release-notes`) are different Skills from different
        // sources. Merging them server-side would invent a per-member binding that
        // `team_run` never had; the SDK's `materializePack` is what unions them.
        let provider = ready("persona").await;
        let pack = provider.export_team(TEAM_ID).await.expect("export team");
        let leader = &pack.team.as_ref().expect("team section").members[0];
        assert_eq!(pack.skills.len(), 1);
        assert_eq!(pack.skills[0].name, SKILL_NAME);
        assert_eq!(leader.skills.len(), 1);
        assert_eq!(leader.skills[0].name, "release-notes");

        // An **Agent** pack is untouched by the package-level Skill: an expert's
        // Skills are its own declaration — `include_skills` reads exactly this at
        // run time (`lib.rs`), so inheriting the package's would be a binding the
        // runtime never makes.
        let agent = provider.export_agent(AGENT_ID).await.expect("export agent");
        assert_eq!(agent.skills.len(), 1);
        assert_eq!(agent.skills[0].name, "release-notes");
    }

    #[tokio::test]
    async fn a_team_skill_the_installer_never_materialized_is_not_reported() {
        // "Declared in a manifest" is not what the host did: the Skill component
        // exists in the snapshot but was never installed, so the definition does
        // not claim to bring it (the member declarations are unaffected).
        let repo = repo_without_the_installed_skill().await;
        let provider = exporter(repo, recorded_presets(), ExpertExportPolicy::allow_all());
        let pack = provider.export_team(TEAM_ID).await.expect("export team");
        assert!(pack.skills.is_empty());
        assert_eq!(
            pack.team.as_ref().expect("team section").members[0].skills.len(),
            1
        );
    }

    #[tokio::test]
    async fn a_switched_off_skill_stays_in_the_pack() {
        // Unlike a Connector, a Skill has no enable state: `install/disable` writes
        // a catalogue marker only and the corpus stays usable
        // (`app_server_installer.rs`, `skill_disable_flag_only`), so the row's
        // `disabled` column must not subtract it from the definition.
        let repo = repo_without_the_installed_skill().await;
        install(&repo, &[(SKILL_ID, "skill", SKILL_PATH)]).await;
        repo.set_components_disabled(SNAPSHOT, &[SKILL_ID], true)
            .await
            .expect("disable the skill row");
        let provider = exporter(repo, recorded_presets(), ExpertExportPolicy::allow_all());
        let pack = provider.export_team(TEAM_ID).await.expect("export team");
        assert_eq!(pack.skills.len(), 1);
        assert_eq!(pack.skills[0].name, SKILL_NAME);
    }

    #[tokio::test]
    async fn a_team_with_an_uninstalled_member_fails_as_a_whole_and_names_it() {
        let repo = seeded_repo("persona").await;
        // The leader is installed, the member is not.
        install(&repo, &[(AGENT_ID, "preset", LEAD_PRESET)]).await;
        let provider = exporter(
            repo,
            FakePresets::with(&[LEAD_PRESET]),
            ExpertExportPolicy::allow_all(),
        );

        let error = provider.export_team(TEAM_ID).await.expect_err("partial roster");
        match error {
            ExpertPackError::NotInstalled(message) => {
                assert!(
                    message.contains(MEMBER_ID),
                    "a ten-member roster must not answer `some member is missing`: {message}"
                );
            }
            other => panic!("expected NotInstalled, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn installation_state_decides_not_installed_and_disabled() {
        let repo = seeded_repo("persona").await;
        // Never installed: there is no Preset, so there is nothing runnable to
        // describe.
        let untouched = exporter(
            repo.clone(),
            FakePresets::with(&[LEAD_PRESET]),
            ExpertExportPolicy::allow_all(),
        );
        assert!(matches!(
            untouched.export_agent(AGENT_ID).await,
            Err(ExpertPackError::NotInstalled(_))
        ));

        install(&repo, &[(AGENT_ID, "preset", LEAD_PRESET)]).await;

        // Which signal means "switched off"? The **Preset**, not the component
        // row's `disabled` column. `install/disable` writes both (`set_preset_enabled`
        // plus `set_components_disabled`, `app_server_installer.rs:353-358` and
        // `:956-963`), so in practice they agree — but only the Preset is what the
        // engine honours: every run path resolves through `PresetService`, which
        // refuses a disabled Preset. Reading the row here would accept an expert
        // `agent/run` would reject, so the adapter reads what the run path reads
        // (`team_run.rs:192-207` does the same).
        repo.set_components_disabled(SNAPSHOT, &[AGENT_ID], true)
            .await
            .expect("disable the row");
        let row_flag_only = exporter(
            repo.clone(),
            FakePresets::with(&[LEAD_PRESET]),
            ExpertExportPolicy::allow_all(),
        );
        assert!(
            row_flag_only.export_agent(AGENT_ID).await.is_ok(),
            "the row's flag is bookkeeping; the Preset is what the engine resolves"
        );

        // With the Preset off — the state `install/disable` actually produces —
        // the export refuses and says which of the two it is.
        let preset_off = exporter(repo, FakePresets::with(&[]), ExpertExportPolicy::allow_all());
        assert!(matches!(
            preset_off.export_agent(AGENT_ID).await,
            Err(ExpertPackError::Disabled(_))
        ));
    }

    #[tokio::test]
    async fn a_switched_off_preset_reports_disabled_not_missing() {
        // Installed, but the Preset itself is off (which is what `install/disable`
        // does, and what a hand-edit can do). "You turned this off" and "there is
        // no such thing" must not collapse into one answer.
        let repo = seeded_repo("persona").await;
        install(&repo, &[(AGENT_ID, "preset", LEAD_PRESET)]).await;
        // `FakePresets::with(&[])` = the reader sees it as switched off.
        let provider = exporter(repo, FakePresets::with(&[]), ExpertExportPolicy::allow_all());
        assert!(matches!(
            provider.export_agent(AGENT_ID).await,
            Err(ExpertPackError::Disabled(_))
        ));
    }

    #[tokio::test]
    async fn the_gate_runs_before_any_read() {
        // An EMPTY repository plus a denied id: reaching the database first would
        // answer `not_found`, so `policy_denied` here proves the gate is first.
        let repo = new_repo().await;
        let denied = ExpertExportPolicy::from_declared(&AgentStoreExpertExport {
            enabled: None,
            deny: Some(vec![AGENT_ID.to_owned()]),
            scripts: None,
        });
        let provider = exporter(repo.clone(), FakePresets::with(&[]), denied);
        assert!(matches!(
            provider.export_agent(AGENT_ID).await,
            Err(ExpertPackError::PolicyDenied(_))
        ));

        // The whole face can be switched off with one key.
        let off = ExpertExportPolicy::from_declared(&AgentStoreExpertExport {
            enabled: Some(false),
            deny: None,
            scripts: None,
        });
        let provider = exporter(repo, FakePresets::with(&[]), off);
        assert!(is_policy_denied(provider.export_team(TEAM_ID).await));
    }

    fn is_policy_denied(result: Result<AppServerExpertPack, ExpertPackError>) -> bool {
        matches!(result, Err(ExpertPackError::PolicyDenied(_)))
    }

    #[tokio::test]
    async fn an_unknown_id_is_not_found_and_the_message_names_it() {
        let provider = ready("persona").await;
        match provider.export_agent("wb-nope").await {
            Err(ExpertPackError::NotFound(message)) => assert!(message.contains("wb-nope")),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn connectors_come_from_the_install_state_not_the_manifest() {
        let provider = ready("persona").await;
        let pack = provider.export_team(TEAM_ID).await.expect("export");
        let connectors = &pack.connectors;
        assert_eq!(connectors.len(), 1);
        assert_eq!(connectors[0].id, MCP_SERVER_ID);
        assert_eq!(connectors[0].name, "github");
        assert!(connectors[0].enabled);

        // Switched off after install: no longer a dependency, and not silently
        // reported as one.
        let repo = seeded_repo("persona").await;
        install(
            &repo,
            &[
                (AGENT_ID, "preset", LEAD_PRESET),
                (MEMBER_ID, "preset", MEMBER_PRESET),
                (TEAM_ID, "preset", "preset-team"),
                (CONNECTOR_ID, "connector", MCP_SERVER_ID),
            ],
        )
        .await;
        repo.set_components_disabled(SNAPSHOT, &[CONNECTOR_ID], true)
            .await
            .expect("disable connector");
        let provider = exporter(
            repo,
            FakePresets::with(&[LEAD_PRESET, MEMBER_PRESET, "preset-team"]),
            ExpertExportPolicy::allow_all(),
        );
        let pack = provider.export_team(TEAM_ID).await.expect("export");
        assert!(pack.connectors.is_empty());
    }

    #[tokio::test]
    async fn a_pack_carries_no_connector_credential_and_no_absolute_path() {
        // The connector's own payload holds a stdio `command` and an env token.
        // The pack reports identity only (doc `24` §2/§5.3), and the adversarial
        // part of this test is that the sentinel is planted, not assumed absent.
        let provider = ready("persona").await;
        for pack in [
            provider.export_agent(AGENT_ID).await.unwrap(),
            provider.export_team(TEAM_ID).await.unwrap(),
        ] {
            let json = serde_json::to_string(&pack).unwrap();
            assert!(!json.contains(SECRET_SENTINEL), "credential value leaked");
            assert!(!json.contains("npx"), "transport command leaked");
            assert!(!json.contains("\"env\""), "connector env leaked");
            assert!(!json.contains("internal/traceability"), "source_uri leaked");
            // Doc `38` reverses half of the old rule: the *declared avatar path*
            // now travels in the pack — but only as a snapshot-relative path
            // backed by the `assets` list, never as a host URL or an absolute
            // path, and only when the asset provider is wired (it is not here).
            assert!(!json.contains("avatars/lead.png"), "asset path leaked without a provider");
            assert!(!json.contains("/api/app-server/"), "host URL leaked");
            assert!(!json.contains("C:\\"), "absolute path leaked");
        }
    }

    // ---------------------------------------------------------------
    // Plugin-level assets (doc `38`)
    // ---------------------------------------------------------------

    /// Deterministic fake of the snapshot-asset seam. Serves a fixed inventory
    /// (sorted, as the production provider guarantees) so the adapter's policy
    /// and avatar invariants can be pinned without a filesystem.
    struct FakeAssets {
        inventory: Vec<AppServerExpertAssetRef>,
    }

    impl FakeAssets {
        fn demo() -> Self {
            Self {
                inventory: vec![
                    asset("avatars/lead.png", AppServerExpertAssetKind::Avatar),
                    asset("avatars/team.png", AppServerExpertAssetKind::Avatar),
                    asset("bin/init_task.py", AppServerExpertAssetKind::Script),
                    asset("scripts/check.sh", AppServerExpertAssetKind::Script),
                ],
            }
        }

        /// `demo()` plus the connector icon the importer placed, so a reference
        /// to it resolves. Nothing else about the inventory changes, so a test
        /// comparing the two isolates exactly that one path (doc `51` §3.3.3).
        fn with_icons() -> Self {
            let mut inventory = Self::demo().inventory;
            inventory.push(asset(CONNECTOR_ICON_PATH, AppServerExpertAssetKind::Avatar));
            inventory.sort_by(|left, right| left.path.cmp(&right.path));
            Self { inventory }
        }
    }

    fn asset(path: &str, kind: AppServerExpertAssetKind) -> AppServerExpertAssetRef {
        AppServerExpertAssetRef {
            path: path.to_owned(),
            kind,
            size: 42,
            digest: "a".repeat(64),
        }
    }

    #[async_trait]
    impl SnapshotAssetProvider for FakeAssets {
        async fn assets(
            &self,
            snapshot_id: &str,
        ) -> Result<nomifun_api_types::AppServerImportAssetList, SkillFileError> {
            Ok(nomifun_api_types::AppServerImportAssetList {
                snapshot_id: snapshot_id.to_owned(),
                assets: self.inventory.clone(),
                truncated: false,
            })
        }

        async fn read(
            &self,
            _snapshot_id: &str,
            _path: &str,
        ) -> Result<SkillFileBytes, SkillFileError> {
            Ok(SkillFileBytes {
                bytes: b"bytes".to_vec(),
                content_type: "application/octet-stream".to_owned(),
            })
        }
    }

    fn exporter_with_assets(
        repo: Arc<dyn IPluginSnapshotRepository>,
        presets: FakePresets,
        policy: ExpertExportPolicy,
        assets: FakeAssets,
    ) -> AppServerExpertExport {
        AppServerExpertExport::new(repo, Arc::new(presets), policy).with_assets(Arc::new(assets))
    }

    /// The standard fixture with assets wired.
    async fn ready_with_assets(policy: ExpertExportPolicy) -> AppServerExpertExport {
        let repo = seeded_repo("persona").await;
        install(
            &repo,
            &[
                (AGENT_ID, "preset", LEAD_PRESET),
                (MEMBER_ID, "preset", MEMBER_PRESET),
                (TEAM_ID, "preset", "preset-team"),
                (SKILL_ID, "skill", SKILL_PATH),
                (CONNECTOR_ID, "connector", MCP_SERVER_ID),
            ],
        )
        .await;
        exporter_with_assets(repo, recorded_presets(), policy, FakeAssets::demo())
    }

    /// The standard fixture with icon-bearing payloads **and** an inventory that
    /// can serve the connector's icon — what a host that wired the asset seam
    /// looks like after doc `51` (TC-EX-301 / TC-EX-303).
    async fn ready_with_icons(policy: ExpertExportPolicy) -> AppServerExpertExport {
        let repo = seeded_repo_with_icons("persona").await;
        install(
            &repo,
            &[
                (AGENT_ID, "preset", LEAD_PRESET),
                (MEMBER_ID, "preset", MEMBER_PRESET),
                (TEAM_ID, "preset", "preset-team"),
                (SKILL_ID, "skill", SKILL_PATH),
                (CONNECTOR_ID, "connector", MCP_SERVER_ID),
            ],
        )
        .await;
        exporter_with_assets(repo, recorded_presets(), policy, FakeAssets::with_icons())
    }

    /// The domain-wide doc `51` contract, asserted on one pack: a team pack is
    /// the only place both reference lists appear together (an agent pack's
    /// connectors are always empty, `02` §5.1).
    #[tokio::test]
    async fn a_team_pack_carries_the_skill_and_connector_icons() {
        let provider = ready_with_icons(ExpertExportPolicy::allow_all()).await;
        let pack = provider.export_team(TEAM_ID).await.expect("export team");

        // The skill's icon is a **skill-directory-relative** path: the coordinate
        // system `skill/files` publishes and `skill/file` reads.
        assert_eq!(pack.skills.len(), 1);
        assert_eq!(pack.skills[0].icon.as_deref(), Some(SKILL_ICON_PATH));

        // The connector's icon is a **snapshot-relative** path that the pack's
        // own asset list must also serve (INV-2).
        assert_eq!(pack.connectors.len(), 1);
        assert_eq!(
            pack.connectors[0].icon.as_deref(),
            Some(CONNECTOR_ICON_PATH)
        );
        assert!(
            pack.assets.iter().any(|a| a.path == CONNECTOR_ICON_PATH),
            "the referenced icon must also be listed as an asset"
        );
    }

    /// TC-EX-304: a connector `icon` the pack cannot serve is dropped whole —
    /// never carried as a reference the consumer would fail to resolve.
    #[tokio::test]
    async fn a_connector_icon_the_pack_cannot_serve_is_dropped() {
        // Same payloads, an inventory without `avatars/connectors/github.svg`.
        let repo = seeded_repo_with_icons("persona").await;
        install(
            &repo,
            &[
                (AGENT_ID, "preset", LEAD_PRESET),
                (MEMBER_ID, "preset", MEMBER_PRESET),
                (TEAM_ID, "preset", "preset-team"),
                (SKILL_ID, "skill", SKILL_PATH),
                (CONNECTOR_ID, "connector", MCP_SERVER_ID),
            ],
        )
        .await;
        let provider =
            exporter_with_assets(repo, recorded_presets(), ExpertExportPolicy::allow_all(), FakeAssets::demo());

        let pack = provider.export_team(TEAM_ID).await.expect("export team");
        assert_eq!(pack.connectors.len(), 1);
        assert_eq!(
            pack.connectors[0].icon, None,
            "an unservable path must not travel"
        );
        // The skill's icon does not depend on the asset seam at all.
        assert_eq!(pack.skills[0].icon.as_deref(), Some(SKILL_ICON_PATH));
    }

    /// TC-EX-302 / INV-6: no icon means **no key**, not `null` — "absent" and
    /// "this format has no such field" must stay distinguishable (doc `38` D8).
    #[tokio::test]
    async fn an_absent_icon_omits_the_key_entirely() {
        let provider = ready_with_assets(ExpertExportPolicy::allow_all()).await;
        let pack = provider.export_team(TEAM_ID).await.expect("export team");
        assert_eq!(pack.skills[0].icon, None);
        assert_eq!(pack.connectors[0].icon, None);

        let json = serde_json::to_string(&pack).expect("serialize pack");
        assert!(
            !json.contains("\"icon\""),
            "the key itself must be absent, got: {json}"
        );
    }

    /// TC-EX-305: `[expert_export] scripts = false` subtracts script content
    /// only; an icon is `kind: "avatar"` and survives untouched.
    #[tokio::test]
    async fn a_scripts_off_policy_keeps_the_connector_icon() {
        let policy = ExpertExportPolicy::from_declared(&AgentStoreExpertExport {
            enabled: None,
            deny: None,
            scripts: Some(false),
        });
        let provider = ready_with_icons(policy).await;

        let pack = provider.export_team(TEAM_ID).await.expect("export team");
        assert_eq!(
            pack.connectors[0].icon.as_deref(),
            Some(CONNECTOR_ICON_PATH),
            "an avatar-kind asset is not subject to the scripts switch"
        );
        assert!(
            pack.assets
                .iter()
                .all(|a| a.kind == AppServerExpertAssetKind::Avatar)
        );
    }

    #[tokio::test]
    async fn the_top_level_pack_carries_assets_and_members_carry_none() {
        let provider = ready_with_assets(ExpertExportPolicy::allow_all()).await;

        let pack = provider.export_team(TEAM_ID).await.expect("export");

        let paths: Vec<&str> = pack.assets.iter().map(|a| a.path.as_str()).collect();
        // Sorted by `path` — the provider's guarantee, asserted here so a
        // reorder cannot slip through and break export determinism.
        assert_eq!(
            paths,
            vec!["avatars/lead.png", "avatars/team.png", "bin/init_task.py", "scripts/check.sh"]
        );
        for member in &pack.team.as_ref().unwrap().members {
            assert!(
                member.assets.is_empty(),
                "member pack {} must carry no assets (doc 38 D7)",
                member.id
            );
            assert!(member.avatar.is_none(), "member pack must name no avatar");
        }

        // A single-agent export is its own top-level pack and carries the same
        // snapshot-scoped list.
        let agent = provider.export_agent(AGENT_ID).await.expect("export");
        assert_eq!(agent.assets.len(), 4);
    }

    /// Doc `44` TC-CAT-011: the pack carries the market's display metadata —
    /// the top-level pack from its own package row, every member pack from its
    /// own declaration (unlike the snapshot-scoped `assets`, doc `44` D3), and
    /// a member with no declaration carries none.
    #[tokio::test]
    async fn a_pack_carries_its_own_category_and_tags() {
        let provider = ready_with_assets(ExpertExportPolicy::allow_all()).await;

        let pack = provider.export_team(TEAM_ID).await.expect("export");
        assert_eq!(
            pack.pack_format, APP_SERVER_EXPERT_PACK_FORMAT,
            "the pack always carries the current artifact format"
        );
        assert_eq!(pack.category_id.as_deref(), Some("04-DataAI"));
        assert_eq!(pack.tags.len(), 2);
        assert_eq!(pack.tags[0].zh.as_deref(), Some("数据智能"));
        assert_eq!(pack.tags[0].en.as_deref(), Some("Data & AI"));
        // A one-sided tag keeps the missing locale absent on the wire type.
        assert_eq!(pack.tags[1].zh.as_deref(), Some("办公效率"));
        assert_eq!(pack.tags[1].en, None);

        let members = &pack.team.as_ref().expect("team pack").members;
        let lead = members.iter().find(|m| m.id == AGENT_ID).expect("leader pack");
        assert_eq!(lead.category_id.as_deref(), Some("02-Engineering"));
        assert_eq!(lead.tags[0].zh.as_deref(), Some("技术工程"));

        let qa = members.iter().find(|m| m.id == MEMBER_ID).expect("member pack");
        assert!(qa.category_id.is_none());
        assert!(qa.tags.is_empty(), "an undeclared member carries no tags");

        // The single-agent export is the same row read as its own package.
        let agent = provider.export_agent(AGENT_ID).await.expect("export");
        assert_eq!(agent.category_id.as_deref(), Some("02-Engineering"));
    }

    #[tokio::test]
    async fn the_declared_avatar_is_the_team_rows_and_only_when_listed() {
        // The lead's payload declares `avatars/lead.png`; the team row's payload
        // declares none. The top-level pack's `avatar` therefore stays absent —
        // the team row is the package, and the leader's payload value must not
        // be borrowed for it.
        let provider = ready_with_assets(ExpertExportPolicy::allow_all()).await;
        let pack = provider.export_team(TEAM_ID).await.expect("export");
        assert!(pack.avatar.is_none());

        // A single agent *is* the package: its declared avatar is listed, so it
        // travels.
        let agent = provider.export_agent(AGENT_ID).await.expect("export");
        assert_eq!(agent.avatar.as_deref(), Some("avatars/lead.png"));

        // And when the declaration points outside the asset roots, the field
        // disappears rather than naming an unfetchable file (doc `38` D8).
        let repo = seeded_repo("persona").await;
        install(
            &repo,
            &[(AGENT_ID, "preset", LEAD_PRESET)],
        )
        .await;
        let unlisted = FakeAssets {
            inventory: vec![asset("avatars/team.png", AppServerExpertAssetKind::Avatar)],
        };
        let provider = exporter_with_assets(
            repo,
            FakePresets::with(&[LEAD_PRESET]),
            ExpertExportPolicy::allow_all(),
            unlisted,
        );
        let agent = provider.export_agent(AGENT_ID).await.expect("export");
        assert!(
            agent.avatar.is_none(),
            "an avatar outside the pack's own asset list must not travel"
        );
    }

    #[tokio::test]
    async fn the_policy_subtracts_scripts_but_not_avatars() {
        let policy = ExpertExportPolicy::from_declared(&AgentStoreExpertExport {
            enabled: None,
            deny: None,
            scripts: Some(false),
        });
        let provider = ready_with_assets(policy).await;

        let pack = provider.export_team(TEAM_ID).await.expect("export");

        let kinds: Vec<_> = pack.assets.iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            vec![
                AppServerExpertAssetKind::Avatar,
                AppServerExpertAssetKind::Avatar
            ]
        );
        assert_eq!(pack.avatar.as_deref(), None);
    }

    #[tokio::test]
    async fn a_host_without_the_asset_seam_exports_an_empty_list() {
        // The old `ready()` helper: no `with_assets`. Export must keep working,
        // with `assets: []` and no `avatar` — and `capabilities.snapshot_assets`
        // is the documented signal that distinguishes this from "ships none".
        let provider = ready("persona").await;
        let pack = provider.export_team(TEAM_ID).await.expect("export");
        assert!(pack.assets.is_empty());
        assert!(pack.avatar.is_none());
    }
}
