use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use include_dir::Dir;
#[cfg(feature = "builtin-skills")]
use include_dir::include_dir;
use nomifun_api_types::{SkillCatalogSource, SkillId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{debug, warn};

use crate::constants::{
    PRESET_RULES_DIR_NAME, PRESET_SKILLS_DIR_NAME, BUILTIN_AUTO_SKILLS_SUBDIR,
    BUILTIN_RULES_DIR_NAME, COMMON_SKILL_DIRS, CRON_SKILLS_DIR_NAME, SKILL_MANIFEST_FILE,
    SKILLS_DIR_NAME,
};
use crate::error::ExtensionError;

/// Built-in skill corpus embedded into the binary at compile time.
///
/// Mirrors the strategy used by `nomifun-preset::builtin`: the corpus is
/// authoritative at build time; an optional on-disk override
/// (`NOMIFUN_BUILTIN_SKILLS_PATH`) is consulted at runtime for rapid
/// iteration and E2E fixtures.
///
/// Compiled out under `--no-default-features` (the Agent Store `store-core`
/// profile): the host runs no agent, so the corpus has no consumer and its
/// ~8.2 MB of assets must not ship (doc `53` §3.7). The empty corpus keeps
/// every downstream type unchanged.
#[cfg(feature = "builtin-skills")]
static BUILTIN_SKILLS: Dir<'static> =
    include_dir!("$CARGO_MANIFEST_DIR/../nomifun-app/assets/builtin-skills");

#[cfg(not(feature = "builtin-skills"))]
static BUILTIN_SKILLS: Dir<'static> = Dir::new("", &[]);

/// Name of the environment variable that, when set, overrides the embedded
/// corpus with an on-disk directory. Consumed by
/// [`resolve_skill_paths`] when building [`SkillPaths`].
pub const BUILTIN_SKILLS_ENV_VAR: &str = "NOMIFUN_BUILTIN_SKILLS_PATH";

const AGENT_SKILLS_DIR: &str = ".agents/skills";
const GLOBAL_AGENT_SKILLS_SOURCE_KEY: &str = "agents";
const PROJECT_AGENT_SKILLS_SOURCE_KEY: &str = "workspace";
pub const MARKET_SKILL_MAPPINGS_FILE_NAME: &str = ".nomifun-market-mappings.json";

/// Sidecar record linking a SkillHub identity to the actual manifest name on
/// disk. It is deliberately outside the database so existing installations
/// and profiles need no migration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MarketSkillMapping {
    pub source: String,
    pub market_source: String,
    pub owner: String,
    pub slug: String,
    pub installed_skill_id: String,
    pub version: Option<String>,
    pub installed_at: i64,
}

pub fn market_skill_mappings_path(paths: &SkillPaths) -> PathBuf {
    paths.user_skills_dir.join(MARKET_SKILL_MAPPINGS_FILE_NAME)
}

/// Read the market mapping sidecar fail-soft. A damaged sidecar must not make
/// the local Skill catalog unavailable; it only disables exact market reuse
/// until the next successful install rewrites the file.
pub async fn load_market_skill_mappings(paths: &SkillPaths) -> HashMap<String, MarketSkillMapping> {
    let path = market_skill_mappings_path(paths);
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return HashMap::new(),
        Err(error) => {
            warn!(path = %path.display(), error = %error, "unable to read Skill market mappings");
            return HashMap::new();
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(mappings) => mappings,
        Err(error) => {
            warn!(path = %path.display(), error = %error, "ignoring damaged Skill market mappings");
            HashMap::new()
        }
    }
}

/// Atomically persist the complete market mapping sidecar. Callers serialize
/// writes with the market installation lock.
pub async fn save_market_skill_mappings(
    paths: &SkillPaths,
    mappings: &HashMap<String, MarketSkillMapping>,
) -> Result<(), ExtensionError> {
    tokio::fs::create_dir_all(&paths.user_skills_dir).await?;
    let bytes = serde_json::to_vec_pretty(mappings)?;
    let path = market_skill_mappings_path(paths);
    let tmp_path = path.with_extension("json.tmp");
    tokio::fs::write(&tmp_path, bytes).await?;
    #[cfg(windows)]
    {
        // Windows does not replace an existing destination with rename. Keep
        // a same-directory backup while swapping so a failed second rename
        // can restore the previous mapping instead of losing it.
        let backup_path = path.with_extension("json.bak");
        if tokio::fs::try_exists(&backup_path).await? {
            tokio::fs::remove_file(&backup_path).await?;
        }
        if tokio::fs::try_exists(&path).await? {
            tokio::fs::rename(&path, &backup_path).await?;
        }
        if let Err(error) = tokio::fs::rename(&tmp_path, &path).await {
            if tokio::fs::try_exists(&backup_path).await.unwrap_or(false) {
                let _ = tokio::fs::rename(&backup_path, &path).await;
            }
            return Err(error.into());
        }
        let _ = tokio::fs::remove_file(&backup_path).await;
    }
    #[cfg(not(windows))]
    tokio::fs::rename(&tmp_path, &path).await?;
    Ok(())
}

/// Managed Agent Store skill subtree under `user_skills_dir`
/// (`<user_skills_dir>/agent-store/<snapshot_id>/<slug>/SKILL.md`).
const AGENT_STORE_MANAGED_SUBDIR: &str = "agent-store";

/// Directory levels scanned under a user Skill root. The managed Agent
/// Store layout nests skills two levels deeper than the flat
/// `<slug>/SKILL.md`, so the bound must reach
/// `agent-store/<snapshot_id>/<slug>/SKILL.md`.
const USER_SKILLS_SCAN_DEPTH: usize = 3;

/// Expose the embedded builtin skills corpus for startup
/// materialization. Consumers outside this crate should not depend on
/// `include_dir` directly.
pub fn builtin_skills_corpus() -> &'static Dir<'static> {
    &BUILTIN_SKILLS
}

/// Build the on-disk materialization version for the embedded builtin skill
/// corpus. This deliberately includes a content fingerprint, not just the app
/// version, so asset-only changes refresh `{data_dir}/builtin-skills` even
/// when the crate version stays unchanged during development.
pub fn builtin_skills_materialize_version(app_version: &str) -> String {
    let fingerprint = builtin_skills_corpus_fingerprint();
    format!("{app_version}+skills.{}", &fingerprint[..12])
}

/// Deterministic SHA-256 fingerprint for the embedded builtin skill corpus.
pub fn builtin_skills_corpus_fingerprint() -> String {
    let mut files = Vec::new();
    collect_corpus_files(&BUILTIN_SKILLS, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    for (path, contents) in files {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(contents);
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

fn collect_corpus_files(dir: &'static Dir<'static>, out: &mut Vec<(String, &'static [u8])>) {
    for file in dir.files() {
        out.push((file.path().to_string_lossy().into_owned(), file.contents()));
    }
    for subdir in dir.dirs() {
        collect_corpus_files(subdir, out);
    }
}

// ---------------------------------------------------------------------------
// Skill paths resolution
// ---------------------------------------------------------------------------

/// Resolved base directories for skill and rule management.
///
/// `builtin_skills_dir` always points at a real on-disk directory.
/// In production it resolves to `{data_dir}/builtin-skills/`, populated
/// at startup by [`crate::startup_materialize::materialize_if_needed`].
/// In dev/test it can be redirected via [`BUILTIN_SKILLS_ENV_VAR`].
#[derive(Debug, Clone)]
pub struct SkillPaths {
    /// Root data directory (~/.nomifun/).
    pub data_dir: PathBuf,
    /// User-created skills directory (~/.nomifun/skills/).
    pub user_skills_dir: PathBuf,
    /// Per-job cron skills directory (~/.nomifun/cron/skills/).
    pub cron_skills_dir: PathBuf,
    /// Built-in skills directory on disk. Always set.
    /// Points to `{data_dir}/builtin-skills/` in production (populated at
    /// startup by `startup_materialize::materialize_if_needed`) or
    /// wherever [`BUILTIN_SKILLS_ENV_VAR`] points in dev mode.
    pub builtin_skills_dir: PathBuf,
    /// Built-in rules directory (app bundle resource).
    pub builtin_rules_dir: PathBuf,
    /// Preset-level rules directory (~/.nomifun/preset-rules/).
    pub preset_rules_dir: PathBuf,
    /// Preset-level skills directory (~/.nomifun/preset-skills/).
    pub preset_skills_dir: PathBuf,
    /// Stable roots for Skills discovered outside application data.
    pub catalog_roots: CatalogSkillRoots,
}

/// Resolve standard skill paths.
///
/// `app_resource_dir` is the application's bundled resource directory
/// (e.g. the binary's parent or a configured resource path); only
/// `builtin_rules_dir` is still derived from it — built-in skills live
/// under `data_dir` (materialized at startup from the embedded corpus)
/// unless redirected via [`BUILTIN_SKILLS_ENV_VAR`].
///
/// `data_dir` is the user-level data root (e.g. `~/.nomifun/`) and
/// determines where user skills, preset resources, and the built-in
/// skills tree (`{data_dir}/builtin-skills/`) live. Per-conversation
/// agent skills are no longer materialized on disk — see
/// [`materialize_skills_for_agent`] for the symlink contract.
pub fn resolve_skill_paths(app_resource_dir: &Path, data_dir: &Path) -> SkillPaths {
    let builtin_skills_dir = std::env::var(BUILTIN_SKILLS_ENV_VAR)
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.join(crate::constants::BUILTIN_SKILLS_DIR_NAME));

    SkillPaths {
        data_dir: data_dir.to_path_buf(),
        user_skills_dir: data_dir.join(SKILLS_DIR_NAME),
        cron_skills_dir: data_dir.join(CRON_SKILLS_DIR_NAME),
        builtin_skills_dir,
        builtin_rules_dir: app_resource_dir.join(BUILTIN_RULES_DIR_NAME),
        preset_rules_dir: data_dir.join(PRESET_RULES_DIR_NAME),
        preset_skills_dir: data_dir.join(PRESET_SKILLS_DIR_NAME),
        catalog_roots: CatalogSkillRoots::discover(),
    }
}

// ---------------------------------------------------------------------------
// A'. 伙伴自进化技能：分层范围 + 路径助手 + 写原语
//
// 专属技能落 {user_skills_dir}/companion/{companion_id}/{name}/，共享技能落
// {user_skills_dir}/shared/{name}/，草稿落 {user_skills_dir}/_drafts/{companion_id}/{name}/。
// 正文以磁盘 SKILL.md 为事实源（companion store 的 companion_skills 表只存元数据）。
// ---------------------------------------------------------------------------

/// 技能归属范围。
///
/// - `User`：App Server 写面（W12）管理的用户技能，落
///   `{user_skills_dir}/{name}/`——**与 [`delete_skill`] 的删除目标逐字一致**，
///   也是 [`resolve_skill_source_path`] 的首选位置（用户技能按设计覆盖同名内置）。
/// - `Shared`（伙伴链路全员可用）或 `Companion(id)`（伙伴专属）。
#[derive(Debug, Clone)]
pub enum SkillScope {
    User,
    Shared,
    Companion(String),
}

/// `{user_skills_dir}/companion`
pub fn companion_skills_root(paths: &SkillPaths) -> PathBuf {
    paths.user_skills_dir.join("companion")
}

/// `{user_skills_dir}/shared`
pub fn shared_skills_root(paths: &SkillPaths) -> PathBuf {
    paths.user_skills_dir.join("shared")
}

/// `{user_skills_dir}/_drafts`
pub fn drafts_root(paths: &SkillPaths) -> PathBuf {
    paths.user_skills_dir.join("_drafts")
}

/// Resolve the on-disk directory for a scoped skill. `draft=true` routes to the
/// review staging area. Both `name` and any `companion_id` are validated against
/// path traversal via [`validate_filename`].
pub fn skill_dir_for(
    paths: &SkillPaths,
    scope: &SkillScope,
    name: &str,
    draft: bool,
) -> Result<PathBuf, ExtensionError> {
    validate_filename(name)?;
    let base = match (scope, draft) {
        (SkillScope::Companion(cid), false) => {
            validate_filename(cid)?;
            companion_skills_root(paths).join(cid)
        }
        (SkillScope::Companion(cid), true) => {
            validate_filename(cid)?;
            drafts_root(paths).join(cid)
        }
        (SkillScope::User, _) => paths.user_skills_dir.clone(),
        (SkillScope::Shared, _) => shared_skills_root(paths),
    };
    Ok(base.join(name))
}

/// 一份技能在磁盘上的归属类别（`16` R17 / W12 写面用）。
///
/// 只描述**布局事实**，不描述权限策略：`is_writable` 是写面唯一的可写判据，
/// 分类依据是 [`SkillPaths`] 的根 + [`list_available_skills`] 给出的 location。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillOrigin {
    /// `{user_skills_dir}/{name}/`——用户技能，App Server 写面唯一可写类别。
    User,
    /// `{user_skills_dir}/shared/{name}/`——伙伴链路的全员共享技能。
    Shared,
    /// `{user_skills_dir}/companion/{companion_id}/{name}/`——伙伴专属技能。
    Companion,
    /// `{user_skills_dir}/_drafts/{companion_id}/{name}/`——审阅暂存区。
    Draft,
    /// `{user_skills_dir}/agent-store/{snapshot_id}/{slug}/`——市场安装产物
    /// （由 `nomifun-importer` 的 `InstallerService::materialize_skills` 写入）。
    Marketplace,
    /// `{builtin_skills_dir}/…`——内置语料（含 `auto-inject/`）。
    Builtin,
    /// 不属于以上任何根（外部目录、未知命名空间层级）。
    Unmanaged,
}

impl SkillOrigin {
    /// Wire / 文案用的稳定小写标识。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Shared => "shared",
            Self::Companion => "companion",
            Self::Draft => "draft",
            Self::Marketplace => "marketplace",
            Self::Builtin => "builtin",
            Self::Unmanaged => "unmanaged",
        }
    }

    /// 写面可写性：**只有** [`SkillOrigin::User`] 为真。这一条是「用户技能 vs
    /// 市场安装产物 vs 内置」区分的唯一判据，读面（`writable` 字段）与写面
    /// （归属门）必须同源。
    pub fn is_writable(self) -> bool {
        matches!(self, Self::User)
    }

    /// 写面拒绝只读来源时给出的原因（英文，与协议其余 message 一致）。
    pub fn read_only_reason(self) -> Option<&'static str> {
        match self {
            Self::User => None,
            Self::Shared => Some(
                "shared skills are managed by the companion flow, not by the store write face",
            ),
            Self::Companion => Some(
                "companion-scoped skills are managed by the companion flow, not by the store write face",
            ),
            Self::Draft => Some("draft skills are staged for review, not managed content"),
            Self::Marketplace => Some(
                "installed marketplace skills are read-only here; uninstall them through the \
                 installer/marketplace chain (install/uninstall)",
            ),
            Self::Builtin => Some("built-in skills are read-only"),
            Self::Unmanaged => Some("this skill is not in a managed user skill directory"),
        }
    }
}

/// Classify one catalog `location` (as emitted by [`list_available_skills`]) by
/// its on-disk owner. Directory depth is what separates a user skill from the
/// namespaced trees below it, so the first path segment decides the answer.
pub fn skill_origin_of(paths: &SkillPaths, location: &Path) -> SkillOrigin {
    if location.starts_with(&paths.builtin_skills_dir) {
        return SkillOrigin::Builtin;
    }
    let Ok(relative) = location.strip_prefix(&paths.user_skills_dir) else {
        return SkillOrigin::Unmanaged;
    };
    let mut segments = relative.components();
    let Some(first) = segments.next() else {
        // `location` *is* `user_skills_dir` — not a skill directory.
        return SkillOrigin::Unmanaged;
    };
    if segments.next().is_none() {
        // Flat `<name>/` directly under the root: the only writable class.
        return SkillOrigin::User;
    }
    match first.as_os_str().to_string_lossy().as_ref() {
        AGENT_STORE_MANAGED_SUBDIR => SkillOrigin::Marketplace,
        "companion" => SkillOrigin::Companion,
        "_drafts" => SkillOrigin::Draft,
        "shared" => SkillOrigin::Shared,
        // Unknown namespace under the user root: never writable, because the
        // write face has no rule for who owns it.
        _ => SkillOrigin::Unmanaged,
    }
}

/// Whether the store write face (`16` R17 / W12) may manage this catalog entry.
///
/// Two conditions, both layout facts: the entry is a flat user-root skill
/// ([`SkillOrigin::User`]) **and** its directory basename equals the public id.
/// The second half matters because the id *is* the scan-reported
/// frontmatter name: a directory whose basename disagrees would make
/// [`delete_skill`] (which joins the id) remove the wrong path. The read face
/// and the write face both call this, so `writable` on the wire cannot promise
/// something the write face then refuses.
pub fn is_writable_skill(paths: &SkillPaths, name: &str, location: &Path) -> bool {
    skill_origin_of(paths, location).is_writable() && location == paths.user_skills_dir.join(name)
}

/// Resolve the `SKILL.md` path for a catalog `location`.
///
/// Built-in items point at the manifest file; user-root items point at the
/// skill *directory* (`scan_skill_dirs` records directories). Reading the
/// location directly therefore yields nothing for any user skill, so every
/// reader must pass through here.
pub fn skill_manifest_path(location: &Path) -> PathBuf {
    if location.is_dir() {
        location.join(SKILL_MANIFEST_FILE)
    } else {
        location.to_path_buf()
    }
}

/// 起草一份技能所需的字段。`name`/`description` 必填，其余可选。
#[derive(Debug, Clone)]
pub struct SkillDraftInput {
    pub name: String,
    pub description: String,
    pub when_to_use: Option<String>,
    pub allowed_tools: Option<String>,
    pub paths: Option<String>,
    pub body: String,
}

/// 拼一份合法 SKILL.md：YAML frontmatter（name/description 必填，其余可选）+ 正文。
pub fn build_skill_md(input: &SkillDraftInput) -> String {
    let mut fm = String::from("---\n");
    fm.push_str(&format!("name: {}\n", input.name));
    fm.push_str(&format!("description: {}\n", input.description));
    if let Some(w) = &input.when_to_use {
        if !w.is_empty() {
            fm.push_str(&format!("when-to-use: {w}\n"));
        }
    }
    if let Some(t) = &input.allowed_tools {
        if !t.is_empty() {
            fm.push_str(&format!("allowed-tools: {t}\n"));
        }
    }
    if let Some(p) = &input.paths {
        if !p.is_empty() {
            fm.push_str(&format!("paths: {p}\n"));
        }
    }
    fm.push_str("---\n\n");
    fm.push_str(&input.body);
    if !input.body.ends_with('\n') {
        fm.push('\n');
    }
    fm
}

/// 把 agent 起草的字段物化成磁盘上的 SKILL.md（整条自进化链路唯一缺失的底层原语）。
/// 空 description 直接拒（frontmatter 双侧契约）；`draft=true` 落到审阅暂存区。
pub async fn create_skill(
    paths: &SkillPaths,
    scope: &SkillScope,
    draft: bool,
    input: &SkillDraftInput,
) -> Result<PathBuf, ExtensionError> {
    validate_filename(&input.name)?;
    if input.description.trim().is_empty() {
        return Err(ExtensionError::InvalidSkillPath(format!(
            "skill '{}' has empty description",
            input.name
        )));
    }
    let dir = skill_dir_for(paths, scope, &input.name, draft)?;
    tokio::fs::create_dir_all(&dir).await?;
    let content = build_skill_md(input);
    tokio::fs::write(dir.join(SKILL_MANIFEST_FILE), content).await?;
    // Optimization 6: create support file subdirectories so the skill can
    // reference external files (reference docs, code templates, helper scripts).
    // These are created empty — the skill body or downstream tools populate them.
    for sub in &["references", "templates", "scripts"] {
        tokio::fs::create_dir_all(dir.join(sub)).await?;
    }
    debug!(skill = %input.name, dir = %dir.display(), draft, "companion skill created");
    Ok(dir)
}

