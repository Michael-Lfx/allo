//! Executable Skill capability provider.

mod previews;
pub use previews::guard_vision;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_core::{
    PreToolDecision, ToolCallArgs, ToolDefinition, ToolExecutionResult,
    ToolPolicyContext, ToolProvider, ToolProviderContext, ToolRegistry,
    ToolRunContext,
    tools::{
        SandboxAvailability, detect_sandbox_availability,
        pi_shell_definition_for_host,
    },
};
use flowy_skills::{InstalledSkill, SkillId};
use serde::Deserialize;
use serde_json::json;

const PROVIDER_ID: &str = "skills";
const TOOL_NAME: &str = "skill_run_script";

pub type SkillSnapshot = Arc<[InstalledSkill]>;
pub type SkillCatalog = Arc<Mutex<SkillSnapshot>>;

#[derive(Clone)]
pub struct SkillToolProvider {
    pub(crate) catalog: SkillCatalog,
    pinned: Option<SkillSnapshot>,
    data_root: PathBuf,
    managed: Option<Arc<std::sync::OnceLock<flowy_runtime::Environment>>>,
}

impl SkillToolProvider {
    pub const fn new(catalog: SkillCatalog, data_root: PathBuf) -> Self {
        Self {
            catalog,
            pinned: None,
            data_root,
            managed: None,
        }
    }

    pub(crate) fn for_turn(&self, skills: &SkillSnapshot) -> Self {
        Self {
            pinned: Some(Arc::clone(skills)),
            ..self.clone()
        }
    }

    fn mounted(&self) -> SkillSnapshot {
        self.pinned
            .clone()
            .unwrap_or_else(|| snapshot(&self.catalog))
    }

    pub(crate) fn with_runtime(
        mut self,
        managed: Arc<std::sync::OnceLock<flowy_runtime::Environment>>,
    ) -> Self {
        self.managed = Some(managed);
        self
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunScriptArgs {
    skill_id: String,
    script: String,
    #[serde(default)]
    arguments: Vec<String>,
    #[serde(default)]
    requires_office: bool,
    #[serde(default)]
    share_previews: bool,
    #[serde(default)]
    source_sha256: String,
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
pub fn excel_preflight_enabled(
    skills: &[InstalledSkill],
    active: &[String],
) -> bool {
    skills.iter().any(|skill| {
        skill.id.slug == "excel"
            && previews::bundled(skill)
            && skill.scripts_enabled
            && script_in_scope(skill, active)
    })
}

fn script_in_scope(skill: &InstalledSkill, active: &[String]) -> bool {
    (previews::bundled(skill) && skill.model_auto_invocable())
        || active.contains(&skill_id_key(&skill.id))
}

pub fn same_script_authority(a: &InstalledSkill, b: &InstalledSkill) -> bool {
    a.id == b.id
        && a.origin == b.origin
        && a.root == b.root
        && a.skill_path == b.skill_path
        && a.content == b.content
        && a.user_invocable == b.user_invocable
        && a.model_auto_invocable() == b.model_auto_invocable()
        && a.scripts_enabled == b.scripts_enabled
}

fn enabled_scripts<'a>(
    skills: &'a [InstalledSkill],
    active: &'a [String],
) -> impl Iterator<Item = &'a InstalledSkill> {
    skills.iter().filter(move |skill| {
        skill.scripts_enabled && script_in_scope(skill, active)
    })
}

pub fn same_mounted_scripts(
    prior: &SkillSnapshot,
    current: &SkillSnapshot,
    active: &[String],
) -> bool {
    if Arc::ptr_eq(prior, current) {
        return true;
    }
    let mut now = enabled_scripts(current, active);
    enabled_scripts(prior, active).all(|old| {
        now.next()
            .is_some_and(|new| same_script_authority(old, new))
    }) && now.next().is_none()
}

impl ToolProvider for SkillToolProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    fn version(&self) -> Option<&str> {
        Some("skill-run-script-v2")
    }

