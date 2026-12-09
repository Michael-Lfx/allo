//! Agent Store catalog provider seams for the App Server protocol.
//!
//! The App Server protocol layer stays decoupled from the system Skill / MCP
//! services: production adapters are implemented in the composition root
//! (`nomifun-app`), while tests use the fakes below. Providers return
//! `nomifun_common::AppError`, which the protocol layer maps onto its stable
//! wire codes (`not_found`, `connector_unavailable`, ...).

use async_trait::async_trait;
use std::collections::HashMap;

use nomifun_api_types::{
    AppServerAgentDetail, AppServerAgentSummary, AppServerCompatibilityTriple,
    AppServerConnectorCallResult, AppServerConnectorCredential, AppServerConnectorDetail,
    AppServerConnectorProbeResult, AppServerConnectorRegistration, AppServerConnectorStatusView,
    AppServerConnectorSummary, AppServerExpertPack, AppServerImportAssetList, AppServerImportDetail,
    AppServerImportRequest,
    AppServerImportResult, AppServerImportSummary, AppServerInstallReplaceResult,
    AppServerInstallRequest, AppServerInstallResult,
    AppServerInstallStatus, AppServerMarketplaceAddRequest, AppServerMarketplaceDetail,
    AppServerMarketplaceEntry, AppServerMarketplaceEntrySnapshot, AppServerMarketplaceRefreshResult,
    AppServerMarketplaceRemoveResult, AppServerMarketplaceSummary,
    AppServerModelList,
    AppServerOAuthStartResult, AppServerOAuthStatusView,
    AppServerResourceManifest, AppServerSkillDetail, AppServerSkillFileList, AppServerSkillSummary,
    AppServerStoreInstallResult,
    AppServerStoreCategoriesResponse, AppServerStoreItem, AppServerStoreList, AppServerTeamDetail,
    AppServerTeamSummary,
};
use nomifun_common::{AppError, LocalizedVariant};
use std::collections::BTreeMap;

/// Wall-clock seconds for `fetched_at` fields. A free function so the trait's
/// default body needs no `chrono` dependency of its own.
fn chrono_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

/// Read-side Skill catalog (`skill/list`, `skill/get`).
#[async_trait]
pub trait SkillCatalogProvider: Send + Sync {
    async fn list(&self) -> Result<Vec<AppServerSkillSummary>, AppError>;
    async fn get(&self, id: &str) -> Result<AppServerSkillDetail, AppError>;
}

/// One skill file's bytes plus the metadata the wire needs to describe them.
///
/// Not a wire DTO: HTTP hands back the raw body with a `content-type` header,
/// so the content type travels beside the bytes rather than inside them. The
/// WS binding is the one that has to encode, and it does so at its own edge.
pub struct SkillFileBytes {
    pub bytes: Vec<u8>,
    pub content_type: String,
}

/// Largest single file the skill file face will serve.
///
/// A Skill's scripts and references are prose and small assets; anything this
/// large is not something a caller should pull through the protocol. The cap
/// lives at this seam rather than in the adapter because it is a **wire-shape**
/// decision: the size is read from metadata *before* the bytes are read, so an
/// oversized file is refused rather than loaded and then rejected.
pub const MAX_SKILL_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Why a skill file operation failed, at the seam.
///
/// A dedicated type rather than [`AppError`]: the wire distinguishes
/// `response_too_large` from `invalid_request` and `not_found` (`05` §4.3.1),
/// and `AppError` has no way to carry that third case without widening the
/// shared enum for every crate that matches on it. The protocol layer maps
/// these onto stable codes.
#[derive(Debug)]
pub enum SkillFileError {
    NotFound(String),
    InvalidRequest(String),
    /// Refused before reading: `size` is the file's own length.
    TooLarge { size: u64, limit: u64 },
    Internal(String),
}

/// Read-side Skill *file tree* (`skill/files`, `skill/file`).
///
/// Separate from [`SkillCatalogProvider`] because the two answer different
/// questions: the catalog describes a Skill as a catalog entry, this one serves
/// the directory it lives in. `skill/get` can only ever return a bounded
/// summary of the manifest, so without this seam the rest of a Skill's files
/// (`references/`, `scripts/`, `templates/`, `assets/`) have no read face at
/// all — see `docs/agent-store/24-external-agent-skill-and-mcp-access.zh.md`.
///
/// Implementations are responsible for path safety: an implementation that
/// trusts `path` turns this into an arbitrary local file read for any
/// authenticated caller. The protocol layer does not re-check it.
#[async_trait]
pub trait SkillFileProvider: Send + Sync {
    /// Every readable file inside the skill directory, plus its tree digest.
    async fn files(&self, skill_id: &str) -> Result<AppServerSkillFileList, SkillFileError>;

    /// One file's bytes, addressed by its skill-relative `path`.
    async fn read(&self, skill_id: &str, path: &str) -> Result<SkillFileBytes, SkillFileError>;
}

/// Read-side plugin-level **snapshot assets** (`import/assets`, `import/asset`,
/// doc `38`).
///
/// The files beside the skills in an immutable import snapshot — `avatars/`,
/// `bin/`, `scripts/` — are what an expert pack's `assets` names, and this is
/// the byte face behind it. The trait is shared by both consumers on purpose:
/// the export adapter lists it to fill the pack, and the wire face serves it to
/// a caller, so the address space cannot drift between "what the pack promises"
/// and "what `import/asset` reads".
///
/// Implementations are responsible for path safety, exactly as
/// [`SkillFileProvider`]: an implementation that trusts `path` turns an
/// authenticated endpoint into an arbitrary local file read. The protocol layer
/// does not re-check it.
///
/// The error type is [`SkillFileError`] deliberately: the four variants map
/// one-to-one onto the same stable wire codes the skill face already
/// documents, and a second error enum would duplicate that mapping for nothing.
#[async_trait]
pub trait SnapshotAssetProvider: Send + Sync {
    /// Every plugin-level asset inside the snapshot, sorted by `path`.
    async fn assets(&self, snapshot_id: &str) -> Result<AppServerImportAssetList, SkillFileError>;

    /// One asset's bytes, addressed by its snapshot-relative `path`.
    async fn read(&self, snapshot_id: &str, path: &str)
    -> Result<SkillFileBytes, SkillFileError>;
}

/// Install-state convenience: the resolved local view of an installed snapshot
/// (`store/resources`, doc `53` §3.3).
///
/// This is a **read-only** seam. It publishes where the installed bytes already
/// are — the immutable snapshot directory — instead of copying them, so a
/// caller that runs its own agent can consume skills, personas, assets and
/// connector registrations in place.
///
/// `not_found` when the snapshot was never imported, or when none of its
/// components is installed: the manifest describes the *installed* view, not the
/// catalogue.
#[async_trait]
pub trait ResourceManifestProvider: Send + Sync {
    async fn manifest(&self, snapshot_id: &str) -> Result<AppServerResourceManifest, AppError>;
}