/// 应用内编辑：整文覆写一份已存在技能的 SKILL.md，但写前校验 frontmatter 合法且 description 非空。
pub async fn write_skill(
    paths: &SkillPaths,
    scope: &SkillScope,
    draft: bool,
    name: &str,
    full_markdown: &str,
) -> Result<(), ExtensionError> {
    let (_n, desc) = parse_frontmatter_fields(full_markdown).ok_or_else(|| {
        ExtensionError::InvalidSkillPath(format!("invalid frontmatter for skill '{name}'"))
    })?;
    if desc.trim().is_empty() {
        return Err(ExtensionError::InvalidSkillPath(format!(
            "skill '{name}' has empty description"
        )));
    }
    let dir = skill_dir_for(paths, scope, name, draft)?;
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(dir.join(SKILL_MANIFEST_FILE), full_markdown).await?;
    Ok(())
}

/// Copy a skill's SKILL.md from one scope to another (skill transfer / 互教). Reads the active
/// source SKILL.md and writes it into the target's active dir (validated by `write_skill`).
pub async fn copy_skill(
    paths: &SkillPaths,
    from: &SkillScope,
    to: &SkillScope,
    name: &str,
) -> Result<(), ExtensionError> {
    let src = skill_dir_for(paths, from, name, false)?;
    let content = tokio::fs::read_to_string(src.join(SKILL_MANIFEST_FILE)).await?;
    write_skill(paths, to, false, name, &content).await
}

// ---------------------------------------------------------------------------
// Field-level edit + directory copy (App Server skill write face, `16` R17)
// ---------------------------------------------------------------------------

/// A field-level patch of one `SKILL.md`。
///
/// `None` means "leave this field alone" — an edit made from a UI that only
/// knows part of the document must not have to round-trip the whole file (and
/// `skill/get` deliberately caps the body it exposes, so a full-document round
/// trip is not even possible there). `Some("")` on an optional key removes that
/// key; `name` is not patchable at all, because the public id **is** the
/// frontmatter name.
#[derive(Debug, Clone, Default)]
pub struct SkillFieldPatch<'a> {
    /// `description` — required by the frontmatter contract, so `Some("")` is
    /// refused rather than written.
    pub description: Option<&'a str>,
    /// `when-to-use` (empty string removes the key).
    pub when_to_use: Option<&'a str>,
    /// `allowed-tools` (empty string removes the key).
    pub allowed_tools: Option<&'a str>,
    /// `paths` (empty string removes the key).
    pub paths: Option<&'a str>,
    /// Body below the frontmatter fence; `None` keeps the current one.
    pub body: Option<&'a str>,
}

/// True when the patch names at least one field.
impl SkillFieldPatch<'_> {
    pub fn is_empty(&self) -> bool {
        self.description.is_none()
            && self.when_to_use.is_none()
            && self.allowed_tools.is_none()
            && self.paths.is_none()
            && self.body.is_none()
    }
}

/// Split a `SKILL.md` into (frontmatter body lines, document body after the
/// closing fence). Same fence rule as [`parse_frontmatter_fields`]: the closing
/// fence must sit on its own line.
fn split_skill_md(content: &str) -> Option<(Vec<String>, String)> {
    let trimmed = content.trim_start();
    if !trimmed.starts_with("---") {
        return None;
    }
    let after_open = &trimmed[3..];
    let close_idx = after_open.find("\n---")?;
    // `after_open` still carries the rest of the opening fence line (`"\n"` for
    // a well-formed document); it belongs to the fence, not to the fields, so it
    // is stripped here and re-added by the composers below. Without this a
    // rebuild would grow a blank line on every edit.
    let raw_frontmatter = &after_open[..close_idx];
    let frontmatter = raw_frontmatter.strip_prefix('\n').unwrap_or(raw_frontmatter);
    let rest = &after_open[close_idx + 4..];
    // Everything up to the first newline after the fence belongs to the fence
    // line itself; the body starts after it.
    let body = match rest.find('\n') {
        Some(index) => &rest[index + 1..],
        None => "",
    };
    Some((
        frontmatter.lines().map(str::to_owned).collect(),
        body.to_owned(),
    ))
}

/// Apply a [`SkillFieldPatch`] to a `SKILL.md`, returning the merged document.
///
/// Byte preservation is the contract: untouched lines (including unknown keys,
/// their order and any comments a user added) come out exactly as they went in,
/// and the `name:` line is never rewritten. Pure function so the merge rules are
/// testable without a filesystem.
pub fn merge_skill_md(
    current: &str,
    patch: &SkillFieldPatch<'_>,
) -> Result<String, ExtensionError> {
    if patch.is_empty() {
        return Err(ExtensionError::InvalidSkillPath(
            "skill patch names no field".to_string(),
        ));
    }
    if let Some(description) = patch.description {
        if description.trim().is_empty() {
            return Err(ExtensionError::InvalidSkillPath(
                "skill description must not be empty".to_string(),
            ));
        }
    }
    let (mut lines, body) = split_skill_md(current).ok_or_else(|| {
        ExtensionError::InvalidSkillPath("invalid frontmatter for skill patch".to_string())
    })?;

    for (key, value) in [
        ("description", patch.description),
        ("when-to-use", patch.when_to_use),
        ("allowed-tools", patch.allowed_tools),
        ("paths", patch.paths),
    ] {
        let Some(value) = value else { continue };
        let existing = lines
            .iter()
            .position(|line| line.trim_start().starts_with(&format!("{key}:")));
        match (value.trim().is_empty(), existing) {
            // Clearing an optional key removes its line; clearing `description`
            // was refused above.
            (true, Some(index)) => {
                lines.remove(index);
            }
            (true, None) => {}
            (false, Some(index)) => lines[index] = format!("{key}: {value}"),
            (false, None) => lines.push(format!("{key}: {value}")),
        }
    }

    let mut merged = String::from("---\n");
    merged.push_str(&lines.join("\n"));
    merged.push_str("\n---\n");
    let body = patch.body.map(str::to_owned).unwrap_or(body);
    merged.push_str(body.trim_end_matches('\n'));
    merged.push('\n');
    Ok(merged)
}

/// Field-level edit of an existing skill's `SKILL.md`（读现状 → 合并 → 复用
/// [`write_skill`] 校验并落盘）。Reads through the same scope resolution as
/// every other primitive, so the caller never names a path.
pub async fn patch_skill(
    paths: &SkillPaths,
    scope: &SkillScope,
    draft: bool,
    name: &str,
    patch: &SkillFieldPatch<'_>,
) -> Result<(), ExtensionError> {
    validate_filename(name)?;
    let dir = skill_dir_for(paths, scope, name, draft)?;
    let current = tokio::fs::read_to_string(dir.join(SKILL_MANIFEST_FILE)).await?;
    let merged = merge_skill_md(&current, patch)?;
    write_skill(paths, scope, draft, name, &merged).await
}

/// Recursively copy one skill **directory** into the user skills root under a
/// new name, rewriting the copy's frontmatter `name:` to match.
///
/// Why a primitive of its own: [`copy_skill`] only copies a single `SKILL.md`
/// between scopes under the *same* name, so it cannot express "derive my own
/// skill from a built-in / marketplace one" — the case the write face needs.
/// Contracts:
/// - the target must be free (`{user_skills_dir}/{new_name}` must not exist) —
///   this function never overwrites and never merges into an existing dir;
/// - every source entry is copied as a real file or directory: a symlink
///   anywhere in the tree is refused, so a copy can never pull bytes from
///   outside the source tree, and the copy itself contains no links;
/// - the source's `SKILL.md` is required (a directory without one is not a
///   skill) and its `name:` line becomes `new_name`; every other byte and every
///   support subdirectory (`references` / `templates` / `scripts` / …) is copied
///   verbatim.
pub async fn copy_skill_directory(
    paths: &SkillPaths,
    source_dir: &Path,
    new_name: &str,
) -> Result<PathBuf, ExtensionError> {
    validate_filename(new_name)?;
    let source_meta = tokio::fs::symlink_metadata(source_dir).await?;
    if source_meta.file_type().is_symlink() || !source_meta.is_dir() {
        return Err(ExtensionError::InvalidSkillPath(format!(
            "skill source '{}' is not a real directory",
            source_dir.display()
        )));
    }
    let manifest = source_dir.join(SKILL_MANIFEST_FILE);
    let manifest_meta = tokio::fs::symlink_metadata(&manifest).await?;
    if manifest_meta.file_type().is_symlink() {
        return Err(ExtensionError::PathTraversal(manifest.display().to_string()));
    }
    let content = tokio::fs::read_to_string(&manifest).await?;
    let renamed = rename_frontmatter_name(&content, new_name)?;

    let target = paths.user_skills_dir.join(new_name);
    match tokio::fs::symlink_metadata(&target).await {
        Ok(_) => {
            return Err(ExtensionError::SkillExists(new_name.to_string()));
        }
        Err(_) => {}
    }

    // Depth-first copy over an explicit stack: entries are created parents
    // first, and every entry is inspected with `symlink_metadata` (so a link is
    // seen as a link instead of being followed).
    let mut stack = vec![(source_dir.to_path_buf(), target.clone())];
    while let Some((from, to)) = stack.pop() {
        tokio::fs::create_dir_all(&to).await?;
        let mut entries = tokio::fs::read_dir(&from).await?;
        while let Some(entry) = entries.next_entry().await? {
            let file_type = entry.file_type().await?;
            if file_type.is_symlink() {
                return Err(ExtensionError::PathTraversal(
                    entry.path().display().to_string(),
                ));
            }
            let child_from = entry.path();
            let child_to = to.join(entry.file_name());
            if file_type.is_dir() {
                stack.push((child_from, child_to));
            } else if file_type.is_file() {
                if child_from == manifest {
                    tokio::fs::write(&child_to, &renamed).await?;
                } else {
                    tokio::fs::copy(&child_from, &child_to).await?;
                }
            } else {
                return Err(ExtensionError::InvalidSkillPath(format!(
                    "skill source '{}' holds an entry that is neither a file nor a directory",
                    child_from.display()
                )));
            }
        }
    }
    Ok(target)
}

/// Rewrite (or insert) the `name:` line of a `SKILL.md`'s frontmatter.
fn rename_frontmatter_name(content: &str, new_name: &str) -> Result<String, ExtensionError> {
    let (mut lines, body) = split_skill_md(content).ok_or_else(|| {
        ExtensionError::InvalidSkillPath("invalid frontmatter for skill copy".to_string())
    })?;
    match lines
        .iter()
        .position(|line| line.trim_start().starts_with("name:"))
    {
        Some(index) => lines[index] = format!("name: {new_name}"),
        None => lines.insert(0, format!("name: {new_name}")),
    }
    let mut merged = String::from("---\n");
    merged.push_str(&lines.join("\n"));
    merged.push_str("\n---\n");
    merged.push_str(body.trim_end_matches('\n'));
    merged.push('\n');
    Ok(merged)
}

// ---------------------------------------------------------------------------
// A. Built-in resource reading
// ---------------------------------------------------------------------------

/// Read a built-in rule file by name.
///
/// Returns the file content as a string. Returns an empty string if the
/// file does not exist (graceful degradation per API spec).
pub async fn read_builtin_rule(
    paths: &SkillPaths,
    file_name: &str,
) -> Result<String, ExtensionError> {
    validate_filename(file_name)?;
    let file_path = paths.builtin_rules_dir.join(file_name);
    read_file_or_empty(&file_path).await
}

/// Read a built-in skill file by name.
///
/// `file_name` is a relative path inside the built-in skills corpus
/// (e.g. `"auto-inject/cron/SKILL.md"` or
/// `"planning-with-files/SKILL.md"`). Returns
/// the file content as a string, or an empty string if the file does not
/// exist (preserves the legacy graceful-degradation contract consumed by
/// the renderer).
///
/// Reads from `paths.builtin_skills_dir`, which is always populated at
/// startup by [`crate::startup_materialize::materialize_if_needed`].
/// Rejects `..`-style traversal.
pub async fn read_builtin_skill(
    paths: &SkillPaths,
    file_name: &str,
) -> Result<String, ExtensionError> {
    validate_builtin_skill_path(file_name)?;
    let file_path = paths.builtin_skills_dir.join(file_name);
    read_file_or_empty(&file_path).await
}

// ---------------------------------------------------------------------------
// C. Skill listing & info
// ---------------------------------------------------------------------------

/// Origin of a listed skill.
///
/// Matches the renderer contract in
/// `src/common/adapter/ipcBridge.ts::listAvailableSkills`, which filters the
/// Skills Hub UI by this value. `Extension` is reserved for
/// extension-contributed skills once `ExtensionRegistry` is wired into the
/// Rust backend; the pilot only emits `Builtin` / `Custom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillSource {
    Builtin,
    Custom,
    Extension,
}

/// A discovered skill item for listing.
///
/// For `source=Builtin`, `location` is the absolute path of the on-disk
/// SKILL.md under `paths.builtin_skills_dir` (populated at startup by
/// [`crate::startup_materialize::materialize_if_needed`]). The
/// `relative_location` carries the relative path suitable for
/// `POST /api/skills/builtin-skill` (e.g. `"auto-inject/cron/SKILL.md"`
/// or `"planning-with-files/SKILL.md"`). Other sources leave
/// `relative_location` `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillListItem {
    pub name: String,
    pub description: String,
    pub location: String,
    pub relative_location: Option<String>,
    pub is_custom: bool,
    pub source: SkillSource,
}

const SKILL_ICON_CANDIDATES: &[(&str, &'static str)] = &[
    ("assets/icon.png", "png"),
    ("assets/icon.webp", "webp"),
    ("assets/icon.svg", "svg"),
    ("assets/icon.jpg", "jpg"),
    ("assets/icon.jpeg", "jpeg"),
];

/// Public `<img>` path for a skill that has a local icon file.
pub fn skill_icon_api_path(name: &str) -> String {
    format!("/api/skills/{name}/icon")
}

/// Directory that owns `SKILL.md` for a listed skill.
///
/// Built-in list items point `location` at the manifest **file**; custom and
/// extension items point it at the skill **directory**.
pub fn skill_dir_from_list_location(location: &str) -> PathBuf {
    skill_dir_from_manifest_path(Path::new(location))
}

pub fn skill_dir_from_manifest_path(path: &Path) -> PathBuf {
    if path.file_name().and_then(|name| name.to_str()) == Some(SKILL_MANIFEST_FILE) {
        path.parent().unwrap_or(path).to_path_buf()
    } else {
        path.to_path_buf()
    }
}

pub fn find_skill_icon(dir: &Path) -> Option<(PathBuf, &'static str)> {
    for (relative, ext) in SKILL_ICON_CANDIDATES {
        let path = dir.join(relative);
        if path.is_file() {
            return Some((path, *ext));
        }
    }
    None
}

/// Read a skill's avatar bytes. The skill name is validated against path
/// traversal; missing skills or missing icons map to [`ExtensionError::SkillNotFound`].
pub async fn read_skill_icon(paths: &SkillPaths, name: &str) -> Result<(Vec<u8>, &'static str), ExtensionError> {
    validate_filename(name)?;
    let dir = resolve_skill_source_path(paths, name)
        .ok_or_else(|| ExtensionError::SkillNotFound(name.to_owned()))?;
    let (path, ext) = find_skill_icon(&dir)
        .ok_or_else(|| ExtensionError::SkillNotFound(format!("{name} icon")))?;
    let bytes = tokio::fs::read(&path).await?;
    Ok((bytes, ext))
}

/// Lightweight item used by the user-facing Skill catalog.
///
/// Unlike [`SkillListItem`], this representation preserves two Skills with
/// the same display name when they originate from different sources. The
/// legacy list still follows its existing user-overrides-builtin behavior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCatalogItem {
    pub name: String,
    pub description: String,
    pub source: SkillCatalogSource,
    /// Source-owner key, used by multi-owner sources such as extensions and
    /// MCP servers. `None` means the source has a single catalog owner.
    pub source_key: Option<String>,
    /// Stable key inside this source. It is intentionally separate from the
    /// frontmatter display name because two directories may declare the same
    /// name.
    pub local_key: String,
    /// Public `<img>` path when the skill directory ships an icon file.
    pub avatar: Option<String>,
}

/// Filesystem roots that contribute Skills to the user-facing catalog.
///
/// The global root follows the Agent Skills convention (`~/.agents/skills`).
/// The project root is captured from the backend process's current working
/// directory, allowing a checked-out project's `.agents/skills` directory to
/// travel with the project without copying it into application data.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogSkillRoots {
    pub global_agent_skills_dir: Option<PathBuf>,
    pub project_agent_skills_dir: Option<PathBuf>,
}

impl CatalogSkillRoots {
    fn discover() -> Self {
        Self {
            global_agent_skills_dir: dirs::home_dir().map(|home| home.join(AGENT_SKILLS_DIR)),
            project_agent_skills_dir: std::env::current_dir()
                .ok()
                .map(|project_dir| project_dir.join(AGENT_SKILLS_DIR)),
        }
    }
}

/// Immutable source content resolved for one explicit `LoadSkill` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedCatalogSkill {
    pub skill_id: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub version_hash: String,
    pub content: String,
    pub location: Option<String>,
}

/// List all available skills (built-in + user custom), deduplicated.
///
/// User custom skills override built-in skills with the same name.
///
/// For built-in entries, the caller sees an absolute `location` pointing
/// at `paths.builtin_skills_dir/.../SKILL.md` — the tree is populated
/// at startup by
/// [`crate::startup_materialize::materialize_if_needed`] so downstream
/// consumers (e.g. the SkillsHubSettings export-symlink flow) can
/// resolve the path on disk. `relative_location` is populated for
/// built-ins only.
pub async fn list_available_skills(
    paths: &SkillPaths,
) -> Result<Vec<SkillListItem>, ExtensionError> {
    let mut builtin_skills = std::collections::HashMap::new();

    // 1. Built-in skills (lower priority)
    for item in list_builtin_skills(paths).await {
        builtin_skills.insert(item.name.clone(), item);
    }

    // 2. User custom skills (higher priority, overrides builtin)
    let mut custom_skills = Vec::new();
    if let Ok(entries) = scan_skill_dirs(&paths.user_skills_dir, USER_SKILLS_SCAN_DEPTH).await {
        for item in entries {
            builtin_skills.remove(&item.name);
            custom_skills.push(SkillListItem {
                name: item.name,
                description: item.description,
                location: item.path,
                relative_location: None,
                is_custom: true,
                source: SkillSource::Custom,
            });
        }
    }

    custom_skills.sort_by(|a, b| {
        skill_modified_time(&b.location)
            .cmp(&skill_modified_time(&a.location))
            .then_with(|| a.name.cmp(&b.name))
    });
    // The managed Agent Store root can hold the same skill name in more than
    // one snapshot (reinstall / market update). The list is newest-first, so
    // keep the first occurrence per name: public ids stay unique and the
    // newest copy wins.
    let mut seen = std::collections::HashSet::new();
    custom_skills.retain(|item| seen.insert(item.name.clone()));

    let mut builtin_items: Vec<SkillListItem> = builtin_skills.into_values().collect();
    builtin_items.sort_by(|a, b| a.name.cmp(&b.name));

    let mut result = custom_skills;
    result.extend(builtin_items);
    Ok(result)
}

/// List Skills that a user or Agent may discover through the new catalog.
///
/// This is intentionally distinct from [`list_available_skills`]: source
/// collisions are retained rather than resolved by the legacy execution
/// precedence, and built-in auto-injected system Skills are not exposed as
/// user-selectable entries.
pub async fn list_catalog_skills(paths: &SkillPaths) -> Result<Vec<SkillCatalogItem>, ExtensionError> {
    list_catalog_skills_with_roots(paths, &paths.catalog_roots).await
}