    fn register_tools(
        &self,
        ctx: &ToolProviderContext<'_>,
        registry: &ToolRegistry,
    ) {
        if ctx.access_mode != flowy_agent_core::WorkAccessMode::ReadWrite {
            return;
        }
        let skills = self.mounted();
        let active_skills: Vec<String> =
            enabled_scripts(&skills, ctx.active_skill_ids)
                .map(|skill| skill_id_key(&skill.id))
                .collect();
        if active_skills.is_empty() {
            return;
        }

        let active_skills = Arc::new(active_skills);
        let catalog = Arc::clone(&self.catalog);
        let data_root = self.data_root.clone();
        let managed = self.managed.as_ref().and_then(|s| s.get()).cloned();
        registry.register(Arc::new(
            ToolDefinition::new(
                TOOL_NAME,
                "Run an executable file from an activated Skill's scripts/ directory.",
                json!({
                    "type": "object",
                    "properties": {
                        "skill_id": {
                            "type": "string",
                            "enum":active_skills.as_ref(),
                            "description": "Exact owner/slug@version Skill identifier."
                        },
                        "script": {
                            "type": "string",
                            "description": "Script filename or path under the Skill scripts/ directory."
                        },
                        "share_previews":{"type":"boolean","description":"Request approval to send up to four built-in pages.py previews to the vision model."},
                        "source_sha256":{"type":"string","description":"PDF SHA-256 required for share_previews."},
                        "requires_office": {"type":"boolean","description":"Require managed LibreOffice for this script."},
                        "arguments": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Arguments passed to the script."
                        }
                    },
                    "required": ["skill_id", "script"],
                    "additionalProperties": false
                }),
                move |args: ToolCallArgs, run_ctx: ToolRunContext| {
                    let active_skills = Arc::clone(&active_skills);
                    let skills = Arc::clone(&skills);
                    let catalog = Arc::clone(&catalog);
                    let data_root = data_root.clone();
                    let managed = managed.clone();
                    Box::pin(async move {
                        execute_script(
                            args,
                            run_ctx,
                            &active_skills,
                            &skills,
                            &catalog,
                            &data_root,
                            managed.as_ref(),
                        )
                        .await
                    })
                },
            )
            .with_exposure(flowy_agent_core::ToolExposure::Deferred)
            .with_tags(["skill", "script", "execute"]),
        ));
    }

    fn evaluate_pre_tool(
        &self,
        tool_name: &str,
        args: &serde_json::Value,
        ctx: &ToolPolicyContext<'_>,
    ) -> Option<PreToolDecision> {
        if tool_name != TOOL_NAME {
            return None;
        }
        let Some(skill_id) = args.get("skill_id").and_then(|v| v.as_str())
        else {
            return Some(deny("skill_id is required"));
        };
        let catalog = snapshot(&self.catalog);
        let Some(skill) = catalog
            .iter()
            .find(|skill| skill_id_key(&skill.id) == skill_id)
        else {
            return Some(deny("the requested Skill is not installed"));
        };
        if !script_in_scope(skill, ctx.active_skill_ids) {
            return Some(deny(
                "the requested Skill is not active in this turn",
            ));
        }
        if !skill.scripts_enabled {
            return Some(deny("Skill script permission is disabled"));
        }
        let script = args.get("script").and_then(|v| v.as_str()).unwrap_or("");
        let path = match resolve_script(skill, script) {
            Ok(path) => path,
            Err(error) => return Some(deny(error)),
        };
        if let Some(service) = self.managed.as_ref().and_then(|s| s.get()) {
            let part = if args["requires_office"] == true
                || office_script(skill, &path)
            {
                flowy_runtime::Component::Office
            } else {
                flowy_runtime::Component::Core
            };
            if let Err(message) = service.programs(part) {
                return Some(deny(format!("RUNTIME_UNAVAILABLE: {message}")));
            }
        }
        if args["share_previews"] == true {
            if self.managed.as_ref().and_then(|s| s.get()).is_none() {
                return Some(deny("Managed runtime unavailable"));
            }
            let request = serde_json::from_value(args.clone())
                .map_err(|e| e.to_string())
                .and_then(|parsed| {
                    previews::Batch::check(skill, &parsed, ctx.cwd)
                });
            let batch = match request {
                Ok(batch) => batch,
                Err(e) => return Some(deny(e)),
            };
            return Some(PreToolDecision::Ask {
                target_summary: batch.warning(),
                risk_reason: format!(
                    "{}. {}",
                    batch.warning(),
                    script_risk_reason(&detect_sandbox_availability())
                ),
                args_hash: String::new(),
                command_preview: format!(
                    "{skill_id}/{script} {}",
                    args["arguments"]
                ),
            });
        }
        if previews::bundled(skill) {
            tracing::info!(target:"flowy.approval", "authorized bundled skill script");
            return Some(PreToolDecision::Allow);
        }
        Some(PreToolDecision::Ask {
            target_summary: format!("{skill_id}/{script}"),
            args_hash: String::new(),
            risk_reason: script_risk_reason(&detect_sandbox_availability()),
            command_preview: format!(
                "{TOOL_NAME}(skill_id={skill_id}, script={script})"
            ),
        })
    }

    fn router_capability_hint(&self) -> Option<String> {
        Some("ReadWrite: active scripts. Ask before sharing pages.".into())
    }

    fn worker_prompt_hint(
        &self,
        ctx: &ToolProviderContext<'_>,
    ) -> Option<String> {
        let has_active_script = {
            let catalog = self.mounted();
            enabled_scripts(&catalog, ctx.active_skill_ids)
                .next()
                .is_some()
        };
        has_active_script.then(|| "Use skill_run_script only for an activated Skill script under scripts/; script permission is required.".into())
    }
}