/// Largest single asset file the snapshot-asset face will serve.
///
/// Same value as [`MAX_SKILL_FILE_BYTES`], kept as a **separate constant** on
/// purpose: the two budgets are two independent wire-shape decisions, and
/// raising the skill file cap must not silently widen what a plugin-level
/// `bin/` can push over the wire (or the reverse).
pub const MAX_SNAPSHOT_ASSET_BYTES: u64 = 2 * 1024 * 1024;

/// Largest asset inventory this face will return. Beyond it `truncated` is set.
pub const MAX_SNAPSHOT_ASSET_ENTRIES: usize = 512;

/// Read-side Connector catalog + status/probe (`connector/list|get|status|test`).
///
/// Every method takes the caller's `principal` (`34` §7): a connector's credential
/// state — which fields are still missing, whether it is configured at all — is a
/// statement **about that caller**, not about the host. `None` is a host-internal
/// caller, which acts for the installation owner.
#[async_trait]
pub trait ConnectorCatalogProvider: Send + Sync {
    async fn list(&self, principal: Option<&str>) -> Result<Vec<AppServerConnectorSummary>, AppError>;
    async fn get(&self, id: &str, principal: Option<&str>) -> Result<AppServerConnectorDetail, AppError>;
    async fn status(&self, id: &str, principal: Option<&str>)
    -> Result<AppServerConnectorStatusView, AppError>;
    async fn test(&self, id: &str) -> Result<AppServerConnectorProbeResult, AppError>;
    /// The same probe, resolving credentials **for one principal** (`34` §7): a
    /// connector's `secret:NAME` references are per-principal, so a probe on behalf
    /// of user A must not authenticate with user B's token.
    async fn test_for(
        &self,
        id: &str,
        principal: Option<&str>,
    ) -> Result<AppServerConnectorProbeResult, AppError>;

    /// Register a connector the host never imported from a marketplace
    /// (`connector/register`, doc `34` §6.5).
    ///
    /// The registration's transport **is** the credential declaration: its
    /// `${secret:NAME}` references become the form, so a server handed in by an
    /// external developer is fillable without a `token-schema.json` existing
    /// anywhere. Returns the projection for this caller, which is how the caller
    /// learns which keys are still missing.
    ///
    /// Implementations own two refusals, because only they can see the config: a
    /// blank name, and a name that belongs to a builtin server.
    async fn register(
        &self,
        registration: AppServerConnectorRegistration,
        principal: Option<&str>,
    ) -> Result<AppServerConnectorDetail, AppError>;
}

/// Connector OAuth pass-through. Only states and public errors cross this
/// seam; tokens never do.
#[async_trait]
pub trait ConnectorAuthProvider: Send + Sync {
    async fn auth_status(&self, id: &str) -> Result<AppServerOAuthStatusView, AppError>;
    /// Kick off the browser flow on the trusted host and return immediately.
    async fn auth_start(&self, id: &str) -> Result<AppServerOAuthStartResult, AppError>;
    async fn logout(&self, id: &str) -> Result<(), AppError>;
}

/// Largest serialized tool result the call proxy will return.
///
/// A tool result is a payload for a caller to use, not a bulk data channel; and
/// a refusal is better than a silently shortened JSON document, which the
/// caller would parse and believe.
pub const MAX_CONNECTOR_CALL_RESULT_BYTES: usize = 1024 * 1024;

/// Largest total size of the tool **schemas** a connector catalog response will
/// carry (`connector/get` / `connector/test`, doc `26` §5.2).
///
/// Names and descriptions are always kept — they are what a caller chooses by,
/// and they are cheap. Only `input_schema` values are dropped to stay inside
/// this budget, and each one is dropped **whole**: a half-truncated JSON Schema
/// would be parsed and believed, whereas an omitted one is reported through
/// `tools_truncated`. Refusing the whole response instead would turn one
/// outsized connector into a catalog that cannot be listed at all.
pub const MAX_CONNECTOR_TOOLS_BYTES: usize = 1024 * 1024;

/// Why a connector call produced no result, at the seam.
///
/// A dedicated type rather than [`AppError`] for the same reason as
/// [`SkillFileError`]: the wire separates `policy_denied`,
/// `connector_unavailable`, `connector_call_timeout`, `connector_call_failed`
/// and `response_too_large`, and [`AppError`] has no way to carry those without
/// widening the shared enum for every crate that matches on it. The protocol
/// layer maps these onto stable codes.
#[derive(Debug)]
pub enum ConnectorCallError {
    /// The request itself is unusable (e.g. an empty tool name).
    InvalidRequest(String),
    /// No such connector on this host.
    NotFound(String),
    /// The connector is registered but switched off.
    Unavailable(String),
    /// The host's `[connector_proxy]` policy refuses this connector/tool pair.
    PolicyDenied(String),
    /// The call did not finish inside the budget.
    Timeout { seconds: u64 },
    /// The upstream result exceeded [`MAX_CONNECTOR_CALL_RESULT_BYTES`].
    TooLarge { size: usize, limit: usize },
    /// Transport, protocol, or server failure.
    Failed(String),
}

/// The **call proxy** seam (`connector/call`, doc `24` §5).
///
/// Deliberately separate from [`ConnectorCatalogProvider`]: that one *describes*
/// connectors, this one *executes* on them, and only this one can be a security
/// boundary. Everything an MCP call needs — the transport, its credentials, the
/// OAuth token, the child process — stays behind this interface; what crosses it
/// is a tool name, an argument object, and the server's own result.
///
/// Implementations own the two gates, because only they can see the connector
/// row and the host policy:
///
/// 1. the connector must be registered **and enabled**;
/// 2. the `[connector_proxy]` policy must admit the pair — `enabled` is the
///    grant, and the optional `allow` / `deny` lists are the operator's
///    narrowing and subtraction (doc `26` §4).
///
/// A caller may not name a URL, a command, or a header: the addressable surface
/// is one registered connector id.
#[async_trait]
pub trait ConnectorCallProvider: Send + Sync {
    async fn call(
        &self,
        connector_id: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<AppServerConnectorCallResult, ConnectorCallError>;

    /// The same proxy, resolving credentials for one principal (`34` §7).
    ///
    /// Defaults to [`Self::call`] — a provider that has no per-principal
    /// credentials to offer behaves exactly as before, which is what the
    /// protocol's fakes and single-user hosts want.
    async fn call_for(
        &self,
        connector_id: &str,
        tool: &str,
        arguments: serde_json::Value,
        _principal: Option<&str>,
    ) -> Result<AppServerConnectorCallResult, ConnectorCallError> {
        self.call(connector_id, tool, arguments).await
    }
}

/// The connector **credential** face (`connector/credential/get|set|clear`, `34` §6.1).
///
/// Deliberately separate from [`ConnectorCatalogProvider`]: that one describes
/// connectors, this one is the only seam that *writes* — to the host's
/// `[credentials]` table and to a connector's own plain values. Everything it
/// touches is either a key name, a value the caller just supplied, or a value the
/// connector itself owns; a secret value is never read back out.
#[async_trait]
pub trait ConnectorCredentialProvider: Send + Sync {
    /// The form and state, as `principal` sees it.
    async fn get(
        &self,
        connector_id: &str,
        principal: Option<&str>,
    ) -> Result<AppServerConnectorCredential, AppError>;

