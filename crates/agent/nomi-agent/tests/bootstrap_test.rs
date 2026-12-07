use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nomi_agent::bootstrap::AgentBootstrap;
use nomi_agent::output::null_sink::NullSink;
use nomi_config::compat::ProviderCompat;
use nomi_config::config::{Config, ProviderType};
use nomi_providers::{LlmProvider, ProviderError};
use nomi_types::llm::{LlmEvent, LlmRequest};
use nomi_types::message::{StopReason, TokenUsage};
use tokio::sync::mpsc;

fn minimal_config() -> Config {
    Config {
        provider_label: "openai".into(),
        provider: ProviderType::OpenAI,
        api_key: "sk-test".into(),
        base_url: "http://localhost:0".into(),
        model: "gpt-test-model".into(),
        output_max_tokens: Some(1024),
        max_turns: Some(5),
        system_prompt: None,
        project_instructions: Default::default(),
        thinking: None,
        prompt_caching: false,
        compat: ProviderCompat::openai_defaults(),
        tools: Default::default(),
        session: Default::default(),
        compact: Default::default(),
        plan: Default::default(),
        file_cache: Default::default(),
        hooks: Default::default(),
        bedrock: None,
        vertex: None,
        mcp: Default::default(),
        logging: Default::default(),
        memory: Default::default(),
        moa: Default::default(),
    }
}

fn null_output() -> Arc<dyn nomi_agent::output::OutputSink> {
    Arc::new(NullSink)
}

struct CapturingProvider {
    systems: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl LlmProvider for CapturingProvider {
    async fn stream(
        &self,
        request: &LlmRequest,
    ) -> Result<mpsc::Receiver<LlmEvent>, ProviderError> {
        self.systems.lock().unwrap().push(request.system.clone());
        let (tx, rx) = mpsc::channel(1);
        tx.send(LlmEvent::Done {
            stop_reason: StopReason::EndTurn,
            usage: TokenUsage::default(),
        })
        .await
        .unwrap();
        Ok(rx)
    }
}

#[tokio::test]
async fn bootstrap_builds_engine() {
    let config = minimal_config();
    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .expect("bootstrap should succeed");

    assert!(!result.engine.tool_names().is_empty());
    assert!(!result.has_mcp);
    assert!(result.mcp_managers.is_empty());
}

#[tokio::test]
async fn bootstrap_registers_all_expected_tools() {
    let config = minimal_config();
    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap();

    let names = result.engine.tool_names();
    assert_eq!(
        names.iter().filter(|name| name.as_str() == "web_search").count(),
        1,
        "the model must see exactly one web_search tool"
    );

    for expected in &[
        "Read",
        "Write",
        "Edit",
        "Bash",
        "Grep",
        "Glob",
        "DirTree",
        "web_search",
        "web_extract",
        "exec_command",
        "write_stdin",
        "update_plan",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "missing built-in tool: {expected}"
        );
    }

    assert!(
        names.iter().any(|n| n == "Skill"),
        "SkillTool should be registered"
    );
    assert!(
        names.iter().any(|n| n == "nomi_delegate"),
        "embedded nomi_delegate should be registered"
    );
    assert!(
        names.iter().any(|n| n == "ToolSearch"),
        "ToolSearchTool should be registered"
    );
}

#[tokio::test]
async fn bootstrap_web_tools_gated_off_when_disabled() {
    let mut config = minimal_config();
    config.tools.web.enabled = false;
    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap();
    let names = result.engine.tool_names();
    assert!(!names.iter().any(|n| n == "web_search"));
    assert!(!names.iter().any(|n| n == "web_extract"));
}

#[tokio::test]
async fn bootstrap_disabled_search_keeps_extract_tool_only() {
    let result = AgentBootstrap::new(minimal_config(), "/tmp/test-workspace", null_output())
        .disable_web_search()
        .build()
        .await
        .unwrap();
    let names = result.engine.tool_names();
    assert!(!names.iter().any(|name| name == "web_search"));
    assert!(names.iter().any(|name| name == "web_extract"));
}

struct StaticExtractProvider;

#[async_trait]
impl flowy_web::provider::ExtractProvider for StaticExtractProvider {
    fn name(&self) -> &str {
        "static"
    }