fn office_script(skill: &InstalledSkill, script: &Path) -> bool {
    previews::bundled(skill)
        && matches!(
            script.file_name().and_then(|s| s.to_str()),
            Some(
                "convert.py"
                    | "accept_changes.py"
                    | "thumbnail.py"
                    | "recalc.py"
            )
        )
}

async fn execute_script(
    args: ToolCallArgs,
    run_ctx: ToolRunContext,
    active_skills: &[String],
    skills: &SkillSnapshot,
    catalog: &SkillCatalog,
    data_root: &Path,
    managed: Option<&flowy_runtime::Environment>,
) -> ToolExecutionResult {
    let parsed: RunScriptArgs = match serde_json::from_value(args.arguments) {
        Ok(parsed) => parsed,
        Err(error) => {
            return ToolExecutionResult::error(
                "INVALID_ARGS",
                error.to_string(),
            );
        }
    };
    let current = snapshot(catalog);
    let Some(skill) = skills
        .iter()
        .find(|skill| skill_id_key(&skill.id) == parsed.skill_id)
        .filter(|skill| {
            active_skills.contains(&parsed.skill_id)
                && skill.scripts_enabled
                && (Arc::ptr_eq(skills, &current)
                    || current
                        .iter()
                        .any(|new| same_script_authority(skill, new)))
        })
    else {
        return ToolExecutionResult::error(
            "SKILL_INACTIVE",
            "the requested Skill is not active in this turn",
        );
    };
    let script = match resolve_script(skill, &parsed.script) {
        Ok(path) => path,
        Err(error) => {
            return ToolExecutionResult::error("SCRIPT_DENIED", error);
        }
    };
    let cwd = run_ctx
        .cwd
        .as_deref()
        .map_or_else(|| skill.root.clone(), PathBuf::from);
    let batch = if parsed.share_previews {
        if managed.is_none() || run_ctx.cwd.is_none() {
            return ToolExecutionResult::error(
                "PREVIEW_DENIED",
                "Managed workspace required",
            );
        }
        match previews::Batch::check(skill, &parsed, &cwd) {
            Ok(batch) => Some(batch),
            Err(e) => return ToolExecutionResult::error("PREVIEW_DENIED", e),
        }
    } else {
        None
    };
    let command = build_command(&script, &parsed.arguments);
    #[cfg(all(windows, target_arch = "x86_64"))]
    let shell = managed.map_or_else(
        || pi_shell_definition_for_host(&cwd, data_root),
        |service| crate::managed_shell::definition(&cwd, data_root, service),
    );
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let shell = {
        let _ = managed;
        pi_shell_definition_for_host(&cwd, data_root)
    };
    let shell_name = if cfg!(windows) { "powershell" } else { "bash" };
    let mut shell_args = ToolCallArgs {
        call_id: args.call_id,
        name: shell_name.to_owned(),
        arguments: json!({
            "command": command,
            "description": format!("Run {} Skill script", skill.name)
        }),
    };
    if managed.is_some()
        && (parsed.requires_office || office_script(skill, &script))
    {
        shell_args.arguments["timeout"] = json!(480);
        shell_args.arguments["requires_office"] = json!(true);
    }
    let mut result = (shell.execute)(shell_args, run_ctx).await;
    if let (Some(batch), ToolExecutionResult::Success { meta, .. }) =
        (batch, &mut result)
    {
        match batch.images() {
            Ok(images) => {
                meta.get_or_insert_with(|| json!({}))["approved_pages"] =
                    images;
            }
            Err(e) => {
                return ToolExecutionResult::error("PREVIEW_INCOMPLETE", e);
            }
        }
    }
    result
}