    /// Store what the user typed; returns the new state.
    async fn set(
        &self,
        connector_id: &str,
        values: HashMap<String, String>,
        principal: Option<&str>,
    ) -> Result<AppServerConnectorCredential, AppError>;

    /// Forget this caller's entries (`keys: None` = every secret field). Idempotent.
    async fn clear(
        &self,
        connector_id: &str,
        keys: Option<Vec<String>>,
        principal: Option<&str>,
    ) -> Result<AppServerConnectorCredential, AppError>;
}

/// Import pipeline seam (`import/run`, `import/list`, `import/get`). The
/// source path is resolved and copied on the trusted host; providers return
/// only public projections (no absolute source paths, no credentials).
#[async_trait]
pub trait ImportProvider: Send + Sync {
    async fn run(&self, request: AppServerImportRequest) -> Result<AppServerImportResult, AppError>;
    async fn list(&self, limit: u32) -> Result<Vec<AppServerImportSummary>, AppError>;
    async fn get(&self, snapshot_id: &str) -> Result<AppServerImportDetail, AppError>;
}

/// Installer seam (`install/run|status|enable|disable|uninstall`, roadmap
/// Phase 2). Installation registers an imported snapshot's components into
/// the runtime; providers return only public projections.
#[async_trait]
pub trait InstallProvider: Send + Sync {
    /// Install a snapshot: register its components into the runtime.
    async fn install(&self, request: AppServerInstallRequest) -> Result<AppServerInstallResult, AppError>;

    /// Install `new_snapshot_id` **over** `old_snapshot_id` (`36` D5), carrying
    /// over what the old version's components already own.
    ///
    /// Order is the contract, not an implementation detail: the new snapshot is
    /// imported and installed **first**, and only a fully successful install
    /// releases the old one. A failure therefore leaves the previous
    /// installation untouched — a client that called "update" never ends up with
    /// nothing. Components are paired across the two snapshots by component id
    /// (`wb-<plugin>-<slug>`, stable across versions).
    ///
    /// Not a wire verb: `store/update-entry` is the only caller.
    async fn replace(
        &self,
        old_snapshot_id: &str,
        new_snapshot_id: &str,
    ) -> Result<AppServerInstallReplaceResult, AppError>;

    /// Current per-component installation state for a snapshot.
    async fn status(&self, snapshot_id: &str) -> Result<AppServerInstallStatus, AppError>;

    /// Disable installed components (runtime artifacts stay).
    async fn disable(&self, snapshot_id: &str, component_ids: &[String]) -> Result<AppServerInstallStatus, AppError>;

    /// Re-enable previously disabled components.
    async fn enable(&self, snapshot_id: &str, component_ids: &[String]) -> Result<AppServerInstallStatus, AppError>;

    /// Uninstall: remove runtime artifacts and clear the state (snapshot kept).
    async fn uninstall(&self, snapshot_id: &str, component_ids: &[String]) -> Result<AppServerInstallStatus, AppError>;
}

/// Marketplace seam (`market/add|list|get|remove|auto-update|entries/{e}/import`,
/// roadmap Phase 2). A marketplace is a catalog of discoverable plugins; adding
/// one registers its source, entries are imported through the normal snapshot
/// pipeline, and removal cascades uninstalls when confirmed.
#[async_trait]
pub trait MarketplaceProvider: Send + Sync {
    /// Register a marketplace source on the trusted host (directory in Phase A).
    async fn add(
        &self,
        request: AppServerMarketplaceAddRequest,
    ) -> Result<AppServerMarketplaceSummary, AppError>;

    /// Register a source **without fetching it**: the row lands in
    /// `market/list` with no entries and no resolved revision, and stays that
    /// way until a `refresh` actually downloads the source.
    ///
    /// The builtin default-marketplace fallback registers this way instead of
    /// through [`Self::add`]: the three official archives are 324 MiB together,
    /// ~290 MiB of it in `experts` alone, and a fresh install that may never
    /// open the store must not pay that during boot.
    ///
    /// Idempotent and **non-destructive**: an existing row — already fetched,
    /// or removed by the user — is returned exactly as it stands, so a host
    /// restart never clears a downloaded catalog and never resurrects a
    /// market the user removed.
    async fn register_unfetched(
        &self,
        marketplace_id: &str,
        name: &str,
        source_kind: &str,
        source: &str,
    ) -> Result<AppServerMarketplaceSummary, AppError>;

    /// All active marketplaces (registry projection, no entries).
    async fn list(&self) -> Result<Vec<AppServerMarketplaceSummary>, AppError>;

    /// One marketplace with its discovered entries.
    async fn get(&self, marketplace_id: &str) -> Result<AppServerMarketplaceDetail, AppError>;

    /// Remove a marketplace. `cascade` uninstalls snapshots installed from it
    /// (CodeBuddy semantics); snapshots themselves are kept.
    async fn remove(
        &self,
        marketplace_id: &str,
        cascade: bool,
    ) -> Result<AppServerMarketplaceRemoveResult, AppError>;

    /// Toggle auto-update for a marketplace.
    async fn set_auto_update(
        &self,
        marketplace_id: &str,
        enabled: bool,
    ) -> Result<AppServerMarketplaceSummary, AppError>;

    /// Re-fetch the marketplace source and rebuild the entries projection when
    /// the resolved revision changed (freshness short-circuit otherwise).
    async fn refresh(
        &self,
        marketplace_id: &str,
    ) -> Result<AppServerMarketplaceRefreshResult, AppError>;

    /// Ids the background auto-update sweep may refresh.
    ///
    /// An internal seam rather than a wire method: eligibility has to look at
    /// the source URI, which never crosses the public protocol (`18` §7). The
    /// scheduler is the only caller (doc 21 D7 ①).
    async fn auto_update_targets(&self) -> Result<Vec<String>, AppError>;

    /// Import one discovered entry (provenance links the snapshot back).
    async fn import_entry(
        &self,
        marketplace_id: &str,
        entry_name: &str,
    ) -> Result<AppServerImportResult, AppError>;

    /// Resolve the on-disk root of one entry (internal path, trusted host
    /// only). Used by the store asset endpoint to serve display assets
    /// (avatars) of entries that are not yet imported.
    async fn entry_dir(
        &self,
        marketplace_id: &str,
        entry_name: &str,
    ) -> Result<std::path::PathBuf, AppError>;