    async fn extract(
        &self,
        _req: flowy_web::ExtractRequest,
    ) -> Result<flowy_web::ExtractedPage, flowy_web::WebError> {
        Ok(flowy_web::ExtractedPage {
            url: "https://example.com/".to_owned(),
            title: Some("Static".to_owned()),
            markdown: "static page".to_owned(),
            truncated: false,
            provider: "static".to_owned(),
            extractor: flowy_web::EXTRACTOR_READABILITY.to_owned(),
        })
    }
}

#[tokio::test]
async fn bootstrap_provided_extract_coordinator_registers_web_extract() {
    let coordinator = flowy_web::LocalExtractCoordinator::new(Arc::new(StaticExtractProvider));
    let result = AgentBootstrap::new(minimal_config(), "/tmp/test-workspace", null_output())
        .extract_coordinator(Arc::new(coordinator))
        .build()
        .await
        .unwrap();
    let names = result.engine.tool_names();
    assert!(names.iter().any(|name| name == "web_extract"));
}

#[tokio::test]
async fn bootstrap_embedded_agent_execution_is_host_composed() {
    let enabled = AgentBootstrap::new(minimal_config(), "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap()
        .engine
        .tool_names()
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();

    let result = AgentBootstrap::new(minimal_config(), "/tmp/test-workspace", null_output())
        .install_embedded_agent_execution(false)
        .build()
        .await
        .unwrap();

    let names = result
        .engine
        .tool_names()
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    assert!(
        !names.contains("nomi_delegate"),
        "host composition disabled must not register embedded AgentExecution"
    );
    assert!(
        names.contains("explore_code") && names.contains("verify_change"),
        "isolated coding tools stay available without embedded nomi_delegate"
    );
    let mut expected = enabled;
    assert!(expected.remove("nomi_delegate"));
    assert_eq!(
        names, expected,
        "host composition gate must remove only the embedded nomi_delegate surface"
    );
}

#[tokio::test]
async fn bootstrap_builtin_allowlist_restricts_tools() {
    let mut config = minimal_config();
    config.tools.builtin_allowlist = vec!["Read".into(), "Grep".into(), "Glob".into()];

    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap();

    let names = result.engine.tool_names();
    assert!(names.iter().any(|n| n == "Read"));
    assert!(names.iter().any(|n| n == "Grep"));
    assert!(names.iter().any(|n| n == "Glob"));
    for denied in &[
        "Bash",
        "Write",
        "Edit",
        "nomi_delegate",
        "Skill",
        "exec_command",
        "write_stdin",
        "update_plan",
    ] {
        assert!(
            !names.iter().any(|n| n == denied),
            "白名单外的工具必须被过滤: {denied}"
        );
    }
    let prompt = result.engine.system_prompt();
    assert!(
        !prompt.contains("# Using your tools"),
        "restricted allowlists must not inject unrestricted tool guidance"
    );
    assert!(
        !prompt.contains("with Bash"),
        "restricted allowlists must not tell the model to call Bash"
    );
}

#[tokio::test]
async fn bootstrap_builtin_allowlist_can_keep_native_exec_pair() {
    let mut config = minimal_config();
    config.tools.builtin_allowlist = vec!["exec_command".into(), "write_stdin".into()];

    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap();
    let names = result.engine.tool_names();

    assert!(names.iter().any(|name| name == "exec_command"));
    assert!(names.iter().any(|name| name == "write_stdin"));
    assert!(!names.iter().any(|name| name == "Bash"));
}

#[tokio::test]
async fn bootstrap_plan_tools_when_enabled() {
    let mut config = minimal_config();
    config.plan.enabled = true;

    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap();

    let names = result.engine.tool_names();
    assert!(
        names.iter().any(|n| n == "EnterPlanMode"),
        "EnterPlanMode should be registered when plan.enabled"
    );
    assert!(
        names.iter().any(|n| n == "ExitPlanMode"),
        "ExitPlanMode should be registered when plan.enabled"
    );
}

#[tokio::test]
async fn bootstrap_no_plan_tools_when_disabled() {
    let mut config = minimal_config();
    config.plan.enabled = false;

    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap();

    let names = result.engine.tool_names();
    assert!(
        !names.iter().any(|n| n == "EnterPlanMode"),
        "EnterPlanMode should NOT be registered when plan.disabled"
    );
}

#[tokio::test]
async fn bootstrap_no_mcp_when_no_servers() {
    let config = minimal_config();
    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap();

    assert!(!result.has_mcp);
    assert!(result.mcp_managers.is_empty());
}

#[tokio::test]
async fn bootstrap_with_custom_system_prompt() {
    let mut config = minimal_config();
    config.system_prompt = Some("You are a pirate assistant.".into());

    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .build()
        .await
        .unwrap();
    let prompt = result.engine.system_prompt();
    assert!(prompt.contains("You are a pirate assistant."));
    assert!(
        prompt.contains("# Using your tools"),
        "unrestricted sessions must keep generic tool guidance"
    );
}

#[tokio::test]
async fn bootstrap_with_agents_md_in_workspace() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    std::fs::create_dir(root.join(".git")).unwrap();
    std::fs::write(root.join("AGENTS.md"), "ROOT_RULE_AT_STARTUP").unwrap();
    let workspace = root.join("crates/agent");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("TEAM_GUIDE.md"), "LEAF_RULE_AT_STARTUP").unwrap();

    let mut config = minimal_config();
    config.project_instructions.project_doc_fallback_filenames = vec!["TEAM_GUIDE.md".into()];
    let systems = Arc::new(Mutex::new(Vec::new()));
    let provider = Arc::new(CapturingProvider {
        systems: Arc::clone(&systems),
    });
    let result = AgentBootstrap::new(config, workspace.to_string_lossy().as_ref(), null_output())
        .provider(provider)
        .build()
        .await
        .unwrap();

    std::fs::write(root.join("AGENTS.md"), "ROOT_RULE_AFTER_BOOTSTRAP").unwrap();
    std::fs::write(workspace.join("TEAM_GUIDE.md"), "LEAF_RULE_AFTER_BOOTSTRAP").unwrap();

    let mut engine = result.engine;
    engine
        .execute_turn("show active instructions", &workspace.to_string_lossy())
        .await
        .unwrap();

    let captured = systems.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let system = &captured[0];
    let root_pos = system.find("ROOT_RULE_AT_STARTUP").unwrap();
    let leaf_pos = system.find("LEAF_RULE_AT_STARTUP").unwrap();
    assert!(root_pos < leaf_pos);
    assert!(!system.contains("ROOT_RULE_AFTER_BOOTSTRAP"));
    assert!(!system.contains("LEAF_RULE_AFTER_BOOTSTRAP"));
}

