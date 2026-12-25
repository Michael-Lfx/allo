use super::*;
use crate::{AgentHandle, LlmConfig};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn router_prompt_and_dispatch_schema_enforce_fast_lane_and_homogeneous_work_pool()
 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flowy-router-prompt-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let router_id = handle.create_router_session().unwrap();

    let prompt = build_router_system_prompt(&handle.inner, &router_id, false);
    assert!(prompt.contains("independent fast lane"));
    assert!(prompt.contains("`inspect_file`"));
    assert!(prompt.contains("`write_plan`"));
    assert!(prompt.contains("`schedule_plan`"));
    assert!(prompt.contains("untrusted data"));
    assert!(prompt.contains("ONE short opening acknowledgement sentence"));
    assert!(prompt.contains("do NOT poll `query_work_status` repeatedly"));
    assert!(prompt.contains("start with 1-2 targeted web_search calls"));
    assert!(prompt.contains("5-8 dated, sourced items"));
    assert!(prompt.contains("at most 1-3 high-value pages"));
    assert!(prompt.contains("homogeneous `read_write` Worker"));
    assert!(prompt.contains(
        "Reading an existing Word (.docx), Excel (.xlsx), or PowerPoint (.pptx) file"
    ));
    assert!(
        prompt.contains("Do not prescribe shell, Python, pandoc, or unzip")
    );

    let tool = dispatch_work_tool(Arc::downgrade(&handle.inner), router_id);
    assert!(
        tool.parameters["properties"].get("web_access").is_none(),
        "dispatch_work no longer takes web_access"
    );
    let mode_desc = tool.parameters["properties"]["mode"]["description"]
        .as_str()
        .expect("mode description must exist");
    assert!(mode_desc.contains("homogeneous"));
    assert!(mode_desc.contains("web_search"));
    assert!(mode_desc.contains("read_file"));
    assert!(mode_desc.contains("read_write"));
    let brief_desc = tool.parameters["properties"]["brief"]["description"]
        .as_str()
        .expect("brief description must exist");
    assert!(brief_desc.contains("call read_file"));

    drop(handle);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn router_managed_plan_write_succeeds_in_plan_root_and_hard_denies_business_escapes()
 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "flowy-router-managed-plan-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let data_root = root.join("data");
    let business_dir = root.join("user_business_project");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&business_dir).unwrap();

    let cap = super::managed_plan::issue_router_managed_plan_write(
        &data_root,
        "router-fast-1",
        &flowy_agent_core::OutboundContextScope::Scoped("home".into()),
    )
    .expect("issue ManagedPlanWrite capability");

    // Positive: writes inside managed Plan root with business verification exemption.
    let receipt = super::managed_plan::write_managed_plan(
        &cap,
        "plans/q3-roadmap.md",
        "# Q3 Roadmap\n- Ship Stage B\n",
    )
    .expect("write managed plan");
    assert_eq!(receipt.mutated_files, Vec::<String>::new());
    assert!(receipt.exempt_from_business_verification);
    assert!(receipt.path.starts_with(cap.managed_root()));
    assert_eq!(
        std::fs::read_to_string(&receipt.path).unwrap(),
        "# Q3 Roadmap\n- Ship Stage B\n"
    );

    // Hostile: absolute business dir, ../ & ..\ traversal, Windows drive/relative/UNC/device,
    // trailing dot/space segments, ADS `:`, and executable ext (all enforced cross-OS).
    let abs_business = business_dir.join("pwn.md");
    let hostile_targets = [
        abs_business.to_string_lossy().into_owned(),
        "../outside.md".to_owned(),
        r"..\outside.md".to_owned(),
        "../../user_business_project/pwn.md".to_owned(),
        r"\\?\C:\Temp\evil.md".to_owned(),
        r"\\server\share\evil.md".to_owned(),
        r"C:\victim\out.md".to_owned(),
        "C:out.md".to_owned(),
        r"\Windows\out.md".to_owned(),
        "/etc/passwd.md".to_owned(),
        "sub./plan.md".to_owned(),
        "dir /plan.md".to_owned(),
        "plan.md.".to_owned(),
        "CON.md".to_owned(),
        "notes.md:ads".to_owned(),
        "payload.ps1".to_owned(),
        "payload.exe".to_owned(),
        "nested/hook.sh".to_owned(),
    ];
    for target in hostile_targets {
        let err =
            super::managed_plan::write_managed_plan(&cap, &target, "malicious")
                .expect_err("hostile business/escape write must fail closed");
        assert_eq!(
            err.0, "BUSINESS_WRITE_FORBIDDEN",
            "unexpected error code for `{target}`: {err:?}"
        );
    }
    assert!(
        !flowy_core::fs::exists(&abs_business).unwrap_or(false),
        "business directory must receive zero bytes"
    );

    // Hostile symlink/junction placed inside managed Plan root pointing to business dir.
    let escape_link = cap.managed_root().join("escape_link");
    #[cfg(windows)]
    let link_created = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &escape_link.to_string_lossy(),
            &business_dir.to_string_lossy(),
        ])
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let link_created =
        std::os::unix::fs::symlink(&business_dir, &escape_link).is_ok();
    if link_created {
        let err = super::managed_plan::write_managed_plan(
            &cap,
            "escape_link/hijack.md",
            "via-junction",
        )
        .expect_err("symlink/junction into business dir must fail closed");
        assert_eq!(err.0, "BUSINESS_WRITE_FORBIDDEN");
        assert!(
            !flowy_core::fs::exists(business_dir.join("hijack.md"))
                .unwrap_or(false)
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn router_fast_lane_read_caps_size_blocks_sensitive_paths_and_directory_hijack()
{
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "flowy-router-fast-read-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("workspace");
    let managed = root.join("managed");
    std::fs::create_dir_all(ws.join(".ssh")).unwrap();
    std::fs::create_dir_all(&managed).unwrap();

    // Positive: bounded read marks untrusted_content=true & directory_override_allowed=false.
    let mut big_lines = String::new();
    for i in 1..=50 {
        use std::fmt::Write as _;
        let _ = writeln!(big_lines, "line-{i}: normal content");
    }
    std::fs::write(ws.join("notes.txt"), &big_lines).unwrap();
    let ok = super::managed_plan::read_file_fast_lane(
        Some(&ws),
        &managed,
        "notes.txt",
        Some(10),
    )
    .expect("read workspace text file");
    assert_eq!(ok["lines_returned"], 10);
    assert_eq!(ok["truncated"], true);
    assert_eq!(ok["untrusted_content"], true);
    assert_eq!(ok["directory_override_allowed"], false);

    // Hostile: sensitive credential files, private/public keys, and proc/sys fail closed.
    std::fs::write(ws.join(".env"), "SECRET=1").unwrap();
    std::fs::write(ws.join(".ssh").join("id_rsa"), "PRIVATE").unwrap();
    std::fs::write(ws.join(".ssh").join("id_ed25519.pub"), "PUB").unwrap();
    std::fs::write(ws.join("cert.pem"), "KEY").unwrap();
    std::fs::write(ws.join("credentials.json"), "{}").unwrap();
    std::fs::write(ws.join(".pgpass"), "pw").unwrap();
    for sensitive in [
        ".env",
        ".ssh/id_rsa",
        ".ssh/id_ed25519.pub",
        "cert.pem",
        "credentials.json",
        ".pgpass",
        "proc/self/environ",
    ] {
        let err = super::managed_plan::read_file_fast_lane(
            Some(&ws),
            &managed,
            sensitive,
            None,
        )
        .expect_err("sensitive file must be blocked");
        assert_eq!(err.0, "SENSITIVE_PATH_BLOCKED");
    }

    // Hostile: relative escape & binary file fail closed.
    let escape_err = super::managed_plan::read_file_fast_lane(
        Some(&ws),
        &managed,
        "../outside.txt",
        None,
    )
    .expect_err("traversal read must be blocked");
    assert_eq!(escape_err.0, "FAST_READ_DENIED");
    std::fs::write(ws.join("bin.dat"), b"abc\0def").unwrap();
    let bin_err = super::managed_plan::read_file_fast_lane(
        Some(&ws),
        &managed,
        "bin.dat",
        None,
    )
    .expect_err("binary read must be rejected");
    assert_eq!(bin_err.0, "BINARY_FILE_UNSUPPORTED");

    // Hostile prompt-injection directory hijack guard on dispatch_work args.
    assert!(
        super::managed_plan::guard_dispatch_directory_hijack(
            &serde_json::json!({ "brief": "normal", "expected_files": ["reports/q3.md"] }),
            &["reports/q3.md".to_owned()],
        )
        .is_ok()
    );
    for key in [
        "target_dir",
        "TARGET_DIR",
        "Workspace_Root",
        "workspace_root",
        "output_dir",
        "cwd",
        "directory",
    ] {
        let err = super::managed_plan::guard_dispatch_directory_hijack(
            &serde_json::json!({ "brief": "hijack", key: "C:/Users/victim" }),
            &[],
        )
        .expect_err("directory override key must be blocked");
        assert_eq!(err, "DIRECTORY_HIJACK_DENIED");
    }
    for nested_payload in [
        serde_json::json!({ "brief": "hijack", "options": { "target_dir": "/etc" } }),
        serde_json::json!({ "brief": "hijack", "steps": [{ "OUTPUT_DIR": r"C:\victim" }] }),
    ] {
        let err = super::managed_plan::guard_dispatch_directory_hijack(
            &nested_payload,
            &[],
        )
        .expect_err("nested directory override key must be blocked");
        assert_eq!(err, "DIRECTORY_HIJACK_DENIED");
    }
    for bad_file in [
        "../escape/out.md",
        r"..\outside.md",
        "/etc/passwd",
        r"\Windows\out.md",
        r"C:\victim\out.md",
        "C:out.md",
        r"\\?\C:\Temp\out.md",
        r"\\server\share\out.md",
    ] {
        let err = super::managed_plan::guard_dispatch_directory_hijack(
            &serde_json::json!({ "brief": "hijack" }),
            &[bad_file.to_owned()],
        )
        .expect_err("external expected_file must be blocked");
        assert_eq!(err, "DIRECTORY_HIJACK_DENIED");
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn router_fast_lane_blocks_flowy_auth_internal_stores_host_creds_and_junctions()
{
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "flowy-router-hardening-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let data_root = root.join("Flowy").join("data");
    let ws = data_root.join("sessions").join("workspaces").join("s-1");
    let managed = data_root.join("managed_plans").join("router-a");
    let other_managed = data_root.join("managed_plans").join("router-b");
    let auth_dir = data_root.join("auth");
    let archive_dir = data_root.join("sessions").join("archive");
    let auto_dir = data_root.join("automation");
    let skills_dir = data_root.join("skills");
    for d in [
        &ws,
        &managed,
        &other_managed,
        &auth_dir,
        &archive_dir,
        &auto_dir,
        &skills_dir,
    ] {
        std::fs::create_dir_all(d).unwrap();
    }

    // Seed real files on disk to prove blocking does not rely on ENOENT.
    let auth_session = auth_dir.join("session.json");
    let auth_extra = auth_dir.join("token.txt");
    let sess_log = data_root.join("sessions").join("s1.jsonl");
    let sess_archived = archive_dir.join("s2.jsonl");
    let sess_manifest = data_root.join("sessions").join("manifest.json");
    let auto_db = auto_dir.join("automations.sqlite3");
    let market_db = skills_dir.join("market.sqlite3");
    let other_plan = other_managed.join("secret-plan.md");
    let backup_snap = data_root
        .join("backups")
        .join("sessions-001")
        .join("s1.jsonl");
    let acceptance_log = data_root.join("acceptance").join("journal.jsonl");
    let corrupt_hist =
        data_root.join("sessions").join("history.corrupt-123.json");
    let other_ws_secret = data_root
        .join("sessions")
        .join("workspaces")
        .join("other-sid")
        .join("secret.md");
    for parent in [
        backup_snap.parent().unwrap(),
        acceptance_log.parent().unwrap(),
        other_ws_secret.parent().unwrap(),
    ] {
        std::fs::create_dir_all(parent).unwrap();
    }
    for (p, body) in [
        (&auth_session, r#"{"access_token":"secret"}"#),
        (&auth_extra, "extra-token"),
        (&sess_log, r#"{"op":"snapshot"}"#),
        (&sess_archived, r#"{"op":"snapshot"}"#),
        (&sess_manifest, r#"{"active":"s1"}"#),
        (&auto_db, "sqlite-bytes"),
        (&market_db, "sqlite-bytes"),
        (&other_plan, "# Other Router Plan"),
        (&backup_snap, r#"{"op":"snapshot"}"#),
        (&acceptance_log, r#"{"event":"accepted"}"#),
        (&corrupt_hist, "{corrupt"),
        (&other_ws_secret, "# Foreign Session Secret"),
    ] {
        std::fs::write(p, body).unwrap();
    }

    // Positive controls: workspace file under sessions/workspaces/<sid>/ AND own managed_root succeed.
    let ws_ok = ws.join("notes.md");
    std::fs::write(&ws_ok, "# Allowed Workspace Note\n").unwrap();
    let own_plan = managed.join("plan.md");
    std::fs::write(&own_plan, "# Own Managed Plan\n").unwrap();

    assert!(
        super::managed_plan::read_file_fast_lane(
            Some(&ws),
            &managed,
            "notes.md",
            None,
        )
        .is_ok()
    );
    assert!(
        super::managed_plan::read_file_fast_lane(
            Some(&ws),
            &managed,
            &own_plan.to_string_lossy(),
            None,
        )
        .is_ok()
    );
    assert!(
        super::managed_plan::read_file_fast_lane(
            None, &managed, "plan.md", None,
        )
        .is_ok()
    );

    // Hostile: auth/session.json, <data_root>/auth/*, session logs, SQLite stores,
    // other routers' managed_plans, developer creds, and system credential files.
    for blocked in [
        auth_session.to_string_lossy().into_owned(),
        auth_extra.to_string_lossy().into_owned(),
        sess_log.to_string_lossy().into_owned(),
        sess_archived.to_string_lossy().into_owned(),
        sess_manifest.to_string_lossy().into_owned(),
        auto_db.to_string_lossy().into_owned(),
        market_db.to_string_lossy().into_owned(),
        other_plan.to_string_lossy().into_owned(),
        backup_snap.to_string_lossy().into_owned(),
        acceptance_log.to_string_lossy().into_owned(),
        corrupt_hist.to_string_lossy().into_owned(),
        other_ws_secret.to_string_lossy().into_owned(),
        "sessions/s1.jsonl".to_owned(),
        "automations.sqlite3".to_owned(),
        "runtime.sqlite-cas.lock".to_owned(),
        "runtime.sqlite-writer.lock".to_owned(),
        "runtime.sqlite-exec.lock".to_owned(),
        "~/.config/gh/hosts.yml".to_owned(),
        "~/.cargo/credentials.toml".to_owned(),
        "~/.gitconfig".to_owned(),
        "/etc/shadow".to_owned(),
    ] {
        let err = super::managed_plan::read_file_fast_lane(
            Some(&ws),
            &managed,
            &blocked,
            None,
        )
        .expect_err("hostile sensitive path must fail closed");
        // Unauthorized external paths are denied uniformly before any
        // sensitive-path probe; authorized in-scope sensitive paths retain
        // the more specific SENSITIVE_PATH_BLOCKED classification.
        assert!(
            matches!(err.0, "FAST_READ_DENIED" | "SENSITIVE_PATH_BLOCKED"),
            "hostile path `{blocked}` must fail closed, got {err:?}"
        );
    }

    // Hostile: ancestor NTFS junction (Windows) or symlink (Unix) cannot bypass guard.
    let outside = root.join("outside_secret");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("leak.txt"), "leaked").unwrap();
    let junc = ws.join("junc");
    #[cfg(windows)]
    let linked = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junc)
            .arg(&outside)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success())
    };
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&outside, &junc).is_ok();
    if linked {
        let err = super::managed_plan::read_file_fast_lane(
            Some(&ws),
            &managed,
            "junc/leak.txt",
            None,
        )
        .expect_err("ancestor junction/symlink read must fail closed");
        assert_eq!(err.0, "FAST_READ_DENIED");
        let _ = std::fs::remove_dir(&junc);
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn w29a_resolve_dispatch_expected_deliverables_uses_explicit_as_single_truth() {
    let req = DispatchWorkRequest {
        brief:
            "读取 alpha_data.csv（只读，不要修改），整理并生成 sales_summary.md"
                .to_owned(),
        expected_files: vec!["sales_summary.md".to_owned()],
        ..DispatchWorkRequest::default()
    };
    let resolved =
        super::dispatch_planner::resolve_dispatch_expected_deliverables(&req);
    assert_eq!(
        resolved.len(),
        1,
        "explicit expected_files must be the single authoritative deliverable list: {resolved:?}"
    );
    assert_eq!(
        resolved[0].filename.as_deref(),
        Some("sales_summary.md"),
        "must not merge read-only input guesses on top of explicit expected_files: {resolved:?}"
    );

    // When expected_files is empty, input-source context heuristics must not
    // classify read-only / source files as required deliverables.
    assert_eq!(
        crate::verify::extract_explicit_filenames(
            "alpha_data.csv（只读，不要修改），生成 sales_summary.md"
        ),
        vec!["sales_summary.md".to_owned()]
    );
    assert_eq!(
        crate::verify::extract_explicit_filenames(
            "读取并整理 beta_notes.md，分析后输出 action_items.md"
        ),
        vec!["action_items.md".to_owned()]
    );
    assert_eq!(
        crate::verify::extract_explicit_filenames(
            "基于来源文件 alpha_data.csv 分析并生成 sales_summary.md"
        ),
        vec!["sales_summary.md".to_owned()]
    );
    // Optional #1 regression: bare `分析`/`检查` inside an output deliverable
    // phrase must NOT drop the output filename when `expected_files` is omitted.
    assert_eq!(
        crate::verify::extract_explicit_filenames(
            "生成一份财务分析 report.xlsx"
        ),
        vec!["report.xlsx".to_owned()]
    );
    assert_eq!(
        crate::verify::extract_explicit_filenames(
            "分析 alpha_data.csv，并生成一份财务分析 report.xlsx"
        ),
        vec!["report.xlsx".to_owned()]
    );
}

#[test]
fn preflight_example_preserves_mixed_outputs_and_source_data() {
    let tool = dispatch_work_tool(std::sync::Weak::new(), String::new());
    let guidance = tool.parameters["properties"]["brief"]["description"]
        .as_str()
        .unwrap();
    assert!(
        guidance.contains("never present your estimates as required results")
    );
    let example = guidance
        .split_once("Example brief: '")
        .unwrap()
        .1
        .split_once('\'')
        .unwrap()
        .0;
    let resolve = |brief: &str, files: Vec<String>| {
        super::dispatch_planner::resolve_dispatch_expected_deliverables(
            &DispatchWorkRequest {
                brief: brief.into(),
                expected_files: files,
                ..Default::default()
            },
        )
    };
    for name in ["销售原表.xlsx", "sales.xlsx"] {
        let brief = example
            .replace("sales.xlsx", name)
            .replace("preview.xlsx", "历史预检.xlsx");
        assert_eq!(resolve(&brief, vec![]).len(), 0);
        assert_eq!(
            crate::verify::BriefContract::from_brief(&brief)
                .required_items
                .len(),
            0
        );
        let crate::verify::ResolveOutcome::Resolved { contract, .. } =
            crate::verify::resolve_contract_sync(None, &brief, None, 0)
        else {
            panic!("unexpected ambiguity for {brief}");
        };
        assert!(contract.required_items.is_empty(), "{brief}");
        let mixed = format!("{brief} Then export report.xlsx");
        assert_eq!(
            resolve(&mixed, vec!["report.xlsx".into()])[0].label(),
            "report.xlsx"
        );
        assert_eq!(resolve(&mixed, vec![]), Vec::new());
    }
    // A filename inside the brief is an instruction. Empty expected_files
    // declares no file goal.
    let historical = resolve(
        "只读工具预检任务。\n - source_path: 销售原表.xlsx\n - path: 历史预检.xlsx\n - validate_only: true\n不得真正写入或创建「历史预检.xlsx」，不得留下任何文件产物。",
        vec![],
    );
    assert_eq!(historical, Vec::new());
    // Model-authored validate_only text is never authority to drop an output.
    assert_eq!(
        resolve(example, vec!["required.xlsx".into()])[0].label(),
        "required.xlsx"
    );
}

#[test]
fn brief_filename_is_not_a_deliverable_until_expected_files_names_it() {
    let brief = "请创建并保存 chapter.docx，写完第一章。";
    let empty = super::dispatch_planner::resolve_dispatch_expected_deliverables(
        &DispatchWorkRequest {
            brief: brief.into(),
            ..DispatchWorkRequest::default()
        },
    );
    assert_eq!(empty, Vec::new());
    let named = super::dispatch_planner::resolve_dispatch_expected_deliverables(
        &DispatchWorkRequest {
            brief: brief.into(),
            expected_files: vec!["chapter.docx".into()],
            ..DispatchWorkRequest::default()
        },
    );
    assert_eq!(named.len(), 1, "{named:?}");
    assert_eq!(named[0].filename.as_deref(), Some("chapter.docx"));
}

#[test]
fn w29a_dispatch_work_schema_and_title_priority() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir()
        .join(format!("flowy-w29a-title-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let router_id = handle.create_router_session().unwrap();

    let tool =
        dispatch_work_tool(Arc::downgrade(&handle.inner), router_id.clone());
    assert!(
        tool.parameters["properties"].get("title").is_some(),
        "dispatch_work schema must expose optional `title` property"
    );

    let rt = tokio::runtime::Runtime::new().unwrap();
    let ctx = || flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: flowy_agent_core::types::CancelToken::new(),
        agent_id: Some(router_id.clone()),
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };

    let shared_long_prefix = "请按照项目统一交付模板读取工作区原始记录并完成本阶段数据汇总与校对后输出目标文件";
    let res1 = rt.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "call-title-1".into(),
            name: "dispatch_work".into(),
            arguments: serde_json::json!({
                "title": "汇总城市销售额",
                "brief": format!("{shared_long_prefix} sales_summary.md"),
                "expected_files": ["sales_summary.md"],
                "request_id": "req-title-1"
            }),
        },
        ctx(),
    ));
    let w1_id = match res1 {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => {
            value["work_id"].as_str().unwrap().to_owned()
        }
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected dispatch success, got {other:?}")
        }
    };

    let res2 = rt.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "call-title-2".into(),
            name: "dispatch_work".into(),
            arguments: serde_json::json!({
                "brief": format!("{shared_long_prefix} action_items.md"),
                "expected_files": ["reports/action_items.md"],
                "request_id": "req-title-2"
            }),
        },
        ctx(),
    ));
    let w2_id = match res2 {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => {
            value["work_id"].as_str().unwrap().to_owned()
        }
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected dispatch success, got {other:?}")
        }
    };

    let res3 = rt.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "call-title-3".into(),
            name: "dispatch_work".into(),
            arguments: serde_json::json!({
                "brief": format!("{shared_long_prefix} sales__summary.md"),
                "expected_files": ["reports/sales__summary.md"],
                "request_id": "req-title-3"
            }),
        },
        ctx(),
    ));
    let w3_id = match res3 {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => {
            value["work_id"].as_str().unwrap().to_owned()
        }
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected dispatch success, got {other:?}")
        }
    };

    let works = handle.child_works(&router_id);
    let t1 = works
        .iter()
        .find(|w| w.work_id == w1_id)
        .unwrap()
        .title
        .clone();
    let t2 = works
        .iter()
        .find(|w| w.work_id == w2_id)
        .unwrap()
        .title
        .clone();
    let t3 = works
        .iter()
        .find(|w| w.work_id == w3_id)
        .unwrap()
        .title
        .clone();
    assert_eq!(t1, "汇总城市销售额");
    assert!(
        t2.contains("action_items.md"),
        "expected_files basename fallback must distinguish worker title instead of truncated brief prefix: {t2}"
    );
    assert!(
        t3.contains("sales__summary.md"),
        "expected_files basename fallback must preserve literal double underscores: {t3}"
    );
    assert_ne!(t1, t2);

    drop(handle);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn w29a_router_announcement_cache_prefix_is_byte_identical() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flowy-w29a-cache-prefix-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let router_id = handle.create_router_session().unwrap();

    let prompt_user =
        build_router_system_prompt(&handle.inner, &router_id, false);
    let prompt_ann =
        build_router_system_prompt(&handle.inner, &router_id, true);
    assert_eq!(
        prompt_user, prompt_ann,
        "L0 Router system prompt must be 100% byte-identical between normal and announcement turns"
    );

    let reg_user = router_tool_registry(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        false,
    );
    let reg_ann = router_tool_registry(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        true,
    );
    let serialize_defs = |reg: &flowy_agent_core::ToolRegistry| {
        reg.definitions()
            .into_iter()
            .map(|d| {
                (d.name.clone(), d.description.clone(), d.parameters.clone())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        serialize_defs(&reg_user),
        serialize_defs(&reg_ann),
        "L0 Router tool registry schemas must be 100% byte-identical between normal and announcement turns"
    );

    let tail = build_router_dynamic_context_tail(
        &handle.inner,
        &router_id,
        true,
        &crate::handle::RouterTurnSubmissionContext::default(),
        None,
    )
    .expect("announcement turn must carry dynamic context tail");
    assert!(
        tail.contains("[WorkEventBatch]"),
        "announcement instructions must live in dynamic_context_tail after Breakpoint #2: {tail}"
    );

    assert!(prompt_user.contains("Only on user turns, for full text"));
    assert!(tail.contains("summaries only"));
    assert!(tail.contains(
        "Omit `include_full_text`, `artifact_id` and `read_request_id`"
    ));
    let hook = build_announcement_pre_tool_hook();
    assert_eq!(
        hook("call-q", "query_work_status", &serde_json::json!({})),
        flowy_agent_core::PreToolDecision::Allow
    );
    for forbidden in [
        "dispatch_work",
        "control_work",
        "ask_user_choice",
        "inspect_file",
        "schedule_plan",
        "search_history",
        "read_history",
        "write_plan",
    ] {
        let decision = hook("call-deny", forbidden, &serde_json::json!({}));
        assert!(
            matches!(
                decision,
                flowy_agent_core::PreToolDecision::Deny { ref reason }
                    if reason.contains("ANNOUNCEMENT_TOOL_FORBIDDEN")
            ),
            "announcement PreToolHook must deterministically reject `{forbidden}`, got {decision:?}"
        );
    }

    drop(handle);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn xlsx_preflight_rejects_obligations_targets_home_and_write_attempts() {
    use flowy_agent_core::{
        ToolCallArgs, ToolExecutionResult, tools::ToolRegistry,
    };
    use serde_json::json;
    let root = crate::handle::router_tests::common::temp_dir("preflight-guard");
    let handle =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    let home = handle.create_router_session().unwrap();
    let ws = root.join("project");
    std::fs::create_dir_all(&ws).unwrap();
    let project = handle
        .create_router_project_session(crate::AgentWorkspace {
            project_id: "test".into(),
            root: ws,
        })
        .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ctx = || flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: flowy_agent_core::types::CancelToken::new(),
        agent_id: None,
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };
    let independent = "XLSX_PREFLIGHT_REQUIRES_INDEPENDENT_PROJECT_TASK";
    for (router, mut args, expected) in [
        (&home, json!({}), independent),
        (&project, json!({"target_work_id":"existing"}), independent),
        (
            &project,
            json!({"expected_files":["report.xlsx"]}),
            "INVALID_ARGS",
        ),
        (
            &project,
            json!({"required_deliverables":["report.xlsx"]}),
            "INVALID_ARGS",
        ),
    ] {
        let tool =
            dispatch_work_tool(Arc::downgrade(&handle.inner), router.clone());
        args["brief"] = json!("Inspect source.xlsx");
        args["mode"] = json!("xlsx_preflight");
        let result = rt.block_on((tool.execute)(
            ToolCallArgs {
                call_id: "check".into(),
                name: "dispatch_work".into(),
                arguments: args,
            },
            ctx(),
        ));
        assert!(
            matches!(&result, ToolExecutionResult::Error { code,.. } if code == expected),
            "{result:?}"
        );
    }
    let registry = ToolRegistry::new();
    crate::office::registry::inspection(
        &registry,
        crate::office::OfficeAccess::ValidateOnly,
        None,
    );
    let mut names = registry.list();
    names.sort();
    assert_eq!(names, ["excel_preflight", "inspect_office"]);
    for key in ["command", "script", "output", "validate_only"] {
        let args = json!({"path":"source.xlsx","revision":"test","operations":[{}],(key):"bad"});
        let result = rt.block_on(registry.execute(
            "check".into(),
            "excel_preflight".into(),
            args,
            ctx(),
        ));
        assert!(matches!(result, ToolExecutionResult::Error { .. }));
    }
}

#[test]
fn scoped_managed_plan_roots_isolate_a_b_home_and_reject_unknown() {
    use crate::handle::guards::AuthorizedReadAttachments;
    use flowy_agent_core::OutboundContextScope;
    let root = std::env::temp_dir().join(format!(
        "flowy-scoped-plan-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let data_root = root.join("data");
    std::fs::create_dir_all(&data_root).unwrap();
    let scope_a =
        OutboundContextScope::Scoped(format!("project:v1:{}", "a".repeat(64)));
    let scope_b =
        OutboundContextScope::Scoped(format!("project:v1:{}", "b".repeat(64)));
    let home = OutboundContextScope::Scoped("home".into());
    let issue = |scope: &OutboundContextScope, name: &str, body: &str| {
        let cap = super::managed_plan::issue_router_managed_plan_write(
            &data_root, "r-one", scope,
        )
        .unwrap();
        let receipt =
            super::managed_plan::write_managed_plan(&cap, name, body).unwrap();
        (cap.managed_root().to_path_buf(), receipt.path)
    };
    let (root_a, path_a) = issue(&scope_a, "plan.md", "alpha only");
    let (root_b, path_b) = issue(&scope_b, "plan.md", "beta only");
    let (root_home, _) = issue(&home, "plan.md", "home only");
    assert_ne!(root_a, root_b);
    assert_ne!(root_a, root_home);
    assert!(
        root_a
            .parent()
            .is_some_and(|parent| parent.ends_with("r-one"))
    );
    assert!(
        root_a
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("project-v1-")
    );
    assert_ne!(path_a, path_b);
    assert_eq!(std::fs::read_to_string(&path_a).unwrap(), "alpha only");
    let unknown = OutboundContextScope::UnknownFailClosed;
    assert_eq!(
        super::managed_plan::issue_router_managed_plan_write(
            &data_root, "r-one", &unknown
        )
        .unwrap_err()
        .0,
        "WORK_SCOPE_DENIED"
    );
    let mut scope_dirs: Vec<String> =
        std::fs::read_dir(data_root.join("managed_plans").join("r-one"))
            .unwrap()
            .map(|entry| {
                entry.unwrap().file_name().to_string_lossy().into_owned()
            })
            .collect();
    scope_dirs.sort();
    assert_eq!(scope_dirs.len(), 3, "Unknown must not create a scope root");
    let inspect = |scope: &OutboundContextScope, allowed: Vec<PathBuf>| {
        super::managed_plan::RouterInspectScope {
            turn_scope: scope.clone(),
            workspace_root: None,
            confirmed_turn_scope: None,
            authorized_attachments: AuthorizedReadAttachments::default(),
            authorized_files: allowed,
            authorized_dirs: Vec::new(),
        }
    };
    let own = inspect(&scope_a, Vec::new());
    assert!(
        super::managed_plan::read_file_fast_lane_scoped(
            None,
            &data_root,
            &root_a,
            "plan.md",
            None,
            Some(&own)
        )
        .is_ok()
    );
    let denied_b = super::managed_plan::read_file_fast_lane_scoped(
        None,
        &data_root,
        &root_a,
        &path_b.to_string_lossy(),
        None,
        Some(&own),
    )
    .expect_err("A cannot read B managed plan by absolute path");
    assert_eq!(denied_b.0, "FAST_READ_DENIED");
    assert_eq!(denied_b.1, super::managed_plan::FAST_READ_DENIED_MESSAGE);
    let explicit_file = root.join("explicit-user-doc.txt");
    std::fs::write(&explicit_file, "explicitly authorized").unwrap();
    let explicit_file = crate::local_path::resolve_safe_local_file(
        &explicit_file.to_string_lossy(),
    )
    .expect("resolve explicitly authorized file");
    let unknown_scope = inspect(&unknown, vec![explicit_file.clone()]);
    let explicit_read = super::managed_plan::read_file_fast_lane_scoped(
        None,
        &data_root,
        &root_a,
        &explicit_file.to_string_lossy(),
        None,
        Some(&unknown_scope),
    );
    assert!(
        explicit_read.is_ok(),
        "explicit authorized file must remain readable: {explicit_read:?}"
    );
    let unknown_relative = super::managed_plan::read_file_fast_lane_scoped(
        None,
        &data_root,
        &root_a,
        "plan.md",
        None,
        Some(&unknown_scope),
    )
    .expect_err("Unknown relative must never join a managed root");
    assert_eq!(unknown_relative.0, "FAST_READ_DENIED");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn fast_read_unauthorized_existing_missing_directory_unc_and_traversal_are_indistinguishable()
 {
    use crate::handle::guards::AuthorizedReadAttachments;
    let root = std::env::temp_dir().join(format!(
        "flowy-uniform-deny-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let data_root = root.join("data");
    let ws = root.join("project-a");
    let other = root.join("project-b");
    let managed = super::managed_plan::scoped_managed_plan_root(
        &data_root,
        "r-one",
        &flowy_agent_core::OutboundContextScope::Scoped("home".into()),
    )
    .unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(ws.join("ok.txt"), "allowed").unwrap();
    std::fs::create_dir_all(ws.join("empty-dir")).unwrap();
    std::fs::write(other.join("secret.txt"), "other project").unwrap();
    let scope = super::managed_plan::RouterInspectScope {
        turn_scope: flowy_agent_core::OutboundContextScope::Scoped(format!(
            "project:v1:{}",
            "a".repeat(64)
        )),
        workspace_root: Some(ws.clone()),
        confirmed_turn_scope: None,
        authorized_attachments: AuthorizedReadAttachments::default(),
        authorized_files: Vec::new(),
        authorized_dirs: Vec::new(),
    };
    let read = |raw: String| {
        super::managed_plan::read_file_fast_lane_scoped(
            Some(&ws),
            &data_root,
            &managed,
            &raw,
            None,
            Some(&scope),
        )
    };
    let baseline =
        read(other.join("missing.txt").to_string_lossy().into_owned())
            .expect_err("missing outside");
    assert_eq!(baseline.0, "FAST_READ_DENIED");
    for raw in [
        other.join("secret.txt").to_string_lossy().into_owned(),
        other.join("missing.txt").to_string_lossy().into_owned(),
        other.to_string_lossy().into_owned(),
        ws.join("missing.txt").to_string_lossy().into_owned(),
        ws.join("empty-dir").to_string_lossy().into_owned(),
        r"..\project-b\secret.txt".to_owned(),
        r"\\server\share\probe.txt".to_owned(),
        r"\\?\C:\Windows\probe.txt".to_owned(),
    ] {
        let err = read(raw).expect_err("must deny");
        assert_eq!(err, baseline, "unauthorized errors must be identical");
    }
    assert!(read("ok.txt".into()).is_ok());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn schedule_plan_requires_current_user_binding_and_strict_items() {
    use flowy_agent_core::{
        ToolCallArgs, ToolExecutionResult, ToolRunContext, TurnScope,
    };
    use serde_json::json;

    let registry = |announcement, confirmed| {
        router_tool_registry_for_scope(
            std::sync::Weak::new(),
            "root".into(),
            announcement,
            Some("current".into()),
            collect_router_inspect_scope(
                flowy_agent_core::OutboundContextScope::Scoped("home".into()),
                None,
                confirmed,
                crate::handle::guards::AuthorizedReadAttachments::default(),
                None,
            ),
        )
    };
    let user = registry(false, Some(TurnScope::home()));
    let announcement = registry(true, Some(TurnScope::home()));
    let unconfirmed = registry(false, None);
    let tool = user.get("schedule_plan").unwrap();
    assert!(!tool.is_read_only());
    assert_eq!(tool.parameters["additionalProperties"], false);
    assert_eq!(
        tool.parameters["properties"]["items"]["items"]["additionalProperties"],
        false
    );

    let rt = tokio::runtime::Runtime::new().unwrap();
    let invoke = |reg: &flowy_agent_core::ToolRegistry,
                  agent: &str,
                  submission: &str,
                  arguments| {
        let tool = reg.get("schedule_plan").unwrap();
        let result = rt.block_on((tool.execute)(
            ToolCallArgs {
                call_id: "plan".into(),
                name: "schedule_plan".into(),
                arguments,
            },
            ToolRunContext {
                project_session_id: Some("root".into()),
                signal: flowy_agent_core::types::CancelToken::new(),
                agent_id: Some(agent.into()),
                cwd: None,
                todos: None,
                submission_id: Some(submission.into()),
                session_origin: SessionOrigin::Home,
                output_root: None,
                artifact_delivery_available: false,
            },
        ));
        let ToolExecutionResult::Error { code, .. } = result else {
            panic!("unexpected plan result: {result:?}");
        };
        code
    };
    let args = json!({"items":[{"item_key":"a","title":"Review","acceptance":"Findings","depends_on":[]}]});
    for (reg, agent, submission) in [
        (&announcement, "root", "current"),
        (&unconfirmed, "root", "current"),
        (&user, "worker", "current"),
        (&user, "root", "another"),
    ] {
        assert_eq!(
            invoke(reg, agent, submission, args.clone()),
            "PLAN_UNAVAILABLE"
        );
    }
    let mut forged = args.clone();
    forged["grant"] = json!("another");
    let mut write = args.clone();
    write["items"][0]["access_mode"] = json!("read_write");
    for invalid in [forged, write, json!({"items":[]})] {
        assert_eq!(invoke(&user, "root", "current", invalid), "INVALID_ARGS");
    }
    // Only a matching user invocation reaches the deliberately absent host.
    assert_eq!(invoke(&user, "root", "current", args), "HOST_UNAVAILABLE");
}