    /// Resolve the on-disk root of one marketplace (internal path, trusted
    /// host only). Used by the store asset endpoint for market-level assets
    /// (`icons/…`) that live outside any single entry directory.
    async fn market_dir(&self, marketplace_id: &str) -> Result<std::path::PathBuf, AppError>;
}

/// Read-side Agent catalog (`agent/list`, `agent/get`, docs/agent-store/05
/// §4.1): Agent Store AgentDefinitions, never Runtime Agent instances.
#[async_trait]
pub trait AgentCatalogProvider: Send + Sync {
    async fn list(&self) -> Result<Vec<AppServerAgentSummary>, AppError>;
    async fn get(&self, id: &str) -> Result<AppServerAgentDetail, AppError>;
}

/// Unified store catalog seam (`store/list`, `store/install-entry`, roadmap
/// Phase 3): winget-style aggregated catalog over all enabled marketplaces.
/// Items carry display metadata (plugin.json fidelity) and the current local
/// install state; install-entry runs import + runtime registration in one
/// idempotent call so clients only ever see a single "Install" action.
#[async_trait]
pub trait StoreProvider: Send + Sync {
    /// All store items across enabled marketplaces (grouped client-side).
    async fn list(&self) -> Result<AppServerStoreList, AppError>;

    /// The category dictionary across enabled markets plus the market-level
    /// tag vocabulary (`store/categories`, `43` §3.1). A market with no
    /// dictionary contributes nothing; absence is never an error.
    async fn categories(&self) -> Result<AppServerStoreCategoriesResponse, AppError> {
        let _ = self;
        Ok(AppServerStoreCategoriesResponse {
            fetched_at: chrono_now_secs(),
            marketplace_tags: vec![],
            items: vec![],
        })
    }

    /// Install one marketplace entry: import missing snapshots and register
    /// their components into the runtime. Idempotent — an already-installed
    /// entry returns the current state.
    async fn install_entry(
        &self,
        marketplace_id: &str,
        entry_name: &str,
    ) -> Result<AppServerStoreInstallResult, AppError>;

    /// Upgrade an installed entry to the version its marketplace now advertises
    /// (`36` §5.2).
    ///
    /// The new version is imported and installed **first**; only a fully
    /// successful install releases the old one, so a failure leaves the previous
    /// installation in place. Idempotent: an entry already at the advertised
    /// version answers `reused: true` with nothing attempted. An entry that is
    /// not installed is refused — never installed on the way past.
    async fn update_entry(
        &self,
        marketplace_id: &str,
        entry_name: &str,
    ) -> Result<AppServerStoreInstallResult, AppError>;

    /// Entries installed from `marketplace_id` that the background sweep may
    /// auto-upgrade, as entry names (doc `37` §3.3, D4–D6).
    ///
    /// A **host-only seam**, deliberately not a wire method: eligibility depends
    /// on facts the public protocol does not project — the snapshot components'
    /// `disabled` flag (a component the user switched off by hand must not be
    /// silently re-enabled by an upgrade) and the source tree's `blocked_reason`.
    /// Keeping the rule here means the sweep cannot grow a second, weaker filter
    /// that disagrees with `store/list`.
    ///
    /// `kinds` is the host's whitelist; an empty slice means "upgrade nothing"
    /// and must short-circuit before any catalog work.
    async fn auto_update_candidates(
        &self,
        marketplace_id: &str,
        kinds: &[String],
    ) -> Result<Vec<String>, AppError>;
}

/// Read-side Team catalog (`team/list`, `team/get`, docs/agent-store/05 §4.2).
#[async_trait]
pub trait TeamCatalogProvider: Send + Sync {
    async fn list(&self) -> Result<Vec<AppServerTeamSummary>, AppError>;
    async fn get(&self, id: &str) -> Result<AppServerTeamDetail, AppError>;
}

/// Why an expert export failed, at the seam.
///
/// A dedicated type rather than [`AppError`] for the same reason
/// [`SkillFileError`] is one: the wire has to distinguish "your policy said no"
/// and "you never installed this" from "there is no such Definition", and
/// `AppError` cannot carry a new code without widening the shared enum that every
/// crate matches on exhaustively.
#[derive(Debug)]
pub enum ExpertPackError {
    /// The host's `[expert_export]` table switched the face off, or the id is in
    /// its `deny` list. Never conflated with `NotFound`: "you turned this off"
    /// and "this does not exist" are different answers (same rule as
    /// `preset_disabled` / `agent_not_installed`).
    PolicyDenied(String),
    /// The Definition exists but was never installed, so there is no Preset and
    /// nothing runnable to describe. For a team this names the missing member —
    /// a ten-member roster must not answer "some member is missing".
    NotInstalled(String),
    /// Installed but switched off by `install/disable`.
    Disabled(String),
    NotFound(String),
    /// Refused before serializing because the pack would exceed the cap.
    TooLarge { size: u64, limit: u64 },
    Internal(String),
}

/// Largest serialized pack this face will return.
///
/// A pack is a *definition*, not a payload — skills travel by reference
/// (`docs/agent-store/32` §2), so even a large team lands far below this. The cap
/// exists so a pathological roster cannot turn one call into an unbounded
/// response. An oversized pack is **refused rather than truncated**: a shortened
/// JSON document would be parsed and believed.
pub const MAX_EXPERT_PACK_BYTES: u64 = 1024 * 1024;

/// Expert definition export (`agent/export`, `team/export`, doc `32`).
///
/// Deliberately separate from [`AgentCatalogProvider`] / [`TeamCatalogProvider`]:
/// those two never carry a persona (`frontmatter.rs:114`, `app_server.rs:435`),
/// and the store UI calls them on every browse. Folding the body into
/// `agent/get` would move this face's gate onto a method that cannot have one —
/// which is the whole reason it is its own seam.
///
/// The persona is the only bulk text that crosses here. Connector transport,
/// credentials, tool schemas and every runtime-internal id stay behind
/// (`24` §2/§5.3).
#[async_trait]
pub trait ExpertPackProvider: Send + Sync {
    /// One AgentDefinition as a portable pack.
    async fn export_agent(&self, agent_id: &str) -> Result<AppServerExpertPack, ExpertPackError>;