#[tokio::test]
async fn bootstrap_config_accessor_returns_config() {
    let config = minimal_config();
    let bootstrap = AgentBootstrap::new(config, "/tmp/ws", null_output());
    assert_eq!(bootstrap.config().model, "gpt-test-model");
    // The output ceiling is capability-driven since `aac092873`
    // (`max_tokens: u32` -> `output_max_tokens: Option<u32>`); `max_turns` is the
    // turn budget, not the token ceiling. Same strength: the concrete value survives.
    assert_eq!(bootstrap.config().output_max_tokens, Some(1024));
}

#[tokio::test]
async fn embedded_delegation_uses_the_session_approval_mode() {
    // CLI / standalone embeddings install embedded AgentExecution by default.
    // The child engine is built from this same Config, so `auto_approve` here
    // is the gate that decides whether delegated writes may run unattended.
    let config = minimal_config();
    assert!(
        !config.tools.auto_approve,
        "CLI default must remain interactive: auto_approve = false"
    );
    let result = AgentBootstrap::new(config, "/tmp/ws-delegate-default", null_output())
        .build()
        .await
        .unwrap();
    assert!(
        result
            .engine
            .tool_names()
            .iter()
            .any(|name| name == "nomi_delegate"),
        "embedded delegation must be registered by default"
    );

    let mut yolo = minimal_config();
    yolo.tools.auto_approve = true;
    let result = AgentBootstrap::new(yolo, "/tmp/ws-delegate-yolo", null_output())
        .build()
        .await
        .unwrap();
    assert!(
        result
            .engine
            .tool_names()
            .iter()
            .any(|name| name == "nomi_delegate"),
        "yolo sessions must still register embedded delegation"
    );
}

