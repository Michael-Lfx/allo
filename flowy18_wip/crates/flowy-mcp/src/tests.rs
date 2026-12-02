//! In-process tests: a hand-written rmcp server over `tokio::io::duplex`,
//! driven through the real [`McpHub`], supervisor and provider.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult,
    ContentBlock as McpContent, ListToolsResult, NotificationNoParam,
    PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
    ServerNotification, Tool,
};
use rmcp::service::{RequestContext, RunningService};
use rmcp::{ErrorData, RoleServer, ServerHandler, serve_client, serve_server};
use serde_json::{Map, Value, json};

use flowy_agent_core::session::{SessionOrigin, WorkAccessMode};
use flowy_agent_core::tools::{
    ToolPolicyContext, ToolProvider, ToolProviderContext, ToolRegistry,
};
use flowy_agent_core::{
    CancelToken, PreToolDecision, ToolCallArgs, ToolExecutionResult,
    ToolRunContext,
};

use crate::config::{McpConfig, McpServerConfig, McpTransport};
use crate::connection::{
    Connector, McpClientHandler, McpServerStatus, StderrSink,
};
use crate::hub::{ConnectorFactory, McpHub, ProviderSink, default_connectors};
use crate::mapping::{CODE_TIMEOUT, CODE_TOOL_ERROR};

#[derive(Clone)]
struct TestServer {
    tools: Arc<Mutex<Vec<Tool>>>,
}

fn object_schema() -> Map<String, Value> {
    let Value::Object(map) = json!({
        "type": "object",
        "properties": {"text": {"type": "string"}}
    }) else {
        unreachable!()
    };
    map
}

fn initial_tools() -> Vec<Tool> {
    vec![
        Tool::new("echo", "Echo text back", object_schema()),
        Tool::new("fail", "Always fails", Map::new()),
        Tool::new("slow", "Never finishes in time", Map::new()),
    ]
}

impl ServerHandler for TestServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
    }

    // Stay on the initialize-based protocol so unscoped `list_changed`
    // notifications reach the client handler callback.
    fn supported_protocol_versions(
        &self,
    ) -> std::borrow::Cow<'static, [ProtocolVersion]> {
        std::borrow::Cow::Owned(vec![
            ProtocolVersion::V_2025_06_18,
            ProtocolVersion::V_2025_11_25,
        ])
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> {
        std::future::ready(Ok(ListToolsResult::with_all_items(
            self.tools.lock().unwrap().clone(),
        )))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result = match request.name.as_ref() {
            "echo" => {
                let text = request
                    .arguments
                    .as_ref()
                    .and_then(|args| args.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                CallToolResult::success(vec![McpContent::text(text)])
            }
            "fail" => CallToolResult::error(vec![McpContent::text("boom")]),
            "slow" => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                CallToolResult::success(Vec::new())
            }
            other => CallToolResult::error(vec![McpContent::text(format!(
                "unknown tool {other}"
            ))]),
        };
        Ok(result.into())
    }
}

type ServerSlot = Arc<Mutex<Option<RunningService<RoleServer, TestServer>>>>;

fn duplex_connector(server: TestServer, slot: ServerSlot) -> Connector {
    Arc::new(move |handler: McpClientHandler, _stderr: StderrSink| {
        let server = server.clone();
        let slot = Arc::clone(&slot);
        Box::pin(async move {
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let (server_read, server_write) = tokio::io::split(server_io);
            let serving = tokio::spawn(async move {
                serve_server(server, (server_read, server_write)).await
            });
            let (client_read, client_write) = tokio::io::split(client_io);
            let running = serve_client(handler, (client_read, client_write))
                .await
                .map_err(|error| error.to_string())?;
            let server_running = serving
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            *slot.lock().unwrap() = Some(server_running);
            Ok(running)
        })
    })
}

#[derive(Default)]
struct RecordingSink {
    registered: Mutex<Vec<Arc<dyn ToolProvider>>>,
    unregistered: Mutex<Vec<String>>,
    statuses: Mutex<Vec<(String, McpServerStatus)>>,
}

impl ProviderSink for RecordingSink {
    fn register(&self, provider: Arc<dyn ToolProvider>) {
        self.registered.lock().unwrap().push(provider);
    }

    fn unregister(&self, provider_id: &str) {
        self.unregistered
            .lock()
            .unwrap()
            .push(provider_id.to_owned());
    }

    fn status_changed(&self, server: &str, status: &McpServerStatus) {
        self.statuses
            .lock()
            .unwrap()
            .push((server.to_owned(), status.clone()));
    }
}