    /// One TeamDefinition as a portable pack: the roster, its policy, and every
    /// member expanded with the **leader first**.
    ///
    /// Fails as a whole when a member cannot be described. A partial roster is
    /// precisely the "looks usable" artifact doc `32` §6.4 refuses to emit, and
    /// `team/run` already refuses the same case before creating anything.
    async fn export_team(&self, team_id: &str) -> Result<AppServerExpertPack, ExpertPackError>;
}

/// Public model directory seam (`models/list`, REQ-PAR-05b). Projects the
/// provider registry into provider/model pairs; credentials and endpoints
/// never cross this seam.
#[async_trait]
pub trait ModelCatalogProvider: Send + Sync {
    async fn list(&self) -> Result<AppServerModelList, AppError>;
}

// ---------------------------------------------------------------------------
// Test fakes
// ---------------------------------------------------------------------------

/// In-memory model catalog fake.
pub struct FakeModelCatalog {
    pub models: Vec<nomifun_api_types::AppServerModelSummary>,
}

#[async_trait]
impl ModelCatalogProvider for FakeModelCatalog {
    async fn list(&self) -> Result<AppServerModelList, AppError> {
        Ok(AppServerModelList { items: self.models.clone() })
    }
}

/// In-memory Skill catalog fake.
pub struct FakeSkillCatalog {
    pub skills: Vec<AppServerSkillSummary>,
}

#[async_trait]
impl SkillCatalogProvider for FakeSkillCatalog {
    async fn list(&self) -> Result<Vec<AppServerSkillSummary>, AppError> {
        Ok(self.skills.clone())
    }

    async fn get(&self, id: &str) -> Result<AppServerSkillDetail, AppError> {
        let summary = self
            .skills
            .iter()
            .find(|skill| skill.id == id || skill.name == id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("skill {id} not found")))?;
        Ok(AppServerSkillDetail {
            summary,
            mode: "store-agent".into(),
            invocation_policy: "model-auto".into(),
            instructions_summary: None,
        })
    }
}

/// In-memory Connector catalog fake. `auth_status` is derived from a mutable
/// set of authenticated connectors; `probe_fail` forces `test` to fail so the
/// `connected` merge rule can be verified.
pub struct FakeConnectorCatalog {
    pub connectors: Vec<AppServerConnectorSummary>,
    pub auth_required_ids: Vec<String>,
    pub probe_fail_ids: Vec<String>,
}

impl FakeConnectorCatalog {
    fn find(&self, id: &str) -> Result<AppServerConnectorSummary, AppError> {
        self.connectors
            .iter()
            .find(|connector| connector.id == id || connector.name == id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("connector {id} not found")))
    }
}

#[async_trait]
impl ConnectorCatalogProvider for FakeConnectorCatalog {
    async fn list(&self, _principal: Option<&str>) -> Result<Vec<AppServerConnectorSummary>, AppError> {
        Ok(self.connectors.clone())
    }

    async fn get(
        &self,
        id: &str,
        _principal: Option<&str>,
    ) -> Result<AppServerConnectorDetail, AppError> {
        let summary = self.find(id)?;
        Ok(AppServerConnectorDetail {
            summary,
            tool_filter: Some("connector__<name>__<tool>".into()),
            tools: vec![],
            tools_truncated: false,
            auth_status: None,
            source: "system".into(),
            compatibility_status: nomifun_api_types::AppServerCompatibilityStatus::Compatible,
        })
    }

    async fn status(
        &self,
        id: &str,
        _principal: Option<&str>,
    ) -> Result<AppServerConnectorStatusView, AppError> {
        let summary = self.find(id)?;
        let connector_id = summary.id.clone();
        let authenticated = !self.auth_required_ids.contains(&connector_id);
        let status = if !authenticated {
            nomifun_api_types::AppServerConnectorStatus::AuthorizationRequired
        } else if self.probe_fail_ids.contains(&connector_id) {
            nomifun_api_types::AppServerConnectorStatus::Error
        } else {
            nomifun_api_types::AppServerConnectorStatus::Connected
        };
        Ok(AppServerConnectorStatusView {
            connector_id,
            status,
            auth_status: Some(if authenticated {
                AppServerOAuthStatusView { state: "authenticated".into(), error: None }
            } else {
                AppServerOAuthStatusView { state: "not_authenticated".into(), error: None }
            }),
            last_error: if self.probe_fail_ids.contains(&summary.id) {
                Some("mock probe failed".into())
            } else {
                None
            },
        })
    }

    async fn test(&self, id: &str) -> Result<AppServerConnectorProbeResult, AppError> {
        self.test_for(id, None).await
    }

    async fn test_for(
        &self,
        id: &str,
        _principal: Option<&str>,
    ) -> Result<AppServerConnectorProbeResult, AppError> {
        let summary = self.find(id)?;
        let connector_id = summary.id.clone();
        let failed = self.probe_fail_ids.contains(&connector_id);
        Ok(AppServerConnectorProbeResult {
            connector_id,
            success: !failed,
            tools: None,
            error: if failed { Some("mock probe failed".into()) } else { None },
            code: if failed { Some("MCP_CONNECTION_FAILED".into()) } else { None },
            tools_truncated: false,
        })
    }

    /// Registration is the one connector operation that is *inherently* host state,
    /// and this fake has none. Refusing keeps the protocol tests honest: a mock that
    /// pretended to register would make a route that never writes anything look
    /// green.
    async fn register(
        &self,
        _registration: AppServerConnectorRegistration,
        _principal: Option<&str>,
    ) -> Result<AppServerConnectorDetail, AppError> {
        Err(AppError::Internal(
            "FakeConnectorCatalog cannot register connectors".to_owned(),
        ))
    }
}

/// In-memory OAuth fake: `start` flips the connector into the authenticated set.
pub struct FakeConnectorAuth {
    pub authenticated: std::sync::Mutex<Vec<String>>,
}

#[async_trait]
impl ConnectorAuthProvider for FakeConnectorAuth {
    async fn auth_status(&self, id: &str) -> Result<AppServerOAuthStatusView, AppError> {
        let authenticated = self.authenticated.lock().map_err(|_| {
            AppError::Internal("fake oauth state lock poisoned".into())
        })?.iter().any(|value| value == id);
        Ok(AppServerOAuthStatusView {
            state: if authenticated { "authenticated".into() } else { "not_authenticated".into() },
            error: None,
        })
    }

    async fn auth_start(&self, id: &str) -> Result<AppServerOAuthStartResult, AppError> {
        self.authenticated.lock().map_err(|_| {
            AppError::Internal("fake oauth state lock poisoned".into())
        })?.push(id.to_owned());
        Ok(AppServerOAuthStartResult { connector_id: id.to_owned(), state: "started".into(), error: None })
    }

    async fn logout(&self, id: &str) -> Result<(), AppError> {
        let mut authenticated = self.authenticated.lock().map_err(|_| {
            AppError::Internal("fake oauth state lock poisoned".into())
        })?;
        authenticated.retain(|value| value != id);
        Ok(())
    }
}

/// In-memory import fake: canned run result + history.
pub struct FakeImportProvider {
    pub run_result: AppServerImportResult,
    pub summaries: Vec<AppServerImportSummary>,
    pub detail: Option<AppServerImportDetail>,
}

