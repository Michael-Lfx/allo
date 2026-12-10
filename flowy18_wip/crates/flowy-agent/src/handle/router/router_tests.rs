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
        !abs_business.exists(),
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
        assert!(!business_dir.join("hijack.md").exists());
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
        assert_eq!(
            err.0, "SENSITIVE_PATH_BLOCKED",
            "expected SENSITIVE_PATH_BLOCKED for `{blocked}`, got {err:?}"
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