impl RecordingSink {
    fn count(&self) -> usize {
        self.registered.lock().unwrap().len()
    }

    fn latest(&self) -> Arc<dyn ToolProvider> {
        Arc::clone(self.registered.lock().unwrap().last().unwrap())
    }
}

async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    for _ in 0..200 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn server_config(name: &str) -> McpServerConfig {
    McpServerConfig {
        name: name.into(),
        enabled: true,
        transport: McpTransport::Stdio {
            command: "unused-in-tests".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
        },
        auto_approve: vec!["echo".into()],
        call_timeout_secs: Some(1),
    }
}

struct Fixture {
    hub: McpHub,
    sink: Arc<RecordingSink>,
    tools: Arc<Mutex<Vec<Tool>>>,
    server: ServerSlot,
}

async fn connected_fixture() -> Fixture {
    let tools = Arc::new(Mutex::new(initial_tools()));
    let server = TestServer {
        tools: Arc::clone(&tools),
    };
    let slot: ServerSlot = Arc::new(Mutex::new(None));
    let factory_slot = Arc::clone(&slot);
    let factory: ConnectorFactory =
        Arc::new(move |_config: &McpServerConfig| {
            duplex_connector(server.clone(), Arc::clone(&factory_slot))
        });
    let sink = Arc::new(RecordingSink::default());
    let host_sink = Arc::clone(&sink);
    let hub =
        McpHub::new(tokio::runtime::Handle::current(), host_sink, factory);
    hub.apply(&McpConfig {
        servers: vec![server_config("demo")],
    });
    let probe = Arc::clone(&sink);
    wait_until("first provider registration", || probe.count() == 1).await;
    Fixture {
        hub,
        sink,
        tools,
        server: slot,
    }
}

fn provider_ctx(cwd: &Path) -> ToolProviderContext<'_> {
    static ORIGIN: SessionOrigin = SessionOrigin::Unknown;
    ToolProviderContext {
        session_id: "s1",
        cwd,
        origin: &ORIGIN,
        access_mode: WorkAccessMode::ReadWrite,
    }
}

fn run_ctx(signal: CancelToken) -> ToolRunContext {
    ToolRunContext {
        signal,
        agent_id: None,
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Unknown,
        output_root: None,
        artifact_delivery_available: false,
    }
}

async fn call(
    registry: &ToolRegistry,
    name: &str,
    arguments: Value,
    signal: CancelToken,
) -> ToolExecutionResult {
    let def = registry.get(name).expect("tool registered");
    (def.execute)(
        ToolCallArgs {
            call_id: "c1".into(),
            name: name.into(),
            arguments,
        },
        run_ctx(signal),
    )
    .await
}

fn mounted(provider: &Arc<dyn ToolProvider>) -> ToolRegistry {
    let cwd = std::env::temp_dir();
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_ctx(&cwd), &registry);
    registry
}