impl FakeImportProvider {
    pub fn new() -> Self {
        Self {
            run_result: AppServerImportResult {
                snapshot_id: "snap-demo".into(),
                name: "demo".into(),
                version: "1.0.0".into(),
                source_kind: "codebuddy-plugin".into(),
                status: "completed".into(),
                content_digest: "abc".into(),
                component_status: AppServerCompatibilityTriple {
                    semantic_status: "compatible_with_adapter".into(),
                    runtime_status: "not-verified".into(),
                    distribution_status: "local-only".into(),
                    reasons: vec![],
                },
                component_count: 0,
                imported_at: 1,
                reused: false,
                warnings: vec![],
                errors: vec![],
            },
            summaries: vec![],
            detail: None,
        }
    }
}

impl Default for FakeImportProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ImportProvider for FakeImportProvider {
    async fn run(&self, _request: AppServerImportRequest) -> Result<AppServerImportResult, AppError> {
        Ok(self.run_result.clone())
    }

    async fn list(&self, _limit: u32) -> Result<Vec<AppServerImportSummary>, AppError> {
        Ok(self.summaries.clone())
    }

    async fn get(&self, snapshot_id: &str) -> Result<AppServerImportDetail, AppError> {
        self.detail
            .clone()
            .ok_or_else(|| AppError::NotFound(format!("snapshot {snapshot_id} not found")))
    }
}

/// In-memory install fake: canned install result + per-component state.
pub struct FakeInstallProvider {
    pub install_result: AppServerInstallResult,
    pub status: AppServerInstallStatus,
}

impl FakeInstallProvider {
    pub fn new() -> Self {
        Self {
            install_result: AppServerInstallResult {
                snapshot_id: "snap-demo".into(),
                name: "demo".into(),
                version: "1.0.0".into(),
                installed_count: 0,
                skipped: vec![],
                warnings: vec![],
                errors: vec![],
                outcomes: vec![],
                resources: None,
            },
            status: AppServerInstallStatus {
                snapshot_id: "snap-demo".into(),
                components: vec![],
                outcomes: vec![],
                errors: vec![],
            },
        }
    }
}

impl Default for FakeInstallProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl InstallProvider for FakeInstallProvider {
    async fn install(
        &self,
        _request: AppServerInstallRequest,
    ) -> Result<AppServerInstallResult, AppError> {
        Ok(self.install_result.clone())
    }

    async fn status(&self, snapshot_id: &str) -> Result<AppServerInstallStatus, AppError> {
        if snapshot_id != self.status.snapshot_id {
            return Err(AppError::NotFound(format!("snapshot {snapshot_id} not found")));
        }
        Ok(self.status.clone())
    }

    async fn disable(
        &self,
        _snapshot_id: &str,
        _component_ids: &[String],
    ) -> Result<AppServerInstallStatus, AppError> {
        Ok(self.status.clone())
    }

    async fn enable(
        &self,
        _snapshot_id: &str,
        _component_ids: &[String],
    ) -> Result<AppServerInstallStatus, AppError> {
        Ok(self.status.clone())
    }

    async fn uninstall(
        &self,
        _snapshot_id: &str,
        _component_ids: &[String],
    ) -> Result<AppServerInstallStatus, AppError> {
        Ok(self.status.clone())
    }

    async fn replace(
        &self,
        _old_snapshot_id: &str,
        _new_snapshot_id: &str,
    ) -> Result<AppServerInstallReplaceResult, AppError> {
        Ok(AppServerInstallReplaceResult {
            install: self.install_result.clone(),
            released_count: 0,
            release_errors: vec![],
        })
    }
}

/// In-memory marketplace fake: one canned market + canned remove result.
pub struct FakeMarketplaceProvider {
    pub added: AppServerMarketplaceSummary,
    pub detail: AppServerMarketplaceDetail,
    pub remove_result: AppServerMarketplaceRemoveResult,
    pub imported: AppServerImportResult,
}

impl FakeMarketplaceProvider {
    pub fn new() -> Self {
        let summary = AppServerMarketplaceSummary {
            marketplace_id: "company-tools".into(),
            name: "company-tools".into(),
            description: Some("team catalog".into()),
            source_kind: "directory".into(),
            version: Some("1.0.0".into()),
            auto_update: false,
            enabled: true,
            entry_count: 2,
            added_at: 1,
            resolved_revision: None,
            last_checked_at: None,
        };
        Self {
            detail: AppServerMarketplaceDetail {
                summary: summary.clone(),
                entries: vec![
                    AppServerMarketplaceEntry {
                        name: "formatter".into(),
                        source_kind: "directory".into(),
                        source: "./plugins/formatter".into(),
                        version: Some("2.1.0".into()),
                        description: Some("Automatic code formatting".into()),
                        keywords: vec![],
                        category: None,
                        // Provenance is part of the entry projection (doc 16
                        // D-W13-1 ①). One imported entry and one untouched
                        // entry, so both shapes stay exercised on the wire.
                        // Localized manifest variants ride along verbatim
                        // (doc 18 §4 / D8=A); the reader picks by UI language.
                        localized: BTreeMap::from([(
                            "description_zh".to_owned(),
                            LocalizedVariant::Text("自动代码格式化".to_owned()),
                        )]),
                        strict: false,
                        blocked_reason: None,
                        snapshot: Some(AppServerMarketplaceEntrySnapshot {
                            snapshot_id: "0190f5fe-7c00-7a00-8000-0000000000aa".into(),
                            name: "formatter".into(),
                            version: "2.1.0".into(),
                            status: "completed".into(),
                            component_count: 2,
                            installed_count: 1,
                            imported_at: 1,
                        }),
                    },
                    AppServerMarketplaceEntry {
                        name: "deploy".into(),
                        source_kind: "github".into(),
                        source: "company/deploy-plugin".into(),
                        version: None,
                        description: None,
                        keywords: vec![],
                        category: None,
                        localized: BTreeMap::new(),
                        strict: false,
                        blocked_reason: None,
                        snapshot: None,
                    },
                ],
            },
            added: summary,
            remove_result: AppServerMarketplaceRemoveResult {
                marketplace_id: "company-tools".into(),
                snapshots: vec!["snap-demo".into()],
                uninstalled_components: vec!["wb-company-tools-formatter".into()],
                warnings: vec![],
            },
            imported: AppServerImportResult {
                snapshot_id: "snap-demo".into(),
                name: "formatter".into(),
                version: "2.1.0".into(),
                source_kind: "codebuddy-plugin".into(),
                status: "completed".into(),
                content_digest: "digest-abc".into(),
                component_status: AppServerCompatibilityTriple {
                    semantic_status: "compatible_with_adapter".into(),
                    runtime_status: "not-verified".into(),
                    distribution_status: "local-only".into(),
                    reasons: vec![],
                },
                component_count: 3,
                imported_at: 1,
                reused: false,
                warnings: vec![],
                errors: vec![],
            },
        }
    }
}