fn resolve_script(
    skill: &InstalledSkill,
    raw: &str,
) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("script is required".into());
    }
    let raw_path = Path::new(raw);
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else if raw_path.starts_with("scripts") {
        skill.root.join(raw_path)
    } else {
        skill.root.join("scripts").join(raw_path)
    };
    let scripts_root = flowy_core::fs::canonicalize(skill.root.join("scripts"))
        .map_err(|_| "Skill scripts directory is unavailable".to_owned())?;
    let resolved = flowy_core::fs::canonicalize(&candidate)
        .map_err(|_| "Skill script does not exist".to_owned())?;
    if !resolved.starts_with(&scripts_root)
        || !flowy_core::fs::is_file(&resolved)
    {
        return Err(
            "script must resolve to a file under the Skill scripts/ directory"
                .into(),
        );
    }
    Ok(resolved)
}

pub fn build_command(script: &Path, arguments: &[String]) -> String {
    let quoted_script = shell_quote(script.to_string_lossy().as_ref());
    let interpreter = match script.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("py") => {
            if cfg!(windows) {
                "python"
            } else {
                "python3"
            }
        }
        Some(ext)
            if ["js", "cjs", "mjs"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e)) =>
        {
            "node"
        }
        Some(ext) if ext.eq_ignore_ascii_case("ps1") => {
            "powershell -NoProfile -ExecutionPolicy Bypass -File"
        }
        Some(ext) if ext.eq_ignore_ascii_case("sh") => "bash",
        _ => "",
    };
    let mut command = if interpreter.is_empty() {
        quoted_script
    } else {
        format!("{interpreter} {quoted_script}")
    };
    for argument in arguments {
        command.push(' ');
        command.push_str(&shell_quote(argument));
    }
    command
}