#[tokio::test]
async fn bootstrap_with_external_provider() {
    let config = minimal_config();
    let provider = nomi_providers::create_provider(&config);

    let result = AgentBootstrap::new(config, "/tmp/test-workspace", null_output())
        .provider(provider)
        .build()
        .await
        .unwrap();

    assert!(!result.engine.tool_names().is_empty());
}

// -- built-in memory master switch (`~/.agent-store/config.toml` `[memory]`) --
//
// `memory_enabled(false)` must turn off BOTH engine-side consumers at once:
// the `remember` tool registration and the system-prompt memory section. The
// remaining two consumers (post-answer distillation and citation write-back)
// live on the backend manager's `distill_dir` and are covered in
// `nomifun-ai-agent`.

/// The `remember` tool is registered by default and gone when switched off.
#[tokio::test]
async fn memory_switch_controls_the_remember_tool() {
    let on = AgentBootstrap::new(minimal_config(), "/tmp/ws-mem-on", null_output())
        .build()
        .await
        .unwrap();
    assert!(
        on.engine.tool_names().iter().any(|name| name == "remember"),
        "default bootstrap should register `remember`"
    );

    let off = AgentBootstrap::new(minimal_config(), "/tmp/ws-mem-off", null_output())
        .memory_enabled(false)
        .build()
        .await
        .unwrap();
    assert!(
        !off.engine.tool_names().iter().any(|name| name == "remember"),
        "memory_enabled(false) must not register `remember`"
    );
}

/// The memory section is absent from the system prompt when switched off, and
/// the rest of the prompt still builds (no accidental whole-prompt loss).
#[tokio::test]
async fn memory_switch_controls_the_prompt_section() {
    // Positive control first: with the switch left at its default the section
    // IS present, so the negative assertion below cannot pass vacuously.
    let on_systems = Arc::new(Mutex::new(Vec::new()));
    let mut on_engine = AgentBootstrap::new(minimal_config(), "/tmp/ws-mem-prompt-on", null_output())
        .provider(Arc::new(CapturingProvider {
            systems: Arc::clone(&on_systems),
        }))
        .build()
        .await
        .unwrap()
        .engine;
    on_engine
        .execute_turn("hello", "/tmp/ws-mem-prompt-on")
        .await
        .unwrap();
    let on_system = on_systems.lock().unwrap()[0].clone();
    assert!(
        on_system.contains("auto memory"),
        "default bootstrap should inject the memory section, got:\n{on_system}"
    );

    let systems = Arc::new(Mutex::new(Vec::new()));
    let provider = Arc::new(CapturingProvider {
        systems: Arc::clone(&systems),
    });
    let mut engine = AgentBootstrap::new(minimal_config(), "/tmp/ws-mem-prompt", null_output())
        .memory_enabled(false)
        .provider(provider)
        .build()
        .await
        .unwrap()
        .engine;

    engine
        .execute_turn("hello", "/tmp/ws-mem-prompt")
        .await
        .unwrap();

    let captured = systems.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let system = &captured[0];
    assert!(
        !system.contains("auto memory"),
        "memory section must be absent when disabled, got:\n{system}"
    );
    assert!(
        !system.contains("MEMORY.md"),
        "the MEMORY.md index must not be injected when disabled, got:\n{system}"
    );
    assert!(
        system.contains("You are Flowy, a desktop assistant that helps with everyday work on this computer."),
        "the rest of the system prompt must still be built"
    );
}

#[tokio::test]
async fn bootstrap_identity_uses_the_product_display_name() {
    let engine = AgentBootstrap::new(minimal_config(), "/tmp/ws-identity", null_output())
        .assistant_name("Peladn Claw")
        .build()
        .await
        .unwrap()
        .engine;
    let system = engine.system_prompt();
    assert!(system.contains(
        "You are Peladn Claw, a desktop assistant that helps with everyday work on this computer."
    ));
    assert!(system.contains("When asked who you are, say that you are Peladn Claw."));
    assert!(!system.contains("You are Allo"));
    assert!(!system.contains("You are Flowy"));
}