impl Default for FakeMarketplaceProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MarketplaceProvider for FakeMarketplaceProvider {
    async fn add(
        &self,
        _request: AppServerMarketplaceAddRequest,
    ) -> Result<AppServerMarketplaceSummary, AppError> {
        Ok(self.added.clone())
    }

    async fn register_unfetched(
        &self,
        marketplace_id: &str,
        name: &str,
        source_kind: &str,
        _source: &str,
    ) -> Result<AppServerMarketplaceSummary, AppError> {
        // The shape this method exists to pin: a row with nothing behind it.
        Ok(AppServerMarketplaceSummary {
            marketplace_id: marketplace_id.to_owned(),
            name: name.to_owned(),
            source_kind: source_kind.to_owned(),
            entry_count: 0,
            resolved_revision: None,
            last_checked_at: None,
            ..self.added.clone()
        })
    }

    async fn list(&self) -> Result<Vec<AppServerMarketplaceSummary>, AppError> {
        Ok(vec![self.added.clone()])
    }

    async fn get(&self, marketplace_id: &str) -> Result<AppServerMarketplaceDetail, AppError> {
        if marketplace_id != self.added.marketplace_id {
            return Err(AppError::NotFound(format!("marketplace {marketplace_id} not found")));
        }
        Ok(self.detail.clone())
    }

    async fn remove(
        &self,
        marketplace_id: &str,
        _cascade: bool,
    ) -> Result<AppServerMarketplaceRemoveResult, AppError> {
        if marketplace_id != self.added.marketplace_id {
            return Err(AppError::NotFound(format!("marketplace {marketplace_id} not found")));
        }
        Ok(self.remove_result.clone())
    }

    async fn set_auto_update(
        &self,
        marketplace_id: &str,
        enabled: bool,
    ) -> Result<AppServerMarketplaceSummary, AppError> {
        if marketplace_id != self.added.marketplace_id {
            return Err(AppError::NotFound(format!("marketplace {marketplace_id} not found")));
        }
        let mut summary = self.added.clone();
        summary.auto_update = enabled;
        Ok(summary)
    }

    async fn refresh(
        &self,
        marketplace_id: &str,
    ) -> Result<AppServerMarketplaceRefreshResult, AppError> {
        if marketplace_id != self.added.marketplace_id {
            return Err(AppError::NotFound(format!("marketplace {marketplace_id} not found")));
        }
        Ok(AppServerMarketplaceRefreshResult {
            marketplace_id: marketplace_id.to_owned(),
            changed: true,
            resolved_revision: "abc123def".into(),
            entry_count: self.detail.entries.len(),
            warnings: vec![],
        })
    }

    async fn auto_update_targets(&self) -> Result<Vec<String>, AppError> {
        // The fake models a local directory market, which is never an official
        // mirror, so nothing is auto-updatable here.
        Ok(Vec::new())
    }

    async fn import_entry(
        &self,
        marketplace_id: &str,
        entry_name: &str,
    ) -> Result<AppServerImportResult, AppError> {
        if marketplace_id != self.added.marketplace_id {
            return Err(AppError::NotFound(format!("marketplace {marketplace_id} not found")));
        }
        if !self.detail.entries.iter().any(|entry| entry.name == entry_name) {
            return Err(AppError::NotFound(format!("entry {entry_name} not found")));
        }
        Ok(self.imported.clone())
    }

    async fn entry_dir(
        &self,
        marketplace_id: &str,
        entry_name: &str,
    ) -> Result<std::path::PathBuf, AppError> {
        if marketplace_id != self.added.marketplace_id {
            return Err(AppError::NotFound(format!("marketplace {marketplace_id} not found")));
        }
        if !self.detail.entries.iter().any(|entry| entry.name == entry_name) {
            return Err(AppError::NotFound(format!("entry {entry_name} not found")));
        }
        Ok(std::path::PathBuf::from("/tmp/market/company-tools/plugins/formatter"))
    }

    async fn market_dir(&self, marketplace_id: &str) -> Result<std::path::PathBuf, AppError> {
        if marketplace_id != self.added.marketplace_id {
            return Err(AppError::NotFound(format!("marketplace {marketplace_id} not found")));
        }
        Ok(std::path::PathBuf::from("/tmp/market/company-tools"))
    }
}

/// In-memory Agent catalog fake (05 §4.1 shapes).
pub struct FakeAgentCatalog {
    pub agents: Vec<AppServerAgentSummary>,
}

#[async_trait]
impl AgentCatalogProvider for FakeAgentCatalog {
    async fn list(&self) -> Result<Vec<AppServerAgentSummary>, AppError> {
        Ok(self.agents.clone())
    }

    async fn get(&self, id: &str) -> Result<AppServerAgentDetail, AppError> {
        let summary = self
            .agents
            .iter()
            .find(|agent| agent.id == id || agent.name == id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("agent {id} not found")))?;
        Ok(AppServerAgentDetail {
            summary,
            effort: None,
            max_turns: None,
            disallowed_tools: vec![],
            memory: None,
            background: None,
            isolation: None,
            permission_mode_ignored: false,
            default_init_prompt: None,
            expert_type: None,
        })
    }
}

/// In-memory Team catalog fake (05 §4.2 shapes).
pub struct FakeTeamCatalog {
    pub teams: Vec<AppServerTeamSummary>,
    /// Connectors this fake's snapshots "installed". Empty by default: a Team
    /// with no snapshot-installed Connector binds none, which is the common case.
    pub connectors: Vec<String>,
}

#[async_trait]
impl TeamCatalogProvider for FakeTeamCatalog {
    async fn list(&self) -> Result<Vec<AppServerTeamSummary>, AppError> {
        Ok(self.teams.clone())
    }

    async fn get(&self, id: &str) -> Result<AppServerTeamDetail, AppError> {
        let summary = self
            .teams
            .iter()
            .find(|team| team.id == id || team.name == id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("team {id} not found")))?;
        Ok(AppServerTeamDetail {
            summary,
            planner_policy: "planned".into(),
            routing_constraints: vec![],
            workflow_limits: serde_json::json!({ "max_parallel": 4 }),
            team_runtime_capabilities: vec![
                "fixed_members".into(),
                "planning_context".into(),
                "planned_dag".into(),
                "local_parallel".into(),
                "retry".into(),
                "replan".into(),
                "events".into(),
                "artifacts".into(),
            ],
            connectors: self.connectors.clone(),
        })
    }
}

/// In-memory store fake: canned item list + install result.
pub struct FakeStoreProvider {
    pub items: Vec<AppServerStoreItem>,
    pub install_result: AppServerStoreInstallResult,
    /// Canned `store/categories` answer. Empty by default — the catalog fake
    /// has no market source to read a dictionary from.
    pub categories: AppServerStoreCategoriesResponse,
}