/// List the catalog from the roots captured during application startup.
async fn list_catalog_skills_with_roots(
    paths: &SkillPaths,
    roots: &CatalogSkillRoots,
) -> Result<Vec<SkillCatalogItem>, ExtensionError> {
    let mut candidates = catalog_skill_files(paths, roots, true).await?;
    prefer_capability_skills(&mut candidates);
    let mut catalog: Vec<SkillCatalogItem> = candidates
        .into_iter()
        .map(|candidate| SkillCatalogItem {
            avatar: catalog_item_avatar(paths, &candidate),
            name: candidate.name,
            description: candidate.description,
            source: candidate.source,
            source_key: candidate.source_key,
            local_key: candidate.local_key,
        })
        .collect();

    catalog.sort_by(|left, right| {
        catalog_source_sort_key(left.source)
            .cmp(catalog_source_sort_key(right.source))
            .then_with(|| left.source_key.cmp(&right.source_key))
            .then_with(|| left.local_key.cmp(&right.local_key))
    });
    Ok(catalog)
}

/// Resolve source-qualified catalog IDs into immutable `SKILL.md` snapshots.
///
/// This is deliberately all-or-nothing: callers may persist or inject the
/// result only after every requested Skill has been resolved and read.
pub async fn load_catalog_skills(
    paths: &SkillPaths,
    skill_ids: &[String],
) -> Result<Vec<LoadedCatalogSkill>, ExtensionError> {
    load_catalog_skills_with_roots(paths, &paths.catalog_roots, skill_ids).await
}

/// Load selected catalog Skills from the roots captured during application startup.
async fn load_catalog_skills_with_roots(
    paths: &SkillPaths,
    roots: &CatalogSkillRoots,
    skill_ids: &[String],
) -> Result<Vec<LoadedCatalogSkill>, ExtensionError> {
    let candidates = catalog_skill_files(paths, roots, false).await?;
    let mut loaded = Vec::with_capacity(skill_ids.len());

    for skill_id in skill_ids {
        let candidate = candidates
            .iter()
            .find(|candidate| candidate.skill_id == *skill_id)
            .ok_or_else(|| ExtensionError::SkillNotFound(skill_id.clone()))?;
        let content = match &candidate.location {
            CatalogSkillLocation::Builtin(relative_location) => read_builtin_skill(paths, relative_location).await?,
            CatalogSkillLocation::File(path) => tokio::fs::read_to_string(path).await?,
            CatalogSkillLocation::Capability(path) => {
                let raw = tokio::fs::read_to_string(path).await?;
                let skill_dir = skill_dir_from_manifest_path(path);
                nomifun_presentation::with_host_note(&raw, &skill_dir.to_string_lossy())
            }
        };
        let mut hasher = Sha256::new();
        hasher.update(content.as_bytes());
        let location = match &candidate.location {
            CatalogSkillLocation::Builtin(relative) => Some(
                paths
                    .builtin_skills_dir
                    .join(relative)
                    .to_string_lossy()
                    .into_owned(),
            ),
            CatalogSkillLocation::File(path) | CatalogSkillLocation::Capability(path) => {
                Some(path.to_string_lossy().into_owned())
            }
        };
        loaded.push(LoadedCatalogSkill {
            skill_id: candidate.skill_id.clone(),
            name: candidate.name.clone(),
            description: candidate.description.clone(),
            source: candidate.source.as_str().to_owned(),
            version_hash: format!("{:x}", hasher.finalize()),
            content,
            location,
        });
    }

    Ok(loaded)
}

#[derive(Debug, Clone)]
struct CatalogSkillFile {
    skill_id: String,
    name: String,
    description: String,
    source: SkillCatalogSource,
    source_key: Option<String>,
    local_key: String,
    location: CatalogSkillLocation,
}

#[derive(Debug, Clone)]
enum CatalogSkillLocation {
    Builtin(String),
    File(PathBuf),
    /// Host-managed capability Skill: `SKILL.md` under the capability's
    /// active snapshot. Loaded with the host note inserted.
    Capability(PathBuf),
}

fn catalog_item_avatar(paths: &SkillPaths, candidate: &CatalogSkillFile) -> Option<String> {
    let dir = match &candidate.location {
        CatalogSkillLocation::Builtin(relative) => {
            skill_dir_from_manifest_path(&paths.builtin_skills_dir.join(relative))
        }
        CatalogSkillLocation::File(path) | CatalogSkillLocation::Capability(path) => {
            skill_dir_from_manifest_path(path)
        }
    };
    find_skill_icon(&dir).map(|_| skill_icon_api_path(&candidate.name))
}

async fn catalog_skill_files(
    paths: &SkillPaths,
    roots: &CatalogSkillRoots,
    tolerate_user_root_error: bool,
) -> Result<Vec<CatalogSkillFile>, ExtensionError> {
    let mut candidates = Vec::new();
    for item in list_builtin_skills(paths).await {
        if is_system_owned_builtin(&item) {
            continue;
        }
        let Some(relative_location) = item.relative_location.clone() else {
            continue;
        };
        let local_key = builtin_catalog_local_key(&item);
        let name = item.name;
        let source = SkillCatalogSource::Builtin;
        candidates.push(CatalogSkillFile {
            skill_id: SkillId::new(source, None, &local_key).as_str().to_owned(),
            name,
            description: item.description,
            source,
            source_key: None,
            local_key,
            location: CatalogSkillLocation::Builtin(relative_location),
        });
    }

    let user_root_result = extend_catalog_with_directory(
        &mut candidates,
        &paths.user_skills_dir,
        SkillCatalogSource::User,
        None,
    )
    .await;
    if let Err(error) = user_root_result {
        if tolerate_user_root_error {
            warn!(path = %paths.user_skills_dir.display(), error = %error, "skipping unavailable user Skill root");
        } else {
            return Err(error);
        }
    }

    if let Some(global_agent_skills_dir) = roots.global_agent_skills_dir.as_deref() {
        extend_catalog_with_optional_directory(
            &mut candidates,
            global_agent_skills_dir,
            SkillCatalogSource::User,
            Some(GLOBAL_AGENT_SKILLS_SOURCE_KEY),
        )
        .await?;
    }

    if let Some(project_agent_skills_dir) = roots.project_agent_skills_dir.as_deref() {
        extend_catalog_with_optional_directory(
            &mut candidates,
            project_agent_skills_dir,
            SkillCatalogSource::Project,
            Some(PROJECT_AGENT_SKILLS_SOURCE_KEY),
        )
        .await?;
    }

    candidates.extend(capability_catalog_skill(paths).await);
    Ok(candidates)
}

/// Owner key and local key of the managed presentation Skill:
/// `capability:presentation:ppt-master`.
const PRESENTATION_CAPABILITY_SOURCE_KEY: &str = "presentation";

/// The host-managed ppt-master Skill, only while its capability is `Ready`.
async fn capability_catalog_skill(paths: &SkillPaths) -> Option<CatalogSkillFile> {
    let data_dir = paths.data_dir.clone();
    let ready = tokio::task::spawn_blocking(move || nomifun_presentation::ready_skill(&data_dir))
        .await
        .ok()
        .flatten()?;
    let manifest = ready.skill_dir.join(SKILL_MANIFEST_FILE);
    let content = tokio::fs::read_to_string(&manifest).await.ok()?;
    let (name, description) = parse_frontmatter_fields(&content)?;
    let source = SkillCatalogSource::Capability;
    let local_key = nomifun_presentation::manifest::SKILL_NAME.to_owned();
    Some(CatalogSkillFile {
        skill_id: SkillId::new(source, Some(PRESENTATION_CAPABILITY_SOURCE_KEY), &local_key)
            .as_str()
            .to_owned(),
        name,
        description,
        source,
        source_key: Some(PRESENTATION_CAPABILITY_SOURCE_KEY.to_owned()),
        local_key,
        location: CatalogSkillLocation::Capability(manifest),
    })
}

/// While a managed capability Skill is listed, hide every other catalog entry
/// with the same name from discovery, so ranking and pickers resolve to the
/// managed copy (which runs through the host tools). Those entries stay on
/// disk, in the Skills settings page, and loadable by their existing ids.
fn prefer_capability_skills(candidates: &mut Vec<CatalogSkillFile>) {
    let managed: std::collections::HashSet<String> = candidates
        .iter()
        .filter(|candidate| candidate.source == SkillCatalogSource::Capability)
        .map(|candidate| candidate.name.clone())
        .collect();
    if managed.is_empty() {
        return;
    }
    candidates.retain(|candidate| {
        candidate.source == SkillCatalogSource::Capability || !managed.contains(&candidate.name)
    });
}

async fn extend_catalog_with_optional_directory(
    candidates: &mut Vec<CatalogSkillFile>,
    root: &Path,
    source: SkillCatalogSource,
    source_key: Option<&str>,
) -> Result<(), ExtensionError> {
    match extend_catalog_with_directory(candidates, root, source, source_key).await {
        Ok(()) => Ok(()),
        Err(error) => {
            warn!(path = %root.display(), error = %error, "skipping unavailable optional Skill root");
            Ok(())
        }
    }
}

async fn extend_catalog_with_directory(
    candidates: &mut Vec<CatalogSkillFile>,
    root: &Path,
    source: SkillCatalogSource,
    source_key: Option<&str>,
) -> Result<(), ExtensionError> {
    for item in scan_skill_dirs(root, USER_SKILLS_SCAN_DEPTH).await? {
        let local_key = catalog_local_key(root, &item.path, &item.name);
        candidates.push(CatalogSkillFile {
            skill_id: SkillId::new(source, source_key, &local_key).as_str().to_owned(),
            name: item.name,
            description: item.description,
            source,
            source_key: source_key.map(str::to_owned),
            local_key,
            location: CatalogSkillLocation::File(PathBuf::from(item.path).join(SKILL_MANIFEST_FILE)),
        });
    }
    Ok(())
}

fn builtin_catalog_local_key(item: &SkillListItem) -> String {
    item.relative_location
        .as_deref()
        .and_then(|location| location.strip_suffix(&format!("/{SKILL_MANIFEST_FILE}")))
        .filter(|key| !key.is_empty())
        .unwrap_or(&item.name)
        .to_owned()
}

fn catalog_local_key(root: &Path, location: &str, fallback: &str) -> String {
    Path::new(location)
        .strip_prefix(root)
        .ok()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .filter(|key| !key.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn is_system_owned_builtin(item: &SkillListItem) -> bool {
    item.source == SkillSource::Builtin
        && item
            .relative_location
            .as_deref()
            .is_some_and(|path| path.starts_with(&format!("{BUILTIN_AUTO_SKILLS_SUBDIR}/")))
}

fn catalog_source_sort_key(source: SkillCatalogSource) -> &'static str {
    match source {
        SkillCatalogSource::Builtin => "builtin",
        SkillCatalogSource::User => "user",
        SkillCatalogSource::Project => "project",
        SkillCatalogSource::Extension => "extension",
        SkillCatalogSource::Mcp => "mcp",
        SkillCatalogSource::Legacy => "legacy",
        // Right after builtin: Flowy-managed, ships with the product.
        SkillCatalogSource::Capability => "builtin~capability",
    }
}

/// Emit a [`SkillListItem`] for every built-in skill (both auto-inject
/// and opt-in). All paths resolve directly against
/// `paths.builtin_skills_dir`.
async fn list_builtin_skills(paths: &SkillPaths) -> Vec<SkillListItem> {
    list_builtin_skills_from_disk(&paths.builtin_skills_dir).await
}

async fn list_builtin_skills_from_disk(dir: &Path) -> Vec<SkillListItem> {
    let mut items = Vec::new();

    // Top-level opt-in skills (siblings of auto-inject/).
    if let Ok(top) = scan_skill_dirs(dir, 1).await {
        for s in top {
            if s.name == BUILTIN_AUTO_SKILLS_SUBDIR {
                continue;
            }
            // Use the on-disk directory name (basename of scanned path)
            // rather than the frontmatter name, so the path we emit
            // matches the real filesystem layout when the two disagree.
            let dir_name = Path::new(&s.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&s.name)
                .to_string();
            let rel = format!("{dir_name}/{SKILL_MANIFEST_FILE}");
            let location = dir
                .join(&dir_name)
                .join(SKILL_MANIFEST_FILE)
                .to_string_lossy()
                .into_owned();
            items.push(SkillListItem {
                name: s.name,
                description: s.description,
                location,
                relative_location: Some(rel),
                is_custom: false,
                source: SkillSource::Builtin,
            });
        }
    }

    // auto-inject children.
    let auto_dir = dir.join(BUILTIN_AUTO_SKILLS_SUBDIR);
    if let Ok(auto) = scan_skill_dirs(&auto_dir, 1).await {
        for s in auto {
            let dir_name = Path::new(&s.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&s.name)
                .to_string();
            let rel = format!("{BUILTIN_AUTO_SKILLS_SUBDIR}/{dir_name}/{SKILL_MANIFEST_FILE}");
            let location = auto_dir
                .join(&dir_name)
                .join(SKILL_MANIFEST_FILE)
                .to_string_lossy()
                .into_owned();
            items.push(SkillListItem {
                name: s.name,
                description: s.description,
                location,
                relative_location: Some(rel),
                is_custom: false,
                source: SkillSource::Builtin,
            });
        }
    }

    items
}

/// A skill discovered during directory scanning.
#[derive(Debug, Clone, PartialEq)]
pub struct ScannedSkill {
    pub name: String,
    pub description: String,
    pub path: String,
}

/// An auto-injected built-in skill.
///
/// Returned by `GET /api/skills/builtin-auto`. `location` is the
/// relative path the frontend passes back into
/// `POST /api/skills/builtin-skill`, e.g. `"auto-inject/cron/SKILL.md"`.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltinAutoSkillItem {
    pub name: String,
    pub description: String,
    pub location: String,
}

/// List built-in skills that are auto-injected into every preset.
///
/// Reads from `{paths.builtin_skills_dir}/auto-inject/`. A missing
/// `auto-inject/` directory yields an empty list, matching the
/// graceful-degradation semantics used elsewhere in this module.
pub async fn list_builtin_auto_skills(
    paths: &SkillPaths,
) -> Result<Vec<BuiltinAutoSkillItem>, ExtensionError> {
    let auto_dir = paths.builtin_skills_dir.join(BUILTIN_AUTO_SKILLS_SUBDIR);
    let mut items = list_auto_skills_from_disk(&auto_dir).await;
    items.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(items)
}

/// Built-in skill → (audience_tags, scenario_tags) seed map, loaded from the
/// embedded `skill-tags.json`. Graceful: missing/malformed → empty map.
pub fn load_builtin_skill_tags() -> HashMap<String, (Vec<String>, Vec<String>)> {
    #[derive(serde::Deserialize)]
    struct Entry {
        name: String,
        #[serde(default)]
        audience_tags: Vec<String>,
        #[serde(default)]
        scenario_tags: Vec<String>,
    }
    #[derive(serde::Deserialize, Default)]
    struct Manifest {
        #[serde(default)]
        skills: Vec<Entry>,
    }
    let bytes = match BUILTIN_SKILLS.get_file("skill-tags.json") {
        Some(f) => f.contents(),
        None => return HashMap::new(),
    };
    let manifest: Manifest = serde_json::from_slice(bytes).unwrap_or_default();
    manifest
        .skills
        .into_iter()
        .map(|e| (e.name, (e.audience_tags, e.scenario_tags)))
        .collect()
}

/// Built-in skill display metadata for localized UI surfaces. This lives beside
/// the tag seed so the Skills Hub can localize descriptions without changing the
/// executable `SKILL.md` files that agents read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuiltinSkillDisplayMetadata {
    pub name_i18n: HashMap<String, String>,
    pub description_i18n: HashMap<String, String>,
}

pub fn load_builtin_skill_display_metadata() -> HashMap<String, BuiltinSkillDisplayMetadata> {
    #[derive(serde::Deserialize)]
    struct Entry {
        name: String,
        #[serde(default)]
        name_i18n: HashMap<String, String>,
        #[serde(default)]
        description_i18n: HashMap<String, String>,
    }
    #[derive(serde::Deserialize, Default)]
    struct Manifest {
        #[serde(default)]
        skills: Vec<Entry>,
    }
    let bytes = match BUILTIN_SKILLS.get_file("skill-tags.json") {
        Some(f) => f.contents(),
        None => return HashMap::new(),
    };
    let manifest: Manifest = serde_json::from_slice(bytes).unwrap_or_default();
    manifest
        .skills
        .into_iter()
        .filter_map(|e| {
            if e.name_i18n.is_empty() && e.description_i18n.is_empty() {
                return None;
            }
            Some((
                e.name,
                BuiltinSkillDisplayMetadata {
                    name_i18n: e.name_i18n,
                    description_i18n: e.description_i18n,
                },
            ))
        })
        .collect()
}

async fn list_auto_skills_from_disk(auto_dir: &Path) -> Vec<BuiltinAutoSkillItem> {
    let entries = match scan_skill_dirs(auto_dir, 1).await {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    entries
        .into_iter()
        .map(|s| {
            let name = s.name.clone();
            BuiltinAutoSkillItem {
                name,
                description: s.description,
                location: format!(
                    "{BUILTIN_AUTO_SKILLS_SUBDIR}/{}/{SKILL_MANIFEST_FILE}",
                    s.name
                ),
            }
        })
        .collect()
}

/// Read skill info from a SKILL.md file without importing.
///
/// Returns `(name, description)` extracted from frontmatter.
pub async fn read_skill_info(skill_path: &Path) -> Result<(String, String), ExtensionError> {
    let skill_file = if skill_path.is_dir() {
        skill_path.join(SKILL_MANIFEST_FILE)
    } else {
        skill_path.to_path_buf()
    };

    let content = tokio::fs::read_to_string(&skill_file)
        .await
        .map_err(|_| ExtensionError::SkillNotFound(skill_path.display().to_string()))?;

    let (name, description) = parse_frontmatter_fields(&content).ok_or_else(|| {
        ExtensionError::InvalidSkillPath(format!(
            "No valid frontmatter in {}",
            skill_file.display()
        ))
    })?;

    // Fallback: use directory name if name is empty
    let final_name = if name.is_empty() {
        skill_path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        name
    };

    Ok((final_name, description))
}

/// Maximum directory depth used by the market package staging validator.
/// Kept separate from the public best-effort importer so a malformed archive
/// can never make the atomic package path discover an unbounded tree.
pub(crate) const MARKET_IMPORT_SCAN_DEPTH: usize = 6;

/// Extract one downloaded archive into a caller-owned staging directory. This
/// deliberately does not import anything into the user's Skill root.
pub(crate) async fn extract_skill_archive_to_staging(
    archive_path: &Path,
    destination: &Path,
) -> Result<(), ExtensionError> {
    tokio::fs::create_dir_all(destination).await?;
    let archive = archive_path.to_path_buf();
    let destination = destination.to_path_buf();
    tokio::task::spawn_blocking(move || crate::zip_safe::extract_zip_archive(&archive, &destination))
        .await
        .map_err(|error| ExtensionError::InvalidSkillPath(format!("Zip extraction task failed: {error}")))??;
    Ok(())
}

/// Strictly validate one staged market Skill. Unlike [`read_skill_info`], this
/// does not fall back to the directory name: the downloaded Skill must declare
/// the exact slug that the package advertised and must have a description.
pub(crate) async fn validate_market_skill_directory(
    skill_dir: &Path,
    expected_name: &str,
) -> Result<String, ExtensionError> {
    validate_filename(expected_name)?;
    let declared_name = validate_market_skill_directory_name(skill_dir).await?;
    if declared_name != expected_name {
        return Err(ExtensionError::InvalidSkillPath(format!(
            "market Skill name mismatch: expected '{expected_name}', got '{declared_name}'"
        )));
    }
    Ok(declared_name)
}

/// Strictly validate one staged market Skill and return the manifest name.
/// This variant is used when a market source does not provide a trusted
/// canonical name outside the downloaded archive.
pub(crate) async fn validate_market_skill_directory_name(
    skill_dir: &Path,
) -> Result<String, ExtensionError> {
    let metadata = tokio::fs::symlink_metadata(skill_dir).await?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(ExtensionError::InvalidSkillPath(format!(
            "market Skill '{}' is not a regular directory",
            skill_dir.display()
        )));
    }
    let skill_file = skill_dir.join(SKILL_MANIFEST_FILE);
    let content = tokio::fs::read_to_string(&skill_file).await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ExtensionError::SkillNotFound(skill_file.display().to_string())
        } else {
            ExtensionError::Io(error)
        }
    })?;
    let (declared_name, description) = parse_frontmatter_fields(&content).ok_or_else(|| {
        ExtensionError::InvalidSkillPath(format!(
            "market Skill '{}' has invalid SKILL.md frontmatter",
            skill_dir.display()
        ))
    })?;
    if declared_name.trim().is_empty() || description.trim().is_empty() {
        return Err(ExtensionError::InvalidSkillPath(format!(
            "market Skill '{}' must declare a non-empty name and description",
            skill_dir.display()
        )));
    }
    validate_filename(&declared_name)?;
    Ok(declared_name)
}