#[tokio::test(flavor = "multi_thread")]
async fn hub_registers_deferred_namespaced_tools_and_calls_them() {
    let fixture = connected_fixture().await;
    let statuses = Arc::clone(&fixture.sink);
    wait_until("ready status event", || {
        statuses
            .statuses
            .lock()
            .unwrap()
            .iter()
            .any(|(server, status)| {
                server == "demo"
                    && matches!(status, McpServerStatus::Ready { .. })
            })
    })
    .await;
    let provider = fixture.sink.latest();
    assert_eq!(provider.id(), "mcp:demo");
    assert_eq!(provider.version().map(str::len), Some(64));
    assert_eq!(
        fixture.hub.statuses(),
        vec![("demo".to_owned(), McpServerStatus::Ready { tool_count: 3 })]
    );

    let registry = mounted(&provider);
    let def = registry.get("mcp__demo__echo").expect("echo mounted");
    assert_eq!(
        def.exposure(),
        flowy_agent_core::tools::ToolExposure::Deferred
    );
    assert!(!def.is_read_only());
    assert!(def.tags().iter().any(|tag| tag == "mcp"));

    let result = call(
        &registry,
        "mcp__demo__echo",
        json!({"text": "hi"}),
        CancelToken::new(),
    )
    .await;
    let ToolExecutionResult::Success { content, .. } = result else {
        panic!("expected success, got {result:?}");
    };
    assert_eq!(content[0].as_text(), Some("hi"));

    let hint =
        provider.worker_prompt_hint(&provider_ctx(&std::env::temp_dir()));
    assert!(hint.unwrap().contains("tool_search"));
    assert!(provider.router_capability_hint().unwrap().contains("echo"));
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_errors_timeouts_and_cancellation_map_to_codes() {
    let fixture = connected_fixture().await;
    let registry = mounted(&fixture.sink.latest());

    let failed = call(
        &registry,
        "mcp__demo__fail",
        Value::Null,
        CancelToken::new(),
    )
    .await;
    assert!(
        matches!(&failed, ToolExecutionResult::Error { code, message, .. }
            if code == CODE_TOOL_ERROR && message == "boom"),
        "{failed:?}"
    );

    let timed_out = call(
        &registry,
        "mcp__demo__slow",
        Value::Null,
        CancelToken::new(),
    )
    .await;
    assert!(
        matches!(&timed_out, ToolExecutionResult::Error { code, .. } if code == CODE_TIMEOUT),
        "{timed_out:?}"
    );

    let signal = CancelToken::new();
    let canceller = signal.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        canceller.cancel();
    });
    let cancelled =
        call(&registry, "mcp__demo__slow", Value::Null, signal).await;
    assert!(
        matches!(&cancelled, ToolExecutionResult::Error { code, .. } if code == "CANCELLED"),
        "{cancelled:?}"
    );

    let bad_args =
        call(&registry, "mcp__demo__echo", json!([1]), CancelToken::new())
            .await;
    assert!(matches!(bad_args, ToolExecutionResult::Error { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn approval_defaults_to_ask_except_auto_approved_tools() {
    let fixture = connected_fixture().await;
    let provider = fixture.sink.latest();
    let cwd = std::env::temp_dir();
    let origin = SessionOrigin::Unknown;
    let ctx = ToolPolicyContext {
        session_id: "s1",
        cwd: &cwd,
        origin: &origin,
    };
    assert!(matches!(
        provider.evaluate_pre_tool("mcp__demo__echo", &json!({}), &ctx),
        Some(PreToolDecision::Allow)
    ));
    let Some(PreToolDecision::Ask {
        target_summary,
        command_preview,
        ..
    }) = provider.evaluate_pre_tool("mcp__demo__fail", &json!({"x": 1}), &ctx)
    else {
        panic!("expected Ask");
    };
    assert!(target_summary.contains("fail"));
    assert!(command_preview.contains("\"x\""));
    assert!(
        provider
            .evaluate_pre_tool("bash", &json!({}), &ctx)
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn list_changed_reregisters_with_new_version() {
    let fixture = connected_fixture().await;
    let first = fixture.sink.latest();
    fixture.tools.lock().unwrap().push(Tool::new(
        "added",
        "New tool",
        Map::new(),
    ));
    let peer = fixture
        .server
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .peer()
        .clone();
    peer.send_notification(ServerNotification::ToolListChangedNotification(
        NotificationNoParam::default(),
    ))
    .await
    .unwrap();

    let probe = Arc::clone(&fixture.sink);
    wait_until("second registration", || probe.count() == 2).await;
    let second = fixture.sink.latest();
    assert_eq!(second.id(), first.id());
    assert_ne!(second.version(), first.version());
    assert!(mounted(&second).get("mcp__demo__added").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn disabling_a_server_unregisters_its_provider() {
    let fixture = connected_fixture().await;
    let mut config = McpConfig {
        servers: vec![server_config("demo")],
    };
    config.servers[0].enabled = false;
    fixture.hub.apply(&config);
    assert_eq!(
        *fixture.sink.unregistered.lock().unwrap(),
        vec!["mcp:demo".to_owned()]
    );
    assert_eq!(fixture.hub.statuses(), Vec::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_stdio_command_reports_a_clear_failure() {
    let sink = Arc::new(RecordingSink::default());
    let host_sink = Arc::clone(&sink);
    let hub = McpHub::new(
        tokio::runtime::Handle::current(),
        host_sink,
        default_connectors(),
    );
    let mut config = server_config("ghost");
    config.transport = McpTransport::Stdio {
        command: "flowy-mcp-definitely-missing-binary".into(),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
    };
    hub.apply(&McpConfig {
        servers: vec![config],
    });
    let mut message = String::new();
    wait_until("failed status", || {
        if let Some((_, McpServerStatus::Failed { message: m })) =
            hub.statuses().into_iter().next()
        {
            message = m;
            true
        } else {
            false
        }
    })
    .await;
    assert!(message.contains("command not found"), "{message}");
    assert_eq!(sink.count(), 0);
}