impl Default for FakeStoreProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeStoreProvider {
    pub fn new() -> Self {
        Self {
            items: vec![AppServerStoreItem {
                id: "company-tools/formatter".into(),
                marketplace_id: "company-tools".into(),
                marketplace_name: "company-tools".into(),
                entry_name: "formatter".into(),
                kind: "agent".into(),
                name: "formatter".into(),
                display_name: None,
                profession: None,
                description: Some("Automatic code formatting".into()),
                display_description: None,
                tags: vec![],
                quick_prompts: vec![],
                default_init_prompt: None,
                published_at: None,
                avatar_url: None,
                icon_url: None,
                download_size: None,
                sha256: None,
                available: true,
                unavailable_reason: None,
                required_connectors: vec![],
                version: "2.1.0".into(),
                source_kind: "directory".into(),
                installed: false,
                update_available: false,
                snapshot_id: None,
                installed_version: None,
                blocked_reason: None,
                category_id: None,
                category: None,
            }],
            install_result: AppServerStoreInstallResult {
                marketplace_id: "company-tools".into(),
                entry_name: "formatter".into(),
                snapshot_id: "snap-demo".into(),
                version: "2.1.0".into(),
                reused: false,
                installed_count: 3,
                warnings: vec![],
                errors: vec![],
                outcomes: vec![],
                previous_version: None,
                previous_snapshot_id: None,
                released_count: 0,
                resources: None,
            },
            categories: AppServerStoreCategoriesResponse {
                fetched_at: 0,
                marketplace_tags: vec![],
                items: vec![],
            },
        }
    }
}

#[async_trait]
impl StoreProvider for FakeStoreProvider {
    async fn list(&self) -> Result<AppServerStoreList, AppError> {
        Ok(AppServerStoreList { items: self.items.clone(), markets_pending: false })
    }

    async fn categories(&self) -> Result<AppServerStoreCategoriesResponse, AppError> {
        Ok(self.categories.clone())
    }

    async fn install_entry(
        &self,
        marketplace_id: &str,
        entry_name: &str,
    ) -> Result<AppServerStoreInstallResult, AppError> {
        if self
            .items
            .iter()
            .any(|item| item.marketplace_id == marketplace_id && item.entry_name == entry_name)
        {
            Ok(self.install_result.clone())
        } else {
            Err(AppError::NotFound(format!("entry {entry_name} not found")))
        }
    }

    async fn update_entry(
        &self,
        marketplace_id: &str,
        entry_name: &str,
    ) -> Result<AppServerStoreInstallResult, AppError> {
        let item = self
            .items
            .iter()
            .find(|item| item.marketplace_id == marketplace_id && item.entry_name == entry_name)
            .ok_or_else(|| AppError::NotFound(format!("entry {entry_name} not found")))?;
        if !item.installed {
            return Err(AppError::BadRequest(format!(
                "entry {entry_name} has no snapshot to update; use store/install-entry"
            )));
        }
        let mut result = self.install_result.clone();
        result.previous_version = item.installed_version.clone();
        result.previous_snapshot_id = item.snapshot_id.clone();
        result.released_count = if item.update_available { 1 } else { 0 };
        result.reused = !item.update_available;
        Ok(result)
    }

    /// The fake keeps the sweep's rule deliberately trivial (installed + has an
    /// update + kind whitelisted): the full eligibility rule — `blocked_reason`
    /// and the component `disabled` flag — lives in the real provider's
    /// implementation, where those facts exist.
    async fn auto_update_candidates(
        &self,
        marketplace_id: &str,
        kinds: &[String],
    ) -> Result<Vec<String>, AppError> {
        if kinds.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .items
            .iter()
            .filter(|item| {
                item.marketplace_id == marketplace_id
                    && item.installed
                    && item.update_available
                    && kinds.iter().any(|kind| kind.eq_ignore_ascii_case(&item.kind))
            })
            .map(|item| item.entry_name.clone())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_skill() -> AppServerSkillSummary {
        AppServerSkillSummary {
            id: "builtin:demo".into(),
            name: "demo".into(),
            description: Some("a demo skill".into()),
            version: "builtin".into(),
            source: "builtin".into(),
            origin: "builtin".into(),
            writable: false,
            compatibility_status: nomifun_api_types::AppServerCompatibilityStatus::Compatible,
            enabled: true,
            required_connectors: vec![],
            avatar_url: None,
            tags: vec![],
            display_name: None,
            display_description: None,
            quick_prompts: vec![],
        }
    }

    fn sample_connector() -> AppServerConnectorSummary {
        AppServerConnectorSummary {
            id: "0190f5fe-7c00-7a00-8000-000000000001".into(),
            name: "playwright".into(),
            description: None,
            kind: "stdio-mcp".into(),
            transport_summary: "npx @playwright/mcp".into(),
            auth_transport: "none".into(),
            credential: None,
            enabled: true,
            status: nomifun_api_types::AppServerConnectorStatus::Connected,
            avatar_url: None,
            display_name: None,
            display_description: None,
            tags: vec![],
            quick_prompts: vec![],
        }
    }

    #[tokio::test]
    async fn skill_catalog_lists_and_gets_by_id_or_name() {
        let catalog = FakeSkillCatalog { skills: vec![sample_skill()] };
        let listed = catalog.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(catalog.get("demo").await.unwrap().summary.name, "demo");
        assert!(matches!(
            catalog.get("missing").await,
            Err(AppError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn connector_status_never_reports_connected_after_a_failed_probe() {
        let catalog = FakeConnectorCatalog {
            connectors: vec![sample_connector()],
            auth_required_ids: vec![],
            probe_fail_ids: vec!["0190f5fe-7c00-7a00-8000-000000000001".into()],
        };
        let status = catalog.status("playwright", None).await.unwrap();
        assert_eq!(status.status.as_str(), "error");
        assert_ne!(status.status.as_str(), "connected");
    }

    #[tokio::test]
    async fn connector_status_requires_authorization_when_auth_missing() {
        let catalog = FakeConnectorCatalog {
            connectors: vec![sample_connector()],
            auth_required_ids: vec!["0190f5fe-7c00-7a00-8000-000000000001".into()],
            probe_fail_ids: vec![],
        };
        let status = catalog.status("playwright", None).await.unwrap();
        assert_eq!(status.status.as_str(), "authorization_required");
    }

    #[tokio::test]
    async fn connector_auth_start_then_status_then_logout_roundtrip() {
        let auth = FakeConnectorAuth { authenticated: std::sync::Mutex::new(vec![]) };
        let started = auth.auth_start("playwright").await.unwrap();
        assert_eq!(started.state, "started");
        assert_eq!(auth.auth_status("playwright").await.unwrap().state, "authenticated");
        auth.logout("playwright").await.unwrap();
        assert_eq!(auth.auth_status("playwright").await.unwrap().state, "not_authenticated");
    }
}