/// Result of committing one staged market Skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarketSkillCommit {
    Created,
    Reused,
}

/// Atomically move one validated staged Skill into the user Skill root.
/// Existing valid user Skills are reused; any other existing entry is left
/// untouched and reported as an error.
pub(crate) async fn commit_market_skill_directory(
    paths: &SkillPaths,
    staged_dir: &Path,
    expected_name: &str,
) -> Result<MarketSkillCommit, ExtensionError> {
    validate_filename(expected_name)?;
    validate_market_skill_directory(staged_dir, expected_name).await?;
    tokio::fs::create_dir_all(&paths.user_skills_dir).await?;
    let target = paths.user_skills_dir.join(expected_name);

    match tokio::fs::symlink_metadata(&target).await {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(ExtensionError::InvalidSkillPath(format!(
                    "user Skill target '{expected_name}' already exists and is not a valid directory"
                )));
            }
            validate_market_skill_directory(&target, expected_name).await?;
            tokio::fs::remove_dir_all(staged_dir).await?;
            Ok(MarketSkillCommit::Reused)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match tokio::fs::rename(staged_dir, &target).await {
                Ok(()) => Ok(MarketSkillCommit::Created),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Another window may have committed the same Skill between
                    // the metadata check and rename. Reuse it only if it is
                    // valid; never overwrite the winner.
                    let metadata = tokio::fs::symlink_metadata(&target).await?;
                    if metadata.file_type().is_symlink() || !metadata.is_dir() {
                        return Err(ExtensionError::InvalidSkillPath(format!(
                            "user Skill target '{expected_name}' was concurrently created with an invalid shape"
                        )));
                    }
                    validate_market_skill_directory(&target, expected_name).await?;
                    Ok(MarketSkillCommit::Reused)
                }
                Err(error) => Err(ExtensionError::Io(error)),
            }
        }
        Err(error) => Err(ExtensionError::Io(error)),
    }
}

/// Remove only a user Skill name that the market transaction recorded as newly
/// created. Reused Skills are never passed here by the package installer.
pub(crate) async fn rollback_market_skill(paths: &SkillPaths, name: &str) -> Result<(), ExtensionError> {
    validate_filename(name)?;
    let _ = remove_path_entry(&paths.user_skills_dir.join(name)).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// D. Skill import / export / delete
// ---------------------------------------------------------------------------

/// Import a skill by copying its directory to the user skills directory.
///
/// Returns the skill name.
pub async fn import_skill(paths: &SkillPaths, skill_path: &Path) -> Result<String, ExtensionError> {
    let (name, _) = read_skill_info(skill_path).await?;
    validate_filename(&name)?;

    let target_dir = paths.user_skills_dir.join(&name);
    tokio::fs::create_dir_all(&paths.user_skills_dir).await?;

    // A same-name entry may be an imported directory link. Remove the entry
    // itself before copying so a ZIP refresh cannot write through a Windows
    // junction (or a Unix symlink) into the external source directory.
    remove_path_entry(&target_dir).await?;
    copy_dir_recursive(skill_path, &target_dir).await?;

    debug!(skill = %name, target = %target_dir.display(), "skill imported (copy)");
    Ok(name)
}

/// Import a skill by creating a symlink in the user skills directory.
///
/// Returns the skill name.
pub async fn import_skill_with_symlink(
    paths: &SkillPaths,
    skill_path: &Path,
) -> Result<String, ExtensionError> {
    let (name, _) = read_skill_info(skill_path).await?;
    validate_filename(&name)?;

    let target_link = paths.user_skills_dir.join(&name);
    tokio::fs::create_dir_all(&paths.user_skills_dir).await?;

    remove_path_entry(&target_link).await?;

    // Materialize the link, degrading to a recursive copy when the platform
    // symlink/junction primitive fails (non-NTFS removable media, UNC/network
    // source, path-too-long, locked target, or Windows symlink privilege).
    // Mirrors the resilience the per-agent path already has via
    // `link_workspace_skills`; without it these failures surfaced as an opaque
    // 500 "导入技能出错".
    link_skill_or_fallback_copy(skill_path, &target_link).await?;

    debug!(skill = %name, link = %target_link.display(), "skill imported (symlink)");
    Ok(name)
}

/// Maximum directory depth descended when scanning a user-selected folder (or
/// extracted zip) for skills. Bounds the walk so picking a huge tree (e.g. a
/// drive root) cannot trigger a full-disk scan. Descent stops early at any
/// directory containing `SKILL.md`, so this only caps `SKILL.md`-less nesting.
const MAX_IMPORT_SCAN_DEPTH: usize = 6;

/// Import one skill, a parent directory containing skills, or a zip archive.
///
/// Directory inputs preserve the existing symlink behavior. Zip inputs are
/// extracted into an internal temporary directory, then copied into the user
/// skills directory so imported skills do not point at disposable files.
///
/// A directory that is not itself a skill is scanned **recursively** (bounded
/// by [`MAX_IMPORT_SCAN_DEPTH`]) so the user can pick a parent/grandparent or a
/// nested skill bundle — not just a folder whose immediate children are skills.
/// Multi-skill imports are **best-effort**: one malformed skill is skipped
/// (with a warning) rather than aborting the whole import and leaving the
/// already-linked skills orphaned. An error is only returned when *no* skill
/// could be imported, preserving the precise reason for the single-skill case.
pub async fn import_skills_with_symlink(
    paths: &SkillPaths,
    source_path: &Path,
) -> Result<Vec<String>, ExtensionError> {
    if is_zip_path(source_path) {
        return import_skills_from_zip(paths, source_path).await;
    }

    let source_path = normalize_import_source_path(source_path)?;

    if source_path.is_dir() {
        if source_path.join(SKILL_MANIFEST_FILE).exists() {
            return Ok(vec![import_skill_with_symlink(paths, &source_path).await?]);
        }

        let mut skill_dirs = Vec::new();
        collect_skill_dirs_recursive(&source_path, &mut skill_dirs, MAX_IMPORT_SCAN_DEPTH).await?;
        if skill_dirs.is_empty() {
            return Err(ExtensionError::InvalidSkillPath(format!(
                "No skill directories found in {}",
                source_path.display()
            )));
        }

        let mut imported = Vec::new();
        let mut last_err: Option<ExtensionError> = None;
        for skill_dir in &skill_dirs {
            match import_skill_with_symlink(paths, skill_dir).await {
                Ok(name) => imported.push(name),
                Err(e) => {
                    warn!(skill_dir = %skill_dir.display(), error = %e, "skipping skill that failed to import");
                    last_err = Some(e);
                }
            }
        }
        if imported.is_empty() {
            return Err(last_err.unwrap_or_else(|| {
                ExtensionError::InvalidSkillPath(format!(
                    "No importable skills found in {}",
                    source_path.display()
                ))
            }));
        }
        imported.sort();
        imported.dedup();
        return Ok(imported);
    }

    Err(ExtensionError::InvalidSkillPath(format!(
        "Expected a skill directory, parent directory, SKILL.md, or zip archive: {}",
        source_path.display()
    )))
}

async fn import_skills_from_zip(
    paths: &SkillPaths,
    archive_path: &Path,
) -> Result<Vec<String>, ExtensionError> {
    let temp_root = paths.user_skills_dir.join(".import-tmp");
    tokio::fs::create_dir_all(&temp_root).await?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let extract_dir = temp_root.join(format!("skills-{}-{nonce}", std::process::id()));
    tokio::fs::create_dir_all(&extract_dir).await?;

    let archive = archive_path.to_path_buf();
    let destination = extract_dir.clone();
    let extraction =
        tokio::task::spawn_blocking(move || crate::zip_safe::extract_zip_archive(&archive, &destination))
            .await
            .map_err(|e| {
                ExtensionError::InvalidSkillPath(format!("Zip extraction task failed: {e}"))
            })?;

    if let Err(err) = extraction {
        let _ = tokio::fs::remove_dir_all(&extract_dir).await;
        let _ = tokio::fs::remove_dir(&temp_root).await;
        return Err(err);
    }

    let result = async {
        let mut skill_dirs = Vec::new();
        collect_skill_dirs_recursive(&extract_dir, &mut skill_dirs, MAX_IMPORT_SCAN_DEPTH).await?;
        if skill_dirs.is_empty() {
            return Err(ExtensionError::InvalidSkillPath(format!(
                "No skill directories found in {}",
                archive_path.display()
            )));
        }

        let mut imported = Vec::new();
        for skill_dir in skill_dirs {
            imported.push(import_skill(paths, &skill_dir).await?);
        }
        imported.sort();
        imported.dedup();
        Ok(imported)
    }
    .await;

    let _ = tokio::fs::remove_dir_all(&extract_dir).await;
    let _ = tokio::fs::remove_dir(&temp_root).await;
    result
}

fn is_zip_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

fn skill_modified_time(path: &str) -> SystemTime {
    std::fs::symlink_metadata(path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or(UNIX_EPOCH)
}

fn normalize_import_source_path(source_path: &Path) -> Result<PathBuf, ExtensionError> {
    if source_path.is_file() {
        let file_name = source_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if file_name == SKILL_MANIFEST_FILE {
            return source_path.parent().map(Path::to_path_buf).ok_or_else(|| {
                ExtensionError::InvalidSkillPath(source_path.display().to_string())
            });
        }
    }
    Ok(source_path.to_path_buf())
}

/// Export a skill by creating a symlink in the target directory.
pub async fn export_skill_with_symlink(
    skill_path: &Path,
    target_dir: &Path,
) -> Result<(), ExtensionError> {
    let skill_name = skill_path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .ok_or_else(|| ExtensionError::InvalidSkillPath(skill_path.display().to_string()))?;

    let target_link = target_dir.join(&skill_name);
    tokio::fs::create_dir_all(target_dir).await?;

    remove_path_entry(&target_link).await?;

    create_symlink(skill_path, &target_link).await?;

    debug!(
        skill = %skill_name,
        link = %target_link.display(),
        "skill exported (symlink)"
    );
    Ok(())
}

/// Delete a user-custom skill by name.
///
/// Returns an error if the skill is built-in or does not exist.
pub async fn delete_skill(paths: &SkillPaths, skill_name: &str) -> Result<(), ExtensionError> {
    // Safety: reject path traversal. Shares [`validate_filename`] rather than
    // re-deriving the rules — this join feeds a *recursive delete*, so an
    // escape here is the costliest in the module, and the inline check this
    // replaced also let `""` and `"."` through, both of which resolve back to
    // `user_skills_dir` itself.
    validate_filename(skill_name)?;

    let user_path = paths.user_skills_dir.join(skill_name);

    if !remove_path_entry(&user_path).await? {
        // Check if it exists as a built-in (disk override → filesystem,
        // otherwise embedded corpus).
        if builtin_skill_exists(paths, skill_name) {
            return Err(ExtensionError::BuiltinSkillDeletion(skill_name.to_string()));
        }
        return Err(ExtensionError::SkillNotFound(skill_name.to_string()));
    }

    debug!(skill = %skill_name, "skill deleted");
    Ok(())
}

/// Remove an entry without following a link outside the managed skills tree.
///
/// Windows directory junctions are reported as symlinks by
/// [`std::fs::symlink_metadata`], but Windows rejects `DeleteFile` for them
/// with `ERROR_ACCESS_DENIED` (os error 5). Try `remove_dir` for every link
/// first: it removes directory links and junctions themselves, never their
/// targets. A file link reports `NotADirectory`, so it is removed with
/// `remove_file` instead. `symlink_metadata` also lets callers remove dangling
/// links that `Path::exists` would otherwise hide.
///
/// Returns `false` only when no directory entry exists at `path`.
async fn remove_path_entry(path: &Path) -> Result<bool, ExtensionError> {
    let metadata = match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(ExtensionError::Io(error)),
    };

    if metadata.file_type().is_symlink() {
        match tokio::fs::remove_dir(path).await {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
                tokio::fs::remove_file(path).await?;
                return Ok(true);
            }
            Err(error) => return Err(ExtensionError::Io(error)),
        }
    }

    if metadata.is_dir() {
        // ZIP imports may retain Windows read-only attributes, which makes
        // remove_dir_all fail with Access Denied (os error 5).
        clear_readonly_for_deletion(path)?;
        tokio::fs::remove_dir_all(path).await?;
    } else {
        clear_readonly_for_deletion(path)?;
        tokio::fs::remove_file(path).await?;
    }

    Ok(true)
}

/// Clear read-only attributes without following symlinks outside the skill.
///
/// Windows exposes a read-only file attribute that blocks recursive deletion.
/// On Unix, `Permissions::set_readonly(false)` would broaden the file mode to
/// world-writable, so no attribute rewrite is necessary or safe there.
#[cfg(windows)]
fn clear_readonly_for_deletion(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path)? {
            clear_readonly_for_deletion(&entry?.path())?;
        }
    }
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn clear_readonly_for_deletion(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Check whether a skill name exists in the built-in corpus — either as
/// a top-level opt-in skill or under `auto-inject/`. Consults the
/// on-disk tree at `paths.builtin_skills_dir`.
fn builtin_skill_exists(paths: &SkillPaths, skill_name: &str) -> bool {
    paths.builtin_skills_dir.join(skill_name).is_dir()
        || paths
            .builtin_skills_dir
            .join(BUILTIN_AUTO_SKILLS_SUBDIR)
            .join(skill_name)
            .is_dir()
}

// ---------------------------------------------------------------------------
// D2. Per-agent skill resolution
// ---------------------------------------------------------------------------

/// A resolved skill reference returned by [`materialize_skills_for_agent`].
///
/// `name` is the skill's requested name; `source_path` is the absolute
/// on-disk directory containing its `SKILL.md`. The caller is expected
/// to symlink that directory into the agent CLI's native skills dir
/// rather than copy it — backend no longer owns per-conversation files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgentSkill {
    pub name: String,
    pub source_path: PathBuf,
}

/// Resolve each requested skill name to its on-disk source directory.
///
/// Search order per name (first match wins):
/// 1. `{user_skills_dir}/{name}/` — user-created custom skill.
/// 2. `{builtin_skills_dir}/{name}/` — top-level opt-in builtin.
/// 3. `{builtin_skills_dir}/auto-inject/{name}/` — auto-inject builtin.
/// 4. `{cron_skills_dir}/{name}/` — per-job cron skill.
///
/// No files are copied and no per-conversation directory is created —
/// the backend just hands the absolute source paths back to the caller,
/// which is responsible for symlinking them where the CLI expects. This
/// replaces the older "copy into `{data_dir}/agent-skills/{conv_id}/`"
/// behavior once the frontend moved to a symlink-only contract.
///
/// Unknown names are silently skipped (a warning is emitted). Names
/// containing path separators or `..` are rejected with a warn and
/// skipped, matching the legacy behavior. Empty names are ignored.
///
/// The returned list is sorted by `name` for determinism. The
/// `conversation_id` is still validated (rejects path-traversal values)
/// so downstream callers can safely use it in log lines or paths even
/// though this function no longer touches disk per-conversation.
pub async fn materialize_skills_for_agent(
    paths: &SkillPaths,
    conversation_id: &str,
    skills: &[String],
) -> Result<Vec<ResolvedAgentSkill>, ExtensionError> {
    validate_filename(conversation_id)?;

    let mut resolved = Vec::with_capacity(skills.len());
    for name in skills {
        if name.is_empty() {
            continue;
        }
        if validate_filename(name).is_err() {
            warn!(skill = %name, "skipping skill with invalid name");
            continue;
        }
        match resolve_skill_source_path(paths, name) {
            Some(source_path) => resolved.push(ResolvedAgentSkill {
                name: name.clone(),
                source_path,
            }),
            None => warn!(skill = %name, "skill not found in any source"),
        }
    }

    resolved.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(resolved)
}

/// Create symlinks from a set of resolved skills into the agent CLI's
/// native skills directories inside `workspace`.
///
/// For each relative `skills_rel_dir` (e.g. `.claude/skills`):
/// 1. Ensure `{workspace}/{skills_rel_dir}/` exists.
/// 2. For each `{ name, source_path }` in `skills`, create a symlink
///    `{workspace}/{skills_rel_dir}/{name} -> {source_path}`.
///
/// Existing symlinks/files at the target name are left untouched
/// (first-write-wins, matches the frontend's lstat-then-skip behavior
/// before symlink creation). Individual symlink failures are logged and
/// skipped — skill discovery degrades gracefully, it is not fatal.
///
/// Returns the number of symlinks successfully created across all
/// target dirs.
pub async fn link_workspace_skills(
    workspace: &Path,
    skills_rel_dirs: &[&str],
    skills: &[ResolvedAgentSkill],
) -> Result<usize, ExtensionError> {
    let mut created = 0usize;
    for rel in skills_rel_dirs {
        let target_skills_dir = workspace.join(rel);
        tokio::fs::create_dir_all(&target_skills_dir).await?;

        for skill in skills {
            let target = target_skills_dir.join(&skill.name);
            match tokio::fs::symlink_metadata(&target).await {
                // Target already exists — leave it alone.
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    warn!(
                        target = %target.display(),
                        error = %e,
                        "skipping skill link: failed to stat target"
                    );
                    continue;
                }
            }
            match link_skill_or_fallback_copy(&skill.source_path, &target).await {
                Ok(()) => {
                    debug!(
                        skill = %skill.name,
                        target = %target.display(),
                        "linked workspace skill"
                    );
                    created += 1;
                }
                Err(e) => {
                    warn!(
                        skill = %skill.name,
                        target = %target.display(),
                        error = %e,
                        "failed to link workspace skill"
                    );
                }
            }
        }
    }
    Ok(created)
}

/// Resolve a skill name to its on-disk source directory using the same
/// search order as [`materialize_skills_for_agent`]. Returns `None` if
/// no matching directory exists in any known source.
fn resolve_skill_source_path(paths: &SkillPaths, name: &str) -> Option<PathBuf> {
    // Keep execution precedence aligned with `list_available_skills`: a
    // user-authored skill intentionally overrides a same-name builtin.
    let user = paths.user_skills_dir.join(name);
    if user.is_dir() {
        return Some(user);
    }
    // Managed Agent Store skills are never flat: they live under
    // `<user_skills_dir>/agent-store/<snapshot_id>/<slug>/`.
    if let Some(managed) = resolve_managed_agent_store_skill(paths, name) {
        return Some(managed);
    }
    let top = paths.builtin_skills_dir.join(name);
    if top.is_dir() {
        return Some(top);
    }
    let auto = paths
        .builtin_skills_dir
        .join(BUILTIN_AUTO_SKILLS_SUBDIR)
        .join(name);
    if auto.is_dir() {
        return Some(auto);
    }
    let cron = paths.cron_skills_dir.join(name);
    if cron.is_dir() {
        return Some(cron);
    }
    None
}

/// Resolve `name` under the managed Agent Store subtree
/// (`<user_skills_dir>/agent-store/<snapshot_id>/<slug>/SKILL.md`),
/// preferring the newest snapshot: snapshot ids are UUIDv7 and sort
/// chronologically, so the last directory wins when several installs
/// carry the same skill name.
fn resolve_managed_agent_store_skill(paths: &SkillPaths, name: &str) -> Option<PathBuf> {
    let root = paths.user_skills_dir.join(AGENT_STORE_MANAGED_SUBDIR);
    let mut snapshots: Vec<PathBuf> = std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    snapshots.sort();
    snapshots
        .into_iter()
        .rev()
        .find_map(|snapshot| find_managed_skill_dir(&snapshot, name))
}