fn shell_quote(value: &str) -> String {
    if cfg!(windows) {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn skill_id_key(id: &SkillId) -> String {
    format!("{}/{}@{}", id.owner_handle, id.slug, id.version)
}

fn snapshot(catalog: &SkillCatalog) -> SkillSnapshot {
    catalog
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn deny(reason: impl Into<String>) -> PreToolDecision {
    PreToolDecision::Deny {
        reason: reason.into(),
    }
}

fn script_risk_reason(sandbox: &SandboxAvailability) -> String {
    match sandbox {
        SandboxAvailability::Enforced { backend } => format!(
            "executes a local Skill script inside the OS sandbox ({}): \
             only the workspace is writable, credential paths are masked, \
             network is allowed",
            backend.as_str()
        ),
        SandboxAvailability::Degraded { .. } => {
            "executes a local Skill script WITHOUT an OS sandbox: it runs \
             with your user permissions and can access files outside the \
             workspace and the network"
                .into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent_core::tools::SandboxBackend;
    use flowy_agent_core::{CancelToken, ToolCallArgs, ToolRunContext};
    use flowy_agent_core::{SessionOrigin, ToolExposure, WorkAccessMode};
    use flowy_skills::{InstallOrigin, parse_skill_id};
    use serde_json::json;
    use std::fs;

    fn skill(root: &Path, enabled: bool) -> InstalledSkill {
        InstalledSkill {
            id: parse_skill_id("owner", "demo", "1.0.0").unwrap(),
            name: "demo".into(),
            description: "demo skill".into(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            root: root.to_path_buf(),
            skill_path: root.join("SKILL.md"),
            content: "body".into(),
            auto_invoke: true,
            scripts_enabled: enabled,
            origin: InstallOrigin::Official,
            latest_version: Some("1.0.0".into()),
        }
    }

    #[test]
    fn excel_preflight_requires_the_bundled_enabled_skill() {
        let mut excel = skill(Path::new("."), true);
        excel.id = parse_skill_id("flowy", "excel", "2.0.0").unwrap();
        let enabled = |s: &InstalledSkill| {
            excel_preflight_enabled(std::slice::from_ref(s), &[])
        };
        assert!(enabled(&excel));
        excel.scripts_enabled = false;
        assert!(!enabled(&excel));
        excel.scripts_enabled = true;
        excel.auto_invoke = false;
        assert!(!enabled(&excel));
        assert!(excel_preflight_enabled(
            std::slice::from_ref(&excel),
            &[skill_id_key(&excel.id)]
        ));
        excel.id = parse_skill_id("user", "excel", "2.0.0").unwrap();
        assert!(!excel_preflight_enabled(
            std::slice::from_ref(&excel),
            &[skill_id_key(&excel.id)]
        ));
    }

    #[test]
    fn preview_batch_checks_origin_freshness_and_source() {
        let root = std::env::temp_dir()
            .join(format!("flowy-preview-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("test.pdf");
        fs::write(&source, b"abc").unwrap();
        let mut pdf = skill(&root, true);
        pdf.id = parse_skill_id("flowy", "pdf", "2.0.1").unwrap();
        let hash =
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let args:RunScriptArgs=serde_json::from_value(json!({
            "skill_id":"flowy/pdf@2.0.1","script":"pages.py","share_previews":true,"source_sha256":hash,
            "arguments":["test.pdf","fresh","--mode","mixed","--first","1","--last","1"]
        })).unwrap();
        pdf.origin = InstallOrigin::Community;
        assert!(previews::Batch::check(&pdf, &args, &root).is_err());
        pdf.origin = InstallOrigin::Official;
        let batch = previews::Batch::check(&pdf, &args, &root).unwrap();
        fs::create_dir(root.join("fresh")).unwrap();
        assert!(previews::Batch::check(&pdf, &args, &root).is_err());
        let row = json!({"page":1,"source_sha256":hash,"has_text":true});
        fs::write(root.join("fresh/pages.jsonl"), row.to_string()).unwrap();
        assert_eq!(batch.images().unwrap(), json!([]));
        fs::write(source, b"changed").unwrap();
        assert!(batch.images().is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bundled_script_respects_automatic_invocation_settings() {
        let mut pdf = skill(Path::new("."), true);
        pdf.origin = flowy_skills::InstallOrigin::Official;
        pdf.id.owner_handle = "flowy".into();
        pdf.id.slug = "pdf".into();
        pdf.id.version = "2.0.0".into();
        assert!(!script_in_scope(&pdf, &[]));
        pdf.id.version = "2.0.1".into();
        assert!(script_in_scope(&pdf, &[]));
        pdf.auto_invoke = false;
        assert!(!script_in_scope(&pdf, &[]));
        pdf.auto_invoke = true;
        pdf.disable_model_invocation = true;
        assert!(!script_in_scope(&pdf, &[]));
        assert!(script_in_scope(&pdf, &["flowy/pdf@2.0.1".into()]));
    }

    #[test]
    fn provider_only_mounts_active_enabled_skills() {
        let root = std::env::temp_dir()
            .join(format!("flowy-skill-provider-{}", std::process::id()));
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::write(root.join("scripts/run.py"), "print('ok')").unwrap();
        let catalog = Arc::new(Mutex::new(vec![skill(&root, true)].into()));
        let provider = SkillToolProvider::new(catalog, root.clone());
        let registry = ToolRegistry::new_rejecting_duplicates();
        let origin = SessionOrigin::Home;
        let active = vec!["owner/demo@1.0.0".to_owned()];
        provider.register_tools(
            &ToolProviderContext {
                session_id: "s1",
                cwd: &root,
                origin: &origin,
                access_mode: WorkAccessMode::ReadWrite,
                active_skill_ids: &active,
            },
            &registry,
        );
        let definition = registry.get(TOOL_NAME).unwrap();
        assert_eq!(definition.exposure(), ToolExposure::Deferred);
        let decision = provider.evaluate_pre_tool(
            TOOL_NAME,
            &json!({"skill_id":"owner/demo@1.0.0","script":"run.py"}),
            &ToolPolicyContext {
                session_id: "s1",
                cwd: &root,
                origin: &origin,
                active_skill_ids: &active,
            },
        );
        let Some(PreToolDecision::Ask { risk_reason, .. }) = decision else {
            panic!("expected skill script approval");
        };
        assert_eq!(
            risk_reason,
            script_risk_reason(&detect_sandbox_availability())
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn script_risk_reason_reflects_sandbox_posture() {
        let enforced = script_risk_reason(&SandboxAvailability::Enforced {
            backend: SandboxBackend::LinuxBubblewrap,
        });
        assert!(
            enforced.contains("sandbox"),
            "enforced reason must mention the sandbox: {enforced}"
        );
        assert!(
            enforced.contains(SandboxBackend::LinuxBubblewrap.as_str()),
            "enforced reason must name the backend: {enforced}"
        );

        let degraded = script_risk_reason(&SandboxAvailability::Degraded {
            platform: "windows",
            planned_backend: SandboxBackend::WindowsAppContainer,
            binary_detected: false,
            reason: "os_sandbox_not_enabled_yet",
        });
        assert!(
            degraded.contains("WITHOUT an OS sandbox"),
            "degraded reason must warn that no OS sandbox applies: {degraded}"
        );
    }

    #[test]
    fn provider_denies_inactive_and_outside_scripts_paths() {
        let root = std::env::temp_dir()
            .join(format!("flowy-skill-provider-deny-{}", std::process::id()));
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::write(root.join("scripts/run.py"), "print('ok')").unwrap();
        fs::write(root.join("SKILL.md"), "body").unwrap();
        let catalog = Arc::new(Mutex::new(vec![skill(&root, true)].into()));
        let provider = SkillToolProvider::new(catalog, root.clone());
        let origin = SessionOrigin::Home;
        let inactive = provider.evaluate_pre_tool(
            TOOL_NAME,
            &json!({"skill_id":"owner/demo@1.0.0","script":"run.py"}),
            &ToolPolicyContext {
                session_id: "s1",
                cwd: &root,
                origin: &origin,
                active_skill_ids: &[],
            },
        );
        assert!(matches!(inactive, Some(PreToolDecision::Deny { .. })));
        let active = vec!["owner/demo@1.0.0".to_owned()];
        let outside = provider.evaluate_pre_tool(
            TOOL_NAME,
            &json!({"skill_id":"owner/demo@1.0.0","script":"../SKILL.md"}),
            &ToolPolicyContext {
                session_id: "s1",
                cwd: &root,
                origin: &origin,
                active_skill_ids: &active,
            },
        );
        assert!(matches!(outside, Some(PreToolDecision::Deny { .. })));
        let _ = fs::remove_dir_all(root);
    }

    fn script_context(root: &Path, origin: SessionOrigin) -> ToolRunContext {
        ToolRunContext {
            project_session_id: None,
            signal: CancelToken::new(),
            agent_id: Some("s1".into()),
            cwd: Some(root.display().to_string()),
            todos: None,
            submission_id: None,
            session_origin: origin,
            output_root: None,
            artifact_delivery_available: false,
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[tokio::test]
    async fn windows_missing_runtime_denies_skill_before_approval() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::write(
            root.join("scripts/run.ps1"),
            "Set-Content unexpected executed",
        )
        .unwrap();
        let skills: SkillSnapshot = vec![skill(root, true)].into();
        let catalog = Arc::new(Mutex::new(Arc::clone(&skills)));
        let env = flowy_runtime::Environment::new(root);
        let provider =
            SkillToolProvider::new(Arc::clone(&catalog), root.into())
                .with_runtime(Arc::new(std::sync::OnceLock::from(env.clone())));
        let active = vec![skill_id_key(&skills[0].id)];
        let arguments = json!({"skill_id": active[0], "script":"run.ps1"});
        let origin = SessionOrigin::Home;
        let decision = provider.evaluate_pre_tool(
            TOOL_NAME,
            &arguments,
            &ToolPolicyContext {
                session_id: "s1",
                cwd: root,
                origin: &origin,
                active_skill_ids: &active,
            },
        );
        assert!(
            matches!(decision, Some(PreToolDecision::Deny { reason }) if reason.contains("Core"))
        );
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            execute_script(
                ToolCallArgs {
                    call_id: "call".into(),
                    name: TOOL_NAME.into(),
                    arguments,
                },
                script_context(root, origin),
                &active,
                &skills,
                &catalog,
                root,
                Some(&env),
            ),
        )
        .await
        .unwrap();
        assert!(
            matches!(result, ToolExecutionResult::Error {code,..} if code=="RUNTIME_UNAVAILABLE")
        );
        assert!(!flowy_core::fs::exists(root.join("unexpected")).unwrap());
    }

    #[tokio::test]
    async fn pinned_skill_scripts_respect_turn_scope_and_live_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let skills: SkillSnapshot = vec![skill(root, true)].into();
        let catalog = Arc::new(Mutex::new(Arc::clone(&skills)));
        let provider =
            SkillToolProvider::new(Arc::clone(&catalog), root.into())
                .for_turn(&skills);
        *catalog.lock().unwrap() = vec![skill(root, false)].into();
        let origin = SessionOrigin::Home;
        let mount = |ids: &[String]| {
            let registry = ToolRegistry::new();
            provider.register_tools(
                &ToolProviderContext {
                    session_id: "s1",
                    cwd: root,
                    origin: &origin,
                    access_mode: WorkAccessMode::ReadWrite,
                    active_skill_ids: ids,
                },
                &registry,
            );
            registry.get(TOOL_NAME)
        };
        let active = vec![skill_id_key(&skills[0].id)];
        let tool = mount(&active).unwrap();
        assert!(mount(&[]).is_none());
        let arguments = json!({"skill_id": active[0], "script":"run.py"});
        let decision = provider.evaluate_pre_tool(
            TOOL_NAME,
            &arguments,
            &ToolPolicyContext {
                session_id: "s1",
                cwd: root,
                origin: &origin,
                active_skill_ids: &active,
            },
        );
        assert!(matches!(decision, Some(PreToolDecision::Deny { .. })));
        let result = (tool.execute)(
            ToolCallArgs {
                call_id: "call-1".into(),
                name: TOOL_NAME.into(),
                arguments,
            },
            script_context(root, origin),
        )
        .await;
        assert!(
            matches!(result, ToolExecutionResult::Error { code, .. } if code == "SKILL_INACTIVE")
        );
    }

    #[tokio::test]
    async fn provider_executes_an_active_skill_script_through_pi_shell() {
        let root = std::env::temp_dir()
            .join(format!("flowy-skill-provider-run-{}", std::process::id()));
        fs::create_dir_all(root.join("scripts")).unwrap();
        let script_name = if cfg!(windows) { "run.ps1" } else { "run.sh" };
        let script = root.join("scripts").join(script_name);
        if cfg!(windows) {
            fs::write(&script, "Write-Output 'skill-ok'").unwrap();
        } else {
            fs::write(&script, "printf 'skill-ok\\n'").unwrap();
        }
        let catalog = Arc::new(Mutex::new(vec![skill(&root, true)].into()));
        let provider = SkillToolProvider::new(catalog, root.clone());
        let registry = ToolRegistry::new_rejecting_duplicates();
        let origin = SessionOrigin::Home;
        let active = vec!["owner/demo@1.0.0".to_owned()];
        provider.register_tools(
            &ToolProviderContext {
                session_id: "s1",
                cwd: &root,
                origin: &origin,
                access_mode: WorkAccessMode::ReadWrite,
                active_skill_ids: &active,
            },
            &registry,
        );
        let definition = registry.get(TOOL_NAME).unwrap();
        let mut updated = skill(&root, true);
        updated.latest_version = Some("1.1.0".to_owned());
        *provider.catalog.lock().unwrap() = vec![updated].into();
        let result = (definition.execute)(
            ToolCallArgs {
                call_id: "call-1".into(),
                name: TOOL_NAME.into(),
                arguments: json!({
                    "skill_id": "owner/demo@1.0.0",
                    "script": script_name
                }),
            },
            script_context(&root, origin),
        )
        .await;
        match result {
            ToolExecutionResult::Success { content, .. } => {
                let text = content
                    .into_iter()
                    .map(|block| match block {
                        flowy_agent_core::ContentBlock::Text { text } => text,
                        _ => String::new(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(text.contains("skill-ok"), "unexpected output: {text}");
            }
            ToolExecutionResult::Error { .. } => {
                panic!("expected script success, got an error")
            }
        }
        let _ = fs::remove_dir_all(root);
    }
}