/// Find the skill directory for `name` inside one managed snapshot.
///
/// The on-disk slug usually equals the frontmatter name; a frontmatter
/// scan is the fallback for single-skill snapshots whose directory slug
/// differs from the name recorded in `SKILL.md`.
fn find_managed_skill_dir(snapshot: &Path, name: &str) -> Option<PathBuf> {
    let direct = snapshot.join(name);
    if direct.join(SKILL_MANIFEST_FILE).is_file() {
        return Some(direct);
    }
    for entry in std::fs::read_dir(snapshot).ok()?.flatten() {
        let candidate = entry.path();
        if !candidate.is_dir() {
            continue;
        }
        let manifest = candidate.join(SKILL_MANIFEST_FILE);
        if !manifest.is_file() {
            continue;
        }
        if let Ok(content) = std::fs::read_to_string(&manifest)
            && let Some((frontmatter_name, _)) = parse_frontmatter_fields(&content)
            && frontmatter_name == name
        {
            return Some(candidate);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// E. Scanning & discovery
// ---------------------------------------------------------------------------

/// Scan a directory for subdirectories containing SKILL.md.
pub async fn scan_for_skills(folder_path: &Path) -> Result<Vec<ScannedSkill>, ExtensionError> {
    scan_skill_dirs(folder_path, 1).await
}

/// Named filesystem path.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedPath {
    pub name: String,
    pub path: String,
}

/// Detect common skill paths relative to the user's home directory.
///
/// Returns paths that actually exist on the filesystem.
pub async fn detect_common_skill_paths() -> Vec<NamedPath> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };

    let mut result = Vec::new();
    for (name, rel_path, _slug) in COMMON_SKILL_DIRS {
        let full_path = home.join(rel_path);
        if full_path.exists() {
            result.push(NamedPath {
                name: (*name).to_string(),
                path: full_path.to_string_lossy().into_owned(),
            });
        }
    }

    result
}

/// An external skill source with discovered skills.
///
/// `source` is a stable slug identifying the origin — matches the
/// `ExternalSkillSourceResponse.source` contract consumed by the renderer.
/// Values are drawn from [`COMMON_SKILL_DIRS`] for built-in entries or
/// `format!("custom-{path}")` for user-added paths, so they stay unique
/// across the returned list.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalSkillSource {
    pub name: String,
    pub path: String,
    pub source: String,
    pub skill_count: usize,
    pub skills: Vec<ScannedSkill>,
}

/// Compute the stable `source` slug for a custom external path.
fn custom_source_slug(path: &str) -> String {
    format!("custom-{path}")
}

/// Discover external skills from common paths and custom external paths.
///
/// The returned list preserves deterministic `source` slugs — see
/// [`ExternalSkillSource::source`] for the contract.
pub async fn detect_and_count_external_skills(
    custom_paths: &[NamedPath],
) -> Vec<ExternalSkillSource> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };

    let mut sources = Vec::new();

    // 1. Common paths (iterate the constant table so we keep the per-entry slug).
    for (name, rel_path, slug) in COMMON_SKILL_DIRS {
        let full_path = home.join(rel_path);
        if !full_path.exists() {
            continue;
        }
        if let Ok(skills) = scan_skill_dirs(&full_path, 1).await {
            sources.push(ExternalSkillSource {
                name: (*name).to_string(),
                path: full_path.to_string_lossy().into_owned(),
                source: (*slug).to_string(),
                skill_count: skills.len(),
                skills,
            });
        }
    }

    // 2. Custom external paths
    for np in custom_paths {
        let path = Path::new(&np.path);
        if let Ok(skills) = scan_skill_dirs(path, 1).await {
            sources.push(ExternalSkillSource {
                name: np.name.clone(),
                path: np.path.clone(),
                source: custom_source_slug(&np.path),
                skill_count: skills.len(),
                skills,
            });
        }
    }

    sources
}

/// Get the user and built-in skill directory paths.
///
/// Both values are real on-disk paths. The built-in path points at the
/// tree populated at startup by
/// [`crate::startup_materialize::materialize_if_needed`], or at the
/// [`BUILTIN_SKILLS_ENV_VAR`] override when set.
pub fn get_skill_paths(paths: &SkillPaths) -> (String, String) {
    (
        paths.user_skills_dir.to_string_lossy().into_owned(),
        paths.builtin_skills_dir.to_string_lossy().into_owned(),
    )
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Read a file and return its content, or an empty string if it does not exist.
async fn read_file_or_empty(path: &Path) -> Result<String, ExtensionError> {
    match tokio::fs::read_to_string(path).await {
        Ok(content) => Ok(content),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(ExtensionError::Io(e)),
    }
}

/// Validate a filename to prevent path traversal. The name must be usable as a
/// single path segment appended to a base directory.
///
/// `':'` is rejected outright. A leading `<letter>:` makes `base.join(name)`
/// *drive-relative* on Windows: `Path::is_absolute("c:evil")` is `false`, so an
/// absolute-path guard never fires, yet `join` discards the base and resolves
/// against the current directory of that drive. A later `':'` opens an NTFS
/// alternate data stream, where the bytes land on a hidden stream of a
/// differently-named visible file and `Path::extension` reads the stream name
/// instead of the file's. Neither is a legal Windows path segment, so this
/// costs no usable name.
///
/// A lone `"."` is rejected because `base.join(".")` resolves back to `base`,
/// which would aim a per-skill delete or write at the whole skills tree.
pub(crate) fn validate_filename(name: &str) -> Result<(), ExtensionError> {
    if name.is_empty()
        || name == "."
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains(':')
    {
        return Err(ExtensionError::PathTraversal(name.to_string()));
    }
    Ok(())
}

/// Validate a relative path inside the built-in skill corpus. Allows
/// forward slashes (paths like `"auto-inject/cron/SKILL.md"` are
/// normal) but forbids empty segments, backslashes, leading slash,
/// absolute paths, and any `..` component.
/// Rejects `':'` in any segment for the reasons given on [`validate_filename`]
/// — note that `Path::new("z:x/y").is_absolute()` is `false` on Windows, so the
/// absolute check below does not cover a drive prefix.
fn validate_builtin_skill_path(rel: &str) -> Result<(), ExtensionError> {
    if rel.is_empty() || rel.contains('\\') || rel.contains("..") || rel.starts_with('/') {
        return Err(ExtensionError::PathTraversal(rel.to_string()));
    }
    if rel.contains(':') {
        return Err(ExtensionError::PathTraversal(rel.to_string()));
    }
    if rel.split('/').any(|seg| seg.is_empty() || seg == ".") {
        return Err(ExtensionError::PathTraversal(rel.to_string()));
    }
    if Path::new(rel).is_absolute() {
        return Err(ExtensionError::PathTraversal(rel.to_string()));
    }
    Ok(())
}

/// Scan a directory for subdirectories containing a SKILL.md file.
///
/// `max_depth` bounds how many directory levels below `dir` are searched
/// (1 = direct children only, the historical behavior). Subdirectories
/// without a `SKILL.md` are descended into while depth remains, so nested
/// layouts such as the managed Agent Store root
/// (`agent-store/<snapshot>/<slug>/SKILL.md`) are discovered without
/// unbounded walking. A directory that owns a `SKILL.md` is never
/// descended into: its children are skill resources, not skills.
async fn scan_skill_dirs(
    dir: &Path,
    max_depth: usize,
) -> Result<Vec<ScannedSkill>, ExtensionError> {
    let mut result = Vec::new();
    scan_skill_dirs_into(dir, max_depth, &mut result).await?;
    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

async fn scan_skill_dirs_into(
    dir: &Path,
    remaining_depth: usize,
    result: &mut Vec<ScannedSkill>,
) -> Result<(), ExtensionError> {
    if remaining_depth == 0 {
        return Ok(());
    }

    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(ExtensionError::Io(e)),
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let entry_path = entry.path();
        if !entry_path.is_dir() {
            continue;
        }

        let skill_file = entry_path.join(SKILL_MANIFEST_FILE);
        if !skill_file.exists() {
            // No SKILL.md at this level: a nested layout may still hold
            // skills (managed Agent Store snapshots). Descend while the
            // bound allows.
            Box::pin(scan_skill_dirs_into(
                &entry_path,
                remaining_depth - 1,
                result,
            ))
            .await?;
            continue;
        }

        match tokio::fs::read_to_string(&skill_file).await {
            Ok(content) => {
                if let Some((name, description)) = parse_frontmatter_fields(&content) {
                    let final_name = if name.is_empty() {
                        entry_path
                            .file_name()
                            .map(|f| f.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    } else {
                        name
                    };
                    result.push(ScannedSkill {
                        name: final_name,
                        description,
                        path: entry_path.to_string_lossy().into_owned(),
                    });
                } else {
                    warn!(
                        path = %skill_file.display(),
                        "skipping skill: SKILL.md has no valid frontmatter (missing/empty description?)"
                    );
                }
            }
            Err(e) => {
                warn!(
                    path = %skill_file.display(),
                    error = %e,
                    "failed to read SKILL.md"
                );
            }
        }
    }

    Ok(())
}

pub(crate) async fn collect_skill_dirs_recursive(
    dir: &Path,
    result: &mut Vec<PathBuf>,
    max_depth: usize,
) -> Result<(), ExtensionError> {
    if dir.join(SKILL_MANIFEST_FILE).exists() {
        result.push(dir.to_path_buf());
        return Ok(());
    }

    if max_depth == 0 {
        return Ok(());
    }

    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(ExtensionError::Io(e)),
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let entry_path = entry.path();
        if entry_path.is_dir() {
            Box::pin(collect_skill_dirs_recursive(
                &entry_path,
                result,
                max_depth - 1,
            ))
            .await?;
        }
    }

    result.sort();
    Ok(())
}

/// Parse SKILL.md frontmatter to extract name and description.
///
/// Expected format:
/// ```text
/// ---
/// name: skill-name
/// description: One line description
/// ---
/// Body content here...
/// ```
///
/// `description` may also be a YAML block scalar (`|` / `>`, with optional
/// chomping indicators) or have its value on the following indented line(s);
/// such continuations are gathered into the value rather than mis-read as the
/// literal indicator `"|"`/`">"` or dropped entirely. Surrounding quotes on a
/// single-line value are stripped. A `description` that resolves to empty (or
/// is absent) yields `None` — the description is the agent's trigger text and
/// is treated as required, consistent with the Skills spec.
fn parse_frontmatter_fields(content: &str) -> Option<(String, String)> {
    let trimmed = content.trim_start();
    if !trimmed.starts_with("---") {
        return None;
    }

    // Closing fence must be on its own line so a `---` inside a value doesn't
    // truncate the block.
    let after_open = &trimmed[3..];
    let close_idx = after_open.find("\n---")?;
    let frontmatter = &after_open[..close_idx];

    let mut name = String::new();
    let mut description = String::new();

    let lines: Vec<&str> = frontmatter.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        i += 1;

        if line.is_empty() {
            continue;
        }

        if let Some(val) = strip_yaml_key(line, "name") {
            name = unquote(val.trim()).to_string();
        } else if let Some(val) = strip_yaml_key(line, "description") {
            let val = val.trim();
            let is_block = val.starts_with('|') || val.starts_with('>');
            if is_block || val.is_empty() {
                // Folded (`>` or plain next-line) joins with spaces; literal
                // (`|`) preserves line breaks.
                let folded = !val.starts_with('|');
                let mut collected: Vec<String> = Vec::new();
                while i < lines.len() {
                    let cont = lines[i];
                    if cont.trim().is_empty() {
                        collected.push(String::new());
                        i += 1;
                        continue;
                    }
                    // Continuation lines are indented; a column-0 line starts a
                    // new key and ends the block.
                    if cont.len() == cont.trim_start().len() {
                        break;
                    }
                    collected.push(cont.trim().to_string());
                    i += 1;
                }
                while collected.last().is_some_and(|s| s.is_empty()) {
                    collected.pop();
                }
                description = if folded {
                    collected
                        .join(" ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                } else {
                    collected.join("\n")
                };
            } else {
                description = unquote(val).to_string();
            }
        }
    }

    if description.trim().is_empty() {
        return None;
    }

    Some((name, description))
}

/// Strip a `key:` prefix from an already-trimmed line, returning the raw value
/// (which may be empty). Rejects look-alike keys such as `namespace:` for
/// `name`.
fn strip_yaml_key<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.strip_prefix(key)?.strip_prefix(':')
}

/// Remove a single pair of matching surrounding quotes, if present.
fn unquote(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let (first, last) = (bytes[0], bytes[bytes.len() - 1]);
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// Recursively copy a directory.
async fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), ExtensionError> {
    tokio::fs::create_dir_all(dst).await?;

    let mut entries = tokio::fs::read_dir(src).await?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let entry_path = entry.path();
        let dest_path = dst.join(entry.file_name());

        if entry_path.is_dir() {
            Box::pin(copy_dir_recursive(&entry_path, &dest_path)).await?;
        } else {
            tokio::fs::copy(&entry_path, &dest_path).await?;
        }
    }

    Ok(())
}

/// Try to symlink `src` into `dst`; on failure, fall back to a recursive
/// copy of the source directory.
///
/// Motivation: on Windows machines without "Developer Mode" or admin
/// privileges, `CreateSymbolicLinkW` fails with `os error 1314`
/// (`ERROR_PRIVILEGE_NOT_HELD`). Auto-injected builtin skills under each
/// backend's `.<backend>/skills/` directory then become invisible to the
/// CLI agent — silently degrading the product. Falling back to a copy
/// keeps the skills discoverable; the trade-off is that copies do not
/// track upstream changes until the next link pass clears them. The
/// fallback applies on every platform (Linux/macOS shouldn't normally
/// hit this, but we keep behavior uniform so a future EPERM/EROFS sandbox
/// also stays healthy).
///
/// Logs a `warn!` with the OS error kind and `raw_os_error` so we can
/// keep tracking 1314 vs other failure modes in telemetry. No
/// user-identifying data is logged — only the source/target paths
/// (already considered safe to log elsewhere in this module) and the
/// error code.
async fn link_skill_or_fallback_copy(src: &Path, dst: &Path) -> Result<(), ExtensionError> {
    match create_symlink_for_link(src, dst).await {
        Ok(()) => Ok(()),
        Err(e) => {
            // Surface the raw OS error so dashboards can keep counting 1314
            // (ERROR_PRIVILEGE_NOT_HELD) separately from other failure modes.
            let raw_os_error = match &e {
                ExtensionError::Io(io_err) => io_err.raw_os_error(),
                _ => None,
            };
            warn!(
                src = %src.display(),
                dst = %dst.display(),
                error = %e,
                raw_os_error = ?raw_os_error,
                "create_symlink failed; falling back to copy_dir_recursive"
            );
            copy_dir_recursive(src, dst).await
        }
    }
}

/// Wrapper around [`create_symlink`] that allows tests to inject a
/// synthetic failure. In non-test builds this is a thin call-through to
/// the platform-specific [`create_symlink`] below.
async fn create_symlink_for_link(src: &Path, dst: &Path) -> Result<(), ExtensionError> {
    #[cfg(test)]
    {
        if test_overrides::should_force_symlink_failure() {
            // Use PermissionDenied to mimic the shape Windows returns
            // for ERROR_PRIVILEGE_NOT_HELD. The exact raw_os_error is
            // platform-specific so we only assert on kind in tests.
            return Err(ExtensionError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "forced symlink failure (test)",
            )));
        }
    }
    create_symlink(src, dst).await
}

/// Test-only knob to force the symlink primitive to fail, exercising
/// the [`copy_dir_recursive`] fallback branch on platforms where
/// symlinking would otherwise succeed (Linux/macOS CI).
#[cfg(test)]
mod test_overrides {
    use std::sync::atomic::{AtomicBool, Ordering};

    static FORCE_SYMLINK_FAILURE: AtomicBool = AtomicBool::new(false);

    pub fn should_force_symlink_failure() -> bool {
        FORCE_SYMLINK_FAILURE.load(Ordering::SeqCst)
    }

    /// RAII guard that flips `FORCE_SYMLINK_FAILURE` on creation and
    /// resets it on drop. Tests using this guard must be marked
    /// `#[serial_test::serial]` if any other test in the binary also
    /// flips the flag — at present only one test uses it, so a guard
    /// is enough.
    pub struct ForceFailureGuard;

    impl ForceFailureGuard {
        pub fn new() -> Self {
            FORCE_SYMLINK_FAILURE.store(true, Ordering::SeqCst);
            Self
        }
    }

    impl Drop for ForceFailureGuard {
        fn drop(&mut self) {
            FORCE_SYMLINK_FAILURE.store(false, Ordering::SeqCst);
        }
    }
}

/// Create a symlink (platform-aware).
#[cfg(unix)]
async fn create_symlink(src: &Path, dst: &Path) -> Result<(), ExtensionError> {
    tokio::fs::symlink(src, dst)
        .await
        .map_err(ExtensionError::Io)
}

#[cfg(windows)]
async fn create_symlink(src: &Path, dst: &Path) -> Result<(), ExtensionError> {
    // On Windows, directory symlinks require `SeCreateSymbolicLink`
    // (Developer Mode or Admin), which most users don't have — this is
    // the source of the Sentry I1 family of `os error 1314` failures.
    //
    // NTFS junctions are an unprivileged alternative for *directory*
    // targets: the kernel exposes them via `FSCTL_SET_REPARSE_POINT`
    // which does not require the symlink privilege. Use them whenever
    // possible. File targets cannot be junctioned, so they fall back to
    // `tokio::fs::symlink_file`; in the rare cases that fails the
    // outer `link_skill_or_fallback_copy` wrapper still rescues us via
    // `copy_dir_recursive`.
    if src.is_dir() {
        let src = src.to_path_buf();
        let dst = dst.to_path_buf();
        tokio::task::spawn_blocking(move || junction::create(&src, &dst))
            .await
            .map_err(|e| {
                ExtensionError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    format!("junction::create join error: {e}"),
                ))
            })?
            .map_err(ExtensionError::Io)
    } else {
        tokio::fs::symlink_file(src, dst)
            .await
            .map_err(ExtensionError::Io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn builtin_skills_materialize_version_includes_corpus_fingerprint() {
        let fingerprint = builtin_skills_corpus_fingerprint();
        assert_eq!(fingerprint.len(), 64);
        assert!(fingerprint.chars().all(|ch| ch.is_ascii_hexdigit()));

        let version = builtin_skills_materialize_version("1.2.3");
        assert_eq!(version, format!("1.2.3+skills.{}", &fingerprint[..12]));
    }

    /// Build a `SkillPaths` rooted at a temp dir for self-evolution path/write tests.
    fn test_paths(tmp: &TempDir) -> SkillPaths {
        SkillPaths {
            data_dir: tmp.path().to_path_buf(),
            user_skills_dir: tmp.path().join(SKILLS_DIR_NAME),
            cron_skills_dir: tmp.path().join(CRON_SKILLS_DIR_NAME),
            builtin_skills_dir: tmp.path().join("builtin-skills"),
            builtin_rules_dir: tmp.path().join("rules"),
            preset_rules_dir: tmp.path().join("preset-rules"),
            preset_skills_dir: tmp.path().join("preset-skills"),
            catalog_roots: Default::default(),
        }
    }

    // ---- Field-level edit + directory copy (`16` R17 write face, 2026-09-11) --

    #[test]
    fn field_patch_merges_only_the_named_fields() {
        let current = "---\nname: demo\ndescription: old\ncustom-key: keep me\n---\n\nold body\n";
        let patch = SkillFieldPatch {
            description: Some("new"),
            ..SkillFieldPatch::default()
        };
        let merged = merge_skill_md(current, &patch).expect("merge");
        assert!(merged.contains("name: demo"), "{merged}");
        assert!(merged.contains("description: new"), "{merged}");
        assert!(merged.contains("custom-key: keep me"), "{merged}");
        assert!(merged.contains("old body"), "{merged}");
        assert_eq!(merged.matches("description:").count(), 1, "{merged}");

        // The body is replaced only when it is named.
        let patch = SkillFieldPatch {
            body: Some("fresh body"),
            ..SkillFieldPatch::default()
        };
        let merged = merge_skill_md(current, &patch).expect("merge");
        assert!(merged.ends_with("fresh body\n"), "{merged}");
        assert!(!merged.contains("old body"), "{merged}");
        assert!(merged.contains("description: old"), "{merged}");

        // A missing optional key is appended inside the fence, not after it.
        let patch = SkillFieldPatch {
            when_to_use: Some("when needed"),
            ..SkillFieldPatch::default()
        };
        let merged = merge_skill_md(current, &patch).expect("merge");
        assert!(merged.contains("custom-key: keep me\nwhen-to-use: when needed\n---\n"), "{merged}");

        // Same-name merge leaves the document byte-identical.
        let patch = SkillFieldPatch {
            description: Some("old"),
            ..SkillFieldPatch::default()
        };
        assert_eq!(merge_skill_md(current, &patch).expect("merge"), current);
    }

    #[test]
    fn field_patch_clears_optional_keys_and_refuses_empty_required_ones() {
        let current = "---\nname: demo\ndescription: d\nwhen-to-use: w\npaths: p\n---\n\nbody\n";
        let patch = SkillFieldPatch {
            when_to_use: Some(""),
            paths: Some(""),
            ..SkillFieldPatch::default()
        };
        let merged = merge_skill_md(current, &patch).expect("merge");
        assert!(!merged.contains("when-to-use"), "{merged}");
        assert!(!merged.contains("paths:"), "{merged}");
        assert!(merged.contains("description: d"), "{merged}");

        // `description` is required by the contract: an empty one is refused,
        // not written, and the document is untouched.
        let patch = SkillFieldPatch {
            description: Some("   "),
            ..SkillFieldPatch::default()
        };
        assert!(merge_skill_md(current, &patch).is_err());

        // A patch that names nothing is refused too.
        assert!(merge_skill_md(current, &SkillFieldPatch::default()).is_err());

        // No frontmatter at all is a refusal, never a fabricated document.
        let patch = SkillFieldPatch {
            description: Some("new"),
            ..SkillFieldPatch::default()
        };
        assert!(merge_skill_md("# just a heading\n", &patch).is_err());
    }

    #[tokio::test]
    async fn patch_skill_edits_in_place_through_the_scope() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        create_skill(
            &paths,
            &SkillScope::User,
            false,
            &SkillDraftInput {
                name: "demo".into(),
                description: "old".into(),
                when_to_use: Some("w".into()),
                allowed_tools: None,
                paths: None,
                body: "body".into(),
            },
        )
        .await
        .expect("create");

        patch_skill(
            &paths,
            &SkillScope::User,
            false,
            "demo",
            &SkillFieldPatch {
                description: Some("new"),
                when_to_use: Some(""),
                ..SkillFieldPatch::default()
            },
        )
        .await
        .expect("patch");

        let on_disk = tokio::fs::read_to_string(paths.user_skills_dir.join("demo").join(SKILL_MANIFEST_FILE))
            .await
            .expect("manifest");
        assert!(on_disk.contains("name: demo"), "{on_disk}");
        assert!(on_disk.contains("description: new"), "{on_disk}");
        assert!(!on_disk.contains("when-to-use"), "{on_disk}");
        assert!(on_disk.contains("body"), "{on_disk}");

        // Patching a skill that does not exist is an IO error, not a creation.
        assert!(patch_skill(
            &paths,
            &SkillScope::User,
            false,
            "ghost",
            &SkillFieldPatch {
                description: Some("x"),
                ..SkillFieldPatch::default()
            },
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn copy_skill_directory_carries_the_subtree_and_renames_the_copy() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let source = paths.builtin_skills_dir.join("origin");
        create_skill(
            &paths,
            &SkillScope::User,
            false,
            &SkillDraftInput {
                name: "origin".into(),
                description: "d".into(),
                when_to_use: None,
                allowed_tools: None,
                paths: None,
                body: "origin body".into(),
            },
        )
        .await
        .expect("create");
        // The primitive is fed a real directory: move the created skill into the
        // built-in tree so the copy has a read-only source, then add support
        // files to it.
        tokio::fs::create_dir_all(&paths.builtin_skills_dir).await.expect("builtin root");
        tokio::fs::rename(paths.user_skills_dir.join("origin"), &source)
            .await
            .expect("move to builtin");
        tokio::fs::create_dir_all(source.join("references")).await.expect("references");
        tokio::fs::write(source.join("references").join("notes.md"), "notes\n")
            .await
            .expect("support file");

        let target = copy_skill_directory(&paths, &source, "derived")
            .await
            .expect("copy");
        assert_eq!(target, paths.user_skills_dir.join("derived"));

        let manifest = tokio::fs::read_to_string(target.join(SKILL_MANIFEST_FILE))
            .await
            .expect("copied manifest");
        assert!(manifest.contains("name: derived"), "{manifest}");
        assert!(!manifest.contains("name: origin"), "{manifest}");
        assert!(manifest.contains("origin body"), "{manifest}");
        assert_eq!(
            tokio::fs::read_to_string(target.join("references").join("notes.md"))
                .await
                .expect("copied support file"),
            "notes\n"
        );
        // The source is untouched and the copy is an independent tree.
        assert_eq!(
            tokio::fs::read_to_string(source.join(SKILL_MANIFEST_FILE))
                .await
                .expect("source manifest")
                .contains("name: origin"),
            true
        );

        // Same target again: refused, and the existing copy is not merged into.
        assert!(matches!(
            copy_skill_directory(&paths, &source, "derived").await,
            Err(ExtensionError::SkillExists(_))
        ));
        // Junk / traversal target names never reach the filesystem.
        for bad in ["../escape", "a/b", "C:evil", ""] {
            assert!(
                copy_skill_directory(&paths, &source, bad).await.is_err(),
                "{bad:?} must be refused"
            );
        }
        // A source that is not a directory (or does not exist) is refused.
        assert!(copy_skill_directory(&paths, &paths.user_skills_dir.join("ghost"), "x")
            .await
            .is_err());
        assert!(copy_skill_directory(&paths, &paths.user_skills_dir.join("derived"), "nested")
            .await
            .is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_skill_directory_refuses_symlinks_in_the_tree() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let source = tmp.path().join("linked-skill");
        tokio::fs::create_dir_all(&source).await.expect("source");
        tokio::fs::write(
            source.join(SKILL_MANIFEST_FILE),
            "---\nname: linked\ndescription: d\n---\n\nbody\n",
        )
        .await
        .expect("manifest");
        std::os::unix::fs::symlink("/etc/passwd", source.join("escape.md")).expect("symlink");

        let error = copy_skill_directory(&paths, &source, "copied")
            .await
            .expect_err("a link in the tree must be refused");
        assert!(matches!(error, ExtensionError::PathTraversal(_)), "{error:?}");
        assert!(!paths.user_skills_dir.join("copied").exists());
    }

    #[test]
    fn skill_dir_for_scopes_and_rejects_traversal() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let active =
            skill_dir_for(&paths, &SkillScope::Companion("c1".into()), "weekly", false).unwrap();
        assert!(
            active.ends_with("skills/companion/c1/weekly"),
            "{}",
            active.display()
        );
        let draft =
            skill_dir_for(&paths, &SkillScope::Companion("c1".into()), "weekly", true).unwrap();
        assert!(
            draft.ends_with("skills/_drafts/c1/weekly"),
            "{}",
            draft.display()
        );
        let shared = skill_dir_for(&paths, &SkillScope::Shared, "fmt", false).unwrap();
        assert!(
            shared.ends_with("skills/shared/fmt"),
            "{}",
            shared.display()
        );
        assert!(
            skill_dir_for(
                &paths,
                &SkillScope::Companion("../x".into()),
                "weekly",
                false
            )
            .is_err()
        );
        assert!(
            skill_dir_for(
                &paths,
                &SkillScope::Companion("c1".into()),
                "../escape",
                false
            )
            .is_err()
        );
    }

    #[test]
    fn skill_origin_classifies_every_managed_layout() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let root = &paths.user_skills_dir;

        // Flat `<name>/` under the user root is the one writable class.
        assert_eq!(skill_origin_of(&paths, &root.join("weekly")), SkillOrigin::User);
        assert!(is_writable_skill(&paths, "weekly", &root.join("weekly")));
        // …but only when the directory basename equals the public id.
        assert!(!is_writable_skill(&paths, "other-name", &root.join("weekly")));

        assert_eq!(
            skill_origin_of(&paths, &root.join("shared/fmt")),
            SkillOrigin::Shared
        );
        assert_eq!(
            skill_origin_of(&paths, &root.join("companion/c1/weekly")),
            SkillOrigin::Companion
        );
        assert_eq!(
            skill_origin_of(&paths, &root.join("_drafts/c1/weekly")),
            SkillOrigin::Draft
        );
        assert_eq!(
            skill_origin_of(&paths, &root.join("agent-store/0190f5fe-7c00-7a00-8000-000000000001/hello")),
            SkillOrigin::Marketplace
        );
        // Nested trees are never writable, however deep they go — for *any*
        // public id, not just one that happens to match the basename.
        for location in [
            root.join("shared/fmt"),
            root.join("companion/c1/weekly"),
            root.join("_drafts/c1/weekly"),
            root.join("agent-store/snap/hello"),
        ] {
            assert!(
                !skill_origin_of(&paths, &location).is_writable(),
                "{}",
                location.display()
            );
            assert!(!is_writable_skill(&paths, "fmt", &location));
            assert!(!is_writable_skill(&paths, "weekly", &location));
        }
        // An unknown namespace under the user root, the root itself, and any
        // path outside the managed roots are all unwritable.
        assert_eq!(
            skill_origin_of(&paths, &root.join("custom-ns/hello")),
            SkillOrigin::Unmanaged
        );
        assert_eq!(skill_origin_of(&paths, root), SkillOrigin::Unmanaged);
        assert_eq!(
            skill_origin_of(&paths, &tmp.path().join("elsewhere/hello")),
            SkillOrigin::Unmanaged
        );

        // Built-ins win the classification even though they live outside the
        // user root, and they are read-only.
        let builtin = paths.builtin_skills_dir.join("code-review/SKILL.md");
        assert_eq!(skill_origin_of(&paths, &builtin), SkillOrigin::Builtin);
        assert!(SkillOrigin::Builtin.read_only_reason().is_some());
        assert!(SkillOrigin::User.read_only_reason().is_none());
    }

    #[test]
    fn skill_manifest_path_resolves_a_scanned_directory_to_its_manifest() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("skills/weekly");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SKILL_MANIFEST_FILE), "---\nname: weekly\n---\n").unwrap();

        // Directories (every user-root skill) resolve to their SKILL.md…
        assert_eq!(skill_manifest_path(&dir), dir.join(SKILL_MANIFEST_FILE));
        // …while a path that already is the manifest is returned unchanged.
        let manifest = dir.join(SKILL_MANIFEST_FILE);
        assert_eq!(skill_manifest_path(&manifest), manifest);
        // A path that does not exist is not silently turned into a manifest
        // path: the reader keeps failing honestly.
        let missing = tmp.path().join("skils/typo/SKILL.md");
        assert_eq!(skill_manifest_path(&missing), missing);
    }

    #[tokio::test]
    async fn user_scope_create_write_and_delete_share_one_directory() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let dir = skill_dir_for(&paths, &SkillScope::User, "weekly", false).unwrap();
        assert_eq!(dir, paths.user_skills_dir.join("weekly"));

        let input = SkillDraftInput {
            name: "weekly".into(),
            description: "weekly report".into(),
            when_to_use: None,
            allowed_tools: None,
            paths: None,
            body: "## steps".into(),
        };
        create_skill(&paths, &SkillScope::User, false, &input).await.unwrap();
        let created = skill_origin_of(&paths, &dir);
        assert_eq!(created, SkillOrigin::User);
        assert!(is_writable_skill(&paths, "weekly", &dir));

        // The delete primitive targets exactly that directory.
        delete_skill(&paths, "weekly").await.unwrap();
        assert!(!dir.exists());
        assert!(delete_skill(&paths, "weekly").await.is_err());
    }

    #[tokio::test]
    async fn create_skill_writes_valid_manifest_and_rejects_empty_desc() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let input = SkillDraftInput {
            name: "weekly-report".into(),
            description: "把本周工作汇总成周报".into(),
            when_to_use: Some("当用户说‘出周报’或周五收尾时".into()),
            allowed_tools: None,
            paths: None,
            body: "## 步骤\n1. 收集本周已完成任务\n2. 按项目归类\n3. 生成 markdown 周报".into(),
        };
        let dir = create_skill(&paths, &SkillScope::Companion("c1".into()), true, &input)
            .await
            .unwrap();
        let manifest = dir.join(SKILL_MANIFEST_FILE);
        assert!(manifest.exists());
        // 能被既有 read_skill_info 正确回读（frontmatter 合法）
        let (name, desc) = read_skill_info(&dir).await.unwrap();
        assert_eq!(name, "weekly-report");
        assert_eq!(desc, "把本周工作汇总成周报");
        // 空 description 必须拒
        let bad = SkillDraftInput {
            description: "".into(),
            ..input.clone()
        };
        assert!(
            create_skill(&paths, &SkillScope::Companion("c1".into()), true, &bad)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn write_skill_overwrites_and_validates() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let md = "---\nname: fmt\ndescription: 统一代码风格\n---\n\n步骤略\n";
        write_skill(&paths, &SkillScope::Shared, false, "fmt", md)
            .await
            .unwrap();
        let dir = skill_dir_for(&paths, &SkillScope::Shared, "fmt", false).unwrap();
        let (name, desc) = read_skill_info(&dir).await.unwrap();
        assert_eq!(name, "fmt");
        assert_eq!(desc, "统一代码风格");
        // 缺 frontmatter / 空 description → 拒
        assert!(
            write_skill(
                &paths,
                &SkillScope::Shared,
                false,
                "fmt",
                "no frontmatter here"
            )
            .await
            .is_err()
        );
        assert!(
            write_skill(
                &paths,
                &SkillScope::Shared,
                false,
                "fmt",
                "---\nname: fmt\ndescription:\n---\nx"
            )
            .await
            .is_err()
        );
    }

    // -----------------------------------------------------------------------
    // Built-in skill tag seed
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn load_builtin_skill_tags_has_known_entries() {
        let m = super::load_builtin_skill_tags();
        assert!(!m.is_empty());
        let planning = m
            .get("planning-with-files")
            .expect("planning-with-files seeded");
        assert!(planning.1.iter().any(|s| s == "planning"));
    }

    #[tokio::test]
    async fn load_builtin_skill_display_metadata_has_known_entries() {
        let m = super::load_builtin_skill_display_metadata();
        let planning = m
            .get("planning-with-files")
            .expect("planning-with-files display metadata seeded");
        assert_eq!(
            planning.name_i18n.get("zh-CN").map(String::as_str),
            Some("文件化规划")
        );
        assert!(
            planning
                .description_i18n
                .get("zh-CN")
                .is_some_and(|desc| desc.contains("计划"))
        );
    }

    #[test]
    fn find_skill_icon_prefers_png_over_jpeg() {
        let tmp = tempfile::TempDir::new().unwrap();
        let assets = tmp.path().join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("icon.jpg"), b"jpg").unwrap();
        std::fs::write(assets.join("icon.png"), b"png").unwrap();
        let found = super::find_skill_icon(tmp.path()).expect("icon");
        assert_eq!(found.1, "png");
        assert!(found.0.ends_with("icon.png"));
    }

    #[test]
    fn skill_dir_from_list_location_strips_manifest_file() {
        let dir = super::skill_dir_from_list_location("/tmp/planning-with-files/SKILL.md");
        assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("planning-with-files"));
        let custom = super::skill_dir_from_list_location("/tmp/skills/my-custom");
        assert_eq!(custom.file_name().and_then(|n| n.to_str()), Some("my-custom"));
    }

    // -----------------------------------------------------------------------
    // Frontmatter parsing
    // -----------------------------------------------------------------------

    #[test]
    fn parse_frontmatter_valid() {
        let content = "---\nname: my-skill\ndescription: A useful skill\n---\nBody content here.";
        let (name, desc) = parse_frontmatter_fields(content).unwrap();
        assert_eq!(name, "my-skill");
        assert_eq!(desc, "A useful skill");
    }

    #[test]
    fn parse_frontmatter_empty_name() {
        let content = "---\nname: \ndescription: Has description\n---\nBody";
        let (name, desc) = parse_frontmatter_fields(content).unwrap();
        assert!(name.is_empty());
        assert_eq!(desc, "Has description");
    }

    #[test]
    fn parse_frontmatter_no_opening() {
        let content = "name: test\ndescription: desc\n---\nbody";
        assert!(parse_frontmatter_fields(content).is_none());
    }

    #[test]
    fn parse_frontmatter_no_closing() {
        let content = "---\nname: test\ndescription: desc";
        assert!(parse_frontmatter_fields(content).is_none());
    }

    #[test]
    fn parse_frontmatter_missing_description() {
        let content = "---\nname: test\n---\nbody";
        assert!(parse_frontmatter_fields(content).is_none());
    }

    #[test]
    fn parse_frontmatter_block_scalar_pipe() {
        let content =
            "---\nname: multiline\ndescription: |\n  First line of the description.\n  Second line of the description.\n---\nBody";
        let (name, desc) = parse_frontmatter_fields(content).unwrap();
        assert_eq!(name, "multiline");
        assert!(desc.contains("First line of the description."));
        assert!(desc.contains("Second line of the description."));
        // Literal block preserves the line break...
        assert!(desc.contains('\n'));
        // ...and the raw indicator must never leak as the value.
        assert_ne!(desc, "|");
    }

    #[test]
    fn parse_frontmatter_block_scalar_folded() {
        let content = "---\nname: folded\ndescription: >\n  first line\n  second line\n---\nBody";
        let (name, desc) = parse_frontmatter_fields(content).unwrap();
        assert_eq!(name, "folded");
        // Folded scalar joins continuation lines with a single space.
        assert_eq!(desc, "first line second line");
        assert_ne!(desc, ">");
    }

    #[test]
    fn parse_frontmatter_value_on_next_line() {
        let content = "---\nname: nextline\ndescription:\n  A description on the following indented line.\n---\nBody";
        let (name, desc) = parse_frontmatter_fields(content).unwrap();
        assert_eq!(name, "nextline");
        assert_eq!(desc, "A description on the following indented line.");
    }

    #[test]
    fn parse_frontmatter_strips_quotes() {
        let content = "---\nname: quoted\ndescription: \"A quoted description.\"\n---\nBody";
        let (_name, desc) = parse_frontmatter_fields(content).unwrap();
        assert_eq!(desc, "A quoted description.");
    }

    // -----------------------------------------------------------------------
    // Filename validation
    // -----------------------------------------------------------------------

    #[test]
    fn validate_filename_normal() {
        assert!(validate_filename("code-review.md").is_ok());
    }

    #[test]
    fn validate_filename_path_traversal() {
        assert!(validate_filename("../etc/passwd").is_err());
        assert!(validate_filename("foo/bar.md").is_err());
        assert!(validate_filename("foo\\bar.md").is_err());
    }

    #[test]
    fn validate_filename_empty() {
        assert!(validate_filename("").is_err());
    }

    /// Every rejected name below survives the `/`, `\`, `..`, empty check set
    /// yet still escapes — or widens — `base.join(name)` on Windows.
    #[test]
    fn validate_filename_rejects_drive_relative_ads_and_self() {
        for bad in ["c:evil", "C:evil", "z:", "payload.exe:x.md", "."] {
            assert!(validate_filename(bad).is_err(), "must reject {bad:?}");
        }
    }

    /// The concrete escape: a drive-prefixed name must never leave the base.
    /// `is_absolute()` is `false` for `c:evil`, which is why a name-level
    /// rejection is the only guard that catches it.
    #[test]
    fn drive_relative_skill_name_cannot_escape_base() {
        let base = Path::new("C:\\dest\\skills");
        let bad = "c:evil";
        assert!(!Path::new(bad).is_absolute(), "premise: reads as relative");
        assert!(
            !base.join(bad).starts_with(base),
            "premise: join escapes the base, so validation must reject it"
        );
        assert!(validate_filename(bad).is_err());
    }

    /// A lone `"."` resolves `join` back to the base, which would aim
    /// `delete_skill`'s recursive delete at the whole skills tree.
    #[test]
    fn dot_skill_name_would_resolve_to_the_base_itself() {
        let base = Path::new("C:\\dest\\skills");
        assert_eq!(base.join("."), Path::new("C:\\dest\\skills\\."));
        assert!(validate_filename(".").is_err());
    }

    #[test]
    fn validate_builtin_skill_path_rejects_drive_prefix_and_dot_segment() {
        for bad in ["c:evil/SKILL.md", "skills/z:x", "skills/./SKILL.md", "."] {
            assert!(validate_builtin_skill_path(bad).is_err(), "must reject {bad:?}");
        }
        assert!(validate_builtin_skill_path("code-review/SKILL.md").is_ok());
    }

    // -----------------------------------------------------------------------
    // Built-in resource reading
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn read_builtin_rule_existing_file() {
        let tmp = TempDir::new().unwrap();
        let rules_dir = tmp.path().join(BUILTIN_RULES_DIR_NAME);
        std::fs::create_dir_all(&rules_dir).unwrap();
        std::fs::write(rules_dir.join("code-review.md"), "# Review rules").unwrap();

        let paths = SkillPaths {
            data_dir: tmp.path().to_path_buf(),
            user_skills_dir: tmp.path().join(SKILLS_DIR_NAME),
            cron_skills_dir: tmp.path().join(CRON_SKILLS_DIR_NAME),
            builtin_skills_dir: tmp.path().join(crate::constants::BUILTIN_SKILLS_DIR_NAME),
            builtin_rules_dir: rules_dir,
            preset_rules_dir: tmp.path().join(PRESET_RULES_DIR_NAME),
            preset_skills_dir: tmp.path().join(PRESET_SKILLS_DIR_NAME),
            catalog_roots: Default::default(),
        };

        let content = read_builtin_rule(&paths, "code-review.md").await.unwrap();
        assert_eq!(content, "# Review rules");
    }

    #[tokio::test]
    async fn read_builtin_rule_missing_file() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let content = read_builtin_rule(&paths, "nonexistent.md").await.unwrap();
        assert!(content.is_empty());
    }

    #[tokio::test]
    async fn read_builtin_rule_path_traversal() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let result = read_builtin_rule(&paths, "../secret.md").await;
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // Skill listing
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn list_skills_builtin_and_custom() {
        let tmp = TempDir::new().unwrap();
        let paths = make_disk_builtin_paths(tmp.path());
        let builtin_dir = disk_builtin_dir(&paths).to_path_buf();

        // Create builtin skills
        create_skill_in_dir(&builtin_dir, "review", "Code review skill");
        create_skill_in_dir(&builtin_dir, "debug", "Debugging skill");

        // Create custom skill (overrides review)
        create_skill_in_dir(&paths.user_skills_dir, "review", "Custom review skill");
        create_skill_in_dir(&paths.user_skills_dir, "my-skill", "My custom skill");

        let skills = list_available_skills(&paths).await.unwrap();

        assert_eq!(skills.len(), 3); // debug + review (custom) + my-skill

        let review = skills.iter().find(|s| s.name == "review").unwrap();
        assert!(review.is_custom);
        assert_eq!(review.description, "Custom review skill");
        assert_eq!(review.source, SkillSource::Custom);

        let debug_skill = skills.iter().find(|s| s.name == "debug").unwrap();
        assert!(!debug_skill.is_custom);
        assert_eq!(debug_skill.source, SkillSource::Builtin);
        assert_eq!(
            debug_skill.relative_location.as_deref(),
            Some("debug/SKILL.md")
        );

        let my_skill = skills.iter().find(|s| s.name == "my-skill").unwrap();
        assert_eq!(my_skill.source, SkillSource::Custom);
        assert!(my_skill.relative_location.is_none());
    }

    #[tokio::test]
    async fn list_skills_empty_dirs() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let skills = list_available_skills(&paths).await.unwrap();
        assert!(skills.is_empty());
    }

    // -----------------------------------------------------------------------
    // Built-in auto skills
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn list_builtin_auto_skills_from_disk_override() {
        let tmp = TempDir::new().unwrap();
        let paths = make_disk_builtin_paths(tmp.path());
        let builtin_dir = disk_builtin_dir(&paths).to_path_buf();
        let auto_dir = builtin_dir.join(BUILTIN_AUTO_SKILLS_SUBDIR);

        create_skill_in_dir(&auto_dir, "cron", "Schedule recurring tasks");
        create_skill_in_dir(&auto_dir, "skill-creator", "Scaffold a new skill");

        // A top-level built-in skill (NOT under auto-inject/) must be excluded.
        create_skill_in_dir(&builtin_dir, "review", "Top-level builtin");

        let autos = list_builtin_auto_skills(&paths).await.unwrap();

        assert_eq!(autos.len(), 2);
        let names: std::collections::HashSet<_> = autos.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains("cron"));
        assert!(names.contains("skill-creator"));
        assert!(!names.contains("review"));

        let cron = autos.iter().find(|s| s.name == "cron").unwrap();
        assert_eq!(cron.description, "Schedule recurring tasks");
        assert_eq!(cron.location, "auto-inject/cron/SKILL.md");
    }

    #[tokio::test]
    async fn list_builtin_auto_skills_missing_dir_returns_empty() {
        let tmp = TempDir::new().unwrap();
        let paths = make_disk_builtin_paths(tmp.path());
        // No auto-inject/ directory created under the disk override.

        let autos = list_builtin_auto_skills(&paths).await.unwrap();
        assert!(autos.is_empty());
    }

    // -----------------------------------------------------------------------
    // Skill info
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn read_skill_info_valid() {
        let tmp = TempDir::new().unwrap();
        let skill_dir = tmp.path().join("my-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: my-skill\ndescription: A test skill\n---\nBody",
        )
        .unwrap();

        let (name, desc) = read_skill_info(&skill_dir).await.unwrap();
        assert_eq!(name, "my-skill");
        assert_eq!(desc, "A test skill");
    }

    #[tokio::test]
    async fn read_skill_info_missing() {
        let tmp = TempDir::new().unwrap();
        let result = read_skill_info(&tmp.path().join("nonexistent")).await;
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // Skill import / delete
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn import_skill_copies_directory() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        // Create source skill
        let source_dir = tmp.path().join("source-skill");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(
            source_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: imported\ndescription: Imported skill\n---\nBody",
        )
        .unwrap();
        std::fs::write(source_dir.join("extra.txt"), "extra data").unwrap();

        let name = import_skill(&paths, &source_dir).await.unwrap();
        assert_eq!(name, "imported");

        // Verify the skill was copied
        let imported_dir = paths.user_skills_dir.join("imported");
        assert!(imported_dir.join(SKILL_MANIFEST_FILE).exists());
        assert!(imported_dir.join("extra.txt").exists());
    }

    #[tokio::test]
    #[serial]
    async fn import_skill_with_symlink_creates_link() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let source_dir = tmp.path().join("link-skill");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(
            source_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: linked\ndescription: Linked skill\n---\nBody",
        )
        .unwrap();

        let name = import_skill_with_symlink(&paths, &source_dir)
            .await
            .unwrap();
        assert_eq!(name, "linked");

        let link_path = paths.user_skills_dir.join("linked");
        assert!(link_path.is_symlink());
    }

    #[tokio::test]
    #[serial]
    async fn import_skills_with_symlink_imports_selected_skill_manifest_parent() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let source_dir = tmp.path().join("single-skill");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(
            source_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: selected-manifest\ndescription: Selected manifest skill\n---\nBody",
        )
        .unwrap();

        let names = import_skills_with_symlink(&paths, &source_dir.join(SKILL_MANIFEST_FILE))
            .await
            .unwrap();
        assert_eq!(names, vec!["selected-manifest"]);

        let link_path = paths.user_skills_dir.join("selected-manifest");
        assert!(link_path.is_symlink());
        assert_eq!(std::fs::read_link(&link_path).unwrap(), source_dir);
        assert!(link_path.join(SKILL_MANIFEST_FILE).exists());
    }

    #[tokio::test]
    #[serial]
    async fn import_skills_with_symlink_imports_parent_directory_children() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let source_dir = tmp.path().join("skill-pack");
        create_skill_in_dir(&source_dir, "alpha", "Alpha skill");
        create_skill_in_dir(&source_dir, "beta", "Beta skill");

        let names = import_skills_with_symlink(&paths, &source_dir)
            .await
            .unwrap();
        assert_eq!(names, vec!["alpha", "beta"]);
        assert!(paths.user_skills_dir.join("alpha").is_symlink());
        assert!(paths.user_skills_dir.join("beta").is_symlink());
    }

    #[tokio::test]
    async fn import_skills_with_symlink_imports_nested_bundle() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        // Skills nested two levels deep: pack/category/<skill>/SKILL.md.
        let nested = tmp.path().join("pack").join("category");
        create_skill_in_dir(&nested, "deep-alpha", "Deep alpha skill");
        create_skill_in_dir(&nested, "deep-beta", "Deep beta skill");

        // Picking the grandparent "pack" only works with recursive scanning —
        // neither it nor its immediate child contains a SKILL.md.
        let names = import_skills_with_symlink(&paths, &tmp.path().join("pack"))
            .await
            .unwrap();
        assert_eq!(names, vec!["deep-alpha", "deep-beta"]);
        assert!(paths.user_skills_dir.join("deep-alpha").exists());
        assert!(paths.user_skills_dir.join("deep-beta").exists());
    }

    #[tokio::test]
    async fn import_skills_with_symlink_best_effort_skips_bad_skill() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let pack = tmp.path().join("mixed-pack");
        create_skill_in_dir(&pack, "good-skill", "A valid skill");
        // Malformed sibling: frontmatter present but no description -> rejected.
        let bad_dir = pack.join("bad-skill");
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(
            bad_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: bad-skill\n---\nBody",
        )
        .unwrap();

        // The bad skill is skipped; the good one still imports (non-atomic,
        // best-effort) instead of aborting the whole request.
        let names = import_skills_with_symlink(&paths, &pack).await.unwrap();
        assert_eq!(names, vec!["good-skill"]);
        assert!(paths.user_skills_dir.join("good-skill").exists());
        assert!(!paths.user_skills_dir.join("bad-skill").exists());
    }

    // NOTE: the import->copy fallback (import_skill_with_symlink now routing
    // through link_skill_or_fallback_copy) is covered by
    // `link_workspace_skills_falls_back_to_copy_when_symlink_fails`; a second
    // test here would race on the global FORCE_SYMLINK_FAILURE flag under
    // `cargo test` (nextest isolates per-process), so it is intentionally omitted.

    #[tokio::test]
    async fn list_available_skills_orders_custom_skills_by_newest_import_first() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let older_dir = tmp.path().join("older-source");
        let newer_dir = tmp.path().join("newer-source");
        std::fs::create_dir_all(&older_dir).unwrap();
        std::fs::create_dir_all(&newer_dir).unwrap();
        std::fs::write(
            older_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: older-skill\ndescription: Older skill\n---\nBody",
        )
        .unwrap();
        std::fs::write(
            newer_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: newer-skill\ndescription: Newer skill\n---\nBody",
        )
        .unwrap();

        import_skill_with_symlink(&paths, &older_dir).await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        import_skill_with_symlink(&paths, &newer_dir).await.unwrap();

        let skills = list_available_skills(&paths).await.unwrap();
        let names: Vec<_> = skills.into_iter().map(|skill| skill.name).collect();
        assert_eq!(names[0], "newer-skill");
        assert_eq!(names[1], "older-skill");
    }

    /// Seed one managed Agent Store skill:
    /// `<user_skills_dir>/agent-store/<snapshot>/<slug>/SKILL.md`.
    fn create_managed_skill(paths: &SkillPaths, snapshot: &str, slug: &str, name: &str) {
        let dir = paths
            .user_skills_dir
            .join(AGENT_STORE_MANAGED_SUBDIR)
            .join(snapshot)
            .join(slug);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(SKILL_MANIFEST_FILE),
            format!("---\nname: {name}\ndescription: Managed {name}\n---\nBody content for {name}."),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn list_available_skills_includes_managed_agent_store_skills() {
        // B1: installed store skills nest two levels deeper than the flat
        // layout; the list must still expose them.
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        create_managed_skill(&paths, "01a06c14-0000-7000-8000-000000000001", "hello", "hello");

        let skills = list_available_skills(&paths).await.unwrap();
        let hello = skills
            .iter()
            .find(|skill| skill.name == "hello")
            .expect("managed skill must be listed");
        assert!(
            hello.location.contains(AGENT_STORE_MANAGED_SUBDIR),
            "{}",
            hello.location
        );
    }

    #[tokio::test]
    async fn list_available_skills_dedupes_managed_names_across_snapshots() {
        // Reinstall / market update leaves the older snapshot on disk; the
        // newest copy must win and the public name must stay unique.
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        create_managed_skill(&paths, "01a06c14-0000-7000-8000-000000000001", "hello", "hello");
        std::thread::sleep(std::time::Duration::from_millis(20));
        create_managed_skill(&paths, "01a06c15-0000-7000-8000-000000000002", "hello", "hello");

        let skills = list_available_skills(&paths).await.unwrap();
        let hellos: Vec<_> = skills
            .iter()
            .filter(|skill| skill.name == "hello")
            .collect();
        assert_eq!(hellos.len(), 1, "duplicate names must collapse: {skills:?}");
        assert!(
            hellos[0]
                .location
                .contains("01a06c15-0000-7000-8000-000000000002"),
            "{}",
            hellos[0].location
        );
    }

    #[tokio::test]
    async fn resolve_skill_source_path_prefers_newest_managed_snapshot() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        create_managed_skill(&paths, "01a06c14-0000-7000-8000-000000000001", "hello", "hello");
        create_managed_skill(&paths, "01a06c15-0000-7000-8000-000000000002", "hello", "hello");

        let resolved = resolve_skill_source_path(&paths, "hello").expect("managed skill resolves");
        assert!(
            resolved
                .to_string_lossy()
                .contains("01a06c15-0000-7000-8000-000000000002"),
            "{}",
            resolved.display()
        );
    }

    #[tokio::test]
    async fn materialize_skills_for_agent_resolves_managed_agent_store_skill() {
        // B2: preset-bound / mentioned store skills must reach the runtime by
        // name even though they never live in a flat directory.
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        create_managed_skill(&paths, "01a06c14-0000-7000-8000-000000000001", "hello", "hello");

        let resolved = materialize_skills_for_agent(&paths, "conv-1", &["hello".to_owned()])
            .await
            .unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].name, "hello");
        assert!(
            resolved[0]
                .source_path
                .to_string_lossy()
                .contains(AGENT_STORE_MANAGED_SUBDIR),
            "{}",
            resolved[0].source_path.display()
        );
    }

    #[tokio::test]
    async fn load_catalog_skills_resolves_managed_agent_store_skill_id() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        create_managed_skill(&paths, "01a06c14-0000-7000-8000-000000000001", "hello", "hello");

        let catalog = list_catalog_skills(&paths).await.unwrap();
        let item = catalog
            .iter()
            .find(|item| item.name == "hello")
            .expect("managed skill must be in the catalog");
        assert!(
            item.local_key.contains(AGENT_STORE_MANAGED_SUBDIR),
            "{}",
            item.local_key
        );
        let skill_id = SkillId::new(SkillCatalogSource::User, None, &item.local_key)
            .as_str()
            .to_owned();

        let loaded = load_catalog_skills(&paths, &[skill_id.clone()])
            .await
            .unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].skill_id, skill_id);
        assert!(loaded[0].content.contains("Body content for hello"));
    }

    #[tokio::test]
    async fn import_skills_with_symlink_imports_zip_package() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        let zip_path = tmp.path().join("skills.zip");

        write_test_zip(
            &zip_path,
            &[
                (
                    "bundle/zip-one/SKILL.md",
                    "---\nname: zip-one\ndescription: First zipped skill\n---\nBody",
                ),
                ("bundle/zip-one/data.txt", "payload"),
                (
                    "bundle/zip-two/SKILL.md",
                    "---\nname: zip-two\ndescription: Second zipped skill\n---\nBody",
                ),
            ],
        );

        let names = import_skills_with_symlink(&paths, &zip_path).await.unwrap();
        assert_eq!(names, vec!["zip-one", "zip-two"]);
        assert!(
            paths
                .user_skills_dir
                .join("zip-one")
                .join(SKILL_MANIFEST_FILE)
                .exists()
        );
        assert!(
            paths
                .user_skills_dir
                .join("zip-one")
                .join("data.txt")
                .exists()
        );
        assert!(!paths.user_skills_dir.join("zip-one").is_symlink());
        assert!(
            !paths
                .user_skills_dir
                .join(".import-tmp")
                .join("skills.zip")
                .exists()
        );
    }

    #[tokio::test]
    #[serial]
    async fn zip_import_replaces_existing_link_without_mutating_source() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        let source_dir = tmp.path().join("external-skill");
        let zip_path = tmp.path().join("replacement.zip");

        create_skill_in_dir(tmp.path(), "external-skill", "External source skill");
        std::fs::write(source_dir.join("source-only.txt"), "original").unwrap();
        import_skill_with_symlink(&paths, &source_dir).await.unwrap();

        write_test_zip(
            &zip_path,
            &[
                (
                    "bundle/external-skill/SKILL.md",
                    "---\nname: external-skill\ndescription: Replacement skill\n---\nReplacement body",
                ),
                ("bundle/external-skill/replacement-only.txt", "replacement"),
            ],
        );

        let names = import_skills_with_symlink(&paths, &zip_path).await.unwrap();

        assert_eq!(names, vec!["external-skill"]);
        let managed_skill = paths.user_skills_dir.join("external-skill");
        assert!(!std::fs::symlink_metadata(&managed_skill)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(managed_skill.join("replacement-only.txt").exists());
        assert!(!source_dir.join("replacement-only.txt").exists());
        assert_eq!(std::fs::read_to_string(source_dir.join("source-only.txt")).unwrap(), "original");
        assert!(std::fs::read_to_string(source_dir.join(SKILL_MANIFEST_FILE))
            .unwrap()
            .contains("External source skill"));
    }

    #[tokio::test]
    async fn import_skills_with_symlink_rejects_zip_slip_entries() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        let zip_path = tmp.path().join("evil.zip");

        write_test_zip(&zip_path, &[("../escape.txt", "outside")]);

        let result = import_skills_with_symlink(&paths, &zip_path).await;
        assert!(matches!(result, Err(ExtensionError::PathTraversal(_))));
        assert!(!tmp.path().join("escape.txt").exists());
    }

    #[tokio::test]
    async fn import_skill_rejects_traversal_name() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        // Create a skill whose frontmatter name contains path traversal
        let source_dir = tmp.path().join("evil-skill");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(
            source_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: ../../../etc/evil\ndescription: Malicious skill\n---\nBody",
        )
        .unwrap();

        let result = import_skill(&paths, &source_dir).await;
        assert!(matches!(result, Err(ExtensionError::PathTraversal(_))));
    }

    #[tokio::test]
    async fn import_skill_with_symlink_rejects_traversal_name() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let source_dir = tmp.path().join("evil-skill");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(
            source_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: ../../escape\ndescription: Malicious skill\n---\nBody",
        )
        .unwrap();

        let result = import_skill_with_symlink(&paths, &source_dir).await;
        assert!(matches!(result, Err(ExtensionError::PathTraversal(_))));
    }

    #[tokio::test]
    async fn delete_custom_skill() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        create_skill_in_dir(&paths.user_skills_dir, "to-delete", "Will be deleted");

        delete_skill(&paths, "to-delete").await.unwrap();
        assert!(!paths.user_skills_dir.join("to-delete").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delete_skill_removes_dangling_user_symlink() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        let source_dir = tmp.path().join("external-skill");

        create_skill_in_dir(tmp.path(), "external-skill", "External skill");
        import_skill_with_symlink(&paths, &source_dir).await.unwrap();
        std::fs::remove_dir_all(&source_dir).unwrap();

        delete_skill(&paths, "external-skill").await.unwrap();

        let link_path = paths.user_skills_dir.join("external-skill");
        assert!(matches!(
            std::fs::symlink_metadata(link_path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        ));
    }

    #[cfg(windows)]
    #[tokio::test]
    #[serial]
    async fn delete_skill_removes_imported_junction_without_deleting_source() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());
        let source_dir = tmp.path().join("external-skill");

        create_skill_in_dir(tmp.path(), "external-skill", "External skill");
        import_skill_with_symlink(&paths, &source_dir).await.unwrap();

        let link_path = paths.user_skills_dir.join("external-skill");
        assert!(std::fs::symlink_metadata(&link_path)
            .unwrap()
            .file_type()
            .is_symlink());

        delete_skill(&paths, "external-skill").await.unwrap();

        assert!(matches!(
            std::fs::symlink_metadata(&link_path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        ));
        assert!(source_dir.join(SKILL_MANIFEST_FILE).exists());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn delete_custom_skill_with_readonly_files_on_windows() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        create_skill_in_dir(&paths.user_skills_dir, "readonly-skill", "Will be deleted");
        let skill_file = paths
            .user_skills_dir
            .join("readonly-skill")
            .join("SKILL.md");
        let mut permissions = std::fs::metadata(&skill_file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&skill_file, permissions).unwrap();

        delete_skill(&paths, "readonly-skill").await.unwrap();
        assert!(!paths.user_skills_dir.join("readonly-skill").exists());
    }

    #[cfg(unix)]
    #[test]
    fn clear_readonly_for_deletion_preserves_unix_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("readonly.txt");
        std::fs::write(&file, "payload").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();

        clear_readonly_for_deletion(&file).unwrap();

        assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o444);
    }

    #[tokio::test]
    async fn delete_builtin_skill_rejected() {
        let tmp = TempDir::new().unwrap();
        let paths = make_disk_builtin_paths(tmp.path());
        let builtin_dir = disk_builtin_dir(&paths).to_path_buf();

        create_skill_in_dir(&builtin_dir, "protected", "Built-in skill");

        let result = delete_skill(&paths, "protected").await;
        assert!(matches!(
            result,
            Err(ExtensionError::BuiltinSkillDeletion(_))
        ));
    }

    #[tokio::test]
    async fn delete_nonexistent_skill() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let result = delete_skill(&paths, "ghost").await;
        assert!(matches!(result, Err(ExtensionError::SkillNotFound(_))));
    }

    #[tokio::test]
    async fn delete_skill_path_traversal() {
        let tmp = TempDir::new().unwrap();
        let paths = make_test_paths(tmp.path());

        let result = delete_skill(&paths, "../etc").await;
        assert!(matches!(result, Err(ExtensionError::PathTraversal(_))));
    }

    // -----------------------------------------------------------------------
    // Scanning
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn scan_for_skills_finds_valid() {
        let tmp = TempDir::new().unwrap();
        create_skill_in_dir(tmp.path(), "skill-a", "First skill");
        create_skill_in_dir(tmp.path(), "skill-b", "Second skill");

        // Create a dir without SKILL.md (should be ignored)
        std::fs::create_dir_all(tmp.path().join("not-a-skill")).unwrap();

        let skills = scan_for_skills(tmp.path()).await.unwrap();
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].name, "skill-a");
        assert_eq!(skills[1].name, "skill-b");
    }

    #[tokio::test]
    async fn scan_for_skills_empty_dir() {
        let tmp = TempDir::new().unwrap();
        let skills = scan_for_skills(tmp.path()).await.unwrap();
        assert!(skills.is_empty());
    }

    #[tokio::test]
    async fn scan_for_skills_nonexistent_dir() {
        let skills = scan_for_skills(Path::new("/nonexistent/path"))
            .await
            .unwrap();
        assert!(skills.is_empty());
    }

    // -----------------------------------------------------------------------
    // Export
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn export_skill_creates_symlink() {
        let tmp = TempDir::new().unwrap();
        let source_dir = tmp.path().join("my-skill");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(
            source_dir.join(SKILL_MANIFEST_FILE),
            "---\nname: my-skill\ndescription: Test\n---\nBody",
        )
        .unwrap();

        let target_dir = tmp.path().join("exports");
        export_skill_with_symlink(&source_dir, &target_dir)
            .await
            .unwrap();

        let link = target_dir.join("my-skill");
        assert!(link.is_symlink());
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    fn make_test_paths(base: &Path) -> SkillPaths {
        // Hand out an empty on-disk builtin-skills dir. Tests that need
        // specific fixtures seed it via `create_skill_in_dir`; tests
        // that want the full real corpus use `make_embedded_paths`.
        SkillPaths {
            data_dir: base.to_path_buf(),
            user_skills_dir: base.join(SKILLS_DIR_NAME),
            cron_skills_dir: base.join(CRON_SKILLS_DIR_NAME),
            builtin_skills_dir: base.join(crate::constants::BUILTIN_SKILLS_DIR_NAME),
            builtin_rules_dir: base.join(BUILTIN_RULES_DIR_NAME),
            preset_rules_dir: base.join(PRESET_RULES_DIR_NAME),
            preset_skills_dir: base.join(PRESET_SKILLS_DIR_NAME),
            catalog_roots: Default::default(),
        }
    }

    /// Return `SkillPaths` pre-populated with the real embedded builtin
    /// skills corpus materialized to disk. Use this for tests that
    /// previously relied on the embedded-corpus fallback.
    async fn make_embedded_paths(base: &Path) -> SkillPaths {
        crate::startup_materialize::materialize_embedded_builtin_skills(
            base,
            &BUILTIN_SKILLS,
            "test-version",
        )
        .await
        .expect("failed to materialize embedded corpus for test");
        make_test_paths(base)
    }

    /// Return a `SkillPaths` rooted at `base` with an on-disk
    /// `builtin_skills_dir`, so tests can seed fixtures in that dir.
    fn make_disk_builtin_paths(base: &Path) -> SkillPaths {
        make_test_paths(base)
    }

    fn disk_builtin_dir(paths: &SkillPaths) -> &Path {
        &paths.builtin_skills_dir
    }

    fn create_skill_in_dir(base: &Path, name: &str, description: &str) {
        let dir = base.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(SKILL_MANIFEST_FILE),
            format!("---\nname: {name}\ndescription: {description}\n---\nBody content for {name}."),
        )
        .unwrap();
    }

    fn write_test_zip(path: &Path, entries: &[(&str, &str)]) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();

        for (name, content) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }

        zip.finish().unwrap();
    }

    // -----------------------------------------------------------------------
    // Embedded corpus
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn embedded_lists_auto_inject_from_corpus() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let autos = list_builtin_auto_skills(&paths).await.unwrap();
        assert!(
            autos.len() >= 3,
            "expected ≥3 auto-inject entries, got {}",
            autos.len()
        );
        assert!(
            !autos.iter().any(|item| item.name == "officecli"),
            "officecli must remain an opt-in builtin skill"
        );
        for item in &autos {
            assert!(
                item.location.starts_with("auto-inject/"),
                "location must start with auto-inject/, got {}",
                item.location
            );
            assert!(item.location.ends_with("/SKILL.md"));
            assert!(!item.description.is_empty());
        }
    }

    #[tokio::test]
    async fn embedded_reads_builtin_skill_content() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let content = read_builtin_skill(&paths, "auto-inject/cron/SKILL.md")
            .await
            .unwrap();
        assert!(!content.is_empty(), "embedded cron SKILL.md is empty");
        assert!(
            content.trim_start().starts_with("---"),
            "expected frontmatter, got: {}",
            content.chars().take(80).collect::<String>()
        );
    }

    #[tokio::test]
    async fn embedded_rejects_path_traversal() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let result = read_builtin_skill(&paths, "../etc/passwd").await;
        assert!(matches!(result, Err(ExtensionError::PathTraversal(_))));

        let result = read_builtin_skill(&paths, "auto-inject/../../secret").await;
        assert!(matches!(result, Err(ExtensionError::PathTraversal(_))));
    }

    #[tokio::test]
    async fn embedded_handles_missing_file() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let content = read_builtin_skill(&paths, "nonexistent/SKILL.md")
            .await
            .unwrap();
        assert!(content.is_empty());
    }

    #[tokio::test]
    async fn disk_override_reads_from_disk_not_embedded() {
        let tmp = TempDir::new().unwrap();
        let paths = make_disk_builtin_paths(tmp.path());
        let builtin_dir = disk_builtin_dir(&paths).to_path_buf();
        let auto_dir = builtin_dir.join(BUILTIN_AUTO_SKILLS_SUBDIR);
        create_skill_in_dir(&auto_dir, "fixture-only", "Fixture-only skill");

        let autos = list_builtin_auto_skills(&paths).await.unwrap();
        let names: Vec<&str> = autos.iter().map(|s| s.name.as_str()).collect();
        assert!(
            names.contains(&"fixture-only"),
            "disk override should reflect seeded skill; got {names:?}"
        );
        // Embedded skills (e.g. `cron`) must NOT leak into the disk view.
        assert!(
            !names.contains(&"cron"),
            "disk override must not include embedded skills"
        );
    }

    #[tokio::test]
    async fn list_skills_builtin_has_relative_location_from_embedded() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let skills = list_available_skills(&paths).await.unwrap();
        let builtins: Vec<_> = skills
            .iter()
            .filter(|s| s.source == SkillSource::Builtin)
            .collect();
        assert!(!builtins.is_empty(), "no builtin skills listed");
        for s in &builtins {
            let rel = s
                .relative_location
                .as_deref()
                .expect("builtin must have relative_location");
            assert!(
                rel.ends_with("/SKILL.md"),
                "relative_location must end in /SKILL.md, got {rel}"
            );
            assert!(
                s.location
                    .contains(crate::constants::BUILTIN_SKILLS_DIR_NAME),
                "builtin location must live under the view dir, got {}",
                s.location
            );
            // Lazy materialization wrote SKILL.md to disk.
            assert!(
                std::path::Path::new(&s.location).exists(),
                "materialized view missing: {}",
                s.location
            );
        }

        let officecli = builtins
            .iter()
            .find(|skill| skill.name == "officecli")
            .expect("officecli builtin skill listed");
        assert_eq!(
            officecli.relative_location.as_deref(),
            Some("officecli/SKILL.md")
        );
    }

    // -----------------------------------------------------------------------
    // Materialize (symlink contract)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn materialize_empty_list_returns_empty() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let list = materialize_skills_for_agent(&paths, "conv-empty", &[])
            .await
            .unwrap();
        assert!(list.is_empty());
        // No per-conversation dir should be created.
        assert!(!paths.data_dir.join("agent-skills").exists());
        assert!(!paths.data_dir.join("conversations").exists());
    }

    #[tokio::test]
    async fn materialize_resolves_auto_inject_skill_by_name() {
        // Auto-inject skills are resolved only when the caller names
        // them explicitly (see `ConversationService::create` snapshot).
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let resolved = materialize_skills_for_agent(&paths, "conv-named", &["cron".to_owned()])
            .await
            .unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].name, "cron");
        // source_path points at the real on-disk auto-inject directory.
        let expected = paths
            .builtin_skills_dir
            .join(BUILTIN_AUTO_SKILLS_SUBDIR)
            .join("cron");
        assert_eq!(resolved[0].source_path, expected);
        assert!(resolved[0].source_path.is_dir());
        assert!(resolved[0].source_path.join(SKILL_MANIFEST_FILE).exists());
    }

    #[tokio::test]
    async fn materialize_resolves_opt_in_top_level_skill() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let resolved = materialize_skills_for_agent(
            &paths,
            "conv-opt",
            &["planning-with-files".to_owned()],
        )
        .await
        .unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].name, "planning-with-files");
        let expected = paths.builtin_skills_dir.join("planning-with-files");
        assert_eq!(resolved[0].source_path, expected);
    }

    #[tokio::test]
    async fn materialize_resolves_user_skill() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;
        create_skill_in_dir(&paths.user_skills_dir, "my-custom", "A user skill");

        let resolved = materialize_skills_for_agent(&paths, "conv-user", &["my-custom".to_owned()])
            .await
            .unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(
            resolved[0].source_path,
            paths.user_skills_dir.join("my-custom")
        );
    }

    #[tokio::test]
    async fn materialize_user_skill_overrides_same_name_builtin() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;
        create_skill_in_dir(
            &paths.user_skills_dir,
            "planning-with-files",
            "User override",
        );

        let resolved = materialize_skills_for_agent(
            &paths,
            "conv-user-override",
            &["planning-with-files".to_owned()],
        )
        .await
        .unwrap();

        assert_eq!(resolved.len(), 1);
        assert_eq!(
            resolved[0].source_path,
            paths.user_skills_dir.join("planning-with-files")
        );
    }

    #[tokio::test]
    async fn materialize_silently_skips_unknown_skill() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let resolved =
            materialize_skills_for_agent(&paths, "conv-missing", &["no-such-skill".to_owned()])
                .await
                .unwrap();
        assert!(resolved.is_empty());
    }

    #[tokio::test]
    async fn materialize_skips_invalid_names_but_keeps_valid_ones() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let resolved = materialize_skills_for_agent(
            &paths,
            "conv-mixed",
            &[
                "".to_owned(),
                "../evil".to_owned(),
                "foo/bar".to_owned(),
                "cron".to_owned(),
            ],
        )
        .await
        .unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].name, "cron");
    }

    #[tokio::test]
    async fn materialize_returns_sorted_list_with_source_paths() {
        // Deterministic ordering — callers rely on it for stable symlink
        // layouts and for easier debugging / snapshot tests.
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let resolved = materialize_skills_for_agent(
            &paths,
            "conv-sorted",
            &["planning-with-files".to_owned(), "cron".to_owned()],
        )
        .await
        .unwrap();
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0].name, "cron");
        assert_eq!(resolved[1].name, "planning-with-files");
        for entry in &resolved {
            assert!(entry.source_path.is_absolute());
            assert!(entry.source_path.is_dir());
        }
    }

    #[tokio::test]
    async fn materialize_rejects_bad_conversation_id() {
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let err = materialize_skills_for_agent(&paths, "../evil", &[])
            .await
            .unwrap_err();
        assert!(matches!(err, ExtensionError::PathTraversal(_)));
    }

    #[tokio::test]
    async fn materialize_does_not_touch_disk_beyond_reads() {
        // Guardrail: the symlink contract forbids any per-conversation
        // directory on disk. Verify the function only reads the sources
        // and never writes.
        let tmp = TempDir::new().unwrap();
        let paths = make_embedded_paths(tmp.path()).await;

        let _ = materialize_skills_for_agent(&paths, "conv-pure", &["cron".to_owned()])
            .await
            .unwrap();
        assert!(!paths.data_dir.join("agent-skills").exists());
        assert!(!paths.data_dir.join("conversations").exists());
    }

    // -----------------------------------------------------------------------
    // Windows symlink → copy_dir_recursive fallback
    // -----------------------------------------------------------------------

    /// When the platform symlink primitive fails (mirrors Windows
    /// `os error 1314 ERROR_PRIVILEGE_NOT_HELD`), `link_workspace_skills`
    /// must materialize the skill via `copy_dir_recursive` instead so the
    /// CLI agent can still discover it. Forced via `ForceFailureGuard`
    /// on Linux/macOS CI where symlinking would otherwise succeed.
    #[tokio::test]
    #[serial]
    async fn link_workspace_skills_falls_back_to_copy_when_symlink_fails() {
        let tmp = TempDir::new().unwrap();
        let workspace = tmp.path().join("workspace");
        let source_root = tmp.path().join("sources");

        // Seed a fake skill source directory with a SKILL.md and a
        // nested file so we can verify the copy is recursive.
        let skill_source = source_root.join("my-skill");
        std::fs::create_dir_all(skill_source.join("nested")).unwrap();
        std::fs::write(
            skill_source.join(SKILL_MANIFEST_FILE),
            "---\nname: my-skill\ndescription: test\n---\nbody",
        )
        .unwrap();
        std::fs::write(skill_source.join("nested").join("data.txt"), "payload").unwrap();

        let resolved = vec![ResolvedAgentSkill {
            name: "my-skill".to_owned(),
            source_path: skill_source.clone(),
        }];

        // Force the symlink primitive to fail for the duration of this
        // test, exercising the copy fallback branch.
        let _guard = test_overrides::ForceFailureGuard::new();

        let created = link_workspace_skills(&workspace, &[".claude/skills"], &resolved)
            .await
            .expect("link_workspace_skills should succeed via copy fallback");
        assert_eq!(created, 1, "exactly one skill should be materialized");

        let target = workspace.join(".claude/skills").join("my-skill");
        assert!(target.exists(), "target directory must exist");
        // It must NOT be a symlink — fallback path uses copy_dir_recursive.
        let meta = tokio::fs::symlink_metadata(&target).await.unwrap();
        assert!(
            !meta.file_type().is_symlink(),
            "fallback must produce a real directory, not a symlink"
        );
        assert!(target.is_dir(), "target must be a directory");

        // Verify the contents were copied recursively.
        let manifest = std::fs::read_to_string(target.join(SKILL_MANIFEST_FILE)).unwrap();
        assert!(manifest.contains("name: my-skill"));
        let nested = std::fs::read_to_string(target.join("nested").join("data.txt")).unwrap();
        assert_eq!(nested, "payload");
    }

    /// Windows-only: directory linking must go through an NTFS junction
    /// (created by the `junction` crate) rather than `symlink_dir`, so
    /// the link works for users without Developer Mode. We assert the
    /// resulting path is a reparse point (junction is reported as a
    /// symlink by `symlink_metadata().file_type().is_symlink()`) and
    /// that the source contents are reachable through the link.
    ///
    /// The test is skipped on non-Windows platforms.
    #[cfg(target_os = "windows")]
    #[tokio::test]
    #[serial]
    async fn link_workspace_skills_uses_junction_on_windows() {
        let tmp = TempDir::new().unwrap();
        let workspace = tmp.path().join("workspace");
        let source_root = tmp.path().join("sources");

        let skill_source = source_root.join("my-skill");
        std::fs::create_dir_all(skill_source.join("nested")).unwrap();
        std::fs::write(
            skill_source.join(SKILL_MANIFEST_FILE),
            "---\nname: my-skill\ndescription: test\n---\nbody",
        )
        .unwrap();
        std::fs::write(skill_source.join("nested").join("data.txt"), "payload").unwrap();

        let resolved = vec![ResolvedAgentSkill {
            name: "my-skill".to_owned(),
            source_path: skill_source.clone(),
        }];

        let created = link_workspace_skills(&workspace, &[".claude/skills"], &resolved)
            .await
            .expect("link_workspace_skills should succeed via junction");
        assert_eq!(created, 1, "exactly one skill should be materialized");

        let target = workspace.join(".claude/skills").join("my-skill");
        assert!(target.exists(), "target path must exist");

        // Junctions are reparse points; `symlink_metadata` reports them
        // as symlinks on Windows. The directory copy fallback would
        // produce a real directory (is_symlink() == false).
        let meta = std::fs::symlink_metadata(&target).unwrap();
        assert!(
            meta.file_type().is_symlink(),
            "Windows directory link must be a junction (reparse point), \
             not a copied directory"
        );

        // Reading through the link must surface the source contents.
        let manifest = std::fs::read_to_string(target.join(SKILL_MANIFEST_FILE)).unwrap();
        assert!(manifest.contains("name: my-skill"));
        let nested = std::fs::read_to_string(target.join("nested").join("data.txt")).unwrap();
        assert_eq!(nested, "payload");
    }
}
